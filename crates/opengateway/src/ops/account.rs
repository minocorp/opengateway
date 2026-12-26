use std::path::Path;

use anyhow::{Context as _, bail};

use super::{is_unauthorized, refreshed, with_store};
use crate::account::{Account, Secret, State};
use crate::clock;
use crate::id::{AccountId, Name};
use crate::provider::{Kind, LoginSession, Method, Provider, Usage, query_usage, start_login};
use crate::select;
use crate::store::{LogRow, Store};

const SETUP_TOKEN_LIFETIME: i64 = 365 * 86_400;

pub(crate) async fn begin_login(
    home: &Path,
    http: &reqwest::Client,
    kind: Kind,
) -> anyhow::Result<LoginSession> {
    let host = with_store(home, |store| host_id(store)).await?;
    Ok(start_login(http, kind, &host).await?)
}

fn host_id(store: &Store) -> crate::store::Result<String> {
    if let Some(id) = store.meta("host_id")? {
        return Ok(id);
    }
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| crate::store::Error::Invalid(error.to_string()))?;
    let id = format!("urn:uuid:{}", uuid_v4(bytes));
    store.set_meta("host_id", &id)?;
    Ok(id)
}

fn uuid_v4(mut bytes: [u8; 16]) -> String {
    if let Some(byte) = bytes.get_mut(6) {
        *byte = (*byte & 0x0f) | 0x40;
    }
    if let Some(byte) = bytes.get_mut(8) {
        *byte = (*byte & 0x3f) | 0x80;
    }
    let hex: String = bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    let part = |range: std::ops::Range<usize>| hex.get(range).unwrap_or_default().to_owned();
    format!(
        "{}-{}-{}-{}-{}",
        part(0..8),
        part(8..12),
        part(12..16),
        part(16..20),
        part(20..32)
    )
}

pub(crate) fn pasted_secret(kind: Kind, value: String, now: i64) -> Secret {
    if kind.provider() == Provider::Cloudflare {
        let (account_id, token) = value
            .split_once(':')
            .map_or((String::new(), value.clone()), |(a, t)| {
                (a.trim().to_owned(), t.trim().to_owned())
            });
        return Secret::Cloudflare { account_id, token };
    }
    match kind.method() {
        Method::SetupToken => Secret::Token {
            token: value,
            expires_at: Some(now + SETUP_TOKEN_LIFETIME),
        },
        Method::Token if kind.provider() == Provider::Devin => Secret::Devin {
            api_key: crate::provider::devin::normalize_api_key(&value),
            user_jwt: String::new(),
            expires_at: 0,
            server_url: None,
        },
        Method::Token => Secret::Token {
            token: value,
            expires_at: None,
        },
        Method::Oauth
        | Method::Siwc
        | Method::Codex
        | Method::Plan
        | Method::Key
        | Method::Custom => Secret::Key { key: value },
    }
}

pub(crate) fn needs_paste(kind: Kind) -> bool {
    matches!(
        kind.method(),
        Method::SetupToken | Method::Token | Method::Plan | Method::Key
    )
}

pub(crate) fn default_name(accounts: &[Account], kind: Kind) -> String {
    let prefix = match kind.provider() {
        Provider::Custom => "custom".to_owned(),
        Provider::Anthropic
        | Provider::OpenAi
        | Provider::Copilot
        | Provider::Devin
        | Provider::Zai
        | Provider::Moonshot
        | Provider::Minimax
        | Provider::Alibaba
        | Provider::Opencode
        | Provider::Openrouter
        | Provider::Deepseek
        | Provider::Xai
        | Provider::Google
        | Provider::Mistral
        | Provider::Groq
        | Provider::Cerebras
        | Provider::Fireworks
        | Provider::Together
        | Provider::Typesafe
        | Provider::Cloudflare
        | Provider::Liquid
        | Provider::Perplexity => {
            format!("{}-{}", kind.provider(), kind.method())
        }
    };
    (1..=accounts.len() + 1)
        .map(|n| format!("{prefix}-{n}"))
        .find(|name| accounts.iter().all(|a| &a.name != name))
        .unwrap_or(prefix)
}

pub(crate) async fn add(
    home: &Path,
    name: Name,
    kind: Kind,
    secret: Secret,
) -> anyhow::Result<Account> {
    let id = AccountId::generate()?;
    let account = Account {
        id,
        name: name.into_inner(),
        kind,
        secret,
        state: State::Active,
        blocks: Vec::new(),
        usage: None,
        usage_at: None,
        usage_error: None,
        usage_error_at: None,
        created_at: clock::now(),
    };
    let stored = account.clone();
    with_store(home, move |store| {
        if store.account_by_name(&stored.name)?.is_some() {
            return Err(crate::store::Error::Invalid(format!(
                "account {} already exists",
                stored.name
            )));
        }
        store.insert_account(&stored)
    })
    .await?;
    Ok(account)
}

pub(crate) async fn relogin(home: &Path, id: &AccountId, secret: Secret) -> anyhow::Result<()> {
    let target = id.clone();
    if !with_store(home, move |store| store.replace_secret(&target, &secret)).await? {
        bail!("account not found");
    }
    Ok(())
}

pub(crate) async fn find(home: &Path, id: &AccountId) -> anyhow::Result<Account> {
    let wanted = id.clone();
    with_store(home, move |store| store.account(&wanted))
        .await?
        .with_context(|| format!("no account with id {id}"))
}

pub(crate) async fn resolve(home: &Path, ident: &str) -> anyhow::Result<Account> {
    let wanted = ident.to_owned();
    with_store(home, move |store| store.resolve_account(&wanted))
        .await?
        .with_context(|| format!("no account named {ident}"))
}

pub(crate) async fn rename(home: &Path, id: &AccountId, new: &Name) -> anyhow::Result<()> {
    let target = id.clone();
    let to = new.clone();
    if !with_store(home, move |store| store.rename_account(&target, &to)).await? {
        bail!("account not found");
    }
    Ok(())
}

pub(crate) async fn unblock(home: &Path, id: &AccountId) -> anyhow::Result<bool> {
    let target = id.clone();
    with_store(home, move |store| store.clear_blocks(&target)).await
}

pub(crate) async fn disable(home: &Path, id: &AccountId) -> anyhow::Result<bool> {
    let account = find(home, id).await?;
    match account.state {
        State::Disabled => Ok(false),
        State::Inactive { .. } => bail!(
            "{} is signed out; sign in again before disabling it",
            account.name
        ),
        State::Active => {
            let target = id.clone();
            with_store(home, move |store| {
                store.set_state(&target, &State::Disabled)
            })
            .await?;
            Ok(true)
        }
    }
}

pub(crate) async fn enable(home: &Path, id: &AccountId) -> anyhow::Result<bool> {
    let account = find(home, id).await?;
    match account.state {
        State::Active => Ok(false),
        State::Inactive { .. } => bail!("{} is signed out; sign in again to use it", account.name),
        State::Disabled => {
            let target = id.clone();
            with_store(home, move |store| store.set_state(&target, &State::Active)).await?;
            Ok(true)
        }
    }
}

#[derive(Debug)]
pub(crate) struct UsageRefresh {
    pub(crate) name: String,
    pub(crate) result: Result<Usage, String>,
}

pub(crate) async fn refresh_usage(
    home: &Path,
    http: &reqwest::Client,
    id: &AccountId,
) -> anyhow::Result<Usage> {
    let account = find(home, id).await?;
    if !account.kind.quota_source().can_query() {
        bail!("this account has no usage API");
    }
    let now = clock::now();
    let result: anyhow::Result<Usage> = async {
        let account = refreshed(home, http, account, false).await?;
        match query_usage(http, &account)
            .await
            .context("this account has no usage API")?
        {
            Ok(usage) => Ok(usage),
            Err(ref error) if is_unauthorized(error) && account.kind.refreshes() => {
                let fresh = refreshed(home, http, account, true).await?;
                Ok(query_usage(http, &fresh)
                    .await
                    .context("this account has no usage API")??)
            }
            Err(error) => Err(error.into()),
        }
    }
    .await;
    let wanted = id.clone();
    match result {
        Ok(usage) => {
            let stored = usage.clone();
            with_store(home, move |store| store.set_usage(&wanted, &stored, now)).await?;
            Ok(usage)
        }
        Err(error) => {
            let message = error.to_string();
            if let Err(store_error) = with_store(home, move |store| {
                store.set_usage_error(&wanted, &message, now)
            })
            .await
            {
                tracing::warn!(%store_error, "could not record usage error");
            }
            Err(error)
        }
    }
}

pub(crate) async fn refresh_usage_many(
    home: &Path,
    http: &reqwest::Client,
    provider: Option<Provider>,
) -> anyhow::Result<Vec<UsageRefresh>> {
    let accounts = with_store(home, |store| store.accounts()).await?;
    let mut report = Vec::new();
    for account in accounts.into_iter().filter(|account| {
        matches!(account.state, State::Active)
            && account.kind.quota_source().can_query()
            && provider.is_none_or(|wanted| account.kind.provider() == wanted)
    }) {
        let result = refresh_usage(home, http, &account.id)
            .await
            .map_err(|error| error.to_string());
        report.push(UsageRefresh {
            name: account.name,
            result,
        });
    }
    Ok(report)
}

pub(crate) async fn remove(home: &Path, id: &AccountId) -> anyhow::Result<()> {
    let wanted = id.clone();
    let now = clock::now();
    if !with_store(home, move |store| store.remove_account(&wanted, now)).await? {
        bail!("account not found");
    }
    Ok(())
}

pub(crate) async fn list(home: &Path) -> anyhow::Result<Vec<Account>> {
    let mut accounts = with_store(home, |store| store.accounts()).await?;
    let now = clock::now();
    accounts.sort_by(|a, b| {
        problem(a, now)
            .cmp(&problem(b, now))
            .then_with(|| select::order(a, b))
    });
    Ok(accounts)
}

fn problem(account: &Account, now: i64) -> u8 {
    match &account.state {
        State::Inactive { .. } => 2,
        State::Disabled => 3,
        State::Active if account.primary_block(now).is_some() => 1,
        State::Active => 0,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Detail {
    pub(crate) models: usize,
    pub(crate) requests_24h: usize,
    pub(crate) input_5h: i64,
    pub(crate) cache_5h: i64,
    pub(crate) output_5h: i64,
    pub(crate) sessions: Vec<(String, String, String, i64)>,
    pub(crate) errors: Vec<(i64, String)>,
}

pub(crate) async fn detail(home: &Path, id: &AccountId) -> anyhow::Result<Detail> {
    let wanted = id.clone();
    let wanted_for_query = id.clone();
    let now = clock::now();
    let (catalog, rows) = with_store(home, move |store| {
        Ok((
            store.catalog()?,
            store.log_for_account_since(&wanted_for_query, now - 86_400)?,
        ))
    })
    .await?;
    let mine: Vec<&LogRow> = rows.iter().collect();
    let mut detail = Detail {
        models: catalog
            .models()
            .filter(|(account_id, _, _)| *account_id == &wanted)
            .count(),
        requests_24h: mine.len(),
        ..Detail::default()
    };
    for row in mine.iter().filter(|r| r.ts >= now - 5 * 3600) {
        detail.input_5h += row.input.unwrap_or_default()
            + row.cache_read.unwrap_or_default()
            + row.cache_write.unwrap_or_default();
        detail.cache_5h += row.cache_read.unwrap_or_default();
        detail.output_5h += row.output.unwrap_or_default();
    }
    for row in mine.iter().rev() {
        if let Some(session) = &row.session
            && detail.sessions.len() < 3
            && detail.sessions.iter().all(|(s, ..)| s != session)
        {
            detail.sessions.push((
                session.clone(),
                row.key.clone().unwrap_or_default(),
                row.model.clone(),
                row.ts,
            ));
        }
        if let Some(error) = &row.error
            && detail.errors.len() < 3
        {
            detail.errors.push((row.ts, error.clone()));
        }
    }
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_names_count_up_per_kind() {
        let kind = Kind::new(Provider::Anthropic, Method::Oauth).unwrap();
        let existing = Account {
            id: AccountId::from_stored("acc_1".to_owned()),
            name: "anthropic-oauth-1".to_owned(),
            kind,
            secret: Secret::Key { key: String::new() },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        assert_eq!(default_name(&[existing], kind), "anthropic-oauth-2");
    }

    #[tokio::test]
    async fn disable_and_enable_are_idempotent_and_refuse_signed_out_accounts() {
        let home = std::env::temp_dir().join(format!(
            "opengateway-disable-{}",
            AccountId::generate().unwrap()
        ));
        std::fs::create_dir_all(&home).unwrap();
        let kind = Kind::new(Provider::Anthropic, Method::Oauth).unwrap();
        let account = |name: &str, state: State| Account {
            id: AccountId::generate().unwrap(),
            name: name.to_owned(),
            kind,
            secret: Secret::Key { key: String::new() },
            state,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        };
        let live = account("live", State::Active);
        let dead = account(
            "dead",
            State::Inactive {
                reason: "expired".to_owned(),
            },
        );
        {
            let store = Store::open(&crate::home::database(&home).unwrap()).unwrap();
            store.insert_account(&live).unwrap();
            store.insert_account(&dead).unwrap();
            store.set_state(&dead.id, &dead.state).unwrap();
        }

        assert!(disable(&home, &live.id).await.unwrap());
        assert!(!disable(&home, &live.id).await.unwrap());
        assert_eq!(find(&home, &live.id).await.unwrap().state, State::Disabled);
        assert!(enable(&home, &live.id).await.unwrap());
        assert!(!enable(&home, &live.id).await.unwrap());
        assert_eq!(find(&home, &live.id).await.unwrap().state, State::Active);

        assert!(disable(&home, &dead.id).await.is_err());
        assert!(enable(&home, &dead.id).await.is_err());
        assert!(matches!(
            find(&home, &dead.id).await.unwrap().state,
            State::Inactive { .. }
        ));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn uuid_has_version_and_variant_bits() {
        let id = uuid_v4([0xff; 16]);
        assert_eq!(id.len(), 36);
        assert_eq!(id.get(14..15), Some("4"));
        assert!(matches!(id.get(19..20), Some("b" | "8" | "9" | "a")));
    }
}
