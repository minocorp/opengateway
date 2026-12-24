use serde::Deserialize;

use crate::{Api, error::DecodeError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peek {
    pub model: String,
    pub stream: bool,
    pub cache_key: Option<String>,
}

#[derive(Deserialize)]
struct Head {
    model: String,
    stream: Option<bool>,
    prompt_cache_key: Option<String>,
}

pub fn peek(api: Api, body: &[u8]) -> Result<Peek, DecodeError> {
    let head: Head = serde_json::from_slice(body)?;
    Ok(Peek {
        model: head.model,
        stream: head.stream.unwrap_or(false),
        cache_key: match api {
            Api::Messages => None,
            Api::Responses => head.prompt_cache_key,
        },
    })
}
