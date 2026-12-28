use super::connect::encode_frame;
use super::wire::{Encoder, Metadata, encode_metadata};
use crate::codec::{EncodeOptions, EncodeResult, Encoded, Note};
use crate::ir::{
    self, Item, Media, Origin, Part, Reasoning, Role, Thinking, Tool, ToolCall, ToolChoice,
    ToolKind,
};
use crate::reject::Rejection;

const SOURCE_USER: u32 = 1;
const SOURCE_SYSTEM: u32 = 2;
const SOURCE_TOOL: u32 = 4;

const REQUEST_TYPE_CASCADE: u32 = 5;
const PLANNER_MODE_DEFAULT: u32 = 1;
const CACHE_CONTROL_EPHEMERAL: u32 = 1;
const DEFAULT_MAX_TOKENS: u64 = 64_000;
const DEFAULT_TEMPERATURE: f64 = 0.4;
const MIN_POSITIVE_TEMPERATURE: f64 = 0.01;

const DEFAULT_STOP_PATTERNS: [&str; 4] = [
    "\n\nUSER:",
    "\n\nASSISTANT:",
    "<|context_request|>",
    "<|end_of_turn|>",
];

struct PromptMessage<'a> {
    message_id: String,
    source: u32,
    prompt: String,
    tool_calls: Vec<&'a ToolCall>,
    tool_call_id: Option<&'a str>,
    tool_result_is_error: bool,
    images: Vec<(&'a str, &'a str)>,
    thinking: Option<&'a str>,
    signature: Option<&'a str>,
    signature_type: Option<&'a str>,
}

pub fn encode_request(
    request: &ir::Request,
    options: &EncodeOptions,
    metadata: &Metadata<'_>,
) -> EncodeResult {
    reject_unsupported(request)?;
    let mut notes = Vec::new();
    if options.force_stream && !request.stream {
        notes.push(Note::StreamForced);
    }

    let system_prompt = encode_system(&request.system)?;
    let messages = encode_items(&request.items)?;
    let tools = encode_tools(&request.tools)?;
    let max_tokens = request
        .max_output_tokens
        .or(options.default_max_output)
        .map_or(DEFAULT_MAX_TOKENS, u64::from);
    // Proto3 omits 0.0 on the wire, and Codeium rejects an unset temperature on some models.
    // https://github.com/CaiJingLong/devin-gateway/blob/main/src/devin.ts
    let temperature = match request.temperature {
        Some(0.0) => MIN_POSITIVE_TEMPERATURE,
        Some(value) => value,
        None => DEFAULT_TEMPERATURE,
    };
    let top_p = request.top_p.unwrap_or(1.0);
    let cascade_id = options
        .cache_key
        .as_deref()
        .or(request.cache_key.as_deref())
        .unwrap_or("opengateway");
    let disable_parallel = request.parallel_tool_calls == Some(false);

    let mut encoder = Encoder::new();
    encoder.message(1, |sub| encode_metadata(sub, metadata));
    encoder.string(2, &system_prompt);
    for message in &messages {
        encoder.message(3, |sub| encode_prompt_message(sub, message));
    }
    encoder.string(21, &request.model);
    encoder.uint32(7, REQUEST_TYPE_CASCADE);
    encoder.message(8, |sub| {
        sub.uint64(1, 1);
        sub.uint64(2, max_tokens);
        sub.uint64(3, 200);
        sub.double(5, temperature);
        sub.double(6, temperature);
        sub.uint64(7, 50);
        sub.double(8, top_p);
        for pattern in DEFAULT_STOP_PATTERNS {
            sub.string(9, pattern);
        }
        for pattern in &request.stop {
            sub.string(9, pattern);
        }
        sub.double(11, 1.0);
    });
    for tool in &tools {
        encoder.message(10, |sub| {
            sub.string(1, tool.name);
            sub.string(2, tool.description);
            sub.string(3, tool.parameters);
            sub.bool(12, tool.strict);
        });
    }
    encoder.bool(11, disable_parallel);
    encoder.message(12, |sub| {
        encode_tool_choice(sub, request.tool_choice.as_ref());
    });
    encoder.message(13, |sub| sub.uint32(1, CACHE_CONTROL_EPHEMERAL));
    encoder.string(16, cascade_id);
    encoder.uint32(20, PLANNER_MODE_DEFAULT);
    encoder.string(22, &format!("{cascade_id}-{}", messages.len()));

    let proto_bytes = encoder.finish();
    let body = encode_frame(&proto_bytes)
        .map_err(|error| Rejection::unsupported(format!("devin connect framing: {error}")))?;
    notes.sort();
    notes.dedup();
    Ok(Encoded { body, notes })
}

fn reject_unsupported(request: &ir::Request) -> Result<(), Rejection> {
    if request.structured_output.is_some() {
        return Err(Rejection::StructuredOutputs);
    }
    if request.effort.is_some() {
        return Err(Rejection::Effort);
    }
    if request.speed.is_some() {
        return Err(Rejection::unsupported("fast"));
    }
    if let Some(thinking) = request.thinking {
        match thinking {
            Thinking::Adaptive => {
                return Err(Rejection::ThinkingType(
                    crate::features::ThinkingKind::Adaptive,
                ));
            }
            Thinking::Enabled { .. } => {
                return Err(Rejection::ThinkingType(
                    crate::features::ThinkingKind::Enabled,
                ));
            }
            Thinking::Disabled => {}
        }
    }
    Ok(())
}

fn encode_system(parts: &[Part]) -> Result<String, Rejection> {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(text) => {
                if !out.is_empty() && !text.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
            Part::Image(_) => return Err(Rejection::ImageBlock),
            Part::Document(_) => return Err(Rejection::DocumentBlock),
            Part::Audio(_) => return Err(Rejection::AudioBlock),
            Part::Video(_) => return Err(Rejection::VideoBlock),
        }
    }
    Ok(out)
}

struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a str,
    strict: bool,
}

fn encode_tools(tools: &[Tool]) -> Result<Vec<WireTool<'_>>, Rejection> {
    tools
        .iter()
        .map(|tool| match tool {
            Tool::Function {
                name,
                description,
                parameters,
                strict,
            } => Ok(WireTool {
                name,
                description: description.as_deref().unwrap_or_default(),
                parameters: parameters.as_str(),
                strict: strict.unwrap_or(false),
            }),
            Tool::Custom { .. } => Err(Rejection::unsupported("custom_tools")),
            Tool::Hosted { kind } => Err(Rejection::unsupported(format!("hosted tool {kind}"))),
        })
        .collect()
}

fn encode_tool_choice(encoder: &mut Encoder, choice: Option<&ToolChoice>) {
    match choice {
        None | Some(ToolChoice::Auto) => encoder.string(1, "auto"),
        Some(ToolChoice::None) => encoder.string(1, "none"),
        Some(ToolChoice::Required) => encoder.string(1, "any"),
        Some(ToolChoice::Named(name)) => encoder.string(2, name),
    }
}

fn encode_items(items: &[Item]) -> Result<Vec<PromptMessage<'_>>, Rejection> {
    let mut messages: Vec<PromptMessage<'_>> = Vec::new();
    let mut next_id: usize = 1;
    let mut make_id = || {
        let id = format!("msg-{next_id}");
        next_id += 1;
        id
    };

    for item in items {
        match item {
            Item::System { .. } => return Err(Rejection::MidConvSystem),
            Item::Message {
                role: Role::User,
                parts,
            } => {
                let (prompt, images) = extract_parts(parts)?;
                messages.push(PromptMessage {
                    message_id: make_id(),
                    source: SOURCE_USER,
                    prompt,
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_result_is_error: false,
                    images,
                    thinking: None,
                    signature: None,
                    signature_type: None,
                });
            }
            Item::Message {
                role: Role::Assistant,
                parts,
            } => {
                let (prompt, images) = extract_parts(parts)?;
                if let Some(last) = messages.last_mut()
                    && last.source == SOURCE_SYSTEM
                    && last.tool_calls.is_empty()
                    && last.prompt.is_empty()
                {
                    last.prompt = prompt;
                    last.images.extend(images);
                } else {
                    messages.push(PromptMessage {
                        message_id: make_id(),
                        source: SOURCE_SYSTEM,
                        prompt,
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        tool_result_is_error: false,
                        images,
                        thinking: None,
                        signature: None,
                        signature_type: None,
                    });
                }
            }
            Item::Reasoning(reasoning) => {
                let (thinking, signature, signature_type) = encode_reasoning(reasoning);
                messages.push(PromptMessage {
                    message_id: make_id(),
                    source: SOURCE_SYSTEM,
                    prompt: String::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_result_is_error: false,
                    images: Vec::new(),
                    thinking,
                    signature,
                    signature_type,
                });
            }
            Item::ToolCall(call) => {
                if call.kind != ToolKind::Function {
                    return Err(Rejection::unsupported("custom_tools"));
                }
                if let Some(last) = messages.last_mut()
                    && last.source == SOURCE_SYSTEM
                {
                    last.tool_calls.push(call);
                } else {
                    messages.push(PromptMessage {
                        message_id: make_id(),
                        source: SOURCE_SYSTEM,
                        prompt: String::new(),
                        tool_calls: vec![call],
                        tool_call_id: None,
                        tool_result_is_error: false,
                        images: Vec::new(),
                        thinking: None,
                        signature: None,
                        signature_type: None,
                    });
                }
            }
            Item::ToolResult(result) => {
                if result.kind != ToolKind::Function {
                    return Err(Rejection::unsupported("custom_tools"));
                }
                let (prompt, images) = extract_parts(&result.parts)?;
                messages.push(PromptMessage {
                    message_id: make_id(),
                    source: SOURCE_TOOL,
                    prompt,
                    tool_calls: Vec::new(),
                    tool_call_id: Some(&result.call_id),
                    tool_result_is_error: result.is_error,
                    images,
                    thinking: None,
                    signature: None,
                    signature_type: None,
                });
            }
        }
    }
    Ok(messages)
}

type ExtractedParts<'a> = (String, Vec<(&'a str, &'a str)>);

fn extract_parts(parts: &[Part]) -> Result<ExtractedParts<'_>, Rejection> {
    let mut text = String::new();
    let mut images = Vec::new();
    for part in parts {
        match part {
            Part::Text(value) => text.push_str(value),
            Part::Image(Media::Base64 { media_type, data }) => {
                images.push((data.as_str(), media_type.as_str()));
            }
            Part::Image(Media::Url(_) | Media::FileRef { .. }) => {
                return Err(Rejection::ImageBlock);
            }
            Part::Document(_) => return Err(Rejection::DocumentBlock),
            Part::Audio(_) => return Err(Rejection::AudioBlock),
            Part::Video(_) => return Err(Rejection::VideoBlock),
        }
    }
    Ok((text, images))
}

fn encode_reasoning(reasoning: &Reasoning) -> (Option<&str>, Option<&str>, Option<&str>) {
    let thinking = if reasoning.text.is_empty() {
        None
    } else {
        Some(reasoning.text.as_str())
    };
    match &reasoning.origin {
        Origin::Devin {
            signature,
            signature_type,
        } => (
            thinking,
            Some(signature.as_str()),
            signature_type.as_deref(),
        ),
        Origin::Anthropic { signature } => (thinking, Some(signature.as_str()), None),
        Origin::AnthropicRedacted { .. }
        | Origin::OpenAi { .. }
        | Origin::Gemini { .. }
        | Origin::Plain => (thinking, None, None),
    }
}

fn encode_prompt_message(encoder: &mut Encoder, message: &PromptMessage<'_>) {
    encoder.string(1, &message.message_id);
    encoder.uint32(2, message.source);
    encoder.string(3, &message.prompt);
    for call in &message.tool_calls {
        encoder.message(6, |sub| {
            sub.string(1, &call.id);
            sub.string(2, &call.name);
            sub.string(3, &call.arguments);
        });
    }
    if let Some(call_id) = message.tool_call_id {
        encoder.string(7, call_id);
    }
    encoder.bool(9, message.tool_result_is_error);
    for (data, mime) in &message.images {
        encoder.message(10, |sub| {
            sub.string(1, data);
            sub.string(2, mime);
        });
    }
    if let Some(thinking) = message.thinking {
        encoder.string(11, thinking);
    }
    if let Some(signature) = message.signature {
        encoder.string(12, signature);
    }
    if let Some(signature_type) = message.signature_type {
        encoder.string(18, signature_type);
    }
}
