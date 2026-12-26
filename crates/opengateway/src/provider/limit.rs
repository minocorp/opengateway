use http::HeaderMap;
use serde_json::Value;

use super::devin;
use super::{Kind, Method, Provider};
use crate::clock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    Account,
    Family(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Limit {
    pub(crate) scope: Scope,
    pub(crate) reset_at: Option<i64>,
}

impl Scope {
    pub(crate) fn covers(&self, model: &str) -> bool {
        match self {
            Self::Account => true,
            Self::Family(family) => model.contains(family.as_str()),
        }
    }
}

const OPENAI_QUOTA_CODES: [&str; 5] = [
    "insufficient_quota",
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
];

const DEVIN_QUOTA_EXHAUSTED: &str = "usage quota has been exhausted";

const GO_USAGE_LIMIT: &str = "GoUsageLimitError";
const GO_BALANCE: &str = "go_balance";

const ZAI_QUOTA_CODES: [&str; 8] = [
    "1308", "1310", "1316", "1317", "1318", "1319", "1320", "1321",
];

// https://platform.minimax.io/docs/api-reference/errorcode
const MINIMAX_QUOTA_CODES: [&str; 3] = ["1008", "2053", "2056"];

// https://www.alibabacloud.com/help/en/model-studio/coding-plan-faq
const ALIBABA_PLAN_LIMITS: [&str; 4] = [
    "hour allocated quota exceeded",
    "week allocated quota exceeded",
    "month allocated quota exceeded",
    "usage allocated quota exceeded",
];

const COPILOT_QUOTA_CODES: [&str; 3] = [
    "quota_exceeded",
    "premium_request_quota_exceeded",
    "usage_limit_reached",
];

// https://openrouter.ai/docs/api_reference/limits
const OPENROUTER_IN_FLIGHT_BUDGET: &str = "openrouter_in_flight_budget";

pub(crate) fn limit_signal(
    kind: Kind,
    status: u16,
    headers: &HeaderMap,
    body: Option<&Value>,
) -> Option<Limit> {
    let error = body.and_then(|body| body.get("error"));
    let text = |key: &str| error.and_then(|e| e.get(key)).and_then(Value::as_str);
    let account = |reset_at| {
        Some(Limit {
            scope: Scope::Account,
            reset_at,
        })
    };
    match (kind.provider(), kind.method()) {
        (Provider::Anthropic, Method::Oauth | Method::SetupToken) => {
            let rejected =
                header(headers, "anthropic-ratelimit-unified-status") == Some("rejected");
            (status == 429 && rejected).then(|| Limit {
                scope: claim_scope(header(
                    headers,
                    "anthropic-ratelimit-unified-representative-claim",
                )),
                reset_at: header(headers, "anthropic-ratelimit-unified-reset")
                    .and_then(|value| value.parse().ok()),
            })
        }
        (Provider::Anthropic, _) => {
            let spend_cap = error
                .and_then(|e| e.pointer("/details/error_code"))
                .and_then(Value::as_str)
                == Some("enforced_spend_limit_reached");
            let usage_cap = text("message")
                .is_some_and(|m| m.starts_with("You have reached your specified API usage limits"));
            ((status == 429 && spend_cap) || (status == 400 && usage_cap))
                .then_some(())
                .and_then(|()| account(None))
        }
        (Provider::OpenAi, Method::Codex) => (status == 429
            && text("type") == Some("usage_limit_reached"))
        .then_some(())
        .and_then(|()| {
            account(
                error
                    .and_then(|e| e.get("resets_at"))
                    .and_then(Value::as_i64),
            )
        }),
        (Provider::OpenAi, Method::Siwc) => (status == 429
            && text("code") == Some("subscription_sharing_usage_limit_exceeded"))
        .then_some(())
        .and_then(|()| account(None)),
        (Provider::OpenAi, _) => text("code")
            .or_else(|| text("type"))
            .is_some_and(|code| OPENAI_QUOTA_CODES.contains(&code))
            .then_some(())
            .and_then(|()| account(None)),
        (Provider::Copilot, _) => {
            let quota_code = text("code")
                .or_else(|| text("type"))
                .is_some_and(|code| COPILOT_QUOTA_CODES.contains(&code));
            (status == 402 || (status == 429 && quota_code))
                .then_some(())
                .and_then(|()| account(None))
        }
        (Provider::Zai, Method::Plan) => {
            let code = error_code_string(error);
            (status == 429 && code.is_some_and(|code| ZAI_QUOTA_CODES.contains(&code.as_str())))
                .then_some(())
                .and_then(|()| account(None))
        }
        (Provider::Minimax, _) => {
            let code = error_code_string(error).or_else(|| {
                body.and_then(|b| b.pointer("/base_resp/status_code"))
                    .and_then(value_as_code)
            });
            let quota_code = code.is_some_and(|code| MINIMAX_QUOTA_CODES.contains(&code.as_str()));
            (status == 402 || (matches!(status, 400 | 429) && quota_code))
                .then_some(())
                .and_then(|()| account(None))
        }
        (Provider::Alibaba, Method::Plan) => {
            let message = text("message").unwrap_or_default().to_ascii_lowercase();
            let limited = ALIBABA_PLAN_LIMITS
                .iter()
                .any(|phrase| message.contains(phrase));
            (status == 429 && limited)
                .then_some(())
                .and_then(|()| account(None))
        }
        (Provider::Devin, _) => {
            let code =
                text("code").or_else(|| body.and_then(|b| b.get("code")).and_then(Value::as_str));
            let message = text("message")
                .or_else(|| body.and_then(|b| b.get("message")).and_then(Value::as_str));
            let rate_limited = matches!(status, 200 | 429) && code == Some("resource_exhausted");
            let quota_exhausted = matches!(status, 200 | 400)
                && code == Some("failed_precondition")
                && message.is_some_and(|m| m.to_ascii_lowercase().contains(DEVIN_QUOTA_EXHAUSTED));
            (rate_limited || quota_exhausted)
                .then_some(())
                .and_then(|()| {
                    let reset_at = message
                        .and_then(devin::parse_reset_in_secs)
                        .map(|secs| clock::now().saturating_add(secs));
                    account(reset_at)
                })
        }
        // Go refuses with GoUsageLimitError at a 5-hour, weekly or monthly limit, and with 402
        // when Use balance is on but the balance it falls back to is empty.
        // https://github.com/anomalyco/opencode/blob/dev/packages/schema/src/go-refusal.ts
        (Provider::Opencode, Method::Plan) => {
            let go_limit = status == 429 && text("type") == Some(GO_USAGE_LIMIT);
            let balance_empty = status == 402
                && body
                    .and_then(|b| b.pointer("/metadata/source"))
                    .and_then(Value::as_str)
                    == Some(GO_BALANCE);
            (go_limit || balance_empty)
                .then_some(())
                .and_then(|()| account(None))
        }
        (Provider::Opencode, Method::Key) => {
            (status == 402).then_some(()).and_then(|()| account(None))
        }
        // OpenRouter returns 402 for exhausted credits or key limits, and also transiently for
        // openrouter_in_flight_budget while concurrent requests settle.
        // https://openrouter.ai/docs/api_reference/limits
        (Provider::Openrouter, _) => {
            let transient_in_flight = error
                .and_then(|e| e.pointer("/metadata/limit_source"))
                .and_then(Value::as_str)
                == Some(OPENROUTER_IN_FLIGHT_BUDGET);
            (status == 402 && !transient_in_flight)
                .then_some(())
                .and_then(|()| account(None))
        }
        // DeepSeek, Fireworks and Together return 402 when account balance is exhausted.
        // https://api-docs.deepseek.com/quick_start/error_codes/
        // https://docs.fireworks.ai/tools-sdks/anthropic-compatibility
        // https://docs.together.ai/docs/inference/messages-api
        (
            Provider::Deepseek
            | Provider::Fireworks
            | Provider::Together
            | Provider::Typesafe
            | Provider::Liquid
            | Provider::Perplexity,
            _,
        ) => (status == 402).then_some(()).and_then(|()| account(None)),
        (Provider::Cloudflare, _) => {
            let quota_err = body
                .and_then(|b| b.get("errors"))
                .and_then(Value::as_array)
                .is_some_and(|errs| {
                    errs.iter().any(|e| {
                        e.get("message")
                            .and_then(Value::as_str)
                            .is_some_and(|m| m.to_ascii_lowercase().contains("neuron"))
                    })
                });
            (status == 429 && quota_err)
                .then_some(())
                .and_then(|()| account(None))
        }
        (
            Provider::Zai
            | Provider::Moonshot
            | Provider::Alibaba
            | Provider::Opencode
            | Provider::Xai
            | Provider::Google
            | Provider::Mistral
            | Provider::Groq
            | Provider::Cerebras
            | Provider::Custom,
            _,
        ) => None,
    }
}

fn error_code_string(error: Option<&Value>) -> Option<String> {
    error.and_then(|e| e.get("code")).and_then(value_as_code)
}

fn value_as_code(value: &Value) -> Option<String> {
    match value {
        Value::String(code) => Some(code.clone()),
        Value::Number(code) => Some(code.to_string()),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn claim_scope(claim: Option<&str>) -> Scope {
    match claim.and_then(|claim| claim.strip_prefix("seven_day_")) {
        Some("overage_included") | None => Scope::Account,
        Some(family) => Scope::Family(family.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;
    use serde_json::json;

    use super::*;

    fn kind(provider: Provider, method: Method) -> Kind {
        Kind::new(provider, method).unwrap()
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn claude_plan_limit_reads_reset_and_family_scope() {
        let h = headers(&[
            ("anthropic-ratelimit-unified-status", "rejected"),
            ("anthropic-ratelimit-unified-reset", "1700000000"),
            (
                "anthropic-ratelimit-unified-representative-claim",
                "seven_day_opus",
            ),
        ]);
        let limit = limit_signal(kind(Provider::Anthropic, Method::Oauth), 429, &h, None).unwrap();
        assert_eq!(limit.reset_at, Some(1_700_000_000));
        assert!(limit.scope.covers("claude-opus-5-5"));
        assert!(!limit.scope.covers("claude-sonnet-5-5"));
    }

    #[test]
    fn plain_429_without_unified_headers_is_not_a_limit() {
        let none = limit_signal(
            kind(Provider::Anthropic, Method::Oauth),
            429,
            &HeaderMap::new(),
            None,
        );
        assert_eq!(none, None);
    }

    #[test]
    fn codex_usage_limit_carries_resets_at() {
        let body = json!({"error": {"type": "usage_limit_reached", "resets_at": 1_700_000_100}});
        let limit = limit_signal(
            kind(Provider::OpenAi, Method::Codex),
            429,
            &HeaderMap::new(),
            Some(&body),
        )
        .unwrap();
        assert_eq!(limit.reset_at, Some(1_700_000_100));
    }

    #[test]
    fn siwc_limit_has_no_reset() {
        let body = json!({"error": {"code": "subscription_sharing_usage_limit_exceeded"}});
        let limit = limit_signal(
            kind(Provider::OpenAi, Method::Siwc),
            429,
            &HeaderMap::new(),
            Some(&body),
        )
        .unwrap();
        assert_eq!(limit.reset_at, None);
    }

    #[test]
    fn openai_rate_limit_is_not_quota() {
        let body = json!({"error": {"code": "rate_limit_exceeded", "type": "requests"}});
        assert_eq!(
            limit_signal(
                kind(Provider::OpenAi, Method::Key),
                429,
                &HeaderMap::new(),
                Some(&body)
            ),
            None
        );
    }

    #[test]
    fn zai_quota_codes_accept_string_or_number() {
        let zai = kind(Provider::Zai, Method::Plan);
        let string = json!({"error": {"code": "1310"}});
        let number = json!({"error": {"code": 1308}});
        let transient = json!({"error": {"code": "1302"}});
        assert!(limit_signal(zai, 429, &HeaderMap::new(), Some(&string)).is_some());
        assert!(limit_signal(zai, 429, &HeaderMap::new(), Some(&number)).is_some());
        assert!(limit_signal(zai, 429, &HeaderMap::new(), Some(&transient)).is_none());
    }

    #[test]
    fn opencode_go_limit_and_empty_fallback_balance_block_the_account() {
        let go = kind(Provider::Opencode, Method::Plan);
        let limited = json!({
            "type": "error",
            "error": {"type": "GoUsageLimitError", "message": "OpenCode Go usage limit reached"},
            "metadata": {"workspace": "wrk_1", "limitName": "weekly", "product": "go"}
        });
        let limit = limit_signal(go, 429, &HeaderMap::new(), Some(&limited)).unwrap();
        assert_eq!(limit.scope, Scope::Account);
        assert_eq!(limit.reset_at, None);

        let balance = json!({
            "type": "error",
            "error": {"type": "CreditsError", "message": "Insufficient balance"},
            "metadata": {"source": "go_balance"}
        });
        assert!(limit_signal(go, 402, &HeaderMap::new(), Some(&balance)).is_some());
    }

    #[test]
    fn opencode_go_entitlement_and_rate_limits_are_not_usage_limits() {
        let go = kind(Provider::Opencode, Method::Plan);
        let entitlement = json!({
            "type": "error",
            "error": {"type": "EntitlementError", "message": "OpenCode Go subscription required."}
        });
        let rate =
            json!({"type": "error", "error": {"type": "RateLimitError", "message": "slow down"}});
        let api_balance =
            json!({"error": {"type": "CreditsError"}, "metadata": {"source": "balance"}});
        assert_eq!(
            limit_signal(go, 403, &HeaderMap::new(), Some(&entitlement)),
            None
        );
        assert_eq!(limit_signal(go, 429, &HeaderMap::new(), Some(&rate)), None);
        assert_eq!(
            limit_signal(go, 402, &HeaderMap::new(), Some(&api_balance)),
            None
        );
    }

    #[test]
    fn devin_usage_quota_exhaustion_triggers_untimed_limit() {
        let devin = kind(Provider::Devin, Method::Oauth);
        let message = "Your weekly usage quota has been exhausted. Visit https://app.devin.ai/settings/usage to purchase on-demand usage or turn on auto-reload";
        let http = json!({"code": "failed_precondition", "message": message});
        let limit = limit_signal(devin, 400, &HeaderMap::new(), Some(&http)).unwrap();
        assert_eq!(limit.scope, Scope::Account);
        assert_eq!(limit.reset_at, None);

        let stream = json!({"error": {"code": "failed_precondition", "message": message}});
        assert_eq!(
            limit_signal(devin, 200, &HeaderMap::new(), Some(&stream)),
            Some(limit)
        );
    }

    #[test]
    fn devin_other_failed_preconditions_are_not_limits() {
        let devin = kind(Provider::Devin, Method::Oauth);
        let other = json!({"code": "failed_precondition", "message": "conversation is too long"});
        assert_eq!(
            limit_signal(devin, 400, &HeaderMap::new(), Some(&other)),
            None
        );
        let wrong_status = json!({
            "code": "failed_precondition",
            "message": "Your weekly usage quota has been exhausted."
        });
        assert_eq!(
            limit_signal(devin, 503, &HeaderMap::new(), Some(&wrong_status)),
            None
        );
    }

    #[test]
    fn devin_resource_exhausted_triggers_limit_with_parsed_reset() {
        let devin = kind(Provider::Devin, Method::Oauth);
        let body = json!({
            "error": {
                "code": "resource_exhausted",
                "message": "Reached free model rate limit. Your limit will reset in 20 minutes."
            }
        });
        let limit = limit_signal(devin, 200, &HeaderMap::new(), Some(&body)).unwrap();
        assert_eq!(limit.scope, Scope::Account);
        assert!(limit.reset_at.is_some());

        let transient = json!({"error": {"code": "unavailable", "message": "try again"}});
        assert_eq!(
            limit_signal(devin, 503, &HeaderMap::new(), Some(&transient)),
            None
        );
    }

    #[test]
    fn copilot_quota_limit_blocks_while_generic_rate_limit_does_not() {
        let copilot = kind(Provider::Copilot, Method::Oauth);
        let exhausted = json!({"error": {"code": "quota_exceeded", "message": "Monthly premium request quota exhausted"}});
        assert!(limit_signal(copilot, 402, &HeaderMap::new(), Some(&exhausted)).is_some());
        assert!(limit_signal(copilot, 429, &HeaderMap::new(), Some(&exhausted)).is_some());

        let transient =
            json!({"error": {"code": "rate_limit_exceeded", "message": "Too many requests"}});
        assert_eq!(
            limit_signal(copilot, 429, &HeaderMap::new(), Some(&transient)),
            None
        );
    }

    #[test]
    fn minimax_usage_and_balance_codes_trigger_limit() {
        let plan = kind(Provider::Minimax, Method::Plan);
        let quota =
            json!({"base_resp": {"status_code": 2056, "status_msg": "usage limit exceeded"}});
        let balance = json!({"error": {"code": "1008", "message": "insufficient balance"}});
        let credit = json!({"error": {"code": 2053}});
        let rpm = json!({"error": {"code": 1002, "message": "rate limit"}});
        assert!(limit_signal(plan, 429, &HeaderMap::new(), Some(&quota)).is_some());
        assert!(limit_signal(plan, 402, &HeaderMap::new(), Some(&balance)).is_some());
        assert!(limit_signal(plan, 429, &HeaderMap::new(), Some(&credit)).is_some());
        assert_eq!(limit_signal(plan, 429, &HeaderMap::new(), Some(&rpm)), None);
    }

    #[test]
    fn alibaba_coding_plan_distinguishes_quota_from_concurrency() {
        let plan = kind(Provider::Alibaba, Method::Plan);
        let weekly = json!({"error": {"message": "AllocationQuota.FreeTierOnly: week allocated quota exceeded"}});
        let concurrency = json!({"error": {"message": "concurrency allocated quota exceeded"}});
        assert!(limit_signal(plan, 429, &HeaderMap::new(), Some(&weekly)).is_some());
        assert_eq!(
            limit_signal(plan, 429, &HeaderMap::new(), Some(&concurrency)),
            None
        );
    }

    #[test]
    fn openrouter_402_ignores_in_flight_budget_holds() {
        let openrouter = kind(Provider::Openrouter, Method::Key);
        let empty = json!({"error": {"code": 402, "message": "Insufficient credits"}});
        let in_flight = json!({
            "error": {
                "code": 402,
                "message": "Credits reserved",
                "metadata": {"limit_source": "openrouter_in_flight_budget"}
            }
        });
        assert!(limit_signal(openrouter, 402, &HeaderMap::new(), Some(&empty)).is_some());
        assert_eq!(
            limit_signal(openrouter, 402, &HeaderMap::new(), Some(&in_flight)),
            None
        );
    }

    #[test]
    fn billing_402_providers_mark_account_limited() {
        for provider in [
            Provider::Opencode,
            Provider::Deepseek,
            Provider::Fireworks,
            Provider::Together,
        ] {
            let k = kind(provider, Method::Key);
            assert!(limit_signal(k, 402, &HeaderMap::new(), None).is_some());
            assert_eq!(limit_signal(k, 429, &HeaderMap::new(), None), None);
        }
    }
}
