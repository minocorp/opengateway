use proto::decision::adapt::{TargetProfile, adapt};
use proto::decision::{
    DecisionApi, DecisionDialect, DecisionNote, DecisionRejection, decode_request, decode_response,
    encode_request, encode_response, extract_error_message,
};
use serde_json::Value;

const SYSTEMONE_REQ: &[u8] = include_bytes!("fixtures/decision/systemone_request.json");
const TYPESAFE_RESP: &[u8] = include_bytes!("fixtures/decision/typesafe_response.json");
const OPENAI_REQ: &[u8] = include_bytes!("fixtures/decision/openai_request.json");
const GEMINI_RESP: &[u8] = include_bytes!("fixtures/decision/gemini_response.json");

#[expect(clippy::unwrap_used, reason = "test fixture JSON parser")]
fn parse(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn systemone_request_translates_to_openai_gemini_and_variants() {
    let base = decode_request(DecisionApi::SystemOne, SYSTEMONE_REQ).unwrap();

    let mut for_openai = base.clone();
    let openai_notes = adapt(
        &mut for_openai,
        &TargetProfile::for_dialect(DecisionDialect::OpenAi),
    )
    .unwrap();
    assert_eq!(openai_notes, vec![DecisionNote::NoulCriteriaFolded]);
    let openai_encoded = encode_request(DecisionDialect::OpenAi, &for_openai).unwrap();
    insta::assert_json_snapshot!("systemone_to_openai_req", parse(&openai_encoded.body));

    let mut for_gemini = base.clone();
    let gemini_notes = adapt(
        &mut for_gemini,
        &TargetProfile::for_dialect(DecisionDialect::Gemini),
    )
    .unwrap();
    assert_eq!(gemini_notes, []);
    let gemini_encoded = encode_request(DecisionDialect::Gemini, &for_gemini).unwrap();
    insta::assert_json_snapshot!("systemone_to_gemini_req", parse(&gemini_encoded.body));

    let cf_encoded = encode_request(DecisionDialect::Cloudflare, &base).unwrap();
    assert!(parse(&cf_encoded.body).get("model").is_none());
    insta::assert_json_snapshot!("systemone_to_cloudflare_req", parse(&cf_encoded.body));
}

#[test]
fn openai_request_translates_to_systemone_with_dict_criteria() {
    let req = decode_request(DecisionApi::OpenAi, OPENAI_REQ).unwrap();
    let encoded = encode_request(DecisionDialect::SystemOne, &req).unwrap();
    let json = parse(&encoded.body);
    assert!(json["questions"]["queue"]["criteria"].is_object());
    insta::assert_json_snapshot!("openai_to_systemone_req", json);
}

#[test]
fn typesafe_response_translates_to_openai_and_gemini() {
    let req = decode_request(DecisionApi::SystemOne, SYSTEMONE_REQ).unwrap();
    let resp = decode_response(DecisionDialect::SystemOne, &req, TYPESAFE_RESP).unwrap();
    assert_eq!(resp.usage.input_tokens, 421);
    assert_eq!(resp.usage.output_tokens, 72);

    let (openai_bytes, openai_notes) = encode_response(DecisionApi::OpenAi, &req, &resp).unwrap();
    assert_eq!(openai_notes, vec![DecisionNote::ConfidenceDerived]);
    insta::assert_json_snapshot!("typesafe_to_openai_resp", parse(&openai_bytes));

    let (gemini_bytes, gemini_notes) = encode_response(DecisionApi::Gemini, &req, &resp).unwrap();
    assert_eq!(gemini_notes, vec![DecisionNote::ConfidenceDerived]);
    insta::assert_json_snapshot!("typesafe_to_gemini_resp", parse(&gemini_bytes));
}

#[test]
fn gemini_response_and_prompt_feedback_translate_cleanly() {
    let req = decode_request(DecisionApi::SystemOne, SYSTEMONE_REQ).unwrap();
    let resp = decode_response(DecisionDialect::Gemini, &req, GEMINI_RESP).unwrap();
    let (sys_bytes, sys_notes) = encode_response(DecisionApi::SystemOne, &req, &resp).unwrap();
    assert_eq!(sys_notes, []);
    insta::assert_json_snapshot!("gemini_to_systemone_resp", parse(&sys_bytes));

    let blocked_raw = br#"{"answers":{},"prompt_feedback":{"block_reason":"SAFETY","block_reason_message":"blocked by policy"},"usage":{"total_input_tokens":20,"total_output_tokens":0}}"#;
    let blocked = decode_response(DecisionDialect::Gemini, &req, blocked_raw).unwrap();
    let (openai_blocked, notes) = encode_response(DecisionApi::OpenAi, &req, &blocked).unwrap();
    assert_eq!(notes, vec![DecisionNote::BlockMappedToRefusal]);
    insta::assert_json_snapshot!("gemini_blocked_to_openai_resp", parse(&openai_blocked));
}

#[test]
fn variant_responses_decode_cloudflare_liquid_openrouter_and_microsoft() {
    let req = decode_request(DecisionApi::SystemOne, SYSTEMONE_REQ).unwrap();

    let cf = br#"{
        "success": true,
        "result": {
            "answers": {
                "is_billing": {"value": true, "probability": 0.96, "confidence": 0.96},
                "department": {"choice": "billing", "probabilities": {"billing": 0.95, "technical": 0.03, "account": 0.02}, "confidence": 0.95},
                "urgency": {"score": 1.8, "probabilities": [0.05, 0.1, 0.85], "legend": ["Low", "Medium", "High"], "confidence": 0.85}
            },
            "usage": {"prompt_tokens": 50, "completion_tokens": 0}
        }
    }"#;
    let cf_resp = decode_response(DecisionDialect::Cloudflare, &req, cf).unwrap();
    let (cf_out, _) = encode_response(DecisionApi::SystemOne, &req, &cf_resp).unwrap();
    insta::assert_json_snapshot!("cloudflare_to_systemone_resp", parse(&cf_out));

    let liquid = br#"{
        "model": "d1-ultra",
        "answers": {
            "is_billing": {"type": "noul", "noul": 0.98},
            "department": {"type": "choice", "choice": "billing", "confidence": 0.99, "distribution": {"billing": 0.99, "technical": 0.01, "account": 0.0}},
            "urgency": {"type": "score", "score": 1.9}
        },
        "usage": {"input_tokens": 80, "output_tokens": 0}
    }"#;
    let liquid_resp = decode_response(DecisionDialect::Liquid, &req, liquid).unwrap();
    let (liquid_out, _) = encode_response(DecisionApi::SystemOne, &req, &liquid_resp).unwrap();
    insta::assert_json_snapshot!("liquid_to_systemone_resp", parse(&liquid_out));

    let openrouter = br#"{
        "model": "perplexity/pplx-decider-latest",
        "results": {
            "is_billing": {"type": "noul", "probability": 0.94, "answer": true},
            "department": {"type": "choice", "choice": "billing", "probabilities": {"billing": 0.9, "technical": 0.05, "account": 0.05}},
            "urgency": {"type": "score", "expected_score": 2.7, "probabilities": {"1": 0.05, "2": 0.2, "3": 0.75}}
        },
        "usage": {"prompt_tokens": 90, "completion_tokens": 0}
    }"#;
    let or_resp = decode_response(DecisionDialect::OpenRouter, &req, openrouter).unwrap();
    let (or_out, or_notes) = encode_response(DecisionApi::SystemOne, &req, &or_resp).unwrap();
    assert!(or_notes.contains(&DecisionNote::ScoreReindexed));
    insta::assert_json_snapshot!("openrouter_to_systemone_resp", parse(&or_out));
}

#[test]
fn canonical_json_serialization_is_deterministic_across_key_orders() {
    let req_a = decode_request(
        DecisionApi::SystemOne,
        br#"{"model":"gemini-decision-2","state":{"b":2,"a":{"y":1,"x":0}},"questions":{"q":{"type":"noul","instructions":"ok?"}}}"#,
    )
    .unwrap();
    let req_b = decode_request(
        DecisionApi::SystemOne,
        br#"{"model":"gemini-decision-2","state":{"a":{"x":0,"y":1},"b":2},"questions":{"q":{"type":"noul","instructions":"ok?"}}}"#,
    )
    .unwrap();
    let mut a = req_a;
    let mut b = req_b;
    let profile = TargetProfile::for_dialect(DecisionDialect::Gemini);
    assert_eq!(
        adapt(&mut a, &profile).unwrap(),
        vec![DecisionNote::JsonStateSerialized]
    );
    assert_eq!(
        adapt(&mut b, &profile).unwrap(),
        vec![DecisionNote::JsonStateSerialized]
    );
    assert_eq!(
        encode_request(DecisionDialect::Gemini, &a).unwrap().body,
        encode_request(DecisionDialect::Gemini, &b).unwrap().body
    );
}

#[test]
fn rejects_unsupported_capabilities_and_too_many_questions() {
    let mut locate_req = decode_request(
        DecisionApi::SystemOne,
        br#"{"model":"gpt-6-luna","state":"battery died","questions":{"span":{"type":"locate","instructions":"find battery"}}}"#,
    )
    .unwrap();
    assert_eq!(
        adapt(
            &mut locate_req,
            &TargetProfile::for_dialect(DecisionDialect::OpenAi)
        ),
        Err(DecisionRejection::UnsupportedFeature("locate"))
    );

    let mut limit_profile = TargetProfile::for_dialect(DecisionDialect::Cloudflare);
    limit_profile.max_questions = Some(1);
    let mut req = decode_request(DecisionApi::SystemOne, SYSTEMONE_REQ).unwrap();
    assert_eq!(
        adapt(&mut req, &limit_profile),
        Err(DecisionRejection::TooManyQuestions {
            requested: 3,
            limit: 1
        })
    );
}

#[test]
fn extracts_error_messages_across_vendor_formats() {
    let ts_obj: Value = serde_json::from_str(
        r#"{"detail":{"error_type":"api_usage_error","message":"Unknown model: x"}}"#,
    )
    .unwrap();
    assert_eq!(
        extract_error_message(DecisionDialect::SystemOne, Some(&ts_obj), b""),
        "Unknown model: x"
    );

    let ts_arr: Value = serde_json::from_str(
        r#"{"detail":[{"type":"dict_type","msg":"Input should be a valid dictionary"}]}"#,
    )
    .unwrap();
    assert_eq!(
        extract_error_message(DecisionDialect::SystemOne, Some(&ts_arr), b""),
        "Input should be a valid dictionary"
    );

    let cf_err: Value =
        serde_json::from_str(r#"{"success":false,"errors":[{"code":7000,"message":"Bad model"}]}"#)
            .unwrap();
    assert_eq!(
        extract_error_message(DecisionDialect::Cloudflare, Some(&cf_err), b""),
        "Bad model"
    );
}
