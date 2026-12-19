use super::connect::Frame;
use super::wire::Decoder;
use crate::codec::DecodeError;
use crate::ir::{Block, Event, Origin, StopReason, ToolKind, Usage};

const STOP_MAX_TOKENS: u64 = 3;
const STOP_FUNCTION_CALL: u64 = 10;

#[derive(Debug)]
pub struct StreamDecoder {
    model: String,
    started: bool,
    finished: bool,
    next_index: u32,
    text_block: Option<u32>,
    reasoning_block: Option<ReasoningState>,
    tool_calls: Vec<ToolCallState>,
    active_tool: Option<usize>,
    stop_reason: Option<StopReason>,
    usage: Option<Usage>,
}

#[derive(Debug)]
struct ReasoningState {
    index: u32,
    signature: String,
    signature_type: Option<String>,
}

#[derive(Debug)]
struct ToolCallState {
    block_index: Option<u32>,
    id: String,
    name: String,
    arguments: String,
    emitted_len: usize,
}

impl StreamDecoder {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            started: false,
            finished: false,
            next_index: 0,
            text_block: None,
            reasoning_block: None,
            tool_calls: Vec::new(),
            active_tool: None,
            stop_reason: None,
            usage: None,
        }
    }

    pub fn push(&mut self, frame: Frame) -> Result<Vec<Event>, DecodeError> {
        if self.finished {
            return Ok(Vec::new());
        }
        match frame {
            Frame::Message(payload) => self.decode_message(&payload),
            Frame::EndStream(Some(error)) => {
                self.finished = true;
                Ok(vec![Event::Error(error.into_error_body())])
            }
            Frame::EndStream(None) => Ok(self.finish()),
        }
    }

    pub fn finish(&mut self) -> Vec<Event> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut events = Vec::new();
        if !self.started {
            return events;
        }
        self.close_reasoning(&mut events);
        self.close_text(&mut events);
        self.close_tools(&mut events);
        if let Some(usage) = self.usage.take() {
            events.push(Event::Usage(usage));
        }
        let called_tools = !self.tool_calls.is_empty();
        let stop = match self.stop_reason {
            Some(StopReason::EndTurn) | None if called_tools => StopReason::ToolUse,
            Some(stop) => stop,
            None => StopReason::EndTurn,
        };
        events.push(Event::Stop(stop));
        events
    }

    fn decode_message(&mut self, payload: &[u8]) -> Result<Vec<Event>, DecodeError> {
        let chunk = decode_response_chunk(payload)?;
        let mut events = Vec::new();
        if !self.started {
            self.started = true;
            let id = if chunk.message_id.is_empty() {
                "devin-msg".to_owned()
            } else {
                chunk.message_id
            };
            let model = if self.model.is_empty() {
                chunk.actual_model_uid.unwrap_or_default()
            } else {
                self.model.clone()
            };
            events.push(Event::Start { id, model });
        }

        if !chunk.delta_thinking.is_empty() || !chunk.delta_signature.is_empty() {
            self.close_text(&mut events);
            let state = if let Some(state) = &mut self.reasoning_block {
                state
            } else {
                let index = self.alloc_index();
                events.push(Event::BlockStart {
                    index,
                    block: Block::Reasoning,
                });
                self.reasoning_block.insert(ReasoningState {
                    index,
                    signature: String::new(),
                    signature_type: None,
                })
            };
            let index = state.index;
            if !chunk.delta_thinking.is_empty() {
                events.push(Event::ReasoningDelta {
                    index,
                    text: chunk.delta_thinking,
                });
            }
            if !chunk.delta_signature.is_empty() {
                state.signature.push_str(&chunk.delta_signature);
            }
            if let Some(sig_type) = chunk.delta_signature_type {
                state.signature_type = Some(sig_type);
            }
        }

        if !chunk.delta_text.is_empty() {
            self.close_reasoning(&mut events);
            let index = if let Some(index) = self.text_block {
                index
            } else {
                let index = self.alloc_index();
                events.push(Event::BlockStart {
                    index,
                    block: Block::Text,
                });
                self.text_block = Some(index);
                index
            };
            events.push(Event::TextDelta {
                index,
                text: chunk.delta_text,
            });
        }

        if !chunk.delta_tool_calls.is_empty() {
            self.close_reasoning(&mut events);
            self.close_text(&mut events);
            self.push_tool_deltas(chunk.delta_tool_calls, &mut events)?;
        }

        if let Some(usage) = chunk.usage {
            self.usage = Some(usage);
        }
        if let Some(stop) = chunk.stop_reason {
            self.stop_reason = Some(stop);
        }
        Ok(events)
    }

    fn push_tool_deltas(
        &mut self,
        deltas: Vec<WireToolCallDelta>,
        events: &mut Vec<Event>,
    ) -> Result<(), DecodeError> {
        for delta in deltas {
            if !delta.invalid_json_err.is_empty() {
                return Err(DecodeError::Event(format!(
                    "upstream tool call invalid json: {}",
                    delta.invalid_json_err
                )));
            }
            let pos = if !delta.id.is_empty() {
                self.tool_calls
                    .iter()
                    .position(|call| call.id == delta.id)
                    .unwrap_or_else(|| {
                        let idx = self.tool_calls.len();
                        self.tool_calls.push(ToolCallState {
                            block_index: None,
                            id: delta.id.clone(),
                            name: String::new(),
                            arguments: String::new(),
                            emitted_len: 0,
                        });
                        idx
                    })
            } else if !delta.name.is_empty()
                && self
                    .active_tool
                    .and_then(|idx| self.tool_calls.get(idx))
                    .is_some_and(|call| !call.name.is_empty())
            {
                let idx = self.tool_calls.len();
                self.tool_calls.push(ToolCallState {
                    block_index: None,
                    id: format!("call_{idx}"),
                    name: String::new(),
                    arguments: String::new(),
                    emitted_len: 0,
                });
                idx
            } else if let Some(active) = self.active_tool {
                active
            } else if !delta.name.is_empty() {
                let idx = self.tool_calls.len();
                self.tool_calls.push(ToolCallState {
                    block_index: None,
                    id: format!("call_{idx}"),
                    name: String::new(),
                    arguments: String::new(),
                    emitted_len: 0,
                });
                idx
            } else {
                return Err(DecodeError::Event(
                    "tool argument fragment has no call header".to_owned(),
                ));
            };
            self.active_tool = Some(pos);
            let Some(call) = self.tool_calls.get_mut(pos) else {
                continue;
            };
            if !delta.name.is_empty() {
                if !call.name.is_empty() && call.name != delta.name {
                    return Err(DecodeError::Event("tool call name changed".to_owned()));
                }
                call.name = delta.name;
            }
            call.arguments.push_str(&delta.arguments_json);
            if !call.name.is_empty() {
                let block_index = if let Some(index) = call.block_index {
                    index
                } else {
                    let index = self.next_index;
                    self.next_index += 1;
                    call.block_index = Some(index);
                    events.push(Event::BlockStart {
                        index,
                        block: Block::ToolCall {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            kind: ToolKind::Function,
                        },
                    });
                    index
                };
                if let Some(unsent) = call.arguments.get(call.emitted_len..)
                    && !unsent.is_empty()
                {
                    events.push(Event::ToolArgumentsDelta {
                        index: block_index,
                        json: unsent.to_owned(),
                    });
                    call.emitted_len = call.arguments.len();
                }
            }
        }
        Ok(())
    }

    fn alloc_index(&mut self) -> u32 {
        let index = self.next_index;
        self.next_index += 1;
        index
    }

    fn close_reasoning(&mut self, events: &mut Vec<Event>) {
        if let Some(state) = self.reasoning_block.take() {
            if !state.signature.is_empty() {
                events.push(Event::ReasoningOrigin {
                    index: state.index,
                    origin: Origin::Devin {
                        signature: state.signature,
                        signature_type: state.signature_type,
                    },
                });
            }
            events.push(Event::BlockStop { index: state.index });
        }
    }

    fn close_text(&mut self, events: &mut Vec<Event>) {
        if let Some(index) = self.text_block.take() {
            events.push(Event::BlockStop { index });
        }
    }

    fn close_tools(&mut self, events: &mut Vec<Event>) {
        for call in &mut self.tool_calls {
            let Some(index) = call.block_index.take() else {
                continue;
            };
            if call.arguments.is_empty() {
                events.push(Event::ToolArgumentsDelta {
                    index,
                    json: "{}".to_owned(),
                });
            }
            events.push(Event::BlockStop { index });
        }
    }
}

#[derive(Default)]
struct ResponseChunk {
    message_id: String,
    delta_text: String,
    stop_reason: Option<StopReason>,
    delta_tool_calls: Vec<WireToolCallDelta>,
    usage: Option<Usage>,
    delta_thinking: String,
    delta_signature: String,
    delta_signature_type: Option<String>,
    actual_model_uid: Option<String>,
}

#[derive(Default)]
struct WireToolCallDelta {
    id: String,
    name: String,
    arguments_json: String,
    invalid_json_err: String,
}

fn decode_response_chunk(data: &[u8]) -> Result<ResponseChunk, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut chunk = ResponseChunk::default();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (1, 2) => chunk.message_id = decoder.read_string()?,
            (3, 2) => chunk.delta_text = decoder.read_string()?,
            (5, 0) => {
                let code = decoder.read_varint()?;
                chunk.stop_reason = match code {
                    STOP_MAX_TOKENS => Some(StopReason::MaxTokens),
                    STOP_FUNCTION_CALL => Some(StopReason::ToolUse),
                    0 => None,
                    _ => Some(StopReason::EndTurn),
                };
            }
            (6, 2) => {
                let bytes = decoder.read_bytes()?;
                chunk.delta_tool_calls.push(decode_tool_call(bytes)?);
            }
            (7, 2) => {
                let bytes = decoder.read_bytes()?;
                chunk.usage = Some(decode_usage(bytes)?);
            }
            (9, 2) => chunk.delta_thinking = decoder.read_string()?,
            (10, 2) => chunk.delta_signature = decoder.read_string()?,
            (21, 2) => {
                let value = decoder.read_string()?;
                if !value.is_empty() {
                    chunk.delta_signature_type = Some(value);
                }
            }
            (23, 2) => {
                let value = decoder.read_string()?;
                if !value.is_empty() {
                    chunk.actual_model_uid = Some(value);
                }
            }
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(chunk)
}

fn decode_tool_call(data: &[u8]) -> Result<WireToolCallDelta, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut call = WireToolCallDelta::default();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (1, 2) => call.id = decoder.read_string()?,
            (2, 2) => call.name = decoder.read_string()?,
            (3, 2) => call.arguments_json = decoder.read_string()?,
            (5, 2) => call.invalid_json_err = decoder.read_string()?,
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(call)
}

fn decode_usage(data: &[u8]) -> Result<Usage, DecodeError> {
    let mut decoder = Decoder::new(data);
    let mut usage = Usage::default();
    while !decoder.done() {
        let (field, wire) = decoder.read_tag()?;
        match (field, wire) {
            (2, 0) => usage.input_uncached = decoder.read_varint()?,
            (3, 0) => usage.output = decoder.read_varint()?,
            (4, 0) => usage.cache_write = decoder.read_varint()?,
            (5, 0) => usage.cache_read = decoder.read_varint()?,
            (_, wire) => decoder.skip(wire)?,
        }
    }
    Ok(usage)
}
