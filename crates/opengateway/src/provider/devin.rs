use http::HeaderMap;
use http::header::{ACCEPT, ACCEPT_ENCODING, CONTENT_TYPE, HeaderName, HeaderValue};
use proto::devin::{
    Metadata, decode_get_cli_model_configs_response, decode_get_user_jwt_response,
    encode_get_cli_model_configs_request, encode_get_user_jwt_request,
};
use serde::Deserialize;

use super::oauth;
use super::{ProviderError, Usage, Window};
use crate::account::Secret;
use crate::catalog::Capabilities;

pub(crate) const DEFAULT_API_URL: &str = "https://server.codeium.com";
pub(crate) const AUTHORIZE_URL: &str = "https://app.devin.ai/auth/cli/continue";
pub(crate) const TOKEN_URL: &str = "https://api.devin.ai/auth/cli/token";
pub(crate) const USER_JWT_PATH: &str = "/exa.auth_pb.AuthService/GetUserJwt";
pub(crate) const CHAT_MESSAGE_PATH: &str = "/exa.api_server_pb.ApiServerService/GetChatMessage";
pub(crate) const CLI_MODEL_CONFIGS_PATH: &str =
    "/exa.api_server_pb.ApiServerService/GetCliModelConfigs";
pub(crate) const USER_STATUS_PATH: &str =
    "/exa.seat_management_pb.SeatManagementService/GetUserStatus";

const CLIENT_NAME: &str = "chisel";
const IDE_VERSION: &str = "3.2.23";
const EXTENSION_VERSION: &str = "1.48.2";
const LOCALE: &str = "en";
const SESSION_TOKEN_PREFIX: &str = "devin-session-token$";
const WINDSURF_KEY_PREFIX: &str = "sk-ws-";
const DEFAULT_JWT_LIFETIME_SECS: i64 = 900;

const CONNECT_PROTOCOL_VERSION: HeaderName = HeaderName::from_static("connect-protocol-version");
const CONNECT_CONTENT_ENCODING: HeaderName = HeaderName::from_static("connect-content-encoding");
const CONNECT_ACCEPT_ENCODING: HeaderName = HeaderName::from_static("connect-accept-encoding");

const DEVIN_UNSUPPORTED: [&str; 3] = ["custom_tools", "mid_conversation_system", "fast"];

// Legacy Windsurf keys (`sk-ws-...`) are rejected if prefixed with `devin-session-token$`.
// https://github.com/can1357/oh-my-pi/issues/13116
pub(crate) fn normalize_api_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with(SESSION_TOKEN_PREFIX) || trimmed.starts_with(WINDSURF_KEY_PREFIX) {
        trimmed.to_owned()
    } else {
        format!("{SESSION_TOKEN_PREFIX}{trimmed}")
    }
}

pub(crate) fn metadata<'a>(api_key: &'a str, user_jwt: Option<&'a str>) -> Metadata<'a> {
    Metadata {
        ide_name: CLIENT_NAME,
        ide_version: IDE_VERSION,
        extension_name: CLIENT_NAME,
        extension_version: EXTENSION_VERSION,
        api_key,
        locale: LOCALE,
        user_jwt,
    }
}

pub(crate) fn chat_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/connect+proto"),
    );
    headers.insert(CONNECT_PROTOCOL_VERSION, HeaderValue::from_static("1"));
    headers.insert(CONNECT_CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    headers.insert(CONNECT_ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    headers
}

pub(crate) fn server_url(secret: &Secret) -> &str {
    match secret {
        Secret::Devin {
            server_url: Some(url),
            ..
        } if !url.is_empty() => url.trim_end_matches('/'),
        Secret::Devin { .. }
        | Secret::Oauth { .. }
        | Secret::Token { .. }
        | Secret::Key { .. }
        | Secret::Custom { .. } => DEFAULT_API_URL,
    }
}

pub(crate) async fn mint_secret(
    http: &reqwest::Client,
    base_url: &str,
    raw_api_key: &str,
) -> Result<Secret, ProviderError> {
    let api_key = normalize_api_key(raw_api_key);
    let body = encode_get_user_jwt_request(&metadata(&api_key, None));
    let url = format!("{}{USER_JWT_PATH}", base_url.trim_end_matches('/'));
    let bytes = post_proto(http, &url, body).await?;
    let response = decode_get_user_jwt_response(&bytes)
        .map_err(|error| ProviderError::Invalid(format!("invalid GetUserJwt response: {error}")))?;
    if response.user_jwt.is_empty() {
        return Err(ProviderError::Invalid(
            "GetUserJwt returned empty user_jwt".to_owned(),
        ));
    }
    let expires_at = oauth::jwt_expiry(&response.user_jwt)
        .unwrap_or_else(|_| oauth::unix_now().saturating_add(DEFAULT_JWT_LIFETIME_SECS));
    Ok(Secret::Devin {
        api_key,
        user_jwt: response.user_jwt,
        expires_at,
        server_url: response.custom_api_server_url,
    })
}

pub(crate) async fn fetch_models(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    user_jwt: Option<&str>,
) -> Result<Vec<(String, Capabilities)>, ProviderError> {
    let body = encode_get_cli_model_configs_request(&metadata(api_key, user_jwt));
    let url = format!("{}{CLI_MODEL_CONFIGS_PATH}", base_url.trim_end_matches('/'));
    let bytes = post_proto(http, &url, body).await?;
    let configs = decode_get_cli_model_configs_response(&bytes).map_err(|error| {
        ProviderError::Invalid(format!("invalid GetCliModelConfigs response: {error}"))
    })?;
    Ok(configs
        .into_iter()
        .filter(|config| !config.disabled)
        .map(|config| {
            let caps = Capabilities {
                context: config.context_window,
                max_output: config.max_output_tokens,
                efforts: Some(Vec::new()),
                thinking: Some(vec!["disabled".to_owned()]),
                fast: Some(false),
                image: Some(config.supports_images),
                document: Some(false),
                structured_output: Some(false),
                unsupported: DEVIN_UNSUPPORTED
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                ..Capabilities::default()
            };
            (config.uid, caps)
        })
        .collect())
}

// GetUserStatus omits `planStatus` when Metadata carries a user_jwt, so only apiKey is sent.
// https://github.com/coddy-project/coddy-agent/blob/main/docs/features/devin.md
pub(crate) async fn fetch_usage(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> Result<Usage, ProviderError> {
    let url = format!("{}{USER_STATUS_PATH}", base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "metadata": {
            "apiKey": api_key,
            "ideName": CLIENT_NAME,
            "ideVersion": IDE_VERSION,
            "extensionName": CLIENT_NAME,
            "extensionVersion": EXTENSION_VERSION,
            "locale": LOCALE,
        }
    });
    let response = http
        .post(&url)
        .header(CONTENT_TYPE, "application/json")
        .header(CONNECT_PROTOCOL_VERSION, "1")
        .json(&body)
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        return Err(connect_http_error(status.as_u16(), &text));
    }
    parse_user_status(&text)
}

async fn post_proto(
    http: &reqwest::Client,
    url: &str,
    body: Vec<u8>,
) -> Result<Vec<u8>, ProviderError> {
    let response = http
        .post(url)
        .header(CONTENT_TYPE, "application/proto")
        .header(CONNECT_PROTOCOL_VERSION, "1")
        .header(ACCEPT, "*/*")
        .body(body)
        .send()
        .await?;
    let status = response.status();
    let bytes = response.bytes().await?;
    if status.is_success() {
        return Ok(bytes.to_vec());
    }
    let text = String::from_utf8_lossy(&bytes);
    Err(connect_http_error(status.as_u16(), &text))
}

fn connect_http_error(status: u16, body: &str) -> ProviderError {
    if status == 401 || oauth::error_code(body).as_deref() == Some("unauthenticated") {
        return ProviderError::Expired;
    }
    ProviderError::Status {
        status,
        body_excerpt: oauth::excerpt(body),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserStatusResponse {
    #[serde(default)]
    user_status: Option<UserStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserStatus {
    #[serde(default)]
    plan_status: Option<PlanStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanStatus {
    #[serde(default)]
    plan_info: Option<PlanInfo>,
    #[serde(default)]
    daily_quota_remaining_percent: Option<f64>,
    #[serde(default)]
    weekly_quota_remaining_percent: Option<f64>,
    #[serde(default)]
    daily_quota_reset_at_unix: Option<i64>,
    #[serde(default)]
    weekly_quota_reset_at_unix: Option<i64>,
    #[serde(default)]
    used_acus: Option<f64>,
    #[serde(default)]
    acu_limit: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PlanInfo {
    #[serde(default)]
    hide_daily_quota: bool,
    #[serde(default)]
    hide_weekly_quota: bool,
    #[serde(default)]
    billing_strategy: Option<String>,
}

fn parse_user_status(body: &str) -> Result<Usage, ProviderError> {
    let payload: UserStatusResponse = serde_json::from_str(body)?;
    let Some(plan_status) = payload.user_status.and_then(|status| status.plan_status) else {
        return Ok(Usage::default());
    };
    let info = plan_status.plan_info.unwrap_or_default();
    let is_quota = info.billing_strategy.as_deref() == Some("BILLING_STRATEGY_QUOTA");
    let mut windows = Vec::new();
    if !info.hide_daily_quota
        && (is_quota
            || plan_status.daily_quota_remaining_percent.is_some()
            || plan_status.daily_quota_reset_at_unix.is_some())
        && let Some(used) = remaining_to_used(plan_status.daily_quota_remaining_percent, is_quota)
    {
        windows.push(Window {
            label: "1d".to_owned(),
            used,
            reset_at: plan_status.daily_quota_reset_at_unix.filter(|ts| *ts > 0),
        });
    }
    if !info.hide_weekly_quota
        && (is_quota
            || plan_status.weekly_quota_remaining_percent.is_some()
            || plan_status.weekly_quota_reset_at_unix.is_some())
        && let Some(used) = remaining_to_used(plan_status.weekly_quota_remaining_percent, is_quota)
    {
        windows.push(Window {
            label: "7d".to_owned(),
            used,
            reset_at: plan_status.weekly_quota_reset_at_unix.filter(|ts| *ts > 0),
        });
    }
    if let (Some(used), Some(limit)) = (plan_status.used_acus, plan_status.acu_limit)
        && used.is_finite()
        && limit.is_finite()
        && limit > 0.0
    {
        windows.push(Window {
            label: "acu".to_owned(),
            used: (used / limit).clamp(0.0, 1.0),
            reset_at: None,
        });
    }
    Ok(Usage { windows })
}

fn remaining_to_used(remaining: Option<f64>, allow_zero_default: bool) -> Option<f64> {
    match remaining {
        Some(value) if value.is_finite() => Some(((100.0 - value) / 100.0).clamp(0.0, 1.0)),
        None if allow_zero_default => Some(1.0),
        Some(_) | None => None,
    }
}

pub(crate) fn parse_reset_in_secs(message: &str) -> Option<i64> {
    let lower = message.to_ascii_lowercase();
    let rest = lower.split("reset in ").nth(1)?;
    let mut parts = rest.split_whitespace();
    let count: i64 = parts.next()?.parse().ok()?;
    let unit = parts.next()?.trim_end_matches(|c: char| !c.is_alphabetic());
    let multiplier = match unit {
        "second" | "seconds" | "sec" | "secs" => 1,
        "minute" | "minutes" | "min" | "mins" => 60,
        "hour" | "hours" | "hr" | "hrs" => 3600,
        "day" | "days" => 86_400,
        _ => return None,
    };
    (count > 0).then(|| count.saturating_mul(multiplier))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_session_and_windsurf_keys() {
        assert_eq!(normalize_api_key("abc"), "devin-session-token$abc");
        assert_eq!(
            normalize_api_key("devin-session-token$abc"),
            "devin-session-token$abc"
        );
        assert_eq!(normalize_api_key("sk-ws-01-abc"), "sk-ws-01-abc");
    }

    #[test]
    fn parses_quota_and_acu_user_status() {
        let body = r#"{
          "userStatus": {
            "planStatus": {
              "planInfo": {
                "billingStrategy": "BILLING_STRATEGY_QUOTA",
                "hideDailyQuota": true
              },
              "weeklyQuotaRemainingPercent": 65,
              "weeklyQuotaResetAtUnix": 1766500000,
              "usedAcus": 25,
              "acuLimit": 100
            }
          }
        }"#;
        let usage = parse_user_status(body).unwrap();
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].label, "7d");
        assert!((usage.windows[0].used - 0.35).abs() < 1e-9);
        assert_eq!(usage.windows[0].reset_at, Some(1_766_500_000));
        assert_eq!(usage.windows[1].label, "acu");
        assert!((usage.windows[1].used - 0.25).abs() < 1e-9);
    }

    #[test]
    fn parses_reset_duration_from_rate_limit_message() {
        assert_eq!(
            parse_reset_in_secs(
                "Reached free model rate limit. Your limit will reset in 20 minutes."
            ),
            Some(1200)
        );
        assert_eq!(
            parse_reset_in_secs("limit will reset in 2 hours"),
            Some(7200)
        );
        assert_eq!(parse_reset_in_secs("no reset info"), None);
    }

    #[tokio::test]
    async fn fetch_usage_omits_user_jwt_from_metadata() {
        use crate::provider::oauth::fake::{FakeServer, Reply};

        let server = FakeServer::start(vec![Reply {
            status: 200,
            body: r#"{"userStatus":{"planStatus":{"planInfo":{"billingStrategy":"BILLING_STRATEGY_QUOTA"},"dailyQuotaRemainingPercent":80,"dailyQuotaResetAtUnix":1766500000}}}"#.to_owned(),
        }])
        .await;
        let usage = fetch_usage(
            &reqwest::Client::new(),
            &server.base_url,
            "devin-session-token$x",
        )
        .await
        .unwrap();
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].label, "1d");
        let requests = server.requests().await;
        assert!(requests[0].contains("GetUserStatus"));
        assert!(!requests[0].contains("userJwt"));
    }

    #[tokio::test]
    async fn mint_secret_maps_unauthenticated_to_expired() {
        use crate::provider::oauth::fake::{FakeServer, Reply};

        let server = FakeServer::start(vec![Reply {
            status: 401,
            body: r#"{"code":"unauthenticated","message":"invalid token"}"#.to_owned(),
        }])
        .await;
        let err = mint_secret(&reqwest::Client::new(), &server.base_url, "bad")
            .await
            .unwrap_err();
        assert!(matches!(err, ProviderError::Expired));
    }
}
