use proto::embed::{gemini as embed_gemini, openai as embed_openai};
use proto::features::Feature;
use proto::ir::{Item, Media, Part, Role, StopReason, Usage};
use proto::passthrough::{ResourceKind, Tap, peek, peek_gemini};
use proto::realtime::{FrameEvent, gemini as rt_gemini, openai as rt_openai};
use proto::{Api, EncodeOptions, chat, collect::Collector, gemini, messages, responses, sse};
use serde_json::{Value, json};

#[test]
fn gemini_round_trips_multimodal_tools_and_thinking() {
    let body = json!({
        "systemInstruction": {
            "parts": [{"text": "You are a multimodal assistant."}]
        },
        "contents": [
            {
                "role": "user",
                "parts": [
                    {"text": "Inspect these media files."},
                    {"inlineData": {"mimeType": "image/png", "data": "aW1n"}},
                    {"inlineData": {"mimeType": "audio/wav", "data": "YXVk"}},
                    {"inlineData": {"mimeType": "video/mp4", "data": "dmlk"}},
                    {"inlineData": {"mimeType": "application/pdf", "data": "cGRm"}}
                ]
            }
        ],
        "tools": [
            {
                "functionDeclarations": [
                    {
                        "name": "lookup",
                        "description": "Search catalog",
                        "parameters": {"type": "object", "properties": {"q": {"type": "string"}}}
                    }
                ]
            }
        ],
        "toolConfig": {
            "functionCallingConfig": {
                "mode": "ANY",
                "allowedFunctionNames": ["lookup"]
            }
        },
        "generationConfig": {
            "maxOutputTokens": 1024,
            "temperature": 0.0,
            "responseMimeType": "application/json",
            "responseJsonSchema": {"type": "object", "properties": {"ok": {"type": "boolean"}}},
            "thinkingConfig": {"thinkingBudget": 2048, "includeThoughts": true}
        }
    });
    let bytes = serde_json::to_vec(&body).unwrap();
    let peeked = peek_gemini("gemini-2.5-pro", false, &bytes).unwrap();
    assert!(peeked.is_deterministic());
    assert!(peeked.features.contains(Feature::ImageInput));
    assert!(peeked.features.contains(Feature::AudioInput));
    assert!(peeked.features.contains(Feature::VideoInput));
    assert!(peeked.features.contains(Feature::DocumentInput));
    assert!(peeked.features.contains(Feature::StructuredOutput));

    let decoded = gemini::decode_request("gemini-2.5-pro", false, &bytes).unwrap();
    let encoded = gemini::encode_request(&decoded, &EncodeOptions::default()).unwrap();
    let redecoded = gemini::decode_request("gemini-2.5-pro", false, &encoded.body).unwrap();
    assert_eq!(decoded, redecoded);
}

#[test]
fn chat_audio_translates_to_gemini_and_back() {
    let chat_req = json!({
        "model": "gemini-2.5-flash",
        "temperature": 0.0,
        "messages": [
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": "Transcribe"},
                    {"type": "input_audio", "input_audio": {"data": "UklGRg==", "format": "wav"}}
                ]
            }
        ]
    });
    let bytes = serde_json::to_vec(&chat_req).unwrap();
    let peeked = peek(Api::Chat, &bytes).unwrap();
    assert!(peeked.features.contains(Feature::AudioInput));
    assert!(peeked.is_deterministic());

    let ir = chat::decode_request(&bytes).unwrap();
    let gem = gemini::encode_request(&ir, &EncodeOptions::default()).unwrap();
    let gem_json: Value = serde_json::from_slice(&gem.body).unwrap();
    assert_eq!(
        gem_json["contents"][0]["parts"][1]["inlineData"]["mimeType"],
        "audio/wav"
    );

    let back_ir = gemini::decode_request("gemini-2.5-flash", false, &gem.body).unwrap();
    let back_chat = chat::encode_request(&back_ir, &EncodeOptions::default()).unwrap();
    let back_json: Value = serde_json::from_slice(&back_chat.body).unwrap();
    assert_eq!(
        back_json["messages"][0]["content"][1]["type"],
        "input_audio"
    );
    assert_eq!(
        back_json["messages"][0]["content"][1]["input_audio"]["format"],
        "wav"
    );
}

#[test]
fn messages_and_responses_translate_to_gemini_and_stream_back() {
    let msg_req = json!({
        "model": "gemini-2.5-pro",
        "max_tokens": 256,
        "system": "Be brief.",
        "messages": [{"role": "user", "content": "Hello"}]
    });
    let ir = messages::decode_request(&serde_json::to_vec(&msg_req).unwrap()).unwrap();
    let gem = gemini::encode_request(&ir, &EncodeOptions::default()).unwrap();
    let gem_json: Value = serde_json::from_slice(&gem.body).unwrap();
    assert_eq!(
        gem_json["systemInstruction"]["parts"][0]["text"],
        "Be brief."
    );
    assert_eq!(gem_json["contents"][0]["parts"][0]["text"], "Hello");

    let sse_chunk_1 = sse::Frame {
        event: None,
        data: json!({
            "responseId": "gem_1",
            "modelVersion": "gemini-2.5-pro",
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        {"text": "thinking...", "thought": true, "thoughtSignature": "sig1"},
                        {"text": "Hi there"},
                        {"inlineData": {"mimeType": "image/png", "data": "cG5n"}}
                    ]
                }
            }]
        })
        .to_string(),
    };
    let sse_chunk_2 = sse::Frame {
        event: None,
        data: json!({
            "candidates": [{"finishReason": "STOP"}],
            "usageMetadata": {
                "promptTokenCount": 120,
                "cachedContentTokenCount": 80,
                "candidatesTokenCount": 15,
                "thoughtsTokenCount": 7
            }
        })
        .to_string(),
    };

    let mut decoder = gemini::StreamDecoder::default();
    let mut collector = Collector::default();
    let mut resp_enc = responses::StreamEncoder::default();
    let mut out_frames = Vec::new();
    for frame in [&sse_chunk_1, &sse_chunk_2] {
        for event in decoder.push(frame).unwrap() {
            collector.push(&event);
            out_frames.extend(resp_enc.push(&event));
        }
    }
    out_frames.extend(resp_enc.finish());
    assert_ne!(out_frames.len(), 0);

    let collected = collector.finish().unwrap();
    assert_eq!(collected.stop, StopReason::EndTurn);
    assert_eq!(
        collected.usage,
        Usage {
            input_uncached: 40,
            cache_read: 80,
            cache_write: 0,
            output: 15,
            reasoning: Some(7),
        }
    );
    assert!(collected.output.iter().any(|item| matches!(
        item,
        Item::Message { role: Role::Assistant, parts }
            if parts.iter().any(|p| matches!(p, Part::Image(Media::Base64 { .. })))
    )));

    let gem_resp = gemini::encode_response(&collected);
    let gem_resp_json: Value = serde_json::from_slice(&gem_resp).unwrap();
    assert_eq!(
        gem_resp_json["usageMetadata"]["cachedContentTokenCount"],
        80
    );
    assert_eq!(gem_resp_json["usageMetadata"]["thoughtsTokenCount"], 7);
}

#[test]
fn gemini_peek_and_tap_extract_resources_and_usage() {
    let body = json!({
        "cachedContent": "cachedContents/abc123",
        "contents": [{
            "role": "user",
            "parts": [{
                "fileData": {
                    "mimeType": "video/mp4",
                    "fileUri": "https://generativelanguage.googleapis.com/v1beta/files/xyz789"
                }
            }]
        }]
    });
    let peeked = peek_gemini("gemini-2.5-pro", true, &serde_json::to_vec(&body).unwrap()).unwrap();
    assert_eq!(peeked.resource_refs.len(), 2);
    assert_eq!(peeked.resource_refs[0].kind, ResourceKind::GeminiCache);
    assert_eq!(peeked.resource_refs[0].id, "cachedContents/abc123");
    assert_eq!(peeked.resource_refs[1].kind, ResourceKind::GeminiFile);
    assert_eq!(peeked.resource_refs[1].id, "files/xyz789");

    let mut tap = Tap::new(Api::Gemini, true);
    tap.push(
        b"data: {\"usageMetadata\":{\"promptTokenCount\":50,\"cachedContentTokenCount\":30,\"candidatesTokenCount\":10,\"thoughtsTokenCount\":4}}\n\n",
    );
    tap.finish();
    assert_eq!(
        tap.usage(),
        Some(Usage {
            input_uncached: 20,
            cache_read: 30,
            cache_write: 0,
            output: 10,
            reasoning: Some(4),
        })
    );
}

#[test]
fn embeddings_translate_between_openai_and_gemini() {
    let oa = json!({"model": "text-embedding-004", "input": ["hello", "world"], "dimensions": 256});
    let req = embed_openai::decode_request(&serde_json::to_vec(&oa).unwrap()).unwrap();
    let (batch, gem_body) = embed_gemini::encode_request(&req).unwrap();
    assert!(batch);
    let gem_json: Value = serde_json::from_slice(&gem_body).unwrap();
    assert_eq!(gem_json["requests"].as_array().unwrap().len(), 2);
    assert_eq!(gem_json["requests"][0]["outputDimensionality"], 256);

    let gem_resp = json!({
        "embeddings": [
            {"values": [0.1, 0.2]},
            {"values": [0.3, 0.4]}
        ]
    });
    let ir_resp = embed_gemini::decode_response(
        "text-embedding-004",
        true,
        &serde_json::to_vec(&gem_resp).unwrap(),
    )
    .unwrap();
    let oa_resp = embed_openai::encode_response(&ir_resp);
    let oa_json: Value = serde_json::from_slice(&oa_resp).unwrap();
    assert_eq!(oa_json["data"][1]["embedding"], json!([0.3, 0.4]));
}

#[test]
fn realtime_taps_openai_and_gemini_frames() {
    let oa_done = json!({
        "type": "response.done",
        "response": {
            "usage": {
                "input_tokens": 789,
                "output_tokens": 32,
                "input_token_details": {
                    "text_tokens": 313,
                    "audio_tokens": 476,
                    "cached_tokens": 640
                },
                "output_token_details": {
                    "text_tokens": 9,
                    "audio_tokens": 23
                }
            }
        }
    })
    .to_string();
    let FrameEvent::Usage(u) = rt_openai::tap_server_frame(&oa_done) else {
        panic!("expected usage");
    };
    assert_eq!(u.input_audio, 476);
    assert_eq!(u.cache_read, 640);
    assert_eq!(u.output_audio, 23);

    let gem_setup = json!({"setup": {"model": "models/gemini-2.5-flash-native-audio"}}).to_string();
    assert_eq!(
        rt_gemini::peek_setup_model(&gem_setup).as_deref(),
        Some("gemini-2.5-flash-native-audio")
    );
    let gem_usage = json!({
        "usageMetadata": {
            "promptTokenCount": 100,
            "cachedContentTokenCount": 25,
            "responseTokenCount": 40
        }
    })
    .to_string();
    let FrameEvent::Usage(gu) = rt_gemini::tap_server_frame(&gem_usage) else {
        panic!("expected gemini usage");
    };
    assert_eq!(gu.input_total, 100);
    assert_eq!(gu.cache_read, 25);
    assert_eq!(gu.output_total, 40);
}
