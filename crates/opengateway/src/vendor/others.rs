use axum::http::HeaderMap;
use serde_json::Value;

use super::{field, seconds};
use crate::decide::Trouble;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Offered {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) address: &'static str,
    // The first one steps in unless the owner chooses another.
    pub(crate) models: &'static [&'static str],
}

pub(crate) const READS: u64 = 1_000_000;
pub(crate) const UNKNOWN_READS: u64 = 200_000;

pub(crate) const OFFERED: [Offered; 4] = [
    // https://github.com/anomalyco/opencode/blob/dev/services/site/src/docs/content/console/go.mdx
    Offered {
        id: "opencode-go",
        name: "OpenCode Go",
        address: "https://opencode.ai/inference/go/anthropic",
        models: &[
            "glm-5.4",
            "glm-5.3",
            "kimi-k3.1-pro",
            "minimax-m4",
            "claude-haiku-5-5",
        ],
    },
    // https://www.kimi.com/code/docs/en/third-party-tools/claude-code.html
    Offered {
        id: "kimi",
        name: "Kimi",
        address: "https://api.kimi.ai/coding",
        models: &["k3.2-flash", "k3.1-pro"],
    },
    // https://platform.minimax.io/docs/api-reference/text-chat-anthropic
    Offered {
        id: "minimax",
        name: "MiniMax",
        address: "https://api.minimax.io/anthropic",
        models: &["MiniMax-M4", "MiniMax-M3.1-Flash"],
    },
    // https://docs.z.ai/devpack/tool/claude
    Offered {
        id: "zai",
        name: "Z.ai",
        address: "https://api.z.ai/api/anthropic",
        models: &["glm-5.4", "glm-5.3", "glm-5.3-flash"],
    },
];

const FIVE_HOURS: Option<u32> = Some(300);
const A_WEEK: Option<u32> = Some(10_080);

fn window(text: &str) -> Option<u32> {
    let text = text.to_ascii_lowercase();
    if text.contains("5 hour") || text.contains("5-hour") {
        FIVE_HOURS
    } else if text.contains("week") {
        A_WEEK
    } else {
        None
    }
}

// Z.ai writes its code into `code`, `type` or only in front of the message, as "[1308][...".
fn number(body: &Value) -> u32 {
    let of = |pointer: &str| {
        let value = body.pointer(pointer)?;
        value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .or_else(|| value.as_str()?.parse().ok())
    };
    let in_front = || {
        let message = field(body, "/error/message").strip_prefix('[')?;
        message.split(']').next()?.parse().ok()
    };
    of("/error/code")
        .or_else(|| of("/error/type"))
        .or_else(|| of("/base_resp/status_code"))
        .or_else(in_front)
        .unwrap_or_default()
}

pub(super) fn trouble(status: u16, headers: &HeaderMap, body: &Value, now: i64) -> Option<Trouble> {
    let message = field(body, "/error/message");
    let limit = |window_minutes, this_model| Trouble::Limit {
        until: seconds(headers, "retry-after").map(|after| now + after),
        window_minutes,
        this_model,
    };
    match field(body, "/error/type") {
        // https://github.com/anomalyco/opencode/blob/dev/packages/schema/src/go-refusal.ts
        "GoUsageLimitError" => {
            return Some(limit(window(field(body, "/metadata/limitName")), false));
        }
        "EntitlementError" => return Some(Trouble::Refused),
        // https://github.com/MoonshotAI/kimi-code/blob/main/packages/core/test/llm/errors.test.ts
        "access_terminated_error" | "exceeded_current_quota_error"
            if message.contains("usage limit") =>
        {
            return Some(limit(window(message), false));
        }
        _ => {}
    }
    // https://www.kimi.com/code/docs/en/kimi-code/error-reference.html
    if status == 429 && message.contains("reached your") && message.contains("usage limit") {
        return Some(limit(window(message), false));
    }
    match number(body) {
        // https://docs.z.ai/api-reference/api-code
        1304 | 1308 | 1310 | 1316..=1321 => Some(limit(window(message), false)),
        1113 => Some(Trouble::NoMoney),
        1309 | 1311 | 1313..=1315 => Some(Trouble::Refused),
        // The five hours of MiniMax count for some of its models only.
        // https://platform.minimax.io/docs/api-reference/errorcode
        2056 => Some(limit(FIVE_HOURS, true)),
        2067 => Some(limit(None, false)),
        1008 | 2053 => Some(Trouble::NoMoney),
        2057 | 2061 | 2068 => Some(Trouble::Refused),
        _ => None,
    }
}
