use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde::{Deserialize, Serialize};
use url::Url;

use super::capacity::{self, Line};
use super::login::{self, Target};
use super::stats::{self, Range};
use super::view::{self, AccountState, WindowSnapshot};
use super::zone::Ctx;
use super::{Web, error_json, failure, field_error};
use crate::account::Secret;
use crate::clock;
use crate::display::{PROVIDERS, method_text, provider_group, provider_title};
use crate::format;
use crate::id::{AccountId, Name};
use crate::ops;
use crate::provider::{Billing, Kind, Method, Provider, can_query_usage};

const DAY: i64 = 86_400;
const FIVE_HOURS: i64 = 5 * 3600;
const RECENT_ROWS: u32 = 500;

#[derive(Serialize)]
struct AccountsBody {
    now: i64,
    accounts: Vec<AccountSummary>,
}

#[derive(Serialize)]
struct AccountSummary {
    id: AccountId,
    name: String,
    provider: String,
    provider_title: &'static str,
    kind: &'static str,
    billing: &'static str,
    created_at: i64,
    state: AccountState,
    quota_source: &'static str,
    windows: Vec<WindowSnapshot>,
    read_at: Option<i64>,
    stale: bool,
    usage_error: Option<String>,
    usage_error_at: Option<i64>,
    requests_24h: i64,
    models_count: usize,
    can_refresh_usage: bool,
    sign_in_mode: &'static str,
    secret_label: Option<&'static str>,
}

#[derive(Serialize)]
struct MethodsBody {
    providers: Vec<ProviderMethods>,
    apis: Vec<ApiOption>,
}

#[derive(Serialize)]
struct ProviderMethods {
    provider: String,
    title: &'static str,
    group: &'static str,
    methods: Vec<MethodOption>,
}

#[derive(Serialize)]
struct MethodOption {
    method: String,
    label: &'static str,
    hint: String,
    billing: &'static str,
    default_name: String,
    flow: bool,
    custom: bool,
    secret_label: Option<&'static str>,
    secret_hint: &'static str,
}

#[derive(Serialize)]
struct ApiOption {
    id: &'static str,
    label: &'static str,
}

#[derive(Deserialize)]
pub(super) struct CreateRequest {
    provider: String,
    method: String,
    name: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    api: String,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum CreateResponse {
    Added {
        id: AccountId,
        name: String,
        message: String,
        warn: bool,
    },
    Login {
        login_id: String,
    },
}

#[derive(Deserialize)]
pub(super) struct SecretRequest {
    #[serde(default)]
    secret: String,
}

#[derive(Deserialize)]
pub(super) struct RenameRequest {
    new_name: String,
}

#[derive(Serialize)]
struct ActionResult {
    message: String,
    warn: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<AccountId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Serialize)]
struct AccountDetailBody {
    now: i64,
    id: AccountId,
    name: String,
    provider: String,
    provider_title: &'static str,
    kind: &'static str,
    billing: &'static str,
    created_at: i64,
    state: AccountState,
    quota_source: &'static str,
    windows: Vec<WindowSnapshot>,
    read_at: Option<i64>,
    stale: bool,
    usage_error: Option<String>,
    usage_error_at: Option<i64>,
    sign_in_mode: &'static str,
    secret_label: Option<&'static str>,
    can_refresh_usage: bool,
    stats: AccountStats,
    quota: Vec<Line>,
    sessions: Vec<SessionSummary>,
    errors: Vec<ErrorSummary>,
    models: Vec<String>,
}

#[derive(Serialize)]
struct AccountStats {
    requests_24h: i64,
    limits_24h: i64,
    errors_24h: i64,
    input_5h: i64,
    cache_ratio_5h: Option<f64>,
    output_5h: i64,
    p50_ms: Option<i64>,
    p95_ms: Option<i64>,
}

#[derive(Serialize)]
struct SessionSummary {
    id: String,
    short: String,
    key: Option<String>,
    model: String,
    last_ts: i64,
}

#[derive(Serialize)]
struct ErrorSummary {
    id: i64,
    ts: i64,
    message: String,
}

pub(super) async fn list(State(web): State<Web>, ctx: Ctx) -> Response {
    let since = ctx.now - DAY;
    let loaded = ops::with_store(&web.0.home, move |store| {
        Ok((
            store.accounts()?,
            store.catalog()?,
            store.log_points(since)?,
        ))
    })
    .await;
    let (accounts, catalog, points) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => return failure(&error),
    };

    let mut reqs_by_account: HashMap<AccountId, i64> = HashMap::new();
    for point in &points {
        if let Some(id) = &point.account_id {
            *reqs_by_account.entry(id.clone()).or_default() += 1;
        }
    }

    let mut out = Vec::new();
    for provider in PROVIDERS {
        for account in view::sorted(&accounts, provider, ctx.now) {
            let models_count = catalog
                .models()
                .filter(|(owner, _, _)| *owner == &account.id)
                .count();
            let (sign_in_mode, secret_lbl) = sign_in_info(account.kind);
            out.push(AccountSummary {
                id: account.id.clone(),
                name: account.name.clone(),
                provider: provider.to_string(),
                provider_title: provider_title(provider),
                kind: view::account_kind_label(account),
                billing: view::billing_str(account.kind.billing()),
                created_at: account.created_at,
                state: view::state(account, models_count > 0, ctx.now),
                quota_source: account.kind.quota_source().as_str(),
                windows: view::windows(account, ctx.now),
                read_at: account.usage_at,
                stale: account
                    .usage_at
                    .is_some_and(|at| ctx.now - at > view::STALE_SECS),
                usage_error: account.usage_error.clone(),
                usage_error_at: account.usage_error_at,
                requests_24h: reqs_by_account
                    .get(&account.id)
                    .copied()
                    .unwrap_or_default(),
                models_count,
                can_refresh_usage: can_query_usage(account.kind),
                sign_in_mode,
                secret_label: secret_lbl,
            });
        }
    }
    Json(AccountsBody {
        now: ctx.now,
        accounts: out,
    })
    .into_response()
}

pub(super) async fn methods(State(web): State<Web>) -> Response {
    let existing = match ops::account::list(&web.0.home).await {
        Ok(accounts) => accounts,
        Err(error) => return failure(&error),
    };
    let providers = PROVIDERS
        .into_iter()
        .map(|provider| ProviderMethods {
            provider: provider.to_string(),
            title: provider_title(provider),
            group: provider_group(provider),
            methods: provider
                .methods()
                .iter()
                .filter_map(|method| Kind::new(provider, *method).ok())
                .map(|kind| {
                    let (label, hint) = method_text(provider, kind.method());
                    let custom = provider == Provider::Custom;
                    let needs_paste = ops::account::needs_paste(kind);
                    MethodOption {
                        method: kind.method().to_string(),
                        label,
                        hint: format::capitalize(hint),
                        billing: match (provider, kind.billing()) {
                            (Provider::Custom, _) => "endpoint",
                            (_, Billing::Sub) => "subscription",
                            (_, Billing::Api) => "pay_as_you_go",
                        },
                        default_name: ops::account::default_name(&existing, kind),
                        flow: !custom && !needs_paste,
                        custom,
                        secret_label: (custom || needs_paste).then(|| secret_label(kind)),
                        secret_hint: secret_hint(kind),
                    }
                })
                .collect(),
        })
        .collect();
    Json(MethodsBody {
        providers,
        apis: vec![
            ApiOption {
                id: "chat",
                label: "OpenAI Chat Completions (/v1/chat/completions)",
            },
            ApiOption {
                id: "responses",
                label: "OpenAI Responses (/v1/responses)",
            },
            ApiOption {
                id: "messages",
                label: "Anthropic Messages (/v1/messages)",
            },
            ApiOption {
                id: "gemini",
                label: "Google Gemini (/v1beta/models/{model}:generateContent)",
            },
            ApiOption {
                id: "systemone",
                label: "System One Decisions (/v1/systemone)",
            },
            ApiOption {
                id: "decisions",
                label: "OpenAI Decisions (/v1/decisions)",
            },
            ApiOption {
                id: "gemini-decisions",
                label: "Gemini Decisions (/v1beta/decisions)",
            },
            ApiOption {
                id: "microsoft",
                label: "Microsoft Foundry Decisions (/v1/systemone)",
            },
        ],
    })
    .into_response()
}

pub(super) async fn create(State(web): State<Web>, Json(body): Json<CreateRequest>) -> Response {
    let Some(kind) = parse_kind(&body.provider, &body.method) else {
        return error_json(StatusCode::BAD_REQUEST, "unknown provider or method");
    };
    let taken: Vec<String> = match ops::account::list(&web.0.home).await {
        Ok(accounts) => accounts.into_iter().map(|account| account.name).collect(),
        Err(error) => return failure(&error),
    };
    let name = match Name::parse_unique(body.name.trim(), &taken) {
        Ok(name) => name,
        Err(error) => {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "name",
                format!("Name: {error}"),
            );
        }
    };
    let secret = if kind.provider() == Provider::Custom {
        let url = body.url.trim();
        if !Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "url",
                "Enter an http or https URL.",
            );
        }
        if !crate::forward::parse_custom_api(&body.api) {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "api",
                "Choose the API the endpoint speaks.",
            );
        }
        let key = body.secret.trim();
        Secret::Custom {
            url: url.to_owned(),
            api: body.api.clone(),
            key: (!key.is_empty()).then(|| key.to_owned()),
        }
    } else if ops::account::needs_paste(kind) {
        let value = body.secret.trim();
        if value.is_empty() {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "secret",
                format!("Paste the {}.", secret_label(kind).to_lowercase()),
            );
        }
        if kind.provider() == Provider::Cloudflare
            && !value
                .split_once(':')
                .is_some_and(|(a, t)| !a.trim().is_empty() && !t.trim().is_empty())
        {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "secret",
                "Enter account_id:api_token.",
            );
        }
        ops::account::pasted_secret(kind, value.to_owned(), clock::now())
    } else {
        return match login::start(&web, kind, Target::New(name)).await {
            Ok(login_id) => Json(CreateResponse::Login { login_id }).into_response(),
            Err(error) => error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Could not start the sign-in: {error:#}"),
            ),
        };
    };
    let account = match ops::account::add(&web.0.home, name, kind, secret).await {
        Ok(account) => account,
        Err(error) => {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "name",
                format!("{error:#}"),
            );
        }
    };
    let (message, warn) = added_summary(&web, &account.id, &account.name).await;
    Json(CreateResponse::Added {
        id: account.id,
        name: account.name,
        message,
        warn,
    })
    .into_response()
}

pub(super) async fn added_summary(web: &Web, id: &AccountId, name: &str) -> (String, bool) {
    match ops::model::refresh(&web.0.home, &web.0.http, Some(id)).await {
        Ok(report) => match report.into_iter().next().map(|refreshed| refreshed.result) {
            Some(Ok(count)) => (
                format!(
                    "Added {name} with {}.",
                    format::noun(i64::try_from(count).unwrap_or(i64::MAX), "model", "models")
                ),
                false,
            ),
            Some(Err(error)) => (
                format!("Added {name}, but fetching its model list failed: {error}"),
                true,
            ),
            None => (format!("Added {name}."), false),
        },
        Err(error) => (
            format!("Added {name}, but fetching its model list failed: {error:#}"),
            true,
        ),
    }
}

pub(super) async fn detail(
    State(web): State<Web>,
    ctx: Ctx,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let range = Range::parse(query.get("range").map(String::as_str));
    let from = ctx.now - range.secs();
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    let wanted_points = account.id.clone();
    let wanted_rows = account.id.clone();
    let since = ctx.now - DAY;
    let loaded = ops::with_store(&web.0.home, move |store| {
        Ok((
            store.catalog()?,
            store.log_points_for_account(&wanted_points, since)?,
            store.log_for_account(&wanted_rows, RECENT_ROWS)?,
            store.usage_history(from)?,
        ))
    })
    .await;
    let (catalog, mine, recent, history) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => return failure(&error),
    };
    let quota = capacity::lines(&[&account], &history, from, ctx.now);
    let mut day = stats::total(&mine);
    let five_points: Vec<_> = mine
        .iter()
        .filter(|point| point.ts >= ctx.now - FIVE_HOURS)
        .cloned()
        .collect();
    let five = stats::total(&five_points);

    let mut sessions: Vec<SessionSummary> = Vec::new();
    let mut errors: Vec<ErrorSummary> = Vec::new();
    for row in &recent {
        if let Some(session) = &row.session
            && sessions.len() < 8
            && row.ts >= ctx.now - DAY
            && sessions.iter().all(|line| line.id != *session)
        {
            sessions.push(SessionSummary {
                short: session.chars().take(8).collect(),
                id: session.clone(),
                key: row.key.clone(),
                model: row.model.clone(),
                last_ts: row.ts,
            });
        }
        if let Some(message) = &row.error
            && row.reason != "limit"
            && !row.is_capability_negotiation()
            && errors.len() < 8
        {
            errors.push(ErrorSummary {
                id: row.id,
                ts: row.ts,
                message: message.clone(),
            });
        }
    }
    let mut models: Vec<String> = catalog
        .models()
        .filter(|(owner, _, _)| *owner == &account.id)
        .map(|(_, model, _)| model.to_owned())
        .collect();
    models.sort();
    let (sign_in_mode, secret_lbl) = sign_in_info(account.kind);

    Json(AccountDetailBody {
        now: ctx.now,
        provider: account.kind.provider().to_string(),
        provider_title: provider_title(account.kind.provider()),
        kind: view::account_kind_label(&account),
        billing: view::billing_str(account.kind.billing()),
        created_at: account.created_at,
        state: view::state(&account, !models.is_empty(), ctx.now),
        quota_source: account.kind.quota_source().as_str(),
        windows: view::windows(&account, ctx.now),
        read_at: account.usage_at,
        stale: account
            .usage_at
            .is_some_and(|at| ctx.now - at > view::STALE_SECS),
        usage_error: account.usage_error,
        usage_error_at: account.usage_error_at,
        sign_in_mode,
        secret_label: secret_lbl,
        can_refresh_usage: can_query_usage(account.kind),
        stats: AccountStats {
            requests_24h: day.requests,
            limits_24h: day.limits,
            errors_24h: day.errors,
            input_5h: five.input(),
            cache_ratio_5h: five.cache_ratio(),
            output_5h: five.output,
            p50_ms: day.percentile(0.5),
            p95_ms: day.percentile(0.95),
        },
        quota,
        sessions,
        errors,
        models,
        id: account.id,
        name: account.name,
    })
    .into_response()
}

pub(super) async fn sign_in_again(
    State(web): State<Web>,
    Path(id): Path<String>,
    Json(body): Json<SecretRequest>,
) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    let (mode, label) = sign_in_info(account.kind);
    match mode {
        "flow" => match login::start(
            &web,
            account.kind,
            Target::Again {
                id: account.id,
                name: account.name,
            },
        )
        .await
        {
            Ok(login_id) => Json(CreateResponse::Login { login_id }).into_response(),
            Err(error) => error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Could not start the sign-in: {error:#}"),
            ),
        },
        "paste" => {
            let value = body.secret.trim();
            if value.is_empty() {
                return field_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "secret",
                    format!("Paste the new {}.", label.unwrap_or("key").to_lowercase()),
                );
            }
            let secret = ops::account::pasted_secret(account.kind, value.to_owned(), clock::now());
            match ops::account::relogin(&web.0.home, &account.id, secret).await {
                Ok(()) => Json(ActionResult {
                    message: format!("Updated credentials for {}.", account.name),
                    warn: false,
                    id: Some(account.id),
                    name: Some(account.name),
                })
                .into_response(),
                Err(error) => error_json(StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}")),
            }
        }
        _ => error_json(
            StatusCode::BAD_REQUEST,
            "this account does not support sign-in",
        ),
    }
}

pub(super) async fn refresh_usage(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    match ops::account::refresh_usage(&web.0.home, &web.0.http, &account.id).await {
        Ok(_) => Json(ActionResult {
            message: "Usage refreshed.".to_owned(),
            warn: false,
            id: Some(account.id),
            name: Some(account.name),
        })
        .into_response(),
        Err(error) => error_json(
            StatusCode::BAD_GATEWAY,
            format!("Usage refresh failed: {error:#}"),
        ),
    }
}

pub(super) async fn refresh_account_models(
    State(web): State<Web>,
    Path(id): Path<String>,
) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    match ops::model::refresh(&web.0.home, &web.0.http, Some(&account.id)).await {
        Ok(report) => match report.into_iter().next().map(|refreshed| refreshed.result) {
            Some(Ok(count)) => Json(ActionResult {
                message: format!(
                    "Fetched {}.",
                    format::noun(i64::try_from(count).unwrap_or(i64::MAX), "model", "models")
                ),
                warn: false,
                id: Some(account.id),
                name: Some(account.name),
            })
            .into_response(),
            Some(Err(error)) => error_json(
                StatusCode::BAD_GATEWAY,
                format!("Model list failed: {error}"),
            ),
            None => error_json(StatusCode::NOT_FOUND, "account not found"),
        },
        Err(error) => error_json(
            StatusCode::BAD_GATEWAY,
            format!("Model list failed: {error:#}"),
        ),
    }
}

pub(super) async fn rename(
    State(web): State<Web>,
    Path(id): Path<String>,
    Json(body): Json<RenameRequest>,
) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    let raw = body.new_name.trim();
    if raw == account.name {
        return Json(ActionResult {
            message: "Name unchanged.".to_owned(),
            warn: false,
            id: Some(account.id),
            name: Some(account.name),
        })
        .into_response();
    }
    let taken: Vec<String> = match ops::account::list(&web.0.home).await {
        Ok(accounts) => accounts
            .into_iter()
            .filter(|other| other.id != account.id)
            .map(|other| other.name)
            .collect(),
        Err(error) => return failure(&error),
    };
    let parsed = match Name::parse_unique(raw, &taken) {
        Ok(name) => name,
        Err(error) => {
            return field_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "new_name",
                format!("{error}"),
            );
        }
    };
    match ops::account::rename(&web.0.home, &account.id, &parsed).await {
        Ok(()) => Json(ActionResult {
            message: format!("Renamed {} to {parsed}.", account.name),
            warn: false,
            id: Some(account.id),
            name: Some(parsed.into_inner()),
        })
        .into_response(),
        Err(error) => field_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "new_name",
            format!("{error:#}"),
        ),
    }
}

pub(super) async fn unblock(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    match ops::account::unblock(&web.0.home, &account.id).await {
        Ok(true) => Json(ActionResult {
            message: format!("Cleared limits for {}.", account.name),
            warn: false,
            id: Some(account.id),
            name: Some(account.name),
        })
        .into_response(),
        Ok(false) => Json(ActionResult {
            message: format!("{} has no active limits.", account.name),
            warn: false,
            id: Some(account.id),
            name: Some(account.name),
        })
        .into_response(),
        Err(error) => failure(&error),
    }
}

pub(super) async fn disable(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    match ops::account::disable(&web.0.home, &account.id).await {
        Ok(changed) => Json(ActionResult {
            message: if changed {
                format!("Disabled {}.", account.name)
            } else {
                format!("{} is already disabled.", account.name)
            },
            warn: false,
            id: Some(account.id),
            name: Some(account.name),
        })
        .into_response(),
        Err(error) => field_error(StatusCode::CONFLICT, "account", format!("{error:#}")),
    }
}

pub(super) async fn enable(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    match ops::account::enable(&web.0.home, &account.id).await {
        Ok(changed) => Json(ActionResult {
            message: if changed {
                format!("Enabled {}.", account.name)
            } else {
                format!("{} is already enabled.", account.name)
            },
            warn: false,
            id: Some(account.id),
            name: Some(account.name),
        })
        .into_response(),
        Err(error) => field_error(StatusCode::CONFLICT, "account", format!("{error:#}")),
    }
}

pub(super) async fn remove(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let account_id = AccountId::from_stored(id);
    let Ok(account) = ops::account::find(&web.0.home, &account_id).await else {
        return error_json(StatusCode::NOT_FOUND, "account not found");
    };
    match ops::account::remove(&web.0.home, &account.id).await {
        Ok(()) => Json(ActionResult {
            message: format!("Removed {}.", account.name),
            warn: false,
            id: None,
            name: None,
        })
        .into_response(),
        Err(error) => error_json(StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}")),
    }
}

fn parse_kind(provider: &str, method: &str) -> Option<Kind> {
    Kind::new(provider.parse().ok()?, method.parse().ok()?).ok()
}

fn sign_in_info(kind: Kind) -> (&'static str, Option<&'static str>) {
    match kind.method() {
        Method::Oauth | Method::Siwc | Method::Codex => ("flow", None),
        Method::SetupToken | Method::Token | Method::Plan | Method::Key => {
            ("paste", Some(secret_label(kind)))
        }
        Method::Custom => ("none", None),
    }
}

fn secret_label(kind: Kind) -> &'static str {
    if kind.provider() == Provider::Cloudflare {
        return "Account ID and API token";
    }
    match kind.method() {
        Method::SetupToken => "Token from claude setup-token",
        Method::Token => "Session token",
        Method::Custom => "Key (optional)",
        Method::Oauth | Method::Siwc | Method::Codex | Method::Plan | Method::Key => "Key",
    }
}

fn secret_hint(kind: Kind) -> &'static str {
    if kind.provider() == Provider::Cloudflare {
        return "Paste as account_id:api_token (Workers AI read/run token).";
    }
    match kind.method() {
        Method::SetupToken => {
            "Run claude setup-token on any machine with Claude Code and paste the output."
        }
        Method::Token => {
            "Paste the windsurf_api_key from credentials.toml after running devin auth login."
        }
        Method::Custom => "Optional bearer token sent to the endpoint.",
        Method::Oauth | Method::Siwc | Method::Codex | Method::Plan | Method::Key => {
            "Stored on the OpenGateway server and never shown again."
        }
    }
}
