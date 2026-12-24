use std::collections::BTreeSet;

use bytes::Bytes;
use proto::adapt::{CustomToolUnwrapper, IdentityPolicy, Target, UpstreamKind, adapt};
use proto::features::{Feature, Features, ThinkingKind};
use proto::ir::{Block, Event};
use proto::{Api, DecodeError, EncodeOptions, MaxTokensField, Note, messages, responses, sse};

use crate::namespaces::Names;

#[derive(Debug)]
pub(crate) struct Translated {
    pub(crate) body: Bytes,
    pub(crate) notes: Vec<Note>,
    pub(crate) back: Back,
}

// What the answer has to be turned back into.
#[derive(Debug, Clone, Default)]
pub(crate) struct Back {
    wrapped: BTreeSet<String>,
    names: Names,
}

pub(crate) struct To<'a> {
    pub(crate) upstream: Api,
    pub(crate) model: &'a str,
    pub(crate) chatgpt: bool,
    pub(crate) conversation: Option<&'a str>,
}

pub(crate) fn request(client: Api, to: &To<'_>, body: &[u8]) -> Result<Translated, String> {
    let mut names = Names::default();
    let flat = (client == Api::Responses && to.upstream == Api::Messages)
        .then(|| names.flatten(body))
        .flatten();
    let body = flat.as_deref().unwrap_or(body);
    let decoded = match client {
        Api::Messages => messages::decode_request_with_notes(body),
        Api::Responses => responses::decode_request_with_notes(body),
        Api::Chat => return Err("Chat Completions is not served".to_owned()),
    }
    .map_err(|rejection| rejection.message(client))?;
    let mut request = decoded.request;
    let mut notes = decoded.notes;
    to.model.clone_into(&mut request.model);

    let mut unsupported = Features::default();
    let mut thinking = None;
    let upstream = match to.upstream {
        Api::Messages => {
            unsupported.insert(Feature::MidConversationSystem);
            UpstreamKind::Messages
        }
        Api::Responses | Api::Chat => {
            unsupported.insert(Feature::Stop);
            if to.chatgpt {
                // https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
                for feature in [
                    Feature::Temperature,
                    Feature::TopP,
                    Feature::MaxOutputTokens,
                    Feature::User,
                ] {
                    unsupported.insert(feature);
                }
            }
            thinking = Some(vec![ThinkingKind::Adaptive]);
            UpstreamKind::Responses
        }
    };
    let adapted = adapt(
        &mut request,
        &Target {
            upstream,
            identity: IdentityPolicy::PassThrough,
            system_replace: Vec::new(),
            system_prepend: None,
            tool_replace: Vec::new(),
            supported_efforts: None,
            supported_thinking: thinking,
            unsupported,
            drop_hosted_tools: true,
            wrap_custom_tools: upstream == UpstreamKind::Messages,
            max_output: None,
        },
    );
    notes.extend(adapted.notes);
    let options = EncodeOptions {
        cache_key: to.conversation.map(str::to_owned),
        default_max_output: Some(32_000),
        force_stream: to.chatgpt,
        hoist_instructions: to.chatgpt,
        max_tokens_field: MaxTokensField::MaxCompletionTokens,
    };
    let encoded = match to.upstream {
        Api::Messages => messages::encode_request(&request, &options),
        Api::Responses | Api::Chat => responses::encode_request(&request, &options),
    }
    .map_err(|rejection| rejection.message(client))?;
    notes.extend(encoded.notes);
    notes.sort_unstable();
    notes.dedup();
    Ok(Translated {
        body: encoded.body,
        notes,
        back: Back {
            wrapped: adapted.wrapped_custom_tools,
            names,
        },
    })
}

pub(crate) fn answer(
    client: Api,
    upstream: Api,
    back: &Back,
    body: &[u8],
) -> Result<Bytes, DecodeError> {
    let mut response = match upstream {
        Api::Messages => messages::decode_response(body),
        Api::Responses | Api::Chat => responses::decode_response(body),
    }?;
    proto::adapt::unwrap_response_custom_tools(&mut response, &back.wrapped);
    Ok(back.names.restore(encode_answer(client, response)))
}

pub(crate) fn encode_answer(client: Api, mut response: proto::ir::Response) -> Bytes {
    response
        .output
        .retain(|item| !matches!(item, proto::ir::Item::Reasoning(_)));
    match client {
        Api::Messages => messages::encode_response(&response),
        Api::Responses | Api::Chat => responses::encode_response(&response),
    }
}

#[derive(Debug)]
enum Decoder {
    Messages(messages::StreamDecoder),
    Responses(responses::StreamDecoder),
}

#[derive(Debug)]
enum Encoder {
    Messages(messages::StreamEncoder),
    Responses(responses::StreamEncoder),
}

#[derive(Debug)]
pub(crate) struct Stream {
    decoder: Decoder,
    encoder: Encoder,
    unwrapper: CustomToolUnwrapper,
    reasoning: BTreeSet<u32>,
    names: Names,
}

impl Stream {
    pub(crate) fn new(client: Api, upstream: Api, back: Back) -> Self {
        Self {
            decoder: match upstream {
                Api::Messages => Decoder::Messages(messages::StreamDecoder::default()),
                Api::Responses | Api::Chat => {
                    Decoder::Responses(responses::StreamDecoder::default())
                }
            },
            encoder: match client {
                Api::Messages => Encoder::Messages(messages::StreamEncoder::default()),
                Api::Responses | Api::Chat => {
                    Encoder::Responses(responses::StreamEncoder::default())
                }
            },
            unwrapper: CustomToolUnwrapper::new(back.wrapped),
            reasoning: BTreeSet::new(),
            names: back.names,
        }
    }

    pub(crate) fn events(&mut self, frame: &sse::Frame) -> Vec<Event> {
        let decoded = match &mut self.decoder {
            Decoder::Messages(decoder) => decoder.push(frame),
            Decoder::Responses(decoder) => decoder.push(frame),
        };
        let mut out = Vec::new();
        for event in decoded.unwrap_or_default() {
            let thought = match &event {
                Event::BlockStart {
                    index,
                    block: Block::Reasoning,
                } => {
                    self.reasoning.insert(*index);
                    true
                }
                Event::ReasoningDelta { .. }
                | Event::ReasoningSummaryDelta { .. }
                | Event::ReasoningOrigin { .. } => true,
                Event::BlockStop { index } => self.reasoning.contains(index),
                Event::Start { .. }
                | Event::BlockStart { .. }
                | Event::TextDelta { .. }
                | Event::ToolArgumentsDelta { .. }
                | Event::Usage(_)
                | Event::Stop(_)
                | Event::Error(_) => false,
            };
            if !thought {
                out.extend(self.unwrapper.push(event));
            }
        }
        out
    }

    pub(crate) fn encode(&mut self, event: &Event) -> Vec<Bytes> {
        let frames = match &mut self.encoder {
            Encoder::Messages(encoder) => encoder.push(event),
            Encoder::Responses(encoder) => encoder.push(event),
        };
        self.restored(frames)
    }

    pub(crate) fn finish(&mut self) -> Vec<Bytes> {
        let frames = match &mut self.encoder {
            Encoder::Messages(encoder) => encoder.finish(),
            Encoder::Responses(encoder) => encoder.finish(),
        };
        self.restored(frames)
    }

    fn restored(&self, frames: Vec<Bytes>) -> Vec<Bytes> {
        frames
            .into_iter()
            .map(|frame| self.names.restore_frame(frame))
            .collect()
    }
}
