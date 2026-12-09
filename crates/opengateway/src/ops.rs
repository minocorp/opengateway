pub(crate) mod account;
pub(crate) mod admin;
pub(crate) mod key;
pub(crate) mod log;
pub(crate) mod model;
pub(crate) mod name;
pub(crate) mod snapshot;

use std::path::{Path, PathBuf};

use crate::account::{Account, State};
use crate::provider::{self, ProviderError};
use crate::store::{self, Store};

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
    let name = account.name.clone();
    let stale = account.secret.clone();
    let http = http.clone();
    let handle = tokio::runtime::Handle::current();
    let outcome = with_store(home, move |store| {
        store.refresh_secret(&name, &stale, |secret| {
            handle.block_on(provider::refresh(&http, kind, secret))
        })
    })
    .await
    .map_err(|error| ProviderError::Invalid(error.to_string()))?;
    match outcome {
        Ok(secret) => Ok(Account { secret, ..account }),
        Err(ProviderError::Expired) => {
            let inactive_name = account.name.clone();
            let reason = format!("refresh failed {}", crate::clock::format_utc(now));
            if let Err(error) = with_store(home, move |store| {
                store.set_state(&inactive_name, &State::Inactive { reason })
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
