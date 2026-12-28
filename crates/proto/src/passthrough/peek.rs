mod chat;
mod flexible;
mod gemini;
mod messages;
mod responses;

use crate::api::Api;
use crate::codec::DecodeError;
use crate::features::Features;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    OpenAiFile,
    AnthropicFile,
    GeminiFile,
    GeminiCache,
    OpenAiVideo,
    GeminiOperation,
}

impl ResourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiFile => "openai_file",
            Self::AnthropicFile => "anthropic_file",
            Self::GeminiFile => "gemini_file",
            Self::GeminiCache => "gemini_cache",
            Self::OpenAiVideo => "openai_video",
            Self::GeminiOperation => "gemini_operation",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRef {
    pub kind: ResourceKind,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Peek {
    pub model: String,
    pub stream: bool,
    pub cache_key: Option<String>,
    pub previous_response: bool,
    pub cache_ttl: Option<u64>,
    pub features: Features,
    pub claude_code_identity: bool,
    pub temperature: Option<f64>,
    pub resource_refs: Vec<ResourceRef>,
}

impl Peek {
    pub fn is_deterministic(&self) -> bool {
        self.temperature == Some(0.0)
    }
}

pub fn peek(api: Api, body: &[u8]) -> Result<Peek, DecodeError> {
    match api {
        Api::Messages => messages::peek(body),
        Api::Responses => responses::peek(body),
        Api::Chat => chat::peek(body),
        Api::Gemini => gemini::peek("", false, body),
    }
}

pub fn peek_gemini(model: &str, stream: bool, body: &[u8]) -> Result<Peek, DecodeError> {
    gemini::peek(model, stream, body)
}

pub(super) fn ttl_seconds(value: &str) -> Option<u64> {
    let split = value.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = value.split_at(split);
    let number: u64 = number.parse().ok()?;
    match unit {
        "s" => Some(number),
        "m" => number.checked_mul(60),
        "h" => number.checked_mul(3600),
        _ => None,
    }
}
