use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{Value, json};

use super::decode::{finish_reason, part_from_mime, usage_from_wire};
use super::encode::{stop_to_wire, usage_to_wire};
use super::types::{CandidateOut, ContentOut, PartOut, ResponseIn, ResponseOut};
use crate::api::Api;
use crate::codec::DecodeError;
use crate::error::{ErrorBody, ErrorKind};
use crate::ir::{Block, Event, Media, Origin, Part, StopReason, ToolKind, Usage};
use crate::sse;

#[derive(Debug, Default)]
pub struct StreamDecoder {
    started: bool,
    next_index: u32,
    text: Option<u32>,
    reasoning: Option<u32>,
    open: Vec<u32>,
    tool_called: bool,
    call_counter: u32,
}

impl StreamDecoder {
    pub fn push(&mut self, frame: &sse::Frame) -> Result<Vec<Event>, DecodeError> {
        let data = frame.data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Ok(Vec::new());
        }
        let chunk: ResponseIn = serde_json::from_str(data)?;
        let mut events = Vec::new();
        if let Some(error) = chunk.error {
            let status = error.code.unwrap_or(500);
            let kind = match error.status.as_deref() {
                Some("INVALID_ARGUMENT") => ErrorKind::InvalidRequest,
                Some("UNAUTHENTICATED") => ErrorKind::Authentication,
                Some("PERMISSION_DENIED") => ErrorKind::Permission,
                Some("NOT_FOUND") => ErrorKind::NotFound,
                Some("RESOURCE_EXHAUSTED") => ErrorKind::RateLimit,
                Some("UNAVAILABLE") => ErrorKind::Overloaded,
                _ => ErrorKind::Server,
            };
            events.push(Event::Error(ErrorBody::new(
                status,
                kind,
                error.message.unwrap_or_else(|| "gemini error".to_owned()),
            )));
            return Ok(events);
        }
        if !self.started {
            self.started = true;
            events.push(Event::Start {
                id: chunk.response_id.unwrap_or_else(|| "gem_resp".to_owned()),
                model: chunk.model_version.unwrap_or_default(),
            });
        }
        if let Some(candidate) = chunk.candidates.into_iter().next() {
            if let Some(content) = candidate.content {
                for part in content.parts {
                    if part.thought == Some(true) {
                        self.close_text(&mut events);
                        let index = self.reasoning_block(&mut events);
                        if let Some(text) = part.text.filter(|text| !text.is_empty()) {
                            events.push(Event::ReasoningDelta { index, text });
                        }
                        if part.thought_signature.is_some() {
                            events.push(Event::ReasoningOrigin {
                                index,
                                origin: Origin::Gemini {
                                    thought_signature: part.thought_signature,
                                },
                            });
                        }
                    } else if let Some(call) = part.function_call {
                        self.close_all(&mut events);
                        self.tool_called = true;
                        self.call_counter += 1;
                        let id = call
                            .id
                            .unwrap_or_else(|| format!("call_gem_{}", self.call_counter));
                        let index = self.open_block(
                            Block::ToolCall {
                                id,
                                name: call.name,
                                kind: ToolKind::Function,
                            },
                            &mut events,
                        );
                        let arguments = call
                            .args
                            .map_or_else(|| "{}".to_owned(), |value| value.to_string());
                        events.push(Event::ToolArgumentsDelta {
                            index,
                            json: arguments,
                        });
                        self.close_all(&mut events);
                    } else if let Some(text) = part.text.filter(|text| !text.is_empty()) {
                        self.close_reasoning(&mut events);
                        let index = self.text_block(&mut events);
                        events.push(Event::TextDelta { index, text });
                    } else if let Some(inline) = part.inline_data {
                        self.close_all(&mut events);
                        let mime = inline.mime_type.clone();
                        let decoded = part_from_mime(
                            &mime,
                            Media::Base64 {
                                media_type: inline.mime_type,
                                data: inline.data,
                            },
                        );
                        let index = self.open_block(Block::Media, &mut events);
                        events.push(Event::Media {
                            index,
                            part: decoded,
                        });
                        self.close_all(&mut events);
                    }
                }
            }
            if let Some(usage) = chunk.usage_metadata.as_ref() {
                events.push(Event::Usage(usage_from_wire(usage)));
            }
            if let Some(reason) = candidate.finish_reason.as_deref() {
                self.close_all(&mut events);
                events.push(Event::Stop(finish_reason(reason, self.tool_called)));
            }
        } else if let Some(usage) = chunk.usage_metadata.as_ref() {
            events.push(Event::Usage(usage_from_wire(usage)));
        }
        Ok(events)
    }

    fn open_block(&mut self, block: Block, events: &mut Vec<Event>) -> u32 {
        let index = self.next_index;
        self.next_index += 1;
        self.open.push(index);
        events.push(Event::BlockStart { index, block });
        index
    }

    fn text_block(&mut self, events: &mut Vec<Event>) -> u32 {
        if let Some(index) = self.text {
            return index;
        }
        let index = self.open_block(Block::Text, events);
        self.text = Some(index);
        index
    }

    fn reasoning_block(&mut self, events: &mut Vec<Event>) -> u32 {
        if let Some(index) = self.reasoning {
            return index;
        }
        let index = self.open_block(Block::Reasoning, events);
        self.reasoning = Some(index);
        index
    }

    fn close_text(&mut self, events: &mut Vec<Event>) {
        if let Some(index) = self.text.take() {
            self.open.retain(|&open| open != index);
            events.push(Event::BlockStop { index });
        }
    }

    fn close_reasoning(&mut self, events: &mut Vec<Event>) {
        if let Some(index) = self.reasoning.take() {
            self.open.retain(|&open| open != index);
            events.push(Event::BlockStop { index });
        }
    }

    fn close_all(&mut self, events: &mut Vec<Event>) {
        self.text = None;
        self.reasoning = None;
        for index in self.open.drain(..) {
            events.push(Event::BlockStop { index });
        }
    }
}

#[derive(Debug)]
struct PendingTool {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Default)]
pub struct StreamEncoder {
    id: String,
    model: String,
    finished: bool,
    tools: BTreeMap<u32, PendingTool>,
    usage: Option<Usage>,
    stop: Option<StopReason>,
}

impl StreamEncoder {
    pub fn push(&mut self, event: &Event) -> Vec<Bytes> {
        if self.finished {
            return Vec::new();
        }
        match event {
            Event::Start { id, model } => {
                id.clone_into(&mut self.id);
                model.clone_into(&mut self.model);
                Vec::new()
            }
            Event::TextDelta { text, .. } => self.chunk(vec![PartOut::text(text.as_str())], None),
            Event::ReasoningDelta { text, .. } | Event::ReasoningSummaryDelta { text, .. } => {
                self.chunk(vec![PartOut::thought(text.as_str(), None)], None)
            }
            Event::Media { part, .. } => match part {
                Part::Image(Media::Base64 { media_type, data })
                | Part::Audio(Media::Base64 { media_type, data })
                | Part::Video(Media::Base64 { media_type, data }) => {
                    self.chunk(vec![PartOut::inline_data(media_type, data)], None)
                }
                Part::Text(text) => self.chunk(vec![PartOut::text(text.as_str())], None),
                Part::Document(_) | Part::Image(_) | Part::Audio(_) | Part::Video(_) => Vec::new(),
            },
            Event::BlockStart {
                index,
                block: Block::ToolCall { id, name, .. },
            } => {
                self.tools.insert(
                    *index,
                    PendingTool {
                        id: id.clone(),
                        name: name.clone(),
                        arguments: String::new(),
                    },
                );
                Vec::new()
            }
            Event::ToolArgumentsDelta { index, json } => {
                if let Some(tool) = self.tools.get_mut(index) {
                    tool.arguments.push_str(json);
                }
                Vec::new()
            }
            Event::BlockStop { index } => {
                if let Some(tool) = self.tools.remove(index) {
                    let args: Value =
                        serde_json::from_str(&tool.arguments).unwrap_or_else(|_| json!({}));
                    self.chunk(
                        vec![PartOut::function_call(Some(&tool.id), &tool.name, args)],
                        None,
                    )
                } else {
                    Vec::new()
                }
            }
            Event::Usage(usage) => {
                self.usage = Some(*usage);
                Vec::new()
            }
            Event::Stop(stop) => {
                self.stop = Some(*stop);
                Vec::new()
            }
            Event::Error(body) => {
                self.finished = true;
                vec![body.sse(Api::Gemini)]
            }
            Event::BlockStart {
                block: Block::Text | Block::Reasoning | Block::Media,
                ..
            }
            | Event::ReasoningOrigin { .. } => Vec::new(),
        }
    }

    pub fn finish(&mut self) -> Vec<Bytes> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let stop = self.stop.unwrap_or(StopReason::EndTurn);
        self.chunk(Vec::new(), Some(stop_to_wire(stop)))
    }

    fn chunk(&self, parts: Vec<PartOut<'_>>, finish_reason: Option<&'static str>) -> Vec<Bytes> {
        let body = ResponseOut {
            response_id: (!self.id.is_empty()).then_some(self.id.as_str()),
            model_version: (!self.model.is_empty()).then_some(self.model.as_str()),
            candidates: vec![CandidateOut {
                index: 0,
                content: ContentOut {
                    role: Some("model"),
                    parts,
                },
                finish_reason,
            }],
            usage_metadata: finish_reason.and(self.usage).map(usage_to_wire),
        };
        serde_json::to_string(&body)
            .ok()
            .map(|json| sse::frame(None, &json))
            .into_iter()
            .collect()
    }
}
