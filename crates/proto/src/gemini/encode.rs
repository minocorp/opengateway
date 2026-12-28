use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::{Value, json};

use super::types::{
    CandidateOut, ContentOut, FunctionCallingConfigOut, FunctionDeclarationOut,
    GenerationConfigOut, PartOut, RequestOut, ResponseOut, ThinkingConfigOut, ToolConfigOut,
    ToolOut, UsageMetadataOut,
};
use crate::codec::{EncodeOptions, EncodeResult, Encoded, Note};
use crate::ir::{
    Effort, Item, Media, Origin, Part, Request, Response, Role, StopReason, Thinking, Tool,
    ToolChoice, ToolKind, Usage,
};
use crate::reject::Rejection;

pub fn encode_request(request: &Request, _options: &EncodeOptions) -> EncodeResult {
    let mut notes = Vec::new();
    let system_instruction = encode_system(&request.system)?;
    let contents = encode_contents(&request.items, &mut notes)?;
    let tools = encode_tools(&request.tools)?;
    let tool_config = encode_tool_config(request.tool_choice.as_ref(), !tools.is_empty());
    let generation_config = encode_generation_config(request);

    let body = RequestOut {
        system_instruction,
        contents,
        tools,
        tool_config,
        generation_config,
    };
    notes.sort();
    notes.dedup();
    let bytes = serde_json::to_vec(&body)
        .map_err(|error| Rejection::unsupported(format!("serialize gemini request: {error}")))?;
    Ok(Encoded {
        body: Bytes::from(bytes),
        notes,
    })
}

pub fn encode_response(response: &Response) -> Bytes {
    let mut parts = Vec::new();
    for item in &response.output {
        match item {
            Item::Reasoning(reasoning) => {
                let text = if reasoning.text.is_empty() {
                    reasoning.summary.join("\n\n")
                } else {
                    reasoning.text.clone()
                };
                if !text.is_empty() {
                    let signature = match &reasoning.origin {
                        Origin::Gemini { thought_signature } => thought_signature.as_deref(),
                        Origin::Anthropic { .. }
                        | Origin::AnthropicRedacted { .. }
                        | Origin::OpenAi { .. }
                        | Origin::Devin { .. }
                        | Origin::Plain => None,
                    };
                    parts.push(PartOut {
                        text: Some(std::borrow::Cow::Owned(text)),
                        thought: Some(true),
                        thought_signature: signature,
                        inline_data: None,
                        file_data: None,
                        function_call: None,
                        function_response: None,
                    });
                }
            }
            Item::Message {
                role: Role::Assistant,
                parts: msg_parts,
            } => {
                for part in msg_parts {
                    if let Ok(encoded) = encode_part(part) {
                        parts.push(encoded);
                    }
                }
            }
            Item::ToolCall(call) => {
                let args: Value =
                    serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                parts.push(PartOut::function_call(Some(&call.id), &call.name, args));
            }
            Item::Message {
                role: Role::User, ..
            }
            | Item::System { .. }
            | Item::ToolResult(_) => {}
        }
    }
    let body = ResponseOut {
        response_id: Some(&response.id),
        model_version: Some(&response.model),
        candidates: vec![CandidateOut {
            index: 0,
            content: ContentOut {
                role: Some("model"),
                parts,
            },
            finish_reason: Some(stop_to_wire(response.stop)),
        }],
        usage_metadata: Some(usage_to_wire(response.usage)),
    };
    Bytes::from(serde_json::to_vec(&body).unwrap_or_default())
}

pub(super) fn stop_to_wire(stop: StopReason) -> &'static str {
    match stop {
        StopReason::EndTurn | StopReason::ToolUse | StopReason::StopSequence => "STOP",
        StopReason::MaxTokens | StopReason::ContextWindow => "MAX_TOKENS",
        StopReason::Refusal | StopReason::ContentFilter => "SAFETY",
    }
}

pub(super) fn usage_to_wire(usage: Usage) -> UsageMetadataOut {
    let prompt = usage.input_total();
    let total = prompt + usage.output + usage.reasoning.unwrap_or(0);
    UsageMetadataOut {
        prompt,
        cached: (usage.cache_read > 0).then_some(usage.cache_read),
        candidates: usage.output,
        thoughts: usage.reasoning,
        total,
    }
}

fn encode_system(parts: &[Part]) -> Result<Option<ContentOut<'_>>, Rejection> {
    if parts.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::new();
    for part in parts {
        match part {
            Part::Text(text) => {
                if !text.is_empty() {
                    out.push(PartOut::text(text.as_str()));
                }
            }
            Part::Image(_) => return Err(Rejection::ImageBlock),
            Part::Document(_) => return Err(Rejection::DocumentBlock),
            Part::Audio(_) => return Err(Rejection::AudioBlock),
            Part::Video(_) => return Err(Rejection::VideoBlock),
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ContentOut {
            role: None,
            parts: out,
        }))
    }
}

fn encode_contents<'a>(
    items: &'a [Item],
    notes: &mut Vec<Note>,
) -> Result<Vec<ContentOut<'a>>, Rejection> {
    let mut call_names: BTreeMap<&'a str, &'a str> = BTreeMap::new();
    for item in items {
        if let Item::ToolCall(call) = item {
            call_names.insert(call.id.as_str(), call.name.as_str());
        }
    }
    let mut contents: Vec<ContentOut<'a>> = Vec::new();
    for item in items {
        let (role, mut parts) = match item {
            Item::System { .. } => return Err(Rejection::MidConvSystem),
            Item::Message { role, parts } => {
                let wire_role = match role {
                    Role::User => "user",
                    Role::Assistant => "model",
                };
                let encoded = parts
                    .iter()
                    .map(encode_part)
                    .collect::<Result<Vec<_>, _>>()?;
                (wire_role, encoded)
            }
            Item::Reasoning(reasoning) => {
                let Origin::Gemini { thought_signature } = &reasoning.origin else {
                    return Err(Rejection::ThinkingSignature);
                };
                (
                    "model",
                    vec![PartOut::thought(
                        &reasoning.text,
                        thought_signature.as_deref(),
                    )],
                )
            }
            Item::ToolCall(call) => {
                if call.kind != ToolKind::Function {
                    return Err(Rejection::unsupported("custom tool call"));
                }
                let args: Value =
                    serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                (
                    "model",
                    vec![PartOut::function_call(Some(&call.id), &call.name, args)],
                )
            }
            Item::ToolResult(result) => {
                if result.kind != ToolKind::Function {
                    return Err(Rejection::unsupported("custom tool result"));
                }
                if result.is_error {
                    notes.push(Note::ToolErrorFlagDropped);
                }
                let name = call_names
                    .get(result.call_id.as_str())
                    .copied()
                    .unwrap_or(result.call_id.as_str());
                let mut text = String::new();
                let mut extra_parts = Vec::new();
                for part in &result.parts {
                    match part {
                        Part::Text(chunk) => text.push_str(chunk),
                        other @ (Part::Image(_)
                        | Part::Document(_)
                        | Part::Audio(_)
                        | Part::Video(_)) => extra_parts.push(encode_part(other)?),
                    }
                }
                let payload = json!({ "result": text });
                let mut out = vec![PartOut::function_response(
                    Some(&result.call_id),
                    name,
                    payload,
                )];
                out.extend(extra_parts);
                ("user", out)
            }
        };
        if parts.is_empty() {
            continue;
        }
        if let Some(last) = contents.last_mut()
            && last.role == Some(role)
        {
            last.parts.append(&mut parts);
        } else {
            contents.push(ContentOut {
                role: Some(role),
                parts,
            });
        }
    }
    Ok(contents)
}

fn encode_part(part: &Part) -> Result<PartOut<'_>, Rejection> {
    match part {
        Part::Text(text) => Ok(PartOut::text(text.as_str())),
        Part::Image(media) => encode_media(media, "image/png"),
        Part::Document(doc) => encode_media(&doc.media, "application/pdf"),
        Part::Audio(media) => encode_media(media, "audio/mpeg"),
        Part::Video(media) => encode_media(media, "video/mp4"),
    }
}

fn encode_media<'a>(
    media: &'a Media,
    fallback_mime: &'static str,
) -> Result<PartOut<'a>, Rejection> {
    match media {
        Media::Base64 { media_type, data } => Ok(PartOut::inline_data(media_type, data)),
        Media::Url(url) => Ok(PartOut::file_data(url, Some(fallback_mime))),
        Media::FileRef { id, media_type } => {
            if id.starts_with("http://") || id.starts_with("https://") {
                Ok(PartOut::file_data(id, media_type.as_deref()))
            } else {
                Err(Rejection::unsupported("file_id"))
            }
        }
    }
}

fn encode_tools(tools: &[Tool]) -> Result<Vec<ToolOut<'_>>, Rejection> {
    if tools.is_empty() {
        return Ok(Vec::new());
    }
    let mut declarations = Vec::new();
    for tool in tools {
        match tool {
            Tool::Function {
                name,
                description,
                parameters,
                ..
            } => declarations.push(FunctionDeclarationOut {
                name,
                description: description.as_deref(),
                parameters,
            }),
            Tool::Custom { .. } => return Err(Rejection::unsupported("custom tool")),
            Tool::Hosted { kind } => {
                return Err(Rejection::unsupported(format!("hosted tool {kind}")));
            }
        }
    }
    Ok(vec![ToolOut {
        function_declarations: declarations,
    }])
}

fn encode_tool_config(choice: Option<&ToolChoice>, has_tools: bool) -> Option<ToolConfigOut<'_>> {
    if !has_tools {
        return None;
    }
    let choice = choice?;
    let config = match choice {
        ToolChoice::Auto => FunctionCallingConfigOut {
            mode: "AUTO",
            allowed_function_names: Vec::new(),
        },
        ToolChoice::None => FunctionCallingConfigOut {
            mode: "NONE",
            allowed_function_names: Vec::new(),
        },
        ToolChoice::Required => FunctionCallingConfigOut {
            mode: "ANY",
            allowed_function_names: Vec::new(),
        },
        ToolChoice::Named(name) => FunctionCallingConfigOut {
            mode: "ANY",
            allowed_function_names: vec![name.as_str()],
        },
    };
    Some(ToolConfigOut {
        function_calling_config: config,
    })
}

fn encode_generation_config(request: &Request) -> Option<GenerationConfigOut<'_>> {
    let thinking_config = encode_thinking(request);
    let (response_mime_type, response_json_schema) = match &request.structured_output {
        Some(output) => (Some("application/json"), Some(&output.schema)),
        None => (None, None),
    };
    let config = GenerationConfigOut {
        max_output_tokens: request.max_output_tokens,
        temperature: request.temperature,
        top_p: request.top_p,
        stop_sequences: request.stop.iter().map(String::as_str).collect(),
        response_mime_type,
        response_json_schema,
        thinking_config,
    };
    (!config.is_empty()).then_some(config)
}

fn encode_thinking(request: &Request) -> Option<ThinkingConfigOut> {
    let thinking_budget = match request.thinking {
        None | Some(Thinking::Adaptive) => None,
        Some(Thinking::Enabled { budget_tokens }) => Some(budget_tokens),
        Some(Thinking::Disabled) => Some(0),
    };
    let thinking_level = match request.effort {
        None => None,
        Some(Effort::None) => Some("NONE"),
        Some(Effort::Minimal) => Some("MINIMAL"),
        Some(Effort::Low) => Some("LOW"),
        Some(Effort::Medium) => Some("MEDIUM"),
        Some(Effort::High | Effort::Xhigh | Effort::Max) => Some("HIGH"),
    };
    let include_thoughts =
        (request.reasoning_summary || thinking_budget.is_some() || thinking_level.is_some())
            .then_some(true);
    if thinking_budget.is_none() && thinking_level.is_none() && include_thoughts.is_none() {
        return None;
    }
    Some(ThinkingConfigOut {
        thinking_budget,
        thinking_level,
        include_thoughts,
    })
}
