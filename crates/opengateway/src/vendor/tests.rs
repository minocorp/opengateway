use serde_json::json;

use super::*;
use crate::book::{Other, Secret, SignIn};

const NOW: i64 = 1_800_000_000_000;

fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        set(&mut headers, name, value);
    }
    headers
}

fn account(kind: Kind) -> Account {
    Account {
        id: 1,
        name: "A".to_owned(),
        kind,
        sign_in: SignIn {
            token: Secret::new("token"),
            refresh: None,
            expires_at: None,
            identity: Some("acct".to_owned()),
        },
        other: None,
        paused: false,
    }
}

fn of_another_vendor(address: &str) -> Account {
    Account {
        other: Some(Other {
            vendor: "Other".to_owned(),
            address: address.to_owned(),
            models: Vec::new(),
            steps_in_with: String::new(),
            reads: 0,
        }),
        ..account(Kind::OtherPlan)
    }
}

fn verdict(kind: Kind, status: u16, body: &Value) -> Verdict {
    refusal(kind, status, &HeaderMap::new(), body, NOW)
}

fn limit(until: Option<i64>, window_minutes: Option<u32>, this_model: bool) -> Verdict {
    Verdict::Out(Trouble::Limit {
        until,
        window_minutes,
        this_model,
    })
}

#[test]
fn a_claude_plan_names_its_limit_in_headers() {
    let refused = |claim, week| {
        let headers = headers(&[
            ("anthropic-ratelimit-unified-status", "rejected"),
            ("anthropic-ratelimit-unified-reset", "1800007200"),
            ("anthropic-ratelimit-unified-representative-claim", claim),
            ("anthropic-ratelimit-unified-7d-status", week),
        ]);
        refusal(Kind::ClaudePlan, 429, &headers, &Value::Null, NOW)
    };
    let until = Some(NOW + 7_200_000);
    assert_eq!(
        refused("five_hour", "allowed"),
        limit(until, Some(300), false)
    );
    assert_eq!(
        refused("seven_day", "rejected"),
        limit(until, Some(10_080), false)
    );
    assert_eq!(
        refused("seven_day_opus", "allowed"),
        limit(until, Some(10_080), true)
    );
    assert_eq!(refused("overage", "allowed"), limit(until, None, false));
}

#[test]
fn a_429_without_a_named_limit_passes() {
    let body = json!({ "error": { "type": "rate_limit_error", "message": "slow down" } });
    for kind in [Kind::ClaudePlan, Kind::AnthropicKey, Kind::OpenAiKey] {
        assert_eq!(
            verdict(kind, 429, &body),
            Verdict::Out(Trouble::Outage),
            "{kind:?}"
        );
    }
}

#[test]
fn a_chatgpt_plan_names_its_limit_in_the_body() {
    let body = json!({ "error": { "type": "usage_limit_reached", "resets_at": 1_800_000_060 } });
    let headers = headers(&[
        ("x-codex-primary-used-percent", "41"),
        ("x-codex-primary-window-minutes", "300"),
        ("x-codex-secondary-used-percent", "100"),
        ("x-codex-secondary-window-minutes", "10080"),
    ]);
    assert_eq!(
        refusal(Kind::ChatGptPlan, 429, &headers, &body, NOW),
        limit(Some(NOW + 60_000), Some(10_080), false)
    );
}

#[test]
fn an_empty_balance_is_no_invalid_question() {
    let anthropic = json!({ "error": { "type": "invalid_request_error",
        "message": "Your credit balance is too low to access the Anthropic API." } });
    let workspace = json!({ "error": { "type": "invalid_request_error",
        "message": "You have reached your specified workspace API usage limits." } });
    let openai =
        json!({ "error": { "type": "insufficient_quota", "code": "credit_balance_exhausted" } });
    for (kind, status, body) in [
        (Kind::AnthropicKey, 400, anthropic),
        (Kind::AnthropicKey, 400, workspace),
        (Kind::OpenAiKey, 429, openai),
        (Kind::OtherKey, 402, Value::Null),
    ] {
        assert_eq!(
            verdict(kind, status, &body),
            Verdict::Out(Trouble::NoMoney),
            "{body}"
        );
    }
}

#[test]
fn a_refused_sign_in_a_refused_account_and_a_refused_question_differ() {
    let disabled = json!({ "error": { "message": "This organization has been disabled." } });
    let invalid = json!({ "error": { "type": "invalid_request_error", "message": "ids" } });
    let plan = Kind::ClaudePlan;
    assert_eq!(verdict(plan, 401, &Value::Null), Verdict::SignInRefused);
    assert_eq!(
        verdict(plan, 403, &disabled),
        Verdict::Out(Trouble::Refused)
    );
    assert_eq!(
        verdict(plan, 400, &disabled),
        Verdict::Out(Trouble::Refused)
    );
    assert_eq!(verdict(plan, 400, &invalid), Verdict::Invalid);
}

#[test]
fn reasoning_of_another_account_is_told_apart_from_a_ban() {
    let foreign = json!({ "error": { "type": "permission_error",
        "message": "Claude can't use thinking from another organization" } });
    let sealed = json!({ "error": { "code": "invalid_encrypted_content", "message": "" } });
    assert_eq!(verdict(Kind::ClaudePlan, 403, &foreign), Verdict::Sealed);
    assert_eq!(verdict(Kind::ChatGptPlan, 400, &sealed), Verdict::Sealed);
}

#[test]
fn other_plans_say_used_up_in_their_own_ways() {
    let go =
        json!({ "error": { "type": "GoUsageLimitError" }, "metadata": { "limitName": "weekly" } });
    let retry_after = headers(&[("retry-after", "90")]);
    assert_eq!(
        refusal(Kind::OtherPlan, 429, &retry_after, &go, NOW),
        limit(Some(NOW + 90_000), Some(10_080), false)
    );
    let kimi = json!({ "error": { "type": "access_terminated_error",
        "message": "You've reached your 5-hour usage limit." } });
    assert_eq!(
        verdict(Kind::OtherPlan, 403, &kimi),
        limit(None, Some(300), false)
    );
    let ended = json!({ "error": { "type": "access_terminated_error",
        "message": "Your membership has ended." } });
    assert_eq!(
        verdict(Kind::OtherPlan, 403, &ended),
        Verdict::Out(Trouble::Refused)
    );
    let says = |message: &str| {
        let body = json!({ "error": { "type": "rate_limit_error", "message": message } });
        verdict(Kind::OtherPlan, 429, &body)
    };
    assert_eq!(
        says("You've reached your weekly usage limit."),
        limit(None, Some(10_080), false)
    );
    assert_eq!(
        says("The usage limit cannot be looked up now."),
        Verdict::Out(Trouble::Outage)
    );
    let zai = json!({ "error": { "type": "rate_limit_error",
        "message": "[1310][Weekly/Monthly Limit Exhausted. Your limit will reset at 2026-12-28][id]" } });
    assert_eq!(
        verdict(Kind::OtherPlan, 429, &zai),
        limit(None, Some(10_080), false)
    );
    let minimax = json!({ "error": { "code": 2056 } });
    assert_eq!(
        verdict(Kind::OtherPlan, 429, &minimax),
        limit(None, Some(300), true)
    );
    let of = |number: u32| {
        let body = json!({ "error": { "code": number } });
        verdict(Kind::OtherPlan, 429, &body)
    };
    assert_eq!(of(2067), limit(None, None, false));
    assert_eq!(of(1113), Verdict::Out(Trouble::NoMoney));
    assert_eq!(of(1309), Verdict::Out(Trouble::Refused));
    let not_entitled = json!({ "error": { "type": "EntitlementError" } });
    assert_eq!(
        verdict(Kind::OtherPlan, 429, &not_entitled),
        Verdict::Out(Trouble::Refused)
    );
    let busy = json!({ "error": { "code": "1305" } });
    assert_eq!(
        verdict(Kind::OtherPlan, 429, &busy),
        Verdict::Out(Trouble::Outage)
    );
}

#[test]
fn an_error_in_a_stream_is_read_like_a_refusal() {
    let of = |code: &str, message: &str| {
        let data = json!({ "response": { "error": { "code": code, "message": message } } });
        stream_refusal(Kind::ChatGptPlan, &data, NOW)
    };
    assert_eq!(of("usage_limit_reached", ""), limit(None, None, false));
    assert_eq!(of("rate_limit_exceeded", ""), Verdict::Out(Trouble::Outage));
    assert_eq!(of("insufficient_quota", ""), Verdict::Out(Trouble::NoMoney));
    assert_eq!(of("context_length_exceeded", ""), Verdict::Invalid);
}

#[test]
fn what_is_left_comes_from_the_headers_of_an_answer() {
    let claude = headers(&[
        ("anthropic-ratelimit-unified-5h-utilization", "1.02"),
        ("anthropic-ratelimit-unified-5h-reset", "1800003600"),
        ("anthropic-ratelimit-unified-7d-utilization", "0.62"),
        ("anthropic-ratelimit-unified-7d-reset", "1800086400"),
        ("anthropic-ratelimit-unified-overage-in-use", "true"),
    ]);
    let seen = shares(Kind::ClaudePlan, &claude, NOW).unwrap();
    assert_eq!(seen.windows[0].left, 0);
    assert_eq!(seen.windows[1].left, 38);
    assert_eq!(seen.extra_until, Some(NOW + 3_600_000));
    assert!(shares(Kind::ClaudePlan, &HeaderMap::new(), NOW).is_none());
}

#[test]
fn only_credentials_change_on_the_agents_own_headers() {
    let from = headers(&[
        ("host", "gateway"),
        ("authorization", "Bearer og_secret"),
        ("anthropic-beta", "context-1m"),
        ("user-agent", "claude-cli/2.1.358"),
        ("cookie", "opengateway=secret"),
        ("x-forwarded-for", "10.0.0.1"),
    ]);
    let sent = relayed_headers(&account(Kind::ClaudePlan), &from);
    assert_eq!(sent.len(), 3);
    assert_eq!(text(&sent, "authorization"), "Bearer token");
    assert_eq!(text(&sent, "anthropic-beta"), "context-1m,oauth-2025-04-20");
    assert_eq!(text(&sent, "user-agent"), "claude-cli/2.1.358");
}

#[test]
fn shares_of_one_account_do_not_reach_the_agent() {
    let from = headers(&[
        ("request-id", "req_1"),
        ("x-codex-primary-used-percent", "40"),
        ("anthropic-ratelimit-unified-status", "allowed"),
        ("set-cookie", "a=b"),
    ]);
    let answered = answer_headers(1, &from);
    assert_eq!(answered.len(), 1);
    assert_eq!(text(&answered, "request-id"), "req_1");
}

#[test]
fn a_chatgpt_limit_of_one_model_leaves_the_others() {
    let body = json!({ "error": { "type": "usage_limit_reached", "resets_at": 1_800_000_060 } });
    let refused = |active, name| {
        let headers = headers(&[
            ("x-codex-active-limit", active),
            ("x-codex-astra-limit-name", name),
        ]);
        refusal(Kind::ChatGptPlan, 429, &headers, &body, NOW)
    };
    let until = Some(NOW + 60_000);
    assert_eq!(
        refused("codex_astra", "GPT-6.3-Astra"),
        limit(until, None, true)
    );
    assert_eq!(
        refused("codex_astra", "gpt-reserve"),
        limit(until, None, false)
    );
    assert_eq!(refused("codex", ""), limit(until, None, false));
}

#[test]
fn what_a_plan_does_not_include_is_no_trouble_of_the_account() {
    let of_a_model = json!({ "detail":
        "The 'gpt-x' model is not supported when using Codex with a ChatGPT account." });
    let of_the_length = json!({ "type": "error", "error": { "type": "rate_limit_error",
        "message": "Usage credits are required for long context requests." } });
    let unknown = json!({ "error": { "code": "model_not_found", "message": "no such model" } });
    let is_in_a_stream = json!({ "type": "response.failed", "response": { "error":
        { "code": "model_not_found", "message": "no such model" } } });
    assert_eq!(
        verdict(Kind::ChatGptPlan, 400, &of_a_model),
        Verdict::NoSuchModel
    );
    assert_eq!(
        verdict(Kind::ClaudePlan, 429, &of_the_length),
        Verdict::TooMuch
    );
    assert_eq!(
        verdict(Kind::OpenAiKey, 400, &unknown),
        Verdict::NoSuchModel
    );
    assert_eq!(
        stream_refusal(Kind::ChatGptPlan, &is_in_a_stream, NOW),
        Verdict::NoSuchModel
    );
}

#[test]
fn a_chatgpt_plan_that_spends_credits_bills_extra() {
    let with = |used| {
        let headers = headers(&[
            ("x-codex-primary-used-percent", used),
            ("x-codex-primary-window-minutes", "300"),
            ("x-codex-primary-reset-at", "1800003600"),
            ("x-codex-credits-has-credits", "True"),
        ]);
        shares(Kind::ChatGptPlan, &headers, NOW)
            .unwrap()
            .extra_until
    };
    assert_eq!(with("100"), Some(NOW + 3_600_000));
    assert_eq!(with("99"), None);
}

#[test]
fn what_names_a_server_only_returns_to_the_account_it_came_from() {
    let from_the_vendor = headers(&[("x-codex-turn-state", "abc"), ("x-codex-other", "no")]);
    let answer = answer_headers(7, &from_the_vendor);
    assert_eq!(answer.len(), 1);
    let account = |id| Account {
        id,
        name: "C".to_owned(),
        kind: Kind::ChatGptPlan,
        sign_in: crate::book::SignIn {
            token: crate::book::Secret::new("t"),
            refresh: None,
            expires_at: None,
            identity: None,
        },
        other: None,
        paused: false,
    };
    let state = |id| {
        let headers = relayed_headers(&account(id), &answer);
        text(&headers, "x-codex-turn-state").to_owned()
    };
    assert_eq!(state(7), "abc");
    assert_eq!(state(8), "");
}

#[test]
fn every_vendor_says_in_its_own_words_that_a_question_is_too_long() {
    for words in [
        "prompt is too long: 1000001 tokens > 1000000 maximum",
        "Usage credits are required for long context requests.",
        "Input token length too long",
        "Invalid request: Your request exceeded model token limit: 262144",
        "Prompt too long",
    ] {
        let body = json!({ "error": { "message": words } }).to_string();
        assert!(is_about_length(body.as_bytes()), "{words}");
    }
    let other = json!({ "error": { "message": "max_tokens is too large" } }).to_string();
    assert!(!is_about_length(other.as_bytes()));
}

#[test]
fn a_beta_the_agent_already_asks_for_is_not_asked_for_twice() {
    let from = headers(&[("anthropic-beta", "oauth-2025-04-20, context-1m")]);
    let sent = relayed_headers(&account(Kind::ClaudePlan), &from);
    assert_eq!(
        text(&sent, "anthropic-beta"),
        "oauth-2025-04-20, context-1m"
    );
}

#[test]
fn a_translated_question_carries_what_its_vendor_wants() {
    let sent = |account: &Account| {
        let headers = own_headers(account, Some("s"));
        let mut names: Vec<String> = headers
            .iter()
            .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
            .filter(|line| !line.starts_with("content-type") && !line.starts_with("user-agent"))
            .collect();
        names.sort_unstable();
        names
    };
    let version = "anthropic-version: 2023-06-01";
    let bearer = "authorization: Bearer token";
    assert_eq!(
        sent(&account(Kind::ClaudePlan)),
        ["anthropic-beta: oauth-2025-04-20", version, bearer]
    );
    assert_eq!(
        sent(&account(Kind::AnthropicKey)),
        [version, "x-api-key: token"]
    );
    assert_eq!(sent(&account(Kind::OpenAiKey)), [bearer]);
    assert_eq!(
        sent(&account(Kind::ChatGptPlan)),
        [
            bearer,
            "chatgpt-account-id: acct",
            "originator: opengateway",
            "session-id: s"
        ]
    );
    let go = of_another_vendor("https://opencode.ai/inference/go/anthropic");
    assert_eq!(sent(&go), [version, bearer, "x-opencode-session: s"]);
    let kimi = of_another_vendor("https://api.kimi.ai/coding");
    assert_eq!(sent(&kimi), [version, bearer]);
}

#[test]
fn every_vendor_is_asked_at_its_own_address() {
    let vendors = Vendors::new().unwrap();
    let go = of_another_vendor("https://opencode.ai/inference/go/anthropic");
    let kimi = of_another_vendor("https://api.kimi.ai/coding");
    for (account, asked, listed) in [
        (
            account(Kind::ClaudePlan),
            "https://api.anthropic.com/v1/messages",
            "https://api.anthropic.com/v1/models",
        ),
        (
            account(Kind::ChatGptPlan),
            "https://chatgpt.com/backend-api/codex/responses",
            "https://chatgpt.com/backend-api/codex/models?client_version=0.180.0",
        ),
        (
            account(Kind::OpenAiKey),
            "https://api.openai.com/v1/responses",
            "https://api.openai.com/v1/models",
        ),
        (
            go,
            "https://opencode.ai/inference/go/anthropic/v1/messages",
            "https://opencode.ai/inference/go/v1/models",
        ),
        (
            kimi,
            "https://api.kimi.ai/coding/v1/messages",
            "https://api.kimi.ai/coding/v1/models",
        ),
    ] {
        assert_eq!(vendors.url(&account), asked);
        assert_eq!(vendors.models_url(&account), listed);
    }
}

#[test]
fn a_model_of_another_plan_is_asked_in_the_dialect_of_who_made_it() {
    for (model, vendor) in [
        ("claude-haiku-5-5", translate::Vendor::Messages),
        ("k3.2-flash", translate::Vendor::Kimi),
        ("kimi-k3.1-pro", translate::Vendor::Kimi),
        ("glm-5.4", translate::Vendor::OtherMessages),
    ] {
        assert_eq!(dialect(Kind::OtherPlan, model), vendor, "{model}");
    }
}

#[test]
fn a_chatgpt_plan_that_names_no_day_says_how_long() {
    let body = json!({ "error": { "type": "usage_limit_reached" } });
    let headers = headers(&[("retry-after", "90")]);
    assert_eq!(
        refusal(Kind::ChatGptPlan, 429, &headers, &body, NOW),
        limit(Some(NOW + 90_000), None, false)
    );
}

#[test]
fn trouble_of_the_vendor_passes_and_trouble_with_the_plan_does_not() {
    let plan = Kind::ChatGptPlan;
    for status in [408, 409, 500, 503, 529] {
        let passes = Verdict::Out(Trouble::Outage);
        assert_eq!(verdict(plan, status, &Value::Null), passes, "{status}");
    }
    assert_eq!(verdict(plan, 404, &Value::Null), Verdict::NoSuchModel);
    let not_included = json!({ "error": { "type": "usage_not_included" } });
    assert_eq!(
        verdict(plan, 429, &not_included),
        Verdict::Out(Trouble::Refused)
    );
}

#[test]
fn an_error_in_a_stream_of_anthropic_has_only_a_type() {
    let of = |kind, name: &str| {
        let data = json!({ "type": "error", "error": { "type": name, "message": "" } });
        stream_refusal(kind, &data, NOW)
    };
    let plan = Kind::ClaudePlan;
    assert_eq!(of(plan, "authentication_error"), Verdict::SignInRefused);
    assert_eq!(of(plan, "permission_error"), Verdict::Out(Trouble::Refused));
    assert_eq!(of(plan, "invalid_request_error"), Verdict::Invalid);
    assert_eq!(of(plan, "billing_error"), Verdict::Out(Trouble::NoMoney));
    assert_eq!(
        of(Kind::OtherPlan, "GoUsageLimitError"),
        limit(None, None, false)
    );
    let sealed = json!({ "error": { "message": "Invalid signature in thinking block" } });
    assert_eq!(stream_refusal(plan, &sealed, NOW), Verdict::Sealed);
}

#[test]
fn a_chatgpt_plan_says_what_is_left_of_its_windows() {
    let headers = headers(&[
        ("x-codex-primary-used-percent", "40.6"),
        ("x-codex-primary-window-minutes", "300"),
        ("x-codex-primary-reset-at", "1800003600"),
    ]);
    let seen = shares(Kind::ChatGptPlan, &headers, NOW).unwrap();
    let left = Share {
        window_minutes: 300,
        left: 59,
        ends_at: Some(NOW + 3_600_000),
    };
    assert_eq!(seen.windows, [left]);
    assert_eq!(seen.extra_until, None);
}
