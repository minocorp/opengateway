use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::ir::Usage;

#[derive(Serialize)]
pub(super) struct Request<'a> {
    pub(super) model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) instructions: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) tools: Vec<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reasoning: Option<Reasoning<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) text: Option<Text<'a>>,
    pub(super) store: bool,
    pub(super) stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) prompt_cache_key: Option<&'a str>,
    pub(super) input: Vec<Item<'a>>,
}

#[derive(Serialize)]
pub(super) struct Reasoning<'a> {
    pub(super) effort: &'a str,
}

#[derive(Serialize)]
pub(super) struct Text<'a> {
    pub(super) format: Format<'a>,
}

#[derive(Serialize)]
pub(super) struct Format<'a> {
    #[serde(rename = "type")]
    pub(super) kind: &'static str,
    pub(super) name: &'a str,
    pub(super) schema: &'a RawValue,
    pub(super) strict: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Tool<'a> {
    Function {
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<&'a str>,
        parameters: Option<Cow<'a, RawValue>>,
        strict: bool,
    },
    Custom {
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<&'a RawValue>,
    },
    WebSearch {
        filters: Filters<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        user_location: Option<&'a RawValue>,
    },
}

#[derive(Serialize)]
pub(super) struct Filters<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) allowed_domains: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) blocked_domains: Option<&'a [String]>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Item<'a> {
    Message {
        role: &'static str,
        content: Vec<Part<'a>>,
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        arguments: &'a str,
    },
    FunctionCallOutput {
        call_id: &'a str,
        output: Vec<Part<'a>>,
    },
    CustomToolCall {
        call_id: &'a str,
        name: &'a str,
        input: &'a str,
    },
    CustomToolCallOutput {
        call_id: &'a str,
        output: Vec<Part<'a>>,
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Part<'a> {
    InputText {
        text: &'a str,
    },
    OutputText {
        text: &'a str,
    },
    InputImage {
        image_url: String,
    },
    InputFile {
        #[serde(skip_serializing_if = "Option::is_none")]
        file_data: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        file_url: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        filename: Option<&'a str>,
    },
}

#[derive(Deserialize)]
pub(super) struct Answer {
    #[serde(default)]
    pub(super) id: String,
    #[serde(default)]
    pub(super) model: String,
    pub(super) status: Option<String>,
    #[serde(default)]
    pub(super) output: Vec<AnswerItem>,
    pub(super) incomplete_details: Option<IncompleteDetails>,
    pub(super) error: Option<Error>,
    pub(super) usage: Option<AnswerUsage>,
}

#[derive(Deserialize)]
pub(super) struct AnswerItem {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) content: Option<Vec<AnswerPart>>,
    #[serde(default)]
    pub(super) call_id: String,
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) arguments: String,
    #[serde(default)]
    pub(super) input: String,
    pub(super) action: Option<Action>,
}

#[derive(Deserialize)]
pub(super) struct Action {
    #[serde(rename = "type", default)]
    pub(super) kind: String,
    pub(super) query: Option<String>,
    pub(super) queries: Option<Vec<String>>,
    pub(super) url: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct AnswerPart {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) text: Option<String>,
    pub(super) refusal: Option<String>,
    pub(super) annotations: Option<Vec<Annotation>>,
}

#[derive(Deserialize)]
pub(super) struct Annotation {
    pub(super) url: Option<String>,
    pub(super) title: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct IncompleteDetails {
    pub(super) reason: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Error {
    pub(super) code: Option<String>,
    pub(super) message: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct AnswerUsage {
    input_tokens: u64,
    input_tokens_details: Option<InputDetails>,
    output_tokens: u64,
}

#[derive(Deserialize)]
struct InputDetails {
    #[serde(default)]
    cached_tokens: u64,
    cache_write_tokens: Option<u64>,
}

impl From<AnswerUsage> for Usage {
    fn from(wire: AnswerUsage) -> Self {
        let (cache_read, cache_write) = wire.input_tokens_details.map_or((0, 0), |details| {
            (
                details.cached_tokens,
                details.cache_write_tokens.unwrap_or(0),
            )
        });
        Self {
            input_uncached: wire
                .input_tokens
                .saturating_sub(cache_read)
                .saturating_sub(cache_write),
            cache_read,
            cache_write,
            output: wire.output_tokens,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct StreamEvent {
    #[serde(rename = "type")]
    pub(super) kind: String,
    #[serde(default)]
    pub(super) output_index: u32,
    #[serde(default)]
    pub(super) content_index: u32,
    pub(super) delta: Option<String>,
    pub(super) item: Option<AnswerItem>,
    pub(super) part: Option<AnswerPart>,
    pub(super) response: Option<Answer>,
    pub(super) arguments: Option<String>,
    pub(super) input: Option<String>,
    pub(super) code: Option<String>,
    pub(super) message: Option<String>,
}
