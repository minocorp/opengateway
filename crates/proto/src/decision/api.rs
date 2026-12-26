use serde_json::Value;

use super::{invalid_field, missing_field};
use crate::codec::DecodeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecisionApi {
    SystemOne,
    OpenAi,
    Gemini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecisionDialect {
    SystemOne,
    OpenAi,
    Gemini,
    Cloudflare,
    Liquid,
    Perplexity,
    OpenRouter,
    Microsoft,
}

impl DecisionApi {
    pub fn path(self) -> &'static str {
        match self {
            Self::SystemOne => "/v1/systemone",
            Self::OpenAi => "/v1/decisions",
            Self::Gemini => "/v1beta/decisions",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SystemOne => "systemone",
            Self::OpenAi => "decisions",
            Self::Gemini => "gemini_decisions",
        }
    }

    pub fn dialect(self) -> DecisionDialect {
        match self {
            Self::SystemOne => DecisionDialect::SystemOne,
            Self::OpenAi => DecisionDialect::OpenAi,
            Self::Gemini => DecisionDialect::Gemini,
        }
    }
}

impl DecisionDialect {
    pub fn path(self) -> &'static str {
        match self {
            Self::SystemOne | Self::Microsoft => "/v1/systemone",
            Self::OpenAi | Self::Perplexity => "/v1/decisions",
            Self::Gemini => "/v1beta/decisions",
            Self::Cloudflare => "",
            Self::Liquid => "/decisions/v1/systemone",
            Self::OpenRouter => "/api/v1/decisions",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SystemOne => "systemone",
            Self::OpenAi => "decisions",
            Self::Gemini => "gemini_decisions",
            Self::Cloudflare => "cloudflare",
            Self::Liquid => "liquid",
            Self::Perplexity => "perplexity",
            Self::OpenRouter => "openrouter",
            Self::Microsoft => "microsoft",
        }
    }

    pub fn parse_custom(value: &str) -> Option<Self> {
        match value {
            "systemone" => Some(Self::SystemOne),
            "decisions" => Some(Self::OpenAi),
            "gemini-decisions" | "gemini_decisions" => Some(Self::Gemini),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }

    pub fn model_in_url(self) -> bool {
        match self {
            Self::Cloudflare => true,
            Self::SystemOne
            | Self::OpenAi
            | Self::Gemini
            | Self::Liquid
            | Self::Perplexity
            | Self::OpenRouter
            | Self::Microsoft => false,
        }
    }
}

// POST /v1/decisions is shared by OpenAI (`questions` array) and SystemOne-on-decisions clients
// such as Perplexity (`questions` object). Distinguishing on the JSON type is deterministic.
pub fn detect_decisions_api(body: &[u8]) -> Result<DecisionApi, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    let Some(object) = value.as_object() else {
        return Err(DecodeError::Json(
            "request body must be an object".to_owned(),
        ));
    };
    match object.get("questions") {
        Some(Value::Array(_)) => Ok(DecisionApi::OpenAi),
        Some(Value::Object(_)) => Ok(DecisionApi::SystemOne),
        Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => {
            Err(invalid_field("questions", "must be an array or object"))
        }
        None => Err(missing_field("questions")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_openai_array_vs_systemone_object_on_decisions_path() {
        let openai = br#"{"model":"gpt-6-luna","input":"hi","questions":[]}"#;
        let systemone = br#"{"model":"pplx-decider-latest","state":"hi","questions":{}}"#;
        assert_eq!(detect_decisions_api(openai).unwrap(), DecisionApi::OpenAi);
        assert_eq!(
            detect_decisions_api(systemone).unwrap(),
            DecisionApi::SystemOne
        );
    }

    #[test]
    fn rejects_invalid_questions_type_on_decisions_path() {
        assert!(detect_decisions_api(br#"{"model":"x","questions":"bad"}"#).is_err());
        assert!(detect_decisions_api(br#"{"model":"x"}"#).is_err());
    }
}
