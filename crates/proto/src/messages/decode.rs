use serde::Deserialize;
use serde_json::value::RawValue;

use super::types::{Answer, stop_reason};
use crate::error::DecodeError;
use crate::fields::{Content, Dropped, Fields};
use crate::ir::{
    Decoded, Format, Input, Item, Media, Output, Part, Response, Search, Tool, ToolCall,
    ToolChoice, ToolResult, call_id,
};

pub(crate) fn request(body: &str) -> Result<Decoded, DecodeError> {
    let mut out = Decoded::default();
    let mut top = Fields::new(body, "")?;
    top.ignore(&["metadata", "cache_control"]);
    out.request.model = top.need("model")?;
    out.request.max_output_tokens = top.take("max_tokens")?;
    out.request.temperature = top.take("temperature")?;
    out.request.top_p = top.take("top_p")?;
    out.request.stop = top.take("stop_sequences")?.unwrap_or_default();
    out.request.stream = top.take("stream")?.unwrap_or(false);
    if let Some(raw) = top.take::<&RawValue>("system")? {
        for part in parts(raw, &mut out.dropped)? {
            let Part::Text(text) = part else {
                return Err(DecodeError::unsupported("media in the system prompt"));
            };
            // Claude Code's billing line is for Anthropic alone, and changes under a warm cache.
            // https://code.claude.com/docs/en/env-vars (CLAUDE_CODE_ATTRIBUTION_HEADER)
            if !text.starts_with("x-anthropic-billing-header:") {
                out.request.system.push(text);
            }
        }
    }
    for raw in top.take::<Vec<&RawValue>>("tools")?.unwrap_or_default() {
        tool(raw, &mut out)?;
    }
    if let Some(raw) = top.take::<&RawValue>("tool_choice")? {
        tool_choice(raw, &mut out)?;
    }
    if let Some(raw) = top.take::<&RawValue>("thinking")? {
        out.request.thinking = serde_json::from_str(raw.get()).ok();
        if out.request.thinking.is_none() {
            out.dropped.insert("thinking".to_owned());
        }
    }
    if let Some(raw) = top.take::<&RawValue>("output_config")? {
        output_config(raw, &mut out)?;
    }
    messages(&top.need::<Vec<&RawValue>>("messages")?, &mut out)?;
    top.finish(&mut out.dropped);
    out.request.lift_leading_system();
    Ok(out)
}

fn output_config(raw: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut config = Fields::new(raw.get(), "output_config.")?;
    if let Some(effort) = config.take("effort")? {
        out.request.effort = Some(effort);
    }
    if let Some(raw) = config.take::<&RawValue>("format")? {
        let mut format = Fields::new(raw.get(), "output_config.format.")?;
        let kind = format.kind()?;
        if kind != "json_schema" {
            return Err(DecodeError::unsupported(format!("output format `{kind}`")));
        }
        out.request.format = Some(Format {
            name: None,
            schema: format.need("schema")?,
            strict: None,
        });
        format.finish(&mut out.dropped);
    }
    config.finish(&mut out.dropped);
    Ok(())
}

fn messages(raws: &[&RawValue], out: &mut Decoded) -> Result<(), DecodeError> {
    let mut messages = Vec::with_capacity(raws.len());
    for raw in raws {
        let mut message = Fields::new(raw.get(), "messages.")?;
        let role: String = message.need("role")?;
        messages.push((role, message));
    }
    let last_user = messages.iter().rposition(|(role, _)| role == "user");
    for (at, (role, mut message)) in messages.into_iter().enumerate() {
        if let Some(raw) = message.take::<&RawValue>("output_config")? {
            output_config(raw, out)?;
        }
        // A turn-scoped message is read only while no user message follows it.
        // https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages
        let cleared = message.take::<String>("clear_at")?.as_deref() == Some("next_user_message")
            && last_user.is_some_and(|last| at < last);
        let content = message.take::<&RawValue>("content")?;
        message.finish(&mut out.dropped);
        let Some(content) = content.filter(|_| !cleared) else {
            continue;
        };
        match role.as_str() {
            "user" => user(content, out)?,
            "assistant" => assistant(content, out)?,
            "system" => system(content, out)?,
            other => return Err(DecodeError::unsupported(format!("role `{other}`"))),
        }
    }
    Ok(())
}

// Each block with its type and the fields still to read.
fn blocks<'a>(
    raw: &'a RawValue,
    mut each: impl FnMut(&str, Fields<'a>) -> Result<(), DecodeError>,
    text: impl FnOnce(String),
) -> Result<(), DecodeError> {
    match Content::of(raw)? {
        Content::Text(value) => text(value),
        Content::List(raws) => {
            for raw in raws {
                let mut block = Fields::new(raw.get(), "content.")?;
                block.ignore(&["cache_control", "citations"]);
                let kind = block.kind()?;
                each(&kind, block)?;
            }
        }
    }
    Ok(())
}

fn user(content: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut parts = Vec::new();
    let mut whole = None;
    blocks(
        content,
        |kind, mut block| {
            if kind == "tool_result" {
                if !parts.is_empty() {
                    out.request
                        .items
                        .push(Item::User(std::mem::take(&mut parts)));
                }
                let result = ToolResult {
                    id: block.need("tool_use_id")?,
                    is_error: block.take("is_error")?.unwrap_or(false),
                    parts: match block.take::<&RawValue>("content")? {
                        Some(raw) => self::parts(raw, &mut out.dropped)?,
                        None => Vec::new(),
                    },
                    custom: false,
                };
                out.request.items.push(Item::ToolResult(result));
                block.finish(&mut out.dropped);
            } else {
                parts.push(part(kind, block, &mut out.dropped)?);
            }
            Ok(())
        },
        |text| whole = Some(text),
    )?;
    parts.extend(whole.map(Part::Text));
    if !parts.is_empty() {
        out.request.items.push(Item::User(parts));
    }
    Ok(())
}

fn assistant(content: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut whole = None;
    blocks(
        content,
        |kind, mut block| {
            match kind {
                "text" => out.request.items.push(Item::Assistant(block.need("text")?)),
                "tool_use" => {
                    let input: &RawValue = block.need("input")?;
                    out.request.items.push(Item::ToolCall(ToolCall {
                        id: block.need("id")?,
                        name: block.need("name")?,
                        arguments: input.get().to_owned(),
                        custom: false,
                    }));
                }
                "thinking" | "redacted_thinking" => {
                    out.reasoning = true;
                    return Ok(());
                }
                "advisor_tool_result" => return advice(&mut block, out),
                "web_search_tool_result" => return found(&mut block, out),
                "server_tool_use" => return hosted_call(&mut block, out),
                other => {
                    return Err(DecodeError::unsupported(format!(
                        "assistant block `{other}`"
                    )));
                }
            }
            block.finish(&mut out.dropped);
            Ok(())
        },
        |text| whole = Some(text),
    )?;
    out.request.items.extend(whole.map(Item::Assistant));
    Ok(())
}

fn hosted_call(block: &mut Fields<'_>, out: &mut Decoded) -> Result<(), DecodeError> {
    #[derive(Deserialize)]
    struct Asked {
        query: String,
    }
    match block.need::<String>("name")?.as_str() {
        "advisor" => {
            out.dropped.insert("content.server_tool_use".to_owned());
        }
        "web_search" => {
            let asked: Asked = block.need("input")?;
            let item = Item::Assistant(format!("(searched the web: {})", asked.query));
            out.request.items.push(item);
        }
        other => return Err(DecodeError::unsupported(format!("a call of `{other}`"))),
    }
    Ok(())
}

// What the pages say is sealed for Anthropic; a search that failed brings no list.
// https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool
fn found(block: &mut Fields<'_>, out: &mut Decoded) -> Result<(), DecodeError> {
    #[derive(Deserialize)]
    struct Found {
        url: String,
        title: String,
    }
    let content: &RawValue = block.need("content")?;
    let text = if content.get().starts_with('[') {
        let pages: Vec<Found> = serde_json::from_str(content.get())?;
        let pages: Vec<String> = pages
            .iter()
            .map(|page| format!("{} {}", page.title, page.url))
            .collect();
        out.dropped.insert("content.encrypted_content".to_owned());
        format!("(found: {})", pages.join(", "))
    } else {
        "(the search failed)".to_owned()
    };
    out.request.items.push(Item::Assistant(text));
    Ok(())
}

// Some advisors seal their advice, and only Anthropic can open it.
// https://platform.claude.com/docs/en/agents-and-tools/tool-use/advisor-tool
fn advice(block: &mut Fields<'_>, out: &mut Decoded) -> Result<(), DecodeError> {
    #[derive(Deserialize)]
    struct Advice {
        text: Option<String>,
    }
    let advice: Advice = block.need("content")?;
    if let Some(text) = advice.text {
        let item = Item::Assistant(format!("(asked an advisor: {text})"));
        out.request.items.push(item);
    } else {
        out.dropped.insert("content.advisor_tool_result".to_owned());
    }
    Ok(())
}

fn system(content: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut whole = None;
    blocks(
        content,
        |kind, mut block| {
            let text = match kind {
                "text" => block.need("text")?,
                "tool_addition" | "tool_removal" => tool_change(kind, &mut block, out)?,
                other => return Err(DecodeError::unsupported(format!("system block `{other}`"))),
            };
            out.request.items.push(Item::System(text));
            block.finish(&mut out.dropped);
            Ok(())
        },
        |text| whole = Some(text),
    )?;
    out.request.items.extend(whole.map(Item::System));
    Ok(())
}

// Every declared tool is offered from the start, so a change is only worth saying.
// https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages
fn tool_change(
    kind: &str,
    block: &mut Fields<'_>,
    out: &mut Decoded,
) -> Result<String, DecodeError> {
    let raw: &RawValue = block.need("tool")?;
    let mut target = Fields::new(raw.get(), "content.tool.")?;
    let name: String = match target.kind()?.as_str() {
        "tool_reference" => target.need("name")?,
        "tool_definition" => {
            let definition: &RawValue = target.need("definition")?;
            tool(definition, out)?;
            Fields::new(definition.get(), "")?.need("name")?
        }
        other => return Err(DecodeError::unsupported(format!("tool change `{other}`"))),
    };
    Ok(if kind == "tool_addition" {
        available(&name)
    } else {
        format!("The tool {name} is no longer available.")
    })
}

fn available(name: &str) -> String {
    format!("The tool {name} is now available.")
}

fn parts(raw: &RawValue, dropped: &mut Dropped) -> Result<Vec<Part>, DecodeError> {
    let mut parts = Vec::new();
    let mut whole = None;
    blocks(
        raw,
        |kind, mut block| {
            parts.push(if kind == "tool_reference" {
                let text = available(&block.need::<String>("tool_name")?);
                block.finish(dropped);
                Part::Text(text)
            } else {
                part(kind, block, dropped)?
            });
            Ok(())
        },
        |text| whole = Some(text),
    )?;
    parts.extend(whole.map(Part::Text));
    Ok(parts)
}

#[derive(Deserialize)]
struct Source {
    #[serde(rename = "type")]
    kind: String,
    media_type: Option<String>,
    data: Option<String>,
    url: Option<String>,
}

fn part(kind: &str, mut block: Fields<'_>, dropped: &mut Dropped) -> Result<Part, DecodeError> {
    let part = match kind {
        "text" => Part::Text(block.need("text")?),
        "image" | "document" => {
            let source: Source = block.need("source")?;
            let media = match (
                source.kind.as_str(),
                source.media_type,
                source.data,
                source.url,
            ) {
                ("base64", Some(media_type), Some(data), _) => Media::Base64 { media_type, data },
                ("url", _, _, Some(url)) => Media::Url(url),
                ("text", _, Some(data), _) if kind == "document" => {
                    let title = block.take::<String>("title")?;
                    block.finish(dropped);
                    return Ok(Part::Text(match title {
                        Some(title) => format!("{title}\n\n{data}"),
                        None => data,
                    }));
                }
                (other, ..) => {
                    return Err(DecodeError::unsupported(format!("{kind} source `{other}`")));
                }
            };
            if kind == "image" {
                Part::Image(media)
            } else {
                Part::Document {
                    media,
                    title: block.take("title")?,
                }
            }
        }
        other => return Err(DecodeError::unsupported(format!("content block `{other}`"))),
    };
    block.finish(dropped);
    Ok(part)
}

fn tool(raw: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut tool = Fields::new(raw.get(), "tools.")?;
    tool.ignore(&["cache_control", "defer_loading"]);
    let kind = tool.kind()?;
    if !kind.is_empty() && kind != "custom" {
        return hosted(&kind, tool, out);
    }
    // Anthropic lets a strict schema leave properties optional, which OpenAI refuses.
    // https://developers.openai.com/api/docs/guides/function-calling
    if tool.take("strict")? == Some(true) {
        out.dropped.insert("tools.strict".to_owned());
    }
    let declared = Tool {
        name: tool.need("name")?,
        description: tool.take("description")?,
        input: Input::Json {
            schema: Some(tool.need("input_schema")?),
            strict: false,
        },
    };
    tool.finish(&mut out.dropped);
    out.request.declare(declared);
    Ok(())
}

// These run at Anthropic; the other tools Anthropic defines run in the agent.
// https://platform.claude.com/docs/en/agents-and-tools/tool-use/server-tools
fn hosted(kind: &str, mut tool: Fields<'_>, out: &mut Decoded) -> Result<(), DecodeError> {
    let is = |names: &[&str]| names.iter().any(|name| kind.starts_with(name));
    if is(&["web_search"]) {
        tool.ignore(&["name"]);
        out.request.search = Some(Search::Anthropic {
            allowed_domains: tool.take("allowed_domains")?,
            blocked_domains: tool.take("blocked_domains")?,
            user_location: tool.take("user_location")?,
        });
        tool.finish(&mut out.dropped);
    } else if is(&["web_fetch", "code_execution"]) {
        out.hosted.push(kind.to_owned());
    } else if is(&["tool_search", "advisor"]) {
        out.dropped.insert(format!("tools.{kind}"));
    } else {
        return Err(DecodeError::unsupported(format!("tool type `{kind}`")));
    }
    Ok(())
}

fn tool_choice(raw: &RawValue, out: &mut Decoded) -> Result<(), DecodeError> {
    let mut choice = Fields::new(raw.get(), "tool_choice.")?;
    out.request.tool_choice = match choice.kind()?.as_str() {
        "auto" => Some(ToolChoice::Auto),
        "none" => Some(ToolChoice::None),
        "any" => Some(ToolChoice::Required),
        "tool" => Some(ToolChoice::Named(choice.need("name")?)),
        _ => {
            out.dropped.insert("tool_choice".to_owned());
            None
        }
    };
    out.request.parallel_tool_calls = choice
        .take::<bool>("disable_parallel_tool_use")?
        .map(|disable| !disable);
    choice.finish(&mut out.dropped);
    Ok(())
}

pub(crate) fn response(body: &[u8]) -> Result<Response, DecodeError> {
    let answer: Answer = serde_json::from_slice(body)?;
    let mut output = Vec::new();
    for block in answer.content {
        match block.kind.as_str() {
            "text" => output.push(Output::Text(block.text)),
            "tool_use" => output.push(Output::ToolCall(ToolCall {
                id: call_id(block.id),
                name: block.name,
                arguments: block.input.map_or_default(|input| input.get().to_owned()),
                custom: false,
            })),
            "thinking" | "redacted_thinking" => {}
            other => return Err(DecodeError::unsupported(format!("answer block `{other}`"))),
        }
    }
    let stop = answer
        .stop_reason
        .ok_or_else(|| DecodeError::unsupported("an answer without a stop reason"))?;
    Ok(Response {
        id: answer.id,
        model: answer.model,
        output,
        stop: stop_reason(&stop, answer.stop_details),
        usage: answer.usage.into(),
    })
}
