use serde::Deserialize;

use super::{FrameEvent, RealtimeUsage};

#[derive(Deserialize)]
struct ClientSetupFrame {
    setup: Option<SetupObj>,
}

#[derive(Deserialize)]
struct SetupObj {
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerFrame {
    usage_metadata: Option<UsageMetadata>,
}

#[derive(Deserialize)]
struct UsageMetadata {
    #[serde(rename = "promptTokenCount", default)]
    prompt: u64,
    #[serde(rename = "cachedContentTokenCount", default)]
    cached: u64,
    #[serde(rename = "responseTokenCount", default)]
    response: u64,
    #[serde(rename = "candidatesTokenCount", default)]
    candidates: u64,
}

pub fn peek_setup_model(text: &str) -> Option<String> {
    let frame: ClientSetupFrame = serde_json::from_str(text).ok()?;
    let model = frame.setup?.model?;
    Some(model.strip_prefix("models/").unwrap_or(&model).to_owned())
}

pub fn tap_server_frame(text: &str) -> FrameEvent {
    let Ok(frame) = serde_json::from_str::<ServerFrame>(text) else {
        return FrameEvent::None;
    };
    let Some(usage) = frame.usage_metadata else {
        return FrameEvent::None;
    };
    let output_total = if usage.response > 0 {
        usage.response
    } else {
        usage.candidates
    };
    FrameEvent::Usage(RealtimeUsage {
        input_text: usage.prompt.saturating_sub(usage.cached),
        input_audio: 0,
        cache_read: usage.cached,
        output_text: output_total,
        output_audio: 0,
        input_total: usage.prompt,
        output_total,
    })
}
