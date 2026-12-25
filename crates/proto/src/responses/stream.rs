use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{Value, json};

use super::decode::{cite, error_body, query, stop, tool_call};
use super::encode::{
    call_item, call_prefix, freeform_input, item_id, message_item, response_object, search_item,
    text_part,
};
use super::types::{AnswerItem, Error, StreamEvent};
use crate::ir::{Event, Searched, StopReason, ToolCall, Usage};
use crate::translate::Back;
use crate::{
    Api,
    error::{DecodeError, ErrorBody},
    sse,
};

#[derive(Debug)]
struct Block {
    // Output and content index of the vendor.
    key: (u32, u32),
    open: bool,
    received: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Decoder {
    // The position of a block is its index.
    blocks: Vec<Block>,
    called: bool,
    refused: bool,
    finished: bool,
    searched: Searched,
}

impl Decoder {
    pub(crate) fn push(&mut self, frame: &sse::Frame) -> Result<Vec<Event>, DecodeError> {
        let mut out = Vec::new();
        if self.finished || frame.data.trim() == "[DONE]" {
            return Ok(out);
        }
        let event: StreamEvent = serde_json::from_str(&frame.data)?;
        let key = (event.output_index, event.content_index);
        let item = (event.output_index, 0);
        match event.kind.as_str() {
            "response.created" => {
                if let Some(response) = event.response {
                    out.push(Event::Start {
                        id: response.id,
                        model: response.model,
                    });
                }
            }
            "response.output_item.added" => {
                if let Some(added) = event.item
                    && matches!(added.kind.as_str(), "function_call" | "custom_tool_call")
                {
                    self.open_tool(item, tool_call(added), &mut out);
                }
            }
            "response.output_text.delta" | "response.refusal.delta" => {
                self.refused |= event.kind == "response.refusal.delta";
                let index = self.open_text(key, &mut out);
                self.delta(index, event.delta.unwrap_or_default(), &mut out);
            }
            "response.content_part.done" => {
                // Parts of reasoning end with the same event.
                if let Some(part) = event
                    .part
                    .filter(|part| matches!(part.kind.as_str(), "output_text" | "refusal"))
                {
                    self.refused |= part.refusal.is_some();
                    if let Some(text) = part.text.or(part.refusal) {
                        let index = self.open_text(key, &mut out);
                        self.complete(index, text, &mut out);
                    }
                }
            }
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
                let index = self.find(item).ok_or_else(|| {
                    DecodeError::unsupported("arguments of a call never begun".to_owned())
                })?;
                self.delta(index, event.delta.unwrap_or_default(), &mut out);
            }
            "response.function_call_arguments.done" | "response.custom_tool_call_input.done" => {
                if let (Some(index), Some(whole)) =
                    (self.find(item), event.arguments.or(event.input))
                {
                    self.fill(index, whole, &mut out);
                }
            }
            "response.output_item.done" => {
                if let Some(done) = event.item {
                    self.item_done(event.output_index, done, &mut out)?;
                }
            }
            "response.completed" | "response.incomplete" => {
                let response = event.response.ok_or_else(|| {
                    DecodeError::unsupported("an ending without a response".to_owned())
                })?;
                for index in 0..self.blocks.len() {
                    self.close(index, &mut out);
                }
                if !self.searched.queries.is_empty() {
                    out.push(Event::Searched(std::mem::take(&mut self.searched)));
                }
                if let Some(usage) = response.usage {
                    out.push(Event::Usage(Usage::from(usage)));
                }
                let incomplete = (event.kind == "response.incomplete").then(|| {
                    response
                        .incomplete_details
                        .and_then(|details| details.reason)
                        .unwrap_or_default()
                });
                out.push(Event::End(stop(incomplete, self.refused, self.called)));
                self.finished = true;
            }
            "response.failed" | "error" => {
                let error = match event.response {
                    Some(response) => response.error,
                    None => Some(Error {
                        code: event.code,
                        message: event.message,
                    }),
                };
                out.push(Event::Error(error_body(error)));
                self.finished = true;
            }
            _ => {}
        }
        Ok(out)
    }

    fn item_done(
        &mut self,
        output: u32,
        item: AnswerItem,
        out: &mut Vec<Event>,
    ) -> Result<(), DecodeError> {
        match item.kind.as_str() {
            "message" => {
                for (content, part) in (0..).zip(item.content.unwrap_or_default()) {
                    self.refused |= part.refusal.is_some();
                    cite(&mut self.searched, part.annotations);
                    if let Some(text) = part.text.or(part.refusal) {
                        let index = self.open_text((output, content), out);
                        self.complete(index, text, out);
                    }
                }
            }
            "function_call" | "custom_tool_call" => {
                let mut call = tool_call(item);
                let whole = std::mem::take(&mut call.arguments);
                let index = self.open_tool((output, 0), call, out);
                self.fill(index, whole, out);
                self.close(index, out);
            }
            "web_search_call" => self.searched.queries.extend(item.action.and_then(query)),
            "reasoning" => {}
            other => return Err(DecodeError::unsupported(format!("answer item `{other}`"))),
        }
        Ok(())
    }

    fn find(&self, key: (u32, u32)) -> Option<usize> {
        self.blocks.iter().position(|block| block.key == key)
    }

    fn open(
        &mut self,
        key: (u32, u32),
        event: impl FnOnce(u32) -> Event,
        out: &mut Vec<Event>,
    ) -> usize {
        self.find(key).unwrap_or_else(|| {
            let index = self.blocks.len();
            self.blocks.push(Block {
                key,
                open: true,
                received: false,
            });
            out.push(event(wire(index)));
            index
        })
    }

    fn open_text(&mut self, key: (u32, u32), out: &mut Vec<Event>) -> usize {
        self.open(key, |index| Event::Text { index }, out)
    }

    fn open_tool(&mut self, key: (u32, u32), call: ToolCall, out: &mut Vec<Event>) -> usize {
        self.called = true;
        self.open(
            key,
            |index| Event::Tool {
                index,
                id: call.id,
                name: call.name,
                custom: call.custom,
            },
            out,
        )
    }

    fn delta(&mut self, index: usize, text: String, out: &mut Vec<Event>) {
        if let Some(block) = self.blocks.get_mut(index) {
            block.received = true;
            out.push(Event::Delta {
                index: wire(index),
                text,
            });
        }
    }

    // What an event that repeats everything adds when no delta came before it.
    fn fill(&mut self, index: usize, whole: String, out: &mut Vec<Event>) {
        if !whole.is_empty() && self.blocks.get(index).is_some_and(|block| !block.received) {
            self.delta(index, whole, out);
        }
    }

    fn complete(&mut self, index: usize, whole: String, out: &mut Vec<Event>) {
        self.fill(index, whole, out);
        self.close(index, out);
    }

    fn close(&mut self, index: usize, out: &mut Vec<Event>) {
        if let Some(block) = self.blocks.get_mut(index)
            && block.open
        {
            block.open = false;
            out.push(Event::Stop { index: wire(index) });
        }
    }
}

fn wire(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

#[derive(Debug)]
enum Content {
    Text(String),
    Tool(ToolCall),
    // A freeform call whose text is still inside the vendor's JSON arguments.
    Wrapped(ToolCall),
    ToolSearch(ToolCall),
}

#[derive(Debug)]
struct Open {
    index: u32,
    output: usize,
    id: String,
    content: Content,
}

#[derive(Debug)]
pub(crate) struct Encoder {
    back: Back,
    sequence: u64,
    id: String,
    model: String,
    started: bool,
    finished: bool,
    open: Vec<Open>,
    // By its place, which is not always the order in which the items were done.
    output: BTreeMap<usize, Value>,
    usage: Option<Usage>,
    stop: Option<StopReason>,
}

impl Encoder {
    pub(crate) fn new(back: Back) -> Self {
        Self {
            back,
            sequence: 0,
            id: String::new(),
            model: String::new(),
            started: false,
            finished: false,
            open: Vec::new(),
            output: BTreeMap::new(),
            usage: None,
            stop: None,
        }
    }

    pub(crate) fn push(&mut self, event: Event, out: &mut Vec<Bytes>) {
        if self.finished {
            return;
        }
        match event {
            Event::Start { id, model } => self.start(id, model, out),
            Event::Text { index } => self.open_text(index, out),
            Event::Tool {
                index,
                id,
                name,
                custom,
            } => {
                let call = ToolCall {
                    id,
                    name,
                    arguments: String::new(),
                    custom,
                };
                self.open_tool(index, call, out);
            }
            Event::Delta { index, text } => self.delta(index, &text, out),
            Event::Stop { index } => self.close(index, out),
            Event::Searched(searched) => self.searched(&searched, out),
            Event::Usage(usage) => self.usage = Some(usage),
            Event::End(stop) => self.stop = Some(stop),
            Event::Error(error) => self.fail(&error, out),
        }
    }

    pub(crate) fn fail(&mut self, error: &ErrorBody, out: &mut Vec<Bytes>) {
        if self.finished {
            return;
        }
        self.finished = true;
        if !self.started {
            out.push(error.sse(Api::Responses));
            return;
        }
        let output: Vec<_> = self.output.values().collect();
        let mut response = response_object(&self.id, &self.model, None, &output, self.usage);
        if let Some(map) = response.as_object_mut() {
            map.insert("status".to_owned(), "failed".into());
            map.insert("error".to_owned(), error.stream_error());
        }
        self.emit(out, "response.failed", json!({ "response": response }));
    }

    pub(crate) fn finish(&mut self, out: &mut Vec<Bytes>) {
        if self.finished {
            return;
        }
        let Some(stop) = self.stop.take() else {
            self.fail(&ErrorBody::broke_off(), out);
            return;
        };
        while let Some(index) = self.open.first().map(|open| open.index) {
            self.close(index, out);
        }
        if let StopReason::Refusal(Some(words)) = &stop {
            self.open_text(0, out);
            self.delta(0, words, out);
            self.close(0, out);
        }
        self.finished = true;
        let output: Vec<_> = self.output.values().collect();
        let response = response_object(&self.id, &self.model, Some(&stop), &output, self.usage);
        let name = response
            .get("status")
            .and_then(Value::as_str)
            .map_or_default(|status| format!("response.{status}"));
        self.emit(out, &name, json!({ "response": response }));
    }

    fn emit(&mut self, out: &mut Vec<Bytes>, name: &str, mut event: Value) {
        if let Some(map) = event.as_object_mut() {
            map.insert("type".to_owned(), name.into());
            map.insert("sequence_number".to_owned(), self.sequence.into());
        }
        self.sequence += 1;
        out.push(sse::frame(Some(name), &event.to_string()));
    }

    fn start(&mut self, id: String, model: String, out: &mut Vec<Bytes>) {
        if self.started {
            return;
        }
        self.started = true;
        self.id = id;
        self.model = model;
        let response = response_object(&self.id, &self.model, None, &[] as &[Value], None);
        for name in ["response.created", "response.in_progress"] {
            self.emit(out, name, json!({ "response": response }));
        }
    }

    // The place of a new item, and its id.
    fn next(&mut self, prefix: &str) -> (usize, String) {
        let output = self.output.len() + self.open.len();
        (output, item_id(prefix, &self.id, output))
    }

    fn open_text(&mut self, index: u32, out: &mut Vec<Bytes>) {
        let (output, id) = self.next("msg");
        let item = message_item(&id, "", "in_progress");
        self.emit(
            out,
            "response.output_item.added",
            json!({ "output_index": output, "item": item }),
        );
        self.emit(
            out,
            "response.content_part.added",
            json!({ "item_id": id, "output_index": output, "content_index": 0, "part": text_part("") }),
        );
        self.open.push(Open {
            index,
            output,
            id,
            content: Content::Text(String::new()),
        });
    }

    fn open_tool(&mut self, index: u32, mut call: ToolCall, out: &mut Vec<Bytes>) {
        let wrapped = self.back.custom.contains(&call.name);
        call.custom |= wrapped;
        let (output, id) = self.next(call_prefix(&call, &self.back));
        let item = call_item(&id, &call, "in_progress", &self.back);
        self.emit(
            out,
            "response.output_item.added",
            json!({ "output_index": output, "item": item }),
        );
        let content = if wrapped {
            Content::Wrapped(call)
        } else if self.back.is_tool_search(&call) {
            Content::ToolSearch(call)
        } else {
            Content::Tool(call)
        };
        self.open.push(Open {
            index,
            output,
            id,
            content,
        });
    }

    fn delta(&mut self, index: u32, delta: &str, out: &mut Vec<Bytes>) {
        let Some(open) = self.open.iter_mut().find(|open| open.index == index) else {
            return;
        };
        let mut event = json!({ "item_id": open.id, "output_index": open.output, "delta": delta });
        let name = match &mut open.content {
            Content::Text(text) => {
                text.push_str(delta);
                if let Some(map) = event.as_object_mut() {
                    map.insert("content_index".to_owned(), 0.into());
                    map.insert("logprobs".to_owned(), json!([]));
                }
                "response.output_text.delta"
            }
            Content::Tool(call) => {
                call.arguments.push_str(delta);
                if call.custom {
                    "response.custom_tool_call_input.delta"
                } else {
                    "response.function_call_arguments.delta"
                }
            }
            Content::Wrapped(call) | Content::ToolSearch(call) => {
                call.arguments.push_str(delta);
                return;
            }
        };
        self.emit(out, name, event);
    }

    fn close(&mut self, index: u32, out: &mut Vec<Bytes>) {
        let Some(at) = self.open.iter().position(|open| open.index == index) else {
            return;
        };
        let Open {
            output,
            id,
            content,
            ..
        } = self.open.remove(at);
        let item = match content {
            Content::Text(text) => {
                let at = json!({ "item_id": id, "output_index": output, "content_index": 0 });
                let mut done = at.clone();
                let mut part = at;
                if let (Some(done), Some(part)) = (done.as_object_mut(), part.as_object_mut()) {
                    done.insert("text".to_owned(), text.as_str().into());
                    done.insert("logprobs".to_owned(), json!([]));
                    part.insert("part".to_owned(), text_part(&text));
                }
                self.emit(out, "response.output_text.done", done);
                self.emit(out, "response.content_part.done", part);
                message_item(&id, &text, "completed")
            }
            Content::Tool(call) => self.call_done(output, &id, &call, out),
            Content::ToolSearch(call) => call_item(&id, &call, "completed", &self.back),
            Content::Wrapped(mut call) => {
                call.arguments = freeform_input(&call.arguments);
                self.emit(
                    out,
                    "response.custom_tool_call_input.delta",
                    json!({ "item_id": id, "output_index": output, "delta": call.arguments }),
                );
                self.call_done(output, &id, &call, out)
            }
        };
        self.emit(
            out,
            "response.output_item.done",
            json!({ "output_index": output, "item": item }),
        );
        self.output.insert(output, item);
    }

    fn searched(&mut self, searched: &Searched, out: &mut Vec<Bytes>) {
        let (output, id) = self.next("ws");
        let item = search_item(&id, searched);
        for name in ["response.output_item.added", "response.output_item.done"] {
            self.emit(out, name, json!({ "output_index": output, "item": item }));
        }
        self.output.insert(output, item);
    }

    fn call_done(
        &mut self,
        output: usize,
        id: &str,
        call: &ToolCall,
        out: &mut Vec<Bytes>,
    ) -> Value {
        let item = call_item(id, call, "completed", &self.back);
        let (name, key) = if call.custom {
            ("response.custom_tool_call_input.done", "input")
        } else {
            ("response.function_call_arguments.done", "arguments")
        };
        let mut event = json!({ "item_id": id, "output_index": output, "name": item.get("name") });
        if let Some(map) = event.as_object_mut() {
            map.insert(key.to_owned(), call.arguments.as_str().into());
        }
        self.emit(out, name, event);
        item
    }
}
