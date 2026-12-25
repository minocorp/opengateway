#![expect(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions are not covered by clippy.toml test allowances"
)]

use bytes::Bytes;
use insta::assert_snapshot;
use proto::error::{DecodeError, ErrorBody, ErrorKind};
use proto::translate::{self, Back, Collector, Stream, To, Vendor};
use proto::{Api, sse};
use serde_json::{Value, json};

// What the answer is turned back with after a request that declares Codex's tools.
fn back(client: Api, vendor: Vendor) -> Back {
    let body = match client {
        Api::Messages => json!({ "model": "m", "messages": [] }),
        Api::Responses => json!({ "model": "m", "input": "hi", "tools": [
            { "type": "custom", "name": "patch" },
            { "type": "namespace", "name": "mcp__lab", "tools": [{ "type": "function", "name": "add" }] },
        ] }),
    };
    let to = To {
        vendor,
        model: "stand-in",
        conversation: None,
    };
    translate::request(client, &to, body.to_string().as_bytes())
        .unwrap()
        .back
}

fn fixture(name: &str) -> Vec<sse::Frame> {
    let path = format!(
        "{}/tests/fixtures/upstream/{name}.sse",
        env!("CARGO_MANIFEST_DIR")
    );
    parsed(&std::fs::read(path).unwrap())
}

fn parsed(stream: &[u8]) -> Vec<sse::Frame> {
    let mut events = sse::Events::default();
    events.push(stream);
    std::iter::from_fn(|| events.take())
        .filter_map(|raw| sse::parse(&raw))
        .collect()
}

fn frames(events: &[Value]) -> Vec<sse::Frame> {
    events
        .iter()
        .map(|event| sse::Frame {
            event: event["type"].as_str().map(str::to_owned),
            data: event.to_string(),
        })
        .collect()
}

fn streamed(client: Api, vendor: Vendor, upstream: &[sse::Frame]) -> String {
    let mut stream = Stream::new(back(client, vendor));
    let mut out: Vec<Bytes> = Vec::new();
    for frame in upstream {
        out.extend(stream.push(frame).unwrap());
    }
    out.extend(stream.finish());
    String::from_utf8(out.concat()).unwrap()
}

fn events(stream: &str) -> Vec<Value> {
    parsed(stream.as_bytes())
        .iter()
        .map(|frame| serde_json::from_str(&frame.data).unwrap())
        .collect()
}

fn collected(client: Api, vendor: Vendor, upstream: &[sse::Frame]) -> Result<Value, DecodeError> {
    let mut collector = Collector::new(back(client, vendor));
    for frame in upstream {
        collector.push(frame)?;
    }
    Ok(serde_json::from_slice(&collector.finish()?).unwrap())
}

fn whole(client: Api, vendor: Vendor, answer: &Value) -> Value {
    let body = translate::answer(&back(client, vendor), answer.to_string().as_bytes()).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn claude_answer() -> Value {
    json!({ "id": "msg_1", "model": "claude-opus-5-6", "stop_reason": "tool_use",
        "content": [
            { "type": "thinking", "thinking": "secret", "signature": "s" },
            { "type": "text", "text": "done" },
            { "type": "tool_use", "id": "t1", "name": "patch", "input": { "input": "*** Begin" } },
            { "type": "tool_use", "id": "t2", "name": "mcp__lab__add", "input": { "a": 1 } },
        ],
        "usage": { "input_tokens": 3, "cache_read_input_tokens": 5, "output_tokens": 7 } })
}

fn claude_stream() -> Vec<sse::Frame> {
    let block = |index: u32, block: Value, delta: Value| {
        [
            json!({ "type": "content_block_start", "index": index, "content_block": block }),
            json!({ "type": "content_block_delta", "index": index, "delta": delta }),
            json!({ "type": "content_block_stop", "index": index }),
        ]
    };
    let tool =
        |id: &str, name: &str| json!({ "type": "tool_use", "id": id, "name": name, "input": {} });
    let input = |json: &str| json!({ "type": "input_json_delta", "partial_json": json });
    let mut events = vec![json!({ "type": "message_start", "message":
        { "id": "msg_1", "model": "claude-opus-5-6", "usage": { "input_tokens": 3, "cache_read_input_tokens": 5 } } })];
    events.extend(block(
        0,
        json!({ "type": "thinking", "thinking": "" }),
        json!({ "type": "thinking_delta", "thinking": "secret" }),
    ));
    events.extend(block(
        1,
        json!({ "type": "text", "text": "" }),
        json!({ "type": "text_delta", "text": "done" }),
    ));
    events.extend(block(
        2,
        tool("t1", "patch"),
        input(r#"{"input":"*** Begin"}"#),
    ));
    events.extend(block(3, tool("t2", "mcp__lab__add"), input(r#"{"a":1}"#)));
    events.push(
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" },
        "usage": { "output_tokens": 7 } }),
    );
    events.push(json!({ "type": "message_stop" }));
    frames(&events)
}

#[test]
fn a_claude_answer_reaches_codex_with_its_tools_named_back() {
    let answer = whole(Api::Responses, Vendor::Messages, &claude_answer());
    assert_eq!(answer["model"], "claude-opus-5-6");
    assert!(!answer.to_string().contains("secret"));
    let output = &answer["output"];
    assert_eq!(output[1]["type"], "custom_tool_call");
    assert_eq!(output[1]["input"], "*** Begin");
    assert_eq!(output[2]["namespace"], "mcp__lab");
    assert_eq!(output[2]["name"], "add");
    assert_eq!(output[1].get("encrypted_function_args"), None);
    assert_eq!(output[2]["encrypted_function_args"], json!([]));
    assert_eq!(answer["usage"]["input_tokens"], 8);
}

#[test]
fn a_claude_stream_reaches_codex_like_the_whole_answer() {
    let stream = streamed(Api::Responses, Vendor::Messages, &claude_stream());
    assert!(!stream.contains("secret"));
    assert_snapshot!(stream);
    let completed = events(&stream).pop().unwrap();
    let collected = collected(Api::Responses, Vendor::Messages, &claude_stream()).unwrap();
    assert_eq!(completed["response"], collected);
    assert_eq!(
        collected,
        whole(Api::Responses, Vendor::Messages, &claude_answer())
    );
}

#[test]
fn a_gpt_answer_reaches_claude_without_reasoning_and_with_usable_ids() {
    let answer = json!({ "id": "resp_1", "model": "gpt-6.1-sol", "status": "completed",
        "output": [
            { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "secret" }] },
            { "type": "message", "content": [{ "type": "output_text", "text": "hi" }] },
            { "type": "function_call", "call_id": "run:0", "name": "Bash", "arguments": "{\"b\":1,\"a\":2}" },
        ],
        "usage": { "input_tokens": 10, "output_tokens": 2, "input_tokens_details": { "cached_tokens": 4 } } });
    let answer = whole(Api::Messages, Vendor::ChatGpt, &answer);
    assert_eq!(answer["model"], "gpt-6.1-sol");
    assert_eq!(answer["content"][1]["id"], "run_0");
    assert_eq!(answer["stop_reason"], "tool_use");
    assert_eq!(answer["usage"]["input_tokens"], 6);
    assert!(!answer.to_string().contains("secret"));
}

#[test]
fn an_answer_that_names_no_model_is_the_stand_ins() {
    let mut answer = claude_answer();
    answer["model"] = json!("");
    assert_eq!(
        whole(Api::Messages, Vendor::Messages, &answer)["model"],
        "stand-in"
    );
}

#[test]
fn vendor_streams_become_the_clients_stream() {
    for (client, vendor, name) in [
        (Api::Messages, Vendor::ChatGpt, "openai-responses-text"),
        (
            Api::Messages,
            Vendor::ChatGpt,
            "openai-responses-function_call",
        ),
        (Api::Messages, Vendor::ChatGpt, "openai-responses-reasoning"),
        (Api::Messages, Vendor::Messages, "anthropic-thinking"),
        (Api::Messages, Vendor::Messages, "anthropic-tool_use"),
        (Api::Responses, Vendor::Messages, "anthropic-text"),
    ] {
        assert_snapshot!(
            format!("{name}_{client:?}"),
            streamed(client, vendor, &fixture(name))
        );
    }
}

#[test]
fn parts_of_reasoning_are_not_taken_for_text() {
    let part = json!({ "type": "reasoning_text", "text": "secret" });
    let upstream = frames(&[
        json!({ "type": "response.created", "response": { "id": "r", "model": "m" } }),
        json!({ "type": "response.content_part.done", "output_index": 0, "content_index": 0, "part": part }),
        json!({ "type": "response.completed", "response": {} }),
    ]);
    assert!(!streamed(Api::Messages, Vendor::ChatGpt, &upstream).contains("secret"));
}

#[test]
fn an_unknown_item_fails_the_stream_instead_of_vanishing() {
    let upstream = frames(&[
        json!({ "type": "response.output_item.done", "output_index": 0, "item": { "type": "hologram" } }),
    ]);
    let mut stream = Stream::new(back(Api::Messages, Vendor::ChatGpt));
    assert!(matches!(
        stream.push(&upstream[0]),
        Err(DecodeError::Unsupported(_))
    ));
}

#[test]
fn a_stream_that_stops_short_ends_as_a_failure_in_the_clients_form() {
    let started = &claude_stream()[..6];
    let codex = events(&streamed(Api::Responses, Vendor::Messages, started));
    let last = codex.last().unwrap();
    assert_eq!(last["type"], "response.failed");
    assert_eq!(last["response"]["id"], "msg_1");
    assert_eq!(last["response"]["error"]["code"], "server_error");
    let claude = events(&streamed(Api::Messages, Vendor::Messages, started));
    assert_eq!(claude.last().unwrap()["type"], "error");
    assert!(collected(Api::Messages, Vendor::Messages, started).is_err());
}

#[test]
fn a_failed_stream_says_nothing_more() {
    let mut stream = Stream::new(back(Api::Responses, Vendor::Messages));
    let error = ErrorBody::new(400, ErrorKind::InvalidRequest, "no");
    let sent = stream.fail(&error);
    assert_eq!(sent, [error.sse(Api::Responses)]);
    assert_eq!(stream.push(&claude_stream()[0]).unwrap(), [] as [Bytes; 0]);
    assert_eq!(stream.finish(), [] as [Bytes; 0]);
}

#[test]
fn a_context_overflow_is_worded_for_claude_code_to_compact() {
    let upstream = frames(&[json!({ "type": "response.failed", "response":
        { "error": { "code": "context_length_exceeded", "message": "too big" } } })]);
    let out = events(&streamed(Api::Messages, Vendor::ChatGpt, &upstream));
    assert_eq!(out[0]["error"]["type"], "invalid_request_error");
    assert_eq!(out[0]["error"]["message"], "prompt is too long: too big");
}

#[test]
fn a_vendors_error_event_ends_the_stream_in_the_clients_form() {
    for (vendor, name, message) in [
        (Vendor::Messages, "anthropic-error", "Overloaded"),
        (Vendor::ChatGpt, "openai-responses-error", ""),
        (Vendor::ChatGpt, "openai-responses-failed", ""),
    ] {
        let claude = events(&streamed(Api::Messages, vendor, &fixture(name)));
        assert_eq!(claude.last().unwrap()["type"], "error", "{name}");
        let codex = events(&streamed(Api::Responses, vendor, &fixture(name)));
        let last = codex.last().unwrap();
        assert_eq!(last["type"], "response.failed", "{name}");
        let said = last["response"]["error"]["message"].as_str().unwrap();
        assert!(
            said.contains(message) && !said.contains("broke off"),
            "{name}: {said}"
        );
    }
}

#[test]
fn errors_take_the_clients_form() {
    let limit = ErrorBody {
        resets_at: Some(1_700_000_000),
        ..ErrorBody::new(429, ErrorKind::UsageLimit, "used up")
    };
    assert_snapshot!(
        [
            limit.json(Api::Messages),
            limit.json(Api::Responses),
            limit.sse(Api::Messages),
            limit.sse(Api::Responses),
        ]
        .map(|bytes| String::from_utf8(bytes.to_vec()).unwrap())
        .join("\n")
    );
}

#[test]
fn a_question_that_is_too_long_can_be_shortened_by_each_client() {
    let error = ErrorBody::new(400, ErrorKind::TooLong, "prompt is too long");
    let whole = |api| serde_json::from_slice::<Value>(&error.json(api)).unwrap();
    assert_eq!(
        whole(Api::Messages)["error"],
        json!({ "type": "invalid_request_error", "message": "prompt is too long" })
    );
    assert_eq!(
        whole(Api::Responses)["error"]["code"],
        "context_length_exceeded"
    );
    let stream = String::from_utf8(error.sse(Api::Responses).to_vec()).unwrap();
    assert_eq!(
        events(&stream)[0]["response"]["error"]["code"],
        "context_length_exceeded"
    );
}

#[test]
fn a_refusal_of_claude_reaches_codex_with_its_explanation() {
    let answer = |explanation: Value| {
        json!({ "id": "msg_1", "model": "claude-opus-5-6", "content": [], "stop_reason": "refusal",
            "stop_details": { "type": "refusal", "category": "cyber", "explanation": explanation } })
    };
    let declined = whole(
        Api::Responses,
        Vendor::Messages,
        &answer(json!("could enable harm")),
    );
    assert_eq!(declined["status"], "completed");
    assert_eq!(
        declined["output"][0]["content"][0]["text"],
        "could enable harm"
    );
    let unexplained = whole(Api::Responses, Vendor::Messages, &answer(Value::Null));
    assert_eq!(
        unexplained["output"][0]["content"][0]["text"],
        "The model declined to answer."
    );

    let upstream = frames(&[
        json!({ "type": "message_start", "message": { "id": "msg_1", "model": "claude-opus-5-6" } }),
        json!({ "type": "message_delta", "delta": answer(json!("could enable harm")) }),
        json!({ "type": "message_stop" }),
    ]);
    let codex = events(&streamed(Api::Responses, Vendor::Messages, &upstream));
    assert_eq!(
        codex.last().unwrap()["response"]["output"],
        declined["output"]
    );
    let claude = events(&streamed(Api::Messages, Vendor::OtherMessages, &upstream));
    let ending = &claude[claude.len() - 2]["delta"];
    assert_eq!(ending["stop_details"]["explanation"], "could enable harm");
}

#[test]
fn a_search_of_gpt_reaches_claude_code_as_one_of_anthropic() {
    let searched = json!({ "type": "web_search_call", "id": "ws_1", "status": "completed",
        "action": { "type": "search", "queries": ["rust", "rust news"] } });
    let opened = json!({ "type": "web_search_call", "id": "ws_2", "status": "completed",
        "action": { "type": "open_page", "url": "https://rust-lang.org" } });
    let citation = json!({ "type": "url_citation", "start_index": 0, "end_index": 4,
        "url": "https://rust-lang.org", "title": "Rust" });
    let message = json!({ "type": "message", "content": [
        { "type": "output_text", "text": "Rust is out.", "annotations": [citation, citation] },
    ] });
    let output = json!([searched, opened, message]);
    let whole = whole(
        Api::Messages,
        Vendor::ChatGpt,
        &json!({ "id": "resp_1", "model": "gpt-6.1-sol", "status": "completed", "output": output }),
    );
    let content = &whole["content"];
    assert_eq!(content[0]["text"], "Rust is out.");
    assert_eq!(content[1]["type"], "server_tool_use");
    assert_eq!(content[1]["input"], json!({ "query": "rust, rust news" }));
    assert_eq!(content[2]["tool_use_id"], content[1]["id"]);
    assert_eq!(content[2]["content"].as_array().unwrap().len(), 1);
    assert_eq!(content[2]["content"][0]["title"], "Rust");
    assert_eq!(content[2]["content"][0]["url"], "https://rust-lang.org");
    assert_eq!(whole["usage"]["server_tool_use"]["web_search_requests"], 1);

    let mut upstream = vec![
        json!({ "type": "response.created", "response": { "id": "resp_1", "model": "gpt-6.1-sol" } }),
    ];
    for (index, item) in output.as_array().unwrap().iter().enumerate() {
        upstream.push(
            json!({ "type": "response.output_item.done", "output_index": index, "item": item }),
        );
    }
    upstream.push(json!({ "type": "response.completed", "response": {} }));
    let upstream = frames(&upstream);
    assert_eq!(
        collected(Api::Messages, Vendor::ChatGpt, &upstream).unwrap(),
        whole
    );
    let stream = events(&streamed(Api::Messages, Vendor::ChatGpt, &upstream));
    let blocks: Vec<&Value> = stream
        .iter()
        .filter(|event| event["type"] == "content_block_start")
        .map(|event| &event["content_block"])
        .collect();
    assert_eq!(blocks[1]["id"], content[1]["id"]);
    assert_eq!(*blocks[2], content[2]);
    let delta = stream
        .iter()
        .find(|event| event["delta"]["type"] == "input_json_delta")
        .unwrap();
    assert_eq!(
        delta["delta"]["partial_json"],
        r#"{"query":"rust, rust news"}"#
    );
    let usage = &stream[stream.len() - 2]["usage"];
    assert_eq!(usage["server_tool_use"]["web_search_requests"], 1);
}

#[test]
fn a_search_for_tools_comes_back_to_codex_as_one() {
    let body = json!({ "model": "m", "input": "hi", "tools": [
        { "type": "tool_search", "execution": "client", "parameters": { "type": "object" } },
    ] });
    let to = To {
        vendor: Vendor::Messages,
        model: "stand-in",
        conversation: None,
    };
    let back = translate::request(Api::Responses, &to, body.to_string().as_bytes())
        .unwrap()
        .back;
    let mut stream = Stream::new(back);
    let mut out: Vec<Bytes> = Vec::new();
    let call = json!({ "type": "tool_use", "id": "t", "name": "tool_search", "input": {} });
    let input = json!({ "type": "input_json_delta", "partial_json": r#"{"query":"add"}"# });
    for frame in frames(&[
        json!({ "type": "message_start", "message": { "id": "msg_1", "model": "claude-opus-5-6" } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": call }),
        json!({ "type": "content_block_delta", "index": 0, "delta": input }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
    ]) {
        out.extend(stream.push(&frame).unwrap());
    }
    out.extend(stream.finish());
    let codex = events(&String::from_utf8(out.concat()).unwrap());
    assert_eq!(
        codex.last().unwrap()["response"]["output"][0],
        json!({ "type": "tool_search_call", "id": "tsc_msg_1_0", "call_id": "t",
            "status": "completed", "execution": "client", "arguments": { "query": "add" } })
    );
}

#[test]
fn why_an_answer_ended_crosses_both_ways() {
    let from_claude = |reason: &str| {
        let mut answer = claude_answer();
        answer["content"] = json!([]);
        answer["stop_reason"] = json!(reason);
        let answer = whole(Api::Responses, Vendor::Messages, &answer);
        let why = answer["incomplete_details"]["reason"].clone();
        (answer["status"].clone(), why)
    };
    for (reason, status, why) in [
        ("end_turn", "completed", Value::Null),
        ("stop_sequence", "completed", Value::Null),
        ("max_tokens", "incomplete", json!("max_output_tokens")),
        ("model_context_window_exceeded", "failed", Value::Null),
        ("refusal", "completed", Value::Null),
    ] {
        assert_eq!(from_claude(reason), (json!(status), why), "{reason}");
    }
    let from_gpt = |reason: &str| {
        let answer = json!({ "id": "r", "model": "m", "status": "incomplete", "output": [],
            "incomplete_details": { "reason": reason } });
        whole(Api::Messages, Vendor::ChatGpt, &answer)["stop_reason"].clone()
    };
    assert_eq!(from_gpt("max_output_tokens"), "max_tokens");
    assert_eq!(from_gpt("content_filter"), "refusal");
}

#[test]
fn a_stream_that_names_no_model_is_the_stand_ins() {
    let mut upstream = claude_stream();
    upstream[0].data = upstream[0].data.replace("claude-opus-5-6", "");
    let stream = events(&streamed(Api::Messages, Vendor::Messages, &upstream));
    assert_eq!(stream[0]["message"]["model"], "stand-in");
    let collected = collected(Api::Messages, Vendor::Messages, &upstream).unwrap();
    assert_eq!(collected["model"], "stand-in");
}

#[test]
fn what_a_vendor_says_only_at_the_beginning_or_the_end_is_not_lost() {
    let start = json!({ "type": "message_start", "message": { "id": "m", "model": "m" } });
    let block = |index: u32, block: Value| {
        [
            json!({ "type": "content_block_start", "index": index, "content_block": block }),
            json!({ "type": "content_block_stop", "index": index }),
        ]
    };
    let mut claude = vec![start];
    claude.extend(block(0, json!({ "type": "text", "text": "hi" })));
    claude.extend(block(
        1,
        json!({ "type": "tool_use", "id": "t", "name": "add", "input": { "a": 1 } }),
    ));
    claude.push(json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }));
    claude.push(json!({ "type": "message_stop" }));
    let said = json!({ "type": "message", "content": [{ "type": "output_text", "text": "hi" }] });
    let called =
        json!({ "type": "function_call", "call_id": "t", "name": "add", "arguments": "{\"a\":1}" });
    let gpt = [
        json!({ "type": "response.created", "response": { "id": "m", "model": "m" } }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": said }),
        json!({ "type": "response.output_item.done", "output_index": 1, "item": called }),
        json!({ "type": "response.completed", "response": { "status": "completed" } }),
    ];
    for (vendor, upstream) in [
        (Vendor::Messages, frames(&claude)),
        (Vendor::ChatGpt, frames(&gpt)),
    ] {
        let answer = collected(Api::Messages, vendor, &upstream).unwrap();
        assert_eq!(answer["content"][0]["text"], "hi", "{vendor:?}");
        assert_eq!(answer["content"][1]["input"], json!({ "a": 1 }));
        assert_eq!(answer["stop_reason"], "tool_use");
        let stream = events(&streamed(Api::Messages, vendor, &upstream));
        let stops = stream.iter().filter(|e| e["type"] == "content_block_stop");
        assert_eq!(stops.count(), 2, "{vendor:?}");
    }
}

#[test]
fn a_refusal_of_gpt_is_one_for_claude_code_too() {
    let refusal = json!({ "type": "refusal", "refusal": "no" });
    let message = json!({ "type": "message", "content": [refusal] });
    let created = json!({ "type": "response.created", "response": { "id": "r", "model": "m" } });
    let completed = json!({ "type": "response.completed", "response": {} });
    let done = [
        json!({ "type": "response.content_part.done", "output_index": 0, "content_index": 0,
            "part": refusal }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": message }),
        json!({ "type": "response.refusal.delta", "output_index": 0, "content_index": 0,
            "delta": "no" }),
    ];
    let whole_answer = json!({ "id": "r", "model": "m", "output": [message] });
    let mut answers = vec![whole(Api::Messages, Vendor::ChatGpt, &whole_answer)];
    for event in done {
        let upstream = frames(&[created.clone(), event, completed.clone()]);
        answers.push(collected(Api::Messages, Vendor::ChatGpt, &upstream).unwrap());
    }
    for answer in answers {
        assert_eq!(answer["content"][0]["text"], "no");
        assert_eq!(answer["stop_reason"], "refusal");
    }
}
