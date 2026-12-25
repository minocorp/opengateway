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
fn items_written_at_once_reach_every_client_whole_and_in_order() {
    let call = |arguments: &str| json!({ "type": "function_call", "call_id": "c", "name": "add", "arguments": arguments });
    let text = |delta: &str| json!({ "type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": delta });
    let upstream = frames(&[
        json!({ "type": "response.created", "response": { "id": "r", "model": "m" } }),
        text("one "),
        json!({ "type": "response.output_item.added", "output_index": 1, "item": call("") }),
        json!({ "type": "response.function_call_arguments.delta", "output_index": 1, "delta": "{\"a\":" }),
        text("two"),
        json!({ "type": "response.function_call_arguments.delta", "output_index": 1, "delta": "1}" }),
        json!({ "type": "response.output_item.done", "output_index": 1, "item": call("{\"a\":1}") }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item":
            { "type": "message", "content": [{ "type": "output_text", "text": "one two" }] } }),
        json!({ "type": "response.completed", "response": {} }),
    ]);
    let claude = events(&streamed(Api::Messages, Vendor::ChatGpt, &upstream));
    let said: Vec<_> = claude
        .iter()
        .filter(|event| event["type"].as_str().unwrap().starts_with("content"))
        .map(|event| {
            let delta = &event["delta"];
            let text = delta["text"].as_str().or(delta["partial_json"].as_str());
            (event["index"].as_u64().unwrap(), text)
        })
        .collect();
    assert_eq!(
        said,
        [
            (0, None),
            (0, Some("one ")),
            (0, Some("two")),
            (0, None),
            (1, None),
            (1, Some("{\"a\":1}")),
            (1, None),
        ]
    );
    let codex = events(&streamed(Api::Responses, Vendor::ChatGpt, &upstream));
    let output = &codex.last().unwrap()["response"]["output"];
    assert_eq!(output[0]["type"], "message");
    assert_eq!(output[1]["type"], "function_call");
}

#[test]
fn usage_beyond_every_number_is_the_highest_number() {
    let mut answer = claude_answer();
    answer["usage"]["input_tokens"] = json!(u64::MAX);
    let usage = &whole(Api::Responses, Vendor::Messages, &answer)["usage"];
    assert_eq!(usage["input_tokens"], u64::MAX);
    assert_eq!(usage["total_tokens"], u64::MAX);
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
