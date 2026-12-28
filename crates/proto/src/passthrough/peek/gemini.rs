use serde::Deserialize;
use serde::de::IgnoredAny;

use super::{Peek, ResourceKind, ResourceRef};
use crate::codec::DecodeError;
use crate::features::{Feature, Features, ThinkingKind};
use crate::ir::Effort;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    #[serde(default)]
    contents: Vec<Content>,
    #[serde(alias = "generation_config")]
    generation_config: Option<GenerationConfig>,
    #[serde(alias = "cached_content")]
    cached_content: Option<String>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    #[serde(alias = "inline_data")]
    inline_data: Option<InlineData>,
    #[serde(alias = "file_data")]
    file_data: Option<FileData>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InlineData {
    #[serde(alias = "mime_type")]
    mime_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileData {
    #[serde(alias = "mime_type")]
    mime_type: Option<String>,
    #[serde(alias = "file_uri")]
    file_uri: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerationConfig {
    #[serde(alias = "max_output_tokens")]
    max_output_tokens: Option<IgnoredAny>,
    temperature: Option<f64>,
    #[serde(alias = "top_p")]
    top_p: Option<IgnoredAny>,
    #[serde(default, alias = "stop_sequences")]
    stop_sequences: Vec<IgnoredAny>,
    #[serde(alias = "response_schema")]
    response_schema: Option<IgnoredAny>,
    #[serde(alias = "response_json_schema")]
    response_json_schema: Option<IgnoredAny>,
    #[serde(alias = "thinking_config")]
    thinking_config: Option<ThinkingConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThinkingConfig {
    #[serde(alias = "thinking_budget")]
    thinking_budget: Option<i32>,
    #[serde(alias = "thinking_level")]
    thinking_level: Option<String>,
}

fn insert_mime_feature(features: &mut Features, mime: Option<&str>) {
    let Some(mime) = mime else {
        return;
    };
    if mime.starts_with("image/") {
        features.insert(Feature::ImageInput);
    } else if mime.starts_with("audio/") {
        features.insert(Feature::AudioInput);
    } else if mime.starts_with("video/") {
        features.insert(Feature::VideoInput);
    } else {
        features.insert(Feature::DocumentInput);
    }
}

pub(super) fn peek(model: &str, stream: bool, body: &[u8]) -> Result<Peek, DecodeError> {
    let request: Request = serde_json::from_slice(body)?;
    let mut features = Features::default();
    let mut resource_refs = Vec::new();
    let mut temperature = None;

    if let Some(cache) = request.cached_content
        && !cache.is_empty()
    {
        resource_refs.push(ResourceRef {
            kind: ResourceKind::GeminiCache,
            id: cache,
        });
    }

    if let Some(config) = &request.generation_config {
        if config.max_output_tokens.is_some() {
            features.insert(Feature::MaxOutputTokens);
        }
        if let Some(temp) = config.temperature {
            features.insert(Feature::Temperature);
            temperature = Some(temp);
        }
        if config.top_p.is_some() {
            features.insert(Feature::TopP);
        }
        if !config.stop_sequences.is_empty() {
            features.insert(Feature::Stop);
        }
        if config.response_schema.is_some() || config.response_json_schema.is_some() {
            features.insert(Feature::StructuredOutput);
        }
        if let Some(thinking) = &config.thinking_config {
            if let Some(level) = thinking
                .thinking_level
                .as_deref()
                .and_then(|l| Effort::parse(&l.to_ascii_lowercase()))
            {
                features.insert(Feature::Effort(level));
            }
            match thinking.thinking_budget {
                Some(0) => features.insert(Feature::Thinking(ThinkingKind::Disabled)),
                Some(budget) if budget < 0 => {
                    features.insert(Feature::Thinking(ThinkingKind::Adaptive));
                }
                Some(_) => features.insert(Feature::Thinking(ThinkingKind::Enabled)),
                None => {}
            }
        }
    }

    for content in &request.contents {
        for part in &content.parts {
            if let Some(inline) = &part.inline_data {
                insert_mime_feature(&mut features, inline.mime_type.as_deref());
            }
            if let Some(file) = &part.file_data {
                insert_mime_feature(&mut features, file.mime_type.as_deref());
                if let Some(uri) = &file.file_uri
                    && let Some(idx) = uri.find("files/")
                    && let Some(id) = uri.get(idx..)
                {
                    resource_refs.push(ResourceRef {
                        kind: ResourceKind::GeminiFile,
                        id: id.to_owned(),
                    });
                }
            }
        }
    }

    Ok(Peek {
        model: model.to_owned(),
        stream,
        cache_key: None,
        previous_response: false,
        cache_ttl: None,
        features,
        claude_code_identity: false,
        temperature,
        resource_refs,
    })
}
