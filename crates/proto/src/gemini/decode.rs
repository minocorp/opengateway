use std::collections::BTreeMap;

use serde_json::Value;

use super::types::{
    ContentIn, FunctionDeclarationIn, GenerationConfigIn, PartIn, RequestIn, ResponseIn,
    ThinkingConfigIn, ToolIn, UsageMetadataIn,
};
use crate::codec::{DecodeError, DecodeResult, Decoded};
use crate::ir::{
    Document, Effort, Item, Media, Origin, Part, Reasoning, Request, Response, Role, StopReason,
    StructuredOutput, Thinking, Tool, ToolCall, ToolChoice, ToolKind, ToolResult, Usage,
};
use crate::raw::RawJson;
use crate::reject::Rejection;

const EMPTY_PARAMETERS: &str = r#"{"type":"object","properties":{}}"#;

pub fn decode_request(model: &str, stream: bool, body: &[u8]) -> Result<Request, Rejection> {
    decode_request_with_notes(model, stream, body).map(|decoded| decoded.request)
}

pub fn decode_request_with_notes(model: &str, stream: bool, body: &[u8]) -> DecodeResult {
    let wire: RequestIn = serde_json::from_slice(body)
        .map_err(|error| Rejection::unsupported(format!("invalid gemini request: {error}")))?;
    if wire.cached_content.is_some() {
        return Err(Rejection::unsupported("cachedContent"));
    }
    let system = match wire.system_instruction {
        Some(content) => decode_system_parts(content.parts)?,
        None => Vec::new(),
    };
    let mut call_ids_by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut next_call = 0_u32;
    let mut items = Vec::new();
    for content in wire.contents {
        decode_content(content, &mut items, &mut call_ids_by_name, &mut next_call)?;
    }
    let mut tools = Vec::new();
    for tool in wire.tools {
        decode_tool(tool, &mut tools)?;
    }
    let tool_choice = wire
        .tool_config
        .and_then(|cfg| cfg.function_calling_config)
        .map(decode_tool_choice)
        .transpose()?;
    let config = wire.generation_config.unwrap_or(GenerationConfigIn {
        max_output_tokens: None,
        temperature: None,
        top_p: None,
        stop_sequences: Vec::new(),
        response_mime_type: None,
        response_schema: None,
        response_json_schema: None,
        thinking_config: None,
    });
    let (effort, thinking, reasoning_summary) = decode_thinking(config.thinking_config)?;
    let structured_output = decode_structured_output(
        config.response_mime_type.as_deref(),
        config.response_json_schema.or(config.response_schema),
    )?;
    Ok(Decoded {
        request: Request {
            model: model.to_owned(),
            system,
            items,
            tools,
            tool_choice,
            parallel_tool_calls: None,
            max_output_tokens: config.max_output_tokens,
            temperature: config.temperature,
            top_p: config.top_p,
            stop: config.stop_sequences,
            effort,
            thinking,
            reasoning_summary,
            speed: None,
            structured_output,
            stream,
            cache_key: None,
            user: None,
        },
        notes: Vec::new(),
    })
}

pub fn decode_response(model: &str, body: &[u8]) -> Result<Response, DecodeError> {
    let wire: ResponseIn = serde_json::from_slice(body)?;
    if let Some(error) = wire.error {
        return Err(DecodeError::Event(
            error.message.unwrap_or_else(|| "gemini error".to_owned()),
        ));
    }
    let mut output = Vec::new();
    let mut stop = StopReason::EndTurn;
    let mut tool_called = false;
    let mut next_call = 0_u32;
    if let Some(candidate) = wire.candidates.into_iter().next() {
        if let Some(content) = candidate.content {
            let mut parts = Vec::new();
            for part in content.parts {
                if part.thought == Some(true) {
                    flush_parts(&mut output, &mut parts, Role::Assistant);
                    output.push(Item::Reasoning(Reasoning {
                        text: part.text.unwrap_or_default(),
                        summary: Vec::new(),
                        origin: Origin::Gemini {
                            thought_signature: part.thought_signature,
                        },
                    }));
                } else if let Some(call) = part.function_call {
                    flush_parts(&mut output, &mut parts, Role::Assistant);
                    tool_called = true;
                    next_call += 1;
                    let id = call.id.unwrap_or_else(|| format!("call_gem_{next_call}"));
                    let arguments = call
                        .args
                        .map_or_else(|| "{}".to_owned(), |value| value.to_string());
                    output.push(Item::ToolCall(ToolCall {
                        id,
                        name: call.name,
                        kind: ToolKind::Function,
                        arguments,
                    }));
                } else if let Some(decoded) = decode_media_or_text_part(part) {
                    parts.push(decoded);
                }
            }
            flush_parts(&mut output, &mut parts, Role::Assistant);
        }
        if let Some(reason) = candidate.finish_reason.as_deref() {
            stop = finish_reason(reason, tool_called);
        } else if tool_called {
            stop = StopReason::ToolUse;
        }
    }
    Ok(Response {
        id: wire.response_id.unwrap_or_else(|| "gem_resp".to_owned()),
        model: wire.model_version.unwrap_or_else(|| model.to_owned()),
        output,
        stop,
        usage: wire.usage_metadata.as_ref().map_or_default(usage_from_wire),
    })
}

pub(super) fn usage_from_wire(wire: &UsageMetadataIn) -> Usage {
    Usage {
        input_uncached: wire.prompt.saturating_sub(wire.cached),
        cache_read: wire.cached,
        cache_write: 0,
        output: wire.candidates,
        reasoning: wire.thoughts,
    }
}

pub(super) fn finish_reason(value: &str, tool_called: bool) -> StopReason {
    match value {
        "STOP" => {
            if tool_called {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            }
        }
        "MAX_TOKENS" => StopReason::MaxTokens,
        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" => {
            StopReason::ContentFilter
        }
        _ => StopReason::EndTurn,
    }
}

pub(super) fn part_from_mime(mime_type: &str, media: Media) -> Part {
    if mime_type.starts_with("image/") {
        Part::Image(media)
    } else if mime_type.starts_with("audio/") {
        Part::Audio(media)
    } else if mime_type.starts_with("video/") {
        Part::Video(media)
    } else {
        Part::Document(Document { media, title: None })
    }
}

fn decode_media_or_text_part(part: PartIn) -> Option<Part> {
    if let Some(text) = part.text {
        return Some(Part::Text(text));
    }
    if let Some(inline) = part.inline_data {
        let mime = inline.mime_type.clone();
        return Some(part_from_mime(
            &mime,
            Media::Base64 {
                media_type: inline.mime_type,
                data: inline.data,
            },
        ));
    }
    if let Some(file) = part.file_data {
        let mime = file
            .mime_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let media = if file.file_uri.contains("/files/") {
            Media::FileRef {
                id: file.file_uri,
                media_type: file.mime_type,
            }
        } else {
            Media::Url(file.file_uri)
        };
        return Some(part_from_mime(&mime, media));
    }
    None
}

fn decode_system_parts(parts: Vec<PartIn>) -> Result<Vec<Part>, Rejection> {
    let mut out = Vec::new();
    for part in parts {
        if let Some(text) = part.text {
            out.push(Part::Text(text));
        } else {
            return Err(Rejection::unsupported("non-text part in systemInstruction"));
        }
    }
    Ok(out)
}

fn flush_parts(items: &mut Vec<Item>, parts: &mut Vec<Part>, role: Role) {
    if !parts.is_empty() {
        items.push(Item::Message {
            role,
            parts: std::mem::take(parts),
        });
    }
}

fn decode_content(
    content: ContentIn,
    items: &mut Vec<Item>,
    call_ids_by_name: &mut BTreeMap<String, Vec<String>>,
    next_call: &mut u32,
) -> Result<(), Rejection> {
    let role = match content.role.as_deref() {
        None | Some("user") => Role::User,
        Some("model") => Role::Assistant,
        Some(other) => return Err(Rejection::unsupported(format!("content role {other}"))),
    };
    let mut parts = Vec::new();
    for part in content.parts {
        if part.thought == Some(true) {
            flush_parts(items, &mut parts, role);
            items.push(Item::Reasoning(Reasoning {
                text: part.text.unwrap_or_default(),
                summary: Vec::new(),
                origin: Origin::Gemini {
                    thought_signature: part.thought_signature,
                },
            }));
        } else if let Some(call) = part.function_call {
            flush_parts(items, &mut parts, role);
            *next_call += 1;
            let id = call.id.unwrap_or_else(|| format!("call_gem_{next_call}"));
            call_ids_by_name
                .entry(call.name.clone())
                .or_default()
                .push(id.clone());
            let arguments = call
                .args
                .map_or_else(|| "{}".to_owned(), |value| value.to_string());
            items.push(Item::ToolCall(ToolCall {
                id,
                name: call.name,
                kind: ToolKind::Function,
                arguments,
            }));
        } else if let Some(resp) = part.function_response {
            flush_parts(items, &mut parts, role);
            let call_id = resp.id.unwrap_or_else(|| {
                call_ids_by_name
                    .get_mut(&resp.name)
                    .and_then(|queue| (!queue.is_empty()).then(|| queue.remove(0)))
                    .unwrap_or_else(|| resp.name.clone())
            });
            let text = match resp.response {
                Some(Value::Object(mut map)) => {
                    if map.len() == 1
                        && let Some(Value::String(result)) =
                            map.remove("result").or_else(|| map.remove("output"))
                    {
                        result
                    } else {
                        Value::Object(map).to_string()
                    }
                }
                Some(Value::String(text)) => text,
                Some(value) => value.to_string(),
                None => String::new(),
            };
            let result_parts = if text.is_empty() {
                Vec::new()
            } else {
                vec![Part::Text(text)]
            };
            items.push(Item::ToolResult(ToolResult {
                call_id,
                kind: ToolKind::Function,
                parts: result_parts,
                is_error: false,
            }));
        } else if let Some(decoded) = decode_media_or_text_part(part) {
            parts.push(decoded);
        }
    }
    flush_parts(items, &mut parts, role);
    Ok(())
}

fn decode_tool(tool: ToolIn, out: &mut Vec<Tool>) -> Result<(), Rejection> {
    for decl in tool.function_declarations {
        out.push(decode_function_declaration(decl)?);
    }
    if tool.google_search.is_some() {
        out.push(Tool::Hosted {
            kind: "google_search".to_owned(),
        });
    }
    if tool.code_execution.is_some() {
        out.push(Tool::Hosted {
            kind: "code_execution".to_owned(),
        });
    }
    if tool.url_context.is_some() {
        out.push(Tool::Hosted {
            kind: "url_context".to_owned(),
        });
    }
    Ok(())
}

fn decode_function_declaration(decl: FunctionDeclarationIn) -> Result<Tool, Rejection> {
    let parameters = match decl.parameters_json_schema.or(decl.parameters) {
        Some(schema) => schema,
        None => RawJson::parse(EMPTY_PARAMETERS.to_owned())
            .map_err(|error| Rejection::unsupported(error.to_string()))?,
    };
    Ok(Tool::Function {
        name: decl.name,
        description: decl.description,
        parameters,
        strict: None,
    })
}

fn decode_tool_choice(
    config: super::types::FunctionCallingConfigIn,
) -> Result<ToolChoice, Rejection> {
    match config.mode.as_deref() {
        None | Some("AUTO") => Ok(ToolChoice::Auto),
        Some("NONE") => Ok(ToolChoice::None),
        Some("ANY") => {
            if config.allowed_function_names.len() == 1
                && let Some(name) = config.allowed_function_names.into_iter().next()
            {
                Ok(ToolChoice::Named(name))
            } else {
                Ok(ToolChoice::Required)
            }
        }
        Some(other) => Err(Rejection::unsupported(format!(
            "functionCallingConfig.mode {other}"
        ))),
    }
}

fn decode_thinking(
    config: Option<ThinkingConfigIn>,
) -> Result<(Option<Effort>, Option<Thinking>, bool), Rejection> {
    let Some(config) = config else {
        return Ok((None, None, false));
    };
    let summary = config.include_thoughts.unwrap_or(false);
    let effort = match config.thinking_level.as_deref() {
        None => None,
        Some(level) => {
            let lower = level.to_ascii_lowercase();
            Some(
                Effort::parse(&lower)
                    .ok_or_else(|| Rejection::unsupported(format!("thinkingLevel {level}")))?,
            )
        }
    };
    let thinking = match config.thinking_budget {
        None => None,
        Some(0) => Some(Thinking::Disabled),
        Some(budget) if budget < 0 => Some(Thinking::Adaptive),
        Some(budget) => Some(Thinking::Enabled {
            budget_tokens: u32::try_from(budget).unwrap_or(0),
        }),
    };
    Ok((effort, thinking, summary))
}

fn decode_structured_output(
    mime_type: Option<&str>,
    schema: Option<RawJson>,
) -> Result<Option<StructuredOutput>, Rejection> {
    match (mime_type, schema) {
        (None | Some("text/plain"), None) => Ok(None),
        (None | Some("application/json"), Some(schema)) => Ok(Some(StructuredOutput {
            name: None,
            schema,
            strict: None,
        })),
        (Some("application/json"), None) => Err(Rejection::StructuredOutputs),
        (Some(other), _) => Err(Rejection::unsupported(format!("responseMimeType {other}"))),
    }
}
