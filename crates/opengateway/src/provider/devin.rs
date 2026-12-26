use std::collections::BTreeMap;

use http::HeaderMap;
use http::header::{ACCEPT, ACCEPT_ENCODING, CONTENT_TYPE, HeaderName, HeaderValue};
use proto::devin::{
    CliModelConfig, Metadata, ModelFamily, decode_get_cli_model_configs_response,
    decode_get_user_jwt_response, encode_get_cli_model_configs_request,
    encode_get_user_jwt_request,
};
use proto::ir::Effort;
use serde::Deserialize;

use super::oauth;
use super::quota::{lenient_f64, lenient_i64, parse_rfc3339};
use super::{ProviderError, Usage, Window};
use crate::account::Secret;
use crate::catalog::{Capabilities, Lane, Route};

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

const DEVIN_UNSUPPORTED: [&str; 2] = ["custom_tools", "mid_conversation_system"];
const EFFORT_ORDER: [Effort; 7] = [
    Effort::None,
    Effort::Minimal,
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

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
        | Secret::Copilot { .. }
        | Secret::Oauth { .. }
        | Secret::Token { .. }
        | Secret::Key { .. }
        | Secret::Cloudflare { .. }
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
    Ok(fold_models(configs))
}

struct ParsedAxes {
    effort: Option<Effort>,
    fast: bool,
    thinking: Option<bool>,
    extra: Vec<(String, String)>,
}

fn parse_family_axes(family: &ModelFamily) -> ParsedAxes {
    let mut effort = None;
    let mut fast = false;
    let mut thinking = None;
    let mut extra = Vec::new();
    for entry in &family.entries {
        let key = entry.key.trim().to_ascii_lowercase();
        let name = entry.name.trim().to_ascii_lowercase();
        match key.as_str() {
            "reasoning effort" | "effort" => {
                effort = parse_effort_label(&name);
                if matches!(name.as_str(), "none" | "no thinking" | "off" | "disabled") {
                    thinking = Some(false);
                }
            }
            "fast mode" | "fast" => {
                fast = entry.order > 0
                    || matches!(name.as_str(), "fast" | "on" | "yes" | "true" | "priority");
            }
            "thinking" => {
                thinking = Some(
                    entry.order > 0
                        || matches!(
                            name.as_str(),
                            "thinking" | "on" | "yes" | "true" | "enabled"
                        ),
                );
            }
            _ => {
                if entry.order > 0 {
                    extra.push((key, name));
                }
            }
        }
    }
    extra.sort();
    ParsedAxes {
        effort,
        fast,
        thinking,
        extra,
    }
}

fn parse_effort_label(label: &str) -> Option<Effort> {
    match label {
        "none" | "no thinking" | "off" | "disabled" => Some(Effort::None),
        "minimal" => Some(Effort::Minimal),
        "low" => Some(Effort::Low),
        "medium" => Some(Effort::Medium),
        "high" => Some(Effort::High),
        "xhigh" | "extra high" => Some(Effort::Xhigh),
        "max" => Some(Effort::Max),
        _ => None,
    }
}

fn strip_variant_suffix(uid: &str, axes: &ParsedAxes) -> String {
    let mut base = uid;
    if axes.fast {
        base = base
            .strip_suffix("-fast")
            .or_else(|| base.strip_suffix("-priority"))
            .unwrap_or(base);
    }
    if let Some(effort) = axes.effort {
        let suffix = format!("-{}", effort.as_str());
        if let Some(stripped) = base.strip_suffix(&suffix) {
            base = stripped;
        }
    }
    if axes.thinking == Some(true)
        && let Some(stripped) = base.strip_suffix("-thinking")
    {
        base = stripped;
    }
    base.to_owned()
}

fn restore_gpt_dot(base: &str, label: &str) -> String {
    let Some(rest) = base.strip_prefix("gpt-") else {
        return base.to_owned();
    };
    let mut parts = rest.splitn(3, '-');
    let (Some(major), Some(minor)) = (parts.next(), parts.next()) else {
        return base.to_owned();
    };
    if !major.chars().all(|c| c.is_ascii_digit())
        || !minor.chars().all(|c| c.is_ascii_digit())
        || major.is_empty()
        || minor.is_empty()
    {
        return base.to_owned();
    }
    let dotted = format!("{major}.{minor}");
    if !label.contains(&dotted) {
        return base.to_owned();
    }
    match parts.next() {
        Some(tail) => format!("gpt-{dotted}-{tail}"),
        None => format!("gpt-{dotted}"),
    }
}

type FamilyKey = (String, Vec<(String, String)>);
type FamilyMembers = Vec<(CliModelConfig, ParsedAxes)>;

fn fold_models(configs: Vec<CliModelConfig>) -> Vec<(String, Capabilities)> {
    let mut grouped: BTreeMap<FamilyKey, FamilyMembers> = BTreeMap::new();
    let mut standalone = Vec::new();

    for config in configs
        .into_iter()
        .filter(|c| !c.disabled && !c.uid.trim().is_empty())
    {
        let has_family = config
            .family
            .as_ref()
            .is_some_and(|f| !f.label.trim().is_empty() && !f.entries.is_empty());
        if let Some(family) = config.family.as_ref().filter(|_| has_family) {
            let axes = parse_family_axes(family);
            let key = (family.label.trim().to_owned(), axes.extra.clone());
            grouped.entry(key).or_default().push((config, axes));
        } else {
            standalone.push(config);
        }
    }

    let mut out = Vec::new();
    for ((family_label, _), members) in grouped {
        let canonical = members.first().map_or_default(|(config, axes)| {
            let base = strip_variant_suffix(&config.uid, axes);
            restore_gpt_dot(&base, &family_label)
        });
        if canonical.is_empty() {
            continue;
        }
        let mut default = None;
        let mut lanes = Vec::with_capacity(members.len());
        let mut context: Option<u64> = None;
        let mut max_output: Option<u32> = None;
        let mut all_images = true;
        for (config, axes) in members {
            if config.family.as_ref().is_some_and(|f| f.is_default) && default.is_none() {
                default = Some(config.uid.clone());
            }
            if let Some(c) = config.context_window {
                context = Some(context.map_or(c, |cur| cur.min(c)));
            }
            if let Some(m) = config.max_output_tokens {
                max_output = Some(max_output.map_or(m, |cur| cur.min(m)));
            }
            all_images &= config.supports_images;
            let thinking = axes
                .thinking
                .unwrap_or_else(|| config.supports_thinking || axes.effort.is_some());
            lanes.push(Lane {
                effort: axes.effort,
                fast: axes.fast,
                thinking,
                model: config.uid,
            });
        }
        let efforts: Vec<String> = EFFORT_ORDER
            .iter()
            .filter(|effort| lanes.iter().any(|lane| lane.effort == Some(**effort)))
            .map(|effort| effort.as_str().to_owned())
            .collect();
        let mut thinking = Vec::new();
        if lanes.iter().any(|lane| !lane.thinking) {
            thinking.push("disabled".to_owned());
        }
        if lanes.iter().any(|lane| lane.thinking) {
            thinking.push("adaptive".to_owned());
        }
        let fast = lanes.iter().any(|lane| lane.fast);
        let caps = Capabilities {
            context,
            max_output,
            efforts: Some(efforts),
            thinking: Some(thinking),
            fast: Some(fast),
            image: Some(all_images),
            document: Some(false),
            structured_output: Some(false),
            unsupported: DEVIN_UNSUPPORTED
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            route: Route::Variants { default, lanes },
            ..Capabilities::default()
        };
        out.push((canonical, caps));
    }

    for config in standalone {
        let thinking = if config.supports_thinking {
            vec!["adaptive".to_owned()]
        } else {
            vec!["disabled".to_owned()]
        };
        let caps = Capabilities {
            context: config.context_window,
            max_output: config.max_output_tokens,
            efforts: Some(Vec::new()),
            thinking: Some(thinking),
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
        out.push((config.uid, caps));
    }

    out
}

pub(crate) async fn fetch_usage_with_fallback(
    http: &reqwest::Client,
    primary_url: &str,
    fallback_url: Option<&str>,
    api_key: &str,
) -> Result<Usage, ProviderError> {
    match fetch_usage(http, primary_url, api_key).await {
        Ok(usage) => Ok(usage),
        Err(ProviderError::Expired) => Err(ProviderError::Expired),
        Err(error) => {
            if let Some(fallback) = fallback_url {
                fetch_usage(http, fallback, api_key).await
            } else {
                Err(error)
            }
        }
    }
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
    plan_end: Option<String>,
    #[serde(default, deserialize_with = "lenient_f64")]
    daily_quota_remaining_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    weekly_quota_remaining_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    daily_quota_reset_at_unix: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    weekly_quota_reset_at_unix: Option<i64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    used_acus: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    acu_limit: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    available_prompt_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    used_prompt_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    available_flow_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    used_flow_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    available_flex_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    used_flex_credits: Option<f64>,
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
    #[serde(default, deserialize_with = "lenient_f64")]
    monthly_prompt_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    monthly_flow_credits: Option<f64>,
}

// Proto3 JSON encodes int64 values as strings and omits zero-valued numeric fields.
fn parse_user_status(body: &str) -> Result<Usage, ProviderError> {
    let payload: UserStatusResponse = serde_json::from_str(body)?;
    let Some(plan_status) = payload.user_status.and_then(|status| status.plan_status) else {
        return Err(ProviderError::Invalid(
            "devin GetUserStatus returned no planStatus".to_owned(),
        ));
    };
    let info = plan_status.plan_info.unwrap_or_default();
    let is_quota = info.billing_strategy.as_deref() == Some("BILLING_STRATEGY_QUOTA");
    let plan_end = plan_status.plan_end.as_deref().and_then(parse_rfc3339);
    let mut windows = Vec::new();
    let daily_reset = plan_status.daily_quota_reset_at_unix.filter(|ts| *ts > 0);
    if !info.hide_daily_quota
        && (is_quota
            || plan_status.daily_quota_remaining_percent.is_some()
            || daily_reset.is_some())
        && let Some(used) = remaining_to_used(
            plan_status.daily_quota_remaining_percent,
            is_quota || daily_reset.is_some(),
        )
    {
        windows.push(Window {
            label: "1d".to_owned(),
            used,
            reset_at: daily_reset,
        });
    }
    let weekly_reset = plan_status.weekly_quota_reset_at_unix.filter(|ts| *ts > 0);
    if !info.hide_weekly_quota
        && (is_quota
            || plan_status.weekly_quota_remaining_percent.is_some()
            || weekly_reset.is_some())
        && let Some(used) = remaining_to_used(
            plan_status.weekly_quota_remaining_percent,
            is_quota || weekly_reset.is_some(),
        )
    {
        windows.push(Window {
            label: "7d".to_owned(),
            used,
            reset_at: weekly_reset,
        });
    }
    push_ratio_window(
        &mut windows,
        "acu",
        plan_status.used_acus,
        plan_status.acu_limit,
        plan_end,
    );
    push_ratio_window(
        &mut windows,
        "credits",
        plan_status.used_prompt_credits,
        plan_status
            .available_prompt_credits
            .or(info.monthly_prompt_credits),
        plan_end,
    );
    push_ratio_window(
        &mut windows,
        "flow",
        plan_status.used_flow_credits,
        plan_status
            .available_flow_credits
            .or(info.monthly_flow_credits),
        plan_end,
    );
    push_ratio_window(
        &mut windows,
        "flex",
        plan_status.used_flex_credits,
        plan_status.available_flex_credits,
        plan_end,
    );
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "devin GetUserStatus returned no quota windows".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

fn push_ratio_window(
    windows: &mut Vec<Window>,
    label: &str,
    used: Option<f64>,
    limit: Option<f64>,
    reset_at: Option<i64>,
) {
    let Some(limit) = limit.filter(|value| value.is_finite() && *value > 0.0) else {
        return;
    };
    let used = used.filter(|value| value.is_finite()).unwrap_or(0.0);
    windows.push(Window {
        label: label.to_owned(),
        used: (used / limit).clamp(0.0, 1.0),
        reset_at,
    });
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
    fn folds_devin_family_lanes_and_restores_gpt_dots_only() {
        use proto::devin::ModelFamilyEntry;

        let entry = |key: &str, name: &str, order: u64| ModelFamilyEntry {
            key: key.to_owned(),
            name: name.to_owned(),
            order,
        };
        let configs = vec![
            CliModelConfig {
                uid: "gpt-6-1-sol-low".to_owned(),
                label: "GPT-6.1 Sol Low".to_owned(),
                supports_images: true,
                supports_thinking: true,
                context_window: Some(1_050_000),
                max_output_tokens: Some(128_000),
                family: Some(ModelFamily {
                    label: "GPT-6.1 Sol".to_owned(),
                    is_default: false,
                    entries: vec![entry("Reasoning Effort", "Low", 0)],
                }),
                disabled: false,
            },
            CliModelConfig {
                uid: "gpt-6-1-sol-medium".to_owned(),
                label: "GPT-6.1 Sol Medium".to_owned(),
                supports_images: true,
                supports_thinking: true,
                context_window: Some(1_050_000),
                max_output_tokens: Some(128_000),
                family: Some(ModelFamily {
                    label: "GPT-6.1 Sol".to_owned(),
                    is_default: true,
                    entries: vec![entry("Reasoning Effort", "Medium", 1)],
                }),
                disabled: false,
            },
            CliModelConfig {
                uid: "gpt-6-1-sol-high-fast".to_owned(),
                label: "GPT-6.1 Sol High Fast".to_owned(),
                supports_images: true,
                supports_thinking: true,
                context_window: Some(1_050_000),
                max_output_tokens: Some(128_000),
                family: Some(ModelFamily {
                    label: "GPT-6.1 Sol".to_owned(),
                    is_default: false,
                    entries: vec![
                        entry("Reasoning Effort", "High", 2),
                        entry("Fast Mode", "Fast", 1),
                    ],
                }),
                disabled: false,
            },
            CliModelConfig {
                uid: "claude-opus-4-6-none".to_owned(),
                label: "Claude Opus 4.6".to_owned(),
                supports_images: true,
                supports_thinking: false,
                context_window: Some(200_000),
                max_output_tokens: Some(64_000),
                family: Some(ModelFamily {
                    label: "Claude Opus 4.6".to_owned(),
                    is_default: false,
                    entries: vec![entry("Reasoning Effort", "No Thinking", 0)],
                }),
                disabled: false,
            },
            CliModelConfig {
                uid: "claude-opus-4-6-high".to_owned(),
                label: "Claude Opus 4.6 High".to_owned(),
                supports_images: true,
                supports_thinking: true,
                context_window: Some(200_000),
                max_output_tokens: Some(64_000),
                family: Some(ModelFamily {
                    label: "Claude Opus 4.6".to_owned(),
                    is_default: true,
                    entries: vec![entry("Reasoning Effort", "High", 1)],
                }),
                disabled: false,
            },
            CliModelConfig {
                uid: "swe-1-7".to_owned(),
                label: "SWE-1.7".to_owned(),
                supports_images: false,
                supports_thinking: false,
                context_window: Some(200_000),
                max_output_tokens: Some(32_000),
                family: None,
                disabled: false,
            },
        ];

        let models = fold_models(configs);
        let find = |id: &str| {
            models
                .iter()
                .find(|(m, _)| m == id)
                .map(|(_, c)| c)
                .unwrap()
        };

        let gpt = find("gpt-6.1-sol");
        assert_eq!(
            gpt.efforts,
            Some(vec!["low".into(), "medium".into(), "high".into()])
        );
        assert_eq!(gpt.fast, Some(true));
        assert_eq!(gpt.thinking, Some(vec!["adaptive".into()]));
        assert_eq!(
            gpt.route.resolve("gpt-6.1-sol", None, false, None),
            Ok("gpt-6-1-sol-medium")
        );
        assert_eq!(
            gpt.route
                .resolve("gpt-6.1-sol", Some(Effort::High), true, None),
            Ok("gpt-6-1-sol-high-fast")
        );

        let opus = find("claude-opus-4-6");
        assert_eq!(opus.efforts, Some(vec!["none".into(), "high".into()]));
        assert_eq!(
            opus.thinking,
            Some(vec!["disabled".into(), "adaptive".into()])
        );
        assert_eq!(
            opus.route.resolve(
                "claude-opus-4-6",
                None,
                false,
                Some(proto::features::ThinkingKind::Disabled)
            ),
            Ok("claude-opus-4-6-none")
        );

        let swe = find("swe-1-7");
        assert_eq!(swe.route, Route::Canonical);
        assert_eq!(swe.efforts, Some(Vec::new()));
    }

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

    #[test]
    fn parses_proto3_string_timestamps_zero_omission_and_credits() {
        let body = r#"{
          "userStatus": {
            "planStatus": {
              "planInfo": {
                "billingStrategy": "BILLING_STRATEGY_QUOTA",
                "monthlyPromptCredits": "500"
              },
              "planEnd": "2026-01-31T00:00:00Z",
              "dailyQuotaResetAtUnix": "1766500000",
              "weeklyQuotaRemainingPercent": "42.5",
              "weeklyQuotaResetAtUnix": "1766900000",
              "acuLimit": "100",
              "availableFlowCredits": 200,
              "usedFlowCredits": "50"
            }
          }
        }"#;
        let usage = parse_user_status(body).unwrap();
        let find = |label: &str| usage.windows.iter().find(|w| w.label == label).unwrap();
        assert!((find("1d").used - 1.0).abs() < 1e-9);
        assert_eq!(find("1d").reset_at, Some(1_766_500_000));
        assert!((find("7d").used - 0.575).abs() < 1e-9);
        assert_eq!(find("7d").reset_at, Some(1_766_900_000));
        assert!((find("acu").used - 0.0).abs() < 1e-9);
        assert_eq!(find("acu").reset_at, Some(1_769_817_600));
        assert!((find("credits").used - 0.0).abs() < 1e-9);
        assert!((find("flow").used - 0.25).abs() < 1e-9);
    }

    #[test]
    fn empty_user_status_returns_invalid_error() {
        assert!(matches!(
            parse_user_status("{}"),
            Err(ProviderError::Invalid(_))
        ));
        assert!(matches!(
            parse_user_status(r#"{"userStatus":{"planStatus":{}}}"#),
            Err(ProviderError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn fetch_usage_falls_back_when_primary_fails() {
        use crate::provider::oauth::fake::{FakeServer, Reply};

        let primary = FakeServer::start(vec![Reply {
            status: 404,
            body: r#"{"code":"unimplemented"}"#.to_owned(),
        }])
        .await;
        let fallback = FakeServer::start(vec![Reply {
            status: 200,
            body: r#"{"userStatus":{"planStatus":{"acuLimit":50,"usedAcus":10}}}"#.to_owned(),
        }])
        .await;
        let usage = fetch_usage_with_fallback(
            &reqwest::Client::new(),
            &primary.base_url,
            Some(&fallback.base_url),
            "devin-session-token$x",
        )
        .await
        .unwrap();
        assert_eq!(usage.windows.len(), 1);
        assert_eq!(usage.windows[0].label, "acu");
        assert!((usage.windows[0].used - 0.2).abs() < 1e-9);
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
