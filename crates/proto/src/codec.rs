use bytes::Bytes;

use crate::ir::Request;
use crate::reject::Rejection;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EncodeOptions {
    pub cache_key: Option<String>,
    pub default_max_output: Option<u32>,
    pub force_stream: bool,
    pub hoist_instructions: bool,
    pub max_tokens_field: MaxTokensField,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MaxTokensField {
    #[default]
    MaxCompletionTokens,
    MaxTokens,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub request: Request,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    pub body: Bytes,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Note {
    CacheTtlDefault,
    CacheScopeDropped,
    CacheRetentionDropped,
    ContextManagementDropped,
    PerTurnControlDropped,
    TaskBudgetDropped,
    VerbosityDropped,
    MetadataDropped,
    SafetyIdentifierDropped,
    ToolErrorFlagDropped,
    StreamForced,
    SystemPromptNormalized,
    ToolDescriptionsNormalized,
    ToolSchemasNormalized,
    HostedToolsDropped,
    CustomToolsWrapped,
    ForeignReasoningDropped,
    MidConvSystemFolded,
    EffortAdjusted,
    EffortDropped,
    ThinkingAdjusted,
    ThinkingDropped,
    FastDropped,
    StopDropped,
    MaxTokensClamped,
    MaxTokensDropped,
    SamplingDropped,
    UserDropped,
    HistoryMetadataDropped,
    ForeignHistoryDropped,
    ToolCallIdsNormalized,
    SchemaNameDefaulted,
    DocumentTitleDefaulted,
}

impl Note {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CacheTtlDefault => "cache ttl → target default",
            Self::CacheScopeDropped => "cache_control scope dropped for upstream",
            Self::CacheRetentionDropped => "prompt_cache_retention dropped for upstream",
            Self::ContextManagementDropped => "context_management hints dropped for upstream",
            Self::PerTurnControlDropped => "per-turn output_config dropped for upstream",
            Self::TaskBudgetDropped => "task_budget hint dropped for upstream",
            Self::VerbosityDropped => "verbosity hint dropped for upstream",
            Self::MetadataDropped => "metadata dropped for upstream",
            Self::SafetyIdentifierDropped => "safety_identifier dropped for upstream",
            Self::ToolErrorFlagDropped => "tool_result is_error → not representable, content kept",
            Self::StreamForced => "stream forced by upstream",
            Self::SystemPromptNormalized => "system prompt normalized for upstream",
            Self::ToolDescriptionsNormalized => "tool descriptions normalized for upstream",
            Self::ToolSchemasNormalized => "tool schemas normalized for upstream",
            Self::HostedToolsDropped => "hosted tools dropped for upstream",
            Self::CustomToolsWrapped => "custom tools wrapped as function tools",
            Self::ForeignReasoningDropped => "foreign reasoning dropped for upstream",
            Self::MidConvSystemFolded => "mid-conversation system folded into user message",
            Self::EffortAdjusted => "effort adjusted to nearest supported level",
            Self::EffortDropped => "effort dropped for upstream",
            Self::ThinkingAdjusted => "thinking adjusted for upstream",
            Self::ThinkingDropped => "thinking dropped for upstream",
            Self::FastDropped => "fast mode dropped for upstream",
            Self::StopDropped => "stop sequences dropped for upstream",
            Self::MaxTokensClamped => "max_output_tokens clamped to model limit",
            Self::MaxTokensDropped => "max_output_tokens dropped for upstream",
            Self::SamplingDropped => "sampling parameter dropped for upstream",
            Self::UserDropped => "user field dropped for upstream",
            Self::HistoryMetadataDropped => "foreign history metadata dropped for upstream",
            Self::ForeignHistoryDropped => "upstream-specific history items dropped",
            Self::ToolCallIdsNormalized => "tool call ids normalized for upstream",
            Self::SchemaNameDefaulted => "structured output name defaulted for upstream",
            Self::DocumentTitleDefaulted => "document filename defaulted for upstream",
        }
    }
}

pub type DecodeResult = Result<Decoded, Rejection>;
pub type EncodeResult = Result<Encoded, Rejection>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("invalid json: {0}")]
    Json(String),
    #[error("unexpected event: {0}")]
    Event(String),
}

impl From<serde_json::Error> for DecodeError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error.to_string())
    }
}
