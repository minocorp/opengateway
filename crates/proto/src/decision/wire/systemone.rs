use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::super::EncodedDecision;
use super::super::features::DecisionNote;
use super::super::ir::{
    Answer, BlockFeedback, BoundingBox, ChoiceOption, DecisionMode, DecisionRequest,
    DecisionResponse, DecisionUsage, Input, InputPart, Instruction, MediaAsset, MediaKind,
    MediaPart, MediaSource, NamedAnswer, NamedQuestion, NoulCriteria, Question, ScoreLevel,
    TextSpan, parse_data_uri, to_data_uri,
};
use super::super::{invalid_field, missing_field};
use super::{derived_max_confidence, reindex_score};
use crate::codec::DecodeError;

pub(super) fn decode_request(body: &[u8]) -> Result<DecisionRequest, DecodeError> {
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
    let state = object
        .get("state")
        .or_else(|| object.get("input"))
        .ok_or_else(|| missing_field("state"))?;
    let input = decode_state(state);

    let mut assets = Vec::new();
    if let Some(asset_map) = object.get("assets").and_then(Value::as_object) {
        let sorted: BTreeMap<&String, &Value> = asset_map.iter().collect();
        for (key, entry) in sorted {
            if let Some(asset) = decode_asset(entry) {
                assets.push((key.clone(), asset));
            }
        }
    }
    if let Some(images) = object.get("images").and_then(Value::as_array) {
        for (idx, item) in images.iter().enumerate() {
            if let Some(uri) = item.as_str() {
                let source = match parse_data_uri(uri) {
                    Some((mime_type, data)) => MediaSource::Data { mime_type, data },
                    None => MediaSource::Uri {
                        uri: uri.to_owned(),
                        mime_type: None,
                    },
                };
                assets.push((
                    format!("image_{idx}"),
                    MediaAsset {
                        kind: MediaKind::Image,
                        source,
                    },
                ));
            }
        }
    }

    let questions_map = object
        .get("questions")
        .and_then(Value::as_object)
        .ok_or_else(|| missing_field("questions"))?;
    let mut questions = Vec::with_capacity(questions_map.len());
    for (id, raw) in questions_map {
        questions.push(NamedQuestion {
            id: id.clone(),
            question: decode_question(id, raw)?,
        });
    }

    let reference_date = object
        .get("reference_date")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mode = object
        .get("mode")
        .and_then(Value::as_str)
        .and_then(DecisionMode::parse);

    Ok(DecisionRequest {
        model,
        input,
        assets,
        questions,
        reference_date,
        mode,
    })
}

fn decode_state(value: &Value) -> Input {
    match value {
        Value::String(text) => Input::Text(text.clone()),
        Value::Array(items) => {
            if items
                .iter()
                .all(|item| item.as_object().is_some_and(|m| m.contains_key("type")))
                && !items.is_empty()
            {
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(part) = decode_part(item) {
                        parts.push(part);
                    }
                }
                if !parts.is_empty() {
                    return Input::Parts(parts);
                }
            }
            Input::Json(value.clone())
        }
        Value::Object(_) | Value::Null | Value::Bool(_) | Value::Number(_) => {
            Input::Json(value.clone())
        }
    }
}

fn decode_part(value: &Value) -> Option<InputPart> {
    let map = value.as_object()?;
    let kind = map.get("type").and_then(Value::as_str)?;
    match kind {
        "text" | "input_text" => Some(InputPart::Text(
            map.get("text").and_then(Value::as_str)?.to_owned(),
        )),
        "image" | "input_image" | "image_url" => {
            let source = if let Some(data) = map.get("data").and_then(Value::as_str) {
                MediaSource::Data {
                    mime_type: map
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png")
                        .to_owned(),
                    data: data.to_owned(),
                }
            } else {
                let uri = map
                    .get("uri")
                    .or_else(|| map.get("url"))
                    .or_else(|| map.get("image_url").and_then(|v| v.get("url").or(Some(v))))
                    .and_then(Value::as_str)?;
                match parse_data_uri(uri) {
                    Some((mime_type, data)) => MediaSource::Data { mime_type, data },
                    None => MediaSource::Uri {
                        uri: uri.to_owned(),
                        mime_type: map
                            .get("mime_type")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    },
                }
            };
            Some(InputPart::Media(MediaPart {
                id: None,
                kind: MediaKind::Image,
                source,
                resolution: None,
            }))
        }
        _ => Some(InputPart::Json(value.clone())),
    }
}

fn decode_asset(value: &Value) -> Option<MediaAsset> {
    if let Some(uri) = value.as_str() {
        let source = match parse_data_uri(uri) {
            Some((mime_type, data)) => MediaSource::Data { mime_type, data },
            None => MediaSource::Uri {
                uri: uri.to_owned(),
                mime_type: None,
            },
        };
        return Some(MediaAsset {
            kind: MediaKind::Image,
            source,
        });
    }
    let map = value.as_object()?;
    let data = map
        .get("data_base64")
        .or_else(|| map.get("data"))
        .and_then(Value::as_str);
    let mime = map
        .get("mime_type")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            map.get("format").and_then(Value::as_str).map(|fmt| {
                let norm = if fmt == "jpg" { "jpeg" } else { fmt };
                format!("image/{norm}")
            })
        });
    if let Some(data) = data {
        return Some(MediaAsset {
            kind: MediaKind::Image,
            source: MediaSource::Data {
                mime_type: mime.unwrap_or_else(|| "image/png".to_owned()),
                data: data.to_owned(),
            },
        });
    }
    let uri = map
        .get("uri")
        .or_else(|| map.get("url"))
        .and_then(Value::as_str)?;
    Some(MediaAsset {
        kind: MediaKind::Image,
        source: MediaSource::Uri {
            uri: uri.to_owned(),
            mime_type: mime,
        },
    })
}

fn decode_question(id: &str, value: &Value) -> Result<Question, DecodeError> {
    let Some(map) = value.as_object() else {
        return Err(invalid_field(
            &format!("questions.{id}"),
            "must be an object",
        ));
    };
    let kind = map
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field("type"))?;
    let instructions = map
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            if kind == "noul" {
                map.get("criteria")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            } else {
                None
            }
        })
        .unwrap_or_default();
    let instructions = Instruction::Text(instructions);

    match kind {
        "noul" | "predicate" => {
            let criteria = map
                .get("criteria")
                .and_then(Value::as_object)
                .map(|c| NoulCriteria {
                    true_desc: c.get("true").and_then(Value::as_str).map(str::to_owned),
                    false_desc: c.get("false").and_then(Value::as_str).map(str::to_owned),
                });
            Ok(Question::Noul {
                instructions,
                criteria,
            })
        }
        "choice" => {
            let options = decode_choice_criteria(id, map.get("criteria"))?;
            Ok(Question::Choice {
                instructions,
                options,
            })
        }
        "score" => {
            let (levels, scale_base) =
                decode_score_criteria(id, map.get("criteria"), map.get("levels"))?;
            Ok(Question::Score {
                instructions,
                levels,
                scale_base,
            })
        }
        "locate" => Ok(Question::Locate { instructions }),
        "box" => Ok(Question::Box { instructions }),
        other if other.starts_with("extract_") || other.starts_with("multi_extract_") => {
            Ok(Question::Extract {
                kind: other.to_owned(),
                instructions,
            })
        }
        other => Err(invalid_field(
            &format!("questions.{id}.type"),
            format!("unsupported question type {other}"),
        )),
    }
}

fn decode_choice_criteria(
    id: &str,
    criteria: Option<&Value>,
) -> Result<Vec<ChoiceOption>, DecodeError> {
    match criteria {
        Some(Value::Object(map)) => Ok(map
            .iter()
            .map(|(key, val)| ChoiceOption {
                id: key.clone(),
                description: val.as_str().filter(|s| !s.is_empty()).map(str::to_owned),
            })
            .collect()),
        Some(Value::Array(items)) => {
            let mut options = Vec::with_capacity(items.len());
            for item in items {
                if let Some(label) = item.as_str() {
                    options.push(ChoiceOption {
                        id: label.to_owned(),
                        description: None,
                    });
                } else if let Some(obj) = item.as_object()
                    && let Some(val) = obj
                        .get("value")
                        .or_else(|| obj.get("id"))
                        .and_then(Value::as_str)
                {
                    options.push(ChoiceOption {
                        id: val.to_owned(),
                        description: obj
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    });
                }
            }
            Ok(options)
        }
        Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) | None => {
            Err(invalid_field(
                &format!("questions.{id}.criteria"),
                "choice requires an object or array of options",
            ))
        }
    }
}

fn decode_score_criteria(
    id: &str,
    criteria: Option<&Value>,
    levels_field: Option<&Value>,
) -> Result<(Vec<ScoreLevel>, u32), DecodeError> {
    if let Some(Value::Array(items)) = criteria {
        let levels = items
            .iter()
            .filter_map(Value::as_str)
            .map(|desc| ScoreLevel {
                label: None,
                description: desc.to_owned(),
            })
            .collect();
        return Ok((levels, 0));
    }
    if let Some(Value::Object(map)) = criteria {
        if let Some(count) = map.get("levels").and_then(Value::as_u64) {
            let n = u32::try_from(count).unwrap_or(5);
            let levels = (1..=n)
                .map(|i| ScoreLevel {
                    label: Some(i.to_string()),
                    description: format!("Level {i}"),
                })
                .collect();
            return Ok((levels, 1));
        }
        let mut pairs: Vec<(u32, String)> = map
            .iter()
            .filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v.as_str()?.to_owned())))
            .collect();
        pairs.sort_by_key(|(idx, _)| *idx);
        let base = pairs.first().map_or(0, |(idx, _)| *idx);
        let levels = pairs
            .into_iter()
            .map(|(_, desc)| ScoreLevel {
                label: None,
                description: desc,
            })
            .collect();
        return Ok((levels, base));
    }
    if let Some(count) = levels_field.and_then(Value::as_u64) {
        let n = u32::try_from(count).unwrap_or(5);
        let levels = (1..=n)
            .map(|i| ScoreLevel {
                label: Some(i.to_string()),
                description: format!("Level {i}"),
            })
            .collect();
        return Ok((levels, 1));
    }
    Err(invalid_field(
        &format!("questions.{id}.criteria"),
        "score requires rubric levels",
    ))
}

pub(super) fn encode_request(request: &DecisionRequest) -> Result<EncodedDecision, DecodeError> {
    encode_request_with(request, true, false)
}

pub(super) fn encode_request_with(
    request: &DecisionRequest,
    include_model: bool,
    include_mode: bool,
) -> Result<EncodedDecision, DecodeError> {
    let mut notes = Vec::new();
    let mut assets_map = Map::new();
    let mut has_images = false;
    for (key, asset) in &request.assets {
        has_images = true;
        assets_map.insert(
            key.clone(),
            Value::String(media_source_to_uri(&asset.source)),
        );
    }

    let state = match &request.input {
        Input::Text(text) => Value::String(text.clone()),
        Input::Json(value) => value.clone(),
        Input::Parts(parts) => {
            let mut segments = Vec::new();
            let mut extracted = false;
            let mut img_idx = assets_map.len();
            for part in parts {
                match part {
                    InputPart::Text(text) => segments.push(text.clone()),
                    InputPart::Json(val) => segments.push(val.to_string()),
                    InputPart::Media(media) => {
                        has_images = true;
                        let key = media.id.clone().unwrap_or_else(|| {
                            let id = format!("asset_{img_idx}");
                            img_idx += 1;
                            id
                        });
                        assets_map.insert(
                            key.clone(),
                            Value::String(media_source_to_uri(&media.source)),
                        );
                        segments.push(key);
                        extracted = true;
                    }
                }
            }
            if extracted {
                notes.push(DecisionNote::MediaExtractedToAssets);
            }
            Value::String(segments.join("\n"))
        }
    };

    let mut questions = Map::new();
    for named in &request.questions {
        if matches!(named.question, Question::Box { .. }) {
            has_images = true;
        }
        questions.insert(named.id.clone(), encode_question(&named.question));
    }

    let mut root = Map::new();
    if include_model {
        root.insert("model".to_owned(), Value::String(request.model.clone()));
    }
    if include_mode && let Some(mode) = request.mode {
        root.insert("mode".to_owned(), Value::String(mode.as_str().to_owned()));
    }
    root.insert("state".to_owned(), state);
    if !assets_map.is_empty() {
        root.insert("assets".to_owned(), Value::Object(assets_map));
    }
    if let Some(reference_date) = &request.reference_date {
        root.insert(
            "reference_date".to_owned(),
            Value::String(reference_date.clone()),
        );
    }
    root.insert("questions".to_owned(), Value::Object(questions));

    let mut extra_headers = Vec::new();
    // TypeSafe gates experimental image and bounding-box inputs behind this opt-in header.
    // https://typesafe.ai/docs
    if has_images {
        extra_headers.push(("TypeSafe-Danger-Zone-Images", "true"));
    }

    let body = Bytes::from(serde_json::to_vec(&Value::Object(root))?);
    Ok(EncodedDecision {
        body,
        extra_headers,
        notes,
    })
}

pub(super) fn encode_question(question: &Question) -> Value {
    match question {
        Question::Noul {
            instructions,
            criteria,
        } => {
            let mut obj = Map::new();
            obj.insert("type".to_owned(), Value::String("noul".to_owned()));
            obj.insert(
                "instructions".to_owned(),
                Value::String(instructions.text_lossy()),
            );
            if let Some(c) = criteria {
                let mut crit = Map::new();
                if let Some(t) = &c.true_desc {
                    crit.insert("true".to_owned(), Value::String(t.clone()));
                }
                if let Some(f) = &c.false_desc {
                    crit.insert("false".to_owned(), Value::String(f.clone()));
                }
                if !crit.is_empty() {
                    obj.insert("criteria".to_owned(), Value::Object(crit));
                }
            }
            Value::Object(obj)
        }
        // Live probe of api.typesafe.ai confirmed `choice.criteria` must be a JSON object
        // (arrays return 422 dict_type).
        Question::Choice {
            instructions,
            options,
        } => {
            let mut crit = Map::new();
            for opt in options {
                crit.insert(
                    opt.id.clone(),
                    Value::String(opt.description.clone().unwrap_or_default()),
                );
            }
            json!({
                "type": "choice",
                "instructions": instructions.text_lossy(),
                "criteria": Value::Object(crit),
            })
        }
        Question::Score {
            instructions,
            levels,
            ..
        } => {
            let crit: Vec<Value> = levels
                .iter()
                .map(|lvl| {
                    let text = match &lvl.label {
                        Some(label) if !lvl.description.is_empty() && lvl.description != *label => {
                            format!("{label}: {}", lvl.description)
                        }
                        Some(label) if lvl.description.is_empty() => label.clone(),
                        Some(_) | None => lvl.description.clone(),
                    };
                    Value::String(text)
                })
                .collect();
            json!({
                "type": "score",
                "instructions": instructions.text_lossy(),
                "criteria": crit,
            })
        }
        Question::Locate { instructions } => json!({
            "type": "locate",
            "instructions": instructions.text_lossy(),
        }),
        Question::Box { instructions } => json!({
            "type": "box",
            "instructions": instructions.text_lossy(),
        }),
        Question::Extract { kind, instructions } => json!({
            "type": kind,
            "instructions": instructions.text_lossy(),
        }),
    }
}

pub(super) fn media_source_to_uri(source: &MediaSource) -> String {
    match source {
        MediaSource::Data { mime_type, data } => to_data_uri(mime_type, data),
        MediaSource::Uri { uri, .. } => uri.clone(),
    }
}

pub(super) fn decode_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    decode_response_object(request, &value, "answers")
}

pub(super) fn decode_response_object(
    request: &DecisionRequest,
    root: &Value,
    answers_key: &str,
) -> Result<DecisionResponse, DecodeError> {
    let Some(obj) = root.as_object() else {
        return Err(DecodeError::Json(
            "response body must be an object".to_owned(),
        ));
    };
    let id = obj.get("id").and_then(Value::as_str).map(str::to_owned);
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&request.model)
        .to_owned();
    let truncated = obj.get("truncated").and_then(Value::as_bool);
    let blocked = obj
        .get("prompt_feedback")
        .and_then(Value::as_object)
        .and_then(|pf| {
            let reason = pf.get("block_reason").and_then(Value::as_str)?;
            Some(BlockFeedback {
                reason: reason.to_owned(),
                message: pf
                    .get("block_reason_message")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        });

    let answers_map = obj
        .get(answers_key)
        .or_else(|| obj.get("answers"))
        .or_else(|| obj.get("results"))
        .and_then(Value::as_object);

    let mut answers = Vec::new();
    if let Some(map) = answers_map {
        for named in &request.questions {
            if let Some(raw) = map.get(&named.id) {
                answers.push(NamedAnswer {
                    id: named.id.clone(),
                    answer: decode_answer(&named.question, raw)?,
                });
            }
        }
    }

    let usage = decode_usage(obj);
    Ok(DecisionResponse {
        id,
        model,
        answers,
        blocked,
        truncated,
        usage,
    })
}

pub(super) fn decode_usage(obj: &Map<String, Value>) -> DecisionUsage {
    let usage = obj.get("usage").and_then(Value::as_object).unwrap_or(obj);
    let input_tokens = usage
        .get("input_tokens")
        .or_else(|| usage.get("prompt_tokens"))
        .or_else(|| usage.get("total_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = usage
        .get("output_tokens")
        .or_else(|| usage.get("completion_tokens"))
        .or_else(|| usage.get("total_output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached_tokens = usage
        .get("cached_tokens")
        .or_else(|| usage.get("total_cached_tokens"))
        .and_then(Value::as_u64);
    DecisionUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
    }
}

pub(super) fn decode_answer(question: &Question, raw: &Value) -> Result<Answer, DecodeError> {
    let Some(obj) = raw.as_object() else {
        return Err(DecodeError::Json("answer must be an object".to_owned()));
    };
    if let Some(reason) = obj.get("refusal").and_then(Value::as_str) {
        return Ok(Answer::Refusal {
            reason: reason.to_owned(),
        });
    }
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_else(|| question.kind_name());

    match kind {
        "noul" | "predicate" => {
            let probability = obj
                .get("noul")
                .or_else(|| obj.get("predicate"))
                .or_else(|| obj.get("probability"))
                .or_else(|| obj.get("result"))
                .and_then(Value::as_f64)
                .ok_or_else(|| missing_field("noul"))?;
            let confidence = obj.get("confidence").and_then(Value::as_f64);
            Ok(Answer::Noul {
                probability,
                confidence,
            })
        }
        "choice" => {
            let choice = obj
                .get("choice")
                .or_else(|| obj.get("value"))
                .and_then(Value::as_str)
                .ok_or_else(|| missing_field("choice"))?
                .to_owned();
            let probabilities = decode_choice_probabilities(question, obj);
            let confidence = obj.get("confidence").and_then(Value::as_f64);
            Ok(Answer::Choice {
                choice,
                probabilities,
                confidence,
            })
        }
        "score" => {
            let (probabilities, scale_base) = decode_score_probabilities(question, obj);
            let score = obj
                .get("score")
                .or_else(|| obj.get("expected_score"))
                .or_else(|| obj.get("value"))
                .and_then(Value::as_f64)
                .unwrap_or_else(|| {
                    probabilities
                        .iter()
                        .enumerate()
                        .map(|(idx, (_, p))| {
                            let level =
                                scale_base.saturating_add(u32::try_from(idx).unwrap_or(u32::MAX));
                            f64::from(level) * p
                        })
                        .sum()
                });
            let legend = decode_legend(obj);
            let confidence = obj.get("confidence").and_then(Value::as_f64);
            Ok(Answer::Score {
                score,
                probabilities,
                legend,
                confidence,
                scale_base,
            })
        }
        "locate" => {
            let spans = obj
                .get("spans")
                .and_then(Value::as_array)
                .map_or_default(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let m = item.as_object()?;
                            Some(TextSpan {
                                start: m.get("start").and_then(Value::as_u64)?,
                                end: m.get("end").and_then(Value::as_u64)?,
                                text: m.get("text").and_then(Value::as_str)?.to_owned(),
                                score: m.get("score").and_then(Value::as_f64),
                            })
                        })
                        .collect()
                });
            Ok(Answer::Locate { spans })
        }
        "box" => {
            let boxes = obj
                .get("boxes")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(decode_box).collect())
                .or_else(|| decode_box(raw).map(|b| vec![b]))
                .unwrap_or_default();
            Ok(Answer::Box { boxes })
        }
        other if other.starts_with("extract_") || other.starts_with("multi_extract_") => {
            Ok(Answer::Extract {
                kind: other.to_owned(),
                value: obj.get("value").cloned().unwrap_or(Value::Null),
                confidence: obj.get("confidence").and_then(Value::as_f64),
            })
        }
        _ => Err(invalid_field(
            "type",
            format!("unsupported answer type {kind}"),
        )),
    }
}

fn decode_box(value: &Value) -> Option<BoundingBox> {
    let m = value.as_object()?;
    Some(BoundingBox {
        top: m.get("top").and_then(Value::as_f64)?,
        left: m.get("left").and_then(Value::as_f64)?,
        bottom: m.get("bottom").and_then(Value::as_f64)?,
        right: m.get("right").and_then(Value::as_f64)?,
        confidence: m.get("confidence").and_then(Value::as_f64),
    })
}

fn decode_choice_probabilities(
    question: &Question,
    obj: &Map<String, Value>,
) -> Vec<(String, f64)> {
    let Some(map) = obj
        .get("probabilities")
        .or_else(|| obj.get("distribution"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Question::Choice { options, .. } = question {
        for opt in options {
            if let Some(p) = map.get(&opt.id).and_then(Value::as_f64) {
                out.push((opt.id.clone(), p));
            }
        }
        for (k, v) in map {
            if !out.iter().any(|(existing, _)| existing == k)
                && let Some(p) = v.as_f64()
            {
                out.push((k.clone(), p));
            }
        }
        return out;
    }
    let sorted: BTreeMap<&String, &Value> = map.iter().collect();
    for (k, v) in sorted {
        if let Some(p) = v.as_f64() {
            out.push((k.clone(), p));
        }
    }
    out
}

fn decode_score_probabilities(
    question: &Question,
    obj: &Map<String, Value>,
) -> (Vec<(String, f64)>, u32) {
    let default_base = match question {
        Question::Score { scale_base, .. } => *scale_base,
        Question::Noul { .. }
        | Question::Choice { .. }
        | Question::Locate { .. }
        | Question::Box { .. }
        | Question::Extract { .. } => 0,
    };
    if let Some(arr) = obj.get("probabilities").and_then(Value::as_array) {
        let probs = arr
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                let idx = default_base.saturating_add(u32::try_from(i).unwrap_or(u32::MAX));
                Some((idx.to_string(), v.as_f64()?))
            })
            .collect();
        return (probs, default_base);
    }
    if let Some(map) = obj.get("probabilities").and_then(Value::as_object) {
        let mut numeric: Vec<(u32, String, f64)> = map
            .iter()
            .filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, k.clone(), v.as_f64()?)))
            .collect();
        if numeric.len() == map.len() && !numeric.is_empty() {
            numeric.sort_by_key(|(idx, _, _)| *idx);
            let base = numeric.first().map_or(default_base, |(idx, _, _)| *idx);
            let probs = numeric.into_iter().map(|(_, k, p)| (k, p)).collect();
            return (probs, base);
        }
        if let Question::Score { levels, .. } = question {
            let mut out = Vec::new();
            for (idx, lvl) in levels.iter().enumerate() {
                let key = lvl.label.as_deref().unwrap_or(lvl.description.as_str());
                if let Some(p) = map.get(key).and_then(Value::as_f64) {
                    let num = default_base.saturating_add(u32::try_from(idx).unwrap_or(u32::MAX));
                    out.push((num.to_string(), p));
                }
            }
            if !out.is_empty() {
                return (out, default_base);
            }
        }
        let sorted: BTreeMap<&String, &Value> = map.iter().collect();
        let probs = sorted
            .into_iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_f64()?)))
            .collect();
        return (probs, default_base);
    }
    (Vec::new(), default_base)
}

fn decode_legend(obj: &Map<String, Value>) -> Option<Vec<String>> {
    if let Some(arr) = obj.get("legend").and_then(Value::as_array) {
        return Some(
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        );
    }
    if let Some(map) = obj.get("legend").and_then(Value::as_object) {
        let mut pairs: Vec<(u32, String)> = map
            .iter()
            .filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v.as_str()?.to_owned())))
            .collect();
        pairs.sort_by_key(|(idx, _)| *idx);
        return Some(pairs.into_iter().map(|(_, text)| text).collect());
    }
    None
}

pub(super) fn encode_response(
    request: &DecisionRequest,
    response: &DecisionResponse,
) -> Result<(Bytes, Vec<DecisionNote>), DecodeError> {
    let mut notes = Vec::new();
    let mut answers = Map::new();
    for named in &response.answers {
        let question = request
            .questions
            .iter()
            .find(|q| q.id == named.id)
            .map(|q| &q.question);
        let value = encode_answer(question, &named.answer, &mut notes);
        answers.insert(named.id.clone(), value);
    }
    if answers.is_empty()
        && let Some(blocked) = &response.blocked
    {
        for named in &request.questions {
            answers.insert(
                named.id.clone(),
                json!({
                    "type": "refusal",
                    "refusal": blocked.message.as_deref().unwrap_or(&blocked.reason),
                }),
            );
        }
        notes.push(DecisionNote::BlockMappedToRefusal);
    }

    let mut root = Map::new();
    root.insert("model".to_owned(), Value::String(response.model.clone()));
    root.insert("answers".to_owned(), Value::Object(answers));
    root.insert(
        "usage".to_owned(),
        json!({
            "input_tokens": response.usage.input_tokens,
            "output_tokens": response.usage.output_tokens,
        }),
    );
    if let Some(truncated) = response.truncated {
        root.insert("truncated".to_owned(), Value::Bool(truncated));
    }
    notes.sort_unstable();
    notes.dedup();
    Ok((
        Bytes::from(serde_json::to_vec(&Value::Object(root))?),
        notes,
    ))
}

fn encode_answer(
    question: Option<&Question>,
    answer: &Answer,
    notes: &mut Vec<DecisionNote>,
) -> Value {
    match answer {
        Answer::Noul {
            probability,
            confidence,
        } => {
            let mut obj = Map::new();
            obj.insert("type".to_owned(), Value::String("noul".to_owned()));
            obj.insert("noul".to_owned(), json!(probability));
            if let Some(conf) = confidence {
                obj.insert("confidence".to_owned(), json!(conf));
            }
            Value::Object(obj)
        }
        Answer::Choice {
            choice,
            probabilities,
            confidence,
        } => {
            let mut probs = Map::new();
            for (k, p) in probabilities {
                probs.insert(k.clone(), json!(p));
            }
            let conf = confidence.unwrap_or_else(|| {
                notes.push(DecisionNote::ConfidenceDerived);
                derived_max_confidence(probabilities)
            });
            json!({
                "type": "choice",
                "choice": choice,
                "confidence": conf,
                "probabilities": Value::Object(probs),
            })
        }
        Answer::Score {
            score,
            probabilities,
            legend,
            confidence,
            scale_base,
        } => {
            let target_base = match question {
                Some(Question::Score { scale_base, .. }) => *scale_base,
                _ => 0,
            };
            let (adj_score, reindexed) =
                reindex_score(*score, probabilities, *scale_base, target_base);
            if reindexed {
                notes.push(DecisionNote::ScoreReindexed);
            }
            let mut probs = Map::new();
            for (idx, (_, p)) in probabilities.iter().enumerate() {
                let key = target_base.saturating_add(u32::try_from(idx).unwrap_or(u32::MAX));
                probs.insert(key.to_string(), json!(p));
            }
            let legend_items: Vec<String> = match legend {
                Some(items) => items.clone(),
                None => match question {
                    Some(Question::Score { levels, .. }) => {
                        levels.iter().map(|lvl| lvl.description.clone()).collect()
                    }
                    _ => Vec::new(),
                },
            };
            let mut legend_map = Map::new();
            for (idx, text) in legend_items.iter().enumerate() {
                let key = target_base.saturating_add(u32::try_from(idx).unwrap_or(u32::MAX));
                legend_map.insert(key.to_string(), Value::String(text.clone()));
            }
            let conf = confidence.unwrap_or_else(|| {
                notes.push(DecisionNote::ConfidenceDerived);
                derived_max_confidence(probabilities)
            });
            let mut obj = Map::new();
            obj.insert("type".to_owned(), Value::String("score".to_owned()));
            obj.insert("score".to_owned(), json!(adj_score));
            obj.insert("confidence".to_owned(), json!(conf));
            if !legend_map.is_empty() {
                obj.insert("legend".to_owned(), Value::Object(legend_map));
            }
            obj.insert("probabilities".to_owned(), Value::Object(probs));
            Value::Object(obj)
        }
        Answer::Locate { spans } => {
            let list: Vec<Value> = spans
                .iter()
                .map(|s| {
                    let mut m = Map::new();
                    m.insert("start".to_owned(), json!(s.start));
                    m.insert("end".to_owned(), json!(s.end));
                    m.insert("text".to_owned(), Value::String(s.text.clone()));
                    if let Some(score) = s.score {
                        m.insert("score".to_owned(), json!(score));
                    }
                    Value::Object(m)
                })
                .collect();
            json!({ "type": "locate", "spans": list })
        }
        Answer::Box { boxes } => {
            let list: Vec<Value> = boxes
                .iter()
                .map(|b| {
                    let mut m = Map::new();
                    m.insert("top".to_owned(), json!(b.top));
                    m.insert("left".to_owned(), json!(b.left));
                    m.insert("bottom".to_owned(), json!(b.bottom));
                    m.insert("right".to_owned(), json!(b.right));
                    if let Some(conf) = b.confidence {
                        m.insert("confidence".to_owned(), json!(conf));
                    }
                    Value::Object(m)
                })
                .collect();
            json!({ "type": "box", "boxes": list })
        }
        Answer::Extract {
            kind,
            value,
            confidence,
        } => {
            let mut m = Map::new();
            m.insert("type".to_owned(), Value::String(kind.clone()));
            m.insert("value".to_owned(), value.clone());
            if let Some(conf) = confidence {
                m.insert("confidence".to_owned(), json!(conf));
            }
            Value::Object(m)
        }
        Answer::Refusal { reason } => json!({
            "type": "refusal",
            "refusal": reason,
        }),
    }
}
