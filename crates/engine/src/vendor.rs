use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use proto::Api;
use serde_json::{Value, json};

use crate::decide::{Trouble, Vendor};
use crate::store::Login;

const USER_AGENT: &str = concat!("opengateway/", env!("CARGO_PKG_VERSION"));
const ANTHROPIC_VERSION: &str = "2023-06-01";
const OAUTH_BETA: &str = "oauth-2025-04-20";
// https://github.com/openai/codex/blob/main/codex-rs/login/src/auth/manager.rs
const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const ANTHROPIC_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

pub(crate) fn speaks(vendor: Vendor) -> Api {
    match vendor {
        Vendor::Anthropic | Vendor::MiniMax => Api::Messages,
        Vendor::OpenAi => Api::Responses,
    }
}

pub(crate) fn is_chatgpt(login: &Login) -> bool {
    login.plan && login.vendor == Vendor::OpenAi
}

pub(crate) fn url(login: &Login, rest: &str) -> String {
    let (base, prefix) = match (login.vendor, login.plan) {
        (Vendor::Anthropic, _) => ("https://api.anthropic.com", "/v1"),
        (Vendor::OpenAi, true) => ("https://chatgpt.com", "/backend-api/codex"),
        (Vendor::OpenAi, false) => ("https://api.openai.com", "/v1"),
        // https://platform.minimax.io/docs/api-reference/text-anthropic-api
        (Vendor::MiniMax, _) => ("https://api.minimax.io", "/anthropic/v1"),
    };
    format!("{}{prefix}{rest}", login.url.as_deref().unwrap_or(base))
}

fn models_url(login: &Login) -> String {
    match (login.vendor, login.plan) {
        (Vendor::MiniMax, _) => format!(
            "{}/v1/models",
            login.url.as_deref().unwrap_or("https://api.minimax.io")
        ),
        (Vendor::OpenAi, true) => url(login, "/models?client_version=0.180.0"),
        _ => url(login, "/models"),
    }
}

fn set(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(HeaderName::from_static(name), value);
    }
}

pub(crate) fn authorize(login: &Login, headers: &mut HeaderMap) {
    headers.remove(header::AUTHORIZATION);
    headers.remove("x-api-key");
    if login.vendor == Vendor::Anthropic && !login.plan {
        set(headers, "x-api-key", &login.token);
        return;
    }
    set(headers, "authorization", &format!("Bearer {}", login.token));
    if is_chatgpt(login)
        && let Some(id) = &login.account_id
    {
        set(headers, "chatgpt-account-id", id);
    }
    if login.vendor == Vendor::Anthropic {
        let beta = headers
            .get("anthropic-beta")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if !beta.split(',').any(|b| b.trim() == OAUTH_BETA) {
            let beta = if beta.is_empty() {
                OAUTH_BETA.to_owned()
            } else {
                format!("{beta},{OAUTH_BETA}")
            };
            set(headers, "anthropic-beta", &beta);
        }
    }
}

const NOT_FORWARDED: [&str; 8] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "accept-encoding",
    "keep-alive",
    "expect",
    "upgrade",
];

pub(crate) fn relayed_headers(login: &Login, from: &HeaderMap) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in from {
        let lower = name.as_str();
        let vendor_private = login.vendor == Vendor::MiniMax
            && (lower == "anthropic-beta" || lower == "x-app" || lower.starts_with("x-"));
        if !NOT_FORWARDED.contains(&lower) && !vendor_private {
            headers.append(name, value.clone());
        }
    }
    authorize(login, &mut headers);
    headers
}

pub(crate) fn own_headers(login: &Login, conversation: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    set(&mut headers, "content-type", "application/json");
    set(&mut headers, "user-agent", USER_AGENT);
    if speaks(login.vendor) == Api::Messages {
        set(&mut headers, "anthropic-version", ANTHROPIC_VERSION);
    }
    if is_chatgpt(login) {
        // https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
        set(&mut headers, "originator", "opengateway");
        set(&mut headers, "openai-beta", "responses=experimental");
        if let Some(id) = conversation {
            set(&mut headers, "session-id", id);
        }
    }
    authorize(login, &mut headers);
    headers
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Out(Trouble),
    SignInRefused,
    Sealed,
    TooLong,
    Invalid,
}

fn text<'a>(body: &'a Value, pointer: &str) -> &'a str {
    body.pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
}

fn seconds(headers: &HeaderMap, name: &str) -> Option<i64> {
    header(headers, name)
        .parse::<i64>()
        .ok()
        .map(|s| s.saturating_mul(1000))
}

fn limit(until: Option<i64>, model_only: bool) -> Verdict {
    Verdict::Out(Trouble::Limit { until, model_only })
}

const NO_MONEY: [&str; 9] = [
    "insufficient_quota",
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    // https://platform.minimax.io/docs/api-reference/errorcode
    "1008",
    "2053",
    "2056",
    "enforced_spend_limit_reached",
];

fn is_sealed(code: &str, message: &str) -> bool {
    code == "invalid_encrypted_content"
        || (message.contains("thinking")
            && (message.contains("signature") || message.contains("organization")))
}

pub(crate) fn refusal(status: u16, headers: &HeaderMap, body: &Value, now: i64) -> Verdict {
    let code = match text(body, "/error/code") {
        "" => text(body, "/error/details/error_code"),
        code => code,
    };
    let message = text(body, "/error/message");
    if is_sealed(code, message) {
        return Verdict::Sealed;
    }
    if header(headers, "anthropic-ratelimit-unified-status") == "rejected" && status == 429 {
        let model_only = header(headers, "anthropic-ratelimit-unified-representative-claim")
            .starts_with("seven_day_")
            && header(headers, "anthropic-ratelimit-unified-7d-status") != "rejected";
        return limit(
            seconds(headers, "anthropic-ratelimit-unified-reset"),
            model_only,
        );
    }
    if status == 429 && text(body, "/error/type") == "usage_limit_reached" {
        let until = body
            .pointer("/error/resets_at")
            .and_then(Value::as_i64)
            .map(|s| s.saturating_mul(1000))
            .or_else(|| seconds(headers, "retry-after").map(|after| now + after));
        return limit(until, false);
    }
    if status == 402
        || NO_MONEY.contains(&code)
        || message.starts_with("Your credit balance is too low")
        || message.starts_with("You have reached your specified API usage limits")
    {
        return Verdict::Out(Trouble::NoMoney);
    }
    if code == "context_length_exceeded" || message.starts_with("prompt is too long") {
        return Verdict::TooLong;
    }
    match status {
        401 => Verdict::SignInRefused,
        403 => Verdict::Out(Trouble::Banned),
        408 | 409 | 429 | 500.. => Verdict::Out(Trouble::Outage),
        _ => Verdict::Invalid,
    }
}

// An error inside a stream that started with 200.
pub(crate) fn stream_error(data: &Value) -> Verdict {
    let error = data
        .pointer("/response/error")
        .or_else(|| data.pointer("/error"))
        .unwrap_or(data);
    let code = match text(error, "/code") {
        "" => text(error, "/type"),
        code => code,
    };
    let message = text(error, "/message");
    if is_sealed(code, message) {
        return Verdict::Sealed;
    }
    match code {
        "usage_limit_reached" => limit(None, false),
        code if NO_MONEY.contains(&code) => Verdict::Out(Trouble::NoMoney),
        "authentication_error" => Verdict::SignInRefused,
        "permission_error" => Verdict::Out(Trouble::Banned),
        "context_length_exceeded" => Verdict::TooLong,
        "invalid_request_error" | "invalid_prompt" => Verdict::Invalid,
        _ => Verdict::Out(Trouble::Outage),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Usage {
    pub(crate) week_ends: Option<i64>,
    pub(crate) extra_until: Option<i64>,
}

pub(crate) fn usage(headers: &HeaderMap) -> Usage {
    let billing = header(headers, "anthropic-ratelimit-unified-overage-in-use") == "true";
    Usage {
        week_ends: seconds(headers, "anthropic-ratelimit-unified-7d-reset")
            .or_else(|| seconds(headers, "x-codex-secondary-reset-at")),
        extra_until: billing
            .then(|| seconds(headers, "anthropic-ratelimit-unified-5h-reset"))
            .flatten(),
    }
}

#[derive(Debug)]
pub(crate) enum Renewal {
    Done(Login),
    Refused,
    Failed,
}

fn expiry_of(jwt: &str) -> Option<i64> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .get("exp")?
        .as_i64()
}

pub(crate) async fn renew(http: &reqwest::Client, login: &Login, now: i64) -> Renewal {
    let Some(refresh) = login.refresh.as_deref() else {
        return Renewal::Refused;
    };
    let (url, client_id) = match login.vendor {
        Vendor::Anthropic => (
            "https://platform.claude.com/v1/oauth/token",
            ANTHROPIC_CLIENT_ID,
        ),
        Vendor::OpenAi => ("https://auth.openai.com/oauth/token", CODEX_CLIENT_ID),
        Vendor::MiniMax => return Renewal::Refused,
    };
    let body =
        json!({ "grant_type": "refresh_token", "refresh_token": refresh, "client_id": client_id });
    let Ok(response) = http
        .post(url)
        .timeout(std::time::Duration::from_secs(30))
        .json(&body)
        .send()
        .await
    else {
        return Renewal::Failed;
    };
    let status = response.status();
    let answer: Value = response.json().await.unwrap_or(Value::Null);
    if matches!(status.as_u16(), 400 | 401) {
        return Renewal::Refused;
    }
    let token = text(&answer, "/access_token");
    if !status.is_success() || token.is_empty() {
        return Renewal::Failed;
    }
    let expires_at = answer
        .get("expires_in")
        .and_then(Value::as_i64)
        .map(|s| now + s * 1000)
        .or_else(|| expiry_of(token).map(|s| s * 1000));
    Renewal::Done(Login {
        token: token.to_owned(),
        refresh: Some(match text(&answer, "/refresh_token") {
            "" => refresh.to_owned(),
            next => next.to_owned(),
        }),
        expires_at,
        ..login.clone()
    })
}

// The stand-in from the vendor's own list: for Anthropic the newest Opus, else the first.
pub(crate) async fn first_model(http: &reqwest::Client, login: &Login) -> Option<String> {
    let mut headers = own_headers(login, None);
    headers.remove(header::CONTENT_TYPE);
    let body: Value = http
        .get(models_url(login))
        .headers(headers)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let listed = body
        .get("models")
        .or_else(|| body.get("data"))?
        .as_array()?;
    let name = |m: &Value| {
        m.get("slug")
            .or_else(|| m.get("id"))?
            .as_str()
            .map(str::to_owned)
    };
    if login.vendor == Vendor::Anthropic {
        return listed
            .iter()
            .filter(|m| name(m).is_some_and(|n| n.contains("opus")))
            .max_by_key(|m| m.get("created_at").and_then(Value::as_str))
            .and_then(name);
    }
    listed
        .iter()
        .filter(|m| m.get("visibility").is_none_or(|v| v == "list"))
        .min_by_key(|m| m.get("priority").and_then(Value::as_i64).unwrap_or(0))
        .and_then(name)
}
