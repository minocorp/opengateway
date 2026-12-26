use std::collections::BTreeMap;

use http::HeaderMap;
use http::header::{AUTHORIZATION, HeaderValue, USER_AGENT};
use serde::{Deserialize, Deserializer};

use super::copilot;
use super::devin;
use super::oauth;
use super::usage;
use super::{
    ANTHROPIC_BETA, CHATGPT_ACCOUNT_ID, CLAUDE_CLI_USER_AGENT, CODEX_ORIGINATOR, CODEX_USER_AGENT,
    KIMI_CODE_USER_AGENT, Kind, Method, OAUTH_BETA, OPENGATEWAY_USER_AGENT, ORIGINATOR, Provider,
    ProviderError, Usage, Window,
};
use crate::account::{Account, Secret};

const ANTHROPIC_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const PLAN_USAGE_URL: &str = "https://api.kimi.ai/coding/v1/usages";
const ZAI_USAGE_URL: &str = "https://api.z.ai/api/monitor/usage/quota/limit";
// https://platform.minimax.io/docs/m-plan/usage-rules
const MINIMAX_USAGE_URL: &str = "https://api.minimax.io/backend/account/token_plan/remains_percent";
const BALANCE_URL: &str = "https://api.moonshot.ai/v1/users/me/balance";
// https://api-docs.deepseek.com/api/get-user-balance/
const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
// https://openrouter.ai/docs/api_reference/credits/get-remaining-credits
const OPENROUTER_CREDITS_URL: &str = "https://openrouter.ai/api/v1/credits";
// https://github.com/anomalyco/opencode/blob/dev/services/site/src/docs/content/console/go.mdx
const OPENCODE_USAGE_URL: &str = "https://opencode.ai/inference/go/v1/usage";
const OPENCODE_METERS: [(&str, &str); 3] =
    [("rolling", "5h"), ("weekly", "7d"), ("monthly", "1mo")];
const SUMMARY_LABEL: &str = "7d";
const MILLIS_THRESHOLD: i64 = 10_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Balance {
    pub(crate) available: f64,
    pub(crate) voucher: f64,
    pub(crate) cash: f64,
}

pub(crate) fn can_query_usage(kind: Kind) -> bool {
    kind.quota_source().can_query()
}

pub(crate) async fn query_usage(
    http: &reqwest::Client,
    account: &Account,
) -> Option<Result<Usage, ProviderError>> {
    match (account.kind.provider(), account.kind.method()) {
        (Provider::Anthropic, Method::Oauth) => {
            Some(fetch_anthropic_usage(http, ANTHROPIC_USAGE_URL, account.secret.bearer()).await)
        }
        (Provider::OpenAi, Method::Codex) => Some(
            fetch_codex_usage(
                http,
                CODEX_USAGE_URL,
                account.secret.bearer(),
                account.secret.account_id(),
            )
            .await,
        ),
        (Provider::Copilot, Method::Oauth) => {
            let Secret::Copilot { oauth_token, .. } = &account.secret else {
                return Some(Err(ProviderError::Invalid(
                    "copilot account has no copilot credential".to_owned(),
                )));
            };
            Some(copilot::fetch_usage(http, copilot::USER_URL, oauth_token).await)
        }
        (Provider::Moonshot, Method::Plan) => {
            Some(fetch_usage(http, PLAN_USAGE_URL, account.secret.bearer()).await)
        }
        (Provider::Zai, Method::Plan) => {
            Some(fetch_zai_usage(http, ZAI_USAGE_URL, account.secret.bearer()).await)
        }
        (Provider::Minimax, Method::Plan) => {
            Some(fetch_minimax_usage(http, MINIMAX_USAGE_URL, account.secret.bearer()).await)
        }
        (Provider::Opencode, Method::Plan) => {
            Some(fetch_opencode_usage(http, OPENCODE_USAGE_URL, account.secret.bearer()).await)
        }
        (Provider::Devin, Method::Oauth | Method::Token) => {
            let Secret::Devin { api_key, .. } = &account.secret else {
                return Some(Err(ProviderError::Invalid(
                    "devin account has no devin credential".to_owned(),
                )));
            };
            let primary = devin::server_url(&account.secret);
            let fallback = (primary.starts_with("https://") && primary != devin::DEFAULT_API_URL)
                .then_some(devin::DEFAULT_API_URL);
            Some(devin::fetch_usage_with_fallback(http, primary, fallback, api_key).await)
        }
        (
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
            | Provider::Perplexity
            | Provider::Custom,
            Method::Oauth
            | Method::SetupToken
            | Method::Token
            | Method::Siwc
            | Method::Codex
            | Method::Plan
            | Method::Key
            | Method::Custom,
        ) => None,
    }
}

pub(crate) async fn query_balance(
    http: &reqwest::Client,
    account: &Account,
) -> Option<Result<Balance, ProviderError>> {
    match (account.kind.provider(), account.kind.method()) {
        (Provider::Moonshot, Method::Key) => {
            Some(fetch_balance(http, BALANCE_URL, account.secret.bearer()).await)
        }
        (Provider::Deepseek, Method::Key) => {
            Some(fetch_deepseek_balance(http, DEEPSEEK_BALANCE_URL, account.secret.bearer()).await)
        }
        (Provider::Openrouter, Method::Key) => Some(
            fetch_openrouter_balance(http, OPENROUTER_CREDITS_URL, account.secret.bearer()).await,
        ),
        (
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
            | Provider::Perplexity
            | Provider::Custom,
            Method::Oauth
            | Method::SetupToken
            | Method::Token
            | Method::Siwc
            | Method::Codex
            | Method::Plan
            | Method::Key
            | Method::Custom,
        ) => None,
    }
}

fn bearer_headers(key: &str) -> Result<HeaderMap, ProviderError> {
    let value = HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| ProviderError::Invalid("key is not a valid header value".to_owned()))?;
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, value);
    Ok(headers)
}

async fn fetch_usage(http: &reqwest::Client, url: &str, key: &str) -> Result<Usage, ProviderError> {
    let mut headers = bearer_headers(key)?;
    headers.insert(USER_AGENT, HeaderValue::from_static(KIMI_CODE_USER_AGENT));
    let text = oauth::get_text(http, url, headers).await?;
    parse_usage(&text, oauth::unix_now())
}

// Claude Code reads /api/oauth/usage with the OAuth beta flag and CLI user-agent.
async fn fetch_anthropic_usage(
    http: &reqwest::Client,
    url: &str,
    access: &str,
) -> Result<Usage, ProviderError> {
    let mut headers = bearer_headers(access)?;
    headers.insert(ANTHROPIC_BETA, HeaderValue::from_static(OAUTH_BETA));
    headers.insert(USER_AGENT, HeaderValue::from_static(CLAUDE_CLI_USER_AGENT));
    let text = oauth::get_text(http, url, headers).await?;
    parse_anthropic_usage(&text)
}

// Codex reads /backend-api/wham/usage with originator and ChatGPT-Account-Id headers.
// https://github.com/openai/codex/blob/main/codex-rs/codex-api/src/rate_limits.rs
async fn fetch_codex_usage(
    http: &reqwest::Client,
    url: &str,
    access: &str,
    account_id: Option<&str>,
) -> Result<Usage, ProviderError> {
    let mut headers = bearer_headers(access)?;
    headers.insert(ORIGINATOR, HeaderValue::from_static(CODEX_ORIGINATOR));
    headers.insert(USER_AGENT, HeaderValue::from_static(CODEX_USER_AGENT));
    if let Some(id) = account_id
        && let Ok(value) = HeaderValue::from_str(id)
    {
        headers.insert(CHATGPT_ACCOUNT_ID, value);
    }
    let text = oauth::get_text(http, url, headers).await?;
    parse_codex_usage(&text, oauth::unix_now())
}

async fn fetch_zai_usage(
    http: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Usage, ProviderError> {
    let text = oauth::get_text(http, url, bearer_headers(key)?).await?;
    parse_zai_usage(&text)
}

async fn fetch_opencode_usage(
    http: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Usage, ProviderError> {
    let mut headers = bearer_headers(key)?;
    headers.insert(USER_AGENT, HeaderValue::from_static(OPENGATEWAY_USER_AGENT));
    let text = oauth::get_text(http, url, headers).await?;
    parse_opencode_usage(&text)
}

async fn fetch_minimax_usage(
    http: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Usage, ProviderError> {
    let text = oauth::get_text(http, url, bearer_headers(key)?).await?;
    parse_minimax_usage(&text, oauth::unix_now())
}

async fn fetch_balance(
    http: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Balance, ProviderError> {
    let text = oauth::get_text(http, url, bearer_headers(key)?).await?;
    parse_balance(&text)
}

async fn fetch_deepseek_balance(
    http: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Balance, ProviderError> {
    let text = oauth::get_text(http, url, bearer_headers(key)?).await?;
    parse_deepseek_balance(&text)
}

async fn fetch_openrouter_balance(
    http: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<Balance, ProviderError> {
    let text = oauth::get_text(http, url, bearer_headers(key)?).await?;
    parse_openrouter_balance(&text)
}

pub(super) fn lenient_f64<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Number(number)) => number.as_f64(),
        Some(serde_json::Value::String(text)) => text.trim().parse().ok(),
        Some(
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_),
        )
        | None => None,
    })
}

pub(super) fn lenient_i64<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Number(number)) => number.as_i64().or_else(|| {
            number.as_f64().and_then(|float| {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "timestamps and counts fit within i64 range"
                )]
                (float.is_finite() && float.fract() == 0.0).then_some(float as i64)
            })
        }),
        Some(serde_json::Value::String(text)) => text.trim().parse().ok(),
        Some(
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_),
        )
        | None => None,
    })
}

#[derive(Deserialize)]
struct UsagePayload {
    #[serde(default)]
    usage: Option<Quota>,
    #[serde(default)]
    limits: Vec<LimitItem>,
}

#[derive(Deserialize)]
struct LimitItem {
    #[serde(default)]
    detail: Option<Quota>,
    #[serde(default)]
    window: Option<Duration>,
    #[serde(flatten)]
    inline: Quota,
}

#[derive(Deserialize, Default)]
struct Duration {
    #[serde(default, deserialize_with = "lenient_f64")]
    duration: Option<f64>,
    #[serde(default, rename = "timeUnit")]
    time_unit: Option<String>,
}

#[derive(Deserialize, Default)]
struct Quota {
    #[serde(default, deserialize_with = "lenient_f64")]
    limit: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    used: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    remaining: Option<f64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default, alias = "resetAt", alias = "reset_time", alias = "resetTime")]
    reset_at: Option<String>,
    #[serde(
        default,
        alias = "resetIn",
        alias = "ttl",
        deserialize_with = "lenient_f64"
    )]
    reset_in: Option<f64>,
}

impl Quota {
    fn fraction_used(&self) -> Option<f64> {
        let limit = self.limit.filter(|limit| *limit > 0.0)?;
        let used = self
            .used
            .or_else(|| self.remaining.map(|remaining| limit - remaining))?;
        Some((used / limit).clamp(0.0, 1.0))
    }

    fn reset_at(&self, now: i64) -> Option<i64> {
        if let Some(text) = &self.reset_at {
            return parse_rfc3339(text);
        }
        let seconds = self.reset_in.filter(|seconds| *seconds > 0.0)?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "reset_in is a small positive number of seconds"
        )]
        Some(now.saturating_add(seconds as i64))
    }

    fn explicit_label(&self) -> Option<&str> {
        [&self.name, &self.title, &self.scope]
            .into_iter()
            .find_map(|value| value.as_deref().filter(|text| !text.is_empty()))
    }
}

// Field names and fallbacks follow the official client's /usage command.
// https://github.com/MoonshotAI/kimi-cli/blob/main/src/kimi_cli/ui/shell/usage.py
fn parse_usage(body: &str, now: i64) -> Result<Usage, ProviderError> {
    let payload: UsagePayload = serde_json::from_str(body)?;
    let mut windows = Vec::new();
    if let Some(summary) = &payload.usage
        && let Some(used) = summary.fraction_used()
    {
        windows.push(Window {
            label: summary.explicit_label().unwrap_or(SUMMARY_LABEL).to_owned(),
            used,
            reset_at: summary.reset_at(now),
        });
    }
    for item in &payload.limits {
        let quota = item.detail.as_ref().unwrap_or(&item.inline);
        let Some(used) = quota.fraction_used() else {
            continue;
        };
        let label = quota
            .explicit_label()
            .or_else(|| item.inline.explicit_label())
            .map(str::to_owned)
            .or_else(|| item.window.as_ref().and_then(window_label))
            .unwrap_or_else(|| format!("limit-{}", windows.len() + 1));
        windows.push(Window {
            label,
            used,
            reset_at: quota.reset_at(now),
        });
    }
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "moonshot usage response contained no quota windows".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

#[derive(Deserialize)]
struct AnthropicWindow {
    #[serde(default, deserialize_with = "lenient_f64")]
    utilization: Option<f64>,
    #[serde(default)]
    resets_at: Option<String>,
}

fn parse_anthropic_usage(body: &str) -> Result<Usage, ProviderError> {
    let payload: BTreeMap<String, serde_json::Value> = serde_json::from_str(body)?;
    let mut windows = Vec::new();
    for (key, value) in payload {
        let Some(label) = anthropic_window_label(&key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let Ok(entry) = serde_json::from_value::<AnthropicWindow>(value) else {
            continue;
        };
        let Some(utilization) = entry.utilization.filter(|v| v.is_finite()) else {
            continue;
        };
        windows.push(Window {
            label,
            used: (utilization / 100.0).clamp(0.0, 1.0),
            reset_at: entry.resets_at.as_deref().and_then(parse_rfc3339),
        });
    }
    windows.sort_by(|a, b| a.label.cmp(&b.label));
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "anthropic usage response contained no quota windows".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

fn anthropic_window_label(key: &str) -> Option<String> {
    if key == "five_hour" {
        Some("5h".to_owned())
    } else if key == "seven_day" {
        Some("7d".to_owned())
    } else if let Some(family) = key.strip_prefix("seven_day_")
        && !family.is_empty()
        && family != "oauth_apps"
    {
        Some(format!("7d_{family}"))
    } else {
        None
    }
}

#[derive(Deserialize)]
struct CodexUsagePayload {
    #[serde(default)]
    rate_limit: Option<CodexRateLimit>,
    #[serde(default)]
    additional_rate_limits: Vec<CodexAdditionalLimit>,
}

#[derive(Deserialize)]
struct CodexAdditionalLimit {
    #[serde(default)]
    metered_feature: Option<String>,
    #[serde(default)]
    limit_name: Option<String>,
    #[serde(default)]
    rate_limit: Option<CodexRateLimit>,
}

#[derive(Deserialize)]
struct CodexRateLimit {
    #[serde(default)]
    primary_window: Option<CodexWindow>,
    #[serde(default)]
    secondary_window: Option<CodexWindow>,
}

#[derive(Deserialize)]
struct CodexWindow {
    #[serde(default, deserialize_with = "lenient_f64")]
    used_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    limit_window_seconds: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    reset_at: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    reset_after_seconds: Option<i64>,
}

fn parse_codex_usage(body: &str, now: i64) -> Result<Usage, ProviderError> {
    let payload: CodexUsagePayload = serde_json::from_str(body)?;
    let mut windows = Vec::new();
    if let Some(limit) = &payload.rate_limit {
        push_codex_limit(&mut windows, None, limit, now);
    }
    for extra in &payload.additional_rate_limits {
        let Some(limit) = &extra.rate_limit else {
            continue;
        };
        let suffix = extra
            .metered_feature
            .as_deref()
            .or(extra.limit_name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| name.to_ascii_lowercase().replace(' ', "_"));
        push_codex_limit(&mut windows, suffix.as_deref(), limit, now);
    }
    windows.sort_by(|a, b| a.label.cmp(&b.label));
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "codex usage response contained no quota windows".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

fn push_codex_limit(
    windows: &mut Vec<Window>,
    suffix: Option<&str>,
    limit: &CodexRateLimit,
    now: i64,
) {
    for (slot, entry) in [
        ("primary", &limit.primary_window),
        ("secondary", &limit.secondary_window),
    ] {
        let Some(window) = entry else {
            continue;
        };
        let Some(percent) = window.used_percent.filter(|v| v.is_finite()) else {
            continue;
        };
        let duration = window
            .limit_window_seconds
            .filter(|secs| *secs > 0)
            .map_or_else(|| slot.to_owned(), |secs| usage::window_label(secs / 60));
        let label = match suffix {
            Some(name) if name != "codex" => format!("{duration}_{name}"),
            Some(_) | None => duration,
        };
        let reset_at = window.reset_at.filter(|ts| *ts > 0).or_else(|| {
            window
                .reset_after_seconds
                .filter(|secs| *secs > 0)
                .map(|secs| now.saturating_add(secs))
        });
        windows.push(Window {
            label,
            used: (percent / 100.0).clamp(0.0, 1.0),
            reset_at,
        });
    }
}

#[derive(Deserialize)]
struct ZaiUsagePayload {
    #[serde(default, deserialize_with = "lenient_i64")]
    code: Option<i64>,
    #[serde(default)]
    success: Option<bool>,
    #[serde(default)]
    msg: Option<String>,
    #[serde(default)]
    data: Option<ZaiUsageData>,
    #[serde(default)]
    limits: Vec<ZaiLimitItem>,
}

#[derive(Deserialize)]
struct ZaiUsageData {
    #[serde(default)]
    limits: Vec<ZaiLimitItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ZaiLimitItem {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient_i64")]
    unit: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    number: Option<i64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    usage: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    current_value: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    percentage: Option<f64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    next_reset_time: Option<i64>,
}

// GLM Coding Plan monitor API unit codes: 1=days, 3=hours, 5=months, 6=weeks;
// TIME_LIMIT tracks MCP tool calls and nextResetTime is Unix epoch milliseconds.
fn parse_zai_usage(body: &str) -> Result<Usage, ProviderError> {
    let payload: ZaiUsagePayload = serde_json::from_str(body)?;
    if payload.success == Some(false) || payload.code.is_some_and(|code| code != 0 && code != 200) {
        let message = payload
            .msg
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| "z.ai usage API returned an error".to_owned());
        return Err(ProviderError::Invalid(message));
    }
    let items = payload
        .data
        .map(|data| data.limits)
        .filter(|limits| !limits.is_empty())
        .unwrap_or(payload.limits);
    let mut windows = Vec::new();
    for item in items {
        let used = item
            .percentage
            .filter(|v| v.is_finite())
            .map(|p| (p / 100.0).clamp(0.0, 1.0))
            .or_else(|| {
                let limit = item.usage.filter(|v| v.is_finite() && *v > 0.0)?;
                let current = item.current_value.filter(|v| v.is_finite()).unwrap_or(0.0);
                Some((current / limit).clamp(0.0, 1.0))
            });
        let Some(used) = used else {
            continue;
        };
        let span = zai_span(item.unit, item.number)
            .unwrap_or_else(|| format!("limit-{}", windows.len() + 1));
        let label = if item.kind.as_deref() == Some("TIME_LIMIT") {
            format!("{span}_mcp")
        } else {
            span
        };
        let reset_at = item
            .next_reset_time
            .filter(|ts| *ts > 0)
            .map(|ts| if ts > MILLIS_THRESHOLD { ts / 1000 } else { ts });
        windows.push(Window {
            label,
            used,
            reset_at,
        });
    }
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "z.ai usage response contained no quota windows".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

fn zai_span(unit: Option<i64>, number: Option<i64>) -> Option<String> {
    let count = number.filter(|n| *n > 0)?;
    match unit? {
        1 => Some(format!("{count}d")),
        3 => Some(format!("{count}h")),
        5 => Some(format!("{count}mo")),
        6 => Some(format!("{}d", count.saturating_mul(7))),
        _ => None,
    }
}

fn window_label(window: &Duration) -> Option<String> {
    let duration = window.duration.filter(|duration| *duration > 0.0)?;
    let unit = window.time_unit.as_deref().unwrap_or_default();
    #[expect(
        clippy::cast_possible_truncation,
        reason = "window durations are small positive numbers"
    )]
    let count = duration as i64;
    let minutes = if unit.contains("SECOND") {
        if count % 60 != 0 {
            return Some(format!("{count}s"));
        }
        count / 60
    } else if unit.contains("MINUTE") {
        count
    } else if unit.contains("HOUR") {
        count.saturating_mul(60)
    } else if unit.contains("DAY") {
        count.saturating_mul(1440)
    } else if unit.contains("WEEK") {
        count.saturating_mul(7 * 1440)
    } else if unit.contains("MONTH") {
        return Some(format!("{count}mo"));
    } else {
        return None;
    };
    Some(match minutes {
        m if m % 1440 == 0 => format!("{}d", m / 1440),
        m if m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    })
}

#[derive(Deserialize)]
struct OpencodeUsagePayload {
    usage: BTreeMap<String, OpencodeMeter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpencodeMeter {
    status: Option<String>,
    percent: Option<f64>,
    resets_at: Option<String>,
}

fn parse_opencode_usage(body: &str) -> Result<Usage, ProviderError> {
    let payload: OpencodeUsagePayload = serde_json::from_str(body)?;
    let windows: Vec<Window> = OPENCODE_METERS
        .iter()
        .filter_map(|(meter, label)| {
            let meter = payload.usage.get(*meter)?;
            let used = if meter.status.as_deref() == Some("rate-limited") {
                1.0
            } else {
                (meter.percent.filter(|v| v.is_finite())? / 100.0).clamp(0.0, 1.0)
            };
            Some(Window {
                label: (*label).to_owned(),
                used,
                reset_at: meter.resets_at.as_deref().and_then(parse_rfc3339),
            })
        })
        .collect();
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "opencode usage response contained no limits".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

pub(super) fn parse_rfc3339(text: &str) -> Option<i64> {
    let (date, time) = text.split_once(['T', 't', ' '])?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    let (clock, offset_secs) = split_offset(time)?;
    let mut clock = clock.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.split('.').next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs)
}

fn split_offset(time: &str) -> Option<(&str, i64)> {
    if let Some(clock) = time.strip_suffix(['Z', 'z']) {
        return Some((clock, 0));
    }
    let position = time.rfind(['+', '-'])?;
    let (clock, offset) = time.split_at(position);
    let sign = if offset.starts_with('-') { -1 } else { 1 };
    let (hours, minutes) = offset.get(1..)?.split_once(':')?;
    let seconds = hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60;
    Some((clock, sign * seconds))
}

// https://howardhinnant.github.io/date_algorithms.html#days_from_civil
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[derive(Deserialize)]
struct BalancePayload {
    data: BalanceData,
}

#[derive(Deserialize)]
struct BalanceData {
    #[serde(rename = "available_balance")]
    available: f64,
    #[serde(rename = "voucher_balance")]
    voucher: f64,
    #[serde(rename = "cash_balance")]
    cash: f64,
}

fn parse_balance(body: &str) -> Result<Balance, ProviderError> {
    let payload: BalancePayload = serde_json::from_str(body)?;
    Ok(Balance {
        available: payload.data.available,
        voucher: payload.data.voucher,
        cash: payload.data.cash,
    })
}

// https://platform.minimax.io/docs/m-plan/usage-rules
#[derive(Deserialize)]
struct MinimaxUsagePayload {
    #[serde(default)]
    base_resp: Option<MinimaxBaseResp>,
    #[serde(default)]
    model_remains: Vec<MinimaxModelRemain>,
}

#[derive(Deserialize)]
struct MinimaxBaseResp {
    #[serde(default, deserialize_with = "lenient_i64")]
    status_code: Option<i64>,
    #[serde(default)]
    status_msg: Option<String>,
}

#[derive(Deserialize)]
struct MinimaxModelRemain {
    #[serde(default)]
    model_name: Option<String>,
    #[serde(default, deserialize_with = "lenient_percent")]
    current_interval_used_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    current_interval_status: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    end_time: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    remains_time: Option<i64>,
    #[serde(default, deserialize_with = "lenient_percent")]
    current_weekly_used_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    current_weekly_status: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    weekly_end_time: Option<i64>,
    #[serde(default, deserialize_with = "lenient_i64")]
    weekly_remains_time: Option<i64>,
}

fn lenient_percent<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Number(number)) => number.as_f64(),
        Some(serde_json::Value::String(text)) => {
            text.trim().trim_end_matches('%').trim().parse().ok()
        }
        Some(
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_),
        )
        | None => None,
    })
}

fn normalize_timestamp(ts: Option<i64>) -> Option<i64> {
    ts.filter(|value| *value > 0).map(|value| {
        if value > MILLIS_THRESHOLD {
            value / 1000
        } else {
            value
        }
    })
}

// MiniMax M Plan statuses: 1 active, 2 exhausted, 3 no limit; timestamps are epoch milliseconds.
// https://platform.minimax.io/docs/m-plan/usage-rules
fn parse_minimax_usage(body: &str, now: i64) -> Result<Usage, ProviderError> {
    let payload: MinimaxUsagePayload = serde_json::from_str(body)?;
    if let Some(base) = &payload.base_resp
        && base.status_code.is_some_and(|code| code != 0)
    {
        let message = base
            .status_msg
            .as_deref()
            .filter(|msg| !msg.trim().is_empty())
            .unwrap_or("minimax usage API returned an error");
        return Err(ProviderError::Invalid(message.to_owned()));
    }
    let mut windows = Vec::new();
    for item in &payload.model_remains {
        let suffix = item
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("general"))
            .map(|name| name.to_ascii_lowercase().replace(' ', "_"));
        for (base_label, status, percent, end_time, remains_time) in [
            (
                "5h",
                item.current_interval_status,
                item.current_interval_used_percent,
                item.end_time,
                item.remains_time,
            ),
            (
                "7d",
                item.current_weekly_status,
                item.current_weekly_used_percent,
                item.weekly_end_time,
                item.weekly_remains_time,
            ),
        ] {
            if status == Some(3) {
                continue;
            }
            let used = if status == Some(2) {
                Some(1.0)
            } else {
                percent
                    .filter(|v| v.is_finite())
                    .map(|p| (p / 100.0).clamp(0.0, 1.0))
            };
            let Some(used) = used else {
                continue;
            };
            let reset_at = normalize_timestamp(end_time).or_else(|| {
                remains_time
                    .filter(|ms| *ms > 0)
                    .map(|ms| now.saturating_add(ms / 1000))
            });
            let label = match &suffix {
                Some(name) => format!("{base_label}_{name}"),
                None => base_label.to_owned(),
            };
            windows.push(Window {
                label,
                used,
                reset_at,
            });
        }
    }
    if windows.is_empty() {
        return Err(ProviderError::Invalid(
            "minimax usage response contained no quota windows".to_owned(),
        ));
    }
    Ok(Usage { windows })
}

// https://api-docs.deepseek.com/api/get-user-balance/
#[derive(Deserialize)]
struct DeepseekBalancePayload {
    #[serde(default)]
    balance_infos: Vec<DeepseekBalanceInfo>,
}

#[derive(Deserialize)]
struct DeepseekBalanceInfo {
    #[serde(default)]
    currency: Option<String>,
    #[serde(default, deserialize_with = "lenient_f64")]
    total_balance: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    granted_balance: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    topped_up_balance: Option<f64>,
}

fn parse_deepseek_balance(body: &str) -> Result<Balance, ProviderError> {
    let payload: DeepseekBalancePayload = serde_json::from_str(body)?;
    let info = payload
        .balance_infos
        .iter()
        .find(|entry| entry.currency.as_deref() == Some("USD"))
        .or_else(|| payload.balance_infos.first())
        .ok_or_else(|| {
            ProviderError::Invalid("deepseek balance response contained no balances".to_owned())
        })?;
    let available = info
        .total_balance
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            ProviderError::Invalid("deepseek balance response missing total_balance".to_owned())
        })?;
    Ok(Balance {
        available,
        voucher: info
            .granted_balance
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        cash: info
            .topped_up_balance
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
    })
}

// https://openrouter.ai/docs/api_reference/credits/get-remaining-credits
#[derive(Deserialize)]
struct OpenrouterCreditsPayload {
    data: OpenrouterCreditsData,
}

#[derive(Deserialize)]
struct OpenrouterCreditsData {
    #[serde(default, deserialize_with = "lenient_f64")]
    total_credits: Option<f64>,
    #[serde(default, deserialize_with = "lenient_f64")]
    total_usage: Option<f64>,
}

fn parse_openrouter_balance(body: &str) -> Result<Balance, ProviderError> {
    let payload: OpenrouterCreditsPayload = serde_json::from_str(body)?;
    let total = payload
        .data
        .total_credits
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            ProviderError::Invalid("openrouter credits response missing total_credits".to_owned())
        })?;
    let usage = payload
        .data
        .total_usage
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let available = (total - usage).max(0.0);
    Ok(Balance {
        available,
        voucher: 0.0,
        cash: available,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Secret, State};
    use crate::provider::Kind;
    use crate::provider::oauth::fake::{FakeServer, Reply};

    const NOW: i64 = 1_766_000_000;

    #[test]
    fn parses_usage_summary_and_window_limits() {
        let body = r#"{
          "usage": {"limit": "100", "used": "25", "remaining": "75", "resetTime": "2025-12-23T05:24:18.443553353Z"},
          "limits": [
            {"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
             "detail": {"limit": "100", "remaining": "40", "resetTime": "2025-12-18T10:00:00Z"}},
            {"window": {"duration": 1, "timeUnit": "TIME_UNIT_DAY"},
             "detail": {"limit": 10, "used": 10, "reset_in": 3600}}
          ]
        }"#;
        let usage = parse_usage(body, NOW).unwrap();
        let labels: Vec<_> = usage.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["7d", "5h", "1d"]);
        assert!((usage.windows[0].used - 0.25).abs() < 1e-9);
        assert!((usage.windows[1].used - 0.6).abs() < 1e-9);
        assert!((usage.windows[2].used - 1.0).abs() < 1e-9);
        assert_eq!(usage.windows[0].reset_at, Some(1_766_467_458));
        assert_eq!(usage.windows[1].reset_at, Some(1_766_052_000));
        assert_eq!(usage.windows[2].reset_at, Some(NOW + 3600));
    }

    #[test]
    fn named_limits_use_their_name_and_inline_fields_work() {
        let body = r#"{"limits":[{"name":"Weekly","limit":50,"used":5}]}"#;
        let usage = parse_usage(body, NOW).unwrap();
        assert_eq!(usage.windows.len(), 1);
        assert_eq!(usage.windows[0].label, "Weekly");
    }

    #[test]
    fn limits_without_a_positive_limit_are_rejected_as_empty() {
        let body = r#"{"limits":[{"detail":{"limit":0,"used":0}},{"detail":{"name":"x"}}]}"#;
        assert!(matches!(
            parse_usage(body, NOW),
            Err(ProviderError::Invalid(_))
        ));
    }

    #[test]
    fn parses_rfc3339_timestamps() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339("2025-12-23T05:24:18.443553353Z"),
            Some(1_766_467_458)
        );
        assert_eq!(
            parse_rfc3339("2025-12-23T14:24:18+09:00"),
            Some(1_766_467_458)
        );
        assert_eq!(
            parse_rfc3339("2000-02-29T00:00:00-01:30"),
            Some(951_782_400 + 5400)
        );
        assert_eq!(parse_rfc3339("garbage"), None);
        assert_eq!(parse_rfc3339("2025-13-01T00:00:00Z"), None);
    }

    #[test]
    fn labels_windows_like_the_other_providers() {
        let label = |duration, unit: &str| {
            window_label(&Duration {
                duration: Some(duration),
                time_unit: Some(unit.to_owned()),
            })
        };
        assert_eq!(label(300.0, "TIME_UNIT_MINUTE").as_deref(), Some("5h"));
        assert_eq!(label(45.0, "TIME_UNIT_MINUTE").as_deref(), Some("45m"));
        assert_eq!(label(2.0, "TIME_UNIT_HOUR").as_deref(), Some("2h"));
        assert_eq!(label(7.0, "TIME_UNIT_DAY").as_deref(), Some("7d"));
        assert_eq!(label(30.0, "TIME_UNIT_SECOND").as_deref(), Some("30s"));
        assert_eq!(label(1.0, "TIME_UNIT_WEEK").as_deref(), Some("7d"));
        assert_eq!(label(1.0, "TIME_UNIT_MONTH").as_deref(), Some("1mo"));
        assert_eq!(label(1.0, "TIME_UNIT_FORTNIGHT"), None);
    }

    #[test]
    fn parses_balance_response() {
        let body = r#"{"code":0,"data":{"available_balance":49.58,"voucher_balance":46.58,"cash_balance":3.0},"scode":"0x0","status":true}"#;
        assert_eq!(
            parse_balance(body).unwrap(),
            Balance {
                available: 49.58,
                voucher: 46.58,
                cash: 3.0
            }
        );
        assert!(parse_balance(r#"{"error":{"message":"x"}}"#).is_err());
    }

    fn account(kind: Kind) -> Account {
        Account {
            id: crate::id::AccountId::from_stored("acc_test".to_owned()),
            name: "a".to_owned(),
            kind,
            secret: Secret::Key {
                key: "sk-test".to_owned(),
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 0,
        }
    }

    #[tokio::test]
    async fn only_moonshot_accounts_have_quota_queries() {
        let http = reqwest::Client::new();
        let openai = account(Kind::new(Provider::OpenAi, Method::Key).unwrap());
        assert!(query_usage(&http, &openai).await.is_none());
        assert!(query_balance(&http, &openai).await.is_none());
        let key = account(Kind::new(Provider::Moonshot, Method::Key).unwrap());
        assert!(query_usage(&http, &key).await.is_none());
        let plan = account(Kind::new(Provider::Moonshot, Method::Plan).unwrap());
        assert!(query_balance(&http, &plan).await.is_none());
    }

    #[tokio::test]
    async fn usage_request_sends_bearer_key_and_kimi_user_agent() {
        let server = FakeServer::start(vec![Reply {
            status: 200,
            body: r#"{"usage":{"limit":10,"used":1}}"#.to_owned(),
        }])
        .await;
        let usage = fetch_usage(
            &reqwest::Client::new(),
            &format!("{}/v1/usages", server.base_url),
            "sk-test",
        )
        .await
        .unwrap();
        assert_eq!(usage.windows.len(), 1);
        let requests = server.requests().await;
        let lower = requests[0].to_lowercase();
        assert!(lower.contains("authorization: bearer sk-test"));
        assert!(lower.contains("user-agent: claude-code/1.0"));
    }

    #[test]
    fn parses_opencode_go_meters() {
        let body = r#"{
          "usage": {
            "rolling": { "status": "ok", "percent": 30, "resetsAt": "2026-11-21T15:00:00.000Z" },
            "weekly": { "status": "rate-limited", "percent": 99, "resetsAt": "2026-11-23T00:00:00.000Z" },
            "monthly": { "status": "ok", "percent": 50, "resetsAt": "2026-12-01T00:00:00.000Z" }
          }
        }"#;
        let usage = parse_opencode_usage(body).unwrap();
        let windows: Vec<_> = usage
            .windows
            .iter()
            .map(|w| (w.label.as_str(), w.used, w.reset_at))
            .collect();
        assert_eq!(
            windows,
            [
                ("5h", 0.3, Some(1_795_273_200)),
                ("7d", 1.0, Some(1_795_392_000)),
                ("1mo", 0.5, Some(1_796_083_200)),
            ]
        );
        assert!(parse_opencode_usage(r#"{"usage":{}}"#).is_err());
    }

    #[tokio::test]
    async fn opencode_usage_request_sends_bearer_key_and_gateway_user_agent() {
        let server = FakeServer::start(vec![Reply {
            status: 200,
            body: r#"{"usage":{"rolling":{"status":"ok","percent":0}}}"#.to_owned(),
        }])
        .await;
        let usage = fetch_opencode_usage(
            &reqwest::Client::new(),
            &format!("{}/v1/usage", server.base_url),
            "sk-test",
        )
        .await
        .unwrap();
        assert_eq!(usage.windows.len(), 1);
        let requests = server.requests().await;
        let lower = requests[0].to_lowercase();
        assert!(lower.contains("authorization: bearer sk-test"));
        assert!(lower.contains("user-agent: opengateway/"));
    }

    #[test]
    fn parses_zai_plan_token_and_mcp_limits() {
        let body = r#"{
          "code": 200,
          "success": true,
          "data": {
            "limits": [
              {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 42, "nextResetTime": 1766500000000},
              {"type": "TOKENS_LIMIT", "unit": 6, "number": 1, "usage": 1000, "currentValue": 250, "nextResetTime": 1766900000},
              {"type": "TIME_LIMIT", "unit": 5, "number": 1, "percentage": 15}
            ]
          }
        }"#;
        let usage = parse_zai_usage(body).unwrap();
        let labels: Vec<_> = usage.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["5h", "7d", "1mo_mcp"]);
        assert!((usage.windows[0].used - 0.42).abs() < 1e-9);
        assert_eq!(usage.windows[0].reset_at, Some(1_766_500_000));
        assert!((usage.windows[1].used - 0.25).abs() < 1e-9);
        assert_eq!(usage.windows[1].reset_at, Some(1_766_900_000));
        assert!((usage.windows[2].used - 0.15).abs() < 1e-9);
    }

    #[test]
    fn parses_anthropic_oauth_usage_to_header_matching_labels() {
        let body = r#"{
          "five_hour": {"utilization": 38.0, "resets_at": "2025-12-23T05:24:18Z"},
          "seven_day": {"utilization": 12.5, "resets_at": "2025-12-28T00:00:00Z"},
          "seven_day_opus": {"utilization": 50.0, "resets_at": "2025-12-28T00:00:00Z"},
          "seven_day_sonnet": null
        }"#;
        let usage = parse_anthropic_usage(body).unwrap();
        let labels: Vec<_> = usage.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["5h", "7d", "7d_opus"]);
        assert!((usage.windows[0].used - 0.38).abs() < 1e-9);
        assert_eq!(usage.windows[0].reset_at, Some(1_766_467_458));
        assert!((usage.windows[2].used - 0.50).abs() < 1e-9);
    }

    #[test]
    fn parses_codex_wham_usage_to_header_matching_labels() {
        let body = r#"{
          "rate_limit": {
            "primary_window": {"used_percent": 18, "limit_window_seconds": 18000, "reset_at": 1766500000},
            "secondary_window": {"used_percent": 9, "limit_window_seconds": 604800, "reset_after_seconds": 3600}
          },
          "additional_rate_limits": [
            {
              "metered_feature": "spark",
              "rate_limit": {
                "primary_window": {"used_percent": 60, "limit_window_seconds": 18000, "reset_at": 1766500000}
              }
            }
          ]
        }"#;
        let usage = parse_codex_usage(body, NOW).unwrap();
        let labels: Vec<_> = usage.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["5h", "5h_spark", "7d"]);
        assert!((usage.windows[0].used - 0.18).abs() < 1e-9);
        assert!((usage.windows[1].used - 0.60).abs() < 1e-9);
        assert_eq!(usage.windows[2].reset_at, Some(NOW + 3600));
    }

    #[tokio::test]
    async fn balance_http_error_keeps_status() {
        let server = FakeServer::start(vec![Reply {
            status: 401,
            body: r#"{"error":{"message":"invalid key"}}"#.to_owned(),
        }])
        .await;
        let error = fetch_balance(&reqwest::Client::new(), &server.base_url, "k")
            .await
            .unwrap_err();
        assert!(matches!(error, ProviderError::Status { status: 401, .. }));
    }

    #[test]
    fn parses_minimax_m_plan_interval_and_weekly_windows() {
        let body = r#"{
          "model_remains": [
            {
              "model_name": "general",
              "current_interval_used_percent": "8%",
              "current_interval_status": 1,
              "end_time": 1796731215319,
              "remains_time": 1553506,
              "current_weekly_used_percent": "19%",
              "current_weekly_status": 1,
              "weekly_end_time": 1797274352477,
              "weekly_remains_time": 544690664
            },
            {
              "model_name": "MiniMax-M2.5",
              "current_interval_used_percent": "40%",
              "current_interval_status": 2,
              "remains_time": 300000,
              "current_weekly_status": 3
            }
          ],
          "base_resp": {"status_code": 0, "status_msg": "success"}
        }"#;
        let usage = parse_minimax_usage(body, NOW).unwrap();
        let labels: Vec<_> = usage.windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["5h", "7d", "5h_minimax-m2.5"]);
        assert!((usage.windows[0].used - 0.08).abs() < 1e-9);
        assert_eq!(usage.windows[0].reset_at, Some(1_796_731_215));
        assert!((usage.windows[1].used - 0.19).abs() < 1e-9);
        assert_eq!(usage.windows[1].reset_at, Some(1_797_274_352));
        assert!((usage.windows[2].used - 1.0).abs() < 1e-9);
        assert_eq!(usage.windows[2].reset_at, Some(NOW + 300));
    }

    #[test]
    fn minimax_usage_error_propagates_base_resp_message() {
        let body = r#"{"base_resp":{"status_code":1004,"status_msg":"invalid api key"}}"#;
        let err = parse_minimax_usage(body, NOW).unwrap_err();
        assert!(matches!(err, ProviderError::Invalid(msg) if msg.contains("invalid api key")));
    }

    #[test]
    fn deepseek_balance_prefers_usd_and_parses_string_amounts() {
        let body = r#"{
          "is_available": true,
          "balance_infos": [
            {"currency": "CNY", "total_balance": "50.00", "granted_balance": "5.00", "topped_up_balance": "45.00"},
            {"currency": "USD", "total_balance": "110.50", "granted_balance": "10.25", "topped_up_balance": "100.25"}
          ]
        }"#;
        let balance = parse_deepseek_balance(body).unwrap();
        assert!((balance.available - 110.50).abs() < 1e-9);
        assert!((balance.voucher - 10.25).abs() < 1e-9);
        assert!((balance.cash - 100.25).abs() < 1e-9);
    }

    #[test]
    fn openrouter_balance_computes_remaining_credits() {
        let body = r#"{"data":{"total_credits":100.5,"total_usage":25.75}}"#;
        let balance = parse_openrouter_balance(body).unwrap();
        assert!((balance.available - 74.75).abs() < 1e-9);
        assert!((balance.voucher - 0.0).abs() < 1e-9);
        assert!((balance.cash - 74.75).abs() < 1e-9);
    }
}
