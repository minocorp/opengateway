use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::value::RawValue;

use super::types::{
    BlockHead, CacheControl, ContextManagementIn, DocumentIn, ImageIn, MediaSourceIn, MessageIn,
    MetadataIn, OutputConfigIn, ResponseIn, ResponseRedactedIn, ResponseTextIn, ResponseThinkingIn,
    ResponseToolUseIn, RoleIn, TextIn, ThinkingIn, ToolChoiceIn, ToolHead, ToolIn, ToolResultIn,
    UsageIn,
};
use crate::codec::{DecodeError, DecodeResult, Decoded, Note};
use crate::envelope;
use crate::ir::{
    Document, Effort, Item, Media, Origin, Part, Reasoning, Request, Response, Role, Speed,
    StopReason, StructuredOutput, Thinking, Tool, ToolCall, ToolChoice, ToolKind, ToolResult,
    Usage,
};
use crate::raw::RawJson;
use crate::reject::Rejection;

const KNOWN_FIELDS: [&str; 16] = [
    "model",
    "messages",
    "system",
    "tools",
    "tool_choice",
    "max_tokens",
    "temperature",
    "top_p",
    "stop_sequences",
    "thinking",
    "output_config",
    "speed",
    "metadata",
    "stream",
    "cache_control",
    "context_management",
];

// Field and block to anthropic-beta pairs, from the Claude Code gateway document and the beta
// list in the Claude Code 2.1.325 binary.
// https://platform.claude.com/docs/en/api/beta-headers
const CONTEXT_MANAGEMENT_BETA: &str = "context-management-2025-06-27";
const MCP_SERVERS_BETA: &str = "mcp-servers-2025-12-04";
const MID_CONVERSATION_TOOL_CHANGES_BETA: &str = "mid-conversation-tool-changes-2026-07-01";
const ADVANCED_TOOL_USE_BETA: &str = "advanced-tool-use-2025-11-20";
const TOOL_SEARCH_BETA: &str = "tool-search-tool-2025-10-19";
const FILES_API_BETA: &str = "files-api-2025-04-14";

fn beta(value: &str) -> Rejection {
    Rejection::BetaHeader(value.to_owned())
}

fn beta_for_field(key: &str) -> Option<&'static str> {
    match key {
        "mcp_servers" => Some(MCP_SERVERS_BETA),
        _ => None,
    }
}

fn parse<T: DeserializeOwned>(text: &str, context: &str) -> Result<T, Rejection> {
    serde_json::from_str(text)
        .map_err(|error| Rejection::unsupported(format!("{context}: {error}")))
}

struct Fields(BTreeMap<String, Box<RawValue>>);

impl Fields {
    fn reject_unknown(&self) -> Result<(), Rejection> {
        if let Some(value) = self.0.keys().find_map(|key| beta_for_field(key)) {
            return Err(beta(value));
        }
        match self
            .0
            .keys()
            .find(|key| !KNOWN_FIELDS.contains(&key.as_str()))
        {
            Some(key) => Err(Rejection::unsupported(format!("unknown field {key}"))),
            None => Ok(()),
        }
    }

    fn take<T: DeserializeOwned>(&mut self, key: &str) -> Result<Option<T>, Rejection> {
        match self.0.remove(key) {
            Some(raw) if raw.get() != "null" => parse(raw.get(), key).map(Some),
            Some(_) | None => Ok(None),
        }
    }

    fn require<T: DeserializeOwned>(&mut self, key: &str) -> Result<T, Rejection> {
        self.take(key)?
            .ok_or_else(|| Rejection::unsupported(format!("missing field {key}")))
    }

    fn take_raw(&mut self, key: &str) -> Option<Box<RawValue>> {
        self.0.remove(key).filter(|raw| raw.get() != "null")
    }

    fn require_in<T: DeserializeOwned>(
        &mut self,
        key: &str,
        context: &str,
    ) -> Result<T, Rejection> {
        match self.0.remove(key) {
            Some(raw) if raw.get() != "null" => parse(raw.get(), context),
            Some(_) | None => Err(Rejection::unsupported(format!(
                "{context}: missing field `{key}`"
            ))),
        }
    }

    fn take_in<T: DeserializeOwned>(
        &mut self,
        key: &str,
        context: &str,
    ) -> Result<Option<T>, Rejection> {
        match self.0.remove(key) {
            Some(raw) if raw.get() != "null" => parse(raw.get(), context).map(Some),
            Some(_) | None => Ok(None),
        }
    }

    fn note_leftovers(&self, notes: &mut Vec<Note>) {
        if self.0.values().any(|raw| raw.get() != "null") {
            notes.push(Note::HistoryMetadataDropped);
        }
    }
}

enum Block {
    Part(Part),
    Reasoning(Reasoning),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}

pub fn decode_request(body: &[u8]) -> Result<Request, Rejection> {
    decode_request_with_notes(body).map(|decoded| decoded.request)
}

pub fn decode_request_with_notes(body: &[u8]) -> DecodeResult {
    let map: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(body)
        .map_err(|error| Rejection::unsupported(format!("invalid json: {error}")))?;
    let mut fields = Fields(map);
    fields.reject_unknown()?;

    let mut notes = Vec::new();
    let cache_control: Option<CacheControl> = fields.take("cache_control")?;
    note_cache(cache_control.as_ref(), &mut notes);
    check_context_management(fields.take("context_management")?, &mut notes)?;

    let model: String = fields.require("model")?;
    let system = decode_system(fields.take("system")?, &mut notes)?;
    let messages: Vec<MessageIn> = fields.require("messages")?;
    let mut items = Vec::new();
    for message in messages {
        items.extend(decode_message(&message, &mut notes)?);
    }
    let tools = fields
        .take::<Vec<Box<RawValue>>>("tools")?
        .unwrap_or_default()
        .iter()
        .map(|raw| decode_tool(raw, &mut notes))
        .collect::<Result<Vec<_>, _>>()?;
    let (tool_choice, parallel_tool_calls) = decode_tool_choice(fields.take("tool_choice")?);
    let (thinking, reasoning_summary) = decode_thinking(fields.take("thinking")?);
    let (effort, structured_output) =
        decode_output_config(fields.take("output_config")?, &mut notes)?;
    let speed = decode_speed(fields.take::<String>("speed")?.as_deref())?;
    // Claude Code fills metadata.user_id with its device, account and session ids. It identifies the
    // client to Anthropic only, so it is not forwarded to other upstreams.
    fields.take::<MetadataIn>("metadata")?;
    let user = None;

    notes.sort_unstable();
    notes.dedup();
    Ok(Decoded {
        request: Request {
            model,
            system,
            items,
            tools,
            tool_choice,
            parallel_tool_calls,
            max_output_tokens: fields.take("max_tokens")?,
            temperature: fields.take("temperature")?,
            top_p: fields.take("top_p")?,
            stop: fields.take("stop_sequences")?.unwrap_or_default(),
            effort,
            thinking,
            reasoning_summary,
            speed,
            structured_output,
            stream: fields.take("stream")?.unwrap_or(false),
            cache_key: None,
            user,
        },
        notes,
    })
}

fn check_context_management(
    config: Option<ContextManagementIn>,
    notes: &mut Vec<Note>,
) -> Result<(), Rejection> {
    let Some(config) = config else {
        return Ok(());
    };
    let all_clear_hints = config.edits.iter().all(|edit| {
        edit.kind.starts_with("clear_thinking_") || edit.kind.starts_with("clear_tool_uses_")
    });
    if !all_clear_hints {
        return Err(beta(CONTEXT_MANAGEMENT_BETA));
    }
    if !config.edits.is_empty() {
        notes.push(Note::ContextManagementDropped);
    }
    Ok(())
}

fn decode_system(
    raw: Option<Box<RawValue>>,
    notes: &mut Vec<Note>,
) -> Result<Vec<Part>, Rejection> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    content_blocks(&raw, false, notes)?
        .into_iter()
        .map(|block| match block {
            Block::Part(part @ Part::Text(_)) => Ok(part),
            Block::Part(Part::Image(_) | Part::Document(_) | Part::Audio(_) | Part::Video(_))
            | Block::Reasoning(_)
            | Block::ToolCall(_)
            | Block::ToolResult(_) => Err(Rejection::unsupported("system block must be text")),
        })
        .collect()
}

fn decode_message(message: &MessageIn, notes: &mut Vec<Note>) -> Result<Vec<Item>, Rejection> {
    if message.output_config.is_some() {
        notes.push(Note::PerTurnControlDropped);
    }
    let assistant = matches!(message.role, RoleIn::Assistant);
    let blocks = content_blocks(&message.content, assistant, notes)?;
    match message.role {
        RoleIn::User => user_items(blocks),
        RoleIn::Assistant => assistant_items(blocks),
        RoleIn::System => system_items(blocks),
    }
}

fn flush(items: &mut Vec<Item>, parts: &mut Vec<Part>, role: Role) {
    if !parts.is_empty() {
        items.push(Item::Message {
            role,
            parts: std::mem::take(parts),
        });
    }
}

fn user_items(blocks: Vec<Block>) -> Result<Vec<Item>, Rejection> {
    let mut items = Vec::new();
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            Block::Part(part) => parts.push(part),
            Block::ToolResult(result) => {
                flush(&mut items, &mut parts, Role::User);
                items.push(Item::ToolResult(result));
            }
            Block::Reasoning(_) | Block::ToolCall(_) => {
                return Err(Rejection::unsupported("assistant block in user message"));
            }
        }
    }
    flush(&mut items, &mut parts, Role::User);
    Ok(items)
}

fn assistant_items(blocks: Vec<Block>) -> Result<Vec<Item>, Rejection> {
    let mut items = Vec::new();
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            Block::Part(part @ Part::Text(_)) => parts.push(part),
            Block::Part(Part::Image(_) | Part::Document(_) | Part::Audio(_) | Part::Video(_)) => {
                return Err(Rejection::unsupported("media in assistant message"));
            }
            Block::Reasoning(reasoning) => {
                flush(&mut items, &mut parts, Role::Assistant);
                items.push(Item::Reasoning(reasoning));
            }
            Block::ToolCall(call) => {
                flush(&mut items, &mut parts, Role::Assistant);
                items.push(Item::ToolCall(call));
            }
            Block::ToolResult(_) => {
                return Err(Rejection::unsupported("tool_result in assistant message"));
            }
        }
    }
    flush(&mut items, &mut parts, Role::Assistant);
    Ok(items)
}

fn system_items(blocks: Vec<Block>) -> Result<Vec<Item>, Rejection> {
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            Block::Part(part @ Part::Text(_)) => parts.push(part),
            Block::Part(Part::Image(_) | Part::Document(_) | Part::Audio(_) | Part::Video(_))
            | Block::Reasoning(_)
            | Block::ToolCall(_)
            | Block::ToolResult(_) => {
                return Err(Rejection::unsupported("system message block must be text"));
            }
        }
    }
    Ok(if parts.is_empty() {
        Vec::new()
    } else {
        vec![Item::System { parts }]
    })
}

fn content_blocks(
    raw: &RawValue,
    assistant: bool,
    notes: &mut Vec<Note>,
) -> Result<Vec<Block>, Rejection> {
    if raw.get().trim_start().starts_with('"') {
        let text: String = parse(raw.get(), "content")?;
        return Ok(vec![Block::Part(Part::Text(text))]);
    }
    let raws: Vec<Box<RawValue>> = parse(raw.get(), "content")?;
    let mut blocks = Vec::with_capacity(raws.len());
    for raw in &raws {
        if let Some(block) = parse_block(raw, assistant, notes)? {
            blocks.push(block);
        }
    }
    Ok(blocks)
}

fn note_cache(cache_control: Option<&CacheControl>, notes: &mut Vec<Note>) {
    if matches!(cache_control, Some(CacheControl { scope: Some(_), .. })) {
        notes.push(Note::CacheScopeDropped);
    }
}

fn media(source: MediaSourceIn) -> Result<Media, Rejection> {
    match source {
        MediaSourceIn::Base64 { media_type, data } => Ok(Media::Base64 { media_type, data }),
        MediaSourceIn::Url { url } => Ok(Media::Url(url)),
        MediaSourceIn::File { .. } => Err(beta(FILES_API_BETA)),
    }
}

fn reasoning_origin(signature: String) -> Origin {
    envelope::open(&signature).unwrap_or(Origin::Anthropic { signature })
}

fn redacted_origin(data: String) -> Origin {
    envelope::open(&data).unwrap_or(Origin::AnthropicRedacted { data })
}

fn is_foreign_assistant_block(kind: &str) -> bool {
    matches!(
        kind,
        "server_tool_use" | "mcp_tool_use" | "compaction" | "container_upload"
    ) || (kind != "tool_result" && kind.ends_with("_tool_result"))
}

// Anthropic attaches `caller: {"type": "direct"}` to normal tool_use blocks in responses; clients
// echo assistant blocks back verbatim on later turns.
// https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling
fn is_direct_caller(raw: &RawValue) -> bool {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DirectCaller {
        #[serde(rename = "type")]
        kind: String,
    }
    serde_json::from_str::<DirectCaller>(raw.get()).is_ok_and(|caller| caller.kind == "direct")
}

fn is_empty_array(raw: &RawValue) -> bool {
    serde_json::from_str::<Vec<IgnoredAny>>(raw.get()).is_ok_and(|items| items.is_empty())
}

fn block_fields(text: &str, context: &str) -> Result<Fields, Rejection> {
    let mut map: BTreeMap<String, Box<RawValue>> = parse(text, context)?;
    map.remove("type");
    Ok(Fields(map))
}

fn parse_block(
    raw: &RawValue,
    assistant: bool,
    notes: &mut Vec<Note>,
) -> Result<Option<Block>, Rejection> {
    let text = raw.get();
    let head: BlockHead = parse(text, "content block")?;
    match head.kind.as_str() {
        "text" if assistant => {
            let mut fields = block_fields(text, "text block")?;
            let value: String = fields.require_in("text", "text block")?;
            let cache_control: Option<CacheControl> =
                fields.take_in("cache_control", "text block")?;
            note_cache(cache_control.as_ref(), notes);
            if let Some(citations) = fields.take_raw("citations")
                && !is_empty_array(&citations)
            {
                notes.push(Note::HistoryMetadataDropped);
            }
            fields.note_leftovers(notes);
            Ok(Some(Block::Part(Part::Text(value))))
        }
        "text" => {
            let block: TextIn = parse(text, "text block")?;
            note_cache(block.cache_control.as_ref(), notes);
            Ok(Some(Block::Part(Part::Text(block.text))))
        }
        "image" => {
            let block: ImageIn = parse(text, "image block")?;
            note_cache(block.cache_control.as_ref(), notes);
            Ok(Some(Block::Part(Part::Image(media(block.source)?))))
        }
        "document" => {
            let block: DocumentIn = parse(text, "document block")?;
            note_cache(block.cache_control.as_ref(), notes);
            Ok(Some(Block::Part(Part::Document(Document {
                media: media(block.source)?,
                title: block.title,
            }))))
        }
        "thinking" => {
            let mut fields = block_fields(text, "thinking block")?;
            let thinking: String = fields.require_in("thinking", "thinking block")?;
            let signature: String = fields.require_in("signature", "thinking block")?;
            fields.note_leftovers(notes);
            Ok(Some(Block::Reasoning(Reasoning {
                text: thinking,
                summary: Vec::new(),
                origin: reasoning_origin(signature),
            })))
        }
        "redacted_thinking" => {
            let mut fields = block_fields(text, "redacted_thinking block")?;
            let data: String = fields.require_in("data", "redacted_thinking block")?;
            fields.note_leftovers(notes);
            Ok(Some(Block::Reasoning(Reasoning {
                text: String::new(),
                summary: Vec::new(),
                origin: redacted_origin(data),
            })))
        }
        "tool_use" => {
            let mut fields = block_fields(text, "tool_use block")?;
            let id: String = fields.require_in("id", "tool_use block")?;
            let name: String = fields.require_in("name", "tool_use block")?;
            let input: RawJson = fields.require_in("input", "tool_use block")?;
            let cache_control: Option<CacheControl> =
                fields.take_in("cache_control", "tool_use block")?;
            note_cache(cache_control.as_ref(), notes);
            if let Some(caller) = fields.take_raw("caller")
                && !is_direct_caller(&caller)
            {
                notes.push(Note::HistoryMetadataDropped);
            }
            fields.note_leftovers(notes);
            Ok(Some(Block::ToolCall(ToolCall {
                id,
                name,
                kind: ToolKind::Function,
                arguments: input.as_str().to_owned(),
            })))
        }
        "tool_result" => {
            let block: ToolResultIn = parse(text, "tool_result block")?;
            note_cache(block.cache_control.as_ref(), notes);
            Ok(Some(Block::ToolResult(ToolResult {
                call_id: block.tool_use_id,
                kind: ToolKind::Function,
                parts: tool_result_parts(block.content.as_deref(), notes)?,
                is_error: block.is_error.unwrap_or(false),
            })))
        }
        kind if assistant && is_foreign_assistant_block(kind) => {
            notes.push(Note::ForeignHistoryDropped);
            Ok(None)
        }
        "tool_changes" => Err(beta(MID_CONVERSATION_TOOL_CHANGES_BETA)),
        "tool_reference" => Err(beta(TOOL_SEARCH_BETA)),
        other => Err(Rejection::unsupported(format!(
            "content block type {other}"
        ))),
    }
}

fn tool_result_parts(
    content: Option<&RawValue>,
    notes: &mut Vec<Note>,
) -> Result<Vec<Part>, Rejection> {
    let Some(raw) = content else {
        return Ok(Vec::new());
    };
    if raw.get().trim_start().starts_with('"') {
        let text: String = parse(raw.get(), "tool_result content")?;
        return Ok(if text.is_empty() {
            Vec::new()
        } else {
            vec![Part::Text(text)]
        });
    }
    content_blocks(raw, false, notes)?
        .into_iter()
        .map(|block| match block {
            Block::Part(part) => Ok(part),
            Block::Reasoning(_) | Block::ToolCall(_) | Block::ToolResult(_) => Err(
                Rejection::unsupported("tool_result content must be text, image or document"),
            ),
        })
        .collect()
}

fn decode_tool(raw: &RawValue, notes: &mut Vec<Note>) -> Result<Tool, Rejection> {
    let head: ToolHead = parse(raw.get(), "tool")?;
    if let Some(kind) = head.kind
        && kind != "custom"
    {
        return Ok(Tool::Hosted { kind });
    }
    let tool: ToolIn = parse(raw.get(), "tool")?;
    if tool.defer_loading.is_some()
        || tool.allowed_callers.is_some()
        || tool.input_examples.is_some()
    {
        return Err(beta(ADVANCED_TOOL_USE_BETA));
    }
    note_cache(tool.cache_control.as_ref(), notes);
    Ok(Tool::Function {
        name: tool.name,
        description: tool.description,
        parameters: tool.input_schema,
        strict: tool.strict,
    })
}

fn decode_tool_choice(choice: Option<ToolChoiceIn>) -> (Option<ToolChoice>, Option<bool>) {
    let Some(choice) = choice else {
        return (None, None);
    };
    let (choice, disable) = match choice {
        ToolChoiceIn::Auto {
            disable_parallel_tool_use,
        } => (ToolChoice::Auto, disable_parallel_tool_use),
        ToolChoiceIn::Any {
            disable_parallel_tool_use,
        } => (ToolChoice::Required, disable_parallel_tool_use),
        ToolChoiceIn::Tool {
            name,
            disable_parallel_tool_use,
        } => (ToolChoice::Named(name), disable_parallel_tool_use),
        ToolChoiceIn::None => (ToolChoice::None, None),
    };
    (Some(choice), disable.map(|disable| !disable))
}

fn decode_thinking(thinking: Option<ThinkingIn>) -> (Option<Thinking>, bool) {
    match thinking {
        None => (None, false),
        Some(ThinkingIn::Adaptive { display }) => (
            Some(Thinking::Adaptive),
            display.as_deref() != Some("omitted"),
        ),
        Some(ThinkingIn::Enabled { budget_tokens, .. }) => {
            (Some(Thinking::Enabled { budget_tokens }), false)
        }
        Some(ThinkingIn::Disabled) => (Some(Thinking::Disabled), false),
    }
}

fn decode_output_config(
    config: Option<OutputConfigIn>,
    notes: &mut Vec<Note>,
) -> Result<(Option<Effort>, Option<StructuredOutput>), Rejection> {
    let Some(config) = config else {
        return Ok((None, None));
    };
    if config.task_budget.is_some() {
        notes.push(Note::TaskBudgetDropped);
    }
    let effort = config
        .effort
        .map(|value| {
            Effort::parse(&value).ok_or_else(|| Rejection::unsupported(format!("effort {value}")))
        })
        .transpose()?;
    let structured_output = config
        .format
        .map(|format| match format.kind.as_str() {
            "json_schema" => Ok(StructuredOutput {
                name: None,
                schema: format.schema,
                strict: None,
            }),
            other => Err(Rejection::unsupported(format!("output format {other}"))),
        })
        .transpose()?;
    Ok((effort, structured_output))
}

fn decode_speed(speed: Option<&str>) -> Result<Option<Speed>, Rejection> {
    match speed {
        None | Some("standard") => Ok(None),
        Some("fast") => Ok(Some(Speed::Fast)),
        Some(other) => Err(Rejection::unsupported(format!("speed {other}"))),
    }
}

pub fn decode_response(body: &[u8]) -> Result<Response, DecodeError> {
    let wire: ResponseIn = serde_json::from_slice(body)?;
    let stop = wire
        .stop_reason
        .as_deref()
        .ok_or_else(|| DecodeError::Event("missing stop_reason".to_owned()))
        .and_then(stop_reason)?;
    let mut output = Vec::new();
    let mut parts = Vec::new();
    for raw in &wire.content {
        match response_block(raw)? {
            ResponseBlock::Text(text) => parts.push(Part::Text(text)),
            ResponseBlock::Item(item) => {
                flush(&mut output, &mut parts, Role::Assistant);
                output.push(item);
            }
        }
    }
    flush(&mut output, &mut parts, Role::Assistant);
    Ok(Response {
        id: wire.id,
        model: wire.model,
        output,
        stop,
        usage: usage(&wire.usage),
    })
}

enum ResponseBlock {
    Text(String),
    Item(Item),
}

fn response_block(raw: &RawValue) -> Result<ResponseBlock, DecodeError> {
    let text = raw.get();
    let head: BlockHead = serde_json::from_str(text)?;
    Ok(match head.kind.as_str() {
        "text" => ResponseBlock::Text(serde_json::from_str::<ResponseTextIn>(text)?.text),
        "thinking" => {
            let block: ResponseThinkingIn = serde_json::from_str(text)?;
            ResponseBlock::Item(Item::Reasoning(Reasoning {
                text: block.thinking,
                summary: Vec::new(),
                origin: reasoning_origin(block.signature.unwrap_or_default()),
            }))
        }
        "redacted_thinking" => {
            let block: ResponseRedactedIn = serde_json::from_str(text)?;
            ResponseBlock::Item(Item::Reasoning(Reasoning {
                text: String::new(),
                summary: Vec::new(),
                origin: redacted_origin(block.data),
            }))
        }
        "tool_use" => {
            let block: ResponseToolUseIn = serde_json::from_str(text)?;
            ResponseBlock::Item(Item::ToolCall(ToolCall {
                id: block.id,
                name: block.name,
                kind: ToolKind::Function,
                arguments: block.input.as_str().to_owned(),
            }))
        }
        other => {
            return Err(DecodeError::Event(format!(
                "unsupported content block {other}"
            )));
        }
    })
}

pub(super) fn stop_reason(value: &str) -> Result<StopReason, DecodeError> {
    match value {
        "end_turn" => Ok(StopReason::EndTurn),
        "max_tokens" => Ok(StopReason::MaxTokens),
        "tool_use" => Ok(StopReason::ToolUse),
        "stop_sequence" => Ok(StopReason::StopSequence),
        "refusal" => Ok(StopReason::Refusal),
        "model_context_window_exceeded" => Ok(StopReason::ContextWindow),
        other => Err(DecodeError::Event(format!("stop_reason {other}"))),
    }
}

pub(super) fn usage(wire: &UsageIn) -> Usage {
    let mut usage = Usage::default();
    merge_usage(&mut usage, wire);
    usage
}

pub(super) fn merge_usage(usage: &mut Usage, wire: &UsageIn) {
    if let Some(value) = wire.input {
        usage.input_uncached = value;
    }
    if let Some(value) = wire.cache_read {
        usage.cache_read = value;
    }
    if let Some(value) = wire.cache_write {
        usage.cache_write = value;
    }
    if let Some(value) = wire.output {
        usage.output = value;
    }
}
