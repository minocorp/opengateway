#![expect(
    clippy::expect_used,
    reason = "shared test helpers sit outside #[test] functions, where clippy.toml does not exempt expect"
)]

use std::fs;

use proto::adapt::{IdentityPolicy, Target, UpstreamKind, adapt};
use proto::collect::Collector;
use proto::devin::{
    ConnectError, Frame, FrameParser, Metadata, StreamDecoder,
    decode_get_cli_model_configs_response, decode_get_user_jwt_response, encode_frame,
    encode_get_cli_model_configs_request, encode_get_user_jwt_request, encode_request,
};
use proto::error::ErrorKind;
use proto::features::Features;
use proto::ir::{
    Document, Effort, Event, Item, Media, Origin, Part, Reasoning, Request, Role, Speed,
    StopReason, StructuredOutput, Thinking, Tool, ToolCall, ToolChoice, ToolKind, ToolResult,
    Usage,
};
use proto::messages::decode_request;
use proto::raw::RawJson;
use proto::reject::Rejection;
use proto::{EncodeOptions, Note};

fn metadata() -> Metadata<'static> {
    Metadata {
        ide_name: "chisel",
        ide_version: "3.2.23",
        extension_name: "chisel",
        extension_version: "1.48.2",
        api_key: "devin-session-token$test",
        locale: "en",
        user_jwt: Some("jwt-token"),
    }
}

fn base_request() -> Request {
    Request {
        model: "swe-1-7-medium".to_owned(),
        system: vec![Part::Text("be concise".to_owned())],
        items: vec![Item::Message {
            role: Role::User,
            parts: vec![Part::Text("hi".to_owned())],
        }],
        tools: Vec::new(),
        tool_choice: None,
        parallel_tool_calls: None,
        max_output_tokens: None,
        temperature: None,
        top_p: None,
        stop: Vec::new(),
        effort: None,
        thinking: None,
        reasoning_summary: false,
        speed: None,
        structured_output: None,
        stream: true,
        cache_key: None,
        user: None,
    }
}

fn encode_varint(buf: &mut Vec<u8>, mut value: u64) {
    while value > 0x7f {
        buf.push(((value & 0x7f) as u8) | 0x80);
        value >>= 7;
    }
    buf.push(u8::try_from(value).unwrap_or_default());
}

fn push_string(buf: &mut Vec<u8>, field: u32, value: &str) {
    encode_varint(buf, u64::from((field << 3) | 2));
    encode_varint(buf, value.len() as u64);
    buf.extend_from_slice(value.as_bytes());
}

fn push_bytes(buf: &mut Vec<u8>, field: u32, value: &[u8]) {
    encode_varint(buf, u64::from((field << 3) | 2));
    encode_varint(buf, value.len() as u64);
    buf.extend_from_slice(value);
}

fn push_varint(buf: &mut Vec<u8>, field: u32, value: u64) {
    encode_varint(buf, u64::from(field << 3));
    encode_varint(buf, value);
}

fn raw_frame(flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(flags);
    out.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or_default()
            .to_be_bytes(),
    );
    out.extend_from_slice(payload);
    out
}

#[test]
fn encoding_is_deterministic_and_notes_forced_stream() {
    let mut request = base_request();
    request.stream = false;
    let options = EncodeOptions {
        cache_key: Some("sess-1".to_owned()),
        force_stream: true,
        ..EncodeOptions::default()
    };
    let a = encode_request(&request, &options, &metadata()).unwrap();
    let b = encode_request(&request, &options, &metadata()).unwrap();
    assert_eq!(a.body, b.body);
    assert_eq!(a.notes, vec![Note::StreamForced]);

    let mut parser = FrameParser::default();
    let frames = parser.push(&a.body).unwrap();
    assert_eq!(frames.len(), 1);
    assert!(matches!(frames[0], Frame::Message(_)));
}

#[test]
fn encodes_tools_images_and_signed_reasoning() {
    let mut request = base_request();
    request.temperature = Some(0.0);
    request.tool_choice = Some(ToolChoice::Required);
    request.parallel_tool_calls = Some(false);
    request.tools = vec![Tool::Function {
        name: "read".to_owned(),
        description: Some("read file".to_owned()),
        parameters: RawJson::parse(r#"{"type":"object"}"#.to_owned()).unwrap(),
        strict: Some(true),
    }];
    request.items = vec![
        Item::Message {
            role: Role::User,
            parts: vec![
                Part::Text("inspect".to_owned()),
                Part::Image(Media::Base64 {
                    media_type: "image/png".to_owned(),
                    data: "AAAA".to_owned(),
                }),
            ],
        },
        Item::Reasoning(Reasoning {
            text: "checking".to_owned(),
            summary: Vec::new(),
            origin: Origin::Devin {
                signature: "sig-1".to_owned(),
                signature_type: Some("anthropic".to_owned()),
            },
        }),
        Item::ToolCall(ToolCall {
            id: "call_1".to_owned(),
            name: "read".to_owned(),
            kind: ToolKind::Function,
            arguments: r#"{"path":"a.rs"}"#.to_owned(),
        }),
        Item::ToolResult(ToolResult {
            call_id: "call_1".to_owned(),
            kind: ToolKind::Function,
            parts: vec![Part::Text("ok".to_owned())],
            is_error: false,
        }),
    ];
    let encoded = encode_request(&request, &EncodeOptions::default(), &metadata()).unwrap();
    assert!(!encoded.body.is_empty());
}

#[test]
fn rejects_unsupported_features() {
    let mut structured = base_request();
    structured.structured_output = Some(StructuredOutput {
        name: Some("s".to_owned()),
        schema: RawJson::parse("{}".to_owned()).unwrap(),
        strict: None,
    });
    assert_eq!(
        encode_request(&structured, &EncodeOptions::default(), &metadata()),
        Err(Rejection::StructuredOutputs)
    );

    let mut effort = base_request();
    effort.effort = Some(Effort::High);
    assert_eq!(
        encode_request(&effort, &EncodeOptions::default(), &metadata()),
        Err(Rejection::Effort)
    );

    let mut fast = base_request();
    fast.speed = Some(Speed::Fast);
    assert!(matches!(
        encode_request(&fast, &EncodeOptions::default(), &metadata()),
        Err(Rejection::Unsupported(_))
    ));

    let mut thinking = base_request();
    thinking.thinking = Some(Thinking::Adaptive);
    assert!(matches!(
        encode_request(&thinking, &EncodeOptions::default(), &metadata()),
        Err(Rejection::ThinkingType(_))
    ));

    let mut mid_sys = base_request();
    mid_sys.items.push(Item::System {
        parts: vec![Part::Text("later".to_owned())],
    });
    assert_eq!(
        encode_request(&mid_sys, &EncodeOptions::default(), &metadata()),
        Err(Rejection::MidConvSystem)
    );

    let mut doc = base_request();
    doc.items = vec![Item::Message {
        role: Role::User,
        parts: vec![Part::Document(Document {
            media: Media::Base64 {
                media_type: "application/pdf".to_owned(),
                data: "AA==".to_owned(),
            },
            title: None,
        })],
    }];
    assert_eq!(
        encode_request(&doc, &EncodeOptions::default(), &metadata()),
        Err(Rejection::DocumentBlock)
    );

    let mut custom_tool = base_request();
    custom_tool.tools = vec![Tool::Custom {
        name: "patch".to_owned(),
        description: None,
        format: None,
    }];
    assert!(matches!(
        encode_request(&custom_tool, &EncodeOptions::default(), &metadata()),
        Err(Rejection::Unsupported(_))
    ));
}

#[test]
fn connect_parser_handles_byte_splits_and_error_trailer() {
    let mut msg = Vec::new();
    push_string(&mut msg, 1, "m1");
    push_string(&mut msg, 3, "hello");
    let compressed = encode_frame(&msg).unwrap();
    let trailer = raw_frame(
        0x02,
        br#"{"error":{"code":"resource_exhausted","message":"quota hit"}}"#,
    );
    let mut wire = compressed.to_vec();
    wire.extend_from_slice(&trailer);

    let mut parser = FrameParser::default();
    let mut frames = Vec::new();
    for chunk in wire.chunks(3) {
        frames.extend(parser.push(chunk).unwrap());
    }
    assert!(!parser.has_pending());
    assert_eq!(frames.len(), 2);
    assert!(matches!(frames[0], Frame::Message(_)));
    assert_eq!(
        frames[1],
        Frame::EndStream(Some(ConnectError {
            code: "resource_exhausted".to_owned(),
            message: "quota hit".to_owned(),
        }))
    );
    let err = match &frames[1] {
        Frame::EndStream(Some(error)) => error.clone().into_error_body(),
        Frame::Message(_) | Frame::EndStream(None) => panic!("expected error"),
    };
    assert_eq!(err.status, 429);
    assert_eq!(err.kind, ErrorKind::RateLimit);

    let policy = ConnectError {
        code: "permission_denied".to_owned(),
        message: "Your request was blocked by our content policy.".to_owned(),
    }
    .into_error_body();
    assert_eq!(policy.status, 400);
    assert_eq!(policy.kind, ErrorKind::InvalidRequest);

    let denied = ConnectError {
        code: "permission_denied".to_owned(),
        message: "forbidden account".to_owned(),
    }
    .into_error_body();
    assert_eq!(denied.status, 403);
    assert_eq!(denied.kind, ErrorKind::Permission);
}

#[test]
fn stream_decoder_decodes_reasoning_text_tool_calls_and_usage() {
    let mut chunk1 = Vec::new();
    push_string(&mut chunk1, 1, "msg-99");
    push_string(&mut chunk1, 9, "pondering");
    push_string(&mut chunk1, 10, "sig-abc");
    push_string(&mut chunk1, 21, "anthropic");

    let mut chunk2 = Vec::new();
    push_string(&mut chunk2, 3, "calling tool");

    let mut tc1 = Vec::new();
    push_string(&mut tc1, 1, "call_1");
    push_string(&mut tc1, 2, "read");
    push_string(&mut tc1, 3, r#"{"path":"#);
    let mut chunk3 = Vec::new();
    push_bytes(&mut chunk3, 6, &tc1);

    let mut tc2 = Vec::new();
    push_string(&mut tc2, 3, r#""a.rs"}"#);
    let mut usage = Vec::new();
    push_varint(&mut usage, 2, 100);
    push_varint(&mut usage, 3, 40);
    push_varint(&mut usage, 4, 20);
    push_varint(&mut usage, 5, 30);
    let mut chunk4 = Vec::new();
    push_bytes(&mut chunk4, 6, &tc2);
    push_bytes(&mut chunk4, 7, &usage);
    push_varint(&mut chunk4, 5, 10);

    let mut decoder = StreamDecoder::new("swe-1-7-medium");
    let mut collector = Collector::default();
    for frame in [
        Frame::Message(chunk1),
        Frame::Message(chunk2),
        Frame::Message(chunk3),
        Frame::Message(chunk4),
        Frame::EndStream(None),
    ] {
        for event in decoder.push(frame).unwrap() {
            collector.push(&event);
        }
    }
    let response = collector.finish().unwrap();
    assert_eq!(response.id, "msg-99");
    assert_eq!(response.model, "swe-1-7-medium");
    assert_eq!(response.stop, StopReason::ToolUse);
    assert_eq!(
        response.usage,
        Usage {
            input_uncached: 100,
            output: 40,
            cache_write: 20,
            cache_read: 30,
            reasoning: None,
        }
    );
    assert_eq!(response.output.len(), 3);
    assert!(matches!(
        &response.output[0],
        Item::Reasoning(Reasoning {
            text,
            origin: Origin::Devin { signature, signature_type },
            ..
        }) if text == "pondering" && signature == "sig-abc" && signature_type.as_deref() == Some("anthropic")
    ));
    assert!(matches!(
        &response.output[2],
        Item::ToolCall(ToolCall { id, name, arguments, .. })
            if id == "call_1" && name == "read" && arguments == r#"{"path":"a.rs"}"#
    ));
}

#[test]
fn decodes_user_jwt_and_cli_model_configs() {
    let jwt_req = encode_get_user_jwt_request(&metadata());
    assert_ne!(jwt_req, [] as [u8; 0]);

    let mut jwt_resp = Vec::new();
    push_string(&mut jwt_resp, 1, "eyJ.jwt");
    push_string(&mut jwt_resp, 2, "https://enterprise.example.com/");
    let parsed_jwt = decode_get_user_jwt_response(&jwt_resp).unwrap();
    assert_eq!(parsed_jwt.user_jwt, "eyJ.jwt");
    assert_eq!(
        parsed_jwt.custom_api_server_url.as_deref(),
        Some("https://enterprise.example.com")
    );

    let cfg_req = encode_get_cli_model_configs_request(&metadata());
    assert_ne!(cfg_req, [] as [u8; 0]);

    let mut features = Vec::new();
    push_varint(&mut features, 11, 1);
    push_varint(&mut features, 15, 1);
    let mut info = Vec::new();
    push_bytes(&mut info, 6, &features);
    push_varint(&mut info, 13, 128_000);
    let mut val = Vec::new();
    push_varint(&mut val, 1, 2);
    push_string(&mut val, 2, "High");
    let mut entry = Vec::new();
    push_string(&mut entry, 1, "Reasoning Effort");
    push_bytes(&mut entry, 2, &val);
    let mut family = Vec::new();
    push_string(&mut family, 1, "GPT-6.1 Sol");
    push_bytes(&mut family, 2, &entry);
    push_varint(&mut family, 3, 1);
    let mut cfg = Vec::new();
    push_string(&mut cfg, 1, "GPT-6.1 Sol High");
    push_varint(&mut cfg, 5, 1);
    push_varint(&mut cfg, 18, 262_000);
    push_string(&mut cfg, 22, "gpt-6-1-sol-high");
    push_bytes(&mut cfg, 23, &info);
    push_bytes(&mut cfg, 30, &family);
    let mut disabled = Vec::new();
    push_varint(&mut disabled, 4, 1);
    push_string(&mut disabled, 22, "old-model");
    let mut list = Vec::new();
    push_bytes(&mut list, 1, &cfg);
    push_bytes(&mut list, 1, &disabled);
    let configs = decode_get_cli_model_configs_response(&list).unwrap();
    assert_eq!(configs.len(), 2);
    assert_eq!(configs[0].uid, "gpt-6-1-sol-high");
    assert!(!configs[0].disabled);
    assert!(configs[0].supports_images);
    assert!(configs[0].supports_thinking);
    assert_eq!(configs[0].context_window, Some(262_000));
    assert_eq!(configs[0].max_output_tokens, Some(128_000));
    let fam = configs[0].family.as_ref().unwrap();
    assert!(fam.is_default);
    assert_eq!(fam.label, "GPT-6.1 Sol");
    assert_eq!(fam.entries.len(), 1);
    assert_eq!(fam.entries[0].key, "Reasoning Effort");
    assert_eq!(fam.entries[0].name, "High");
    assert_eq!(fam.entries[0].order, 2);
    assert!(configs[1].disabled);
}

#[test]
fn stream_decoder_reports_tool_use_when_tool_calls_end_with_a_plain_stop() {
    let stop_after_tool_call = |code: u64| {
        let mut call = Vec::new();
        push_string(&mut call, 1, "call_1");
        push_string(&mut call, 2, "save_tasks");
        push_string(&mut call, 3, r#"{"tasks":[]}"#);
        let mut chunk = Vec::new();
        push_string(&mut chunk, 1, "msg-1");
        push_bytes(&mut chunk, 6, &call);
        push_varint(&mut chunk, 5, code);
        let mut decoder = StreamDecoder::new("gemini-4-carbon");
        let mut collector = Collector::default();
        for frame in [Frame::Message(chunk), Frame::EndStream(None)] {
            for event in decoder.push(frame).unwrap() {
                collector.push(&event);
            }
        }
        collector.finish().unwrap().stop
    };
    assert_eq!(stop_after_tool_call(1), StopReason::ToolUse);
    assert_eq!(stop_after_tool_call(10), StopReason::ToolUse);
    assert_eq!(stop_after_tool_call(3), StopReason::MaxTokens);
}

#[test]
fn stream_decoder_keeps_canonical_model_and_signature_only_reasoning() {
    let mut chunk = Vec::new();
    push_string(&mut chunk, 1, "msg-1");
    push_string(&mut chunk, 10, "sig-gemini");
    push_string(&mut chunk, 21, "gemini");
    push_string(&mut chunk, 23, "gemini-3-8-pro-high");
    let mut chunk2 = Vec::new();
    push_string(&mut chunk2, 3, "done");

    let mut decoder = StreamDecoder::new("gemini-3.8-pro");
    let mut collector = Collector::default();
    for frame in [
        Frame::Message(chunk),
        Frame::Message(chunk2),
        Frame::EndStream(None),
    ] {
        for event in decoder.push(frame).unwrap() {
            collector.push(&event);
        }
    }
    let response = collector.finish().unwrap();
    assert_eq!(response.model, "gemini-3.8-pro");
    assert!(matches!(
        &response.output[0],
        Item::Reasoning(Reasoning {
            text,
            origin: Origin::Devin { signature, signature_type },
            ..
        }) if text.is_empty() && signature == "sig-gemini" && signature_type.as_deref() == Some("gemini")
    ));
}

#[test]
fn error_trailer_emits_error_event() {
    let mut decoder = StreamDecoder::new("swe-1-7-medium");
    let events = decoder
        .push(Frame::EndStream(Some(ConnectError {
            code: "unauthenticated".to_owned(),
            message: "bad token".to_owned(),
        })))
        .unwrap();
    assert!(matches!(
        events.as_slice(),
        [Event::Error(err)] if err.status == 401 && err.kind == ErrorKind::Authentication
    ));
}

fn adapt_mcp_fixture_for_devin(fixture: &str, mcp_tool: &str) -> String {
    let body = fs::read(format!(
        "{}/tests/fixtures/claude/{fixture}.body.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture exists");
    let request = decode_request(&body).expect("fixture decodes");
    let target = Target {
        upstream: UpstreamKind::Devin,
        identity: IdentityPolicy::StripClientIdentity,
        system_replace: Vec::new(),
        system_prepend: None,
        tool_replace: Vec::new(),
        supported_efforts: None,
        supported_thinking: None,
        unsupported: Features::default(),
        drop_hosted_tools: true,
        wrap_custom_tools: true,
        max_output: None,
    };
    let schemas = |request: &Request| -> Vec<(String, String)> {
        request
            .tools
            .iter()
            .map(|tool| match tool {
                Tool::Function {
                    name, parameters, ..
                } => (name.clone(), parameters.as_str().to_owned()),
                Tool::Custom { name, .. } => (name.clone(), String::new()),
                Tool::Hosted { kind } => (kind.clone(), String::new()),
            })
            .collect()
    };

    let mut adapted = request.clone();
    let notes = adapt(&mut adapted, &target).notes;
    assert!(notes.contains(&Note::ToolSchemasNormalized));

    let before = schemas(&request);
    let after = schemas(&adapted);
    assert_eq!(before.len(), after.len());
    let mut fitted = None;
    for ((name, old), (_, new)) in before.iter().zip(&after) {
        if name == mcp_tool {
            assert_ne!(old, new);
            fitted = Some(new.clone());
        } else {
            assert_eq!(old, new, "{name}");
        }
    }

    let mut again = request.clone();
    adapt(&mut again, &target);
    assert_eq!(again.tools, adapted.tools);
    fitted.expect("fixture carries the mcp tool")
}

#[test]
fn claude_code_mcp_tool_schema_loses_type_arrays_for_devin() {
    let schema = adapt_mcp_fixture_for_devin("mcp-1", "mcp__planner__save_tasks");
    assert!(!schema.contains(r#""type":["#));
    insta::assert_snapshot!("devin_mcp_tool_schema", schema);
}

#[test]
fn claude_code_mcp_tool_schema_gets_explicit_types_for_devin() {
    let schema = adapt_mcp_fixture_for_devin("mcp-2", "mcp__charts__draw_chart");
    insta::assert_snapshot!("devin_mcp_tool_schema_explicit_types", schema);
}
