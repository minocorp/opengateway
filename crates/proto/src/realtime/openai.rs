use serde::Deserialize;

use super::{FrameEvent, RealtimeUsage};

#[derive(Deserialize)]
struct ServerFrame {
    #[serde(rename = "type")]
    kind: Option<String>,
    response: Option<ResponseObj>,
    error: Option<ErrorObj>,
}

#[derive(Deserialize)]
struct ResponseObj {
    usage: Option<UsageObj>,
}

#[derive(Deserialize)]
struct UsageObj {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    input_token_details: Option<InputDetails>,
    output_token_details: Option<OutputDetails>,
}

#[derive(Deserialize)]
struct InputDetails {
    #[serde(rename = "text_tokens", default)]
    text: u64,
    #[serde(rename = "audio_tokens", default)]
    audio: u64,
    #[serde(rename = "cached_tokens", default)]
    cached: u64,
}

#[derive(Deserialize)]
struct OutputDetails {
    #[serde(rename = "text_tokens", default)]
    text: u64,
    #[serde(rename = "audio_tokens", default)]
    audio: u64,
}

#[derive(Deserialize)]
struct ErrorObj {
    code: Option<String>,
    message: Option<String>,
}

pub fn tap_server_frame(text: &str) -> FrameEvent {
    let Ok(frame) = serde_json::from_str::<ServerFrame>(text) else {
        return FrameEvent::None;
    };
    match frame.kind.as_deref() {
        Some("response.done") => {
            let Some(usage) = frame.response.and_then(|resp| resp.usage) else {
                return FrameEvent::None;
            };
            let in_details = usage.input_token_details;
            let out_details = usage.output_token_details;
            FrameEvent::Usage(RealtimeUsage {
                input_text: in_details.as_ref().map_or(0, |d| d.text),
                input_audio: in_details.as_ref().map_or(0, |d| d.audio),
                cache_read: in_details.as_ref().map_or(0, |d| d.cached),
                output_text: out_details.as_ref().map_or(0, |d| d.text),
                output_audio: out_details.as_ref().map_or(0, |d| d.audio),
                input_total: usage.input_tokens,
                output_total: usage.output_tokens,
            })
        }
        Some("error") => {
            if let Some(err) = frame.error {
                let code = err.code.unwrap_or_default();
                if matches!(
                    code.as_str(),
                    "rate_limit_exceeded" | "insufficient_quota" | "usage_limit_reached"
                ) {
                    return FrameEvent::LimitError {
                        code,
                        message: err.message.unwrap_or_default(),
                    };
                }
            }
            FrameEvent::None
        }
        _ => FrameEvent::None,
    }
}
