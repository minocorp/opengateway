#![expect(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions are not covered by clippy.toml test allowances"
)]

use proto::{Api, Peek, peek, sealed};

#[test]
fn peek_reads_what_routing_needs() {
    let body =
        br#"{"input":[{"type":"new"}],"model":"m","stream":true,"prompt_cache_key":"k","more":1}"#;
    assert_eq!(
        peek(Api::Responses, body).unwrap(),
        Peek {
            model: "m".to_owned(),
            stream: true,
            cache_key: Some("k".to_owned()),
        }
    );
    assert_eq!(peek(Api::Messages, body).unwrap().cache_key, None);
    assert!(peek(Api::Messages, br#"{"messages":[]}"#).is_err());
}

fn without(api: Api, body: &str, from: usize) -> Option<String> {
    sealed::without(api, body.as_bytes(), from).map(|out| String::from_utf8(out).unwrap())
}

#[test]
fn only_reasoning_written_before_the_position_is_left_out() {
    let body = r#"{"z":1, "input": [ {"type":"reasoning","a":1}, {"type":"message"},
 {"type":"compaction"}, {"type":"reasoning","a":2} ], "a":2}"#;
    assert_eq!(sealed::len(Api::Responses, body.as_bytes()), 4);
    assert_eq!(
        without(Api::Responses, body, 3).unwrap(),
        r#"{"z":1, "input": [ {"type":"message"},
 {"type":"compaction"}, {"type":"reasoning","a":2} ], "a":2}"#
    );
    assert_eq!(without(Api::Responses, body, 0), None);
}

#[test]
fn thinking_blocks_are_left_out_of_their_messages() {
    let body = r#"{"messages":[{"role":"assistant","content":[{"type":"thinking"}, {"type":"text","text":"a"}, {"type":"redacted_thinking"}]},{"role":"user","content":"b"}]}"#;
    assert_eq!(
        without(Api::Messages, body, 2).unwrap(),
        r#"{"messages":[{"role":"assistant","content":[{"type":"text","text":"a"}]},{"role":"user","content":"b"}]}"#
    );
}

#[test]
fn a_message_of_thinking_alone_goes_with_it() {
    let body = r#"{"messages":[{"role":"user","content":"a"},{"role":"assistant","content":[{"type":"thinking"}]},{"role":"user","content":"b"}]}"#;
    assert_eq!(
        without(Api::Messages, body, 3).unwrap(),
        r#"{"messages":[{"role":"user","content":"a"},{"role":"user","content":"b"}]}"#
    );
    assert_eq!(without(Api::Messages, body, 1), None);
}
