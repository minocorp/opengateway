pub(crate) mod copilot;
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
use std::time::Duration;

use http::HeaderMap;
use http::header::{AUTHORIZATION, HeaderName, HeaderValue, USER_AGENT};
use proto::Api;
use proto::adapt::IdentityPolicy;
use proto::decision::DecisionDialect;

pub(crate) use error::ProviderError;
pub(crate) use limit::{Limit, Scope, limit_signal};
pub(crate) use login::{LoginSession, Prompt, start_login};
pub(crate) use models::list_models;
pub(crate) use quota::{Balance, can_query_usage, query_balance, query_usage};
pub(crate) use refresh::{needs_refresh, refresh};
pub(crate) use usage::{Usage, Window, usage_from_headers};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn forward_client() -> reqwest::Result<reqwest::Client> {
    client_builder().build()
}

pub(crate) fn call_client() -> reqwest::Result<reqwest::Client> {
    client_builder().timeout(CALL_TIMEOUT).build()
}

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Provider {
    Anthropic,
    OpenAi,
    Copilot,
    Devin,
    Zai,
    Moonshot,
    Minimax,
    Alibaba,
    Opencode,
    Openrouter,
    Deepseek,
    Xai,
    Google,
    Mistral,
    Groq,
    Cerebras,
    Fireworks,
    Together,
    Typesafe,
    Cloudflare,
    Liquid,
    Perplexity,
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
    pub(crate) const ALL: [Self; 23] = [
        Self::OpenAi,
        Self::Anthropic,
        Self::Copilot,
        Self::Devin,
        Self::Zai,
        Self::Moonshot,
        Self::Minimax,
        Self::Alibaba,
        Self::Opencode,
        Self::Openrouter,
        Self::Deepseek,
        Self::Xai,
        Self::Google,
        Self::Mistral,
        Self::Groq,
        Self::Cerebras,
        Self::Fireworks,
        Self::Together,
        Self::Typesafe,
        Self::Cloudflare,
        Self::Liquid,
        Self::Perplexity,
        Self::Custom,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Copilot => "copilot",
            Self::Devin => "devin",
            Self::Zai => "zai",
            Self::Moonshot => "moonshot",
            Self::Minimax => "minimax",
            Self::Alibaba => "alibaba",
            Self::Opencode => "opencode",
            Self::Openrouter => "openrouter",
            Self::Deepseek => "deepseek",
            Self::Xai => "xai",
            Self::Google => "google",
            Self::Mistral => "mistral",
            Self::Groq => "groq",
            Self::Cerebras => "cerebras",
            Self::Fireworks => "fireworks",
            Self::Together => "together",
            Self::Typesafe => "typesafe",
            Self::Cloudflare => "cloudflare",
            Self::Liquid => "liquid",
            Self::Perplexity => "perplexity",
            Self::Custom => "custom",
        }
    }

    pub(crate) fn methods(self) -> &'static [Method] {
        match self {
            Self::Anthropic => &[Method::Oauth, Method::SetupToken, Method::Key],
            Self::OpenAi => &[Method::Siwc, Method::Codex, Method::Key],
            Self::Copilot => &[Method::Oauth],
            Self::Devin => &[Method::Oauth, Method::Token],
            Self::Zai | Self::Moonshot | Self::Minimax | Self::Alibaba | Self::Opencode => {
                &[Method::Plan, Method::Key]
            }
            Self::Openrouter
            | Self::Deepseek
            | Self::Xai
            | Self::Google
            | Self::Mistral
            | Self::Groq
            | Self::Cerebras
            | Self::Fireworks
            | Self::Together
            | Self::Typesafe
            | Self::Cloudflare
            | Self::Liquid
            | Self::Perplexity => &[Method::Key],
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
            (Provider::Copilot, Method::Oauth)
            | (Provider::Devin, Method::Oauth | Method::Token)
            | (
                Provider::Moonshot | Provider::Zai | Provider::Minimax | Provider::Opencode,
                Method::Plan,
            ) => QuotaSource::Active,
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
            (Provider::OpenAi, Method::Key)
            | (Provider::Xai | Provider::Mistral | Provider::Groq, _) => {
                &[Api::Responses, Api::Chat]
            }
            (Provider::OpenAi, _) => &[Api::Responses],
            (Provider::Zai, Method::Plan)
            | (
                Provider::Copilot
                | Provider::Minimax
                | Provider::Opencode
                | Provider::Openrouter
                | Provider::Deepseek
                | Provider::Fireworks
                | Provider::Together,
                _,
            ) => &[Api::Messages, Api::Responses, Api::Chat],
            (Provider::Google, _) => &[Api::Gemini, Api::Chat],
            (Provider::Zai | Provider::Cerebras, _) => &[Api::Chat],
            (Provider::Moonshot | Provider::Alibaba, _) => &[Api::Messages, Api::Chat],
            (
                Provider::Devin
                | Provider::Typesafe
                | Provider::Cloudflare
                | Provider::Liquid
                | Provider::Perplexity
                | Provider::Custom,
                _,
            ) => &[],
        }
    }

    pub(crate) fn decision_dialects(self) -> &'static [DecisionDialect] {
        match (self.provider, self.method) {
            (Provider::OpenAi, Method::Key) => &[DecisionDialect::OpenAi],
            (Provider::Google, _) => &[DecisionDialect::Gemini],
            (Provider::Openrouter, _) => &[DecisionDialect::OpenRouter],
            // Fireworks exposes both System One and OpenAI Decisions for `rune`.
            // https://fireworks.ai/docs
            (Provider::Fireworks, _) => &[DecisionDialect::SystemOne, DecisionDialect::OpenAi],
            (Provider::Typesafe, _) => &[DecisionDialect::SystemOne],
            (Provider::Cloudflare, _) => &[DecisionDialect::Cloudflare],
            (Provider::Liquid, _) => &[DecisionDialect::Liquid],
            (Provider::Perplexity, _) => &[DecisionDialect::Perplexity],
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
                | Provider::Deepseek
                | Provider::Xai
                | Provider::Mistral
                | Provider::Groq
                | Provider::Cerebras
                | Provider::Together
                | Provider::Custom,
                _,
            ) => &[],
        }
    }

    pub(crate) fn decision_base_url(self) -> &'static str {
        match self.provider {
            // Gemini Decisions API lives on native /v1beta/decisions rather than /v1beta/openai.
            // https://aistudio.google.com/docs/decisions-api.md
            Provider::Google => "https://generativelanguage.googleapis.com",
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
            | Provider::Mistral
            | Provider::Groq
            | Provider::Cerebras
            | Provider::Fireworks
            | Provider::Together
            | Provider::Typesafe
            | Provider::Cloudflare
            | Provider::Liquid
            | Provider::Perplexity
            | Provider::Custom => self.base_url(),
        }
    }

    pub(crate) fn decision_path(
        self,
        dialect: DecisionDialect,
        account_id: Option<&str>,
        model: &str,
    ) -> String {
        match (self.provider, dialect) {
            (Provider::OpenAi, DecisionDialect::OpenAi) => "/decisions".to_owned(),
            (Provider::Openrouter, DecisionDialect::OpenRouter) => "/v1/decisions".to_owned(),
            (Provider::Cloudflare, DecisionDialect::Cloudflare) => {
                let acct = account_id.unwrap_or_default();
                format!("/client/v4/accounts/{acct}/ai/run/{model}")
            }
            (_, d) => d.path().to_owned(),
        }
    }

    pub(crate) fn apply_decision_auth(
        self,
        dialect: DecisionDialect,
        secret: &str,
        account_id: Option<&str>,
        headers: &mut HeaderMap,
    ) {
        headers.remove(X_GOOG_API_KEY);
        if self.provider == Provider::Google && dialect == DecisionDialect::Gemini {
            headers.remove(AUTHORIZATION);
            headers.remove(X_API_KEY);
            insert(headers, X_GOOG_API_KEY, secret);
            return;
        }
        self.apply_auth(secret, account_id, headers);
    }

    pub(crate) fn base_url(self) -> &'static str {
        match (self.provider, self.method) {
            (Provider::Anthropic, _) => "https://api.anthropic.com",
            (Provider::OpenAi, Method::Codex) => "https://chatgpt.com/backend-api/codex",
            (Provider::OpenAi, _) => "https://api.openai.com/v1",
            (Provider::Copilot, _) => copilot::DEFAULT_API_URL,
            (Provider::Devin, _) => devin::DEFAULT_API_URL,
            (Provider::Zai, _) => "https://api.z.ai/api",
            (Provider::Moonshot, Method::Plan) => "https://api.kimi.ai/coding",
            (Provider::Moonshot, _) => "https://api.moonshot.ai",
            // https://platform.minimax.io/docs/guides/text-generation
            (Provider::Minimax, _) => "https://api.minimax.io",
            // https://www.alibabacloud.com/help/en/model-studio/base-url
            (Provider::Alibaba, Method::Plan) => "https://coding-intl.dashscope.aliyuncs.com",
            (Provider::Alibaba, _) => "https://dashscope-intl.aliyuncs.com",
            (Provider::Opencode, Method::Plan) => OPENCODE_GO_URL,
            // https://opencode.ai/docs/console/models/
            (Provider::Opencode, _) => OPENCODE_CONSOLE_URL,
            // https://openrouter.ai/docs/api_reference/overview
            (Provider::Openrouter, _) => "https://openrouter.ai/api",
            // https://api-docs.deepseek.com/
            (Provider::Deepseek, _) => "https://api.deepseek.com",
            // https://docs.grok.com/developers/rest-api-reference/inference/responses
            (Provider::Xai, _) => "https://api.x.ai",
            // https://ai.google.dev/api
            (Provider::Google, _) => "https://generativelanguage.googleapis.com",
            // https://docs.mistral.ai/api/endpoint/chat
            (Provider::Mistral, _) => "https://api.mistral.ai",
            // https://console.groq.com/docs/overview
            (Provider::Groq, _) => "https://api.groq.com/openai/v1",
            // https://inference-docs.cerebras.ai/resources/openai
            (Provider::Cerebras, _) => "https://api.cerebras.ai",
            // https://docs.fireworks.ai/tools-sdks/openai-compatibility
            (Provider::Fireworks, _) => "https://api.fireworks.ai/inference",
            // https://docs.together.ai/docs/inference/messages-api
            (Provider::Together, _) => "https://api.together.ai",
            // https://typesafe.ai/docs
            (Provider::Typesafe, _) => "https://api.typesafe.ai",
            // https://developers.cloudflare.com/workers-ai/
            (Provider::Cloudflare, _) => "https://api.cloudflare.com",
            // https://docs.liquid.ai
            (Provider::Liquid, _) => "https://api.liquid.ai",
            // https://docs.perplexity.ai
            (Provider::Perplexity, _) => "https://api.perplexity.ai",
            (Provider::Custom, _) => "",
        }
    }

    pub(crate) fn path(self, api: Api) -> &'static str {
        match (self.provider, self.method, api) {
            (
                Provider::OpenAi | Provider::Copilot | Provider::Deepseek | Provider::Groq,
                _,
                Api::Responses,
            ) => "/responses",
            (
                Provider::OpenAi | Provider::Copilot | Provider::Deepseek | Provider::Groq,
                _,
                Api::Chat,
            ) => "/chat/completions",
            (Provider::Google, _, Api::Chat) => "/v1beta/openai/chat/completions",
            (Provider::Google, _, Api::Gemini) => "/v1beta/models",
            // OpenCode Console: https://opencode.ai/docs/console/models/
            // MiniMax: https://platform.minimax.io/docs/api-reference/text-anthropic-api
            // DeepSeek: https://api-docs.deepseek.com/api/create-message/
            (Provider::Zai, Method::Plan, Api::Messages)
            | (Provider::Moonshot, Method::Key, Api::Messages)
            | (Provider::Opencode | Provider::Minimax | Provider::Deepseek, _, Api::Messages) => {
                "/anthropic/v1/messages"
            }
            // Alibaba Cloud Model Studio: https://www.alibabacloud.com/help/en/model-studio/base-url
            (Provider::Alibaba, _, Api::Messages) => "/apps/anthropic/v1/messages",
            (Provider::Alibaba, Method::Key, Api::Chat) => "/compatible-mode/v1/chat/completions",
            (Provider::Alibaba, Method::Plan, Api::Chat) => "/v1/chat/completions",
            (Provider::Zai, Method::Plan, Api::Chat) => "/coding/paas/v4/chat/completions",
            (Provider::Zai, _, Api::Responses) => "/v1/responses",
            (Provider::Zai, _, Api::Chat) => "/paas/v4/chat/completions",
            (Provider::Opencode, _, Api::Responses) => "/openai/v1/responses",
            (Provider::Opencode, _, Api::Chat) => "/openai/v1/chat/completions",
            (_, _, api) => api.path(),
        }
    }

    pub(crate) fn models_path(self) -> Option<&'static str> {
        match (self.provider, self.method) {
            (Provider::Anthropic, _) => Some("/v1/models?limit=1000"),
            (Provider::OpenAi | Provider::Copilot | Provider::Deepseek | Provider::Groq, _) => {
                Some("/models")
            }
            (Provider::Google, _) => Some("/v1beta/openai/models"),
            (Provider::Devin, _) => Some(devin::CLI_MODEL_CONFIGS_PATH),
            (Provider::Alibaba, Method::Key) => Some("/compatible-mode/v1/models"),
            // Alibaba Coding Plan does not expose a models listing API.
            // https://www.alibabacloud.com/help/en/model-studio/coding-plan-faq
            (Provider::Alibaba | Provider::Zai | Provider::Perplexity, _) => None,
            (Provider::Cloudflare, _) => Some("/client/v4/accounts/{account_id}/ai/models/search"),
            (
                Provider::Moonshot
                | Provider::Minimax
                | Provider::Opencode
                | Provider::Openrouter
                | Provider::Xai
                | Provider::Mistral
                | Provider::Cerebras
                | Provider::Fireworks
                | Provider::Together
                | Provider::Typesafe
                | Provider::Liquid
                | Provider::Custom,
                _,
            ) => Some("/v1/models"),
        }
    }

    pub(crate) fn apply_auth_for_api(
        self,
        api: Api,
        secret: &str,
        account_id: Option<&str>,
        headers: &mut HeaderMap,
    ) {
        headers.remove(X_GOOG_API_KEY);
        if self.provider == Provider::Google && api == Api::Gemini {
            headers.remove(AUTHORIZATION);
            headers.remove(X_API_KEY);
            insert(headers, X_GOOG_API_KEY, secret);
            return;
        }
        self.apply_auth(secret, account_id, headers);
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
            (
                Provider::OpenAi
                | Provider::Copilot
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
                _,
            ) => {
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
                | Provider::Copilot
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
                _,
            ) => IdentityPolicy::PassThrough,
        }
    }

    pub(crate) fn apply_request_headers(self, api: Api, affinity: &str, headers: &mut HeaderMap) {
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
            (Provider::Copilot, _) => copilot::apply_headers(headers),
            (Provider::Moonshot, Method::Plan) => {
                if !headers.contains_key(USER_AGENT) {
                    insert(headers, USER_AGENT, KIMI_CODE_USER_AGENT);
                }
            }
            // Go refuses coding-model requests without a stable per-conversation session id and
            // asks clients to name themselves in User-Agent.
            // https://github.com/anomalyco/opencode/blob/dev/services/site/src/docs/content/console/go.mdx
            (Provider::Opencode, _) => {
                if !headers.contains_key(X_OPENCODE_SESSION) {
                    insert(headers, X_OPENCODE_SESSION, affinity);
                }
                if !headers.contains_key(USER_AGENT) {
                    insert(headers, USER_AGENT, OPENGATEWAY_USER_AGENT);
                }
            }
            (
                Provider::Anthropic
                | Provider::OpenAi
                | Provider::Devin
                | Provider::Zai
                | Provider::Moonshot
                | Provider::Minimax
                | Provider::Alibaba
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
                _,
            ) => {}
        }
    }

    // OpenCode Console serves each API natively to the clients it validates (Claude Code, Codex)
    // and reads their own session headers, so their vendor headers are forwarded as sent.
    // https://github.com/anomalyco/opencode/blob/dev/services/site/src/docs/content/console/harnesses/index.mdx
    fn forwards_client_headers(self) -> bool {
        match self.provider {
            Provider::Opencode => true,
            Provider::Anthropic
            | Provider::OpenAi
            | Provider::Copilot
            | Provider::Devin
            | Provider::Zai
            | Provider::Moonshot
            | Provider::Minimax
            | Provider::Alibaba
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
            | Provider::Custom => false,
        }
    }

    fn sanitize_headers(self, api: Api, headers: &mut HeaderMap) {
        let native = self.forwards_client_headers();
        let drop_anthropic =
            api == Api::Messages && self.provider != Provider::Anthropic && !native;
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
                            || (!native && (lower == "openai-beta" || lower == "originator"))))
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
pub(super) const OPENGATEWAY_USER_AGENT: &str = concat!("opengateway/", env!("CARGO_PKG_VERSION"));
pub(super) const OPENCODE_GO_URL: &str = "https://opencode.ai/inference/go";
pub(super) const OPENCODE_CONSOLE_URL: &str = "https://opencode.ai/inference";
const X_OPENCODE_SESSION: HeaderName = HeaderName::from_static("x-opencode-session");
const X_API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const X_GOOG_API_KEY: HeaderName = HeaderName::from_static("x-goog-api-key");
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
        kind(Provider::Anthropic, Method::Key).apply_request_headers(
            Api::Messages,
            "s",
            &mut anthropic_headers,
        );
        assert!(anthropic_headers.contains_key(ANTHROPIC_BETA));
        assert!(anthropic_headers.contains_key("x-stainless-lang"));

        let mut oauth_headers = HeaderMap::new();
        kind(Provider::Anthropic, Method::Oauth).apply_request_headers(
            Api::Messages,
            "s",
            &mut oauth_headers,
        );
        assert_eq!(oauth_headers[&ANTHROPIC_BETA], CLAUDE_CODE_BETA);

        let mut kimi_headers = HeaderMap::new();
        kind(Provider::Moonshot, Method::Plan).apply_request_headers(
            Api::Messages,
            "s",
            &mut kimi_headers,
        );
        assert_eq!(kimi_headers[USER_AGENT], KIMI_CODE_USER_AGENT);

        kind(Provider::Zai, Method::Plan).apply_request_headers(Api::Messages, "s", &mut headers);
        assert!(!headers.contains_key(ANTHROPIC_BETA));
        assert!(!headers.contains_key("x-stainless-lang"));
        assert!(!headers.contains_key("x-claude-code-session-id"));
        assert!(headers.contains_key("anthropic-version"));
    }

    #[test]
    fn opencode_go_serves_every_api_under_the_go_base() {
        let go = kind(Provider::Opencode, Method::Plan);
        assert_eq!(go.apis(), [Api::Messages, Api::Responses, Api::Chat]);
        assert_eq!(go.base_url(), "https://opencode.ai/inference/go");
        assert_eq!(go.path(Api::Messages), "/anthropic/v1/messages");
        assert_eq!(go.path(Api::Responses), "/openai/v1/responses");
        assert_eq!(go.path(Api::Chat), "/openai/v1/chat/completions");
        assert_eq!(go.models_path(), Some("/v1/models"));
        assert_eq!(go.billing(), Billing::Sub);
        assert!(!go.refreshes());

        let console = kind(Provider::Opencode, Method::Key);
        assert_eq!(console.apis(), [Api::Messages, Api::Responses, Api::Chat]);
        assert_eq!(console.base_url(), "https://opencode.ai/inference");
        assert_eq!(console.path(Api::Messages), "/anthropic/v1/messages");
        assert_eq!(console.path(Api::Responses), "/openai/v1/responses");
        assert_eq!(console.path(Api::Chat), "/openai/v1/chat/completions");
        assert_eq!(console.models_path(), Some("/v1/models"));
        assert_eq!(console.billing(), Billing::Api);

        let mut headers = HeaderMap::new();
        headers.insert(X_API_KEY, HeaderValue::from_static("client-key"));
        go.apply_auth("sk-go", None, &mut headers);
        assert_eq!(headers[AUTHORIZATION], "Bearer sk-go");
        assert!(headers.get(X_API_KEY).is_none());
    }

    #[test]
    fn opencode_go_adds_session_and_user_agent_without_overriding_the_client() {
        let go = kind(Provider::Opencode, Method::Plan);
        let mut bare = HeaderMap::new();
        go.apply_request_headers(Api::Chat, "og-abc", &mut bare);
        assert_eq!(bare[X_OPENCODE_SESSION], "og-abc");
        assert_eq!(bare[USER_AGENT], OPENGATEWAY_USER_AGENT);

        let mut client = HeaderMap::new();
        client.insert(X_OPENCODE_SESSION, HeaderValue::from_static("ses_client"));
        client.insert(USER_AGENT, HeaderValue::from_static("claude-cli/2.1.341"));
        go.apply_request_headers(Api::Messages, "og-abc", &mut client);
        assert_eq!(client[X_OPENCODE_SESSION], "ses_client");
        assert_eq!(client[USER_AGENT], "claude-cli/2.1.341");
    }

    #[test]
    fn opencode_go_keeps_native_client_headers_but_not_chatgpt_account() {
        let go = kind(Provider::Opencode, Method::Plan);
        let mut messages = HeaderMap::new();
        messages.insert(
            ANTHROPIC_BETA,
            HeaderValue::from_static("context-management-2025-06-27"),
        );
        messages.insert("x-claude-code-session-id", HeaderValue::from_static("s1"));
        messages.insert("x-stainless-lang", HeaderValue::from_static("js"));
        go.apply_request_headers(Api::Messages, "s1", &mut messages);
        assert!(messages.contains_key(ANTHROPIC_BETA));
        assert!(messages.contains_key("x-claude-code-session-id"));
        assert!(messages.contains_key("x-stainless-lang"));

        let mut responses = HeaderMap::new();
        responses.insert(ORIGINATOR, HeaderValue::from_static("codex_cli_rs"));
        responses.insert(CHATGPT_ACCOUNT_ID, HeaderValue::from_static("acct"));
        go.apply_request_headers(Api::Responses, "s1", &mut responses);
        assert!(responses.contains_key(ORIGINATOR));
        assert!(!responses.contains_key(CHATGPT_ACCOUNT_ID));
    }

    #[test]
    fn new_providers_expose_expected_apis_paths_and_headers() {
        let copilot = kind(Provider::Copilot, Method::Oauth);
        assert_eq!(copilot.apis(), [Api::Messages, Api::Responses, Api::Chat]);
        assert_eq!(copilot.path(Api::Messages), "/v1/messages");
        assert_eq!(copilot.path(Api::Responses), "/responses");
        assert_eq!(copilot.path(Api::Chat), "/chat/completions");
        assert_eq!(copilot.models_path(), Some("/models"));
        assert!(copilot.refreshes());
        let mut copilot_headers = HeaderMap::new();
        copilot.apply_request_headers(Api::Chat, "s1", &mut copilot_headers);
        assert_eq!(copilot_headers["copilot-integration-id"], "vscode-chat");

        let minimax_plan = kind(Provider::Minimax, Method::Plan);
        assert_eq!(
            minimax_plan.apis(),
            [Api::Messages, Api::Responses, Api::Chat]
        );
        assert_eq!(minimax_plan.base_url(), "https://api.minimax.io");
        assert_eq!(minimax_plan.path(Api::Messages), "/anthropic/v1/messages");
        assert_eq!(minimax_plan.billing(), Billing::Sub);

        let alibaba_plan = kind(Provider::Alibaba, Method::Plan);
        assert_eq!(alibaba_plan.apis(), [Api::Messages, Api::Chat]);
        assert_eq!(
            alibaba_plan.base_url(),
            "https://coding-intl.dashscope.aliyuncs.com"
        );
        assert_eq!(alibaba_plan.models_path(), None);
        let alibaba_key = kind(Provider::Alibaba, Method::Key);
        assert_eq!(
            alibaba_key.base_url(),
            "https://dashscope-intl.aliyuncs.com"
        );
        assert_eq!(
            alibaba_key.path(Api::Chat),
            "/compatible-mode/v1/chat/completions"
        );
        assert_eq!(
            alibaba_key.models_path(),
            Some("/compatible-mode/v1/models")
        );

        assert_eq!(
            kind(Provider::Openrouter, Method::Key).apis(),
            [Api::Messages, Api::Responses, Api::Chat]
        );
        assert_eq!(
            kind(Provider::Deepseek, Method::Key).path(Api::Messages),
            "/anthropic/v1/messages"
        );
        assert_eq!(
            kind(Provider::Xai, Method::Key).apis(),
            [Api::Responses, Api::Chat]
        );
        assert_eq!(
            kind(Provider::Google, Method::Key).apis(),
            [Api::Gemini, Api::Chat]
        );
        assert_eq!(
            kind(Provider::Mistral, Method::Key).apis(),
            [Api::Responses, Api::Chat]
        );
        assert_eq!(
            kind(Provider::Groq, Method::Key).base_url(),
            "https://api.groq.com/openai/v1"
        );
        assert_eq!(kind(Provider::Cerebras, Method::Key).apis(), [Api::Chat]);
        assert_eq!(
            kind(Provider::Fireworks, Method::Key).base_url(),
            "https://api.fireworks.ai/inference"
        );
        assert_eq!(
            kind(Provider::Together, Method::Key).apis(),
            [Api::Messages, Api::Responses, Api::Chat]
        );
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
            kind(Provider::Copilot, Method::Oauth).quota_source(),
            QuotaSource::Active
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
            kind(Provider::Minimax, Method::Plan).quota_source(),
            QuotaSource::Active
        );
        assert_eq!(
            kind(Provider::Alibaba, Method::Plan).quota_source(),
            QuotaSource::None
        );
        assert_eq!(
            kind(Provider::Opencode, Method::Plan).quota_source(),
            QuotaSource::Active
        );
        assert_eq!(
            kind(Provider::Opencode, Method::Key).quota_source(),
            QuotaSource::None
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
