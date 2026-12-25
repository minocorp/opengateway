pub(crate) mod others;
pub(crate) mod sign_in;

use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use proto::{Api, translate};
use serde_json::Value;

use crate::book::{Account, Share, Shares};
use crate::decide::{AccountId, Kind, Trouble};
use sign_in::Problem;

const USER_AGENT: &str = concat!("opengateway/", env!("CARGO_PKG_VERSION"));
const ANTHROPIC_VERSION: &str = "2023-06-01";
const OAUTH_BETA: &str = "oauth-2025-04-20";
// Known when this was written, and only used where Anthropic does not say.
const NEWEST_OPUS: &str = "claude-opus-5-6";
const FIVE_HOURS: u32 = 300;
const A_WEEK: u32 = 10_080;
pub(crate) const WORDS_KEPT: usize = 300;

pub(crate) fn speaks(kind: Kind) -> Api {
    match kind {
        Kind::ClaudePlan | Kind::AnthropicKey | Kind::OtherPlan | Kind::OtherKey => Api::Messages,
        Kind::ChatGptPlan | Kind::OpenAiKey => Api::Responses,
    }
}

pub(crate) fn dialect(kind: Kind, model: &str) -> translate::Vendor {
    match kind {
        Kind::ChatGptPlan => translate::Vendor::ChatGpt,
        Kind::OpenAiKey => translate::Vendor::Responses,
        Kind::ClaudePlan | Kind::AnthropicKey => translate::Vendor::Messages,
        Kind::OtherPlan | Kind::OtherKey if model.starts_with("claude") => {
            translate::Vendor::Messages
        }
        Kind::OtherPlan | Kind::OtherKey if model.starts_with("k3") || model.contains("kimi") => {
            translate::Vendor::Kimi
        }
        Kind::OtherPlan | Kind::OtherKey => translate::Vendor::OtherMessages,
    }
}

// Reasoning comes back sealed, and only the account that wrote it can open it.
pub(crate) fn seals(kind: Kind) -> bool {
    speaks(kind) == Api::Responses
}

// Claude sends pings while it thinks, so its silence means something sooner.
pub(crate) fn longest_silence(kind: Kind) -> Duration {
    match kind {
        Kind::ClaudePlan | Kind::AnthropicKey => Duration::from_secs(90),
        Kind::ChatGptPlan | Kind::OpenAiKey | Kind::OtherPlan | Kind::OtherKey => {
            Duration::from_secs(240)
        }
    }
}

// Where the vendors are. Only tests put somebody else there.
#[derive(Debug, Clone)]
pub(crate) struct Vendors {
    pub(crate) http: reqwest::Client,
    pub(crate) anthropic: String,
    pub(crate) openai: String,
    pub(crate) openai_accounts: String,
    pub(crate) chatgpt: String,
}

impl Vendors {
    pub(crate) fn new() -> reqwest::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                // All accounts of a vendor share a connection. Answers nobody reads, of a laptop
                // that sleeps, must not hold up the others.
                .http2_initial_connection_window_size(1 << 30)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            anthropic: "https://api.anthropic.com".to_owned(),
            openai: "https://api.openai.com/v1".to_owned(),
            openai_accounts: "https://auth.openai.com".to_owned(),
            chatgpt: "https://chatgpt.com/backend-api/codex".to_owned(),
        })
    }

    fn base<'a>(&'a self, account: &'a Account) -> &'a str {
        match account.kind {
            Kind::ClaudePlan | Kind::AnthropicKey => &self.anthropic,
            Kind::ChatGptPlan => &self.chatgpt,
            Kind::OpenAiKey => &self.openai,
            Kind::OtherPlan | Kind::OtherKey => account
                .other
                .as_ref()
                .map_or("", |other| other.address.as_str()),
        }
    }

    pub(crate) fn url(&self, account: &Account) -> String {
        let base = self.base(account);
        match speaks(account.kind) {
            Api::Messages => format!("{base}/v1/messages"),
            Api::Responses => format!("{base}/responses"),
        }
    }

    fn models_url(&self, account: &Account) -> String {
        let base = self.base(account);
        match account.kind {
            // https://github.com/openai/codex/blob/main/codex-rs/codex-api/src/endpoint/models.rs
            Kind::ChatGptPlan => format!("{base}/models?client_version=0.180.0"),
            Kind::OpenAiKey => format!("{base}/models"),
            Kind::ClaudePlan | Kind::AnthropicKey | Kind::OtherPlan | Kind::OtherKey => {
                // OpenCode Go keeps its list beside the Messages address, not under it.
                let base = base
                    .strip_suffix("/go/anthropic")
                    .map_or_else(|| base.to_owned(), |inference| format!("{inference}/go"));
                format!("{base}/v1/models")
            }
        }
    }

    // The models another vendor's question can get here, the best first: Anthropic's newest Opus,
    // OpenAI's own order, or what the owner chose for another plan.
    pub(crate) async fn stand_ins(&self, account: &Account) -> Result<Vec<String>, Problem> {
        if let Some(other) = &account.other {
            return Ok(vec![other.steps_in_with.clone()]);
        }
        let mut listed = match self.models(account).await {
            // The list may be closed to a plan.
            Err(_) if account.kind == Kind::ClaudePlan => {
                vec![NEWEST_OPUS.to_owned()]
            }
            listed => listed?,
        };
        listed.sort_by_key(|model| !model.contains("opus"));
        Ok(listed)
    }
}

fn set(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(HeaderName::from_static(name), value);
    }
}

fn authorize(account: &Account, headers: &mut HeaderMap) {
    headers.remove(header::AUTHORIZATION);
    headers.remove("x-api-key");
    let token = account.sign_in.token.expose();
    if account.kind == Kind::AnthropicKey {
        set(headers, "x-api-key", token);
    } else {
        set(headers, "authorization", &format!("Bearer {token}"));
    }
    match account.kind {
        Kind::AnthropicKey | Kind::OpenAiKey | Kind::OtherPlan | Kind::OtherKey => {}
        Kind::ChatGptPlan => {
            if let Some(id) = &account.sign_in.identity {
                set(headers, "chatgpt-account-id", id);
            }
        }
        Kind::ClaudePlan => {
            let betas = text(headers, "anthropic-beta").to_owned();
            if !betas.split(',').any(|beta| beta.trim() == OAUTH_BETA) {
                let betas = [betas.as_str(), OAUTH_BETA]
                    .into_iter()
                    .filter(|beta| !beta.is_empty())
                    .collect::<Vec<_>>()
                    .join(",");
                set(headers, "anthropic-beta", &betas);
            }
        }
    }
}

const FROM_PROXIES: [&str; 9] = [
    "x-forwarded-",
    "x-original-",
    "x-envoy-",
    "x-amzn-",
    "cf-",
    "fly-",
    "tailscale-",
    "true-client-",
    "x-client-ip",
];

const OF_THIS_CONNECTION: [&str; 8] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "accept-encoding",
    "keep-alive",
    "expect",
    "upgrade",
];

// The agent's own headers with other credentials.
pub(crate) fn relayed_headers(account: &Account, from: &HeaderMap) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in from {
        let is_from_a_proxy = FROM_PROXIES
            .iter()
            .any(|prefix| name.as_str().starts_with(prefix))
            || matches!(
                name.as_str(),
                "x-real-ip" | "forwarded" | "via" | "cookie" | "cdn-loop"
            );
        if name.as_str() == TURN_STATE {
            let of_this_account = format!("{}.", account.id);
            if let Some(state) = value
                .to_str()
                .ok()
                .and_then(|v| v.strip_prefix(&of_this_account))
            {
                set(&mut headers, TURN_STATE, state);
            }
        } else if !OF_THIS_CONNECTION.contains(&name.as_str()) && !is_from_a_proxy {
            headers.append(name, value.clone());
        }
    }
    authorize(account, &mut headers);
    headers
}

// A translated question is this program's own and says so.
pub(crate) fn own_headers(account: &Account, conversation: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    set(&mut headers, "content-type", "application/json");
    set(&mut headers, "user-agent", USER_AGENT);
    if speaks(account.kind) == Api::Messages {
        set(&mut headers, "anthropic-version", ANTHROPIC_VERSION);
    }
    let is_opencode = account
        .other
        .as_ref()
        .is_some_and(|other| other.address.contains("opencode.ai"));
    if let Some(id) = conversation
        && is_opencode
    {
        // https://github.com/anomalyco/opencode/blob/dev/services/site/src/docs/content/console/harnesses/index.mdx
        set(&mut headers, "x-opencode-session", id);
    }
    if account.kind == Kind::ChatGptPlan {
        // https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
        set(&mut headers, "originator", "opengateway");
        if let Some(id) = conversation {
            set(&mut headers, "session-id", id);
        }
    }
    authorize(account, &mut headers);
    headers
}

// Codex keeps for a whole turn what named the server at its start, and sends it on after a move.
// https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
const TURN_STATE: &str = "x-codex-turn-state";

// What describes one account or one connection does not belong to the agent.
pub(crate) fn answer_headers(account: AccountId, from: &HeaderMap) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in from {
        let name_text = name.as_str();
        let is_private = OF_THIS_CONNECTION.contains(&name_text)
            || matches!(
                name_text,
                "set-cookie"
                    | "alt-svc"
                    | "server"
                    | "date"
                    | "anthropic-organization-id"
                    | "anthropic-workspace-id"
                    | "openai-organization"
                    | "openai-project"
            )
            || ["anthropic-ratelimit-", "x-codex-", "x-ratelimit-", "cf-"]
                .iter()
                .any(|prefix| name_text.starts_with(prefix));
        if !is_private {
            headers.append(name, value.clone());
        } else if name_text == TURN_STATE
            && let Ok(state) = value.to_str()
        {
            set(&mut headers, TURN_STATE, &format!("{account}.{state}"));
        }
    }
    headers
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Out(Trouble),
    SignInRefused,
    // The account cannot read reasoning that another one sealed.
    Sealed,
    // The account has no such model. Another of the same vendor may have it.
    NoSuchModel,
    // More context than this plan has. Nothing is wrong with the account.
    TooMuch,
    Invalid,
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    crate::header(headers, name).unwrap_or_default()
}

fn seconds(headers: &HeaderMap, name: &str) -> Option<i64> {
    millis(text(headers, name).parse().ok()?)
}

// A vendor's date or duration. What lies beyond the year 5000 is neither.
fn millis(seconds: f64) -> Option<i64> {
    #[expect(clippy::cast_possible_truncation, reason = "within the range")]
    let millis = (seconds * 1_000.0) as i64;
    (0.0..1e11).contains(&seconds).then_some(millis)
}

fn field<'a>(body: &'a Value, pointer: &str) -> &'a str {
    body.pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

// https://developers.openai.com/api/docs/guides/error-codes
// https://platform.claude.com/docs/en/api/rate-limits
const NO_MONEY: [&str; 8] = [
    "insufficient_quota",
    "billing_error",
    "api_key_spend_limit_exceeded",
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    "enforced_spend_limit_reached",
];

fn is_about_money(code: &str, message: &str) -> bool {
    NO_MONEY.contains(&code)
        || message.starts_with("Your credit balance is too low")
        || message.starts_with("You have reached your specified")
}

fn is_about_sealed_parts(code: &str, message: &str) -> bool {
    code == "invalid_encrypted_content"
        || (message.contains("thinking")
            && (message.contains("signature") || message.contains("organization")))
}

pub(crate) fn said_in(body: &Value) -> Option<&str> {
    [
        "/response/error/message",
        "/error/message",
        "/detail",
        "/message",
        "/base_resp/status_msg",
    ]
    .iter()
    .map(|pointer| field(body, pointer))
    .find(|words| !words.is_empty())
}

pub(crate) const TOO_LONG: &str = "prompt is too long";
// Claude Code shortens the conversation when it reads this.
// https://github.com/anthropics/claude-code/issues/61869
const LONG_CONTEXT: &str = "required for long context";
// Of Anthropic's plans, of Kimi and of Z.ai.
// https://platform.kimi.ai/docs/api/errors
// https://docs.z.ai/api-reference/api-code
const TOO_LONG_ELSEWHERE: [&str; 4] = [
    LONG_CONTEXT,
    "token length too long",
    "exceeded model token limit",
    "Prompt too long",
];

fn error_of(data: &Value) -> &Value {
    data.pointer("/response/error")
        .or_else(|| data.pointer("/error"))
        .unwrap_or(data)
}

pub(crate) fn is_about_length(body: &[u8]) -> bool {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let error = error_of(&body);
    field(error, "/code") == "context_length_exceeded"
        || field(error, "/message").starts_with(TOO_LONG)
        || TOO_LONG_ELSEWHERE
            .iter()
            .any(|words| field(error, "/message").contains(words))
}

// https://github.com/openai/codex/issues/56164
fn is_without_model(code: &str, message: &str) -> bool {
    code == "model_not_found" || message.contains("model is not supported")
}

pub(crate) fn refusal(
    kind: Kind,
    status: u16,
    headers: &HeaderMap,
    body: &Value,
    now: i64,
) -> Verdict {
    let code = [
        field(body, "/error/code"),
        field(body, "/error/details/error_code"),
        field(body, "/error/type"),
    ]
    .into_iter()
    .find(|code| !code.is_empty())
    .unwrap_or_default();
    let message = said_in(body).unwrap_or_default();
    if is_about_sealed_parts(code, message) {
        return Verdict::Sealed;
    }
    if status == 404 || is_without_model(code, message) {
        return Verdict::NoSuchModel;
    }
    if message.contains(LONG_CONTEXT) {
        return Verdict::TooMuch;
    }
    if let Some(limit) = limit(kind, status, headers, body, now) {
        return Verdict::Out(limit);
    }
    if kind.is_other()
        && let Some(trouble) = others::trouble(status, headers, body, now)
    {
        return Verdict::Out(trouble);
    }
    if status == 402 || is_about_money(code, message) {
        return Verdict::Out(Trouble::NoMoney);
    }
    match status {
        401 => Verdict::SignInRefused,
        403 => Verdict::Out(Trouble::Refused),
        // https://code.claude.com/docs/en/errors
        400 if message.contains("organization has been disabled") => Verdict::Out(Trouble::Refused),
        429 if code == "usage_not_included" => Verdict::Out(Trouble::Refused),
        // Whoever sends the question somewhere else is not the vendor's API.
        ..400 | 408 | 409 | 429 | 500.. => Verdict::Out(Trouble::Outage),
        _ => Verdict::Invalid,
    }
}

fn limit(kind: Kind, status: u16, headers: &HeaderMap, body: &Value, now: i64) -> Option<Trouble> {
    if status != 429 {
        return None;
    }
    match kind {
        Kind::ClaudePlan => {
            let claim = text(headers, "anthropic-ratelimit-unified-representative-claim");
            (text(headers, "anthropic-ratelimit-unified-status") == "rejected").then(|| {
                Trouble::Limit {
                    until: seconds(headers, "anthropic-ratelimit-unified-reset"),
                    window_minutes: match claim {
                        "five_hour" => Some(FIVE_HOURS),
                        claim if claim.starts_with("seven_day") => Some(A_WEEK),
                        _ => None,
                    },
                    this_model: claim.starts_with("seven_day_")
                        && text(headers, "anthropic-ratelimit-unified-7d-status") != "rejected",
                }
            })
        }
        Kind::ChatGptPlan => (field(body, "/error/type") == "usage_limit_reached").then(|| {
            // The limit that was reached: "codex", or that of one model, which has a name.
            // https://github.com/openai/codex/blob/main/codex-rs/codex-api/src/api_bridge.rs
            let limit = text(headers, "x-codex-active-limit")
                .to_ascii_lowercase()
                .replace('_', "-");
            let name = text(headers, &format!("x-{limit}-limit-name")).to_ascii_lowercase();
            let until = body
                .pointer("/error/resets_at")
                .and_then(Value::as_f64)
                .and_then(millis)
                .or_else(|| seconds(headers, "retry-after").map(|after| now + after));
            Trouble::Limit {
                until,
                window_minutes: shares(kind, headers, now)
                    .and_then(|s| s.windows.into_iter().find(|w| w.left == 0))
                    .map(|w| w.window_minutes),
                this_model: !matches!(name.as_str(), "" | "codex" | "gpt-reserve"),
            }
        }),
        Kind::OtherPlan | Kind::OtherKey | Kind::AnthropicKey | Kind::OpenAiKey => None,
    }
}

pub(crate) fn stream_refusal(kind: Kind, data: &Value, now: i64) -> Verdict {
    let error = error_of(data);
    let code = match field(error, "/code") {
        "" => field(error, "/type"),
        code => code,
    };
    let message = field(error, "/message");
    if is_about_sealed_parts(code, message) {
        return Verdict::Sealed;
    }
    if code == "not_found_error" || is_without_model(code, message) {
        return Verdict::NoSuchModel;
    }
    if is_about_money(code, message) {
        return Verdict::Out(Trouble::NoMoney);
    }
    let wrapped = serde_json::json!({
        "error": { "type": code, "code": code, "message": message },
        "metadata": data.get("metadata"),
    });
    let trouble = if kind.is_other() {
        others::trouble(429, &HeaderMap::new(), &wrapped, now)
    } else {
        limit(kind, 429, &HeaderMap::new(), &wrapped, now)
    };
    if let Some(trouble) = trouble {
        return Verdict::Out(trouble);
    }
    match code {
        "authentication_error" => Verdict::SignInRefused,
        "permission_error" => Verdict::Out(Trouble::Refused),
        // https://github.com/openai/codex/blob/main/codex-rs/codex-api/src/sse/responses.rs
        "context_length_exceeded"
        | "invalid_request_error"
        | "invalid_prompt"
        | "cyber_policy"
        | "bio_policy"
        | "misalignment_policy_violation"
        | "content_policy_violation" => Verdict::Invalid,
        _ => Verdict::Out(Trouble::Outage),
    }
}

fn percent_left(used: f64) -> u8 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=100"
    )]
    let left = (100.0 - used).round().clamp(0.0, 100.0) as u8;
    left
}

pub(crate) fn shares(kind: Kind, headers: &HeaderMap, now: i64) -> Option<Shares> {
    let number = |name: &str| text(headers, name).parse::<f64>().ok();
    let windows: Vec<Share> = match kind {
        Kind::ClaudePlan => [("5h", FIVE_HOURS), ("7d", A_WEEK)]
            .into_iter()
            .filter_map(|(window, window_minutes)| {
                let of = |what| format!("anthropic-ratelimit-unified-{window}-{what}");
                Some(Share {
                    window_minutes,
                    left: percent_left(number(&of("utilization"))? * 100.0),
                    ends_at: seconds(headers, &of("reset")),
                })
            })
            .collect(),
        Kind::ChatGptPlan => ["primary", "secondary"]
            .into_iter()
            .filter_map(|window| {
                let of = |what| format!("x-codex-{window}-{what}");
                Some(Share {
                    window_minutes: text(headers, &of("window-minutes")).parse().ok()?,
                    left: percent_left(number(&of("used-percent"))?),
                    ends_at: seconds(headers, &of("reset-at")),
                })
            })
            .collect(),
        Kind::OtherPlan | Kind::AnthropicKey | Kind::OpenAiKey | Kind::OtherKey => return None,
    };
    if windows.is_empty() {
        return None;
    }
    // ChatGPT goes on with credits the owner has bought once a window is empty.
    // https://developers.openai.com/codex/pricing
    let spends_credits = windows.iter().any(|w| w.left == 0)
        && matches!(
            text(headers, "x-codex-credits-has-credits"),
            "true" | "True" | "1"
        );
    let bills_extra =
        spends_credits || text(headers, "anthropic-ratelimit-unified-overage-in-use") == "true";
    let extra_until = bills_extra
        .then(|| {
            windows
                .iter()
                .filter(|w| w.left == 0)
                .filter_map(|w| w.ends_at)
                .max()
                .or_else(|| windows.first().and_then(|w| w.ends_at))
        })
        .flatten();
    Some(Shares {
        windows,
        extra_until,
        seen_at: now,
    })
}

#[cfg(test)]
mod tests;
