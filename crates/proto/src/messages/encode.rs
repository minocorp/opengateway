use std::collections::BTreeSet;

use bytes::Bytes;
use serde_json::value::RawValue;
use serde_json::{Value, json, value::to_raw_value};

use super::types::{
    Block, Body, CacheControl, Format, Message, OutputConfig, Request, Source, Tool, ToolChoice,
    stop_details, stop_reason_name,
};
use crate::fields::Dropped;
use crate::ir::{self, Input, Item, Media, Output, Part, Response, Searched, ToolResult, call_id};
use crate::translate::{Note, Vendor};

const NOT_KEPT: &str = "The reasoning before this step was not kept.";

pub(crate) fn request(
    request: &ir::Request,
    model: &str,
    vendor: Vendor,
    dropped: &mut Dropped,
    notes: &mut Vec<Note>,
) -> serde_json::Result<Vec<u8>> {
    let thinks_as_it_likes = matches!(vendor, Vendor::OtherMessages | Vendor::Kimi);
    if thinks_as_it_likes {
        let asked = [
            ("effort", request.effort.is_some()),
            ("thinking", request.thinking.is_some()),
        ];
        dropped.extend(
            asked
                .iter()
                .filter(|(_, is)| *is)
                .map(|(name, _)| (*name).to_owned()),
        );
    }
    let effort = request.effort.as_deref().filter(|_| !thinks_as_it_likes);
    let effort = effort.and_then(|asked| {
        let effort = match asked {
            "none" | "minimal" => "low",
            "low" | "medium" | "high" | "xhigh" | "max" => asked,
            "ultra" => "max",
            _ => {
                dropped.insert("effort".to_owned());
                return None;
            }
        };
        if effort != asked {
            notes.push(Note::EffortAdjusted);
        }
        Some(effort)
    });
    let format = request.format.as_ref().map(|format| Format {
        kind: "json_schema",
        schema: &format.schema,
    });
    let empty = to_raw_value(&json!({ "type": "object", "properties": {} }))?;
    let custom = to_raw_value(&json!({
        "type": "object",
        "properties": { "input": { "type": "string" } },
        "required": ["input"],
    }))?;
    let mut tools = Vec::with_capacity(request.tools.len());
    for tool in &request.tools {
        let (description, input_schema) = match &tool.input {
            Input::Json { schema, strict } => {
                if *strict {
                    dropped.insert("tools.strict".to_owned());
                }
                let schema = schema.as_deref().unwrap_or(&empty);
                (tool.description.clone(), schema)
            }
            Input::Text { format } => {
                let description = with_grammar(tool.description.as_deref(), format.as_deref());
                (description, &*custom)
            }
        };
        tools.push(Tool {
            name: &tool.name,
            description,
            input_schema,
            cache_control: None,
        });
    }
    let tool_choice = tool_choice(request, !tools.is_empty());
    if let Some(last) = tools.last_mut() {
        last.cache_control = Some(CacheControl::EPHEMERAL);
    }
    let mut system: Vec<Block<'_>> = request.system.iter().filter_map(|t| text(t)).collect();
    if let Some(last) = system.last_mut() {
        last.cache_control = Some(CacheControl::EPHEMERAL);
    }
    let mut messages = messages(&request.items)?;
    if vendor == Vendor::Kimi {
        for message in &mut messages {
            let calls = |block: &Block<'_>| matches!(block.body, Body::ToolUse { .. });
            if message.content.iter().any(calls) {
                let reasoning = Body::Thinking {
                    thinking: NOT_KEPT,
                    signature: "",
                };
                message.content.insert(0, reasoning.into());
            }
        }
    }
    // A vendor that refuses a prefilled answer still reads it as its own earlier turn.
    // https://platform.claude.com/docs/en/build-with-claude/working-with-messages
    if messages.last().is_some_and(|last| {
        last.role == "assistant"
            && !last
                .content
                .iter()
                .any(|block| matches!(block.body, Body::ToolUse { .. }))
    }) {
        messages.push(Message {
            role: "user",
            content: text("Continue.").into_iter().collect(),
        });
        notes.push(Note::PrefillContinued);
    }
    // The newest turn writes the cache; the one before it is where the last request wrote, which
    // the lookback of 20 blocks may not reach after many tool calls.
    // https://platform.claude.com/docs/en/build-with-claude/prompt-caching
    for message in messages
        .iter_mut()
        .rev()
        .filter(|message| message.role == "user")
        .take(2)
    {
        if let Some(last) = message.content.last_mut() {
            last.cache_control = Some(CacheControl::EPHEMERAL);
        }
    }
    serde_json::to_vec(&Request {
        model,
        max_tokens: request
            .max_output_tokens
            .unwrap_or_else(|| most_tokens(model)),
        stream: request.stream,
        thinking: request.thinking.as_ref().filter(|_| !thinks_as_it_likes),
        output_config: (effort.is_some() || format.is_some())
            .then_some(OutputConfig { effort, format }),
        temperature: request.temperature,
        top_p: request.top_p,
        stop_sequences: &request.stop,
        tool_choice,
        tools,
        system,
        messages,
    })
}

// The API refuses a request without `max_tokens`, which Codex does not send. Thinking counts toward
// it, and Codex gives a turn up that reaches it, so it is the most a model is known to allow.
// https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration
// https://opencode.ai/inference/go/v1/models
fn most_tokens(model: &str) -> u32 {
    let model = model.to_ascii_lowercase();
    let is_known = ["claude", "glm", "k3", "kimi", "minimax"]
        .iter()
        .any(|family| model.starts_with(family));
    if !is_known {
        32_000
    } else if model.contains("-4-5") {
        64_000
    } else {
        128_000
    }
}

// The grammar of a freeform tool is all that says how its text has to look.
fn with_grammar(description: Option<&str>, format: Option<&RawValue>) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Grammar {
        definition: String,
    }
    let grammar = format.and_then(|raw| serde_json::from_str::<Grammar>(raw.get()).ok());
    match grammar {
        None => description.map(str::to_owned),
        Some(grammar) => Some(format!(
            "{}\n\nThe input must match this grammar:\n{}",
            description.unwrap_or_default(),
            grammar.definition
        )),
    }
}

fn tool_choice(request: &ir::Request, has_tools: bool) -> Option<ToolChoice<'_>> {
    let disable = (request.parallel_tool_calls == Some(false)).then_some(true);
    let (kind, name) = match &request.tool_choice {
        _ if !has_tools => return None,
        Some(ir::ToolChoice::None) => ("none", None),
        Some(ir::ToolChoice::Required) => ("any", None),
        Some(ir::ToolChoice::Named(name)) if request.tools.iter().any(|t| t.name == *name) => {
            ("tool", Some(name.as_str()))
        }
        None if disable.is_none() => return None,
        Some(ir::ToolChoice::Auto | ir::ToolChoice::Named(_)) | None => ("auto", None),
    };
    Some(ToolChoice {
        kind,
        name,
        disable_parallel_tool_use: disable.filter(|_| kind != "none"),
    })
}

// Anthropic refuses a text block without anything to read.
// https://platform.claude.com/docs/en/api/messages
fn text(text: &str) -> Option<Block<'_>> {
    (!text.trim().is_empty()).then(|| Body::Text { text }.into())
}

// Codex tells what a call says while it runs as further results of it, where Anthropic takes one.
// https://github.com/openai/codex/blob/main/codex-rs/code-mode-protocol/src/description.rs
// https://platform.claude.com/docs/en/agents-and-tools/tool-use/async-tool-errors
fn further<'a>(messages: &mut [Message<'a>], result: &'a ToolResult) -> Vec<Block<'a>> {
    let more = result.parts.iter().filter_map(part);
    let first = messages
        .last_mut()
        .into_iter()
        .flat_map(|message| &mut message.content)
        .find_map(|block| match &mut block.body {
            Body::ToolResult {
                tool_use_id,
                content,
                is_error,
            } if *tool_use_id == result.id => Some((content, is_error)),
            Body::ToolResult { .. }
            | Body::Text { .. }
            | Body::Thinking { .. }
            | Body::Image { .. }
            | Body::Document { .. }
            | Body::ToolUse { .. } => None,
        });
    match first {
        Some((content, is_error)) => {
            content.extend(more);
            *is_error |= result.is_error;
            Vec::new()
        }
        None => text("Further output of an earlier call:")
            .into_iter()
            .chain(more)
            .collect(),
    }
}

fn messages(items: &[Item]) -> serde_json::Result<Vec<Message<'_>>> {
    let mut messages: Vec<Message<'_>> = Vec::new();
    let mut answered = BTreeSet::new();
    for item in items {
        let (role, content): (_, Vec<Block<'_>>) = match item {
            Item::User(parts) => ("user", parts.iter().filter_map(part).collect()),
            Item::System(value) => ("user", text(value).into_iter().collect()),
            Item::Assistant(value) => ("assistant", text(value).into_iter().collect()),
            Item::ToolCall(call) => {
                let body = Body::ToolUse {
                    id: &call.id,
                    name: &call.name,
                    input: input(&call.arguments, call.custom)?,
                };
                ("assistant", vec![body.into()])
            }
            Item::ToolResult(result) if !answered.insert(&result.id) => {
                ("user", further(&mut messages, result))
            }
            Item::ToolResult(result) => {
                let body = Body::ToolResult {
                    tool_use_id: &result.id,
                    content: result.parts.iter().filter_map(part).collect(),
                    is_error: result.is_error,
                };
                ("user", vec![body.into()])
            }
        };
        if content.is_empty() {
            continue;
        }
        match messages.last_mut() {
            Some(last) if last.role == role => last.content.extend(content),
            Some(_) | None => messages.push(Message { role, content }),
        }
    }
    // Results have to open the message that answers the calls.
    // https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls
    for message in &mut messages {
        message
            .content
            .sort_by_key(|block| !matches!(block.body, Body::ToolResult { .. }));
    }
    Ok(messages)
}

// A tool input has to be an object; whatever else a model wrote is kept inside one.
fn input(arguments: &str, custom: bool) -> serde_json::Result<Box<RawValue>> {
    if !custom {
        if arguments.is_empty() {
            return to_raw_value(&json!({}));
        }
        if arguments.trim_start().starts_with('{')
            && let Ok(raw) = serde_json::from_str::<Box<RawValue>>(arguments)
        {
            return Ok(raw);
        }
    }
    to_raw_value(&json!({ "input": arguments }))
}

fn part(part: &Part) -> Option<Block<'_>> {
    let body = match part {
        Part::Text(value) => return text(value),
        Part::Image(media) => Body::Image {
            source: source(media),
        },
        Part::Document { media, title } => Body::Document {
            source: source(media),
            title: title.as_deref(),
        },
    };
    Some(body.into())
}

fn source(media: &Media) -> Source<'_> {
    match media {
        Media::Base64 { media_type, data } => Source::Base64 { media_type, data },
        Media::Url(url) => Source::Url { url },
    }
}

#[derive(serde::Serialize)]
struct Answer<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    role: &'static str,
    model: &'a str,
    content: Vec<Box<RawValue>>,
    stop_reason: &'static str,
    stop_sequence: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_details: Option<Value>,
    usage: Value,
}

pub(super) fn usage(usage: ir::Usage, searches: usize) -> Value {
    let mut value = json!({
        "input_tokens": usage.input_uncached,
        "cache_creation_input_tokens": usage.cache_write,
        "cache_read_input_tokens": usage.cache_read,
        "output_tokens": usage.output,
    });
    if let Some(map) = value.as_object_mut()
        && searches > 0
    {
        let hosted = json!({ "web_search_requests": searches });
        map.insert("server_tool_use".to_owned(), hosted);
    }
    value
}

// https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool
pub(super) fn search_id(answer: &str) -> String {
    call_id(format!("srvtoolu_{answer}"))
}

pub(super) fn search_result(id: &str, searched: &Searched) -> Value {
    let pages: Vec<Value> = searched
        .pages
        .iter()
        .map(|page| {
            json!({ "type": "web_search_result", "title": page.title, "url": page.url,
                "encrypted_content": "", "page_age": null })
        })
        .collect();
    json!({ "type": "web_search_tool_result", "tool_use_id": id, "content": pages })
}

pub(crate) fn response(response: &Response) -> serde_json::Result<Bytes> {
    let mut content = Vec::new();
    let mut searches = 0;
    for item in &response.output {
        match item {
            Output::Text(value) => content.push(to_raw_value(&Body::Text { text: value })?),
            Output::ToolCall(call) => content.push(to_raw_value(&Body::ToolUse {
                id: &call.id,
                name: &call.name,
                input: input(&call.arguments, call.custom)?,
            })?),
            Output::Searched(searched) => {
                searches = searched.queries.len();
                let id = search_id(&response.id);
                content.push(to_raw_value(&json!({ "type": "server_tool_use", "id": id,
                    "name": "web_search", "input": { "query": searched.query() } }))?);
                content.push(to_raw_value(&search_result(&id, searched))?);
            }
        }
    }
    serde_json::to_vec(&Answer {
        id: &response.id,
        kind: "message",
        role: "assistant",
        model: &response.model,
        content,
        stop_reason: stop_reason_name(&response.stop),
        stop_sequence: None,
        stop_details: stop_details(&response.stop),
        usage: usage(response.usage, searches),
    })
    .map(Bytes::from)
}
