use std::borrow::Cow;
use std::collections::BTreeMap;

use bytes::Bytes;
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};

use super::types::{Filters, Format, Item, Part, Reasoning, Request, Text, Tool};
use crate::fields::Dropped;
use crate::ir::{
    self, Input, Media, Output, Response, Search, Searched, StopReason, ToolCall, Usage,
};
use crate::translate::{Back, Note, Vendor};

pub(crate) fn request(
    request: &ir::Request,
    model: &str,
    vendor: Vendor,
    cache_key: Option<&str>,
    dropped: &mut Dropped,
    notes: &mut Vec<Note>,
) -> serde_json::Result<Vec<u8>> {
    let chatgpt = vendor == Vendor::ChatGpt;
    let mut unsent = |name: &str, present: bool| {
        if present {
            dropped.insert(name.to_owned());
        }
    };
    unsent("stop_sequences", !request.stop.is_empty());
    // Reasoning models refuse sampling options.
    // https://platform.openai.com/docs/guides/reasoning
    unsent("temperature", request.temperature.is_some());
    unsent("top_p", request.top_p.is_some());
    // The ChatGPT backend refuses a limit on the answer; Codex sends none.
    // https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
    unsent("max_tokens", chatgpt && request.max_output_tokens.is_some());
    let effort = match request.effort.as_deref() {
        // Not every model has a level above `xhigh`.
        Some("max" | "ultra") => {
            notes.push(Note::EffortAdjusted);
            Some("xhigh")
        }
        None if matches!(request.thinking, Some(ir::Thinking::Disabled)) => Some("low"),
        effort => effort,
    };
    let mut instructions = request.system.join("\n\n");
    // The ChatGPT backend refuses a request without instructions.
    // https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
    if instructions.is_empty() && chatgpt {
        "You are a helpful coding assistant.".clone_into(&mut instructions);
    }
    let mut tools = request
        .tools
        .iter()
        .map(tool)
        .collect::<serde_json::Result<Vec<_>>>()?;
    if let Some(asked) = &request.search {
        tools.push(search(asked)?);
    }
    let tool_choice = request
        .tool_choice
        .as_ref()
        .filter(|_| !tools.is_empty())
        .and_then(|choice| tool_choice(choice, &request.tools));
    serde_json::to_vec(&Request {
        model,
        instructions: Some(instructions).filter(|text| !text.is_empty()),
        tools,
        tool_choice,
        parallel_tool_calls: request.parallel_tool_calls,
        reasoning: effort.map(|effort| Reasoning { effort }),
        text: request.format.as_ref().map(|format| Text {
            format: Format {
                kind: "json_schema",
                name: format.name.as_deref().unwrap_or("response"),
                schema: &format.schema,
                strict: format.strict.unwrap_or(false),
            },
        }),
        store: false,
        // The ChatGPT backend answers only as a stream.
        // https://github.com/openai/codex/blob/main/codex-rs/core/src/client.rs
        stream: request.stream || chatgpt,
        max_output_tokens: request.max_output_tokens.filter(|_| !chatgpt),
        prompt_cache_key: cache_key.or(request.cache_key.as_deref()),
        input: request.items.iter().map(item).collect(),
    })
}

// OpenAI refuses an object that does not say its properties, as MCP lets a tool without any.
// https://github.com/openai/codex/blob/main/codex-rs/tools/src/mcp_tool.rs
fn with_properties(schema: &RawValue) -> serde_json::Result<Cow<'_, RawValue>> {
    let mut fields: BTreeMap<String, &RawValue> = serde_json::from_str(schema.get())?;
    let is_said = |raw: &&RawValue| raw.get() != "null";
    if fields.get("properties").is_some_and(is_said) {
        return Ok(Cow::Borrowed(schema));
    }
    let none = to_raw_value(&json!({}))?;
    fields.insert("properties".to_owned(), &none);
    to_raw_value(&fields).map(Cow::Owned)
}

fn search(search: &Search) -> serde_json::Result<Box<RawValue>> {
    match search {
        Search::Anthropic {
            allowed_domains,
            blocked_domains,
            user_location,
        } => to_raw_value(&Tool::WebSearch {
            filters: Filters {
                allowed_domains: allowed_domains.as_deref(),
                blocked_domains: blocked_domains.as_deref(),
            },
            user_location: user_location.as_deref(),
        }),
        Search::OpenAi(raw) => Ok(raw.clone()),
    }
}

fn tool(tool: &ir::Tool) -> serde_json::Result<Box<RawValue>> {
    let name = &tool.name;
    let description = tool.description.as_deref();
    to_raw_value(&match &tool.input {
        Input::Json { schema, strict } => Tool::Function {
            name,
            description,
            parameters: schema.as_deref().map(with_properties).transpose()?,
            // Left out it means true here, and false in the Messages API.
            // https://platform.openai.com/docs/api-reference/responses/create
            strict: *strict,
        },
        Input::Text { format } => Tool::Custom {
            name,
            description,
            format: format.as_deref(),
        },
    })
}

fn tool_choice(choice: &ir::ToolChoice, tools: &[ir::Tool]) -> Option<Value> {
    Some(match choice {
        ir::ToolChoice::Auto => json!("auto"),
        ir::ToolChoice::None => json!("none"),
        ir::ToolChoice::Required => json!("required"),
        // The search has no name to be called by, but where it is alone it is the one required.
        // https://developers.openai.com/api/reference/resources/responses/methods/create
        ir::ToolChoice::Named(_) if tools.is_empty() => json!("required"),
        ir::ToolChoice::Named(name) => {
            let tool = tools.iter().find(|tool| tool.name == *name)?;
            let kind = match tool.input {
                Input::Json { .. } => "function",
                Input::Text { .. } => "custom",
            };
            json!({ "type": kind, "name": name })
        }
    })
}

fn item(item: &ir::Item) -> Item<'_> {
    match item {
        ir::Item::User(parts) => Item::Message {
            role: "user",
            content: parts.iter().map(part).collect(),
        },
        ir::Item::System(text) => Item::Message {
            role: "developer",
            content: vec![Part::InputText { text }],
        },
        ir::Item::Assistant(text) => Item::Message {
            role: "assistant",
            content: vec![Part::OutputText { text }],
        },
        ir::Item::ToolCall(call) if call.custom => Item::CustomToolCall {
            call_id: &call.id,
            name: &call.name,
            input: &call.arguments,
        },
        ir::Item::ToolCall(call) => Item::FunctionCall {
            call_id: &call.id,
            name: &call.name,
            arguments: &call.arguments,
        },
        // There is no error flag here; the words of the error are in the output.
        ir::Item::ToolResult(result) => {
            let call_id = &result.id;
            let output = result.parts.iter().map(part).collect();
            if result.custom {
                Item::CustomToolCallOutput { call_id, output }
            } else {
                Item::FunctionCallOutput { call_id, output }
            }
        }
    }
}

fn part(part: &ir::Part) -> Part<'_> {
    match part {
        ir::Part::Text(text) => Part::InputText { text },
        ir::Part::Image(media) => Part::InputImage {
            image_url: url(media),
        },
        ir::Part::Document { media, title } => match media {
            // A file sent as data needs a name.
            // https://platform.openai.com/docs/guides/pdf-files
            Media::Base64 { .. } => Part::InputFile {
                file_data: Some(url(media)),
                file_url: None,
                filename: Some(title.as_deref().unwrap_or("document.pdf")),
            },
            Media::Url(link) => Part::InputFile {
                file_data: None,
                file_url: Some(link),
                filename: title.as_deref(),
            },
        },
    }
}

fn url(media: &Media) -> String {
    match media {
        Media::Base64 { media_type, data } => format!("data:{media_type};base64,{data}"),
        Media::Url(url) => url.clone(),
    }
}

// Ids of items come back in later requests, where OpenAI refuses one that appears twice.
pub(super) fn item_id(prefix: &str, response: &str, index: usize) -> String {
    format!("{prefix}_{response}_{index}")
}

pub(super) fn message_item(id: &str, text: &str, status: &str) -> Value {
    let content = if status == "completed" {
        vec![text_part(text)]
    } else {
        Vec::new()
    };
    json!({ "type": "message", "id": id, "role": "assistant", "status": status, "content": content })
}

pub(super) fn text_part(text: &str) -> Value {
    json!({ "type": "output_text", "text": text, "annotations": [] })
}

// A freeform tool went to the vendor as a function taking one string.
pub(super) fn freeform_input(arguments: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Wrapped {
        input: String,
    }
    serde_json::from_str::<Wrapped>(arguments)
        .map_or_else(|_| arguments.to_owned(), |wrapped| wrapped.input)
}

pub(super) fn call_prefix(call: &ToolCall, back: &Back) -> &'static str {
    if call.custom {
        "ctc"
    } else if back.is_tool_search(call) {
        "tsc"
    } else {
        "fc"
    }
}

pub(super) fn call_item(id: &str, call: &ToolCall, status: &str, back: &Back) -> Value {
    if back.is_tool_search(call) {
        let text = call.arguments.as_str();
        let arguments: Value = serde_json::from_str(text).unwrap_or_else(|_| text.into());
        return json!({ "type": "tool_search_call", "id": id, "call_id": call.id,
            "status": status, "execution": "client", "arguments": arguments });
    }
    let (kind, key) = if call.custom {
        ("custom_tool_call", "input")
    } else {
        ("function_call", "arguments")
    };
    let mut item = json!({ "type": kind, "id": id, "call_id": call.id, "status": status });
    if let Some(map) = item.as_object_mut() {
        map.insert(key.to_owned(), call.arguments.as_str().into());
        if !call.custom {
            // Codex takes what one agent tells another for sealed unless this says otherwise.
            // https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/router.rs
            map.insert("encrypted_function_args".to_owned(), json!([]));
        }
        if let Some((space, name)) = back.namespaces.get(&call.name) {
            map.insert("namespace".to_owned(), space.as_str().into());
            map.insert("name".to_owned(), name.as_str().into());
        } else {
            map.insert("name".to_owned(), call.name.as_str().into());
        }
    }
    item
}

pub(super) fn search_item(id: &str, searched: &Searched) -> Value {
    let pages = searched.pages.iter();
    let sources: Vec<Value> = pages
        .map(|page| json!({ "type": "url", "url": page.url }))
        .collect();
    let action = json!({ "type": "search", "query": searched.query(), "sources": sources });
    json!({ "type": "web_search_call", "id": id, "status": "completed", "action": action })
}

pub(super) fn response_object(
    id: &str,
    model: &str,
    stop: Option<&StopReason>,
    output: &[impl serde::Serialize],
    usage: Option<Usage>,
) -> Value {
    let (status, error, incomplete) = match stop {
        None => ("in_progress", None, None),
        Some(
            StopReason::EndTurn
            | StopReason::ToolUse
            | StopReason::StopSequence
            | StopReason::Refusal(_),
        ) => ("completed", None, None),
        Some(StopReason::MaxTokens) => ("incomplete", None, Some("max_output_tokens")),
        Some(StopReason::ContentFilter) => ("incomplete", None, Some("content_filter")),
        Some(StopReason::ContextWindow) => (
            "failed",
            Some(json!({
                "code": "context_length_exceeded",
                "message": "the context window was exceeded",
            })),
            None,
        ),
    };
    json!({
        "id": id,
        "object": "response",
        "created_at": 0,
        "status": status,
        "error": error,
        "incomplete_details": incomplete.map(|reason| json!({ "reason": reason })),
        "model": model,
        "output": output,
        "usage": usage.map(|usage| {
            let input = usage
                .input_uncached
                .saturating_add(usage.cache_read)
                .saturating_add(usage.cache_write);
            json!({
                "input_tokens": input,
                "input_tokens_details": { "cached_tokens": usage.cache_read },
                "output_tokens": usage.output,
                "total_tokens": input.saturating_add(usage.output),
            })
        }),
    })
}

pub(crate) fn response(response: &Response, back: &Back) -> Bytes {
    let mut output: Vec<Value> = response
        .output
        .iter()
        .enumerate()
        .map(|(index, item)| match item {
            Output::Text(text) => {
                message_item(&item_id("msg", &response.id, index), text, "completed")
            }
            Output::Searched(searched) => {
                search_item(&item_id("ws", &response.id, index), searched)
            }
            Output::ToolCall(call) => {
                let mut call = call.clone();
                if back.custom.contains(&call.name) {
                    call.custom = true;
                    call.arguments = freeform_input(&call.arguments);
                }
                call_item(
                    &item_id(call_prefix(&call, back), &response.id, index),
                    &call,
                    "completed",
                    back,
                )
            }
        })
        .collect();
    if let StopReason::Refusal(Some(words)) = &response.stop {
        let id = item_id("msg", &response.id, output.len());
        output.push(message_item(&id, words, "completed"));
    }
    let object = response_object(
        &response.id,
        &response.model,
        Some(&response.stop),
        &output,
        Some(response.usage),
    );
    Bytes::from(object.to_string())
}
