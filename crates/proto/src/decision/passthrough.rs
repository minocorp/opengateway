use serde_json::Value;

use super::api::{DecisionApi, DecisionDialect};
use super::features::{DecisionFeature, DecisionFeatures};
use super::ir::DecisionUsage;
use super::missing_field;
use crate::codec::DecodeError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionPeek {
    pub model: String,
    pub features: DecisionFeatures,
    pub has_images: bool,
}

pub fn peek(api: DecisionApi, body: &[u8]) -> Result<DecisionPeek, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    let Some(object) = value.as_object() else {
        return Err(DecodeError::Json(
            "request body must be an object".to_owned(),
        ));
    };
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| missing_field("model"))?
        .to_owned();

    let mut features = DecisionFeatures::default();
    let mut has_images = false;

    if object.get("reference_date").is_some_and(|v| !v.is_null()) {
        features.insert(DecisionFeature::ReferenceDate);
    }
    if object.get("mode").and_then(Value::as_str) == Some("web_grounding") {
        features.insert(DecisionFeature::WebGrounding);
    }
    if object
        .get("assets")
        .and_then(Value::as_object)
        .is_some_and(|map| !map.is_empty())
    {
        features.insert(DecisionFeature::ImageInput);
        has_images = true;
    }
    if object
        .get("images")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
    {
        features.insert(DecisionFeature::ImageInput);
        has_images = true;
    }

    match api {
        DecisionApi::SystemOne => {
            let state = object
                .get("state")
                .or_else(|| object.get("input"))
                .ok_or_else(|| missing_field("state"))?;
            scan_input(state, &mut features, &mut has_images);
            let questions = object
                .get("questions")
                .and_then(Value::as_object)
                .ok_or_else(|| missing_field("questions"))?;
            features.question_count = u32::try_from(questions.len()).unwrap_or(u32::MAX);
            for question in questions.values() {
                scan_question(question, &mut features, &mut has_images);
            }
        }
        DecisionApi::OpenAi => {
            let input = object.get("input").ok_or_else(|| missing_field("input"))?;
            scan_input(input, &mut features, &mut has_images);
            let questions = object
                .get("questions")
                .and_then(Value::as_array)
                .ok_or_else(|| missing_field("questions"))?;
            features.question_count = u32::try_from(questions.len()).unwrap_or(u32::MAX);
            for question in questions {
                scan_question(question, &mut features, &mut has_images);
            }
        }
        DecisionApi::Gemini => {
            let input = object.get("input").ok_or_else(|| missing_field("input"))?;
            scan_input(input, &mut features, &mut has_images);
            let questions = object
                .get("questions")
                .and_then(Value::as_object)
                .ok_or_else(|| missing_field("questions"))?;
            features.question_count = u32::try_from(questions.len()).unwrap_or(u32::MAX);
            for question in questions.values() {
                scan_question(question, &mut features, &mut has_images);
            }
        }
    }

    Ok(DecisionPeek {
        model,
        features,
        has_images,
    })
}

fn scan_input(value: &Value, features: &mut DecisionFeatures, has_images: &mut bool) {
    match value {
        Value::String(_) => {}
        Value::Object(map) => {
            if let Some(kind) = map.get("type").and_then(Value::as_str) {
                scan_part_type(kind, features, has_images);
            } else {
                features.insert(DecisionFeature::JsonState);
            }
        }
        Value::Array(items) => {
            let mut saw_part = false;
            for item in items {
                if let Some(map) = item.as_object() {
                    if let Some(kind) = map.get("type").and_then(Value::as_str) {
                        saw_part = true;
                        scan_part_type(kind, features, has_images);
                    }
                    if let Some(content) = map.get("content") {
                        saw_part = true;
                        scan_input(content, features, has_images);
                    }
                }
            }
            if !saw_part {
                features.insert(DecisionFeature::JsonState);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {
            features.insert(DecisionFeature::JsonState);
        }
    }
}

fn scan_part_type(kind: &str, features: &mut DecisionFeatures, has_images: &mut bool) {
    match kind {
        "image" | "input_image" | "image_url" => {
            features.insert(DecisionFeature::ImageInput);
            *has_images = true;
        }
        "audio" | "input_audio" => features.insert(DecisionFeature::AudioInput),
        "video" => features.insert(DecisionFeature::VideoInput),
        "document" | "file" | "input_file" => features.insert(DecisionFeature::DocumentInput),
        _ => {}
    }
}

fn scan_question(question: &Value, features: &mut DecisionFeatures, has_images: &mut bool) {
    let Some(map) = question.as_object() else {
        return;
    };
    if let Some(kind) = map.get("type").and_then(Value::as_str) {
        match kind {
            "locate" => features.insert(DecisionFeature::Locate),
            "box" => {
                features.insert(DecisionFeature::Box);
                *has_images = true;
            }
            other if other.starts_with("extract_") || other.starts_with("multi_extract_") => {
                features.insert(DecisionFeature::Extract);
            }
            _ => {}
        }
    }
    if let Some(instructions) = map.get("instructions")
        && !instructions.is_string()
    {
        scan_input(instructions, features, has_images);
    }
}

pub fn tap_usage(dialect: DecisionDialect, body: &[u8]) -> Option<DecisionUsage> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let root = match dialect {
        DecisionDialect::Cloudflare => value.get("result").unwrap_or(&value),
        DecisionDialect::SystemOne
        | DecisionDialect::OpenAi
        | DecisionDialect::Gemini
        | DecisionDialect::Liquid
        | DecisionDialect::Perplexity
        | DecisionDialect::OpenRouter
        | DecisionDialect::Microsoft => &value,
    };
    let usage = root.get("usage").unwrap_or(root);
    let input_tokens = usage
        .get("input_tokens")
        .or_else(|| usage.get("prompt_tokens"))
        .or_else(|| usage.get("total_input_tokens"))
        .and_then(Value::as_u64)?;
    let output_tokens = usage
        .get("output_tokens")
        .or_else(|| usage.get("completion_tokens"))
        .or_else(|| usage.get("total_output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached_tokens = usage
        .get("cached_tokens")
        .or_else(|| usage.get("total_cached_tokens"))
        .or_else(|| usage.pointer("/prompt_tokens_details/cached_tokens"))
        .or_else(|| usage.pointer("/input_tokens_details/cached_tokens"))
        .and_then(Value::as_u64);
    Some(DecisionUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peeks_systemone_features_and_counts_questions() {
        let body = br#"{
            "model": "jev-latest",
            "state": {"ticket": 1},
            "assets": {"img1": "https://example.com/a.png"},
            "questions": {
                "a": {"type": "noul", "instructions": "damaged?"},
                "b": {"type": "box", "instructions": "where?"}
            }
        }"#;
        let peeked = peek(DecisionApi::SystemOne, body).unwrap();
        assert_eq!(peeked.model, "jev-latest");
        assert_eq!(peeked.features.question_count, 2);
        assert!(peeked.features.contains(DecisionFeature::JsonState));
        assert!(peeked.features.contains(DecisionFeature::ImageInput));
        assert!(peeked.features.contains(DecisionFeature::Box));
        assert!(peeked.has_images);
    }

    #[test]
    fn taps_usage_across_dialects() {
        let jev = br#"{"model":"jev-1.14.0","answers":{},"usage":{"input_tokens":421,"output_tokens":72}}"#;
        assert_eq!(
            tap_usage(DecisionDialect::SystemOne, jev),
            Some(DecisionUsage {
                input_tokens: 421,
                output_tokens: 72,
                cached_tokens: None,
            })
        );
        let cf = br#"{"success":true,"result":{"answers":{},"usage":{"prompt_tokens":42,"completion_tokens":0}}}"#;
        assert_eq!(
            tap_usage(DecisionDialect::Cloudflare, cf),
            Some(DecisionUsage {
                input_tokens: 42,
                output_tokens: 0,
                cached_tokens: None,
            })
        );
    }
}
