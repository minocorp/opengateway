use std::collections::BTreeSet;

use bytes::Bytes;
use serde_json::{Value, json};

use super::encode::{search_id, search_result, usage};
use super::types::{Error, StreamEvent, stop_details, stop_reason, stop_reason_name};
use crate::ir::{Event, Searched, StopReason, Usage, call_id};
use crate::{
    Api,
    error::{DecodeError, ErrorBody, ErrorKind},
    sse,
};

#[derive(Debug, Default)]
pub(crate) struct Decoder {
    usage: Usage,
    thinking: BTreeSet<u32>,
}

impl Decoder {
    pub(crate) fn push(&mut self, frame: &sse::Frame) -> Result<Vec<Event>, DecodeError> {
        let event: StreamEvent = serde_json::from_str(&frame.data)?;
        let index = event.index;
        let mut out = Vec::new();
        match event.kind.as_str() {
            "message_start" => {
                if let Some(message) = event.message {
                    out.push(Event::Start {
                        id: message.id,
                        model: message.model,
                    });
                    message.usage.merge_into(&mut self.usage);
                    out.push(Event::Usage(self.usage));
                }
            }
            "content_block_start" => {
                let Some(block) = event.content_block else {
                    return Ok(out);
                };
                match block.kind.as_str() {
                    "text" => {
                        out.push(Event::Text { index });
                        if !block.text.is_empty() {
                            out.push(Event::Delta {
                                index,
                                text: block.text,
                            });
                        }
                    }
                    "tool_use" => {
                        out.push(Event::Tool {
                            index,
                            id: call_id(block.id),
                            name: block.name,
                            custom: false,
                        });
                        if let Some(input) = block.input.filter(|input| input.get() != "{}") {
                            out.push(Event::Delta {
                                index,
                                text: input.get().to_owned(),
                            });
                        }
                    }
                    "thinking" | "redacted_thinking" => {
                        self.thinking.insert(index);
                    }
                    other => {
                        return Err(DecodeError::unsupported(format!("answer block `{other}`")));
                    }
                }
            }
            "content_block_delta" if !self.thinking.contains(&index) => {
                if let Some(delta) = event.delta {
                    let text = match delta.kind.as_str() {
                        "text_delta" => delta.text,
                        "input_json_delta" => delta.partial_json,
                        "citations_delta" => return Ok(out),
                        other => {
                            return Err(DecodeError::unsupported(format!("delta `{other}`")));
                        }
                    };
                    out.push(Event::Delta { index, text });
                }
            }
            "content_block_stop" if !self.thinking.remove(&index) => {
                out.push(Event::Stop { index });
            }
            "message_delta" => {
                if let Some(wire) = event.usage {
                    wire.merge_into(&mut self.usage);
                    out.push(Event::Usage(self.usage));
                }
                if let Some(delta) = event.delta
                    && let Some(reason) = delta.stop_reason
                {
                    out.push(Event::End(stop_reason(&reason, delta.stop_details)));
                }
            }
            "error" => {
                if let Some(error) = event.error {
                    out.push(Event::Error(error_body(error)));
                }
            }
            _ => {}
        }
        Ok(out)
    }
}

fn error_body(error: Error) -> ErrorBody {
    let (status, kind) = match error.kind.as_str() {
        "invalid_request_error" => (400, ErrorKind::InvalidRequest),
        "rate_limit_error" => (429, ErrorKind::RateLimit),
        "overloaded_error" => (529, ErrorKind::Overloaded),
        _ => (500, ErrorKind::Server),
    };
    ErrorBody::new(status, kind, error.message)
}

#[derive(Debug, Default)]
pub(crate) struct Encoder {
    started: bool,
    finished: bool,
    next_index: u32,
    // The block of the vendor that is open, and its index for the client.
    open: Option<(u32, u32, &'static str)>,
    stop: Option<StopReason>,
    usage: Usage,
    id: String,
    searches: usize,
}

impl Encoder {
    pub(crate) fn push(&mut self, event: Event, out: &mut Vec<Bytes>) {
        if self.finished {
            return;
        }
        match event {
            Event::Start { id, model } => self.start(&id, &model, out),
            Event::Text { index } => {
                let block = json!({ "type": "text", "text": "" });
                self.open(index, "text", &block, out);
            }
            Event::Tool {
                index, id, name, ..
            } => {
                let block = json!({ "type": "tool_use", "id": id, "name": name, "input": {} });
                self.open(index, "tool", &block, out);
            }
            Event::Delta { index, text } => {
                if let Some((open, at, kind)) = self.open
                    && open == index
                {
                    let delta = if kind == "text" {
                        json!({ "type": "text_delta", "text": text })
                    } else {
                        json!({ "type": "input_json_delta", "partial_json": text })
                    };
                    emit(
                        out,
                        "content_block_delta",
                        json!({ "index": at, "delta": delta }),
                    );
                }
            }
            Event::Stop { index } => {
                if self.open.is_some_and(|(open, ..)| open == index) {
                    self.close(out);
                }
            }
            Event::Searched(searched) => self.searched(&searched, out),
            Event::Usage(usage) => self.usage = usage,
            Event::End(stop) => self.stop = Some(stop),
            Event::Error(error) => self.fail(&error, out),
        }
    }

    pub(crate) fn fail(&mut self, error: &ErrorBody, out: &mut Vec<Bytes>) {
        if !self.finished {
            self.finished = true;
            out.push(error.sse(Api::Messages));
        }
    }

    pub(crate) fn finish(&mut self, out: &mut Vec<Bytes>) {
        if self.finished {
            return;
        }
        let Some(stop) = self.stop.take() else {
            self.fail(&ErrorBody::broke_off(), out);
            return;
        };
        self.close(out);
        self.finished = true;
        let mut delta = json!({ "stop_reason": stop_reason_name(&stop), "stop_sequence": null });
        if let (Some(details), Some(map)) = (stop_details(&stop), delta.as_object_mut()) {
            map.insert("stop_details".to_owned(), details);
        }
        emit(
            out,
            "message_delta",
            json!({ "delta": delta, "usage": usage(self.usage, self.searches) }),
        );
        emit(out, "message_stop", json!({}));
    }

    fn start(&mut self, id: &str, model: &str, out: &mut Vec<Bytes>) {
        if self.started {
            return;
        }
        self.started = true;
        id.clone_into(&mut self.id);
        let message = json!({
            "id": id,
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [],
            "stop_reason": null,
            "stop_sequence": null,
            "usage": usage(Usage::default(), 0),
        });
        emit(out, "message_start", json!({ "message": message }));
    }

    fn open(&mut self, index: u32, kind: &'static str, block: &Value, out: &mut Vec<Bytes>) {
        self.close(out);
        let at = self.next_index;
        self.next_index += 1;
        self.open = Some((index, at, kind));
        emit(
            out,
            "content_block_start",
            json!({ "index": at, "content_block": block }),
        );
    }

    fn searched(&mut self, searched: &Searched, out: &mut Vec<Bytes>) {
        self.searches = searched.queries.len();
        let id = search_id(&self.id);
        let call =
            json!({ "type": "server_tool_use", "id": id, "name": "web_search", "input": {} });
        self.open(0, "tool", &call, out);
        let text = json!({ "query": searched.query() }).to_string();
        self.push(Event::Delta { index: 0, text }, out);
        self.open(0, "result", &search_result(&id, searched), out);
        self.close(out);
    }

    fn close(&mut self, out: &mut Vec<Bytes>) {
        if let Some((_, at, _)) = self.open.take() {
            emit(out, "content_block_stop", json!({ "index": at }));
        }
    }
}

fn emit(out: &mut Vec<Bytes>, name: &str, mut event: Value) {
    if let Some(map) = event.as_object_mut() {
        map.insert("type".to_owned(), name.into());
    }
    out.push(sse::frame(Some(name), &event.to_string()));
}
