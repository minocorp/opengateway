use bytes::Bytes;
use serde_json::{Value, json};

use super::api::{DecisionApi, DecisionDialect};
use crate::error::{ErrorBody, ErrorKind};

pub fn error_json(api: DecisionApi, body: &ErrorBody) -> Bytes {
    let value = match api {
        // TypeSafe / FastAPI / mlx-decision System One servers return `{"detail": {"error_type", "message"}}`.
        DecisionApi::SystemOne => json!({
            "detail": {
                "error_type": systemone_type(body.kind),
                "message": body.message,
            }
        }),
        DecisionApi::OpenAi => {
            let mut error = json!({
                "message": body.message,
                "type": openai_type(body.kind),
                "code": openai_code(body.kind),
            });
            if let (Some(resets_at), Some(map)) = (body.resets_at, error.as_object_mut()) {
                map.insert("resets_at".to_owned(), json!(resets_at));
            }
            json!({ "error": error })
        }
        // Google APIs return standard `{"error": {"code": <http>, "message": ..., "status": ...}}`.
        DecisionApi::Gemini => json!({
            "error": {
                "code": body.status,
                "message": body.message,
                "status": google_status(body.kind),
            }
        }),
    };
    Bytes::from(value.to_string())
}

pub fn extract_error_message(dialect: DecisionDialect, json: Option<&Value>, raw: &[u8]) -> String {
    if let Some(value) = json {
        match dialect {
            DecisionDialect::SystemOne
            | DecisionDialect::Liquid
            | DecisionDialect::Perplexity
            | DecisionDialect::Microsoft => {
                if let Some(detail) = value.get("detail") {
                    if let Some(msg) = detail.as_str() {
                        return msg.to_owned();
                    }
                    if let Some(msg) = detail.get("message").and_then(Value::as_str) {
                        return msg.to_owned();
                    }
                    if let Some(items) = detail.as_array() {
                        let joined: Vec<String> = items
                            .iter()
                            .filter_map(|item| item.get("msg").and_then(Value::as_str))
                            .map(str::to_owned)
                            .collect();
                        if !joined.is_empty() {
                            return joined.join("; ");
                        }
                    }
                }
            }
            DecisionDialect::Cloudflare => {
                if let Some(errors) = value.get("errors").and_then(Value::as_array) {
                    let joined: Vec<String> = errors
                        .iter()
                        .filter_map(|item| item.get("message").and_then(Value::as_str))
                        .map(str::to_owned)
                        .collect();
                    if !joined.is_empty() {
                        return joined.join("; ");
                    }
                }
            }
            DecisionDialect::OpenAi | DecisionDialect::Gemini | DecisionDialect::OpenRouter => {}
        }
        if let Some(msg) = value
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .or_else(|| value.get("message").and_then(Value::as_str))
        {
            return msg.to_owned();
        }
    }
    String::from_utf8_lossy(raw).chars().take(300).collect()
}

fn systemone_type(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest | ErrorKind::NotFound => "api_usage_error",
        ErrorKind::Authentication => "authentication_error",
        ErrorKind::Permission => "permission_error",
        ErrorKind::RateLimit | ErrorKind::UsageLimit => "rate_limit_error",
        ErrorKind::Overloaded | ErrorKind::Server => "server_error",
    }
}

fn openai_type(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest | ErrorKind::NotFound => "invalid_request_error",
        ErrorKind::Authentication => "authentication_error",
        ErrorKind::Permission => "permission_error",
        ErrorKind::RateLimit => "rate_limit_error",
        ErrorKind::UsageLimit => "usage_limit_reached",
        ErrorKind::Overloaded | ErrorKind::Server => "server_error",
    }
}

fn openai_code(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest => "invalid_request",
        ErrorKind::Authentication => "invalid_api_key",
        ErrorKind::Permission => "permission_denied",
        ErrorKind::NotFound => "model_not_found",
        ErrorKind::RateLimit => "rate_limit_exceeded",
        ErrorKind::UsageLimit => "usage_limit_reached",
        ErrorKind::Overloaded => "server_is_overloaded",
        ErrorKind::Server => "server_error",
    }
}

fn google_status(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest => "INVALID_ARGUMENT",
        ErrorKind::Authentication => "UNAUTHENTICATED",
        ErrorKind::Permission => "PERMISSION_DENIED",
        ErrorKind::NotFound => "NOT_FOUND",
        ErrorKind::RateLimit | ErrorKind::UsageLimit => "RESOURCE_EXHAUSTED",
        ErrorKind::Overloaded => "UNAVAILABLE",
        ErrorKind::Server => "INTERNAL",
    }
}
