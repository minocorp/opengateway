use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::ir::{EmbedRequest, EmbedResponse};
use crate::codec::DecodeError;
use crate::reject::Rejection;

#[derive(Deserialize)]
struct RequestIn {
    model: String,
    input: Value,
    dimensions: Option<u32>,
    encoding_format: Option<String>,
    user: Option<String>,
}

#[derive(Serialize)]
struct RequestOut<'a> {
    model: &'a str,
    input: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encoding_format: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<&'a str>,
}

#[derive(Deserialize)]
struct ResponseIn {
    #[serde(default)]
    model: String,
    #[serde(default)]
    data: Vec<DatumIn>,
    usage: Option<UsageIn>,
}

#[derive(Deserialize)]
struct DatumIn {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    embedding: Vec<f64>,
}

#[derive(Deserialize)]
struct UsageIn {
    #[serde(default)]
    prompt_tokens: u64,
}

#[derive(Serialize)]
struct ResponseOut<'a> {
    object: &'static str,
    data: Vec<DatumOut<'a>>,
    model: &'a str,
    usage: UsageOut,
}

#[derive(Serialize)]
struct DatumOut<'a> {
    object: &'static str,
    index: usize,
    embedding: &'a [f64],
}

#[derive(Serialize)]
struct UsageOut {
    prompt_tokens: u64,
    total_tokens: u64,
}

pub fn peek_model(body: &[u8]) -> Result<String, DecodeError> {
    #[derive(Deserialize)]
    struct Head {
        model: String,
    }
    Ok(serde_json::from_slice::<Head>(body)?.model)
}

pub fn tap_usage(body: &[u8]) -> Option<u64> {
    let parsed: ResponseIn = serde_json::from_slice(body).ok()?;
    parsed.usage.map(|usage| usage.prompt_tokens)
}

pub fn decode_request(body: &[u8]) -> Result<EmbedRequest, Rejection> {
    let wire: RequestIn = serde_json::from_slice(body)
        .map_err(|error| Rejection::unsupported(format!("invalid embeddings request: {error}")))?;
    let inputs = match wire.input {
        Value::String(text) => vec![text],
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) => out.push(text),
                    Value::Null
                    | Value::Bool(_)
                    | Value::Number(_)
                    | Value::Array(_)
                    | Value::Object(_) => {
                        return Err(Rejection::unsupported(
                            "token array embeddings input cannot be translated",
                        ));
                    }
                }
            }
            out
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => {
            return Err(Rejection::unsupported("invalid embeddings input"));
        }
    };
    Ok(EmbedRequest {
        model: wire.model,
        inputs,
        dimensions: wire.dimensions,
        encoding_format: wire.encoding_format,
        user: wire.user,
    })
}

pub fn encode_request(request: &EmbedRequest) -> Result<Bytes, Rejection> {
    let wire = RequestOut {
        model: &request.model,
        input: &request.inputs,
        dimensions: request.dimensions,
        encoding_format: request.encoding_format.as_deref(),
        user: request.user.as_deref(),
    };
    serde_json::to_vec(&wire)
        .map(Bytes::from)
        .map_err(|error| Rejection::unsupported(format!("serialize embeddings request: {error}")))
}

pub fn decode_response(body: &[u8]) -> Result<EmbedResponse, DecodeError> {
    let mut wire: ResponseIn = serde_json::from_slice(body)?;
    wire.data.sort_by_key(|datum| datum.index);
    Ok(EmbedResponse {
        model: wire.model,
        embeddings: wire.data.into_iter().map(|d| d.embedding).collect(),
        prompt_tokens: wire.usage.map_or(0, |u| u.prompt_tokens),
    })
}

pub fn encode_response(response: &EmbedResponse) -> Bytes {
    let data = response
        .embeddings
        .iter()
        .enumerate()
        .map(|(index, embedding)| DatumOut {
            object: "embedding",
            index,
            embedding,
        })
        .collect();
    let wire = ResponseOut {
        object: "list",
        data,
        model: &response.model,
        usage: UsageOut {
            prompt_tokens: response.prompt_tokens,
            total_tokens: response.prompt_tokens,
        },
    };
    Bytes::from(serde_json::to_vec(&wire).unwrap_or_default())
}
