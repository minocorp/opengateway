use bytes::Bytes;
use serde_json::{Value, json};

use crate::{Api, sse};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("invalid json: {0}")]
    Json(String),
    #[error("cannot translate {0}")]
    Unsupported(String),
}

impl DecodeError {
    pub(crate) fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported(what.into())
    }
}

impl From<serde_json::Error> for DecodeError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorBody {
    pub status: u16,
    pub kind: ErrorKind,
    pub message: String,
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InvalidRequest,
    // Both agents shorten the conversation by themselves when they are told this.
    TooLong,
    Authentication,
    Permission,
    RateLimit,
    UsageLimit,
    Overloaded,
    Server,
}

impl ErrorBody {
    pub fn new(status: u16, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            status,
            kind,
            message: message.into(),
            resets_at: None,
        }
    }

    pub fn broke_off() -> Self {
        Self::new(502, ErrorKind::Server, "The answer broke off.")
    }

    pub fn json(&self, api: Api) -> Bytes {
        Bytes::from(self.value(api).to_string())
    }

    // The end of a stream that has already begun.
    pub fn sse(&self, api: Api) -> Bytes {
        match api {
            Api::Messages => sse::frame(Some("error"), &self.value(api).to_string()),
            Api::Responses => {
                let event = json!({
                    "type": "response.failed",
                    "response": {
                        "id": "resp_gateway",
                        "object": "response",
                        "status": "failed",
                        "error": self.stream_error(),
                    },
                });
                sse::frame(Some("response.failed"), &event.to_string())
            }
        }
    }

    // Codex loses the message of a flat `error` event, and retries a failed response unless its
    // code names a request that can never work.
    // https://github.com/openai/codex/blob/main/codex-rs/codex-api/src/sse/responses.rs
    pub(crate) fn stream_error(&self) -> Value {
        let code = match self.kind {
            ErrorKind::InvalidRequest => "invalid_prompt",
            ErrorKind::TooLong => "context_length_exceeded",
            ErrorKind::Authentication
            | ErrorKind::Permission
            | ErrorKind::RateLimit
            | ErrorKind::UsageLimit
            | ErrorKind::Overloaded
            | ErrorKind::Server => "server_error",
        };
        json!({ "code": code, "message": self.message })
    }

    fn value(&self, api: Api) -> Value {
        match api {
            Api::Messages => json!({
                "type": "error",
                "error": { "type": self.anthropic_type(), "message": self.message },
            }),
            Api::Responses => {
                let (kind, code) = self.openai_type_and_code();
                let mut error = json!({ "message": self.message, "type": kind, "code": code });
                if let (Some(resets_at), Some(map)) = (self.resets_at, error.as_object_mut()) {
                    map.insert("resets_at".to_owned(), json!(resets_at));
                }
                json!({ "error": error })
            }
        }
    }

    fn anthropic_type(&self) -> &'static str {
        match self.kind {
            ErrorKind::InvalidRequest | ErrorKind::TooLong => "invalid_request_error",
            ErrorKind::Authentication => "authentication_error",
            ErrorKind::Permission => "permission_error",
            ErrorKind::RateLimit | ErrorKind::UsageLimit => "rate_limit_error",
            ErrorKind::Overloaded => "overloaded_error",
            ErrorKind::Server => "api_error",
        }
    }

    fn openai_type_and_code(&self) -> (&'static str, &'static str) {
        match self.kind {
            ErrorKind::InvalidRequest => ("invalid_request_error", "invalid_request"),
            // https://github.com/openai/codex/blob/main/codex-rs/codex-api/src/error.rs
            ErrorKind::TooLong => ("invalid_request_error", "context_length_exceeded"),
            ErrorKind::Authentication => ("authentication_error", "invalid_api_key"),
            ErrorKind::Permission => ("permission_error", "permission_denied"),
            ErrorKind::RateLimit => ("rate_limit_error", "rate_limit_exceeded"),
            ErrorKind::UsageLimit => ("usage_limit_reached", "usage_limit_reached"),
            ErrorKind::Overloaded => ("server_error", "server_is_overloaded"),
            ErrorKind::Server => ("server_error", "server_error"),
        }
    }
}
