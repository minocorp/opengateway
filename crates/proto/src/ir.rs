use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::error::ErrorBody;
use crate::fields::Dropped;

#[derive(Debug, Default)]
pub(crate) struct Request {
    pub(crate) model: String,
    pub(crate) system: Vec<String>,
    pub(crate) items: Vec<Item>,
    pub(crate) tools: Vec<Tool>,
    pub(crate) search: Option<Search>,
    pub(crate) tool_choice: Option<ToolChoice>,
    pub(crate) parallel_tool_calls: Option<bool>,
    pub(crate) max_output_tokens: Option<u32>,
    pub(crate) temperature: Option<f64>,
    pub(crate) top_p: Option<f64>,
    pub(crate) stop: Vec<String>,
    pub(crate) effort: Option<String>,
    pub(crate) thinking: Option<Thinking>,
    pub(crate) format: Option<Format>,
    pub(crate) stream: bool,
    pub(crate) cache_key: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Decoded {
    pub(crate) request: Request,
    pub(crate) dropped: Dropped,
    pub(crate) reasoning: bool,
    pub(crate) namespaces: Namespaces,
    // The tools asked for that only the client's own vendor runs.
    pub(crate) hosted: Vec<String>,
    pub(crate) searches_tools: bool,
}

// Codex looks for the tools it did not declare with a tool of a type of its own, which other
// vendors get as a function.
// https://developers.openai.com/api/docs/guides/tools-tool-search
pub(crate) const TOOL_SEARCH: &str = "tool_search";

// Flat tool name to Codex's namespace and the name inside it.
pub(crate) type Namespaces = BTreeMap<String, (String, String)>;

#[derive(Debug)]
pub(crate) enum Item {
    User(Vec<Part>),
    Assistant(String),
    System(String),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}

#[derive(Debug)]
pub(crate) enum Part {
    Text(String),
    Image(Media),
    Document { media: Media, title: Option<String> },
}

#[derive(Debug)]
pub(crate) enum Media {
    Base64 { media_type: String, data: String },
    Url(String),
}

#[derive(Debug, Clone)]
pub(crate) struct ToolCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) arguments: String,
    pub(crate) custom: bool,
}

#[derive(Debug)]
pub(crate) struct ToolResult {
    pub(crate) id: String,
    pub(crate) parts: Vec<Part>,
    pub(crate) is_error: bool,
    pub(crate) custom: bool,
}

#[derive(Debug)]
pub(crate) struct Tool {
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) input: Input,
}

#[derive(Debug)]
pub(crate) enum Input {
    Json {
        schema: Option<Box<RawValue>>,
        strict: bool,
    },
    Text {
        format: Option<Box<RawValue>>,
    },
}

// The web search that the vendor runs by itself.
#[derive(Debug)]
pub(crate) enum Search {
    Anthropic {
        allowed_domains: Option<Vec<String>>,
        blocked_domains: Option<Vec<String>>,
        user_location: Option<Box<RawValue>>,
    },
    // As it was asked for: a limit that gets lost would let it reach further than it may.
    OpenAi(Box<RawValue>),
}

impl Request {
    // A tool declared again replaces the earlier one in its place.
    pub(crate) fn declare(&mut self, tool: Tool) {
        match self.tools.iter_mut().find(|old| old.name == tool.name) {
            Some(old) => *old = tool,
            None => self.tools.push(tool),
        }
    }

    pub(crate) fn lift_leading_system(&mut self) {
        let leading = self
            .items
            .iter()
            .take_while(|item| matches!(item, Item::System(_)))
            .count();
        for item in self.items.drain(..leading) {
            if let Item::System(text) = item {
                self.system.push(text);
            }
        }
    }
}

#[derive(Debug)]
pub(crate) enum ToolChoice {
    Auto,
    None,
    Required,
    Named(String),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Thinking {
    Adaptive,
    Enabled { budget_tokens: u32 },
    Disabled,
}

#[derive(Debug)]
pub(crate) struct Format {
    pub(crate) name: Option<String>,
    pub(crate) schema: Box<RawValue>,
    pub(crate) strict: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) id: String,
    pub(crate) model: String,
    pub(crate) output: Vec<Output>,
    pub(crate) stop: StopReason,
    pub(crate) usage: Usage,
}

#[derive(Debug)]
pub(crate) enum Output {
    Text(String),
    ToolCall(ToolCall),
    Searched(Searched),
}

// What the vendor searched the web for while it answered, and the pages the answer names.
#[derive(Debug, Clone, Default)]
pub(crate) struct Searched {
    pub(crate) queries: Vec<String>,
    pub(crate) pages: Vec<Page>,
}

#[derive(Debug, Clone)]
pub(crate) struct Page {
    pub(crate) url: String,
    pub(crate) title: String,
}

impl Searched {
    pub(crate) fn query(&self) -> String {
        self.queries.join(", ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopReason {
    EndTurn,
    MaxTokens,
    ToolUse,
    StopSequence,
    // With the vendor's explanation, where the answer itself does not hold it.
    Refusal(Option<String>),
    ContentFilter,
    ContextWindow,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Usage {
    pub(crate) input_uncached: u64,
    pub(crate) cache_read: u64,
    pub(crate) cache_write: u64,
    pub(crate) output: u64,
}

// One step of a streamed answer. `index` names a block from its start to its stop.
#[derive(Debug)]
pub(crate) enum Event {
    Start {
        id: String,
        model: String,
    },
    Text {
        index: u32,
    },
    Tool {
        index: u32,
        id: String,
        name: String,
        custom: bool,
    },
    Delta {
        index: u32,
        text: String,
    },
    Stop {
        index: u32,
    },
    Searched(Searched),
    Usage(Usage),
    End(StopReason),
    Error(ErrorBody),
}

// Anthropic accepts only these characters in a tool call id, and an id another vendor made up
// stays in the history of the conversation.
// https://platform.claude.com/docs/en/api/messages
pub(crate) fn call_id(id: String) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if id.chars().all(allowed) {
        id
    } else {
        id.replace(|c| !allowed(c), "_")
    }
}
