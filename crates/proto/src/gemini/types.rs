use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::raw::RawJson;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RequestIn {
    #[serde(default)]
    pub(super) contents: Vec<ContentIn>,
    #[serde(alias = "system_instruction")]
    pub(super) system_instruction: Option<ContentIn>,
    #[serde(default)]
    pub(super) tools: Vec<ToolIn>,
    #[serde(alias = "tool_config")]
    pub(super) tool_config: Option<ToolConfigIn>,
    #[serde(alias = "generation_config")]
    pub(super) generation_config: Option<GenerationConfigIn>,
    #[serde(alias = "cached_content")]
    pub(super) cached_content: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ContentIn {
    pub(super) role: Option<String>,
    #[serde(default)]
    pub(super) parts: Vec<PartIn>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PartIn {
    pub(super) text: Option<String>,
    pub(super) thought: Option<bool>,
    #[serde(alias = "thought_signature")]
    pub(super) thought_signature: Option<String>,
    #[serde(alias = "inline_data")]
    pub(super) inline_data: Option<InlineDataIn>,
    #[serde(alias = "file_data")]
    pub(super) file_data: Option<FileDataIn>,
    #[serde(alias = "function_call")]
    pub(super) function_call: Option<FunctionCallIn>,
    #[serde(alias = "function_response")]
    pub(super) function_response: Option<FunctionResponseIn>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InlineDataIn {
    #[serde(alias = "mime_type")]
    pub(super) mime_type: String,
    pub(super) data: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileDataIn {
    #[serde(alias = "mime_type")]
    pub(super) mime_type: Option<String>,
    #[serde(alias = "file_uri")]
    pub(super) file_uri: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionCallIn {
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) args: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionResponseIn {
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) response: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ToolIn {
    #[serde(default, alias = "function_declarations")]
    pub(super) function_declarations: Vec<FunctionDeclarationIn>,
    #[serde(alias = "google_search")]
    pub(super) google_search: Option<Value>,
    #[serde(alias = "code_execution")]
    pub(super) code_execution: Option<Value>,
    #[serde(alias = "url_context")]
    pub(super) url_context: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionDeclarationIn {
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) parameters: Option<RawJson>,
    #[serde(alias = "parameters_json_schema")]
    pub(super) parameters_json_schema: Option<RawJson>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ToolConfigIn {
    #[serde(alias = "function_calling_config")]
    pub(super) function_calling_config: Option<FunctionCallingConfigIn>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionCallingConfigIn {
    pub(super) mode: Option<String>,
    #[serde(default, alias = "allowed_function_names")]
    pub(super) allowed_function_names: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GenerationConfigIn {
    #[serde(alias = "max_output_tokens")]
    pub(super) max_output_tokens: Option<u32>,
    pub(super) temperature: Option<f64>,
    #[serde(alias = "top_p")]
    pub(super) top_p: Option<f64>,
    #[serde(default, alias = "stop_sequences")]
    pub(super) stop_sequences: Vec<String>,
    #[serde(alias = "response_mime_type")]
    pub(super) response_mime_type: Option<String>,
    #[serde(alias = "response_schema")]
    pub(super) response_schema: Option<RawJson>,
    #[serde(alias = "response_json_schema")]
    pub(super) response_json_schema: Option<RawJson>,
    #[serde(alias = "thinking_config")]
    pub(super) thinking_config: Option<ThinkingConfigIn>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ThinkingConfigIn {
    #[serde(alias = "thinking_budget")]
    pub(super) thinking_budget: Option<i32>,
    #[serde(alias = "thinking_level")]
    pub(super) thinking_level: Option<String>,
    #[serde(alias = "include_thoughts")]
    pub(super) include_thoughts: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RequestOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) system_instruction: Option<ContentOut<'a>>,
    pub(super) contents: Vec<ContentOut<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) tools: Vec<ToolOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_config: Option<ToolConfigOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) generation_config: Option<GenerationConfigOut<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ContentOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) role: Option<&'static str>,
    pub(super) parts: Vec<PartOut<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PartOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) text: Option<std::borrow::Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) thought: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) thought_signature: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) inline_data: Option<InlineDataOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) file_data: Option<FileDataOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) function_call: Option<FunctionCallOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) function_response: Option<FunctionResponseOut<'a>>,
}

impl<'a> PartOut<'a> {
    pub(super) fn text(text: impl Into<std::borrow::Cow<'a, str>>) -> Self {
        Self {
            text: Some(text.into()),
            thought: None,
            thought_signature: None,
            inline_data: None,
            file_data: None,
            function_call: None,
            function_response: None,
        }
    }

    pub(super) fn thought(text: &'a str, signature: Option<&'a str>) -> Self {
        Self {
            text: Some(std::borrow::Cow::Borrowed(text)),
            thought: Some(true),
            thought_signature: signature,
            inline_data: None,
            file_data: None,
            function_call: None,
            function_response: None,
        }
    }

    pub(super) fn inline_data(mime_type: &'a str, data: &'a str) -> Self {
        Self {
            text: None,
            thought: None,
            thought_signature: None,
            inline_data: Some(InlineDataOut { mime_type, data }),
            file_data: None,
            function_call: None,
            function_response: None,
        }
    }

    pub(super) fn file_data(file_uri: &'a str, mime_type: Option<&'a str>) -> Self {
        Self {
            text: None,
            thought: None,
            thought_signature: None,
            inline_data: None,
            file_data: Some(FileDataOut {
                mime_type,
                file_uri,
            }),
            function_call: None,
            function_response: None,
        }
    }

    pub(super) fn function_call(id: Option<&'a str>, name: &'a str, args: Value) -> Self {
        Self {
            text: None,
            thought: None,
            thought_signature: None,
            inline_data: None,
            file_data: None,
            function_call: Some(FunctionCallOut { id, name, args }),
            function_response: None,
        }
    }

    pub(super) fn function_response(id: Option<&'a str>, name: &'a str, response: Value) -> Self {
        Self {
            text: None,
            thought: None,
            thought_signature: None,
            inline_data: None,
            file_data: None,
            function_call: None,
            function_response: Some(FunctionResponseOut { id, name, response }),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InlineDataOut<'a> {
    pub(super) mime_type: &'a str,
    pub(super) data: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileDataOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) mime_type: Option<&'a str>,
    pub(super) file_uri: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionCallOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) id: Option<&'a str>,
    pub(super) name: &'a str,
    pub(super) args: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionResponseOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) id: Option<&'a str>,
    pub(super) name: &'a str,
    pub(super) response: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ToolOut<'a> {
    pub(super) function_declarations: Vec<FunctionDeclarationOut<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionDeclarationOut<'a> {
    pub(super) name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<&'a str>,
    pub(super) parameters: &'a RawJson,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ToolConfigOut<'a> {
    pub(super) function_calling_config: FunctionCallingConfigOut<'a>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FunctionCallingConfigOut<'a> {
    pub(super) mode: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) allowed_function_names: Vec<&'a str>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GenerationConfigOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) top_p: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) stop_sequences: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) response_mime_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) response_json_schema: Option<&'a RawJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) thinking_config: Option<ThinkingConfigOut>,
}

impl GenerationConfigOut<'_> {
    pub(super) fn is_empty(&self) -> bool {
        self.max_output_tokens.is_none()
            && self.temperature.is_none()
            && self.top_p.is_none()
            && self.stop_sequences.is_empty()
            && self.response_mime_type.is_none()
            && self.response_json_schema.is_none()
            && self.thinking_config.is_none()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ThinkingConfigOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) thinking_budget: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) thinking_level: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) include_thoughts: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ResponseIn {
    pub(super) response_id: Option<String>,
    pub(super) model_version: Option<String>,
    #[serde(default)]
    pub(super) candidates: Vec<CandidateIn>,
    pub(super) usage_metadata: Option<UsageMetadataIn>,
    pub(super) error: Option<GeminiErrorIn>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CandidateIn {
    pub(super) content: Option<ContentIn>,
    pub(super) finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct UsageMetadataIn {
    #[serde(rename = "promptTokenCount", default)]
    pub(super) prompt: u64,
    #[serde(rename = "cachedContentTokenCount", default)]
    pub(super) cached: u64,
    #[serde(rename = "candidatesTokenCount", default)]
    pub(super) candidates: u64,
    #[serde(rename = "thoughtsTokenCount")]
    pub(super) thoughts: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GeminiErrorIn {
    pub(super) code: Option<u16>,
    pub(super) message: Option<String>,
    pub(super) status: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ResponseOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) response_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) model_version: Option<&'a str>,
    pub(super) candidates: Vec<CandidateOut<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) usage_metadata: Option<UsageMetadataOut>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CandidateOut<'a> {
    pub(super) index: u32,
    pub(super) content: ContentOut<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) finish_reason: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub(super) struct UsageMetadataOut {
    #[serde(rename = "promptTokenCount")]
    pub(super) prompt: u64,
    #[serde(
        rename = "cachedContentTokenCount",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) cached: Option<u64>,
    #[serde(rename = "candidatesTokenCount")]
    pub(super) candidates: u64,
    #[serde(rename = "thoughtsTokenCount", skip_serializing_if = "Option::is_none")]
    pub(super) thoughts: Option<u64>,
    #[serde(rename = "totalTokenCount")]
    pub(super) total: u64,
}
