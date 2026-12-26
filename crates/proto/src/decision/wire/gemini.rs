use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::super::EncodedDecision;
use super::super::features::DecisionNote;
use super::super::ir::{
    Answer, ChoiceOption, DecisionRequest, DecisionResponse, Input, InputPart, Instruction,
    MediaKind, MediaPart, MediaResolution, MediaSource, NamedQuestion, NoulCriteria, Question,
    ScoreLevel, canonical_json,
};
use super::super::{invalid_field, missing_field};
use super::systemone::decode_response_object;
use super::{derived_max_confidence, derived_noul_confidence, reindex_score};
use crate::codec::DecodeError;

// Gemini Decisions API (POST /v1beta/decisions, gemini-decision-1 & gemini-decision-2):
// https://aistudio.google.com/docs/decisions-api.md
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
    let raw_input = object.get("input").ok_or_else(|| missing_field("input"))?;
    let input = decode_input(raw_input)?;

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

    Ok(DecisionRequest {
        model,
        input,
        assets: Vec::new(),
        questions,
        reference_date: None,
        mode: None,
    })
}

fn decode_input(value: &Value) -> Result<Input, DecodeError> {
    match value {
        Value::String(text) => Ok(Input::Text(text.clone())),
        Value::Object(_) => Ok(Input::Parts(vec![decode_content_part(value)?])),
        Value::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(decode_content_part(item)?);
            }
            Ok(Input::Parts(parts))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => Err(invalid_field(
            "input",
            "must be string, content object or array",
        )),
    }
}

fn decode_content_part(value: &Value) -> Result<InputPart, DecodeError> {
    let Some(map) = value.as_object() else {
        return Err(invalid_field("input", "content block must be an object"));
    };
    let kind = map
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field("type"))?;
    match kind {
        "text" => Ok(InputPart::Text(
            map.get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| missing_field("text"))?
                .to_owned(),
        )),
        "image" | "audio" | "video" | "document" => {
            let media_kind = match kind {
                "image" => MediaKind::Image,
                "audio" => MediaKind::Audio,
                "video" => MediaKind::Video,
                _ => MediaKind::Document,
            };
            let mime = map
                .get("mime_type")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let source = if let Some(data) = map.get("data").and_then(Value::as_str) {
                MediaSource::Data {
                    mime_type: mime.ok_or_else(|| missing_field("mime_type"))?,
                    data: data.to_owned(),
                }
            } else if let Some(uri) = map.get("uri").and_then(Value::as_str) {
                MediaSource::Uri {
                    uri: uri.to_owned(),
                    mime_type: mime,
                }
            } else {
                return Err(missing_field("data"));
            };
            let resolution = map
                .get("resolution")
                .and_then(Value::as_str)
                .and_then(MediaResolution::parse);
            Ok(InputPart::Media(MediaPart {
                id: None,
                kind: media_kind,
                source,
                resolution,
            }))
        }
        other => Err(invalid_field(
            "input.type",
            format!("unsupported content type {other}"),
        )),
    }
}

fn decode_instruction(value: &Value) -> Result<Instruction, DecodeError> {
    match value {
        Value::String(text) => Ok(Instruction::Text(text.clone())),
        Value::Object(_) => Ok(Instruction::Parts(vec![decode_content_part(value)?])),
        Value::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(decode_content_part(item)?);
            }
            Ok(Instruction::Parts(parts))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => Err(invalid_field(
            "instructions",
            "must be string or content block",
        )),
    }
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
    let instructions = decode_instruction(
        map.get("instructions")
            .ok_or_else(|| missing_field("instructions"))?,
    )?;

    match kind {
        "noul" => {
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
            let crit = map
                .get("criteria")
                .and_then(Value::as_object)
                .ok_or_else(|| missing_field("criteria"))?;
            let options = crit
                .iter()
                .map(|(k, v)| ChoiceOption {
                    id: k.clone(),
                    description: v.as_str().filter(|s| !s.is_empty()).map(str::to_owned),
                })
                .collect();
            Ok(Question::Choice {
                instructions,
                options,
            })
        }
        "score" => {
            let crit = map
                .get("criteria")
                .and_then(Value::as_array)
                .ok_or_else(|| missing_field("criteria"))?;
            let levels = crit
                .iter()
                .filter_map(Value::as_str)
                .map(|s| ScoreLevel {
                    label: None,
                    description: s.to_owned(),
                })
                .collect();
            Ok(Question::Score {
                instructions,
                levels,
                scale_base: 0,
            })
        }
        other => Err(invalid_field(
            &format!("questions.{id}.type"),
            format!("unsupported question type {other}"),
        )),
    }
}

pub(super) fn encode_request(request: &DecisionRequest) -> Result<EncodedDecision, DecodeError> {
    let mut notes = Vec::new();
    let input = match (&request.input, request.assets.is_empty()) {
        (Input::Text(text), true) => Value::String(text.clone()),
        (Input::Json(val), true) => {
            notes.push(DecisionNote::JsonStateSerialized);
            Value::String(canonical_json(val))
        }
        _ => {
            let mut parts = Vec::new();
            match &request.input {
                Input::Text(text) => parts.push(json!({ "type": "text", "text": text })),
                Input::Json(val) => {
                    notes.push(DecisionNote::JsonStateSerialized);
                    parts.push(json!({ "type": "text", "text": canonical_json(val) }));
                }
                Input::Parts(items) => {
                    for item in items {
                        parts.push(encode_content_part(item, &mut notes));
                    }
                }
            }
            if !request.assets.is_empty() {
                for (_, asset) in &request.assets {
                    parts.push(encode_media(asset.kind, &asset.source, None));
                }
                notes.push(DecisionNote::AssetsInlined);
            }
            Value::Array(parts)
        }
    };

    let mut questions = Map::new();
    for named in &request.questions {
        questions.insert(
            named.id.clone(),
            encode_question(&named.question, &mut notes),
        );
    }

    let body = json!({
        "model": request.model,
        "input": input,
        "questions": Value::Object(questions),
    });
    notes.sort_unstable();
    notes.dedup();
    Ok(EncodedDecision {
        body: Bytes::from(serde_json::to_vec(&body)?),
        extra_headers: Vec::new(),
        notes,
    })
}

fn encode_content_part(part: &InputPart, notes: &mut Vec<DecisionNote>) -> Value {
    match part {
        InputPart::Text(text) => json!({ "type": "text", "text": text }),
        InputPart::Json(val) => {
            notes.push(DecisionNote::JsonStateSerialized);
            json!({ "type": "text", "text": canonical_json(val) })
        }
        InputPart::Media(media) => encode_media(media.kind, &media.source, media.resolution),
    }
}

fn encode_media(
    kind: MediaKind,
    source: &MediaSource,
    resolution: Option<MediaResolution>,
) -> Value {
    let type_name = match kind {
        MediaKind::Image => "image",
        MediaKind::Audio => "audio",
        MediaKind::Video => "video",
        MediaKind::Document => "document",
    };
    let mut obj = Map::new();
    obj.insert("type".to_owned(), Value::String(type_name.to_owned()));
    match source {
        MediaSource::Data { mime_type, data } => {
            obj.insert("data".to_owned(), Value::String(data.clone()));
            obj.insert("mime_type".to_owned(), Value::String(mime_type.clone()));
        }
        MediaSource::Uri { uri, mime_type } => {
            obj.insert("uri".to_owned(), Value::String(uri.clone()));
            if let Some(mime) = mime_type {
                obj.insert("mime_type".to_owned(), Value::String(mime.clone()));
            }
        }
    }
    if let Some(res) = resolution {
        obj.insert(
            "resolution".to_owned(),
            Value::String(res.as_str().to_owned()),
        );
    }
    Value::Object(obj)
}

fn encode_instruction(instruction: &Instruction, notes: &mut Vec<DecisionNote>) -> Value {
    match instruction {
        Instruction::Text(text) => Value::String(text.clone()),
        Instruction::Parts(parts) => Value::Array(
            parts
                .iter()
                .map(|part| encode_content_part(part, notes))
                .collect(),
        ),
    }
}

fn encode_question(question: &Question, notes: &mut Vec<DecisionNote>) -> Value {
    match question {
        Question::Noul {
            instructions,
            criteria,
        } => {
            let mut obj = Map::new();
            obj.insert("type".to_owned(), Value::String("noul".to_owned()));
            obj.insert(
                "instructions".to_owned(),
                encode_instruction(instructions, notes),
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
                "instructions": encode_instruction(instructions, notes),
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
                .map(|lvl| Value::String(lvl.description.clone()))
                .collect();
            json!({
                "type": "score",
                "instructions": encode_instruction(instructions, notes),
                "criteria": crit,
            })
        }
        Question::Locate { instructions } => json!({
            "type": "locate",
            "instructions": encode_instruction(instructions, notes),
        }),
        Question::Box { instructions } => json!({
            "type": "box",
            "instructions": encode_instruction(instructions, notes),
        }),
        Question::Extract { kind, instructions } => json!({
            "type": kind,
            "instructions": encode_instruction(instructions, notes),
        }),
    }
}

pub(super) fn decode_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    decode_response_object(request, &value, "answers")
}

pub(super) fn encode_response(
    request: &DecisionRequest,
    response: &DecisionResponse,
) -> Result<(Bytes, Vec<DecisionNote>), DecodeError> {
    let mut notes = Vec::new();
    let mut answers = Map::new();
    let mut refusal_reason: Option<String> = None;

    for named in &response.answers {
        let question = request
            .questions
            .iter()
            .find(|q| q.id == named.id)
            .map(|q| &q.question);
        match &named.answer {
            Answer::Noul {
                probability,
                confidence,
            } => {
                let conf = confidence.unwrap_or_else(|| {
                    notes.push(DecisionNote::ConfidenceDerived);
                    derived_noul_confidence(*probability)
                });
                answers.insert(
                    named.id.clone(),
                    json!({
                        "type": "noul",
                        "noul": probability,
                        "confidence": conf,
                    }),
                );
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
                answers.insert(
                    named.id.clone(),
                    json!({
                        "type": "choice",
                        "choice": choice,
                        "confidence": conf,
                        "probabilities": Value::Object(probs),
                    }),
                );
            }
            Answer::Score {
                score,
                probabilities,
                legend,
                confidence,
                scale_base,
            } => {
                let (adj_score, reindexed) = reindex_score(*score, probabilities, *scale_base, 0);
                if reindexed {
                    notes.push(DecisionNote::ScoreReindexed);
                }
                let mut probs = Map::new();
                for (idx, (_, p)) in probabilities.iter().enumerate() {
                    probs.insert(idx.to_string(), json!(p));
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
                    legend_map.insert(idx.to_string(), Value::String(text.clone()));
                }
                let conf = confidence.unwrap_or_else(|| {
                    notes.push(DecisionNote::ConfidenceDerived);
                    derived_max_confidence(probabilities)
                });
                answers.insert(
                    named.id.clone(),
                    json!({
                        "type": "score",
                        "score": adj_score,
                        "confidence": conf,
                        "legend": Value::Object(legend_map),
                        "probabilities": Value::Object(probs),
                    }),
                );
            }
            Answer::Refusal { reason } => {
                if refusal_reason.is_none() {
                    refusal_reason = Some(reason.clone());
                }
            }
            Answer::Locate { .. } | Answer::Box { .. } | Answer::Extract { .. } => {}
        }
    }

    let mut root = Map::new();
    root.insert("answers".to_owned(), Value::Object(answers));
    if let Some(blocked) = &response.blocked {
        let mut pf = Map::new();
        pf.insert(
            "block_reason".to_owned(),
            Value::String(blocked.reason.clone()),
        );
        if let Some(message) = &blocked.message {
            pf.insert(
                "block_reason_message".to_owned(),
                Value::String(message.clone()),
            );
        }
        root.insert("prompt_feedback".to_owned(), Value::Object(pf));
    } else if let Some(reason) = refusal_reason {
        root.insert(
            "prompt_feedback".to_owned(),
            json!({
                "block_reason": "OTHER",
                "block_reason_message": reason,
            }),
        );
    }
    root.insert(
        "usage".to_owned(),
        json!({
            "total_input_tokens": response.usage.input_tokens,
            "total_output_tokens": response.usage.output_tokens,
        }),
    );

    notes.sort_unstable();
    notes.dedup();
    Ok((
        Bytes::from(serde_json::to_vec(&Value::Object(root))?),
        notes,
    ))
}
