use bytes::Bytes;
use serde::{Deserialize, Serialize};

use super::ir::{EmbedRequest, EmbedResponse};
use crate::codec::DecodeError;
use crate::reject::Rejection;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SingleIn {
    content: ContentIn,
    #[serde(alias = "output_dimensionality")]
    output_dimensionality: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchIn {
    requests: Vec<BatchEntryIn>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchEntryIn {
    content: ContentIn,
    #[serde(alias = "output_dimensionality")]
    output_dimensionality: Option<u32>,
}

#[derive(Deserialize)]
struct ContentIn {
    #[serde(default)]
    parts: Vec<PartIn>,
}

#[derive(Deserialize)]
struct PartIn {
    text: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SingleOut<'a> {
    model: String,
    content: ContentOut<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_dimensionality: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchOut<'a> {
    requests: Vec<SingleOut<'a>>,
}

#[derive(Serialize)]
struct ContentOut<'a> {
    parts: Vec<PartOut<'a>>,
}

#[derive(Serialize)]
struct PartOut<'a> {
    text: &'a str,
}

#[derive(Deserialize)]
struct SingleRespIn {
    embedding: ValuesIn,
}

#[derive(Deserialize)]
struct BatchRespIn {
    embeddings: Vec<ValuesIn>,
}

#[derive(Deserialize)]
struct ValuesIn {
    #[serde(default)]
    values: Vec<f64>,
}

#[derive(Serialize)]
struct SingleRespOut<'a> {
    embedding: ValuesOut<'a>,
}

#[derive(Serialize)]
struct BatchRespOut<'a> {
    embeddings: Vec<ValuesOut<'a>>,
}

#[derive(Serialize)]
struct ValuesOut<'a> {
    values: &'a [f64],
}

fn join_parts(content: ContentIn) -> String {
    content
        .parts
        .into_iter()
        .filter_map(|p| p.text)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn decode_request(model: &str, batch: bool, body: &[u8]) -> Result<EmbedRequest, Rejection> {
    if batch {
        let wire: BatchIn = serde_json::from_slice(body).map_err(|error| {
            Rejection::unsupported(format!("invalid gemini batchEmbedContents: {error}"))
        })?;
        let dimensions = wire
            .requests
            .first()
            .and_then(|req| req.output_dimensionality);
        let inputs = wire
            .requests
            .into_iter()
            .map(|req| join_parts(req.content))
            .collect();
        Ok(EmbedRequest {
            model: model.to_owned(),
            inputs,
            dimensions,
            encoding_format: None,
            user: None,
        })
    } else {
        let wire: SingleIn = serde_json::from_slice(body).map_err(|error| {
            Rejection::unsupported(format!("invalid gemini embedContent: {error}"))
        })?;
        Ok(EmbedRequest {
            model: model.to_owned(),
            inputs: vec![join_parts(wire.content)],
            dimensions: wire.output_dimensionality,
            encoding_format: None,
            user: None,
        })
    }
}

pub fn encode_request(request: &EmbedRequest) -> Result<(bool, Bytes), Rejection> {
    let model_name = if request.model.starts_with("models/") {
        request.model.clone()
    } else {
        format!("models/{}", request.model)
    };
    if request.inputs.len() == 1
        && let Some(text) = request.inputs.first()
    {
        let wire = SingleOut {
            model: model_name,
            content: ContentOut {
                parts: vec![PartOut { text }],
            },
            output_dimensionality: request.dimensions,
        };
        let bytes = serde_json::to_vec(&wire).map_err(|error| {
            Rejection::unsupported(format!("serialize gemini embedContent: {error}"))
        })?;
        Ok((false, Bytes::from(bytes)))
    } else {
        let requests = request
            .inputs
            .iter()
            .map(|text| SingleOut {
                model: model_name.clone(),
                content: ContentOut {
                    parts: vec![PartOut { text }],
                },
                output_dimensionality: request.dimensions,
            })
            .collect();
        let bytes = serde_json::to_vec(&BatchOut { requests }).map_err(|error| {
            Rejection::unsupported(format!("serialize gemini batchEmbedContents: {error}"))
        })?;
        Ok((true, Bytes::from(bytes)))
    }
}

pub fn decode_response(
    model: &str,
    batch: bool,
    body: &[u8],
) -> Result<EmbedResponse, DecodeError> {
    let embeddings = if batch {
        let wire: BatchRespIn = serde_json::from_slice(body)?;
        wire.embeddings.into_iter().map(|e| e.values).collect()
    } else {
        let wire: SingleRespIn = serde_json::from_slice(body)?;
        vec![wire.embedding.values]
    };
    Ok(EmbedResponse {
        model: model.to_owned(),
        embeddings,
        prompt_tokens: 0,
    })
}

pub fn encode_response(batch: bool, response: &EmbedResponse) -> Bytes {
    if batch {
        let embeddings = response
            .embeddings
            .iter()
            .map(|values| ValuesOut { values })
            .collect();
        Bytes::from(serde_json::to_vec(&BatchRespOut { embeddings }).unwrap_or_default())
    } else {
        let values = response.embeddings.first().map_or(&[][..], Vec::as_slice);
        Bytes::from(
            serde_json::to_vec(&SingleRespOut {
                embedding: ValuesOut { values },
            })
            .unwrap_or_default(),
        )
    }
}
