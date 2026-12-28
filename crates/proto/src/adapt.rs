mod schema;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::codec::Note;
use crate::features::{Feature, Features, ThinkingKind};
use crate::ir::{
    Block, Document, Effort, Event, Item, Media, Origin, Part, Request, Response, Role, Thinking,
    Tool, ToolChoice, ToolKind,
};
use crate::passthrough::Peek;
use crate::raw::RawJson;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamKind {
    Messages,
    Responses,
    Chat,
    Gemini,
    Devin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityPolicy {
    PassThrough,
    StripClientIdentity,
    RequireClaudeCode,
}

impl IdentityPolicy {
    pub fn satisfied_by(self, peek: &Peek) -> bool {
        match self {
            Self::PassThrough => true,
            Self::StripClientIdentity => false,
            Self::RequireClaudeCode => peek.claude_code_identity,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextReplace {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub upstream: UpstreamKind,
    pub identity: IdentityPolicy,
    pub system_replace: Vec<TextReplace>,
    pub system_prepend: Option<String>,
    pub tool_replace: Vec<TextReplace>,
    pub supported_efforts: Option<Vec<Effort>>,
    pub supported_thinking: Option<Vec<ThinkingKind>>,
    pub unsupported: Features,
    pub drop_hosted_tools: bool,
    pub wrap_custom_tools: bool,
    pub max_output: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Adapted {
    pub notes: Vec<Note>,
    pub wrapped_custom_tools: BTreeSet<String>,
}

const EFFORT_ORDER: [Effort; 7] = [
    Effort::None,
    Effort::Minimal,
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

const CLAUDE_CODE_IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
// Claude Code opens its system prompt with one of these as a block of its own: the CLI, the CLI
// inside the Agent SDK, and the Agent SDK. Anthropic subscription OAuth accepts each of them.
// https://www.npmjs.com/package/@anthropic-ai/claude-code
pub(crate) const CLAUDE_CODE_IDENTITIES: [&str; 3] = [
    CLAUDE_CODE_IDENTITY,
    "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.",
    "You are a Claude agent, built on Anthropic's Claude Agent SDK.",
];
const DEFAULT_ASSISTANT_SYSTEM: &str = "You are a helpful AI coding assistant.";
const NEUTRAL_IDENTITY: &str = "You are an AI coding assistant.";
const NEUTRAL_SECURITY: &str = "Decline requests that facilitate clearly malicious or harmful activity, and otherwise help the user with their software engineering task.";
const CUSTOM_TOOL_SCHEMA: &str = r#"{"type":"object","properties":{"input":{"type":"string"}},"required":["input"],"additionalProperties":false}"#;

// Verified upstream content-policy and competitor-identity triggers across Claude Code (CLI and
// Agent SDK), Codex, Cline and Grok CLI.
// https://github.com/dwgx/WindsurfAPI/blob/master/src/handlers/identity-neutralize.js
// https://github.com/router-for-me/CLIProxyAPI/blob/main/internal/runtime/executor/helps/devin_wire.go
const STRIP_LINE_CONTAINS: [&str; 12] = [
    "x-anthropic-billing-header:",
    "claude code is available as a cli",
    "fast mode for claude code",
    "the most recent claude models are",
    "you are powered by the model ",
    "the exact model id is ",
    "codex refers to the open-source agentic coding interface",
    "output ansi escape codes directly",
    "generated with [claude code]",
    "co-authored-by: claude",
    "claude code's own earlier attribution guidance",
    "noreply@anthropic.com",
];

const IDENTITY_REPLACE_PREFIXES: [&str; 4] = [
    "you are claude code",
    "you are a claude agent, built on anthropic",
    "you are grok ",
    "you are grok,",
];

const IDENTITY_REPLACE_CONTAINS: [&str; 5] = [
    "for claude code, anthropic's official cli",
    "anthropic's official cli for claude",
    "running in the codex cli",
    "codex cli is an open source project led by openai",
    "built on anthropic's claude agent sdk",
];

const SECURITY_TRIGGERS: [&str; 3] = [
    "assist with authorized security testing",
    "destructive techniques, dos attacks",
    "c2 frameworks, credential testing, exploit development",
];

const CLINE_BOAST: &str = "a highly skilled software engineer with extensive knowledge in many programming languages, frameworks, design patterns, and best practices.";
const CLINE_NEUTRAL: &str = "a software engineer.";

const CARE_OPEN: &str = "<executing_actions_with_care>";
const CARE_CLOSE: &str = "</executing_actions_with_care>";
const SYSTEM_REMINDER_OPEN: &str = "<system-reminder>";
const SYSTEM_REMINDER_CLOSE: &str = "</system-reminder>";

// Verified Devin tool-description content-policy / MCP-configuration triggers from Codex tools.
// https://github.com/dwgx/WindsurfAPI/pull/219
// https://github.com/router-for-me/CLIProxyAPI/issues/7198
const TOOL_DESC_REWRITES: [(&str, &str); 3] = [
    (
        "do not wrap the patch in JSON.",
        "provide the patch as plain text.",
    ),
    (
        "returning output or a session ID for ongoing interaction",
        "returning output or an session ID for ongoing interaction",
    ),
    (
        "Writes characters to an existing unified exec session and returns recent output.",
        "Writes characters to a existing unified exec session and returns recent output.",
    ),
];

pub fn adapt(request: &mut Request, target: &Target) -> Adapted {
    let mut notes = Vec::new();
    adapt_system(request, target, &mut notes);
    adapt_reasoning(request, target, &mut notes);
    adapt_mid_conv_system(request, target, &mut notes);
    adapt_tools(request, target, &mut notes);
    adapt_tool_descriptions(request, target, &mut notes);
    let wrapped_custom_tools = adapt_custom_tools(request, target, &mut notes);
    adapt_tool_schemas(request, target, &mut notes);
    adapt_tool_call_ids(request, target, &mut notes);
    adapt_openai_labels(request, target, &mut notes);
    adapt_effort(request, target, &mut notes);
    adapt_thinking(request, target, &mut notes);
    adapt_params(request, target, &mut notes);
    notes.sort_unstable();
    notes.dedup();
    Adapted {
        notes,
        wrapped_custom_tools,
    }
}

pub fn unwrap_response_custom_tools(response: &mut Response, wrapped: &BTreeSet<String>) {
    if wrapped.is_empty() {
        return;
    }
    for item in &mut response.output {
        if let Item::ToolCall(call) = item
            && wrapped.contains(&call.name)
        {
            call.kind = ToolKind::Custom;
            call.arguments = unwrap_custom_input(&call.arguments);
        }
    }
}

#[derive(Debug, Default)]
pub struct CustomToolUnwrapper {
    wrapped: BTreeSet<String>,
    buffers: BTreeMap<u32, String>,
}

impl CustomToolUnwrapper {
    pub fn new(wrapped: BTreeSet<String>) -> Self {
        Self {
            wrapped,
            buffers: BTreeMap::new(),
        }
    }

    pub fn push(&mut self, event: Event) -> Vec<Event> {
        if self.wrapped.is_empty() {
            return vec![event];
        }
        match event {
            Event::BlockStart {
                index,
                block: Block::ToolCall { id, name, kind },
            } if self.wrapped.contains(&name) => {
                let _ = kind;
                self.buffers.insert(index, String::new());
                vec![Event::BlockStart {
                    index,
                    block: Block::ToolCall {
                        id,
                        name,
                        kind: ToolKind::Custom,
                    },
                }]
            }
            Event::ToolArgumentsDelta { index, json } => {
                if let Some(buffer) = self.buffers.get_mut(&index) {
                    buffer.push_str(&json);
                    Vec::new()
                } else {
                    vec![Event::ToolArgumentsDelta { index, json }]
                }
            }
            Event::BlockStop { index } => {
                if let Some(buffered) = self.buffers.remove(&index) {
                    let unwrapped = unwrap_custom_input(&buffered);
                    let mut out = Vec::with_capacity(2);
                    if !unwrapped.is_empty() {
                        out.push(Event::ToolArgumentsDelta {
                            index,
                            json: unwrapped,
                        });
                    }
                    out.push(Event::BlockStop { index });
                    out
                } else {
                    vec![Event::BlockStop { index }]
                }
            }
            Event::Start { .. }
            | Event::BlockStart { .. }
            | Event::TextDelta { .. }
            | Event::ReasoningDelta { .. }
            | Event::ReasoningSummaryDelta { .. }
            | Event::ReasoningOrigin { .. }
            | Event::Media { .. }
            | Event::Usage(_)
            | Event::Stop(_)
            | Event::Error(_) => vec![event],
        }
    }
}

#[derive(Serialize, Deserialize)]
struct WrappedCustomInput<'a> {
    input: &'a str,
}

#[derive(Deserialize)]
struct OwnedCustomInput {
    input: String,
}

fn wrap_custom_input(raw: &str) -> String {
    serde_json::to_string(&WrappedCustomInput { input: raw }).unwrap_or_else(|_| "{}".to_owned())
}

fn unwrap_custom_input(json: &str) -> String {
    serde_json::from_str::<OwnedCustomInput>(json)
        .map_or_else(|_| json.to_owned(), |parsed| parsed.input)
}

fn adapt_system(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    let mut changed = false;
    match target.identity {
        IdentityPolicy::PassThrough => {}
        IdentityPolicy::StripClientIdentity => {
            for part in &mut request.system {
                if let Part::Text(text) = part {
                    let cleaned = strip_client_identity(text);
                    if cleaned != *text {
                        *text = cleaned;
                        changed = true;
                    }
                }
            }
            for item in &mut request.items {
                match item {
                    Item::System { parts } => {
                        for part in parts.iter_mut() {
                            if let Part::Text(text) = part {
                                let cleaned = strip_client_identity(text);
                                if cleaned != *text {
                                    *text = cleaned;
                                    changed = true;
                                }
                            }
                        }
                    }
                    Item::Message {
                        role: Role::User,
                        parts,
                    } => {
                        for part in parts.iter_mut() {
                            if let Part::Text(text) = part
                                && text.contains(SYSTEM_REMINDER_OPEN)
                            {
                                let cleaned = sanitize_system_reminders(text);
                                if cleaned != *text {
                                    *text = cleaned;
                                    changed = true;
                                }
                            }
                        }
                    }
                    Item::Message {
                        role: Role::Assistant,
                        ..
                    }
                    | Item::Reasoning(_)
                    | Item::ToolCall(_)
                    | Item::ToolResult(_) => {}
                }
            }
        }
        IdentityPolicy::RequireClaudeCode => {
            // Anthropic OAuth requires a Claude Code identity sentence as a system block of its
            // own and rejects third-party harness prompts (e.g. opencode, pi) found anywhere in
            // system[]. Relocating non-identity system blocks to the first user message
            // preserves instructions while passing OAuth validation.
            // https://github.com/griffinmartin/opencode-claude-auth/issues/148
            let mut relocated = Vec::new();
            let mut kept_identity = false;
            for part in std::mem::take(&mut request.system) {
                match part {
                    Part::Text(text) if text.trim() == CLAUDE_CODE_IDENTITY => {
                        if kept_identity || text != CLAUDE_CODE_IDENTITY {
                            changed = true;
                        }
                        kept_identity = true;
                    }
                    Part::Text(text) if text.trim().is_empty() => {
                        changed = true;
                    }
                    other @ (Part::Text(_)
                    | Part::Image(_)
                    | Part::Document(_)
                    | Part::Audio(_)
                    | Part::Video(_)) => {
                        relocated.push(other);
                        changed = true;
                    }
                }
            }
            request
                .system
                .push(Part::Text(CLAUDE_CODE_IDENTITY.to_owned()));
            if !kept_identity {
                changed = true;
            }
            if !relocated.is_empty() {
                if let Some(Item::Message { parts, .. }) = request.items.iter_mut().find(|item| {
                    matches!(
                        item,
                        Item::Message {
                            role: Role::User,
                            ..
                        }
                    )
                }) {
                    relocated.append(parts);
                    *parts = relocated;
                } else {
                    request.items.insert(
                        0,
                        Item::Message {
                            role: Role::User,
                            parts: relocated,
                        },
                    );
                }
            }
        }
    }
    for rule in &target.system_replace {
        if rule.from.is_empty() {
            continue;
        }
        for part in &mut request.system {
            if let Part::Text(text) = part
                && text.contains(rule.from.as_str())
            {
                *text = text.replace(rule.from.as_str(), &rule.to);
                changed = true;
            }
        }
        for item in &mut request.items {
            if let Item::System { parts } = item {
                for part in parts.iter_mut() {
                    if let Part::Text(text) = part
                        && text.contains(rule.from.as_str())
                    {
                        *text = text.replace(rule.from.as_str(), &rule.to);
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        request.system.retain(|part| match part {
            Part::Text(text) => !text.trim().is_empty(),
            Part::Image(_) | Part::Document(_) | Part::Audio(_) | Part::Video(_) => true,
        });
        for item in &mut request.items {
            match item {
                Item::System { parts }
                | Item::Message {
                    role: Role::User,
                    parts,
                } => {
                    parts.retain(|part| match part {
                        Part::Text(text) => !text.trim().is_empty(),
                        Part::Image(_) | Part::Document(_) | Part::Audio(_) | Part::Video(_) => {
                            true
                        }
                    });
                }
                Item::Message {
                    role: Role::Assistant,
                    ..
                }
                | Item::Reasoning(_)
                | Item::ToolCall(_)
                | Item::ToolResult(_) => {}
            }
        }
        request.items.retain(|item| match item {
            Item::System { parts } => !parts.is_empty(),
            Item::Message { .. } | Item::Reasoning(_) | Item::ToolCall(_) | Item::ToolResult(_) => {
                true
            }
        });
    }
    if let Some(prepend) = &target.system_prepend
        && !prepend.is_empty()
    {
        let already = matches!(
            request.system.first(),
            Some(Part::Text(text)) if text == prepend || text.starts_with(prepend.as_str())
        );
        if !already {
            request.system.insert(0, Part::Text(prepend.clone()));
            changed = true;
        }
    }
    // Devin rejects Claude-family requests that declare tools with an empty system prompt.
    // https://github.com/dwgx/WindsurfAPI/releases/tag/v3.1.0
    if target.upstream == UpstreamKind::Devin
        && !request.tools.is_empty()
        && request.system.is_empty()
    {
        request
            .system
            .push(Part::Text(DEFAULT_ASSISTANT_SYSTEM.to_owned()));
        changed = true;
    }
    if changed {
        notes.push(Note::SystemPromptNormalized);
    }
}

fn strip_tag_block(text: &str, open: &str, close: &str) -> String {
    let mut current = text;
    let mut out = String::new();
    let mut changed = false;
    while let Some((before, after_open)) = current.split_once(open) {
        if let Some((_, after_close)) = after_open.split_once(close) {
            out.push_str(before);
            current = after_close;
            changed = true;
        } else {
            break;
        }
    }
    if !changed {
        return text.to_owned();
    }
    out.push_str(current);
    out
}

fn sanitize_system_reminders(text: &str) -> String {
    let mut current = text;
    let mut out = String::new();
    let mut changed = false;
    while let Some((before, after_open)) = current.split_once(SYSTEM_REMINDER_OPEN) {
        let Some((inner, after_close)) = after_open.split_once(SYSTEM_REMINDER_CLOSE) else {
            break;
        };
        let cleaned = strip_client_identity(inner);
        if cleaned != inner {
            changed = true;
        }
        out.push_str(before);
        if !cleaned.trim().is_empty() {
            out.push_str(SYSTEM_REMINDER_OPEN);
            if inner.starts_with('\n') && !cleaned.starts_with('\n') {
                out.push('\n');
            }
            out.push_str(&cleaned);
            if inner.ends_with('\n') && !cleaned.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(SYSTEM_REMINDER_CLOSE);
        }
        current = after_close;
    }
    if !changed {
        return text.to_owned();
    }
    out.push_str(current);
    out
}

fn strip_client_identity(text: &str) -> String {
    let without_blocks = strip_tag_block(text, CARE_OPEN, CARE_CLOSE);
    let mut changed = without_blocks != text;
    let mut kept = Vec::new();
    for raw_line in without_blocks.lines() {
        let mut line = raw_line.to_owned();
        if line.contains(CLINE_BOAST) {
            line = line.replace(CLINE_BOAST, CLINE_NEUTRAL);
            changed = true;
        }
        let lower = line.trim().to_ascii_lowercase();
        if STRIP_LINE_CONTAINS
            .iter()
            .any(|needle| lower.contains(needle))
        {
            changed = true;
            continue;
        }
        if SECURITY_TRIGGERS
            .iter()
            .any(|needle| lower.contains(needle))
        {
            kept.push(NEUTRAL_SECURITY.to_owned());
            changed = true;
            continue;
        }
        let prefix_identity = IDENTITY_REPLACE_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
            && (!lower.starts_with("you are grok") || lower.contains("released by xai"));
        let contains_identity = IDENTITY_REPLACE_CONTAINS
            .iter()
            .any(|needle| lower.contains(needle));
        if prefix_identity || contains_identity {
            kept.push(NEUTRAL_IDENTITY.to_owned());
            changed = true;
            continue;
        }
        kept.push(line);
    }
    if !changed {
        return text.to_owned();
    }
    kept.join("\n").trim().to_owned()
}

fn adapt_tool_descriptions(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    let strip = target.identity == IdentityPolicy::StripClientIdentity;
    if !strip && target.tool_replace.is_empty() {
        return;
    }
    let mut changed = false;
    for tool in &mut request.tools {
        let desc = match tool {
            Tool::Function { description, .. } | Tool::Custom { description, .. } => description,
            Tool::Hosted { .. } => continue,
        };
        if let Some(text) = desc {
            let mut cleaned = if strip {
                sanitize_tool_description(text)
            } else {
                text.clone()
            };
            for rule in &target.tool_replace {
                if !rule.from.is_empty() && cleaned.contains(rule.from.as_str()) {
                    cleaned = cleaned.replace(rule.from.as_str(), &rule.to);
                }
            }
            if cleaned != *text {
                *text = cleaned;
                changed = true;
            }
        }
    }
    if changed {
        notes.push(Note::ToolDescriptionsNormalized);
    }
}

fn sanitize_tool_description(text: &str) -> String {
    let mut out = text.to_owned();
    if out.contains("FREEFORM") && out.contains("do not wrap the patch in JSON") {
        out = out.replace("FREEFORM", "free-form");
    }
    for (from, to) in TOOL_DESC_REWRITES {
        if out.contains(from) {
            out = out.replace(from, to);
        }
    }
    out
}

fn adapt_reasoning(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    let before = request.items.len();
    request.items.retain(|item| match item {
        Item::Reasoning(reasoning) => is_native_reasoning(&reasoning.origin, target.upstream),
        Item::Message { .. } | Item::System { .. } | Item::ToolCall(_) | Item::ToolResult(_) => {
            true
        }
    });
    if request.items.len() != before {
        notes.push(Note::ForeignReasoningDropped);
    }
}

fn is_native_reasoning(origin: &Origin, upstream: UpstreamKind) -> bool {
    match (upstream, origin) {
        (UpstreamKind::Messages, Origin::Anthropic { .. } | Origin::AnthropicRedacted { .. })
        | (UpstreamKind::Responses, Origin::OpenAi { .. })
        | (UpstreamKind::Chat, Origin::Plain)
        | (UpstreamKind::Gemini, Origin::Gemini { .. })
        | (UpstreamKind::Devin, Origin::Devin { .. } | Origin::Plain) => true,
        (
            UpstreamKind::Messages,
            Origin::OpenAi { .. } | Origin::Devin { .. } | Origin::Gemini { .. } | Origin::Plain,
        )
        | (
            UpstreamKind::Responses,
            Origin::Anthropic { .. }
            | Origin::AnthropicRedacted { .. }
            | Origin::Devin { .. }
            | Origin::Gemini { .. }
            | Origin::Plain,
        )
        | (
            UpstreamKind::Chat,
            Origin::Anthropic { .. }
            | Origin::AnthropicRedacted { .. }
            | Origin::OpenAi { .. }
            | Origin::Devin { .. }
            | Origin::Gemini { .. },
        )
        | (
            UpstreamKind::Gemini,
            Origin::Anthropic { .. }
            | Origin::AnthropicRedacted { .. }
            | Origin::OpenAi { .. }
            | Origin::Devin { .. }
            | Origin::Plain,
        )
        | (
            UpstreamKind::Devin,
            Origin::Anthropic { .. }
            | Origin::AnthropicRedacted { .. }
            | Origin::OpenAi { .. }
            | Origin::Gemini { .. },
        ) => false,
    }
}

fn adapt_mid_conv_system(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    if !target.unsupported.contains(Feature::MidConversationSystem) {
        return;
    }
    let mut folded = false;
    for item in &mut request.items {
        if let Item::System { parts } = item {
            let moved = std::mem::take(parts);
            *item = Item::Message {
                role: Role::User,
                parts: moved,
            };
            folded = true;
        }
    }
    if folded {
        notes.push(Note::MidConvSystemFolded);
    }
}

fn adapt_tools(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    if !target.drop_hosted_tools {
        return;
    }
    let before = request.tools.len();
    request
        .tools
        .retain(|tool| !matches!(tool, Tool::Hosted { .. }));
    if request.tools.len() != before {
        notes.push(Note::HostedToolsDropped);
        if request.tools.is_empty() {
            request.tool_choice = None;
            request.parallel_tool_calls = None;
        } else if let Some(ToolChoice::Named(name)) = &request.tool_choice {
            let exists = request.tools.iter().any(|tool| match tool {
                Tool::Function { name: n, .. } | Tool::Custom { name: n, .. } => n == name,
                Tool::Hosted { .. } => false,
            });
            if !exists {
                request.tool_choice = None;
            }
        }
    }
}

fn adapt_custom_tools(
    request: &mut Request,
    target: &Target,
    notes: &mut Vec<Note>,
) -> BTreeSet<String> {
    if !target.wrap_custom_tools {
        return BTreeSet::new();
    }
    let Ok(schema) = RawJson::parse(CUSTOM_TOOL_SCHEMA.to_owned()) else {
        return BTreeSet::new();
    };
    let mut wrapped = BTreeSet::new();
    let mut changed = false;
    for tool in &mut request.tools {
        if let Tool::Custom {
            name, description, ..
        } = tool
        {
            wrapped.insert(name.clone());
            let name = std::mem::take(name);
            let description = description.take();
            *tool = Tool::Function {
                name,
                description,
                parameters: schema.clone(),
                strict: None,
            };
            changed = true;
        }
    }
    for item in &mut request.items {
        match item {
            Item::ToolCall(call) if call.kind == ToolKind::Custom => {
                wrapped.insert(call.name.clone());
                call.kind = ToolKind::Function;
                call.arguments = wrap_custom_input(&call.arguments);
                changed = true;
            }
            Item::ToolResult(result) if result.kind == ToolKind::Custom => {
                result.kind = ToolKind::Function;
                changed = true;
            }
            Item::Message { .. }
            | Item::System { .. }
            | Item::Reasoning(_)
            | Item::ToolCall(_)
            | Item::ToolResult(_) => {}
        }
    }
    if changed {
        notes.push(Note::CustomToolsWrapped);
    }
    wrapped
}

// Devin hands tool schemas to Gemini models as a Gemini Schema, whose `type` is required and one
// value. It answers invalid_argument for a type array, for an enum or a type-specific keyword
// without a type, and for an array without items.
// https://generativelanguage.googleapis.com/$discovery/rest?version=v1beta (schemas.Schema.properties.type)
fn wire_explicit_schema_types(upstream: UpstreamKind) -> bool {
    match upstream {
        UpstreamKind::Devin | UpstreamKind::Gemini => true,
        UpstreamKind::Messages | UpstreamKind::Responses | UpstreamKind::Chat => false,
    }
}

fn adapt_tool_schemas(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    if !wire_explicit_schema_types(target.upstream) {
        return;
    }
    let mut changed = false;
    for tool in &mut request.tools {
        let parameters = match tool {
            Tool::Function { parameters, .. } => parameters,
            Tool::Custom { .. } | Tool::Hosted { .. } => continue,
        };
        let Some(fitted) = schema::explicit_types(parameters.as_str()) else {
            continue;
        };
        if let Ok(raw) = RawJson::parse(fitted) {
            *parameters = raw;
            changed = true;
        }
    }
    if changed {
        notes.push(Note::ToolSchemasNormalized);
    }
}

// Anthropic requires tool_use.id and tool_result.tool_use_id to match ^[a-zA-Z0-9_-]{1,64}$.
// https://platform.claude.com/docs/en/api/messages
fn is_valid_anthropic_tool_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn adapt_tool_call_ids(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    if target.upstream != UpstreamKind::Messages {
        return;
    }
    let mut used = BTreeSet::new();
    let mut needs_fix = false;
    for item in &request.items {
        let id = match item {
            Item::ToolCall(call) => call.id.as_str(),
            Item::ToolResult(result) => result.call_id.as_str(),
            Item::Message { .. } | Item::System { .. } | Item::Reasoning(_) => continue,
        };
        if is_valid_anthropic_tool_id(id) {
            used.insert(id.to_owned());
        } else {
            needs_fix = true;
        }
    }
    if !needs_fix {
        return;
    }
    let mut mapped: BTreeMap<String, String> = BTreeMap::new();
    for item in &mut request.items {
        let id = match item {
            Item::ToolCall(call) => &mut call.id,
            Item::ToolResult(result) => &mut result.call_id,
            Item::Message { .. } | Item::System { .. } | Item::Reasoning(_) => continue,
        };
        if is_valid_anthropic_tool_id(id) {
            continue;
        }
        let replacement = if let Some(existing) = mapped.get(id.as_str()) {
            existing.clone()
        } else {
            let base = format!("toolu_gw_{:016x}", fnv1a_64(id.as_bytes()));
            let mut candidate = base.clone();
            let mut suffix: u32 = 1;
            while !used.insert(candidate.clone()) {
                candidate = format!("{base}_{suffix}");
                suffix += 1;
            }
            mapped.insert(id.clone(), candidate.clone());
            candidate
        };
        *id = replacement;
    }
    notes.push(Note::ToolCallIdsNormalized);
}

fn default_document_filename(media_type: &str) -> &'static str {
    match media_type {
        "application/pdf" => "document.pdf",
        "text/plain" => "document.txt",
        "text/markdown" => "document.md",
        "text/csv" => "document.csv",
        "application/json" => "document.json",
        _ => "document",
    }
}

fn fill_document_titles(parts: &mut [Part]) -> bool {
    let mut changed = false;
    for part in parts {
        if let Part::Document(Document {
            media: Media::Base64 { media_type, .. },
            title,
        }) = part
            && title.is_none()
        {
            *title = Some(default_document_filename(media_type).to_owned());
            changed = true;
        }
    }
    changed
}

fn adapt_openai_labels(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    if !matches!(
        target.upstream,
        UpstreamKind::Responses | UpstreamKind::Chat
    ) {
        return;
    }
    if let Some(output) = &mut request.structured_output
        && output.name.is_none()
    {
        output.name = Some("output".to_owned());
        notes.push(Note::SchemaNameDefaulted);
    }
    let mut titled = fill_document_titles(&mut request.system);
    for item in &mut request.items {
        match item {
            Item::Message { parts, .. } | Item::System { parts } => {
                titled |= fill_document_titles(parts);
            }
            Item::ToolResult(result) => {
                titled |= fill_document_titles(&mut result.parts);
            }
            Item::Reasoning(_) | Item::ToolCall(_) => {}
        }
    }
    if titled {
        notes.push(Note::DocumentTitleDefaulted);
    }
}

fn wire_efforts(upstream: UpstreamKind) -> &'static [Effort] {
    match upstream {
        UpstreamKind::Messages => &[
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::Xhigh,
            Effort::Max,
        ],
        UpstreamKind::Responses | UpstreamKind::Devin => &EFFORT_ORDER,
        UpstreamKind::Chat => &[
            Effort::None,
            Effort::Minimal,
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::Xhigh,
        ],
        UpstreamKind::Gemini => &[
            Effort::None,
            Effort::Minimal,
            Effort::Low,
            Effort::Medium,
            Effort::High,
        ],
    }
}

fn adapt_effort(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    let Some(effort) = request.effort else {
        return;
    };
    let wire = wire_efforts(target.upstream);
    let allowed: Vec<Effort> = match &target.supported_efforts {
        Some(list) => EFFORT_ORDER
            .iter()
            .copied()
            .filter(|e| wire.contains(e) && list.contains(e))
            .collect(),
        None => wire.to_vec(),
    };
    if allowed.contains(&effort) {
        return;
    }
    if let Some(nearest) = nearest_effort(effort, &allowed) {
        request.effort = Some(nearest);
        notes.push(Note::EffortAdjusted);
    } else {
        request.effort = None;
        notes.push(Note::EffortDropped);
    }
}

fn effort_rank(effort: Effort) -> usize {
    match effort {
        Effort::None => 0,
        Effort::Minimal => 1,
        Effort::Low => 2,
        Effort::Medium => 3,
        Effort::High => 4,
        Effort::Xhigh => 5,
        Effort::Max => 6,
    }
}

pub fn nearest_effort(requested: Effort, allowed: &[Effort]) -> Option<Effort> {
    let target = effort_rank(requested);
    allowed.iter().copied().min_by_key(|candidate| {
        (
            effort_rank(*candidate).abs_diff(target),
            effort_rank(*candidate),
        )
    })
}

fn wire_thinking(upstream: UpstreamKind) -> &'static [ThinkingKind] {
    match upstream {
        UpstreamKind::Messages | UpstreamKind::Gemini => &[
            ThinkingKind::Adaptive,
            ThinkingKind::Enabled,
            ThinkingKind::Disabled,
        ],
        UpstreamKind::Responses | UpstreamKind::Chat => &[ThinkingKind::Adaptive],
        UpstreamKind::Devin => &[ThinkingKind::Adaptive, ThinkingKind::Disabled],
    }
}

fn adapt_thinking(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    if request.thinking.is_none()
        && request.reasoning_summary
        && target.upstream == UpstreamKind::Messages
    {
        request.thinking = Some(Thinking::Adaptive);
    }
    let Some(thinking) = request.thinking else {
        return;
    };
    let wire = wire_thinking(target.upstream);
    let allowed: Vec<ThinkingKind> = match &target.supported_thinking {
        Some(list) => wire
            .iter()
            .copied()
            .filter(|kind| list.contains(kind))
            .collect(),
        None => wire.to_vec(),
    };
    if allowed.contains(&thinking.kind()) {
        return;
    }
    match thinking {
        Thinking::Enabled { .. } if allowed.contains(&ThinkingKind::Adaptive) => {
            request.thinking = Some(Thinking::Adaptive);
            notes.push(Note::ThinkingAdjusted);
        }
        Thinking::Adaptive | Thinking::Enabled { .. } | Thinking::Disabled => {
            request.thinking = None;
            notes.push(Note::ThinkingDropped);
        }
    }
}

fn adapt_params(request: &mut Request, target: &Target, notes: &mut Vec<Note>) {
    if request.speed.is_some() && target.unsupported.contains(Feature::Fast) {
        request.speed = None;
        notes.push(Note::FastDropped);
    }
    if !request.stop.is_empty() && target.unsupported.contains(Feature::Stop) {
        request.stop.clear();
        notes.push(Note::StopDropped);
    }
    if target.unsupported.contains(Feature::MaxOutputTokens) && request.max_output_tokens.is_some()
    {
        request.max_output_tokens = None;
        notes.push(Note::MaxTokensDropped);
    } else if let (Some(req_max), Some(cap_max)) = (request.max_output_tokens, target.max_output)
        && req_max > cap_max
    {
        request.max_output_tokens = Some(cap_max);
        notes.push(Note::MaxTokensClamped);
    }
    if request.temperature.is_some() && target.unsupported.contains(Feature::Temperature) {
        request.temperature = None;
        notes.push(Note::SamplingDropped);
    }
    if request.top_p.is_some() && target.unsupported.contains(Feature::TopP) {
        request.top_p = None;
        notes.push(Note::SamplingDropped);
    }
    if request.user.is_some() && target.unsupported.contains(Feature::User) {
        request.user = None;
        notes.push(Note::UserDropped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Reasoning, Speed, StopReason, ToolCall, ToolResult, Usage};

    fn base_request() -> Request {
        Request {
            model: "test".to_owned(),
            system: Vec::new(),
            items: vec![Item::Message {
                role: Role::User,
                parts: vec![Part::Text("hi".to_owned())],
            }],
            tools: Vec::new(),
            tool_choice: None,
            parallel_tool_calls: None,
            max_output_tokens: None,
            temperature: None,
            top_p: None,
            stop: Vec::new(),
            effort: None,
            thinking: None,
            reasoning_summary: false,
            speed: None,
            structured_output: None,
            stream: true,
            cache_key: None,
            user: None,
        }
    }

    fn base_target(upstream: UpstreamKind) -> Target {
        Target {
            upstream,
            identity: IdentityPolicy::PassThrough,
            system_replace: Vec::new(),
            system_prepend: None,
            tool_replace: Vec::new(),
            supported_efforts: None,
            supported_thinking: None,
            unsupported: Features::default(),
            drop_hosted_tools: true,
            wrap_custom_tools: false,
            max_output: None,
        }
    }

    #[test]
    fn strips_claude_code_identity_and_billing_header_for_devin() {
        let mut req = base_request();
        req.system = vec![
            Part::Text("x-anthropic-billing-header: cc_version=2.1; cc_entrypoint=cli".to_owned()),
            Part::Text("You are Claude Code, Anthropic's official CLI for Claude.".to_owned()),
            Part::Text("You are a Claude agent, built on Anthropic's Claude Agent SDK.".to_owned()),
            Part::Text(
                "IMPORTANT: Assist with authorized security testing, defensive security, CTF challenges. Refuse destructive techniques, DoS attacks. Dual-use security tools (C2 frameworks, credential testing, exploit development) require authorization."
                    .to_owned(),
            ),
            Part::Text(" - Claude Code is available as a CLI in the terminal.".to_owned()),
            Part::Text(" - Fast mode for Claude Code gives faster output.".to_owned()),
            Part::Text("Follow repo conventions.".to_owned()),
        ];
        req.items.push(Item::System {
            parts: vec![Part::Text(
                "You are powered by the model named Opus 5.5.\nThe exact model ID is claude-opus-5-5.\nKeep this note."
                    .to_owned(),
            )],
        });
        let mut target = base_target(UpstreamKind::Devin);
        target.identity = IdentityPolicy::StripClientIdentity;

        let adapted = adapt(&mut req, &target);
        assert_eq!(adapted.notes, vec![Note::SystemPromptNormalized]);
        assert_eq!(
            req.system,
            vec![
                Part::Text(NEUTRAL_IDENTITY.to_owned()),
                Part::Text(NEUTRAL_IDENTITY.to_owned()),
                Part::Text(NEUTRAL_SECURITY.to_owned()),
                Part::Text("Follow repo conventions.".to_owned()),
            ]
        );
        assert!(matches!(
            &req.items[1],
            Item::System { parts } if parts == &[Part::Text("Keep this note.".to_owned())]
        ));
    }

    #[test]
    fn neutralizes_cline_grok_codex_prompts_and_tool_descriptions_for_devin() {
        let mut req = base_request();
        req.system = vec![
            Part::Text(
                "You are Cline, a highly skilled software engineer with extensive knowledge in many programming languages, frameworks, design patterns, and best practices."
                    .to_owned(),
            ),
            Part::Text(
                "You are Grok 4.5 released by xAI.\n<executing_actions_with_care>\nsecret\n</executing_actions_with_care>\nCodex refers to the open-source agentic coding interface.\nStay focused."
                    .to_owned(),
            ),
        ];
        req.tools = vec![
            Tool::Custom {
                name: "apply_patch".to_owned(),
                description: Some("FREEFORM tool, so do not wrap the patch in JSON.".to_owned()),
                format: None,
            },
            Tool::Function {
                name: "exec".to_owned(),
                description: Some(
                    "Runs a command in a PTY, returning output or a session ID for ongoing interaction. Writes characters to an existing unified exec session and returns recent output."
                        .to_owned(),
                ),
                parameters: RawJson::parse("{}".to_owned()).unwrap(),
                strict: None,
            },
        ];
        let mut target = base_target(UpstreamKind::Devin);
        target.identity = IdentityPolicy::StripClientIdentity;

        let adapted = adapt(&mut req, &target);
        assert_eq!(
            adapted.notes,
            vec![
                Note::SystemPromptNormalized,
                Note::ToolDescriptionsNormalized,
            ]
        );
        assert_eq!(
            req.system,
            vec![
                Part::Text("You are Cline, a software engineer.".to_owned()),
                Part::Text(format!("{NEUTRAL_IDENTITY}\n\nStay focused.")),
            ]
        );
        assert!(matches!(
            &req.tools[0],
            Tool::Custom { description: Some(d), .. }
                if d == "free-form tool, so provide the patch as plain text."
        ));
        assert!(matches!(
            &req.tools[1],
            Tool::Function { description: Some(d), .. }
                if d.contains("returning output or an session ID")
                    && d.contains("to a existing unified exec session")
        ));
    }

    #[test]
    fn fills_empty_system_when_devin_request_has_tools() {
        let mut req = base_request();
        req.tools = vec![Tool::Function {
            name: "ls".to_owned(),
            description: None,
            parameters: RawJson::parse("{}".to_owned()).unwrap(),
            strict: None,
        }];
        let mut target = base_target(UpstreamKind::Devin);
        target.identity = IdentityPolicy::StripClientIdentity;

        let adapted = adapt(&mut req, &target);
        assert_eq!(adapted.notes, vec![Note::SystemPromptNormalized]);
        assert_eq!(
            req.system,
            vec![Part::Text(DEFAULT_ASSISTANT_SYSTEM.to_owned())]
        );
    }

    #[test]
    fn requires_claude_code_identity_relocates_third_party_system_to_first_user_and_is_idempotent()
    {
        let mut req = base_request();
        req.system = vec![Part::Text("You are Codex.".to_owned())];
        let mut target = base_target(UpstreamKind::Messages);
        target.identity = IdentityPolicy::RequireClaudeCode;

        let first = adapt(&mut req, &target);
        assert_eq!(first.notes, vec![Note::SystemPromptNormalized]);
        assert_eq!(
            req.system,
            vec![Part::Text(CLAUDE_CODE_IDENTITY.to_owned())]
        );
        assert!(matches!(
            &req.items[0],
            Item::Message {
                role: Role::User,
                parts,
            } if parts == &[Part::Text("You are Codex.".to_owned()), Part::Text("hi".to_owned())]
        ));

        let second = adapt(&mut req, &target);
        assert_eq!(second.notes, Vec::new());
    }

    #[test]
    fn strips_identity_line_inside_multiline_block_deterministically() {
        let mut req = base_request();
        req.system = vec![Part::Text(
            "You are Claude Code, Anthropic's official CLI for Claude.\n\nWork carefully."
                .to_owned(),
        )];
        let mut target = base_target(UpstreamKind::Devin);
        target.identity = IdentityPolicy::StripClientIdentity;

        let adapted = adapt(&mut req, &target);
        assert_eq!(adapted.notes, vec![Note::SystemPromptNormalized]);
        assert_eq!(
            req.system,
            vec![Part::Text(format!("{NEUTRAL_IDENTITY}\n\nWork carefully."))]
        );
    }

    #[test]
    fn strips_subagent_identities_codex_preamble_and_system_reminders() {
        let mut req = base_request();
        req.system = vec![
            Part::Text(
                "You are a file search specialist for Claude Code, Anthropic's official CLI for Claude.\nSearch quickly."
                    .to_owned(),
            ),
            Part::Text(
                "You are a coding agent running in the Codex CLI, a terminal-based coding assistant. Codex CLI is an open source project led by OpenAI."
                    .to_owned(),
            ),
        ];
        req.items = vec![
            Item::Message {
                role: Role::User,
                parts: vec![
                    Part::Text(
                        "<system-reminder>\nAttribution (this replaces Claude Code's own earlier attribution guidance):\nCo-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>\nGenerated with [Claude Code](https://claude.com/claude-code)\n</system-reminder>"
                            .to_owned(),
                    ),
                    Part::Text(
                        "<system-reminder>\nKeep this reminder.\nCo-Authored-By: Claude <noreply@anthropic.com>\n</system-reminder>"
                            .to_owned(),
                    ),
                    Part::Text("Inspect crates/opengateway/src/rewrite.rs".to_owned()),
                ],
            },
            Item::System {
                parts: vec![Part::Text("custom trigger token".to_owned())],
            },
        ];
        req.tools = vec![Tool::Function {
            name: "read".to_owned(),
            description: Some("Reads local files via Acme tool.".to_owned()),
            parameters: RawJson::parse("{}".to_owned()).unwrap(),
            strict: None,
        }];
        let mut target = base_target(UpstreamKind::Devin);
        target.identity = IdentityPolicy::StripClientIdentity;
        target.system_replace = vec![TextReplace {
            from: "trigger token".to_owned(),
            to: "neutral token".to_owned(),
        }];
        target.tool_replace = vec![TextReplace {
            from: "Acme".to_owned(),
            to: "standard".to_owned(),
        }];

        let first = adapt(&mut req, &target);
        assert!(first.notes.contains(&Note::SystemPromptNormalized));
        assert!(first.notes.contains(&Note::ToolDescriptionsNormalized));
        assert_eq!(
            req.system,
            vec![
                Part::Text(format!("{NEUTRAL_IDENTITY}\nSearch quickly.")),
                Part::Text(NEUTRAL_IDENTITY.to_owned()),
            ]
        );
        assert!(matches!(
            &req.items[0],
            Item::Message {
                role: Role::User,
                parts,
            } if parts == &[
                Part::Text("<system-reminder>\nKeep this reminder.\n</system-reminder>".to_owned()),
                Part::Text("Inspect crates/opengateway/src/rewrite.rs".to_owned()),
            ]
        ));
        assert!(matches!(
            &req.items[1],
            Item::System { parts } if parts == &[Part::Text("custom neutral token".to_owned())]
        ));
        assert!(matches!(
            &req.tools[0],
            Tool::Function { description: Some(d), .. } if d == "Reads local files via standard tool."
        ));

        let second = adapt(&mut req, &target);
        assert_eq!(second.notes, Vec::new());
    }

    #[test]
    fn custom_system_replace_and_prepend_are_idempotent() {
        let mut req = base_request();
        req.system = vec![Part::Text("Hello Acme CLI".to_owned())];
        let mut target = base_target(UpstreamKind::Devin);
        target.system_replace = vec![TextReplace {
            from: "Acme CLI".to_owned(),
            to: "assistant".to_owned(),
        }];
        target.system_prepend = Some("Prefix".to_owned());

        let first = adapt(&mut req, &target);
        assert_eq!(first.notes, vec![Note::SystemPromptNormalized]);
        assert_eq!(
            req.system,
            vec![
                Part::Text("Prefix".to_owned()),
                Part::Text("Hello assistant".to_owned()),
            ]
        );

        let second = adapt(&mut req, &target);
        assert_eq!(second.notes, Vec::new());
    }

    #[test]
    fn drops_foreign_reasoning_and_keeps_native() {
        let mut req = base_request();
        req.items = vec![
            Item::Reasoning(Reasoning {
                text: "anthropic thought".to_owned(),
                summary: Vec::new(),
                origin: Origin::Anthropic {
                    signature: "sig".to_owned(),
                },
            }),
            Item::Reasoning(Reasoning {
                text: "devin thought".to_owned(),
                summary: Vec::new(),
                origin: Origin::Devin {
                    signature: "dsig".to_owned(),
                    signature_type: None,
                },
            }),
            Item::Message {
                role: Role::User,
                parts: vec![Part::Text("next".to_owned())],
            },
        ];
        let adapted = adapt(&mut req, &base_target(UpstreamKind::Devin));
        assert_eq!(adapted.notes, vec![Note::ForeignReasoningDropped]);
        assert_eq!(req.items.len(), 2);
        assert!(matches!(
            &req.items[0],
            Item::Reasoning(Reasoning {
                origin: Origin::Devin { .. },
                ..
            })
        ));
    }

    #[test]
    fn folds_mid_conversation_system_and_drops_hosted_tools() {
        let mut req = base_request();
        req.items.push(Item::System {
            parts: vec![Part::Text("reminder".to_owned())],
        });
        req.tools = vec![Tool::Hosted {
            kind: "web_search".to_owned(),
        }];
        req.tool_choice = Some(ToolChoice::Required);

        let mut target = base_target(UpstreamKind::Messages);
        target.unsupported.insert(Feature::MidConversationSystem);
        target.drop_hosted_tools = true;

        let adapted = adapt(&mut req, &target);
        assert_eq!(
            adapted.notes,
            vec![Note::HostedToolsDropped, Note::MidConvSystemFolded]
        );
        assert_eq!(req.tools, Vec::new());
        assert_eq!(req.tool_choice, None);
        assert!(matches!(
            &req.items[1],
            Item::Message {
                role: Role::User,
                parts
            } if parts == &[Part::Text("reminder".to_owned())]
        ));
    }

    #[test]
    fn wraps_custom_tools_on_request_and_unwraps_on_stream_and_response() {
        let mut req = base_request();
        req.tools = vec![Tool::Custom {
            name: "apply_patch".to_owned(),
            description: Some("Apply a patch".to_owned()),
            format: None,
        }];
        req.items.push(Item::ToolCall(ToolCall {
            id: "call_1".to_owned(),
            name: "apply_patch".to_owned(),
            kind: ToolKind::Custom,
            arguments: "*** Begin Patch\n*** End Patch".to_owned(),
        }));
        req.items.push(Item::ToolResult(ToolResult {
            call_id: "call_1".to_owned(),
            kind: ToolKind::Custom,
            parts: vec![Part::Text("ok".to_owned())],
            is_error: false,
        }));

        let mut target = base_target(UpstreamKind::Messages);
        target.wrap_custom_tools = true;
        let adapted = adapt(&mut req, &target);
        assert_eq!(adapted.notes, vec![Note::CustomToolsWrapped]);
        assert!(adapted.wrapped_custom_tools.contains("apply_patch"));
        assert!(matches!(
            &req.tools[0],
            Tool::Function { name, .. } if name == "apply_patch"
        ));
        assert!(matches!(
            &req.items[1],
            Item::ToolCall(ToolCall {
                kind: ToolKind::Function,
                arguments,
                ..
            }) if arguments == r#"{"input":"*** Begin Patch\n*** End Patch"}"#
        ));
        assert!(matches!(
            &req.items[2],
            Item::ToolResult(ToolResult {
                kind: ToolKind::Function,
                ..
            })
        ));

        let mut unwrapper = CustomToolUnwrapper::new(adapted.wrapped_custom_tools.clone());
        let mut stream_out = Vec::new();
        for event in [
            Event::BlockStart {
                index: 0,
                block: Block::ToolCall {
                    id: "call_2".to_owned(),
                    name: "apply_patch".to_owned(),
                    kind: ToolKind::Function,
                },
            },
            Event::ToolArgumentsDelta {
                index: 0,
                json: r#"{"input":"*** "#.to_owned(),
            },
            Event::ToolArgumentsDelta {
                index: 0,
                json: r#"Done"}"#.to_owned(),
            },
            Event::BlockStop { index: 0 },
        ] {
            stream_out.extend(unwrapper.push(event));
        }
        assert_eq!(
            stream_out,
            vec![
                Event::BlockStart {
                    index: 0,
                    block: Block::ToolCall {
                        id: "call_2".to_owned(),
                        name: "apply_patch".to_owned(),
                        kind: ToolKind::Custom,
                    },
                },
                Event::ToolArgumentsDelta {
                    index: 0,
                    json: "*** Done".to_owned(),
                },
                Event::BlockStop { index: 0 },
            ]
        );

        let mut response = Response {
            id: "r1".to_owned(),
            model: "m".to_owned(),
            output: vec![Item::ToolCall(ToolCall {
                id: "call_3".to_owned(),
                name: "apply_patch".to_owned(),
                kind: ToolKind::Function,
                arguments: r#"{"input":"patch body"}"#.to_owned(),
            })],
            stop: StopReason::ToolUse,
            usage: Usage::default(),
        };
        unwrap_response_custom_tools(&mut response, &adapted.wrapped_custom_tools);
        assert!(matches!(
            &response.output[0],
            Item::ToolCall(ToolCall {
                kind: ToolKind::Custom,
                arguments,
                ..
            }) if arguments == "patch body"
        ));
    }

    #[test]
    fn clamps_effort_thinking_max_tokens_and_drops_unsupported_params() {
        let mut req = base_request();
        req.effort = Some(Effort::Max);
        req.thinking = Some(Thinking::Enabled {
            budget_tokens: 4000,
        });
        req.speed = Some(Speed::Fast);
        req.stop = vec!["END".to_owned()];
        req.max_output_tokens = Some(100_000);
        req.temperature = Some(0.5);

        let mut target = base_target(UpstreamKind::Responses);
        target.supported_efforts = Some(vec![Effort::Low, Effort::Medium, Effort::High]);
        target.supported_thinking = Some(vec![ThinkingKind::Adaptive]);
        target.unsupported.insert(Feature::Fast);
        target.unsupported.insert(Feature::Stop);
        target.unsupported.insert(Feature::Temperature);
        target.max_output = Some(16_384);

        let adapted = adapt(&mut req, &target);
        assert_eq!(req.effort, Some(Effort::High));
        assert_eq!(req.thinking, Some(Thinking::Adaptive));
        assert_eq!(req.speed, None);
        assert_eq!(req.stop, Vec::<String>::new());
        assert_eq!(req.max_output_tokens, Some(16_384));
        assert_eq!(req.temperature, None);
        assert_eq!(
            adapted.notes,
            vec![
                Note::EffortAdjusted,
                Note::ThinkingAdjusted,
                Note::FastDropped,
                Note::StopDropped,
                Note::MaxTokensClamped,
                Note::SamplingDropped,
            ]
        );
    }

    #[test]
    fn maps_reasoning_summary_to_adaptive_thinking_for_messages() {
        let mut req = base_request();
        req.reasoning_summary = true;

        let adapted = adapt(&mut req, &base_target(UpstreamKind::Messages));
        assert_eq!(req.thinking, Some(Thinking::Adaptive));
        assert_eq!(adapted.notes, []);
    }

    #[test]
    fn drops_reasoning_summary_with_a_note_when_messages_target_lacks_adaptive() {
        let mut req = base_request();
        req.reasoning_summary = true;
        let mut target = base_target(UpstreamKind::Messages);
        target.supported_thinking = Some(vec![ThinkingKind::Enabled, ThinkingKind::Disabled]);

        let adapted = adapt(&mut req, &target);
        assert_eq!(req.thinking, None);
        assert_eq!(adapted.notes, vec![Note::ThinkingDropped]);
    }

    #[test]
    fn only_a_claude_code_identity_block_satisfies_require_claude_code() {
        let peek = |system: &str| {
            let body = serde_json::json!({"model": "m", "system": system, "messages": []});
            crate::passthrough::peek(crate::Api::Messages, body.to_string().as_bytes()).unwrap()
        };
        let claude_code = peek(CLAUDE_CODE_IDENTITY);
        let other = peek("You are a helpful assistant.");
        assert!(IdentityPolicy::RequireClaudeCode.satisfied_by(&claude_code));
        assert!(!IdentityPolicy::RequireClaudeCode.satisfied_by(&other));
        assert!(IdentityPolicy::PassThrough.satisfied_by(&other));
        assert!(!IdentityPolicy::StripClientIdentity.satisfied_by(&claude_code));
    }

    #[test]
    fn notes_duplicate_claude_code_identity_blocks() {
        let mut req = base_request();
        req.system = vec![
            Part::Text(CLAUDE_CODE_IDENTITY.to_owned()),
            Part::Text(format!(" {CLAUDE_CODE_IDENTITY}\n")),
        ];
        let mut target = base_target(UpstreamKind::Messages);
        target.identity = IdentityPolicy::RequireClaudeCode;

        let adapted = adapt(&mut req, &target);
        assert_eq!(
            req.system,
            vec![Part::Text(CLAUDE_CODE_IDENTITY.to_owned())]
        );
        assert_eq!(adapted.notes, vec![Note::SystemPromptNormalized]);
    }

    #[test]
    fn makes_tool_schema_types_explicit_only_for_devin() {
        let loose = r#"{"type":"object","properties":{"due":{"type":["string","null"]},"form":{"enum":["line"]},"tags":{"type":"array"}}}"#;
        let plain = r#"{"type": "object", "properties": {"q": {"type": "string"}}}"#;
        let tool = |name: &str, schema: &str| Tool::Function {
            name: name.to_owned(),
            description: None,
            parameters: RawJson::parse(schema.to_owned()).unwrap(),
            strict: None,
        };
        let mut req = base_request();
        req.system = vec![Part::Text("Be concise.".to_owned())];
        req.tools = vec![tool("save", loose), tool("search", plain)];

        let mut devin = req.clone();
        let adapted = adapt(&mut devin, &base_target(UpstreamKind::Devin));
        assert_eq!(adapted.notes, vec![Note::ToolSchemasNormalized]);
        let schemas: Vec<&str> = devin
            .tools
            .iter()
            .map(|tool| match tool {
                Tool::Function { parameters, .. } => parameters.as_str(),
                Tool::Custom { .. } | Tool::Hosted { .. } => "",
            })
            .collect();
        assert_eq!(
            schemas,
            [
                r#"{"type":"object","properties":{"due":{"anyOf":[{"type":"string"},{"type":"null"}]},"form":{"type":"string","enum":["line"]},"tags":{"type":"array","items":{}}}}"#,
                plain,
            ]
        );

        for upstream in [
            UpstreamKind::Messages,
            UpstreamKind::Responses,
            UpstreamKind::Chat,
        ] {
            let mut other = req.clone();
            let adapted = adapt(&mut other, &base_target(upstream));
            assert!(adapted.notes.is_empty(), "{upstream:?}");
            assert_eq!(other.tools, req.tools, "{upstream:?}");
        }
    }
}
