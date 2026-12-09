pub(crate) mod account;
pub(crate) mod admin;
pub(crate) mod key;
pub(crate) mod log;
pub(crate) mod model;
pub(crate) mod snapshot;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::account::{Account, State};
use crate::id::AccountId;
use crate::provider::{self, ProviderError};
use crate::store::{self, Store};

static REFRESH_LOCKS: OnceLock<Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

pub(crate) fn refresh_lock(account_id: &AccountId) -> Arc<tokio::sync::Mutex<()>> {
    let table = REFRESH_LOCKS.get_or_init(Mutex::default);
    let mut guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
        guard
            .entry(account_id.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

pub(crate) async fn with_store<T: Send + 'static>(
    home: &Path,
    work: impl FnOnce(&mut Store) -> store::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let db: PathBuf = crate::home::database(home)?;
    let result = tokio::task::spawn_blocking(move || work(&mut Store::open(&db)?)).await?;
    Ok(result?)
}

pub(crate) fn is_unauthorized(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::Expired | ProviderError::Status { status: 401, .. }
    )
}

pub(crate) async fn refreshed(
    home: &Path,
    http: &reqwest::Client,
    account: Account,
    force: bool,
) -> Result<Account, ProviderError> {
    let kind = account.kind;
    let now = crate::clock::now();
    if !kind.refreshes() || (!force && !provider::needs_refresh(kind, &account.secret, now)) {
        return Ok(account);
    }
    let lock = refresh_lock(&account.id);
    let _guard = lock.lock().await;

    let id = account.id.clone();
    let current = with_store(home, move |store| store.account_secret(&id))
        .await
        .map_err(|error| ProviderError::Invalid(error.to_string()))?
        .ok_or_else(|| ProviderError::Invalid("account no longer exists".to_owned()))?;

    if current != account.secret && (!force || !provider::needs_refresh(kind, &current, now)) {
        return Ok(Account {
            secret: current,
            ..account
        });
    }

    match provider::refresh(http, kind, &current).await {
        Ok(fresh) => {
            let id = account.id.clone();
            let expected = current;
            let saved = with_store(home, move |store| {
                store.compare_and_swap_secret(&id, &expected, &fresh)
            })
            .await
            .map_err(|error| ProviderError::Invalid(error.to_string()))?
            .ok_or_else(|| ProviderError::Invalid("account no longer exists".to_owned()))?;
            Ok(Account {
                secret: saved,
                ..account
            })
        }
        Err(ProviderError::Expired) => {
            let inactive_id = account.id.clone();
            let reason = format!("refresh failed {}", crate::clock::format_utc(now));
            if let Err(error) = with_store(home, move |store| {
                store.set_state(&inactive_id, &State::Inactive { reason })
            })
            .await
            {
                tracing::warn!(%error, "could not mark account inactive");
            }
            Err(ProviderError::Expired)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    use super::*;
    use crate::account::Secret;
    use crate::id::Name;
    use crate::provider::{Kind, Method, Provider};

    fn push_varint(buf: &mut Vec<u8>, mut value: u64) {
        while value > 0x7f {
            buf.push(((value & 0x7f) as u8) | 0x80);
            value >>= 7;
        }
        buf.push(u8::try_from(value).unwrap());
    }

    fn push_bytes(buf: &mut Vec<u8>, field: u32, data: &[u8]) {
        push_varint(buf, u64::from((field << 3) | 2));
        push_varint(buf, data.len() as u64);
        buf.extend_from_slice(data);
    }

    #[tokio::test]
    async fn concurrent_refresh_deduplicates_without_holding_db_lock_and_survives_rename() {
        let dir = std::env::temp_dir().join(format!("opengateway-refresh-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            server_hits.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = stream.read(&mut buf).await.unwrap();
            entered_tx.send(()).unwrap();
            release_rx.await.unwrap();
            let mut jwt_resp = Vec::new();
            push_bytes(&mut jwt_resp, 1, b"fresh-jwt");
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                jwt_resp.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(&jwt_resp).await.unwrap();
            stream.shutdown().await.unwrap();
        });

        let account = account::add(
            &dir,
            Name::parse("devin-old").unwrap(),
            Kind::new(Provider::Devin, Method::Oauth).unwrap(),
            Secret::Devin {
                api_key: "devin-session-token$k".to_owned(),
                user_jwt: "stale-jwt".to_owned(),
                expires_at: 0,
                server_url: Some(base_url),
            },
        )
        .await
        .unwrap();

        let http = reqwest::Client::new();
        let dir_a = dir.clone();
        let dir_b = dir.clone();
        let http_a = http.clone();
        let http_b = http.clone();
        let acct_a = account.clone();
        let acct_b = account.clone();

        let task_a = tokio::spawn(async move { refreshed(&dir_a, &http_a, acct_a, false).await });
        entered_rx.await.unwrap();
        let task_b = tokio::spawn(async move { refreshed(&dir_b, &http_b, acct_b, false).await });

        account::rename(&dir, &account.id, &Name::parse("devin-renamed").unwrap())
            .await
            .unwrap();
        release_tx.send(()).unwrap();

        let res_a = task_a.await.unwrap().unwrap();
        let res_b = task_b.await.unwrap().unwrap();
        server.await.unwrap();

        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(res_a.secret, res_b.secret);
        let stored = account::find(&dir, &account.id).await.unwrap();
        assert_eq!(stored.name, "devin-renamed");
        assert_eq!(stored.secret, res_a.secret);
        std::fs::remove_dir_all(&dir).ok();
    }
}
