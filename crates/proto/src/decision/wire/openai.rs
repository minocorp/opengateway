use bytes::Bytes;
use serde_json::{Map, Value, json};

use super::super::EncodedDecision;
use super::super::features::DecisionNote;
use super::super::ir::{
    Answer, ChoiceOption, DecisionRequest, DecisionResponse, Input, InputPart, Instruction,
    MediaKind, MediaPart, MediaSource, NamedAnswer, NamedQuestion, Question, ScoreLevel,
    parse_data_uri,
};
use super::super::{invalid_field, missing_field};
use super::systemone::{decode_answer, decode_usage, media_source_to_uri};
use super::{derived_max_confidence, derived_noul_confidence, reindex_score};
use crate::codec::DecodeError;

// OpenAI Decisions API (POST /v1/decisions, gpt-6-luna):
// uses `input` + array of `questions` with `predicate`, `choice` (`choices`), `score` (`levels`).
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
    let input = decode_input(raw_input);

    let raw_questions = object
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| missing_field("questions"))?;
    let mut questions = Vec::with_capacity(raw_questions.len());
    for (idx, item) in raw_questions.iter().enumerate() {
        questions.push(decode_question(idx, item)?);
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

fn decode_input(value: &Value) -> Input {
    match value {
        Value::String(text) => Input::Text(text.clone()),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                if let Some(text) = item.as_str() {
                    parts.push(InputPart::Text(text.to_owned()));
                } else if let Some(map) = item.as_object() {
                    if let Some(kind) = map.get("type").and_then(Value::as_str) {
                        match kind {
                            "text" | "input_text" => {
                                if let Some(text) = map.get("text").and_then(Value::as_str) {
                                    parts.push(InputPart::Text(text.to_owned()));
                                }
                            }
                            "image" | "input_image" | "image_url" => {
                                if let Some(uri) = map
                                    .get("image_url")
                                    .and_then(|v| {
                                        v.as_str().or_else(|| v.get("url").and_then(Value::as_str))
                                    })
                                    .or_else(|| map.get("uri").and_then(Value::as_str))
                                {
                                    let source = match parse_data_uri(uri) {
                                        Some((mime_type, data)) => {
                                            MediaSource::Data { mime_type, data }
                                        }
                                        None => MediaSource::Uri {
                                            uri: uri.to_owned(),
                                            mime_type: None,
                                        },
                                    };
                                    parts.push(InputPart::Media(MediaPart {
                                        id: None,
                                        kind: MediaKind::Image,
                                        source,
                                        resolution: None,
                                    }));
                                }
                            }
                            _ => parts.push(InputPart::Json(item.clone())),
                        }
                    } else if let Some(content) = map.get("content") {
                        match decode_input(content) {
                            Input::Text(text) => parts.push(InputPart::Text(text)),
                            Input::Json(val) => parts.push(InputPart::Json(val)),
                            Input::Parts(inner) => parts.extend(inner),
                        }
                    } else {
                        parts.push(InputPart::Json(item.clone()));
                    }
                }
            }
            if parts.is_empty() {
                Input::Json(value.clone())
            } else {
                Input::Parts(parts)
            }
        }
        Value::Object(_) | Value::Null | Value::Bool(_) | Value::Number(_) => {
            Input::Json(value.clone())
        }
    }
}

fn decode_question(idx: usize, value: &Value) -> Result<NamedQuestion, DecodeError> {
    let Some(map) = value.as_object() else {
        return Err(invalid_field(
            &format!("questions[{idx}]"),
            "must be an object",
        ));
    };
    let name = map
        .get("name")
        .or_else(|| map.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| missing_field("name"))?
        .to_owned();
    let kind = map
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| missing_field("type"))?;
    let instructions = Instruction::Text(
        map.get("instructions")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    );

    let question = match kind {
        "predicate" | "noul" => Question::Noul {
            instructions,
            criteria: None,
        },
        "choice" => {
            let items = map
                .get("choices")
                .or_else(|| map.get("options"))
                .and_then(Value::as_array)
                .ok_or_else(|| missing_field("choices"))?;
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
                        .or_else(|| obj.get("label"))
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
            Question::Choice {
                instructions,
                options,
            }
        }
        "score" => {
            let items = map
                .get("levels")
                .and_then(Value::as_array)
                .ok_or_else(|| missing_field("levels"))?;
            let mut levels = Vec::with_capacity(items.len());
            for item in items {
                if let Some(text) = item.as_str() {
                    levels.push(ScoreLevel {
                        label: Some(text.to_owned()),
                        description: text.to_owned(),
                    });
                } else if let Some(obj) = item.as_object() {
                    let label = obj.get("label").and_then(Value::as_str).map(str::to_owned);
                    let description = obj
                        .get("description")
                        .and_then(Value::as_str)
                        .or(label.as_deref())
                        .unwrap_or_default()
                        .to_owned();
                    levels.push(ScoreLevel { label, description });
                }
            }
            Question::Score {
                instructions,
                levels,
                scale_base: 0,
            }
        }
        "box" => Question::Box { instructions },
        "locate" => Question::Locate { instructions },
        other => {
            return Err(invalid_field(
                &format!("questions[{idx}].type"),
                format!("unsupported question type {other}"),
            ));
        }
    };

    Ok(NamedQuestion { id: name, question })
}

pub(super) fn encode_request(request: &DecisionRequest) -> Result<EncodedDecision, DecodeError> {
    let mut notes = Vec::new();
    let input = match (&request.input, request.assets.is_empty()) {
        (Input::Text(text), true) => Value::String(text.clone()),
        (Input::Json(val), true) => val.clone(),
        _ => {
            let mut parts = Vec::new();
            match &request.input {
                Input::Text(text) => parts.push(json!({ "type": "input_text", "text": text })),
                Input::Json(val) => {
                    parts.push(json!({ "type": "input_text", "text": val.to_string() }));
                }
                Input::Parts(items) => {
                    for item in items {
                        match item {
                            InputPart::Text(text) => {
                                parts.push(json!({ "type": "input_text", "text": text }));
                            }
                            InputPart::Json(val) => {
                                parts
                                    .push(json!({ "type": "input_text", "text": val.to_string() }));
                            }
                            InputPart::Media(media) => {
                                parts.push(json!({
                                    "type": "input_image",
                                    "image_url": media_source_to_uri(&media.source),
                                }));
                            }
                        }
                    }
                }
            }
            if !request.assets.is_empty() {
                for (_, asset) in &request.assets {
                    parts.push(json!({
                        "type": "input_image",
                        "image_url": media_source_to_uri(&asset.source),
                    }));
                }
                notes.push(DecisionNote::AssetsInlined);
            }
            Value::Array(parts)
        }
    };

    let questions: Vec<Value> = request
        .questions
        .iter()
        .map(|named| match &named.question {
            Question::Noul { instructions, .. } => json!({
                "type": "predicate",
                "name": named.id,
                "instructions": instructions.text_lossy(),
            }),
            Question::Choice {
                instructions,
                options,
            } => {
                let choices: Vec<Value> = options
                    .iter()
                    .map(|opt| {
                        let mut m = Map::new();
                        m.insert("value".to_owned(), Value::String(opt.id.clone()));
                        if let Some(desc) = &opt.description {
                            m.insert("description".to_owned(), Value::String(desc.clone()));
                        }
                        Value::Object(m)
                    })
                    .collect();
                json!({
                    "type": "choice",
                    "name": named.id,
                    "instructions": instructions.text_lossy(),
                    "choices": choices,
                })
            }
            Question::Score {
                instructions,
                levels,
                ..
            } => {
                let levels_json: Vec<Value> = levels
                    .iter()
                    .enumerate()
                    .map(|(idx, lvl)| {
                        let label = lvl.label.clone().unwrap_or_else(|| idx.to_string());
                        json!({
                            "label": label,
                            "description": lvl.description,
                        })
                    })
                    .collect();
                json!({
                    "type": "score",
                    "name": named.id,
                    "instructions": instructions.text_lossy(),
                    "levels": levels_json,
                })
            }
            Question::Box { instructions } => json!({
                "type": "box",
                "name": named.id,
                "instructions": instructions.text_lossy(),
            }),
            Question::Locate { instructions } => json!({
                "type": "locate",
                "name": named.id,
                "instructions": instructions.text_lossy(),
            }),
            Question::Extract { kind, instructions } => json!({
                "type": kind,
                "name": named.id,
                "instructions": instructions.text_lossy(),
            }),
        })
        .collect();

    let body = json!({
        "model": request.model,
        "input": input,
        "questions": questions,
    });
    Ok(EncodedDecision {
        body: Bytes::from(serde_json::to_vec(&body)?),
        extra_headers: Vec::new(),
        notes,
    })
}

pub(super) fn decode_response(
    request: &DecisionRequest,
    body: &[u8],
) -> Result<DecisionResponse, DecodeError> {
    let value: Value = serde_json::from_slice(body)?;
    let Some(obj) = value.as_object() else {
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
    let raw_answers = obj
        .get("answers")
        .and_then(Value::as_array)
        .ok_or_else(|| missing_field("answers"))?;

    let mut answers = Vec::with_capacity(raw_answers.len());
    for (idx, item) in raw_answers.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| request.questions.get(idx).map(|q| q.id.clone()))
            .ok_or_else(|| missing_field("name"))?;
        let question = request
            .questions
            .iter()
            .find(|q| q.id == name)
            .or_else(|| request.questions.get(idx))
            .map(|q| &q.question);
        let fallback = Question::Noul {
            instructions: Instruction::Text(String::new()),
            criteria: None,
        };
        let answer = decode_answer(question.unwrap_or(&fallback), item)?;
        answers.push(NamedAnswer { id: name, answer });
    }

    let usage = decode_usage(obj);
    Ok(DecisionResponse {
        id,
        model,
        answers,
        blocked: None,
        truncated: None,
        usage,
    })
}

pub(super) fn encode_response(
    request: &DecisionRequest,
    response: &DecisionResponse,
) -> Result<(Bytes, Vec<DecisionNote>), DecodeError> {
    let mut notes = Vec::new();
    let mut answers = Vec::new();

    if response.answers.is_empty()
        && let Some(blocked) = &response.blocked
    {
        for named in &request.questions {
            answers.push(json!({
                "name": named.id,
                "type": "refusal",
                "refusal": blocked.message.as_deref().unwrap_or(&blocked.reason),
            }));
        }
        notes.push(DecisionNote::BlockMappedToRefusal);
    } else {
        for named in &response.answers {
            let question = request
                .questions
                .iter()
                .find(|q| q.id == named.id)
                .map(|q| &q.question);
            answers.push(encode_answer(
                &named.id,
                question,
                &named.answer,
                &mut notes,
            ));
        }
    }

    let mut root = Map::new();
    if let Some(id) = &response.id {
        root.insert("id".to_owned(), Value::String(id.clone()));
    }
    root.insert(
        "object".to_owned(),
        Value::String("decision.completion".to_owned()),
    );
    root.insert("model".to_owned(), Value::String(response.model.clone()));
    root.insert("answers".to_owned(), Value::Array(answers));
    root.insert(
        "usage".to_owned(),
        json!({
            "prompt_tokens": response.usage.input_tokens,
            "completion_tokens": response.usage.output_tokens,
            "total_tokens": response.usage.input_tokens.saturating_add(response.usage.output_tokens),
        }),
    );

    notes.sort_unstable();
    notes.dedup();
    Ok((
        Bytes::from(serde_json::to_vec(&Value::Object(root))?),
        notes,
    ))
}

fn encode_answer(
    name: &str,
    question: Option<&Question>,
    answer: &Answer,
    notes: &mut Vec<DecisionNote>,
) -> Value {
    match answer {
        Answer::Noul {
            probability,
            confidence,
        } => {
            let conf = confidence.unwrap_or_else(|| {
                notes.push(DecisionNote::ConfidenceDerived);
                derived_noul_confidence(*probability)
            });
            json!({
                "name": name,
                "type": "predicate",
                "probability": probability,
                "confidence": conf,
            })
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
                "name": name,
                "type": "choice",
                "choice": choice,
                "probabilities": Value::Object(probs),
                "confidence": conf,
            })
        }
        Answer::Score {
            score,
            probabilities,
            confidence,
            scale_base,
            ..
        } => {
            let (adj_score, reindexed) = reindex_score(*score, probabilities, *scale_base, 0);
            if reindexed {
                notes.push(DecisionNote::ScoreReindexed);
            }
            let mut probs = Map::new();
            let labels: Vec<String> = match question {
                Some(Question::Score { levels, .. }) => levels
                    .iter()
                    .enumerate()
                    .map(|(i, lvl)| lvl.label.clone().unwrap_or_else(|| i.to_string()))
                    .collect(),
                _ => Vec::new(),
            };
            for (idx, (k, p)) in probabilities.iter().enumerate() {
                let key = labels.get(idx).cloned().unwrap_or_else(|| k.clone());
                probs.insert(key, json!(p));
            }
            let conf = confidence.unwrap_or_else(|| {
                notes.push(DecisionNote::ConfidenceDerived);
                derived_max_confidence(probabilities)
            });
            json!({
                "name": name,
                "type": "score",
                "score": adj_score,
                "probabilities": Value::Object(probs),
                "confidence": conf,
            })
        }
        Answer::Locate { spans } => {
            let list: Vec<Value> = spans
                .iter()
                .map(|s| {
                    json!({
                        "start": s.start,
                        "end": s.end,
                        "text": s.text,
                        "score": s.score,
                    })
                })
                .collect();
            json!({ "name": name, "type": "locate", "spans": list })
        }
        Answer::Box { boxes } => {
            let list: Vec<Value> = boxes
                .iter()
                .map(|b| {
                    json!({
                        "top": b.top,
                        "left": b.left,
                        "bottom": b.bottom,
                        "right": b.right,
                        "confidence": b.confidence,
                    })
                })
                .collect();
            json!({ "name": name, "type": "box", "boxes": list })
        }
        Answer::Extract {
            kind,
            value,
            confidence,
        } => json!({
            "name": name,
            "type": kind,
            "value": value,
            "confidence": confidence,
        }),
        Answer::Refusal { reason } => json!({
            "name": name,
            "type": "refusal",
            "refusal": reason,
        }),
    }
}
