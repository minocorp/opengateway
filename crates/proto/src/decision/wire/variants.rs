use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::super::EncodedDecision;
use super::super::features::DecisionNote;
use super::super::ir::{
    DecisionRequest, DecisionResponse, Input, InputPart, MediaSource, canonical_json,
};
use super::systemone::{
    decode_response_object, encode_question, encode_request_with, media_source_to_uri,
};
use crate::codec::DecodeError;

// Cloudflare Workers AI wraps Clef responses in `{"success": true, "result": {...}}` and takes
// the model identifier in the URL path `/client/v4/accounts/{account_id}/ai/run/{model}`.
// https://developers.cloudflare.com/workers-ai/models/
pub(super) fn encode_cloudflare_request(
    request: &DecisionRequest,
) -> Result<EncodedDecision, DecodeError> {
    let mut encoded = encode_request_with(request, false, false)?;
    encoded.extra_headers.clear();
    Ok(encoded)
}

pub(super) fn decode_cloudflare_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    let inner = value.get("result").unwrap_or(&value);
    decode_response_object(request, inner, "answers")
}

// Liquid AI System One (/decisions/v1/systemone) carries image inputs in top-level `images[]`
// and reports choice probabilities under `distribution`.
// https://docs.liquid.ai
pub(super) fn encode_liquid_request(
    request: &DecisionRequest,
) -> Result<EncodedDecision, DecodeError> {
    let mut notes = Vec::new();
    let mut images: Vec<Value> = request
        .assets
        .iter()
        .map(|(_, asset)| Value::String(media_source_to_uri(&asset.source)))
        .collect();
    if !images.is_empty() {
        notes.push(DecisionNote::AssetsInlined);
    }

    let state = match &request.input {
        Input::Text(text) => Value::String(text.clone()),
        Input::Json(val) => val.clone(),
        Input::Parts(parts) => {
            let mut texts = Vec::new();
            for part in parts {
                match part {
                    InputPart::Text(text) => texts.push(text.clone()),
                    InputPart::Json(val) => texts.push(canonical_json(val)),
                    InputPart::Media(media) => {
                        images.push(Value::String(media_source_to_uri(&media.source)));
                    }
                }
            }
            Value::String(texts.join("\n"))
        }
    };

    let mut questions = Map::new();
    for named in &request.questions {
        questions.insert(named.id.clone(), encode_question(&named.question));
    }

    let mut root = Map::new();
    root.insert("model".to_owned(), Value::String(request.model.clone()));
    root.insert("state".to_owned(), state);
    if !images.is_empty() {
        root.insert("images".to_owned(), Value::Array(images));
    }
    root.insert("questions".to_owned(), Value::Object(questions));

    Ok(EncodedDecision {
        body: Bytes::from(serde_json::to_vec(&Value::Object(root))?),
        extra_headers: Vec::new(),
        notes,
    })
}

pub(super) fn decode_liquid_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    decode_response_object(request, &value, "answers")
}

// Perplexity Decisions API (/v1/decisions) uses the System One map schema with optional
// `mode: "web_grounding"` and `locate` span questions.
// https://docs.perplexity.ai
pub(super) fn encode_perplexity_request(
    request: &DecisionRequest,
) -> Result<EncodedDecision, DecodeError> {
    let mut encoded = encode_request_with(request, true, true)?;
    encoded.extra_headers.clear();
    Ok(encoded)
}

pub(super) fn decode_perplexity_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    decode_response_object(request, &value, "answers")
}

// OpenRouter Decisions API (/api/v1/decisions) uses System One inputs with typed base64 `assets`
// and returns evaluated outcomes under `results`.
// https://openrouter.ai/docs/api_reference/overview
pub(super) fn encode_openrouter_request(
    request: &DecisionRequest,
) -> Result<EncodedDecision, DecodeError> {
    let mut notes = Vec::new();
    let mut assets = Map::new();
    for (key, asset) in &request.assets {
        assets.insert(key.clone(), encode_openrouter_asset(&asset.source));
    }
    let state = match &request.input {
        Input::Text(text) => Value::String(text.clone()),
        Input::Json(val) => val.clone(),
        Input::Parts(parts) => {
            let mut texts = Vec::new();
            let mut extracted = false;
            let mut idx = assets.len();
            for part in parts {
                match part {
                    InputPart::Text(text) => texts.push(text.clone()),
                    InputPart::Json(val) => texts.push(canonical_json(val)),
                    InputPart::Media(media) => {
                        let key = media.id.clone().unwrap_or_else(|| {
                            let id = format!("asset_{idx}");
                            idx += 1;
                            id
                        });
                        assets.insert(key.clone(), encode_openrouter_asset(&media.source));
                        texts.push(key);
                        extracted = true;
                    }
                }
            }
            if extracted {
                notes.push(DecisionNote::MediaExtractedToAssets);
            }
            Value::String(texts.join("\n"))
        }
    };

    let mut questions = Map::new();
    for named in &request.questions {
        questions.insert(named.id.clone(), encode_question(&named.question));
    }

    let mut root = Map::new();
    root.insert("model".to_owned(), Value::String(request.model.clone()));
    root.insert("state".to_owned(), state);
    if !assets.is_empty() {
        root.insert("assets".to_owned(), Value::Object(assets));
    }
    root.insert("questions".to_owned(), Value::Object(questions));

    Ok(EncodedDecision {
        body: Bytes::from(serde_json::to_vec(&Value::Object(root))?),
        extra_headers: Vec::new(),
        notes,
    })
}

fn encode_openrouter_asset(source: &MediaSource) -> Value {
    match source {
        MediaSource::Data { mime_type, data } => {
            let format = mime_type.strip_prefix("image/").unwrap_or("png");
            json!({
                "type": "image",
                "format": format,
                "data_base64": data,
            })
        }
        MediaSource::Uri { uri, .. } => Value::String(uri.clone()),
    }
}

pub(super) fn decode_openrouter_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    decode_response_object(request, &value, "results")
}

// Microsoft Foundry Decision models (/providers/microsoft/v1/systemone) speak the System One
// schema and return binary outcomes under `result` or `noul`.
pub(super) fn encode_microsoft_request(
    request: &DecisionRequest,
) -> Result<EncodedDecision, DecodeError> {
    let mut encoded = encode_request_with(request, true, false)?;
    encoded.extra_headers.clear();
    Ok(encoded)
}

pub(super) fn decode_microsoft_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    decode_response_object(request, &value, "answers")
}
