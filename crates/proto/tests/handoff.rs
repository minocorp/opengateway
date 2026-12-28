use proto::adapt::{self, IdentityPolicy, Target, UpstreamKind};
use proto::codec::{EncodeOptions, Note};
use proto::devin::{Metadata, encode_request as encode_devin};
use proto::features::{Feature, Features};
use proto::ir::{Item, Part, Role, ToolCall, ToolKind};
use proto::reject::Rejection;
use proto::{chat, messages, responses};
use serde_json::{Value, json};

fn target(upstream: UpstreamKind) -> Target {
    let mut unsupported = Features::default();
    if matches!(upstream, UpstreamKind::Messages | UpstreamKind::Devin) {
        unsupported.insert(Feature::MidConversationSystem);
    }
    if upstream == UpstreamKind::Responses {
        unsupported.insert(Feature::Stop);
    }
    Target {
        upstream,
        identity: IdentityPolicy::PassThrough,
        system_replace: Vec::new(),
        system_prepend: None,
        tool_replace: Vec::new(),
        supported_efforts: None,
        supported_thinking: None,
        unsupported,
        drop_hosted_tools: true,
        wrap_custom_tools: upstream != UpstreamKind::Responses,
        max_output: Some(16_384),
    }
}

fn devin_meta() -> Metadata<'static> {
    Metadata {
        ide_name: "chisel",
        ide_version: "1.0.0",
        extension_name: "chisel",
        extension_version: "1.0.0",
        api_key: "devin-session-token$test",
        locale: "en",
        user_jwt: Some("jwt"),
    }
}

fn encode_options() -> EncodeOptions {
    EncodeOptions {
        default_max_output: Some(4096),
        ..EncodeOptions::default()
    }
}

#[test]
fn direct_caller_on_tool_use_decodes_losslessly_and_preserves_raw_input() {
    let body = br#"{
        "model": "claude-opus-4-6",
        "max_tokens": 1024,
        "messages": [
            {"role": "user", "content": "run ls"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "Sure.", "citations": null},
                {"type": "tool_use", "id": "toolu_01", "name": "Bash", "input": {"b": 1,  "a": 2}, "caller": {"type": "direct"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_01", "content": "ok"}
            ]}
        ]
    }"#;

    let decoded = messages::decode_request_with_notes(body).unwrap();
    assert_eq!(decoded.notes, Vec::new());
    let Some(Item::ToolCall(ToolCall {
        id,
        name,
        kind: ToolKind::Function,
        arguments,
    })) = decoded.request.items.get(2)
    else {
        panic!("expected tool call item");
    };
    assert_eq!(id, "toolu_01");
    assert_eq!(name, "Bash");
    assert_eq!(arguments, r#"{"b": 1,  "a": 2}"#);
}

#[test]
fn anthropic_history_hands_off_to_every_upstream() {
    let base_body = json!({
        "model": "claude-opus-4-6",
        "max_tokens": 1024,
        "system": [{"type": "text", "text": "Be concise."}],
        "tools": [{
            "name": "Bash",
            "description": "run command",
            "input_schema": {"type": "object", "properties": {"cmd": {"type": "string"}}}
        }],
        "messages": [
            {"role": "user", "content": "check status"},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "plan", "signature": "sig_1", "vendor_meta": 1},
                {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "rust"}},
                {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": []},
                {"type": "text", "text": "Checked.", "citations": [{"type": "web_search_result_location", "url": "https://example.com"}]},
                {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"cmd": "git status"}, "caller": {"type": "direct"}},
                {"type": "tool_use", "id": "toolu_2", "name": "Bash", "input": {"cmd": "ls"}, "caller": {"type": "code_execution_20250825", "tool_id": "srvtoolu_2"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "clean"},
                {"type": "tool_result", "tool_use_id": "toolu_2", "content": "Cargo.toml"}
            ]}
        ]
    });

    let decoded =
        messages::decode_request_with_notes(&serde_json::to_vec(&base_body).unwrap()).unwrap();
    assert!(decoded.notes.contains(&Note::ForeignHistoryDropped));
    assert!(decoded.notes.contains(&Note::HistoryMetadataDropped));

    for upstream in [
        UpstreamKind::Messages,
        UpstreamKind::Responses,
        UpstreamKind::Chat,
        UpstreamKind::Devin,
    ] {
        let mut req = decoded.request.clone();
        let adapted = adapt::adapt(&mut req, &target(upstream));
        if upstream != UpstreamKind::Messages {
            assert!(
                adapted.notes.contains(&Note::ForeignReasoningDropped),
                "{upstream:?}"
            );
        }
        match upstream {
            UpstreamKind::Messages => {
                let encoded = messages::encode_request(&req, &encode_options()).unwrap();
                assert!(!encoded.body.is_empty());
            }
            UpstreamKind::Responses => {
                let encoded = responses::encode_request(&req, &encode_options()).unwrap();
                assert!(!encoded.body.is_empty());
            }
            UpstreamKind::Chat => {
                let encoded = chat::encode_request(&req, &encode_options()).unwrap();
                assert!(!encoded.body.is_empty());
            }
            UpstreamKind::Gemini => {
                let encoded = proto::gemini::encode_request(&req, &encode_options()).unwrap();
                assert!(!encoded.body.is_empty());
            }
            UpstreamKind::Devin => {
                let encoded = encode_devin(&req, &encode_options(), &devin_meta()).unwrap();
                assert!(!encoded.body.is_empty());
            }
        }
    }
}

#[test]
fn anthropic_unnamed_schema_and_untitled_document_hand_off_to_openai() {
    let body = json!({
        "model": "claude-opus-4-6",
        "max_tokens": 1024,
        "output_config": {
            "format": {
                "type": "json_schema",
                "schema": {"type": "object", "properties": {"ok": {"type": "boolean"}}}
            }
        },
        "messages": [{
            "role": "user",
            "content": [
                {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBERi0="}},
                {"type": "text", "text": "summarize"}
            ]
        }]
    });

    let decoded = messages::decode_request(&serde_json::to_vec(&body).unwrap()).unwrap();

    for upstream in [UpstreamKind::Responses, UpstreamKind::Chat] {
        let mut req = decoded.clone();
        let adapted = adapt::adapt(&mut req, &target(upstream));
        assert!(adapted.notes.contains(&Note::SchemaNameDefaulted));
        assert!(adapted.notes.contains(&Note::DocumentTitleDefaulted));

        let again = adapt::adapt(&mut req, &target(upstream));
        assert_eq!(again.notes, Vec::new());

        let body = match upstream {
            UpstreamKind::Responses => {
                responses::encode_request(&req, &encode_options())
                    .unwrap()
                    .body
            }
            UpstreamKind::Chat => chat::encode_request(&req, &encode_options()).unwrap().body,
            UpstreamKind::Messages | UpstreamKind::Gemini | UpstreamKind::Devin => {
                unreachable!()
            }
        };
        let value: Value = serde_json::from_slice(&body).unwrap();
        let text = value.to_string();
        assert!(text.contains("document.pdf"), "{text}");
        assert!(text.contains("\"output\""), "{text}");
    }
}

#[test]
fn openai_responses_history_hands_off_to_every_upstream() {
    let weird_id = format!("fc_1|part.2:{}", "x".repeat(60));
    let body = json!({
        "model": "gpt-5",
        "input": [
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "find docs"}]},
            {"type": "reasoning", "id": "rs_1", "status": "completed", "summary": [{"type": "summary_text", "text": "thinking"}], "encrypted_content": "enc_blob", "vendor_tag": "v1"},
            {"type": "web_search_call", "id": "ws_1", "status": "completed"},
            {"type": "compaction", "id": "cmp_1", "encrypted_content": "opaque"},
            {
                "type": "message",
                "id": "msg_1",
                "role": "assistant",
                "status": "completed",
                "phase": "commentary",
                "content": [
                    {"type": "output_text", "text": "Found it.", "annotations": [{"type": "url_citation", "url": "https://example.com"}], "logprobs": []},
                    {"type": "refusal", "refusal": "Skipped private data."}
                ]
            },
            {"type": "function_call", "id": "fc_item_1", "status": "completed", "call_id": weird_id, "name": "read", "arguments": "", "namespace": "tools"},
            {"type": "function_call_output", "call_id": weird_id, "output": "file contents"},
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "next"}]}
        ],
        "tools": [{"type": "function", "name": "read", "parameters": {"type": "object", "properties": {}}}]
    });

    let decoded =
        responses::decode_request_with_notes(&serde_json::to_vec(&body).unwrap()).unwrap();
    assert!(decoded.notes.contains(&Note::ForeignHistoryDropped));
    assert!(decoded.notes.contains(&Note::HistoryMetadataDropped));
    assert!(decoded.request.items.iter().any(|item| matches!(
        item,
        Item::Message { role: Role::Assistant, parts }
            if parts == &[Part::Text("Found it.".to_owned()), Part::Text("Skipped private data.".to_owned())]
    )));

    let mut for_messages = decoded.request.clone();
    let adapted = adapt::adapt(&mut for_messages, &target(UpstreamKind::Messages));
    assert!(adapted.notes.contains(&Note::ForeignReasoningDropped));
    assert!(adapted.notes.contains(&Note::ToolCallIdsNormalized));

    let again = adapt::adapt(&mut for_messages, &target(UpstreamKind::Messages));
    assert_eq!(again.notes, Vec::new());

    let encoded_a = messages::encode_request(&for_messages, &encode_options()).unwrap();
    let mut second_run = decoded.request.clone();
    adapt::adapt(&mut second_run, &target(UpstreamKind::Messages));
    let encoded_b = messages::encode_request(&second_run, &encode_options()).unwrap();
    assert_eq!(encoded_a.body, encoded_b.body);

    let msg_json: Value = serde_json::from_slice(&encoded_a.body).unwrap();
    let assistant_blocks = msg_json["messages"][1]["content"].as_array().unwrap();
    let tool_use = assistant_blocks
        .iter()
        .find(|b| b["type"] == "tool_use")
        .unwrap();
    let call_id = tool_use["id"].as_str().unwrap();
    assert!(call_id.len() <= 64);
    assert!(
        call_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    );
    assert_eq!(tool_use["input"], json!({}));
    assert_eq!(
        msg_json["messages"][2]["content"][0]["tool_use_id"],
        call_id
    );

    for upstream in [
        UpstreamKind::Responses,
        UpstreamKind::Chat,
        UpstreamKind::Gemini,
        UpstreamKind::Devin,
    ] {
        let mut req = decoded.request.clone();
        adapt::adapt(&mut req, &target(upstream));
        match upstream {
            UpstreamKind::Responses => {
                responses::encode_request(&req, &encode_options()).unwrap();
            }
            UpstreamKind::Chat => {
                chat::encode_request(&req, &encode_options()).unwrap();
            }
            UpstreamKind::Gemini => {
                proto::gemini::encode_request(&req, &encode_options()).unwrap();
            }
            UpstreamKind::Devin => {
                encode_devin(&req, &encode_options(), &devin_meta()).unwrap();
            }
            UpstreamKind::Messages => unreachable!(),
        }
    }
}

#[test]
fn openai_chat_history_hands_off_to_every_upstream() {
    let body = json!({
        "model": "gpt-5",
        "messages": [
            {"role": "user", "content": "hi"},
            {
                "role": "assistant",
                "content": "checking",
                "refusal": "partial refusal",
                "annotations": [{"type": "url_citation"}],
                "reasoning_details": [{"type": "summary"}],
                "tool_calls": [{
                    "index": 0,
                    "id": "call.with:dots",
                    "type": "function",
                    "function": {"name": "ping", "arguments": ""},
                    "extra_meta": true
                }]
            },
            {"role": "tool", "tool_call_id": "call.with:dots", "content": "pong"},
            {"role": "user", "content": "continue"}
        ],
        "tools": [{"type": "function", "function": {"name": "ping", "parameters": {"type": "object"}}}]
    });

    let decoded = chat::decode_request_with_notes(&serde_json::to_vec(&body).unwrap()).unwrap();
    assert!(decoded.notes.contains(&Note::HistoryMetadataDropped));

    for upstream in [
        UpstreamKind::Messages,
        UpstreamKind::Responses,
        UpstreamKind::Chat,
        UpstreamKind::Gemini,
        UpstreamKind::Devin,
    ] {
        let mut req = decoded.request.clone();
        let adapted = adapt::adapt(&mut req, &target(upstream));
        if upstream == UpstreamKind::Messages {
            assert!(adapted.notes.contains(&Note::ToolCallIdsNormalized));
        }
        match upstream {
            UpstreamKind::Messages => {
                messages::encode_request(&req, &encode_options()).unwrap();
            }
            UpstreamKind::Responses => {
                responses::encode_request(&req, &encode_options()).unwrap();
            }
            UpstreamKind::Chat => {
                chat::encode_request(&req, &encode_options()).unwrap();
            }
            UpstreamKind::Gemini => {
                proto::gemini::encode_request(&req, &encode_options()).unwrap();
            }
            UpstreamKind::Devin => {
                encode_devin(&req, &encode_options(), &devin_meta()).unwrap();
            }
        }
    }
}

#[test]
fn user_and_top_level_unknown_fields_stay_strict_across_all_apis() {
    let messages_user_unknown = json!({
        "model": "claude-opus-4-6",
        "messages": [{"role": "user", "content": [{"type": "text", "text": "hi", "citations": []}]}]
    });
    assert!(matches!(
        messages::decode_request(&serde_json::to_vec(&messages_user_unknown).unwrap()),
        Err(Rejection::Unsupported(_))
    ));

    let messages_user_server_block = json!({
        "model": "claude-opus-4-6",
        "messages": [{"role": "user", "content": [{"type": "server_tool_use", "id": "s1"}]}]
    });
    assert!(matches!(
        messages::decode_request(&serde_json::to_vec(&messages_user_server_block).unwrap()),
        Err(Rejection::Unsupported(_))
    ));

    let responses_user_phase = json!({
        "model": "gpt-5",
        "input": [{"type": "message", "role": "user", "phase": "commentary", "content": "hi"}]
    });
    assert_eq!(
        responses::decode_request(&serde_json::to_vec(&responses_user_phase).unwrap()),
        Err(Rejection::unsupported("input.message.phase"))
    );

    let responses_item_ref = json!({
        "model": "gpt-5",
        "input": [{"type": "item_reference", "id": "msg_1"}]
    });
    assert_eq!(
        responses::decode_request(&serde_json::to_vec(&responses_item_ref).unwrap()),
        Err(Rejection::unsupported("input item type item_reference"))
    );

    let chat_user_unknown = json!({
        "model": "gpt-5",
        "messages": [{"role": "user", "content": "hi", "annotations": []}]
    });
    assert_eq!(
        chat::decode_request(&serde_json::to_vec(&chat_user_unknown).unwrap()),
        Err(Rejection::unsupported("message field annotations"))
    );

    let chat_user_refusal = json!({
        "model": "gpt-5",
        "messages": [{"role": "user", "content": "hi", "refusal": "no"}]
    });
    assert_eq!(
        chat::decode_request(&serde_json::to_vec(&chat_user_refusal).unwrap()),
        Err(Rejection::unsupported("message refusal"))
    );
}
