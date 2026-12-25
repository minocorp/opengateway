use std::collections::BTreeSet;
use std::fmt;

use bytes::Bytes;

use crate::ir::{
    Decoded, Event, Input, Namespaces, Output, Response, TOOL_SEARCH, ToolCall, ToolChoice, Usage,
};
use crate::{
    Api,
    error::{DecodeError, ErrorBody},
    messages, responses, sse,
};

// What the vendor speaks. The ChatGPT backend is the Responses API with limits of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Messages,
    // Speaks the Messages API with models of its own, which think as they like: Kimi, MiniMax and
    // Z.ai refuse a request that switches thinking off, and unknown levels of effort.
    // https://www.kimi.com/code/docs/en/kimi-code/error-reference.html
    // https://platform.minimax.io/docs/api-reference/text-anthropic-api
    OtherMessages,
    // Refuses an earlier tool call without the reasoning before it, which never crosses vendors.
    // https://www.kimi.com/code/docs/en/kimi-code/error-reference.html
    Kimi,
    Responses,
    ChatGpt,
}

#[derive(Debug, Clone, Copy)]
pub struct To<'a> {
    pub vendor: Vendor,
    pub model: &'a str,
    pub conversation: Option<&'a str>,
}

#[derive(Debug)]
pub struct Translated {
    pub body: Bytes,
    pub notes: Vec<Note>,
    pub back: Back,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Dropped(Vec<String>),
    ReasoningDropped,
    EffortAdjusted,
    PrefillContinued,
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dropped(names) => write!(f, "dropped {}", names.join(", ")),
            Self::ReasoningDropped => f.write_str("earlier reasoning left out"),
            Self::EffortAdjusted => f.write_str("effort adjusted"),
            Self::PrefillContinued => f.write_str("asked to continue the last answer"),
        }
    }
}

// What the answer to a translated request is turned back with.
#[derive(Debug, Clone)]
pub struct Back {
    client: Api,
    vendor: Vendor,
    model: String,
    pub(crate) namespaces: Namespaces,
    pub(crate) custom: BTreeSet<String>,
    searches_tools: bool,
}

impl Back {
    pub(crate) fn is_tool_search(&self, call: &ToolCall) -> bool {
        self.searches_tools && call.name == TOOL_SEARCH
    }
}

pub fn request(client: Api, to: &To<'_>, body: &[u8]) -> Result<Translated, DecodeError> {
    let text = std::str::from_utf8(body).map_err(|error| DecodeError::Json(error.to_string()))?;
    let Decoded {
        mut request,
        mut dropped,
        reasoning,
        namespaces,
        mut hosted,
        searches_tools,
    } = match client {
        Api::Messages => messages::decode_request(text),
        Api::Responses => responses::decode_request(text),
    }?;
    let mut notes = Vec::new();
    if reasoning {
        notes.push(Note::ReasoningDropped);
    }
    match to.vendor {
        Vendor::Messages | Vendor::OtherMessages | Vendor::Kimi => {
            hosted.extend(request.search.take().map(|_| "web_search".to_owned()));
        }
        Vendor::Responses | Vendor::ChatGpt => {}
    }
    // Without the only tools that can answer it, a model answers with something it made up.
    if request.tools.is_empty()
        && request.search.is_none()
        && let Some(kind) = hosted.first()
    {
        return Err(DecodeError::unsupported(format!(
            "a question that only `{kind}` can answer"
        )));
    }
    dropped.extend(hosted.iter().map(|kind| format!("tools.{kind}")));
    if let Some(ToolChoice::Named(name)) = &request.tool_choice
        && !request.tools.is_empty()
        && request.tools.iter().all(|tool| tool.name != *name)
    {
        dropped.insert("tool_choice".to_owned());
    }
    let mut custom = BTreeSet::new();
    let body = match to.vendor {
        Vendor::Messages | Vendor::OtherMessages | Vendor::Kimi => {
            custom.extend(
                request
                    .tools
                    .iter()
                    .filter(|tool| matches!(tool.input, Input::Text { .. }))
                    .map(|tool| tool.name.clone()),
            );
            messages::encode_request(&request, to.model, to.vendor, &mut dropped, &mut notes)
        }
        Vendor::Responses | Vendor::ChatGpt => responses::encode_request(
            &request,
            to.model,
            to.vendor,
            to.conversation,
            &mut dropped,
            &mut notes,
        ),
    }?;
    if !dropped.is_empty() {
        notes.push(Note::Dropped(dropped.into_iter().collect()));
    }
    Ok(Translated {
        body: Bytes::from(body),
        notes,
        back: Back {
            client,
            vendor: to.vendor,
            model: to.model.to_owned(),
            namespaces,
            custom,
            searches_tools,
        },
    })
}

// A whole answer of the vendor, in the client's form.
pub fn answer(back: &Back, body: &[u8]) -> Result<Bytes, DecodeError> {
    let response = match back.vendor {
        Vendor::Messages | Vendor::OtherMessages | Vendor::Kimi => messages::decode_response(body),
        Vendor::Responses | Vendor::ChatGpt => responses::decode_response(body),
    }?;
    encode(back, response)
}

fn encode(back: &Back, mut response: Response) -> Result<Bytes, DecodeError> {
    if response.model.is_empty() {
        back.model.clone_into(&mut response.model);
    }
    Ok(match back.client {
        Api::Messages => messages::encode_response(&response)?,
        Api::Responses => responses::encode_response(&response, back),
    })
}

#[derive(Debug)]
enum Decoder {
    Messages(messages::Decoder),
    Responses(responses::Decoder),
}

impl Decoder {
    fn new(vendor: Vendor) -> Self {
        match vendor {
            Vendor::Messages | Vendor::OtherMessages | Vendor::Kimi => {
                Self::Messages(messages::Decoder::default())
            }
            Vendor::Responses | Vendor::ChatGpt => Self::Responses(responses::Decoder::default()),
        }
    }

    fn push(&mut self, frame: &sse::Frame, model: &str) -> Result<Vec<Event>, DecodeError> {
        let mut events = match self {
            Self::Messages(decoder) => decoder.push(frame),
            Self::Responses(decoder) => decoder.push(frame),
        }?;
        for event in &mut events {
            if let Event::Start { model: spoke, .. } = event
                && spoke.is_empty()
            {
                model.clone_into(spoke);
            }
        }
        Ok(events)
    }
}

#[derive(Debug)]
enum Encoder {
    Messages(messages::Encoder),
    Responses(Box<responses::Encoder>),
}

// The vendor's stream, frame by frame, as the client's.
#[derive(Debug)]
pub struct Stream {
    decoder: Decoder,
    encoder: Encoder,
    model: String,
}

impl Stream {
    pub fn new(back: Back) -> Self {
        Self {
            decoder: Decoder::new(back.vendor),
            model: back.model.clone(),
            encoder: match back.client {
                Api::Messages => Encoder::Messages(messages::Encoder::default()),
                Api::Responses => Encoder::Responses(Box::new(responses::Encoder::new(back))),
            },
        }
    }

    pub fn push(&mut self, frame: &sse::Frame) -> Result<Vec<Bytes>, DecodeError> {
        let mut out = Vec::new();
        for event in self.decoder.push(frame, &self.model)? {
            match &mut self.encoder {
                Encoder::Messages(encoder) => encoder.push(event, &mut out),
                Encoder::Responses(encoder) => encoder.push(event, &mut out),
            }
        }
        Ok(out)
    }

    // The end of the vendor's stream. Without an ending from the vendor this is a failure.
    pub fn finish(&mut self) -> Vec<Bytes> {
        let mut out = Vec::new();
        match &mut self.encoder {
            Encoder::Messages(encoder) => encoder.finish(&mut out),
            Encoder::Responses(encoder) => encoder.finish(&mut out),
        }
        out
    }

    pub fn fail(&mut self, error: &ErrorBody) -> Vec<Bytes> {
        let mut out = Vec::new();
        match &mut self.encoder {
            Encoder::Messages(encoder) => encoder.fail(error, &mut out),
            Encoder::Responses(encoder) => encoder.fail(error, &mut out),
        }
        out
    }
}

// The vendor's stream as one whole answer, for a client that did not ask for a stream.
#[derive(Debug)]
pub struct Collector {
    back: Back,
    decoder: Decoder,
    id: String,
    model: String,
    blocks: Vec<(u32, Output)>,
    usage: Usage,
    stop: Option<crate::ir::StopReason>,
    failed: Option<String>,
}

impl Collector {
    pub fn new(back: Back) -> Self {
        Self {
            decoder: Decoder::new(back.vendor),
            back,
            id: String::new(),
            model: String::new(),
            blocks: Vec::new(),
            usage: Usage::default(),
            stop: None,
            failed: None,
        }
    }

    pub fn push(&mut self, frame: &sse::Frame) -> Result<(), DecodeError> {
        for event in self.decoder.push(frame, &self.back.model)? {
            match event {
                Event::Start { id, model } => (self.id, self.model) = (id, model),
                Event::Text { index } => self.blocks.push((index, Output::Text(String::new()))),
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
                    self.blocks.push((index, Output::ToolCall(call)));
                }
                Event::Delta { index, text } => {
                    match self.blocks.iter_mut().find(|(at, _)| *at == index) {
                        Some((_, Output::Text(whole))) => whole.push_str(&text),
                        Some((_, Output::ToolCall(call))) => call.arguments.push_str(&text),
                        Some((_, Output::Searched(_))) | None => {}
                    }
                }
                Event::Stop { .. } => {}
                Event::Searched(searched) => {
                    self.blocks.push((u32::MAX, Output::Searched(searched)));
                }
                Event::Usage(usage) => self.usage = usage,
                Event::End(stop) => self.stop = Some(stop),
                Event::Error(error) => self.failed = Some(error.message),
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Result<Bytes, DecodeError> {
        let stop = self.stop.filter(|_| self.failed.is_none()).ok_or_else(|| {
            let why = self.failed.unwrap_or_else(|| "no ending".to_owned());
            DecodeError::unsupported(format!("an answer that broke off: {why}"))
        })?;
        encode(
            &self.back,
            Response {
                id: self.id,
                model: self.model,
                output: self.blocks.into_iter().map(|(_, block)| block).collect(),
                stop,
                usage: self.usage,
            },
        )
    }
}
