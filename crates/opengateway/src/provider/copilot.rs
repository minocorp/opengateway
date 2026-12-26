use http::HeaderMap;
use http::header::{ACCEPT, AUTHORIZATION, HeaderName, HeaderValue, USER_AGENT};
use serde::Deserialize;

use super::oauth;
use super::quota::{lenient_f64, lenient_i64, parse_rfc3339};
use super::{ProviderError, Usage, Window};
use crate::account::Secret;
use crate::catalog::Capabilities;

// GitHub Copilot device-code OAuth app and internal token exchange / quota endpoints.
// https://docs.litellm.ai/docs/providers/github_copilot
// https://pydantic.dev/docs/ai/models/github-copilot/
pub(crate) const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
pub(crate) const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
pub(crate) const ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub(crate) const TOKEN_EXCHANGE_URL: &str = "https://api.github.com/copilot_internal/v2/token";
pub(crate) const USER_URL: &str = "https://api.github.com/copilot_internal/user";
pub(crate) const DEFAULT_API_URL: &str = "https://api.githubcopilot.com";
pub(crate) const DEFAULT_VERIFICATION_URI: &str = "https://github.com/login/device";

const OAUTH_SCOPE: &str = "read:user";
const DEFAULT_TOKEN_LIFETIME_SECS: i64 = 1500;
const INTEGRATION_ID_VALUE: &str = "vscode-chat";
const EDITOR_VERSION_VALUE: &str = "vscode/1.107.0";
const EDITOR_PLUGIN_VERSION_VALUE: &str = "copilot-chat/0.35.0";
const COPILOT_USER_AGENT: &str = "GitHubCopilotChat/0.35.0";
const OPENAI_INTENT_VALUE: &str = "conversation-panel";

const COPILOT_INTEGRATION_ID: HeaderName = HeaderName::from_static("copilot-integration-id");
const EDITOR_VERSION: HeaderName = HeaderName::from_static("editor-version");
const EDITOR_PLUGIN_VERSION: HeaderName = HeaderName::from_static("editor-plugin-version");
const OPENAI_INTENT: HeaderName = HeaderName::from_static("openai-intent");

pub(crate) fn api_url(secret: &Secret) -> &str {
    match secret {
        Secret::Copilot {
            api_url: Some(url), ..
        } if !url.is_empty() => url.trim_end_matches('/'),
        Secret::Copilot { .. }
        | Secret::Oauth { .. }
        | Secret::Token { .. }
        | Secret::Key { .. }
        | Secret::Devin { .. }
        | Secret::Cloudflare { .. }
        | Secret::Custom { .. } => DEFAULT_API_URL,
    }
}

// Copilot attributes requests and filters /models by Copilot-Integration-Id and editor headers.
// https://pydantic.dev/docs/ai/models/github-copilot/
pub(crate) fn apply_headers(headers: &mut HeaderMap) {
    if !headers.contains_key(&COPILOT_INTEGRATION_ID) {
        headers.insert(
            COPILOT_INTEGRATION_ID,
            HeaderValue::from_static(INTEGRATION_ID_VALUE),
        );
    }
    if !headers.contains_key(&EDITOR_VERSION) {
        headers.insert(
            EDITOR_VERSION,
            HeaderValue::from_static(EDITOR_VERSION_VALUE),
        );
    }
    if !headers.contains_key(&EDITOR_PLUGIN_VERSION) {
        headers.insert(
            EDITOR_PLUGIN_VERSION,
            HeaderValue::from_static(EDITOR_PLUGIN_VERSION_VALUE),
        );
    }
    if !headers.contains_key(&OPENAI_INTENT) {
        headers.insert(OPENAI_INTENT, HeaderValue::from_static(OPENAI_INTENT_VALUE));
    }
    if !headers.contains_key(USER_AGENT) {
        headers.insert(USER_AGENT, HeaderValue::from_static(COPILOT_USER_AGENT));
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct DeviceCodeResponse {
    pub(crate) device_code: String,
    pub(crate) user_code: String,
    #[serde(default)]
    pub(crate) verification_uri: Option<String>,
    #[serde(default)]
    pub(crate) expires_in: Option<i64>,
    #[serde(default)]
    pub(crate) interval: Option<u64>,
}

pub(crate) async fn request_device_code(
    http: &reqwest::Client,
    url: &str,
) -> Result<DeviceCodeResponse, ProviderError> {
    let body = serde_json::json!({
        "client_id": CLIENT_ID,
        "scope": OAUTH_SCOPE,
    });
    let response = http
        .post(url)
        .header(ACCEPT, "application/json")
        .header(USER_AGENT, COPILOT_USER_AGENT)
        .json(&body)
        .send()
        .await?;
    let text = oauth::read_success(response).await?;
    let issued: DeviceCodeResponse = serde_json::from_str(&text)?;
    if issued.device_code.is_empty() || issued.user_code.is_empty() {
        return Err(ProviderError::Invalid(
            "github device code response missing code".to_owned(),
        ));
    }
    Ok(issued)
}

#[derive(Deserialize)]
pub(crate) struct PollResponse {
    #[serde(default)]
    pub(crate) access_token: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) error_description: Option<String>,
    #[serde(default)]
    pub(crate) interval: Option<u64>,
}

pub(crate) async fn poll_access_token_once(
    http: &reqwest::Client,
    url: &str,
    device_code: &str,
) -> Result<PollResponse, ProviderError> {
    let body = serde_json::json!({
        "client_id": CLIENT_ID,
        "device_code": device_code,
        "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
    });
    let response = http
        .post(url)
        .header(ACCEPT, "application/json")
        .header(USER_AGENT, COPILOT_USER_AGENT)
        .json(&body)
        .send()
        .await?;
    let text = oauth::read_success(response).await?;
    Ok(serde_json::from_str(&text)?)
}

#[derive(Deserialize)]
struct ExchangeResponse {
    token: String,
    #[serde(default, deserialize_with = "lenient_i64")]
    expires_at: Option<i64>,
    #[serde(default)]
    endpoints: Option<ExchangeEndpoints>,
}

#[derive(Deserialize)]
struct ExchangeEndpoints {
    #[serde(default)]
    api: Option<String>,
}

pub(crate) async fn exchange_token(
    http: &reqwest::Client,
    exchange_url: &str,
    oauth_token: &str,
) -> Result<Secret, ProviderError> {
    let mut headers = github_auth_headers(&format!("token {oauth_token}"))?;
    apply_headers(&mut headers);
    let text = oauth::get_text(http, exchange_url, headers).await?;
    let exchanged: ExchangeResponse = serde_json::from_str(&text)?;
    if exchanged.token.is_empty() {
        return Err(ProviderError::Invalid(
            "copilot token exchange returned empty token".to_owned(),
        ));
    }
    let expires_at = exchanged
        .expires_at
        .unwrap_or_else(|| oauth::unix_now().saturating_add(DEFAULT_TOKEN_LIFETIME_SECS));
    let api_url = exchanged
        .endpoints
        .and_then(|endpoints| endpoints.api)
        .map(|url| url.trim_end_matches('/').to_owned())
        .filter(|url| !url.is_empty());
    Ok(Secret::Copilot {
        oauth_token: oauth_token.to_owned(),
        token: exchanged.token,
        expires_at,
        api_url,
    })
}

#[derive(Deserialize)]
struct UserQuotaResponse {
    #[serde(default, rename = "quota_reset_date")]
    reset_date: Option<String>,
    #[serde(default, rename = "quota_reset_date_utc")]
    reset_date_utc: Option<String>,
    #[serde(default, rename = "quota_snapshots")]
    snapshots: Option<QuotaSnapshots>,
}

#[derive(Deserialize)]
struct QuotaSnapshots {
    #[serde(default)]
    premium_interactions: Option<QuotaSnapshot>,
    #[serde(default)]
    chat: Option<QuotaSnapshot>,
    #[serde(default)]
    completions: Option<QuotaSnapshot>,
}

#[derive(Deserialize)]
struct QuotaSnapshot {
    #[serde(default)]
    unlimited: bool,
    #[serde(default, deserialize_with = "lenient_f64")]
    entitlement: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    remaining: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    percent_remaining: Option<f64>,
}

pub(crate) async fn fetch_usage(
    http: &reqwest::Client,
    user_url: &str,
    oauth_token: &str,
) -> Result<Usage, ProviderError> {
    let mut headers = github_auth_headers(&format!("token {oauth_token}"))?;
    apply_headers(&mut headers);
    let text = oauth::get_text(http, user_url, headers).await?;
    parse_usage(&text)
}

pub(crate) fn parse_usage(body: &str) -> Result<Usage, ProviderError> {
    let payload: UserQuotaResponse = serde_json::from_str(body)?;
    let reset_at = payload
        .reset_date_utc
        .as_deref()
        .or(payload.reset_date.as_deref())
        .and_then(parse_reset_date);
    let mut windows = Vec::new();
    if let Some(snapshots) = payload.snapshots {
        for (label, snapshot) in [
            ("premium", snapshots.premium_interactions),
            ("chat", snapshots.chat),
            ("completions", snapshots.completions),
        ] {
            if let Some(window) = snapshot.and_then(|snap| snapshot_window(label, &snap, reset_at))
            {
                windows.push(window);
            }
        }
    }
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "copilot usage response contained no metered quota".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

fn snapshot_window(label: &str, snapshot: &QuotaSnapshot, reset_at: Option<i64>) -> Option<Window> {
    if snapshot.unlimited {
        return None;
    }
    let used = match (
        snapshot.entitlement,
        snapshot.remaining,
        snapshot.percent_remaining,
    ) {
        (Some(entitlement), Some(remaining), _) if entitlement > 0.0 => {
            ((entitlement - remaining) / entitlement).clamp(0.0, 1.0)
        }
        (_, _, Some(percent_remaining)) => (1.0 - percent_remaining / 100.0).clamp(0.0, 1.0),
        _ => return None,
    };
    Some(Window {
        label: label.to_owned(),
        used,
        reset_at,
    })
}

fn parse_reset_date(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    parse_rfc3339(trimmed).or_else(|| parse_rfc3339(&format!("{trimmed}T00:00:00Z")))
}

#[derive(Deserialize)]
struct CopilotModelList {
    #[serde(default)]
    data: Vec<CopilotModel>,
}

#[derive(Deserialize)]
struct CopilotModel {
    id: String,
    #[serde(default)]
    model_picker_enabled: Option<bool>,
    #[serde(default)]
    capabilities: Option<CopilotCapabilities>,
}

#[derive(Deserialize)]
struct CopilotCapabilities {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    limits: Option<CopilotLimits>,
    #[serde(default)]
    supports: Option<CopilotSupports>,
}

#[derive(Deserialize)]
struct CopilotLimits {
    #[serde(default)]
    max_context_window_tokens: Option<u64>,
    #[serde(default)]
    max_output_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct CopilotSupports {
    #[serde(default)]
    vision: Option<bool>,
    #[serde(default)]
    structured_outputs: Option<bool>,
}

pub(crate) fn parse_models(body: &str) -> Result<Vec<(String, Capabilities)>, ProviderError> {
    let list: CopilotModelList = serde_json::from_str(body)?;
    Ok(list
        .data
        .into_iter()
        .filter(|model| model.model_picker_enabled != Some(false))
        .filter(|model| {
            model
                .capabilities
                .as_ref()
                .and_then(|caps| caps.kind.as_deref())
                .is_none_or(|kind| kind == "chat")
        })
        .map(|model| {
            let caps = model.capabilities.as_ref();
            let limits = caps.and_then(|c| c.limits.as_ref());
            let supports = caps.and_then(|c| c.supports.as_ref());
            let capabilities = Capabilities {
                context: limits.and_then(|l| l.max_context_window_tokens),
                max_output: limits.and_then(|l| l.max_output_tokens),
                image: supports.and_then(|s| s.vision),
                structured_output: supports.and_then(|s| s.structured_outputs),
                ..Capabilities::default()
            };
            (model.id, capabilities)
        })
        .collect())
}

fn github_auth_headers(authorization: &str) -> Result<HeaderMap, ProviderError> {
    let value = HeaderValue::from_str(authorization)
        .map_err(|_| ProviderError::Invalid("token is not a valid header value".to_owned()))?;
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, value);
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::oauth::fake::{FakeServer, Reply};

    #[tokio::test]
    async fn exchange_token_reads_session_token_expiry_and_endpoint() {
        let server = FakeServer::start(vec![Reply {
            status: 200,
            body: r#"{
                "token": "tid=abc;exp=1900000000",
                "expires_at": 1900000000,
                "endpoints": {"api": "https://api.individual.githubcopilot.com/"}
            }"#
            .to_owned(),
        }])
        .await;
        let secret = exchange_token(&reqwest::Client::new(), &server.base_url, "ghu_oauth")
            .await
            .unwrap();
        let Secret::Copilot {
            oauth_token,
            token,
            expires_at,
            api_url,
        } = secret
        else {
            panic!("expected copilot secret");
        };
        assert_eq!(oauth_token, "ghu_oauth");
        assert_eq!(token, "tid=abc;exp=1900000000");
        assert_eq!(expires_at, 1_900_000_000);
        assert_eq!(
            api_url.as_deref(),
            Some("https://api.individual.githubcopilot.com")
        );
        let requests = server.requests().await;
        assert!(requests[0].contains("authorization: token ghu_oauth"));
        assert!(requests[0].contains("copilot-integration-id: vscode-chat"));
    }

    #[test]
    fn parses_copilot_premium_quota_and_skips_unlimited_buckets() {
        let body = r#"{
            "quota_reset_date": "2026-05-01",
            "quota_snapshots": {
                "chat": {"unlimited": true, "entitlement": 0, "remaining": 0},
                "completions": {"unlimited": true, "entitlement": 0, "remaining": 0},
                "premium_interactions": {
                    "unlimited": false,
                    "entitlement": 1500,
                    "remaining": 1125,
                    "percent_remaining": 75.0
                }
            }
        }"#;
        let usage = parse_usage(body).unwrap();
        assert_eq!(usage.windows.len(), 1);
        assert_eq!(usage.windows[0].label, "premium");
        assert!((usage.windows[0].used - 0.25).abs() < 1e-6);
        assert_eq!(usage.windows[0].reset_at, Some(1_777_593_600));
    }

    #[test]
    fn parses_copilot_models_and_skips_embeddings_and_hidden_models() {
        let body = r#"{
            "data": [
                {
                    "id": "claude-sonnet-5.5",
                    "model_picker_enabled": true,
                    "capabilities": {
                        "type": "chat",
                        "limits": {
                            "max_context_window_tokens": 200000,
                            "max_output_tokens": 64000
                        },
                        "supports": {
                            "vision": true,
                            "structured_outputs": true
                        }
                    }
                },
                {
                    "id": "text-embedding-3-small",
                    "model_picker_enabled": true,
                    "capabilities": {"type": "embeddings"}
                },
                {
                    "id": "internal-model",
                    "model_picker_enabled": false,
                    "capabilities": {"type": "chat"}
                }
            ]
        }"#;
        let models = parse_models(body).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].0, "claude-sonnet-5.5");
        assert_eq!(models[0].1.context, Some(200_000));
        assert_eq!(models[0].1.max_output, Some(64_000));
        assert_eq!(models[0].1.image, Some(true));
        assert_eq!(models[0].1.structured_output, Some(true));
    }
}
