use std::collections::VecDeque;
use std::path::PathBuf;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::State;
use axum::http::Uri;
use axum::routing::any;
use serde_json::{Value, json};

use super::*;
use crate::book::{Secret, SignIn};
use crate::decide::Kind;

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
        header_text(&self.headers, "authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .or_else(|| header_text(&self.headers, "x-api-key"))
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
    let reply = reply.unwrap_or_else(|| Reply {
        status: 599,
        headers: Vec::new(),
        body: "nothing was scripted".to_owned(),
    });
    let mut response = Response::builder().status(reply.status);
    for (name, value) in reply.headers {
        response = response.header(name, value);
    }
    response.body(Body::from(reply.body)).unwrap()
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
        let folder =
            std::env::temp_dir().join(format!("opengateway-relay-{name}-{}", std::process::id()));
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
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, value.parse().unwrap());
        }
        let arrived = Arrived {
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
        };
        let response = Arc::clone(&self.relay).ask(arrived).await;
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
    let body = frames
        .iter()
        .map(|data| {
            format!(
                "event: {}\ndata: {data}\n\n",
                data["type"].as_str().unwrap()
            )
        })
        .collect();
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
    let lab = Lab::new("unseen", &PLANS).await;
    let overloaded = json!({ "type": "error", "error": { "type": "overloaded_error" } });
    for trouble in [
        is_used_up(),
        refuses(529, &overloaded),
        events(&[json!({ "type": "message_start" }), overloaded.clone()]),
        events(&[json!({ "type": "message_start" })]),
        refuses(403, &json!({ "error": { "message": "disabled" } })),
    ] {
        let lab = Lab::new("unseen-one", &PLANS).await;
        lab.script("A", vec![trouble]);
        lab.script("B", vec![claude_says("from B")]);
        let (status, text) = lab.claude().await;
        assert_eq!(status, 200);
        assert!(text.contains("from B"), "{text}");
        assert_eq!(lab.asked(), ["A", "B"]);
    }
    drop(lab);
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
    let agent = header_text(&seen.headers, "user-agent").unwrap();
    assert!(agent.starts_with("opengateway/"), "{agent}");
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
    assert_eq!(view.accounts[0].outs[0].why, crate::decide::Why::SignIn);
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
    assert!(text.contains("Claude A is free first, at"), "{text}");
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

#[tokio::test]
async fn stopping_ends_running_answers_in_the_agents_error_form() {
    let lab = Lab::new("stopping", &[("A", Kind::ClaudePlan)]).await;
    lab.phase.send_replace(Phase::Over);
    lab.script("A", vec![claude_says("late")]);
    let (status, text) = lab.claude().await;
    assert!(status == 503 || text.contains("late"), "{status} {text}");
}

#[test]
fn pictures_count_as_pictures() {
    let picture = "A".repeat(4_000_000);
    let body = json!({ "messages": [{ "source": { "data": picture } }] }).to_string();
    assert!(tokens(body.as_bytes()) < 2_000);
    assert_eq!(tokens(&[b'a'; 400]), 100);
}
