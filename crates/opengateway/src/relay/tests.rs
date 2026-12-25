use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::to_bytes;
use axum::extract::State;
use axum::http::Uri;
use axum::routing::any;
use futures_util::stream;
use serde_json::{Value, json};

use super::*;
use crate::book::{Other, Secret, SignIn};
use crate::decide::Kind;

const HANGS: u16 = 0;
// Headers of the fake vendor alone: after what is scripted, the answer neither goes on nor ends.
const STAYS_OPEN: &str = "x-stays-open";
// The answer comes after more than a second.
const IS_SLOW: &str = "x-is-slow";

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
}

#[derive(Debug, Clone)]
struct Seen {
    path: String,
    headers: HeaderMap,
    body: Bytes,
}

impl Seen {
    fn token(&self) -> &str {
        header(&self.headers, "authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .or_else(|| header(&self.headers, "x-api-key"))
            .unwrap_or_default()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

#[derive(Default)]
struct Vendor {
    replies: Mutex<HashMap<String, VecDeque<Reply>>>,
    seen: Mutex<Vec<Seen>>,
}

async fn vendor(
    State(vendor): State<Arc<Vendor>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let seen = Seen {
        path: uri.path().to_owned(),
        headers,
        body,
    };
    let reply = vendor
        .replies
        .lock()
        .unwrap()
        .get_mut(seen.token())
        .and_then(VecDeque::pop_front);
    vendor.seen.lock().unwrap().push(seen);
    if reply.as_ref().is_some_and(|reply| reply.status == HANGS) {
        std::future::pending::<()>().await;
    }
    let reply = reply.unwrap_or_else(|| Reply {
        status: 599,
        headers: Vec::new(),
        body: "nothing was scripted".to_owned(),
    });
    let has = |wanted| reply.headers.iter().any(|(name, _)| *name == wanted);
    let is_open = has(STAYS_OPEN);
    if has(IS_SLOW) {
        tokio::time::sleep(Duration::from_millis(1_100)).await;
    }
    let mut response = Response::builder().status(reply.status);
    for (name, value) in reply.headers {
        response = response.header(name, value);
    }
    let body = if is_open {
        let said = stream::iter([Ok::<_, std::io::Error>(Bytes::from(reply.body))]);
        Body::from_stream(said.chain(stream::pending()))
    } else {
        Body::from(reply.body)
    };
    response.body(body).unwrap()
}

struct Lab {
    folder: PathBuf,
    vendor: Arc<Vendor>,
    relay: Arc<Relay>,
    phase: watch::Sender<Phase>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.folder));
    }
}

impl Lab {
    async fn new(name: &str, accounts: &[(&str, Kind)]) -> Self {
        // A writer that has not ended yet may still write into the folder of the lab before.
        static LABS: AtomicUsize = AtomicUsize::new(0);
        let lab = LABS.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!(
            "opengateway-relay-{name}-{}-{lab}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&folder));
        let vendor_state = Arc::new(Vendor::default());
        let router = Router::new()
            .fallback(any(vendor))
            .with_state(Arc::clone(&vendor_state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        let book = Book::open(&folder).unwrap();
        for (name, kind) in accounts {
            let sign_in = SignIn {
                token: Secret::new(*name),
                refresh: None,
                expires_at: None,
                identity: None,
            };
            book.add_account(name, *kind, sign_in, None).unwrap();
        }
        let (phase, phases) = watch::channel(Phase::Running);
        let vendors = Vendors {
            anthropic: base.clone(),
            openai: base.clone(),
            openai_accounts: base.clone(),
            chatgpt: base,
            ..Vendors::new().unwrap()
        };
        Self {
            folder,
            vendor: vendor_state,
            relay: Arc::new(Relay::new(Arc::new(book), vendors, Stopping(phases))),
            phase,
        }
    }

    fn script(&self, token: &str, replies: Vec<Reply>) {
        self.vendor
            .replies
            .lock()
            .unwrap()
            .insert(token.to_owned(), replies.into());
    }

    async fn ask(&self, api: Api, headers: &[(&'static str, &str)], body: &Value) -> (u16, String) {
        let response = Arc::clone(&self.relay)
            .ask(arrived(api, headers, body))
            .await;
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    async fn claude(&self) -> (u16, String) {
        self.ask(Api::Messages, &CLAUDE_CODE, &question("claude-x"))
            .await
    }

    fn asked(&self) -> Vec<String> {
        let seen = self.vendor.seen.lock().unwrap();
        seen.iter().map(|s| s.token().to_owned()).collect()
    }

    fn last_seen(&self) -> Seen {
        self.vendor.seen.lock().unwrap().last().unwrap().clone()
    }
}

fn arrived(api: Api, headers: &[(&'static str, &str)], body: &Value) -> Arrived {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.insert(*name, value.parse().unwrap());
    }
    Arrived {
        api,
        computer: Computer {
            id: 1,
            name: "macbook".to_owned(),
            role: Role::Computer,
            key_hash: [0; 32],
            zone: None,
        },
        address: "http://gateway".to_owned(),
        query: String::new(),
        headers: map,
        body: body.to_string().into(),
    }
}

const CLAUDE_CODE: [(&str, &str); 2] = [
    ("user-agent", "claude-cli/2.1.358"),
    ("x-claude-code-session-id", "session"),
];
const CODEX: [(&str, &str); 2] = [
    ("user-agent", "codex_exec/0.180.0"),
    ("session-id", "thread"),
];

fn question(model: &str) -> Value {
    json!({ "model": model, "stream": true, "max_tokens": 9,
        "messages": [{ "role": "user", "content": "hi" }] })
}

fn events(frames: &[Value]) -> Reply {
    let mut body = String::new();
    for data in frames {
        let event = data["type"].as_str().unwrap();
        body += &["event: ", event, "\ndata: ", &data.to_string(), "\n\n"].concat();
    }
    Reply {
        status: 200,
        headers: vec![("content-type", "text/event-stream".to_owned())],
        body,
    }
}

fn claude_says(text: &str) -> Reply {
    events(&[
        json!({ "type": "message_start", "message": { "id": "m", "type": "message",
            "role": "assistant", "model": "claude-x", "content": [], "usage": { "input_tokens": 1 } } }),
        json!({ "type": "content_block_start", "index": 0,
            "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0,
            "delta": { "type": "text_delta", "text": text } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" },
            "usage": { "output_tokens": 1 } }),
        json!({ "type": "message_stop" }),
    ])
}

fn gpt_says(text: &str) -> Reply {
    let message = json!({ "type": "message", "id": "i", "role": "assistant", "status": "completed",
        "content": [{ "type": "output_text", "text": text, "annotations": [] }] });
    events(&[
        json!({ "type": "response.created",
            "response": { "id": "r", "model": "gpt-x", "output": [] } }),
        json!({ "type": "response.output_item.added", "output_index": 0,
            "item": { "type": "message", "id": "i", "role": "assistant", "content": [] } }),
        json!({ "type": "response.output_text.delta", "output_index": 0, "content_index": 0,
            "item_id": "i", "delta": text }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": message }),
        json!({ "type": "response.completed", "response": { "id": "r", "model": "gpt-x",
            "status": "completed", "output": [message],
            "usage": { "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 } } }),
    ])
}

fn refuses(status: u16, body: &Value) -> Reply {
    Reply {
        status,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

fn is_used_up() -> Reply {
    let until = crate::now() / 1_000 + 7_200;
    Reply {
        headers: vec![
            ("anthropic-ratelimit-unified-status", "rejected".to_owned()),
            ("anthropic-ratelimit-unified-reset", until.to_string()),
            (
                "anthropic-ratelimit-unified-representative-claim",
                "five_hour".to_owned(),
            ),
        ],
        ..refuses(
            429,
            &json!({ "error": { "type": "rate_limit_error", "message": "no" } }),
        )
    }
}

const PLANS: [(&str, Kind); 3] = [
    ("A", Kind::ClaudePlan),
    ("B", Kind::ClaudePlan),
    ("C", Kind::ChatGptPlan),
];

#[tokio::test]
async fn the_agents_own_bytes_reach_the_vendor_and_the_vendors_the_agent() {
    let lab = Lab::new("bytes", &PLANS).await;
    let reply = claude_says("hello");
    let expected = reply.body.clone();
    lab.script("A", vec![reply]);
    assert_eq!(lab.claude().await, (200, expected));
    let seen = lab.last_seen();
    assert_eq!(seen.path, "/v1/messages");
    assert_eq!(seen.body, question("claude-x").to_string());
}

#[tokio::test]
async fn trouble_before_the_first_content_stays_unseen() {
    let overloaded = json!({ "type": "error", "error": { "type": "overloaded_error" } });
    for trouble in [
        is_used_up(),
        refuses(529, &overloaded),
        events(&[json!({ "type": "message_start" }), overloaded.clone()]),
        events(&[json!({ "type": "message_start" })]),
        refuses(403, &json!({ "error": { "message": "disabled" } })),
    ] {
        let lab = Lab::new("unseen", &PLANS).await;
        lab.script("A", vec![trouble]);
        lab.script("B", vec![claude_says("from B")]);
        let (status, text) = lab.claude().await;
        assert_eq!(status, 200);
        assert!(text.contains("from B"), "{text}");
        assert_eq!(lab.asked(), ["A", "B"]);
    }
}

#[tokio::test]
async fn an_answer_that_breaks_off_ends_in_the_agents_error_form_and_the_next_goes_elsewhere() {
    let lab = Lab::new("breaks", &PLANS).await;
    let mut broken = claude_says("half");
    broken
        .body
        .truncate(broken.body.find("event: content_block_stop").unwrap());
    lab.script("A", vec![broken]);
    lab.script("B", vec![claude_says("whole")]);
    let (_, text) = lab.claude().await;
    assert!(
        text.contains("half") && text.contains("event: error"),
        "{text}"
    );
    let (_, text) = lab.claude().await;
    assert!(text.contains("whole"), "{text}");
}

#[tokio::test]
async fn another_vendor_goes_on_and_says_who_it_is() {
    let lab = Lab::new("vendor", &PLANS).await;
    lab.script("A", vec![is_used_up()]);
    lab.script("B", vec![is_used_up()]);
    let list = json!({ "models": [{ "slug": "gpt-x", "priority": 0, "visibility": "list" }] });
    lab.script("C", vec![refuses(200, &list), gpt_says("from C")]);
    let (status, text) = lab.claude().await;
    assert_eq!(status, 200);
    assert!(text.contains("from C") && text.contains("gpt-x"), "{text}");
    let seen = lab.last_seen();
    assert_eq!(seen.json()["model"], "gpt-x");
    let agent = header(&seen.headers, "user-agent").unwrap();
    assert!(agent.starts_with("opengateway/"), "{agent}");
}

#[tokio::test]
async fn accounts_that_fail_in_turns_do_not_hold_a_question_for_ever() {
    let lab = Lab::new("turns", &PLANS[..2]).await;
    // Out for the shortest time, a second, which is over when the next one has failed.
    let until = (crate::now() / 1_000).to_string();
    let limit = |more| Reply {
        headers: vec![
            ("anthropic-ratelimit-unified-status", "rejected".to_owned()),
            ("anthropic-ratelimit-unified-reset", until.clone()),
            (more, String::new()),
        ],
        ..refuses(429, &Value::Null)
    };
    lab.script("A", vec![limit("x-none"), claude_says("too late")]);
    lab.script("B", vec![limit(IS_SLOW)]);
    let mut ask = read(arrived(Api::Messages, &CLAUDE_CODE, &question("claude-x"))).unwrap();
    ask.asker.asked = Instant::now().checked_sub(PATIENCE).unwrap();
    let response = lab.relay.answer(&ask).await;
    assert_eq!(response.status(), 529);
    assert_eq!(lab.asked(), ["A", "B"]);
}

#[tokio::test]
async fn a_page_that_refuses_the_question_is_put_in_the_agents_error_form() {
    for (page, message) in [
        ("<html>Too Large</html>", "<html>Too Large</html>"),
        (
            "",
            "The vendor refused this question with status 413 and no words.",
        ),
    ] {
        let lab = Lab::new("page-refuses", &PLANS).await;
        let reply = Reply {
            status: 413,
            headers: Vec::new(),
            body: page.to_owned(),
        };
        lab.script("A", vec![reply]);
        let (status, text) = lab.claude().await;
        assert_eq!(status, 413);
        let error: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(error["type"], "error");
        assert_eq!(error["error"]["message"], message);
    }
}

#[tokio::test]
async fn an_invalid_question_costs_one_call_and_benches_nobody() {
    let lab = Lab::new("invalid", &PLANS).await;
    let words = json!({ "type": "error",
        "error": { "type": "invalid_request_error", "message": "ids must be unique" } });
    lab.script("A", vec![refuses(400, &words)]);
    lab.script("B", vec![claude_says("from B")]);
    assert_eq!(lab.claude().await, (400, words.to_string()));
    assert_eq!(lab.asked(), ["A"]);
    assert!(
        lab.relay
            .book
            .view()
            .accounts
            .iter()
            .all(|a| a.outs.is_empty())
    );
    let (_, text) = lab.claude().await;
    assert!(text.contains("from B"), "{text}");
}

#[tokio::test]
async fn a_refused_sign_in_is_asked_once_more_before_it_counts() {
    let lab = Lab::new("sign-in", &PLANS).await;
    lab.script("A", vec![refuses(401, &Value::Null), claude_says("again")]);
    let (_, text) = lab.claude().await;
    assert!(text.contains("again"), "{text}");
    lab.script(
        "A",
        vec![refuses(401, &Value::Null), refuses(401, &Value::Null)],
    );
    lab.script("B", vec![claude_says("from B")]);
    let (_, text) = lab.claude().await;
    assert!(text.contains("from B"), "{text}");
    let view = lab.relay.book.view();
    assert_eq!(view.accounts[0].outs[0].why, Why::SignIn);
}

#[tokio::test]
async fn a_sign_in_about_to_end_is_renewed_once_for_everybody_and_kept() {
    let lab = Lab::new("renew", &[("C", Kind::ChatGptPlan)]).await;
    let id = lab.relay.book.view().accounts[0].account.id;
    let soon = SignIn {
        token: Secret::new("C"),
        refresh: Some(Secret::new("first")),
        expires_at: Some(crate::now() + 60_000),
        identity: None,
    };
    lab.relay.book.renew(id, soon).unwrap();
    let renewed = json!({ "access_token": "C2", "refresh_token": "second", "expires_in": 3_600 });
    lab.script("", vec![refuses(200, &renewed)]);
    lab.script(
        "C2",
        vec![gpt_says("one"), gpt_says("two"), gpt_says("three")],
    );
    let body = json!({ "model": "gpt-x", "stream": true, "input": "hi" });
    let ask = || lab.ask(Api::Responses, &CODEX, &body);
    let answers = tokio::join!(ask(), ask(), ask());
    for (status, _) in [answers.0, answers.1, answers.2] {
        assert_eq!(status, 200);
    }
    assert_eq!(lab.asked(), ["", "C2", "C2", "C2"]);
    let kept = lab.relay.book.account(id).unwrap();
    assert_eq!(kept.sign_in.refresh.as_ref().unwrap().expose(), "second");
}

#[tokio::test]
async fn nothing_left_says_until_when_and_asks_nobody_to_retry() {
    let lab = Lab::new("nothing", &[("A", Kind::ClaudePlan)]).await;
    lab.script("A", vec![is_used_up()]);
    let (status, text) = lab.claude().await;
    assert_eq!(status, 429);
    assert!(text.contains("Claude A is back first, at"), "{text}");
    assert!(!text.contains("credit"), "{text}");
}

#[tokio::test]
async fn reasoning_of_the_account_before_is_left_out_after_a_move() {
    let lab = Lab::new(
        "sealed",
        &[("C", Kind::ChatGptPlan), ("D", Kind::ChatGptPlan)],
    )
    .await;
    let ask = |input: Value| json!({ "model": "gpt-x", "stream": true, "input": input });
    let user = json!({ "type": "message", "role": "user", "content": "hi" });
    let sealed = json!({ "type": "reasoning", "encrypted_content": "C" });
    lab.script("C", vec![gpt_says("one"), refuses(503, &Value::Null)]);
    lab.script("D", vec![gpt_says("two"), gpt_says("three")]);
    lab.ask(Api::Responses, &CODEX, &ask(json!([user]))).await;
    lab.ask(Api::Responses, &CODEX, &ask(json!([user, sealed, user])))
        .await;
    assert_eq!(lab.last_seen().json()["input"], json!([user, user]));
    let own = json!({ "type": "reasoning", "encrypted_content": "D" });
    let longer = ask(json!([user, sealed, user, own, user]));
    lab.ask(Api::Responses, &CODEX, &longer).await;
    assert_eq!(
        lab.last_seen().json()["input"],
        json!([user, user, own, user])
    );
}

#[tokio::test]
async fn a_program_with_a_key_of_its_own_never_reaches_a_claude_plan() {
    let lab = Lab::new(
        "program",
        &[("A", Kind::ClaudePlan), ("P", Kind::AnthropicKey)],
    )
    .await;
    lab.script("P", vec![claude_says("paid")]);
    let headers = [("user-agent", "opencode/3.1")];
    let (_, text) = lab
        .ask(Api::Messages, &headers, &question("claude-x"))
        .await;
    assert!(text.contains("paid"), "{text}");
    assert_eq!(lab.asked(), ["P"]);
}

const OTHER: &str = "M";

fn limited_model() -> Reply {
    refuses(
        429,
        &json!({ "error": { "code": 2056, "message": "usage limit exceeded" } }),
    )
}

#[tokio::test]
async fn a_limit_of_the_model_that_stepped_in_counts_for_the_question() {
    let lab = Lab::new("stand-in", &[("A", Kind::ClaudePlan)]).await;
    let other = Other {
        vendor: "MiniMax".to_owned(),
        address: lab.relay.vendors.anthropic.clone(),
        models: vec!["MiniMax-M4".to_owned()],
        steps_in_with: "MiniMax-M4".to_owned(),
        reads: 1_000_000,
    };
    let sign_in = SignIn {
        token: Secret::new(OTHER),
        refresh: None,
        expires_at: None,
        identity: None,
    };
    let book = &lab.relay.book;
    book.add_account("M", Kind::OtherPlan, sign_in, Some(other))
        .unwrap();
    lab.script("A", vec![is_used_up()]);
    lab.script(OTHER, vec![limited_model(), limited_model()]);
    let (status, _) = lab.claude().await;
    assert_eq!(status, 429);
    assert_eq!(lab.asked(), ["A", OTHER]);
}

#[tokio::test]
async fn a_question_that_is_too_long_can_be_shortened_and_stays_where_it_was() {
    let lab = Lab::new(
        "long",
        &[("A", Kind::ClaudePlan), ("P", Kind::AnthropicKey)],
    )
    .await;
    let long = json!({ "type": "error", "error": { "type": "invalid_request_error",
        "message": "prompt is too long: 1000001 tokens > 1000000 maximum" } });
    lab.script("A", vec![refuses(400, &long), claude_says("shortened")]);
    lab.claude().await;
    let (_, text) = lab.claude().await;
    assert!(text.contains("shortened"), "{text}");
    assert_eq!(lab.asked(), ["A", "A"]);
}

#[tokio::test]
async fn codex_hears_in_its_own_form_that_the_question_is_too_long() {
    let lab = Lab::new("codex-long", &[("C", Kind::ChatGptPlan)]).await;
    let failed = json!({ "type": "response.failed", "response": { "id": "r",
        "error": { "code": "context_length_exceeded", "message": "too long" } } });
    lab.script("C", vec![events(&[failed])]);
    let body = json!({ "model": "gpt-x", "stream": true, "input": "hi" });
    let (status, text) = lab.ask(Api::Responses, &CODEX, &body).await;
    assert_eq!(status, 200);
    assert!(text.contains("context_length_exceeded"), "{text}");
}

#[tokio::test]
async fn a_stand_in_that_finds_the_question_too_long_lets_claude_code_shorten_it() {
    let lab = Lab::new(
        "stand-in-long",
        &[("A", Kind::ClaudePlan), ("C", Kind::ChatGptPlan)],
    )
    .await;
    lab.script("A", vec![is_used_up()]);
    let list = json!({ "models": [{ "slug": "gpt-x" }] });
    let long = json!({ "error": { "code": "context_length_exceeded", "message": "exceeds" } });
    lab.script("C", vec![refuses(200, &list), refuses(400, &long)]);
    let (status, text) = lab.claude().await;
    assert_eq!(status, 400);
    assert!(text.contains("prompt is too long: exceeds"), "{text}");
}

#[tokio::test]
async fn a_stand_in_that_finds_the_question_too_long_lets_codex_shorten_it() {
    let lab = Lab::new("codex-stand-in-long", &[("P", Kind::AnthropicKey)]).await;
    let list = json!({ "data": [{ "id": "claude-opus-5-6" }] });
    let long = json!({ "type": "error", "error": { "type": "invalid_request_error",
        "message": "prompt is too long: 1000001 tokens > 1000000 maximum" } });
    lab.script("P", vec![refuses(200, &list), refuses(400, &long)]);
    let body = json!({ "model": "gpt-x", "stream": true, "input": "hi" });
    let (status, text) = lab.ask(Api::Responses, &CODEX, &body).await;
    assert_eq!(status, 400);
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["error"]["code"], "context_length_exceeded");
}

#[tokio::test]
async fn a_model_list_that_fails_once_does_not_rule_the_account_out() {
    let lab = Lab::new("list", &[("A", Kind::ClaudePlan), ("C", Kind::ChatGptPlan)]).await;
    lab.script("A", vec![is_used_up()]);
    let list = json!({ "models": [{ "slug": "gpt-x" }] });
    lab.script(
        "C",
        vec![
            refuses(503, &Value::Null),
            refuses(200, &list),
            gpt_says("from C"),
        ],
    );
    let (_, text) = lab.claude().await;
    assert!(text.contains("from C"), "{text}");
}

#[tokio::test]
async fn a_program_that_does_not_stream_is_answered_by_a_chatgpt_plan() {
    let lab = Lab::new("whole", &[("C", Kind::ChatGptPlan)]).await;
    lab.script("C", vec![gpt_says("whole")]);
    let body = json!({ "model": "gpt-x", "input": "hi" });
    let headers = [("user-agent", "python")];
    let (status, text) = lab.ask(Api::Responses, &headers, &body).await;
    assert_eq!(status, 200);
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["output"][0]["content"][0]["text"], "whole");
    assert_eq!(lab.last_seen().json()["stream"], true);
}

#[tokio::test]
async fn a_page_with_status_200_is_no_answer() {
    let lab = Lab::new("page", &PLANS).await;
    let page = Reply {
        status: 200,
        headers: vec![("content-type", "text/html".to_owned())],
        body: "<html>Sign in</html>".to_owned(),
    };
    lab.script("A", vec![page]);
    let message = json!({ "id": "m", "type": "message", "role": "assistant", "model": "claude-x",
        "content": [], "stop_reason": "end_turn", "usage": {} });
    lab.script("B", vec![refuses(200, &message)]);
    let mut body = question("claude-x");
    body["stream"] = json!(false);
    let answer = lab.ask(Api::Messages, &CLAUDE_CODE, &body).await;
    assert_eq!(answer, (200, message.to_string()));
}

#[tokio::test]
async fn a_compressed_question_is_refused_in_plain_words() {
    let lab = Lab::new("zstd", &PLANS).await;
    let headers = [("content-encoding", "zstd")];
    let (status, text) = lab.ask(Api::Responses, &headers, &json!({})).await;
    assert_eq!(status, 415);
    assert!(text.contains("compressed with zstd"), "{text}");
}

#[tokio::test]
async fn stopping_reaches_a_question_the_vendor_has_not_answered() {
    let lab = Lab::new("stopping-early", &[("A", Kind::ClaudePlan)]).await;
    let mut held = claude_says("late");
    held.status = HANGS;
    lab.script("A", vec![held]);
    let stop = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        lab.phase.send_replace(Phase::Over);
    };
    let ((status, _), ()) = tokio::join!(lab.claude(), stop);
    assert_eq!(status, 503);
}

#[tokio::test]
async fn stopping_ends_running_answers_in_the_agents_error_form() {
    let lab = Lab::new("stopping", &[("A", Kind::ClaudePlan)]).await;
    let mut begun = claude_says("begun");
    let end = begun.body.find("event: content_block_stop").unwrap();
    begun.body.truncate(end);
    begun.headers.push((STAYS_OPEN, String::new()));
    lab.script("A", vec![begun]);
    let stop = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        lab.phase.send_replace(Phase::Over);
    };
    let ((status, text), ()) = tokio::join!(lab.claude(), stop);
    assert_eq!(status, 200);
    assert!(text.contains("begun"), "{text}");
    assert!(text.contains("event: error"), "{text}");
}

fn is_not_included(model: &str) -> Reply {
    let words =
        format!("The '{model}' model is not supported when using Codex with a ChatGPT account.");
    refuses(400, &json!({ "detail": words }))
}

const TWO_CHATGPT: [(&str, Kind); 3] = [
    ("C", Kind::ChatGptPlan),
    ("D", Kind::ChatGptPlan),
    ("A", Kind::AnthropicKey),
];

#[tokio::test]
async fn a_model_one_plan_lacks_is_asked_of_the_next_plan_and_of_no_other_vendor() {
    let lab = Lab::new("included", &TWO_CHATGPT).await;
    let body = json!({ "model": "gpt-x", "stream": true, "input": "hi" });
    lab.script(
        "C",
        vec![is_not_included("gpt-x"), is_not_included("gpt-x")],
    );
    lab.script("D", vec![gpt_says("from D"), is_not_included("gpt-x")]);
    let (_, text) = lab.ask(Api::Responses, &CODEX, &body).await;
    assert!(text.contains("from D"), "{text}");
    let (status, text) = lab
        .ask(Api::Responses, &[("user-agent", "codex")], &body)
        .await;
    assert_eq!(status, 400);
    assert!(text.contains("is not supported"), "{text}");
    assert_eq!(lab.asked(), ["C", "D", "C", "D"]);
    assert!(
        lab.relay
            .book
            .view()
            .accounts
            .iter()
            .all(|a| a.outs.is_empty())
    );
}

#[tokio::test]
async fn a_model_that_steps_in_and_is_gone_gives_way_to_the_next_of_the_list() {
    let accounts = [("A", Kind::ClaudePlan), ("C", Kind::ChatGptPlan)];
    let lab = Lab::new("gone", &accounts).await;
    let list = json!({ "models": [{ "slug": "gpt-old" }, { "slug": "gpt-new" }] });
    lab.script("A", vec![is_used_up()]);
    lab.script(
        "C",
        vec![
            refuses(200, &list),
            is_not_included("gpt-old"),
            gpt_says("new"),
        ],
    );
    let (_, text) = lab.claude().await;
    assert!(text.contains("new"), "{text}");
    assert_eq!(lab.last_seen().json()["model"], "gpt-new");
}

fn is_too_much() -> Reply {
    let words = "Usage credits are required for long context requests.";
    refuses(
        429,
        &json!({ "type": "error", "error": { "type": "rate_limit_error", "message": words } }),
    )
}

#[tokio::test]
async fn more_context_than_a_plan_has_benches_nobody() {
    let lab = Lab::new("context", &[("A", Kind::ClaudePlan)]).await;
    lab.script("A", vec![is_too_much(), claude_says("short again")]);
    let (status, text) = lab.claude().await;
    assert_eq!(status, 429);
    assert!(text.contains("required for long context"), "{text}");
    let (_, text) = lab.claude().await;
    assert!(text.contains("short again"), "{text}");
}

#[tokio::test]
async fn more_context_than_a_plan_has_can_be_read_by_another_vendor() {
    let lab = Lab::new("context-elsewhere", &PLANS).await;
    lab.script("A", vec![is_too_much()]);
    lab.script("B", vec![is_too_much()]);
    let list = json!({ "models": [{ "slug": "gpt-x" }] });
    lab.script("C", vec![refuses(200, &list), gpt_says("from C")]);
    let (_, text) = lab.claude().await;
    assert!(text.contains("from C"), "{text}");
}

#[tokio::test]
async fn a_model_one_plan_lacks_waits_for_the_plan_that_may_have_it() {
    let accounts = [("C", Kind::ChatGptPlan), ("D", Kind::ChatGptPlan)];
    let lab = Lab::new("lacks", &accounts).await;
    let until = crate::now() / 1_000 + 7_200;
    let limit = json!({ "error": { "type": "usage_limit_reached", "resets_at": until } });
    lab.script("C", vec![is_not_included("gpt-x")]);
    lab.script("D", vec![refuses(429, &limit)]);
    let body = json!({ "model": "gpt-x", "stream": true, "input": "hi" });
    let (status, text) = lab.ask(Api::Responses, &CODEX, &body).await;
    assert_eq!(status, 429);
    assert!(text.contains("ChatGPT D is back first"), "{text}");
    assert!(text.contains("ChatGPT C says: The 'gpt-x' model"), "{text}");
}

#[tokio::test]
async fn a_limit_of_one_model_is_not_called_the_limit_of_the_plan() {
    let lab = Lab::new("one-model", &[("A", Kind::ClaudePlan)]).await;
    let mut refused = is_used_up();
    refused.headers.retain(|(name, _)| !name.ends_with("claim"));
    refused.headers.push((
        "anthropic-ratelimit-unified-representative-claim",
        "seven_day_opus".to_owned(),
    ));
    lab.script("A", vec![refused]);
    let (_, text) = lab.claude().await;
    let words = "claude-x is used up, other models still answer. Claude A is back first";
    assert!(text.contains(words), "{text}");
}

#[tokio::test]
async fn a_sign_in_refused_at_the_list_of_models_is_no_outage() {
    let accounts = [("A", Kind::ClaudePlan), ("C", Kind::ChatGptPlan)];
    let lab = Lab::new("list-refused", &accounts).await;
    lab.script("A", vec![is_used_up()]);
    let refused = || refuses(401, &json!({ "detail": "Unauthorized" }));
    lab.script("C", vec![refused(), refused()]);
    let (status, text) = lab.claude().await;
    assert_eq!(status, 429);
    assert!(text.contains("ChatGPT C needs a new sign-in"), "{text}");
    assert_eq!(lab.asked(), ["A", "C", "C"]);
}

#[test]
fn pictures_count_as_pictures() {
    let picture = "A".repeat(4_000_000);
    let body = json!({ "messages": [{ "source": { "data": picture } }] }).to_string();
    assert!(tokens(body.as_bytes()) < 2_000);
    assert_eq!(tokens(&[b'a'; 400]), 100);
}
