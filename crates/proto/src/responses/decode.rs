use serde::Deserialize;
use serde_json::value::RawValue;

use super::types::{Action, Annotation, Answer, AnswerItem, Error};
use crate::error::{DecodeError, ErrorBody, ErrorKind};
use crate::fields::{Content, Dropped, Fields};
use crate::ir::{
    Decoded, Format, Input, Item, Media, Output, Page, Part, Response, Search, Searched,
    StopReason, TOOL_SEARCH, Tool, ToolCall, ToolChoice, ToolResult, call_id,
};

pub(crate) fn request(body: &str) -> Result<Decoded, DecodeError> {
    let mut out = Decoded::default();
    let mut top = Fields::new(body, "")?;
    top.ignore(&[
        "store",
        "include",
        "metadata",
        "client_metadata",
        "stream_options",
    ]);
    // These name content the server holds, which no other account can read.
    // https://platform.openai.com/docs/api-reference/responses/create
    for key in ["previous_response_id", "conversation", "prompt"] {
        if top.take::<&RawValue>(key)?.is_some() {
            return Err(DecodeError::unsupported(format!("`{key}`")));
        }
    }
    out.request.model = top.need("model")?;
    out.request.max_output_tokens = top.take("max_output_tokens")?;
    out.request.temperature = top.take("temperature")?;
    out.request.top_p = top.take("top_p")?;
    out.request.stream = top.take("stream")?.unwrap_or(false);
    out.request.parallel_tool_calls = top.take("parallel_tool_calls")?;
    out.request.cache_key = top.take("prompt_cache_key")?;
    out.request
        .system
        .extend(top.take::<String>("instructions")?);
    for raw in top.take::<Vec<&RawValue>>("tools")?.unwrap_or_default() {
        tool(raw, None, &mut out)?;
    }
    if let Some(raw) = top.take::<&RawValue>("tool_choice")? {
        tool_choice(raw, &mut out);
    }
    if let Some(raw) = top.take::<&RawValue>("reasoning")? {
        let mut reasoning = Fields::new(raw.get(), "reasoning.")?;
        reasoning.ignore(&["summary", "generate_summary", "context"]);
        out.request.effort = reasoning.take("effort")?;
        reasoning.finish(&mut out.dropped);
    }
    if let Some(raw) = top.take::<&RawValue>("text")? {
        text_config(raw, &mut out)?;
    }
    match Content::of(top.need("input")?)? {
        Content::Text(text) => out.request.items.push(Item::User(vec![Part::Text(text)])),
        Content::List(raws) => {
            for raw in raws {
                item(raw, &mut out)?;
            }
        }
    }
    top.finish(&mut out.dropped);
    out.request.lift_leading_system();
    Ok(out)
}

fn text_config(raw: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut text = Fields::new(raw.get(), "text.")?;
    if let Some(raw) = text.take::<&RawValue>("format")? {
        let mut format = Fields::new(raw.get(), "text.format.")?;
        match format.kind()?.as_str() {
            "text" => {}
            "json_schema" => {
                format.ignore(&["description"]);
                out.request.format = Some(Format {
                    name: format.take("name")?,
                    schema: format.need("schema")?,
                    strict: format.take("strict")?,
                });
            }
            other => return Err(DecodeError::unsupported(format!("output format `{other}`"))),
        }
        format.finish(&mut out.dropped);
    }
    text.finish(&mut out.dropped);
    Ok(())
}

fn tool(raw: &RawValue, space: Option<&str>, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut tool = Fields::new(raw.get(), "tools.")?;
    tool.ignore(&["defer_loading"]);
    let input = match tool.kind()?.as_str() {
        "function" => Input::Json {
            schema: tool.take("parameters")?,
            strict: tool.take("strict")?.unwrap_or(false),
        },
        "custom" => Input::Text {
            format: tool.take("format")?,
        },
        "namespace" if space.is_none() => {
            let name: String = tool.need("name")?;
            for raw in tool.need::<Vec<&RawValue>>("tools")? {
                self::tool(raw, Some(&name), out)?;
            }
            tool.ignore(&["description"]);
            tool.finish(&mut out.dropped);
            return Ok(());
        }
        TOOL_SEARCH if space.is_none() => return tool_search(tool, out),
        // These run at OpenAI.
        // https://platform.openai.com/docs/guides/tools
        "web_search" | "web_search_2025_08_26" | "web_search_preview" => {
            out.request.search = Some(Search::OpenAi(raw.to_owned()));
            return Ok(());
        }
        kind @ ("file_search" | "code_interpreter" | "image_generation" | "mcp") => {
            out.hosted.push(kind.to_owned());
            return Ok(());
        }
        other => return Err(DecodeError::unsupported(format!("tool type `{other}`"))),
    };
    let mut name: String = tool.need("name")?;
    if let Some(space) = space {
        name = join(space, &name, out);
    }
    let description = tool.take("description")?;
    tool.finish(&mut out.dropped);
    out.request.declare(Tool {
        name,
        description,
        input,
    });
    Ok(())
}

// Run at OpenAI it only finds tools that are declared, and those are all offered from the start.
fn tool_search(mut tool: Fields<'_>, out: &mut Decoded) -> Result<(), DecodeError> {
    if tool.take::<String>("execution")?.as_deref() != Some("client") {
        out.dropped.insert(format!("tools.{TOOL_SEARCH}"));
        return Ok(());
    }
    out.searches_tools = true;
    out.request.declare(Tool {
        name: TOOL_SEARCH.to_owned(),
        description: tool.take("description")?,
        input: Input::Json {
            schema: tool.take("parameters")?,
            strict: false,
        },
    });
    tool.finish(&mut out.dropped);
    Ok(())
}

fn found_tools(raws: &[&RawValue], out: &mut Decoded) -> Result<Vec<Part>, DecodeError> {
    let mut parts = Vec::with_capacity(raws.len());
    for raw in raws {
        let name: String = Fields::new(raw.get(), "tools.")?.need("name")?;
        parts.push(Part::Text(format!("Now available: {name}")));
        tool(raw, None, out)?;
    }
    if parts.is_empty() {
        parts.push(Part::Text("No tool was found.".to_owned()));
    }
    Ok(parts)
}

fn join(space: &str, name: &str, out: &mut Decoded) -> String {
    // Codex's default namespace; its tools are known by their bare names.
    // https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/spec.rs
    let joined = if space == "functions" {
        name.to_owned()
    } else {
        format!("{space}__{name}")
    };
    out.namespaces
        .insert(joined.clone(), (space.to_owned(), name.to_owned()));
    joined
}

fn tool_choice(raw: &RawValue, out: &mut Decoded) {
    #[derive(Deserialize)]
    struct Named {
        name: String,
    }
    out.request.tool_choice = match raw.get() {
        r#""auto""# => Some(ToolChoice::Auto),
        r#""none""# => Some(ToolChoice::None),
        r#""required""# => Some(ToolChoice::Required),
        other => serde_json::from_str::<Named>(other)
            .ok()
            .map(|choice| ToolChoice::Named(choice.name)),
    };
    if out.request.tool_choice.is_none() {
        out.dropped.insert("tool_choice".to_owned());
    }
}

fn item(raw: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut item = Fields::new(raw.get(), "input.")?;
    item.ignore(&["id", "status"]);
    let kind = item.kind()?;
    match kind.as_str() {
        "" | "message" => message(&mut item, out)?,
        "reasoning" => {
            out.reasoning = true;
            return Ok(());
        }
        "function_call" | "custom_tool_call" => {
            let custom = kind == "custom_tool_call";
            let id = item.need("call_id")?;
            let mut name: String = item.need("name")?;
            if let Some(space) = item.take::<String>("namespace")? {
                name = join(&space, &name, out);
            }
            let arguments = item.need(if custom { "input" } else { "arguments" })?;
            out.request.items.push(Item::ToolCall(ToolCall {
                id,
                name,
                arguments,
                custom,
            }));
        }
        "function_call_output" | "custom_tool_call_output" => {
            let mut parts = content(item.need("output")?, &mut out.dropped)?;
            if let Some(id) = item.take("call_id")? {
                out.request.items.push(Item::ToolResult(ToolResult {
                    id,
                    parts,
                    is_error: false,
                    custom: kind == "custom_tool_call_output",
                }));
            } else {
                // Codex brings goals and what an editor shows as results of calls never made.
                // https://github.com/openai/codex/blob/main/codex-rs/core/src/context/world_state/additional_context.rs
                let name: String = item.need("name")?;
                let name = match item.take::<String>("namespace")? {
                    Some(space) => format!("{space}.{name}"),
                    None => name,
                };
                parts.insert(0, Part::Text(format!("Output of {name}:")));
                out.request.items.push(Item::User(parts));
            }
        }
        "tool_search_call" => {
            item.ignore(&["execution"]);
            let arguments: &RawValue = item.need("arguments")?;
            out.request.items.push(Item::ToolCall(ToolCall {
                id: item.need("call_id")?,
                name: TOOL_SEARCH.to_owned(),
                arguments: arguments.get().to_owned(),
                custom: false,
            }));
        }
        "tool_search_output" => {
            item.ignore(&["execution"]);
            let result = ToolResult {
                id: item.need("call_id")?,
                parts: found_tools(&item.need::<Vec<&RawValue>>("tools")?, out)?,
                is_error: false,
                custom: false,
            };
            out.request.items.push(Item::ToolResult(result));
        }
        // The text names who wrote it and to whom.
        // https://github.com/openai/codex/blob/main/codex-rs/core/src/session_prefix.rs
        "agent_message" => {
            item.ignore(&["author", "recipient"]);
            let parts = content(item.need("content")?, &mut out.dropped)?;
            out.request.items.push(Item::User(parts));
        }
        "additional_tools" => {
            item.ignore(&["role"]);
            for raw in item.need::<Vec<&RawValue>>("tools")? {
                tool(raw, None, out)?;
            }
        }
        // A search OpenAI ran; its findings are in the answer that follows it.
        "web_search_call" => {
            let what = item.take::<Action>("action")?.and_then(words);
            out.request.items.push(Item::Assistant(match what {
                Some(what) => format!("(searched the web: {what})"),
                None => "(searched the web)".to_owned(),
            }));
        }
        other => return Err(DecodeError::unsupported(format!("input item `{other}`"))),
    }
    item.finish(&mut out.dropped);
    Ok(())
}

fn message(item: &mut Fields<'_>, out: &mut Decoded) -> Result<(), DecodeError> {
    let role: String = item.need("role")?;
    let parts = content(item.need("content")?, &mut out.dropped)?;
    if role == "user" {
        out.request.items.push(Item::User(parts));
        return Ok(());
    }
    let wrap = match role.as_str() {
        "assistant" => Item::Assistant,
        "developer" | "system" => Item::System,
        other => return Err(DecodeError::unsupported(format!("role `{other}`"))),
    };
    for part in parts {
        let Part::Text(text) = part else {
            return Err(DecodeError::unsupported(format!(
                "media in a {role} message"
            )));
        };
        out.request.items.push(wrap(text));
    }
    Ok(())
}

fn content(raw: &RawValue, dropped: &mut Dropped) -> Result<Vec<Part>, DecodeError> {
    let raws = match Content::of(raw)? {
        Content::Text(text) => return Ok(vec![Part::Text(text)]),
        Content::List(raws) => raws,
    };
    let mut parts = Vec::with_capacity(raws.len());
    for raw in raws {
        let mut part = Fields::new(raw.get(), "content.")?;
        part.ignore(&["annotations", "logprobs", "detail"]);
        parts.push(match part.kind()?.as_str() {
            "input_text" | "output_text" | "text" => Part::Text(part.need("text")?),
            "refusal" => Part::Text(part.need("refusal")?),
            "input_image" => Part::Image(media(&part.need::<String>("image_url")?)?),
            "input_file" => {
                let url: Option<String> = match part.take("file_data")? {
                    Some(data) => Some(data),
                    None => part.take("file_url")?,
                };
                let url =
                    url.ok_or_else(|| DecodeError::unsupported("a file held by the vendor"))?;
                Part::Document {
                    media: media(&url)?,
                    title: part.take("filename")?,
                }
            }
            "encrypted_content" => {
                return Err(DecodeError::unsupported("a message that OpenAI sealed"));
            }
            other => return Err(DecodeError::unsupported(format!("content part `{other}`"))),
        });
        part.finish(dropped);
    }
    Ok(parts)
}

fn media(url: &str) -> Result<Media, DecodeError> {
    if let Some(rest) = url.strip_prefix("data:")
        && let Some((media_type, data)) = rest.split_once(";base64,")
    {
        return Ok(Media::Base64 {
            media_type: media_type.to_owned(),
            data: data.to_owned(),
        });
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        return Ok(Media::Url(url.to_owned()));
    }
    Err(DecodeError::unsupported(
        "a media url that is neither data nor http",
    ))
}

pub(crate) fn response(body: &[u8]) -> Result<Response, DecodeError> {
    let answer: Answer = serde_json::from_slice(body)?;
    if answer.status.as_deref() == Some("failed") {
        return Err(DecodeError::unsupported("a failed answer"));
    }
    let mut output = Vec::new();
    let mut refused = false;
    let mut called = false;
    let mut searched = Searched::default();
    for item in answer.output {
        match item.kind.as_str() {
            "message" => {
                for part in item.content.unwrap_or_default() {
                    refused |= part.refusal.is_some();
                    cite(&mut searched, part.annotations);
                    output.extend(part.text.or(part.refusal).map(Output::Text));
                }
            }
            "function_call" | "custom_tool_call" => {
                called = true;
                output.push(Output::ToolCall(tool_call(item)));
            }
            "web_search_call" => searched.queries.extend(item.action.and_then(query)),
            "reasoning" => {}
            other => return Err(DecodeError::unsupported(format!("answer item `{other}`"))),
        }
    }
    if !searched.queries.is_empty() {
        output.push(Output::Searched(searched));
    }
    let incomplete = (answer.status.as_deref() == Some("incomplete")).then(|| {
        answer
            .incomplete_details
            .and_then(|details| details.reason)
            .unwrap_or_default()
    });
    Ok(Response {
        id: answer.id,
        model: answer.model,
        output,
        stop: stop(incomplete, refused, called),
        usage: answer.usage.map_or_default(Into::into),
    })
}

fn words(action: Action) -> Option<String> {
    let queries = action.queries.filter(|queries| !queries.is_empty());
    queries
        .map(|queries| queries.join(", "))
        .or(action.query)
        .or(action.url)
}

// Opening a page or looking through it belongs to the search before it.
// https://developers.openai.com/api/docs/guides/tools-web-search
pub(super) fn query(action: Action) -> Option<String> {
    (action.kind == "search").then(|| words(action).unwrap_or_default())
}

pub(super) fn cite(searched: &mut Searched, annotations: Option<Vec<Annotation>>) {
    for annotation in annotations.unwrap_or_default() {
        if let Some(url) = annotation.url
            && searched.pages.iter().all(|page| page.url != url)
        {
            let title = annotation.title.unwrap_or_else(|| url.clone());
            searched.pages.push(Page { url, title });
        }
    }
}

pub(super) fn tool_call(item: AnswerItem) -> ToolCall {
    let custom = item.kind == "custom_tool_call";
    ToolCall {
        id: call_id(item.call_id),
        name: item.name,
        arguments: if custom { item.input } else { item.arguments },
        custom,
    }
}

// `incomplete` holds the reason when the answer is one.
pub(super) fn stop(incomplete: Option<String>, refused: bool, called: bool) -> StopReason {
    match incomplete {
        Some(reason) if reason == "content_filter" => StopReason::ContentFilter,
        Some(_) => StopReason::MaxTokens,
        None if refused => StopReason::Refusal(None),
        None if called => StopReason::ToolUse,
        None => StopReason::EndTurn,
    }
}

pub(super) fn error_body(error: Option<Error>) -> ErrorBody {
    let (code, message) = error.map_or((None, None), |error| (error.code, error.message));
    let message = message.unwrap_or_else(|| "upstream error".to_owned());
    let (status, kind) = match code.as_deref() {
        Some("rate_limit_exceeded") => (429, ErrorKind::RateLimit),
        Some("usage_limit_reached" | "insufficient_quota") => (429, ErrorKind::UsageLimit),
        Some("server_is_overloaded" | "slow_down") => (503, ErrorKind::Overloaded),
        // Claude Code compacts the conversation when the message opens with these words.
        // https://platform.claude.com/docs/en/api/errors
        Some("context_length_exceeded") => {
            return ErrorBody::new(
                400,
                ErrorKind::TooLong,
                format!("prompt is too long: {message}"),
            );
        }
        Some("invalid_prompt" | "invalid_request_error") => (400, ErrorKind::InvalidRequest),
        Some(_) | None => (500, ErrorKind::Server),
    };
    ErrorBody::new(status, kind, message)
}
