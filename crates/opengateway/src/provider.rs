pub(crate) mod devin;
mod error;
mod limit;
mod login;
mod models;
mod oauth;
mod quota;
mod refresh;
mod usage;

use std::fmt;
use std::str::FromStr;

use http::HeaderMap;
use http::header::{AUTHORIZATION, HeaderName, HeaderValue, USER_AGENT};
use proto::Api;
use proto::adapt::IdentityPolicy;

pub(crate) use error::ProviderError;
pub(crate) use limit::{Limit, Scope, limit_signal};
pub(crate) use login::{LoginSession, Prompt, start_login};
pub(crate) use models::list_models;
pub(crate) use quota::{Balance, can_query_usage, query_balance, query_usage};
pub(crate) use refresh::{needs_refresh, refresh};
pub(crate) use usage::{Usage, Window, usage_from_headers};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Provider {
    Anthropic,
    OpenAi,
    Devin,
    Zai,
    Moonshot,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Method {
    Oauth,
    SetupToken,
    Token,
    Siwc,
    Codex,
    Plan,
    Key,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Billing {
    Sub,
    Api,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum QuotaSource {
    Passive,
    Active,
    Hybrid,
    None,
}

impl QuotaSource {
    pub(crate) fn is_tracked(self) -> bool {
        !matches!(self, Self::None)
    }

    pub(crate) fn can_query(self) -> bool {
        matches!(self, Self::Active | Self::Hybrid)
    }

    pub(crate) fn auto_refresh_on_traffic(self) -> bool {
        matches!(self, Self::Active)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "headers",
            Self::Active => "api",
            Self::Hybrid => "hybrid",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Kind {
    provider: Provider,
    method: Method,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum KindError {
    #[error("unknown provider {0}")]
    Provider(String),
    #[error("unknown method {0}")]
    Method(String),
    #[error("{provider} does not support method {method}")]
    Pair { provider: Provider, method: Method },
}

impl Provider {
    pub(crate) const ALL: [Self; 6] = [
        Self::OpenAi,
        Self::Anthropic,
        Self::Devin,
        Self::Zai,
        Self::Moonshot,
        Self::Custom,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Devin => "devin",
            Self::Zai => "zai",
            Self::Moonshot => "moonshot",
            Self::Custom => "custom",
        }
    }

    pub(crate) fn methods(self) -> &'static [Method] {
        match self {
            Self::Anthropic => &[Method::Oauth, Method::SetupToken, Method::Key],
            Self::OpenAi => &[Method::Siwc, Method::Codex, Method::Key],
            Self::Devin => &[Method::Oauth, Method::Token],
            Self::Zai | Self::Moonshot => &[Method::Plan, Method::Key],
            Self::Custom => &[Method::Custom],
        }
    }
}

impl Method {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Oauth => "oauth",
            Self::SetupToken => "setup-token",
            Self::Token => "token",
            Self::Siwc => "siwc",
            Self::Codex => "codex",
            Self::Plan => "plan",
            Self::Key => "key",
            Self::Custom => "custom",
        }
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Provider {
    type Err = KindError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.as_str() == value)
            .ok_or_else(|| KindError::Provider(value.to_owned()))
    }
}

impl FromStr for Method {
    type Err = KindError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        [
            Self::Oauth,
            Self::SetupToken,
            Self::Token,
            Self::Siwc,
            Self::Codex,
            Self::Plan,
            Self::Key,
            Self::Custom,
        ]
        .into_iter()
        .find(|method| method.as_str() == value)
        .ok_or_else(|| KindError::Method(value.to_owned()))
    }
}

impl Kind {
    pub(crate) fn new(provider: Provider, method: Method) -> Result<Self, KindError> {
        if provider.methods().contains(&method) {
            Ok(Self { provider, method })
        } else {
            Err(KindError::Pair { provider, method })
        }
    }

    pub(crate) fn provider(self) -> Provider {
        self.provider
    }

    pub(crate) fn method(self) -> Method {
        self.method
    }

    pub(crate) fn billing(self) -> Billing {
        match self.method {
            Method::Key => Billing::Api,
            Method::Oauth
            | Method::SetupToken
            | Method::Token
            | Method::Siwc
            | Method::Codex
            | Method::Plan
            | Method::Custom => Billing::Sub,
        }
    }

    pub(crate) fn quota_source(self) -> QuotaSource {
        match (self.provider, self.method) {
            (Provider::Anthropic, Method::Oauth) | (Provider::OpenAi, Method::Codex) => {
                QuotaSource::Hybrid
            }
            (Provider::Anthropic, Method::SetupToken) => QuotaSource::Passive,
            (Provider::Devin, Method::Oauth | Method::Token)
            | (Provider::Moonshot | Provider::Zai, Method::Plan) => QuotaSource::Active,
            (
                Provider::Anthropic
                | Provider::OpenAi
                | Provider::Devin
                | Provider::Zai
                | Provider::Moonshot
                | Provider::Custom,
                Method::Oauth
                | Method::SetupToken
                | Method::Token
                | Method::Siwc
                | Method::Codex
                | Method::Plan
                | Method::Key
                | Method::Custom,
            ) => QuotaSource::None,
        }
    }

    pub(crate) fn refreshes(self) -> bool {
        matches!(self.method, Method::Oauth | Method::Siwc | Method::Codex)
            || self.provider == Provider::Devin
    }

    pub(crate) fn apis(self) -> &'static [Api] {
        match (self.provider, self.method) {
            (Provider::Anthropic, _) => &[Api::Messages],
            (Provider::OpenAi, Method::Key) => &[Api::Responses, Api::Chat],
            (Provider::OpenAi, _) => &[Api::Responses],
            (Provider::Zai, Method::Plan) => &[Api::Messages, Api::Responses, Api::Chat],
            (Provider::Zai, _) => &[Api::Chat],
            (Provider::Moonshot, _) => &[Api::Messages, Api::Chat],
            (Provider::Devin | Provider::Custom, _) => &[],
        }
    }

    pub(crate) fn base_url(self) -> &'static str {
        match (self.provider, self.method) {
            (Provider::Anthropic, _) => "https://api.anthropic.com",
            (Provider::OpenAi, Method::Codex) => "https://chatgpt.com/backend-api/codex",
            (Provider::OpenAi, _) => "https://api.openai.com/v1",
            (Provider::Devin, _) => devin::DEFAULT_API_URL,
            (Provider::Zai, _) => "https://api.z.ai/api",
            (Provider::Moonshot, Method::Plan) => "https://api.kimi.ai/coding",
            (Provider::Moonshot, _) => "https://api.moonshot.ai",
            (Provider::Custom, _) => "",
        }
    }

    pub(crate) fn path(self, api: Api) -> &'static str {
        match (self.provider, self.method, api) {
            (Provider::OpenAi, _, Api::Responses) => "/responses",
            (Provider::OpenAi, _, Api::Chat) => "/chat/completions",
            (Provider::Zai, Method::Plan, Api::Messages)
            | (Provider::Moonshot, Method::Key, Api::Messages) => "/anthropic/v1/messages",
            (Provider::Zai, Method::Plan, Api::Chat) => "/coding/paas/v4/chat/completions",
            (Provider::Zai, _, Api::Responses) => "/v1/responses",
            (Provider::Zai, _, Api::Chat) => "/paas/v4/chat/completions",
            (_, _, api) => api.path(),
        }
    }

    pub(crate) fn models_path(self) -> Option<&'static str> {
        match (self.provider, self.method) {
            (Provider::Anthropic, _) => Some("/v1/models?limit=1000"),
            (Provider::OpenAi, _) => Some("/models"),
            (Provider::Devin, _) => Some(devin::CLI_MODEL_CONFIGS_PATH),
            (Provider::Moonshot | Provider::Custom, _) => Some("/v1/models"),
            (Provider::Zai, _) => None,
        }
    }

    pub(crate) fn apply_auth(
        self,
        secret: &str,
        account_id: Option<&str>,
        headers: &mut HeaderMap,
    ) {
        headers.remove(AUTHORIZATION);
        headers.remove(X_API_KEY);
        match (self.provider, self.method) {
            (Provider::Anthropic, Method::Key) => insert(headers, X_API_KEY, secret),
            (Provider::Anthropic, _) => {
                insert(headers, AUTHORIZATION, &format!("Bearer {secret}"));
                merge_beta(headers, OAUTH_BETA);
            }
            (Provider::OpenAi, Method::Codex) => {
                insert(headers, AUTHORIZATION, &format!("Bearer {secret}"));
                if let Some(id) = account_id {
                    insert(headers, CHATGPT_ACCOUNT_ID, id);
                }
            }
            (Provider::Devin, _) => {}
            (Provider::Custom, _) if secret.is_empty() => {}
            (Provider::OpenAi | Provider::Zai | Provider::Moonshot | Provider::Custom, _) => {
                insert(headers, AUTHORIZATION, &format!("Bearer {secret}"));
            }
        }
    }

    pub(crate) fn identity_policy(self) -> IdentityPolicy {
        match (self.provider, self.method) {
            // Devin's Codeium backend returns 403 when the system prompt carries Claude Code's
            // identity preamble.
            (Provider::Devin, _) => IdentityPolicy::StripClientIdentity,
            // Anthropic subscription endpoints expect the Claude Code identity preamble when
            // called from non-Claude-Code clients.
            (Provider::Anthropic, Method::Oauth | Method::SetupToken) => {
                IdentityPolicy::RequireClaudeCode
            }
            (
                Provider::Anthropic
                | Provider::OpenAi
                | Provider::Zai
                | Provider::Moonshot
                | Provider::Custom,
                _,
            ) => IdentityPolicy::PassThrough,
        }
    }

    pub(crate) fn apply_request_headers(self, api: Api, headers: &mut HeaderMap) {
        self.sanitize_headers(api, headers);
        match (self.provider, self.method) {
            (Provider::Anthropic, Method::Oauth | Method::SetupToken) if api == Api::Messages => {
                merge_beta(headers, CLAUDE_CODE_BETA);
                if !headers.contains_key(X_APP) {
                    insert(headers, X_APP, "cli");
                }
                if !headers.contains_key(USER_AGENT) {
                    insert(headers, USER_AGENT, CLAUDE_CLI_USER_AGENT);
                }
            }
            // Codex subscription backend requires originator and OpenAI-Beta headers.
            // https://github.com/BodhiSearch/llm-liberty/blob/main/docs/openai-codex.md
            (Provider::OpenAi, Method::Codex) => {
                if !headers.contains_key(ORIGINATOR) {
                    insert(headers, ORIGINATOR, CODEX_ORIGINATOR);
                }
                if !headers.contains_key(OPENAI_BETA) {
                    insert(headers, OPENAI_BETA, CODEX_OPENAI_BETA);
                }
                if !headers.contains_key(USER_AGENT) {
                    insert(headers, USER_AGENT, CODEX_USER_AGENT);
                }
            }
            (Provider::Moonshot, Method::Plan) => {
                if !headers.contains_key(USER_AGENT) {
                    insert(headers, USER_AGENT, KIMI_CODE_USER_AGENT);
                }
            }
            (
                Provider::Anthropic
                | Provider::OpenAi
                | Provider::Devin
                | Provider::Zai
                | Provider::Moonshot
                | Provider::Custom,
                _,
            ) => {}
        }
    }

    fn sanitize_headers(self, api: Api, headers: &mut HeaderMap) {
        let drop_anthropic = api == Api::Messages && self.provider != Provider::Anthropic;
        let drop_openai = api == Api::Responses && self.provider != Provider::OpenAi;
        if !drop_anthropic && !drop_openai {
            return;
        }
        let remove: Vec<HeaderName> = headers
            .keys()
            .filter(|name| {
                let lower = name.as_str();
                (drop_anthropic
                    && (lower == "anthropic-beta"
                        || lower == "x-app"
                        || lower.starts_with("x-stainless-")
                        || lower.starts_with("x-claude-code-")))
                    || (drop_openai
                        && (lower == "chatgpt-account-id"
                            || lower == "openai-beta"
                            || lower == "originator"))
            })
            .cloned()
            .collect();
        for name in remove {
            headers.remove(&name);
        }
    }
}

pub(super) const OAUTH_BETA: &str = "oauth-2025-04-20";
const CLAUDE_CODE_BETA: &str = "claude-code-20250219";
pub(super) const CLAUDE_CLI_USER_AGENT: &str = "claude-cli/2.1.85 (external, cli)";
pub(super) const CODEX_ORIGINATOR: &str = "codex_cli_rs";
const CODEX_OPENAI_BETA: &str = "responses=experimental";
pub(super) const CODEX_USER_AGENT: &str = "codex_cli_rs/0.0.0";
pub(super) const KIMI_CODE_USER_AGENT: &str = "claude-code/1.0";
const X_API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const X_APP: HeaderName = HeaderName::from_static("x-app");
pub(super) const ORIGINATOR: HeaderName = HeaderName::from_static("originator");
const OPENAI_BETA: HeaderName = HeaderName::from_static("openai-beta");
pub(super) const ANTHROPIC_BETA: HeaderName = HeaderName::from_static("anthropic-beta");
pub(super) const CHATGPT_ACCOUNT_ID: HeaderName = HeaderName::from_static("chatgpt-account-id");

fn insert(headers: &mut HeaderMap, name: HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

fn merge_beta(headers: &mut HeaderMap, beta: &str) {
    let existing = headers
        .get(&ANTHROPIC_BETA)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if existing.split(',').any(|value| value.trim() == beta) {
        return;
    }
    let merged = if existing.is_empty() {
        beta.to_owned()
    } else {
        format!("{existing},{beta}")
    };
    insert(headers, ANTHROPIC_BETA, &merged);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(provider: Provider, method: Method) -> Kind {
        Kind::new(provider, method).unwrap()
    }

    #[test]
    fn rejects_method_from_another_provider() {
        assert!(Kind::new(Provider::Anthropic, Method::Siwc).is_err());
    }

    #[test]
    fn billing_follows_method() {
        assert_eq!(kind(Provider::Zai, Method::Plan).billing(), Billing::Sub);
        assert_eq!(kind(Provider::OpenAi, Method::Key).billing(), Billing::Api);
    }

    #[test]
    fn oauth_auth_merges_beta_without_duplicates() {
        let mut headers = HeaderMap::new();
        headers.insert(
            ANTHROPIC_BETA,
            HeaderValue::from_static("claude-code-20250219"),
        );
        headers.insert(X_API_KEY, HeaderValue::from_static("client-key"));
        let oauth = kind(Provider::Anthropic, Method::Oauth);
        oauth.apply_auth("tok", None, &mut headers);
        oauth.apply_auth("tok", None, &mut headers);
        assert_eq!(
            headers[&ANTHROPIC_BETA],
            "claude-code-20250219,oauth-2025-04-20"
        );
        assert_eq!(headers[AUTHORIZATION], "Bearer tok");
        assert!(headers.get(X_API_KEY).is_none());
    }

    #[test]
    fn codex_auth_sets_account_header() {
        let mut headers = HeaderMap::new();
        kind(Provider::OpenAi, Method::Codex).apply_auth("tok", Some("acct"), &mut headers);
        assert_eq!(headers[CHATGPT_ACCOUNT_ID], "acct");
    }

    #[test]
    fn plan_endpoints_differ_from_key_endpoints() {
        assert_eq!(
            kind(Provider::Zai, Method::Plan).path(Api::Chat),
            "/coding/paas/v4/chat/completions"
        );
        assert_eq!(
            kind(Provider::Zai, Method::Key).path(Api::Chat),
            "/paas/v4/chat/completions"
        );
    }

    #[test]
    fn identity_policy_matches_provider_contract() {
        assert_eq!(
            kind(Provider::Devin, Method::Oauth).identity_policy(),
            IdentityPolicy::StripClientIdentity
        );
        assert_eq!(
            kind(Provider::Anthropic, Method::Oauth).identity_policy(),
            IdentityPolicy::RequireClaudeCode
        );
        assert_eq!(
            kind(Provider::Anthropic, Method::Key).identity_policy(),
            IdentityPolicy::PassThrough
        );
    }

    #[test]
    fn apply_request_headers_sanitizes_and_applies_subscription_defaults() {
        let mut headers = HeaderMap::new();
        headers.insert(
            ANTHROPIC_BETA,
            HeaderValue::from_static("interleaved-thinking"),
        );
        headers.insert("x-stainless-lang", HeaderValue::from_static("js"));
        headers.insert("x-claude-code-session-id", HeaderValue::from_static("s1"));
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));

        let mut anthropic_headers = headers.clone();
        kind(Provider::Anthropic, Method::Key)
            .apply_request_headers(Api::Messages, &mut anthropic_headers);
        assert!(anthropic_headers.contains_key(ANTHROPIC_BETA));
        assert!(anthropic_headers.contains_key("x-stainless-lang"));

        let mut oauth_headers = HeaderMap::new();
        kind(Provider::Anthropic, Method::Oauth)
            .apply_request_headers(Api::Messages, &mut oauth_headers);
        assert_eq!(oauth_headers[&ANTHROPIC_BETA], CLAUDE_CODE_BETA);

        let mut kimi_headers = HeaderMap::new();
        kind(Provider::Moonshot, Method::Plan)
            .apply_request_headers(Api::Messages, &mut kimi_headers);
        assert_eq!(kimi_headers[USER_AGENT], KIMI_CODE_USER_AGENT);

        kind(Provider::Zai, Method::Plan).apply_request_headers(Api::Messages, &mut headers);
        assert!(!headers.contains_key(ANTHROPIC_BETA));
        assert!(!headers.contains_key("x-stainless-lang"));
        assert!(!headers.contains_key("x-claude-code-session-id"));
        assert!(headers.contains_key("anthropic-version"));
    }

    #[test]
    fn quota_source_classifies_every_account_kind() {
        assert_eq!(
            kind(Provider::Anthropic, Method::Oauth).quota_source(),
            QuotaSource::Hybrid
        );
        assert_eq!(
            kind(Provider::Anthropic, Method::SetupToken).quota_source(),
            QuotaSource::Passive
        );
        assert_eq!(
            kind(Provider::OpenAi, Method::Codex).quota_source(),
            QuotaSource::Hybrid
        );
        assert_eq!(
            kind(Provider::OpenAi, Method::Siwc).quota_source(),
            QuotaSource::None
        );
        assert_eq!(
            kind(Provider::Devin, Method::Oauth).quota_source(),
            QuotaSource::Active
        );
        assert_eq!(
            kind(Provider::Devin, Method::Token).quota_source(),
            QuotaSource::Active
        );
        assert_eq!(
            kind(Provider::Moonshot, Method::Plan).quota_source(),
            QuotaSource::Active
        );
        assert_eq!(
            kind(Provider::Zai, Method::Plan).quota_source(),
            QuotaSource::Active
        );
        assert_eq!(
            kind(Provider::Custom, Method::Custom).quota_source(),
            QuotaSource::None
        );
        assert_eq!(
            kind(Provider::Anthropic, Method::Key).quota_source(),
            QuotaSource::None
        );
    }
}
