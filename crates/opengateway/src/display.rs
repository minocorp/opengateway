use std::cmp::Ordering;

use crate::account::{Account, State};
use crate::provider::{Billing, Kind, Method, Provider, Scope, Usage, Window};

pub(crate) const PROVIDERS: [Provider; 23] = [
    Provider::Anthropic,
    Provider::OpenAi,
    Provider::Copilot,
    Provider::Devin,
    Provider::Zai,
    Provider::Moonshot,
    Provider::Minimax,
    Provider::Alibaba,
    Provider::Opencode,
    Provider::Openrouter,
    Provider::Deepseek,
    Provider::Xai,
    Provider::Google,
    Provider::Mistral,
    Provider::Groq,
    Provider::Cerebras,
    Provider::Fireworks,
    Provider::Together,
    Provider::Typesafe,
    Provider::Cloudflare,
    Provider::Liquid,
    Provider::Perplexity,
    Provider::Custom,
];

pub(crate) fn provider_group(provider: Provider) -> &'static str {
    match provider {
        Provider::Anthropic
        | Provider::OpenAi
        | Provider::Copilot
        | Provider::Devin
        | Provider::Zai
        | Provider::Moonshot
        | Provider::Minimax
        | Provider::Alibaba
        | Provider::Opencode => "subscription",
        Provider::Openrouter
        | Provider::Deepseek
        | Provider::Xai
        | Provider::Google
        | Provider::Mistral
        | Provider::Groq
        | Provider::Cerebras
        | Provider::Fireworks
        | Provider::Together => "api",
        Provider::Typesafe | Provider::Cloudflare | Provider::Liquid | Provider::Perplexity => {
            "decision"
        }
        Provider::Custom => "custom",
    }
}

pub(crate) fn provider_title(provider: Provider) -> &'static str {
    match provider {
        Provider::Anthropic => "Anthropic",
        Provider::OpenAi => "OpenAI",
        Provider::Copilot => "GitHub Copilot",
        Provider::Devin => "Devin",
        Provider::Zai => "Z.ai",
        Provider::Moonshot => "Moonshot",
        Provider::Minimax => "MiniMax",
        Provider::Alibaba => "Alibaba Cloud",
        Provider::Opencode => "OpenCode",
        Provider::Openrouter => "OpenRouter",
        Provider::Deepseek => "DeepSeek",
        Provider::Xai => "xAI",
        Provider::Google => "Google Gemini",
        Provider::Mistral => "Mistral",
        Provider::Groq => "Groq",
        Provider::Cerebras => "Cerebras",
        Provider::Fireworks => "Fireworks",
        Provider::Together => "Together",
        Provider::Typesafe => "TypeSafe",
        Provider::Cloudflare => "Cloudflare Workers AI",
        Provider::Liquid => "Liquid AI",
        Provider::Perplexity => "Perplexity",
        Provider::Custom => "Custom",
    }
}

pub(crate) fn kind_label(kind: Kind) -> &'static str {
    match (kind.provider(), kind.method()) {
        (Provider::Anthropic, Method::Oauth) => "Claude subscription",
        (Provider::Anthropic, Method::SetupToken) => "Claude setup token",
        (Provider::OpenAi, Method::Siwc) => "ChatGPT subscription",
        (Provider::OpenAi, Method::Codex) => "ChatGPT subscription (device code)",
        (Provider::Copilot, Method::Oauth) => "GitHub Copilot",
        (Provider::Devin, Method::Oauth) => "Devin subscription",
        (Provider::Devin, Method::Token) => "Devin session token",
        (Provider::Zai, Method::Plan) => "GLM coding plan",
        (Provider::Moonshot, Method::Plan) => "Kimi coding plan",
        (Provider::Minimax, Method::Plan) => "MiniMax M Plan",
        (Provider::Alibaba, Method::Plan) => "Alibaba coding plan",
        (Provider::Opencode, Method::Plan) => "OpenCode Go",
        (Provider::Opencode, Method::Key) => "OpenCode Console",
        (Provider::Custom, _) => "Custom endpoint",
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
            | Provider::Perplexity,
            Method::Oauth
            | Method::SetupToken
            | Method::Token
            | Method::Siwc
            | Method::Codex
            | Method::Plan
            | Method::Key
            | Method::Custom,
        ) => match kind.billing() {
            Billing::Api => "API key",
            Billing::Sub => "Subscription",
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Health<'a> {
    Ready,
    Limited {
        reset_at: Option<i64>,
        scope: &'a Scope,
    },
    SignedOut(&'a str),
    Disabled,
}

pub(crate) fn health(account: &Account, now: i64) -> Health<'_> {
    match &account.state {
        State::Inactive { reason } => Health::SignedOut(reason),
        State::Disabled => Health::Disabled,
        State::Active => match account.primary_block(now) {
            Some(block) => Health::Limited {
                reset_at: block.reset_at,
                scope: &block.scope,
            },
            None => Health::Ready,
        },
    }
}

pub(crate) fn window_label(label: &str) -> String {
    match label {
        "acu" => return "ACU".to_owned(),
        "credits" => return "Prompt credits".to_owned(),
        "flow" => return "Flow credits".to_owned(),
        "flex" => return "Flex credits".to_owned(),
        "mcp" => return "MCP".to_owned(),
        "premium" => return "Premium requests".to_owned(),
        "chat" => return "Chat".to_owned(),
        "completions" => return "Completions".to_owned(),
        _ => {}
    }
    let (span, family) = label
        .split_once('_')
        .map_or((label, None), |(span, family)| (span, Some(family)));
    let split = span
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(span.len());
    let (count, unit) = span.split_at(split);
    let unit = match (unit, count == "1") {
        ("s", true) => "second",
        ("s", false) => "seconds",
        ("m", true) => "minute",
        ("m", false) => "minutes",
        ("h", true) => "hour",
        ("h", false) => "hours",
        ("d", true) => "day",
        ("d", false) => "days",
        ("mo", true) => "month",
        ("mo", false) => "months",
        _ => return label.to_owned(),
    };
    let duration = format!("{count} {unit}");
    match family {
        Some("mcp") => format!("{duration} MCP"),
        Some(family) => format!("{duration} {family}"),
        None => duration,
    }
}

pub(crate) fn tightest(usage: &Usage) -> Option<&Window> {
    usage
        .windows
        .iter()
        .max_by(|a, b| a.used.partial_cmp(&b.used).unwrap_or(Ordering::Equal))
}

pub(crate) fn rank(account: &Account, now: i64) -> u8 {
    match health(account, now) {
        Health::Ready => 0,
        Health::Limited { .. } => 1,
        Health::SignedOut(_) => 2,
        Health::Disabled => 3,
    }
}

pub(crate) fn method_text(provider: Provider, method: Method) -> (&'static str, &'static str) {
    match (provider, method) {
        (Provider::Anthropic, Method::Oauth) => {
            ("Claude subscription", "sign in with your Claude account")
        }
        (Provider::Anthropic, Method::SetupToken) => {
            ("Setup token", "paste a token from claude setup-token")
        }
        (Provider::OpenAi, Method::Siwc) => ("ChatGPT subscription", "sign in with your browser"),
        (Provider::OpenAi, Method::Codex) => {
            ("ChatGPT subscription, device code", "sign in on any device")
        }
        (Provider::Copilot, Method::Oauth) => {
            ("GitHub Copilot", "sign in with your GitHub account")
        }
        (Provider::Devin, Method::Oauth) => ("Devin subscription", "sign in with your browser"),
        (Provider::Devin, Method::Token) => (
            "Session token",
            "paste a Devin session token or Windsurf key",
        ),
        (Provider::Zai, Method::Plan) => ("GLM Coding Plan", "subscription key"),
        (Provider::Moonshot, Method::Plan) => ("Kimi coding plan", "subscription key"),
        (Provider::Minimax, Method::Plan) => ("MiniMax M Plan", "coding plan key"),
        (Provider::Alibaba, Method::Plan) => ("Coding Plan", "subscription key"),
        (Provider::Opencode, Method::Plan) => ("OpenCode Go", "Go subscription key"),
        (Provider::Opencode, Method::Key) => ("OpenCode Console", "pay as you go key"),
        (Provider::Custom, _) => ("Custom endpoint", "any compatible API"),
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
            | Provider::Perplexity,
            Method::Oauth
            | Method::SetupToken
            | Method::Token
            | Method::Siwc
            | Method::Codex
            | Method::Plan
            | Method::Key
            | Method::Custom,
        ) => ("API key", "pay as you go"),
    }
}
