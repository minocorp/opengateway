use std::path::Path;

use super::{is_unauthorized, refreshed, with_store};
use crate::account::Account;
use crate::catalog::{Catalog, Overrides, view};
use crate::clock;
use crate::id::AccountId;
use crate::provider::{Balance, list_models, query_balance, query_usage};
use crate::select::{self, Choice, DecisionNoCandidate, DecisionQuery, NoCandidate, Query};
use proto::decision::{DecisionApi, DecisionFeatures};
use proto::features::{Feature, Features};

#[derive(Debug)]
pub(crate) struct Refreshed {
    pub(crate) account: String,
    pub(crate) result: Result<usize, String>,
    pub(crate) balance: Option<Balance>,
}

pub(crate) async fn refresh(
    home: &Path,
    http: &reqwest::Client,
    only: Option<&AccountId>,
) -> anyhow::Result<Vec<Refreshed>> {
    let overrides = load_overrides(home)?;
    let accounts = with_store(home, |store| store.accounts()).await?;
    let mut report = Vec::new();
    for account in accounts
        .into_iter()
        .filter(|a| only.is_none_or(|id| &a.id == id))
    {
        report.push(refresh_one(home, http, &overrides, account).await?);
    }
    Ok(report)
}

async fn refresh_one(
    home: &Path,
    http: &reqwest::Client,
    overrides: &Overrides,
    account: Account,
) -> anyhow::Result<Refreshed> {
    let now = clock::now();
    let account_name = account.name.clone();
    let account = match refreshed(home, http, account, false).await {
        Ok(account) => account,
        Err(error) => {
            return Ok(Refreshed {
                account: account_name,
                result: Err(error.to_string()),
                balance: None,
            });
        }
    };
    let (account, listed) = match list_models(http, &account).await {
        Err(ref error) if is_unauthorized(error) && account.kind.refreshes() => {
            match refreshed(home, http, account, true).await {
                Ok(fresh) => {
                    let listed = list_models(http, &fresh).await;
                    (fresh, listed)
                }
                Err(error) => {
                    return Ok(Refreshed {
                        account: account_name,
                        result: Err(error.to_string()),
                        balance: None,
                    });
                }
            }
        }
        other => (account, other),
    };
    let result = match listed {
        Ok(mut models) => {
            overrides.apply(
                account.kind.provider(),
                &account.id,
                &account.name,
                &mut models,
            );
            let count = models.len();
            let id = account.id.clone();
            with_store(home, move |store| store.replace_catalog(&id, &models, now)).await?;
            Ok(count)
        }
        Err(error) => Err(error.to_string()),
    };
    if let Some(queried) = query_usage(http, &account).await {
        let id = account.id.clone();
        match queried {
            Ok(usage) => {
                with_store(home, move |store| store.set_usage(&id, &usage, now)).await?;
            }
            Err(error) => {
                let message = error.to_string();
                with_store(home, move |store| store.set_usage_error(&id, &message, now)).await?;
            }
        }
    }
    let balance = query_balance(http, &account).await.and_then(Result::ok);
    Ok(Refreshed {
        account: account.name,
        result,
        balance,
    })
}

fn load_overrides(home: &Path) -> anyhow::Result<Overrides> {
    let path = crate::home::overrides(home);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Overrides::parse(&text)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Overrides::default()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) async fn views(home: &Path) -> anyhow::Result<Vec<view::ModelView>> {
    let (accounts, catalog) =
        with_store(home, |store| Ok((store.accounts()?, store.catalog()?))).await?;
    Ok(view::models(&catalog, &accounts))
}

pub(crate) fn next_in(
    accounts: &[Account],
    catalog: &Catalog,
    model: &str,
    now: i64,
) -> Result<Choice, NoCandidate> {
    let spec = select::parse_model(model);
    let is_decision = accounts.iter().any(|account| {
        catalog
            .get(&account.id, spec.id)
            .is_some_and(crate::catalog::Capabilities::is_decision)
    });
    if is_decision {
        let features = DecisionFeatures::default();
        let query = DecisionQuery {
            model: spec.id,
            api: DecisionApi::SystemOne,
            billing: spec.billing,
            features: &features,
            pinned: None,
            skip: &[],
            now,
        };
        return select::select_decision(query, accounts, catalog).map_err(|err| match err {
            DecisionNoCandidate::Limited { reset_at } => NoCandidate::Limited { reset_at },
            DecisionNoCandidate::Unavailable => NoCandidate::Unavailable,
            DecisionNoCandidate::UnknownModel | DecisionNoCandidate::Unsupported(_) => {
                NoCandidate::UnknownModel
            }
        });
    }
    let mut features = Features::default();
    if let Some(effort) = spec.effort {
        features.insert(Feature::Effort(effort));
    }
    let query = Query {
        model: spec.id,
        billing: spec.billing,
        features: &features,
        pinned: None,
        required_account: None,
        skip: &[],
        now,
    };
    select::select(query, accounts, catalog)
}

pub(crate) async fn capabilities(
    home: &Path,
    model: &str,
) -> anyhow::Result<Vec<(String, crate::catalog::Capabilities)>> {
    let wanted = model.to_owned();
    let (accounts, catalog) =
        with_store(home, |store| Ok((store.accounts()?, store.catalog()?))).await?;
    Ok(catalog
        .models()
        .filter(|(_, id, _)| *id == wanted)
        .filter_map(|(account_id, _, caps)| {
            let name = accounts
                .iter()
                .find(|a| &a.id == account_id)
                .map(|a| a.name.clone())?;
            Some((name, caps.clone()))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Secret, State};
    use crate::catalog::Capabilities;
    use crate::provider::{Kind, Method, Provider};

    fn account(id: &str, name: &str, method: Method, created_at: i64) -> Account {
        Account {
            id: AccountId::from_stored(id.to_owned()),
            name: name.to_owned(),
            kind: Kind::new(Provider::Anthropic, method).unwrap(),
            secret: Secret::Key { key: String::new() },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at,
        }
    }

    #[tokio::test]
    async fn refresh_refreshes_expired_devin_jwt_before_listing_models() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        use crate::store::Store;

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

        let dir = std::env::temp_dir().join(format!("opengateway-model-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let mut jwt_resp = Vec::new();
        push_bytes(&mut jwt_resp, 1, b"fresh-jwt");
        let mut cfg = Vec::new();
        push_bytes(&mut cfg, 22, b"swe-1-7");
        let mut models_resp = Vec::new();
        push_bytes(&mut models_resp, 1, &cfg);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let replies = vec![jwt_resp, models_resp, b"{}".to_vec()];
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for body in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&body).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            seen
        });

        let account_id = AccountId::generate().unwrap();
        let store = Store::open(&crate::home::database(&dir).unwrap()).unwrap();
        store
            .insert_account(&Account {
                id: account_id.clone(),
                name: "devin-1".to_owned(),
                kind: Kind::new(Provider::Devin, Method::Oauth).unwrap(),
                secret: Secret::Devin {
                    api_key: "devin-session-token$k".to_owned(),
                    user_jwt: "stale-jwt".to_owned(),
                    expires_at: 0,
                    server_url: Some(base_url),
                },
                state: State::Active,
                blocks: Vec::new(),
                usage: None,
                usage_at: None,
                usage_error: None,
                usage_error_at: None,
                created_at: 0,
            })
            .unwrap();
        drop(store);

        let report = refresh(&dir, &reqwest::Client::new(), Some(&account_id))
            .await
            .unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].result, Ok(1));

        let requests = server.await.unwrap();
        assert!(requests[0].contains("GetUserJwt"));
        assert!(requests[1].contains("GetCliModelConfigs"));
        assert!(requests[1].contains("fresh-jwt"));
    }

    #[test]
    fn next_prefers_subscriptions_over_api_keys() {
        let accounts = vec![
            account("acc_api", "api", Method::Key, 1),
            account("acc_sub", "sub", Method::Oauth, 2),
        ];
        let mut catalog = Catalog::default();
        for a in &accounts {
            catalog.insert(&a.id, "m", Capabilities::default());
        }
        let choice = next_in(&accounts, &catalog, "m", 0).unwrap();
        assert_eq!(choice.account, accounts[1].id);
        assert_eq!(
            next_in(&accounts, &catalog, "x", 0),
            Err(NoCandidate::UnknownModel)
        );
    }
}
