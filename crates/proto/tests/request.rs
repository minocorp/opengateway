#![expect(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions are not covered by clippy.toml test allowances"
)]

use insta::assert_json_snapshot;
use proto::Api;
use proto::error::DecodeError;
use proto::translate::{self, Note, To, Translated, Vendor};
use serde_json::{Value, json};

fn translate(client: Api, vendor: Vendor, body: &[u8]) -> Result<Translated, DecodeError> {
    let model = match vendor {
        Vendor::Messages => "claude-opus-5-6",
        Vendor::OtherMessages | Vendor::Kimi => "k3.2-flash",
        Vendor::Responses | Vendor::ChatGpt => "gpt-6.1-sol",
    };
    let to = To {
        vendor,
        model,
        conversation: Some("conversation"),
    };
    translate::request(client, &to, body)
}

fn sent(client: Api, vendor: Vendor, body: &Value) -> (Value, Vec<String>) {
    let translated = translate(client, vendor, body.to_string().as_bytes()).unwrap();
    let notes = translated.notes.iter().map(Note::to_string).collect();
    (serde_json::from_slice(&translated.body).unwrap(), notes)
}

fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/requests/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn claude(messages: &Value) -> Value {
    json!({ "model": "claude-opus-5-6", "max_tokens": 100, "messages": messages })
}

fn codex(input: &Value) -> Value {
    json!({ "model": "gpt-6.1-sol", "input": input })
}

fn hello() -> Value {
    json!([{ "role": "user", "content": "hello" }])
}

#[test]
fn claude_code_capture_for_a_chatgpt_plan() {
    let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &fixture("claude-tools"));
    assert_json_snapshot!(json!({ "body": body, "notes": notes }));
}

#[test]
fn a_vendor_that_thinks_as_it_likes_is_told_nothing_about_thinking() {
    let mut body = claude(&json!([
        { "role": "user", "content": "hello" },
        { "role": "assistant", "content": [
            { "type": "text", "text": "looking" },
            { "type": "tool_use", "id": "t", "name": "read", "input": {} },
        ] },
        { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "x" }] },
    ]));
    body["thinking"] = json!({ "type": "disabled" });
    body["output_config"] = json!({ "effort": "medium" });
    let (other, notes) = sent(Api::Messages, Vendor::OtherMessages, &body);
    assert!(other.get("thinking").is_none() && other.get("output_config").is_none());
    assert!(
        notes.contains(&"dropped effort, thinking".to_owned()),
        "{notes:?}"
    );
    let first = |body: &Value| body["messages"][1]["content"][0]["type"].clone();
    assert_eq!(first(&other), "text");
    let (kimi, _) = sent(Api::Messages, Vendor::Kimi, &body);
    assert_eq!(first(&kimi), "thinking");
}

#[test]
fn claude_code_capture_for_another_messages_plan() {
    let (body, notes) = sent(
        Api::Messages,
        Vendor::OtherMessages,
        &fixture("claude-tools"),
    );
    assert_json_snapshot!(json!({ "body": body, "notes": notes }));
}

#[test]
fn codex_capture_with_namespaces_for_a_claude_plan() {
    let (body, notes) = sent(
        Api::Responses,
        Vendor::Messages,
        &fixture("codex-namespaces"),
    );
    assert_json_snapshot!(json!({ "body": body, "notes": notes }));
}

#[test]
fn codex_capture_asking_for_a_claude_model() {
    let (body, notes) = sent(
        Api::Responses,
        Vendor::Messages,
        &fixture("codex-claude-model"),
    );
    assert_json_snapshot!(json!({ "body": body, "notes": notes }));
}

#[test]
fn unknown_options_are_dropped_and_named_in_order() {
    let mut body = claude(&json!([{ "role": "user", "speaker": "me", "content": [
        { "type": "text", "text": "hi", "shiny": 1, "cache_control": { "type": "new", "x": 1 } }
    ] }]));
    body["zeta"] = json!(true);
    body["alpha"] = json!({ "a": 1 });
    body["output_config"] = json!({ "effort": "high", "task_budget": { "total": 1 } });
    body["tools"] = json!([{ "name": "a", "input_schema": { "type": "object" }, "eager": true }]);
    let (_, notes) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(
        notes,
        [
            "dropped alpha, content.shiny, max_tokens, messages.speaker, \
             output_config.task_budget, tools.eager, zeta"
        ]
    );

    let mut body = codex(&json!([
        { "role": "user", "phase": "x", "content": [{ "type": "input_text", "text": "hi", "new": 1 }] }
    ]));
    body["later"] = json!(1);
    body["reasoning"] = json!({ "effort": "low", "mode": "x" });
    body["text"] = json!({ "verbosity": "low" });
    body["tools"] = json!([{ "type": "function", "name": "a", "defer": true }]);
    let (_, notes) = sent(Api::Responses, Vendor::Messages, &body);
    assert_eq!(
        notes,
        ["dropped content.new, input.phase, later, reasoning.mode, text.verbosity, tools.defer"]
    );
}

#[test]
fn unknown_content_makes_the_request_unreadable() {
    let block = |block: Value| claude(&json!([{ "role": "user", "content": [block] }]));
    let messages = [
        block(json!({ "type": "hologram" })),
        block(json!({ "type": "tool_result", "tool_use_id": "a", "content": [{ "type": "new" }] })),
        claude(
            &json!([{ "role": "assistant", "content": [{ "type": "server_tool_use", "id": "a", "name": "new" }] }]),
        ),
        json!({ "model": "m", "messages": [], "tools": [{ "type": "bash_20250124", "name": "bash" }] }),
    ];
    for body in messages {
        let result = translate(Api::Messages, Vendor::ChatGpt, body.to_string().as_bytes());
        assert!(
            matches!(result, Err(DecodeError::Unsupported(_))),
            "{body}: {result:?}"
        );
    }
    let responses = [
        codex(&json!([{ "type": "compaction", "encrypted_content": "x" }])),
        codex(&json!([{ "role": "user", "content": [{ "type": "input_audio" }] }])),
        json!({ "model": "m", "input": "hi", "tools": [{ "type": "local_shell" }] }),
        json!({ "model": "m", "input": "hi", "previous_response_id": "resp_1" }),
    ];
    for body in responses {
        let result = translate(
            Api::Responses,
            Vendor::Messages,
            body.to_string().as_bytes(),
        );
        assert!(
            matches!(result, Err(DecodeError::Unsupported(_))),
            "{body}: {result:?}"
        );
    }
}

#[test]
fn tool_changes_offer_every_tool_and_say_what_changed() {
    let mut body = claude(&json!([
        { "role": "user", "content": "go" },
        { "role": "system", "content": [
            { "type": "tool_removal", "tool": { "type": "tool_reference", "name": "a" } },
            { "type": "tool_addition", "tool": { "type": "tool_definition", "definition":
                { "name": "b", "input_schema": { "type": "object" } } } },
        ] },
    ]));
    body["tools"] = json!([{ "name": "a", "input_schema": { "type": "object" } }]);
    let (body, _) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(body["tools"][1]["name"], "b");
    assert_eq!(
        body["input"][1]["content"][0]["text"],
        "The tool a is no longer available."
    );
    assert_eq!(
        body["input"][2]["content"][0]["text"],
        "The tool b is now available."
    );
}

#[test]
fn a_turn_scoped_message_is_left_out_once_a_user_message_follows() {
    let reminder = json!({ "role": "system", "clear_at": "next_user_message", "content": "brief" });
    let turns = json!([
        { "role": "user", "content": "one" },
        reminder,
        { "role": "assistant", "content": "ok" },
        { "role": "user", "content": "two" },
        reminder,
    ]);
    let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &claude(&turns));
    assert_eq!(body["input"].as_array().unwrap().len(), 4);
    assert_eq!(body["input"][3]["role"], "developer");
    assert_eq!(notes, ["dropped max_tokens"]);
}

#[test]
fn the_latest_effort_of_a_turn_wins() {
    let mut body = claude(&json!([
        { "role": "user", "content": "go" },
        { "role": "system", "content": [], "output_config": { "effort": "low" } },
    ]));
    body["output_config"] = json!({ "effort": "high" });
    let (body, _) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(body["reasoning"]["effort"], "low");
}

#[test]
fn effort_is_mapped_to_a_level_the_vendor_has() {
    let asked = |effort: &str| {
        let mut body = codex(&json!("hi"));
        body["reasoning"] = json!({ "effort": effort });
        sent(Api::Responses, Vendor::Messages, &body).0["output_config"]["effort"].clone()
    };
    assert_eq!(asked("minimal"), "low");
    assert_eq!(asked("xhigh"), "xhigh");
    assert_eq!(asked("ultra"), "max");
    let mut body = codex(&json!("hi"));
    body["reasoning"] = json!({ "effort": "ultra" });
    let (_, notes) = sent(Api::Responses, Vendor::Messages, &body);
    assert_eq!(notes, ["effort adjusted"]);

    let mut body = claude(&hello());
    body["output_config"] = json!({ "effort": "max" });
    let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(body["reasoning"]["effort"], "xhigh");
    assert!(notes.contains(&"effort adjusted".to_owned()));

    let mut body = claude(&hello());
    body["thinking"] = json!({ "type": "disabled" });
    let (body, _) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(body["reasoning"]["effort"], "low");
}

#[test]
fn a_prefilled_answer_is_continued_for_a_messages_vendor() {
    let body = claude(&json!([
        { "role": "user", "content": "go" },
        { "role": "assistant", "content": "{" },
    ]));
    let (messages, notes) = sent(Api::Messages, Vendor::Messages, &body);
    assert_eq!(messages["messages"][1]["content"][0]["text"], "{");
    assert_eq!(messages["messages"][2]["role"], "user");
    assert_eq!(notes, ["asked to continue the last answer"]);
    let (responses, _) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(responses["input"].as_array().unwrap().len(), 2);
}

#[test]
fn the_growing_conversation_is_cached() {
    let turn = |n: usize| {
        let mut messages = Vec::new();
        for i in 0..n {
            messages.push(json!({ "role": "user", "content": format!("q{i}") }));
            messages.push(json!({ "role": "assistant", "content": format!("a{i}") }));
        }
        messages.push(json!({ "role": "user", "content": format!("q{n}") }));
        let mut body = claude(&json!(messages));
        body["system"] = json!("be brief");
        body["tools"] = json!([{ "name": "a", "input_schema": { "type": "object" } }]);
        sent(Api::Messages, Vendor::Messages, &body).0
    };
    let body = turn(2);
    let marked = |value: &Value| value["cache_control"]["type"] == "ephemeral";
    assert!(marked(&body["tools"][0]));
    assert!(marked(&body["system"][0]));
    let messages: Vec<bool> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| marked(&message["content"][0]))
        .collect();
    assert_eq!(messages, [false, false, true, false, true]);

    let unmarked = |body: &Value| {
        body.to_string()
            .replace(r#""cache_control":{"type":"ephemeral"},"#, "")
            .replace(r#","cache_control":{"type":"ephemeral"}"#, "")
    };
    let longer = unmarked(&turn(3)["messages"]);
    let shorter = unmarked(&body["messages"]);
    assert!(longer.starts_with(shorter.trim_end_matches(']')));
}

#[test]
fn the_same_request_gives_the_same_bytes() {
    let body = fixture("codex-namespaces").to_string();
    let bytes = || {
        translate(Api::Responses, Vendor::Messages, body.as_bytes())
            .unwrap()
            .body
    };
    assert_eq!(bytes(), bytes());
}

#[test]
fn schemas_and_tool_inputs_keep_their_bytes() {
    let schema = r#"{"type":"object","properties":{"b":{},"a":{"maximum":2.50}}}"#;
    let input = r#"{"b":1,  "a":2.50}"#;
    let body = format!(
        r#"{{"model":"m","max_tokens":1,"tools":[{{"name":"t","input_schema":{schema}}}],"messages":[{{"role":"assistant","content":[{{"type":"tool_use","id":"i","name":"t","input":{input}}}]}}]}}"#
    );
    let translated = translate(Api::Messages, Vendor::Messages, body.as_bytes()).unwrap();
    let text = String::from_utf8_lossy(&translated.body);
    assert!(text.contains(schema) && text.contains(input), "{text}");
}

#[test]
fn a_freeform_tool_takes_its_text_and_grammar_to_a_messages_vendor() {
    let mut body = codex(&json!([
        { "type": "custom_tool_call", "call_id": "c", "name": "patch", "input": "*** Begin" },
        { "type": "function_call", "call_id": "f", "name": "run", "arguments": "not json" },
    ]));
    body["tools"] = json!([{ "type": "custom", "name": "patch", "description": "edit",
        "format": { "type": "grammar", "syntax": "lark", "definition": "start: x" } }]);
    let (body, _) = sent(Api::Responses, Vendor::Messages, &body);
    assert_eq!(
        body["tools"][0]["description"],
        "edit\n\nThe input must match this grammar:\nstart: x"
    );
    let calls = &body["messages"][0]["content"];
    assert_eq!(calls[0]["input"], json!({ "input": "*** Begin" }));
    assert_eq!(calls[1]["input"], json!({ "input": "not json" }));
}

#[test]
fn pictures_in_tool_results_cross_both_ways() {
    let body = claude(
        &json!([{ "role": "user", "content": [{ "type": "tool_result",
        "tool_use_id": "t", "is_error": true, "content": [
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } }
        ] }] }]),
    );
    let (responses, _) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(
        responses["input"][0]["output"][0]["image_url"],
        "data:image/png;base64,AA"
    );
    let (messages, _) = sent(Api::Messages, Vendor::Messages, &body);
    assert_eq!(messages["messages"][0]["content"][0]["is_error"], true);

    let body = codex(
        &json!([{ "type": "function_call_output", "call_id": "t", "output": [
        { "type": "input_image", "detail": "high", "image_url": "data:image/png;base64,AA" }
    ] }]),
    );
    let (messages, notes) = sent(Api::Responses, Vendor::Messages, &body);
    assert_eq!(
        messages["messages"][0]["content"][0]["content"][0]["source"]["data"],
        "AA"
    );
    assert_eq!(notes, [] as [String; 0]);
}

#[test]
fn documents_cross_to_a_responses_vendor() {
    let body = claude(&json!([{ "role": "user", "content": [
        { "type": "document", "source": { "type": "base64", "media_type": "application/pdf", "data": "AA" } },
        { "type": "document", "title": "n", "source": { "type": "text", "media_type": "text/plain", "data": "body" } },
    ] }]));
    let (body, _) = sent(Api::Messages, Vendor::Responses, &body);
    assert_eq!(body["input"][0]["content"][0]["filename"], "document.pdf");
    assert_eq!(body["input"][0]["content"][1]["text"], "n\n\nbody");
}

#[test]
fn structured_output_crosses_both_ways() {
    let schema = json!({ "type": "object" });
    let mut body = claude(&hello());
    body["output_config"] = json!({ "format": { "type": "json_schema", "schema": schema } });
    let (body, _) = sent(Api::Messages, Vendor::Responses, &body);
    assert_eq!(body["text"]["format"]["name"], "response");

    let mut body = codex(&json!("hi"));
    body["text"] = json!({ "format": { "type": "json_schema", "name": "n", "schema": schema,
        "strict": true, "description": "d", "shiny": 1 } });
    let (body, notes) = sent(Api::Responses, Vendor::Messages, &body);
    assert_eq!(notes, ["dropped text.format.shiny"]);
    assert_eq!(body["output_config"]["format"]["schema"], schema);
}

#[test]
fn an_earlier_search_stays_in_the_conversation() {
    let body = codex(&json!([
        { "type": "web_search_call", "status": "completed", "action": { "type": "search", "query": "rust" } },
        { "type": "web_search_call", "action": { "type": "search", "queries": ["a", "b"] } },
        { "type": "web_search_call", "action": { "type": "open_page", "url": "https://rust-lang.org" } },
        { "type": "web_search_call" },
    ]));
    let (body, _) = sent(Api::Responses, Vendor::Messages, &body);
    let said = |at: usize| &body["messages"][0]["content"][at]["text"];
    assert_eq!(said(0), "(searched the web: rust)");
    assert_eq!(said(1), "(searched the web: a, b)");
    assert_eq!(said(2), "(searched the web: https://rust-lang.org)");
    assert_eq!(said(3), "(searched the web)");
}

#[test]
fn only_the_chatgpt_backend_goes_without_a_limit_and_always_streams() {
    let (api, _) = sent(Api::Messages, Vendor::Responses, &claude(&hello()));
    assert_eq!(api["max_output_tokens"], 100);
    assert_eq!(api["stream"], false);
    assert_eq!(api.get("instructions"), None);
    let (plan, _) = sent(Api::Messages, Vendor::ChatGpt, &claude(&hello()));
    assert_eq!(plan.get("max_output_tokens"), None);
    assert_eq!(plan["stream"], true);
    assert_eq!(plan["prompt_cache_key"], "conversation");
    assert!(plan["instructions"].is_string());
}

#[test]
fn a_messages_vendor_always_gets_the_highest_limit_known_of_the_model() {
    let limit = |model: &str| {
        let to = To {
            vendor: Vendor::Messages,
            model,
            conversation: None,
        };
        let body = codex(&json!("hi")).to_string();
        let made = translate::request(Api::Responses, &to, body.as_bytes()).unwrap();
        serde_json::from_slice::<Value>(&made.body).unwrap()["max_tokens"].clone()
    };
    assert_eq!(limit("claude-opus-5-6"), 128_000);
    assert_eq!(limit("claude-haiku-4-5-20251001"), 64_000);
    assert_eq!(limit("MiniMax-M4"), 128_000);
    assert_eq!(limit("k3.2-flash"), 128_000);
    assert_eq!(limit("step-5"), 32_000);
}

#[test]
fn a_conversation_that_asked_an_advisor_goes_on_without_it() {
    let asked = |content: Value| {
        json!({ "role": "assistant", "content": [
            { "type": "server_tool_use", "id": "s", "name": "advisor", "input": {} },
            { "type": "advisor_tool_result", "tool_use_id": "s", "content": content },
            { "type": "text", "text": "ok" },
        ] })
    };
    let mut body = claude(&json!([
        { "role": "user", "content": "one" },
        asked(json!({ "type": "advisor_redacted_result", "encrypted_content": "x" })),
        { "role": "user", "content": "two" },
        asked(json!({ "type": "advisor_result", "text": "be careful" })),
        { "role": "user", "content": "three" },
    ]));
    body["tools"] = json!([
        { "type": "advisor_20260301", "name": "advisor", "model": "claude-opus-5-6" },
        { "name": "a", "input_schema": { "type": "object" } },
    ]);
    let (body, notes) = sent(Api::Messages, Vendor::OtherMessages, &body);
    assert_eq!(body["tools"].as_array().unwrap().len(), 1);
    assert_eq!(body["messages"][1]["content"][0]["text"], "ok");
    assert_eq!(
        body["messages"][3]["content"][0]["text"],
        "(asked an advisor: be careful)"
    );
    assert_eq!(
        notes,
        ["dropped content.advisor_tool_result, content.server_tool_use, tools.advisor_20260301"]
    );
}

#[test]
fn tools_reach_a_responses_vendor_in_a_form_it_accepts() {
    let mut body = claude(&hello());
    body["tools"] = json!([
        { "name": "a", "input_schema": { "type": "object", "additionalProperties": false } },
        { "name": "b", "strict": true, "input_schema": { "type": "object",
            "properties": { "x": { "type": "string" } }, "additionalProperties": false } },
    ]);
    let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(
        body["tools"][0]["parameters"],
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    );
    assert_eq!(body["tools"][1]["strict"], false);
    assert_eq!(notes, ["dropped max_tokens, tools.strict"]);
}

#[test]
fn an_output_without_a_call_is_told_as_one() {
    let body = codex(&json!([
        { "type": "function_call_output", "namespace": "agent", "name": "goal_objective",
          "output": "ship it" },
        { "role": "user", "content": "go on" },
    ]));
    let (body, notes) = sent(Api::Responses, Vendor::Messages, &body);
    let content = &body["messages"][0]["content"];
    assert_eq!(content[0]["text"], "Output of agent.goal_objective:");
    assert_eq!(content[1]["text"], "ship it");
    assert_eq!(content[2]["text"], "go on");
    assert_eq!(notes, [] as [String; 0]);
}

#[test]
fn what_one_agent_tells_another_is_read_unless_it_is_sealed() {
    let told = |part: Value| {
        codex(&json!([
            { "type": "agent_message", "author": "/root/a", "recipient": "/root", "content": [
                { "type": "input_text", "text": "Sender: /root/a" }, part,
            ] },
        ]))
    };
    let (body, notes) = sent(
        Api::Responses,
        Vendor::Messages,
        &told(json!({ "type": "input_text", "text": "done" })),
    );
    let content = &body["messages"][0]["content"];
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(content[0]["text"], "Sender: /root/a");
    assert_eq!(content[1]["text"], "done");
    assert_eq!(notes, [] as [String; 0]);

    let sealed = told(json!({ "type": "encrypted_content", "encrypted_content": "x" }));
    let result = translate(
        Api::Responses,
        Vendor::Messages,
        sealed.to_string().as_bytes(),
    );
    assert_eq!(
        result.unwrap_err(),
        DecodeError::Unsupported("a message that OpenAI sealed".to_owned())
    );
}

#[test]
fn further_results_of_a_call_do_not_become_results_of_their_own() {
    let call = |id: &str| json!({ "type": "custom_tool_call", "call_id": id, "name": "exec", "input": "x" });
    let output = |id: &str, text: &str| json!({ "type": "custom_tool_call_output", "call_id": id, "output": text });
    let body = codex(&json!([
        call("a"),
        output("a", "still running"),
        output("a", "yielded"),
        call("b"),
        output("a", "news"),
        output("b", "done"),
    ]));
    let (body, _) = sent(Api::Responses, Vendor::Messages, &body);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[1]["content"].as_array().unwrap().len(), 1);
    let first = &messages[1]["content"][0]["content"];
    assert_eq!(first[0]["text"], "still running");
    assert_eq!(first[1]["text"], "yielded");
    let second = &messages[3]["content"];
    assert_eq!(second[0]["tool_use_id"], "b");
    assert_eq!(second[1]["text"], "Further output of an earlier call:");
    assert_eq!(second[2]["text"], "news");
}

fn search() -> Value {
    json!({ "model": "claude-opus-5-6", "max_tokens": 100,
        "messages": [{ "role": "user", "content": "Perform a web search for the query: rust" }],
        "tools": [{ "type": "web_search_20250305", "name": "web_search", "max_uses": 8,
            "allowed_domains": ["rust-lang.org"] }],
        "tool_choice": { "type": "tool", "name": "web_search" } })
}

#[test]
fn a_search_is_run_by_a_responses_vendor() {
    let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &search());
    assert_eq!(
        body["tools"],
        json!([{ "type": "web_search", "filters": { "allowed_domains": ["rust-lang.org"] } }])
    );
    assert_eq!(body["tool_choice"], "required");
    assert_eq!(notes, ["dropped max_tokens, tools.max_uses"]);
}

#[test]
fn a_question_that_only_a_hosted_tool_can_answer_is_not_answered_without_it() {
    let refused = |client: Api, vendor: Vendor, body: &Value| {
        let result = translate(client, vendor, body.to_string().as_bytes());
        assert!(
            matches!(result, Err(DecodeError::Unsupported(_))),
            "{body}: {result:?}"
        );
    };
    refused(Api::Messages, Vendor::Kimi, &search());
    let mut fetch = claude(&hello());
    fetch["tools"] = json!([{ "type": "web_fetch_20260318", "name": "web_fetch" }]);
    refused(Api::Messages, Vendor::ChatGpt, &fetch);
    let mut codex = codex(&json!("hi"));
    codex["tools"] = json!([{ "type": "web_search" }]);
    refused(Api::Responses, Vendor::Messages, &codex);

    let mut body = search();
    let own = json!({ "name": "a", "input_schema": { "type": "object" } });
    body["tools"].as_array_mut().unwrap().push(own);
    let (body, notes) = sent(Api::Messages, Vendor::Kimi, &body);
    assert_eq!(body["tools"][0]["name"], "a");
    assert_eq!(
        notes,
        ["dropped tool_choice, tools.max_uses, tools.web_search"]
    );
}

#[test]
fn a_search_chosen_beside_other_tools_is_offered_and_the_choice_named() {
    let mut body = search();
    let own = json!({ "name": "a", "input_schema": { "type": "object" } });
    body["tools"].as_array_mut().unwrap().push(own);
    let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(body["tools"][1]["type"], "web_search");
    assert_eq!(body.get("tool_choice"), None);
    assert_eq!(notes, ["dropped max_tokens, tool_choice, tools.max_uses"]);
}

#[test]
fn an_earlier_search_of_claude_stays_in_the_conversation() {
    let body = claude(&json!([
        { "role": "assistant", "content": [
            { "type": "server_tool_use", "id": "s", "name": "web_search", "input": { "query": "rust" } },
            { "type": "web_search_tool_result", "tool_use_id": "s", "content": [
                { "type": "web_search_result", "title": "Rust", "url": "https://rust-lang.org",
                  "encrypted_content": "x" },
            ] },
        ] },
        { "role": "user", "content": "go on" },
    ]));
    let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(
        body["input"][0]["content"][0]["text"],
        "(searched the web: rust)"
    );
    assert_eq!(
        body["input"][1]["content"][0]["text"],
        "(found: Rust https://rust-lang.org)"
    );
    assert_eq!(notes, ["dropped content.encrypted_content, max_tokens"]);
}

#[test]
fn codex_finds_tools_through_a_function_of_a_messages_vendor() {
    let found = json!({ "type": "namespace", "name": "mcp__lab", "description": "lab", "tools": [
        { "type": "function", "name": "add", "defer_loading": true, "parameters": { "type": "object" } },
    ] });
    let output = |id: &str, tools: Value| {
        json!({ "type": "tool_search_output", "call_id": id, "status": "completed",
            "execution": "client", "tools": tools })
    };
    let call = |id: &str| {
        json!({ "type": "tool_search_call", "call_id": id, "status": "completed",
            "execution": "client", "arguments": { "query": "add", "limit": 2 } })
    };
    let mut body = codex(&json!([
        call("a"),
        output("a", json!([found])),
        call("b"),
        output("b", json!([]))
    ]));
    body["tools"] = json!([{ "type": "tool_search", "execution": "client",
        "description": "find", "parameters": { "type": "object" } }]);
    let (body, notes) = sent(Api::Responses, Vendor::Messages, &body);
    assert_eq!(body["tools"][0]["name"], "tool_search");
    assert_eq!(body["tools"][1]["name"], "mcp__lab__add");
    let messages = &body["messages"];
    assert_eq!(messages[0]["content"][0]["input"]["query"], "add");
    let said = |at: usize| &messages[at]["content"][0]["content"][0]["text"];
    assert_eq!(said(1), "Now available: mcp__lab");
    assert_eq!(said(3), "No tool was found.");
    assert_eq!(notes, [] as [String; 0]);
}

#[test]
fn a_search_of_codex_is_run_by_openai_as_it_was_asked_for() {
    let mut body = codex(&json!("hi"));
    let asked = json!({ "type": "web_search", "external_web_access": false,
        "filters": { "allowed_domains": ["rust-lang.org"] } });
    body["tools"] = json!([asked]);
    let (made, notes) = sent(Api::Responses, Vendor::ChatGpt, &body);
    assert_eq!(made["tools"], json!([asked]));
    assert_eq!(notes, [] as [String; 0]);
}

#[test]
fn the_choice_of_a_tool_crosses_both_ways() {
    let mut body = claude(&hello());
    body["tools"] = json!([{ "name": "a", "input_schema": { "type": "object" } }]);
    let mut to_gpt = |choice: Value| {
        body["tool_choice"] = choice;
        let (body, notes) = sent(Api::Messages, Vendor::ChatGpt, &body);
        let parallel = body["parallel_tool_calls"].clone();
        (body["tool_choice"].clone(), parallel, notes.join("; "))
    };
    let limit = "dropped max_tokens";
    for (choice, expected) in [
        (json!({ "type": "auto" }), json!("auto")),
        (json!({ "type": "none" }), json!("none")),
        (json!({ "type": "any" }), json!("required")),
        (
            json!({ "type": "tool", "name": "a" }),
            json!({ "type": "function", "name": "a" }),
        ),
    ] {
        assert_eq!(to_gpt(choice), (expected, Value::Null, limit.to_owned()));
    }
    let (choice, parallel, _) =
        to_gpt(json!({ "type": "auto", "disable_parallel_tool_use": true }));
    assert_eq!((choice, parallel), (json!("auto"), json!(false)));
    let (choice, _, notes) = to_gpt(json!({ "type": "new", "shiny": 1 }));
    assert_eq!(choice, Value::Null);
    assert_eq!(notes, "dropped max_tokens, tool_choice, tool_choice.shiny");

    let mut body = codex(&json!("hi"));
    body["tools"] = json!([{ "type": "function", "name": "a" }]);
    let mut to_claude = |choice: Value| {
        body["tool_choice"] = choice;
        let (body, notes) = sent(Api::Responses, Vendor::Messages, &body);
        (body["tool_choice"].clone(), notes.join("; "))
    };
    for (choice, expected) in [
        (json!("auto"), json!({ "type": "auto" })),
        (json!("none"), json!({ "type": "none" })),
        (json!("required"), json!({ "type": "any" })),
        (
            json!({ "type": "function", "name": "a" }),
            json!({ "type": "tool", "name": "a" }),
        ),
    ] {
        assert_eq!(to_claude(choice), (expected, String::new()));
    }
    for (choice, expected) in [
        (json!({ "type": "new" }), Value::Null),
        (
            json!({ "type": "function", "name": "gone" }),
            json!({ "type": "auto" }),
        ),
    ] {
        assert_eq!(
            to_claude(choice),
            (expected, "dropped tool_choice".to_owned())
        );
    }
}

#[test]
fn what_is_left_out_of_any_part_of_a_question_is_named() {
    let text = json!({ "type": "text", "media_type": "text/plain", "data": "b" });
    let mut body = claude(&json!([
        { "role": "user", "content": [
            { "type": "document", "source": text, "new_in_document": 1 },
        ] },
        { "role": "assistant", "content": [
            { "type": "tool_use", "id": "t", "name": "a", "input": {}, "new_in_call": 1 },
        ] },
        { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "t", "new_in_result": 1, "content": [
                { "type": "tool_reference", "tool_name": "b", "new_in_reference": 1 },
            ] },
        ] },
        { "role": "system", "content": [{ "type": "text", "text": "x", "new_in_system": 1 }] },
    ]));
    let format = json!({ "type": "json_schema", "schema": {}, "new_in_format": 1 });
    body["output_config"] = json!({ "format": format });
    body["thinking"] = json!({ "type": "new" });
    let (_, notes) = sent(Api::Messages, Vendor::ChatGpt, &body);
    assert_eq!(
        notes,
        [
            "dropped content.new_in_call, content.new_in_document, content.new_in_reference, \
             content.new_in_result, content.new_in_system, max_tokens, \
             output_config.format.new_in_format, thinking"
        ]
    );
}

#[test]
fn an_earlier_call_keeps_its_kind_and_its_whole_name() {
    let body = codex(&json!([
        { "type": "custom_tool_call", "call_id": "c", "name": "patch", "input": "*** Begin" },
        { "type": "custom_tool_call_output", "call_id": "c", "output": "ok" },
        { "type": "function_call", "call_id": "f", "name": "add", "namespace": "mcp__lab",
            "arguments": "{}" },
    ]));
    let (gpt, _) = sent(Api::Responses, Vendor::ChatGpt, &body);
    let input = &gpt["input"];
    assert_eq!(input[0]["type"], "custom_tool_call");
    assert_eq!(input[0]["input"], "*** Begin");
    assert_eq!(input[1]["type"], "custom_tool_call_output");
    let (claude, _) = sent(Api::Responses, Vendor::Messages, &body);
    let last = claude["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["content"][0]["name"], "mcp__lab__add");
}
