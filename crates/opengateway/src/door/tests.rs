use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::State as Of;
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::redirect::Policy;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::session::Opens;
use super::*;

const GPT_ANSWER: &str =
    include_str!("../../../proto/tests/fixtures/upstream/openai-responses-text.sse");

#[derive(Default)]
struct Vendor {
    is_approved: AtomicBool,
}

fn says(status: u16, body: &Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap();
    let headers = [("content-type", "application/json")];
    (status, headers, body.to_string()).into_response()
}

fn key(headers: &HeaderMap) -> Option<&str> {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    text("x-api-key").or_else(|| text("authorization")?.strip_prefix("Bearer "))
}

async fn vendor(Of(vendor): Of<Arc<Vendor>>, uri: Uri, headers: HeaderMap) -> Response {
    let token = key(&headers).unwrap_or_default();
    let refused = says(401, &json!({ "error": { "message": "invalid x-api-key" } }));
    match uri.path() {
        "/v1/models" | "/openai/models" | "/v1/messages" | "/other/v1/messages"
            if token.ends_with("bad") =>
        {
            refused
        }
        "/v1/models" | "/openai/models" => {
            let mut response = says(200, &json!({ "data": [{ "id": "claude-opus-5-6" }] }));
            let organization = format!("org-{token}").parse().unwrap();
            response
                .headers_mut()
                .insert("anthropic-organization-id", organization);
            response
        }
        "/v1/messages" | "/other/v1/messages" => says(
            200,
            &json!({ "id": "m", "type": "message", "role": "assistant", "model": "claude-opus-5-6",
                "content": [{ "type": "text", "text": "ok" }], "stop_reason": "end_turn",
                "usage": { "input_tokens": 1, "output_tokens": 1 } }),
        ),
        "/api/accounts/deviceauth/usercode" => says(
            200,
            &json!({ "user_code": "ABCD-EFGH", "device_auth_id": "d", "interval": "1" }),
        ),
        "/api/accounts/deviceauth/token" if vendor.is_approved.load(Ordering::SeqCst) => says(
            200,
            &json!({ "authorization_code": "c", "code_verifier": "v" }),
        ),
        "/api/accounts/deviceauth/token" => says(403, &json!({})),
        "/oauth/token" => {
            let claims = json!({ "https://api.openai.com/auth": { "chatgpt_account_id": "acct" } });
            let id_token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims.to_string()));
            says(
                200,
                &json!({ "access_token": "gpt", "refresh_token": "r", "id_token": id_token,
                    "expires_in": 864_000 }),
            )
        }
        "/codex/responses" => ([("content-type", "text/event-stream")], GPT_ANSWER).into_response(),
        _ => says(404, &json!({})),
    }
}

async fn served(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    base
}

struct Lab {
    folder: PathBuf,
    door: Arc<Door>,
    vendor: Arc<Vendor>,
    vendor_at: String,
    at: String,
    http: reqwest::Client,
    cookie: String,
    _phase: watch::Sender<Phase>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.folder));
    }
}

struct Said {
    status: u16,
    to: String,
    cookie: String,
    body: String,
}

impl Said {
    fn has(&self, words: &str) -> &Self {
        assert!(self.body.contains(words), "no {words:?} in:\n{}", self.body);
        self
    }

    fn goes_to(&self, to: &str) -> &Self {
        assert_eq!((self.status, self.to.as_str()), (303, to), "{}", self.body);
        self
    }
}

impl Lab {
    async fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("og-door-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&folder));
        let vendor_state = Arc::new(Vendor::default());
        let router = Router::new()
            .fallback(vendor)
            .with_state(Arc::clone(&vendor_state));
        let vendor_at = served(router).await;
        let vendors = Vendors {
            anthropic: vendor_at.clone(),
            openai: format!("{vendor_at}/openai"),
            openai_accounts: vendor_at.clone(),
            chatgpt: format!("{vendor_at}/codex"),
            ..Vendors::new().unwrap()
        };
        let book = Arc::new(Book::open(&folder.join("data")).unwrap());
        let (phase, phases) = watch::channel(Phase::Running);
        let relay = Arc::new(Relay::new(book, vendors, Stopping(phases)));
        let door = Arc::new(Door::new(relay, None, "0.0.0.0:8787"));
        let at = served(super::router(Arc::clone(&door))).await;
        Self {
            folder,
            door,
            vendor: vendor_state,
            vendor_at,
            at,
            http: reqwest::Client::builder()
                .redirect(Policy::none())
                .build()
                .unwrap(),
            cookie: String::new(),
            _phase: phase,
        }
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Said {
        let response = request.send().await.unwrap();
        let text = |name: &str| {
            let value = response.headers().get(name);
            value.map_or_else(String::new, |v| v.to_str().unwrap().to_owned())
        };
        let (to, cookie) = (text("location"), text("set-cookie"));
        Said {
            status: response.status().as_u16(),
            to,
            cookie,
            body: response.text().await.unwrap(),
        }
    }

    async fn get(&self, path: &str) -> Said {
        let request = self.http.get(format!("{}{path}", self.at));
        self.send(request.header("cookie", &self.cookie)).await
    }

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Said {
        let request = self
            .http
            .post(format!("{}{path}", self.at))
            .header("cookie", &self.cookie)
            .header("origin", &self.at)
            .form(form);
        self.send(request).await
    }

    async fn sign_in(&mut self) {
        let code = self.door.codes.fresh(Opens::Page, crate::now()).unwrap();
        let path = format!("/admin/in/{code}");
        let said = self.post(&path, &[]).await;
        said.goes_to("/admin");
        assert!(said.cookie.contains("HttpOnly; SameSite=Lax"));
        self.cookie = said.cookie.split(';').next().unwrap().to_owned();
    }

    // The history is written behind what happens.
    async fn eventually(&self, path: &str, words: &str) {
        for _ in 0..500 {
            if self.get(path).await.body.contains(words) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.get(path).await.has(words);
    }

    async fn eventually_goes_to(&self, path: &str, to: &str) {
        for _ in 0..500 {
            if self.get(path).await.to == to {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.get(path).await.goes_to(to);
    }

    async fn asks_with(&self, key: &str) -> u16 {
        let request = self
            .http
            .post(format!("{}/v1/messages", self.at))
            .header("x-api-key", key)
            .header("x-claude-code-session-id", "s")
            .json(&json!({ "model": "claude-opus-5-6", "max_tokens": 1,
                "messages": [{ "role": "user", "content": "hi" }] }));
        self.send(request).await.status
    }

    fn line(&self) -> String {
        let code = self
            .door
            .codes
            .fresh(Opens::Computer, crate::now())
            .unwrap();
        format!("/join/{code}")
    }

    // What `curl | sh` does, with a home that only exists here and programs that stand in.
    async fn paste(&self, shell: &'static str, path: &str, env: &[(&str, &str)]) -> (bool, String) {
        let script = self.get(path).await.body;
        let home = self.folder.join("home");
        let programs = self.folder.join("programs");
        let mut command = Command::new(shell);
        command
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", programs.display()))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        tokio::task::spawn_blocking(move || {
            let mut child = command.spawn().unwrap();
            let mut stdin = child.stdin.take().unwrap();
            std::io::Write::write_all(&mut stdin, script.as_bytes()).unwrap();
            drop(stdin);
            let done = child.wait_with_output().unwrap();
            let said = [done.stdout, done.stderr].concat();
            (done.status.success(), String::from_utf8(said).unwrap())
        })
        .await
        .unwrap()
    }

    fn stand_in(&self, name: &str, script: &str) {
        let programs = self.folder.join("programs");
        std::fs::create_dir_all(&programs).unwrap();
        let path = programs.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        let may_run = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(path, may_run).unwrap();
    }

    fn stand_ins(&self) {
        self.stand_in(
            "claude",
            r#"file=${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json
at=$(sed -n 's/.*"ANTHROPIC_BASE_URL": *"\([^"]*\)".*/\1/p' "$file")
key=$(sed -n 's/.*"ANTHROPIC_AUTH_TOKEN": *"\([^"]*\)".*/\1/p' "$file")
curl -sSf -o /dev/null -A claude-cli/2 -H "Authorization: Bearer $key" \
  -H 'x-claude-code-session-id: s1' -H 'content-type: application/json' \
  -d '{"model":"claude-opus-5-6","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}' \
  "$at/v1/messages""#,
        );
        self.stand_in(
            "codex",
            r#"file=${CODEX_HOME:-$HOME/.codex}/config.toml
at=$(sed -n 's/^base_url = "\(.*\)"/\1/p' "$file")
key=$(sed -n 's/^experimental_bearer_token = "\(.*\)"/\1/p' "$file")
curl -sSf -o /dev/null -A codex_exec/1 -H "Authorization: Bearer $key" \
  -H 'session-id: s2' -H 'content-type: application/json' \
  -d '{"model":"gpt-6.1-sol","stream":true,"input":[{"role":"user","content":"hi"}]}' \
  "$at/responses""#,
        );
    }
}

#[tokio::test]
async fn joining_says_what_is_half_done_and_what_must_not_be_published() {
    let lab = Lab::new("half").await;
    let home = lab.folder.join("home");
    let codex = home.join(".codex/config.toml");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::os::unix::fs::symlink("/dev/null/nowhere", &codex).unwrap();
    let (ran, said) = lab.paste("sh", &lab.line(), &[]).await;
    assert!(!ran);
    assert!(
        said.contains("Claude Code is set up, Codex is not."),
        "{said}"
    );
    std::fs::remove_file(&codex).unwrap();

    let git = |words: &[&str]| {
        let ran = Command::new("git").current_dir(&home).args(words).status();
        assert!(ran.unwrap().success());
    };
    git(&["init", "-q"]);
    git(&["add", ".claude/settings.json"]);
    let (ran, said) = lab.paste("sh", &lab.line(), &[]).await;
    assert!(ran, "{said}");
    assert!(
        said.contains(".claude/settings.json is kept in git"),
        "{said}"
    );
    assert!(!said.contains("config.toml is kept in git"), "{said}");
}

#[tokio::test]
async fn an_offered_name_that_was_taken_meanwhile_does_not_matter() {
    let mut lab = Lab::new("offered").await;
    lab.sign_in().await;
    let form = |token, name, offered| [("token", token), ("name", name), ("offered", offered)];
    let first = form("sk-ant-oat01-AAA", "A", "A");
    let second = form("sk-ant-oat01-BBB", "A", "A");
    lab.post("/admin/add/claude", &first).await;
    lab.post("/admin/add/claude", &second)
        .await
        .goes_to("/admin/added/2");
    lab.get("/admin").await.has("Claude <b>B</b>");
    let chosen = form("sk-ant-oat01-CCC", "A", "C");
    lab.post("/admin/add/claude", &chosen)
        .await
        .has("Another account already has that name.")
        .has("name=\"offered\" value=\"\"");
}

#[tokio::test]
async fn a_key_cannot_move_the_owners_link_to_another_server() {
    let mut lab = Lab::new("host").await;
    lab.sign_in().await;
    let book = lab.door.book();
    book.add_computer("script", Role::Program, "og_known", None)
        .unwrap();
    let ask = |headers: &[(&str, &str)]| {
        let request = lab.http.post(format!("{}/v1/messages", lab.at));
        let request = headers.iter().fold(request, |request, (name, value)| {
            request.header(*name, *value)
        });
        lab.send(request.body("{}"))
    };
    let said = ask(&[("x-api-key", "og_known"), ("host", "evil.example")]).await;
    assert_ne!(said.status, 401);
    assert_eq!(lab.door.book().view().address, None);
    // Claude Code sends both when its shell has a key of Anthropic.
    let both = [
        ("x-api-key", "sk-ant-api-1"),
        ("authorization", "Bearer og_known"),
    ];
    assert_ne!(ask(&both).await.status, 401);
}

#[tokio::test]
async fn a_stranger_is_refused_before_the_question_is_read() {
    let lab = Lab::new("unread").await;
    let address = lab.at.trim_start_matches("http://");
    let mut line = tokio::net::TcpStream::connect(address).await.unwrap();
    let head = "POST /v1/messages HTTP/1.1\r\nhost: a\r\ncontent-length: 60000000\r\n\r\n";
    line.write_all(head.as_bytes()).await.unwrap();
    let mut answer = [0; 12];
    let read = line.read_exact(&mut answer);
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&answer, b"HTTP/1.1 401");
}

#[tokio::test]
async fn a_stranger_gets_nothing_and_a_link_works_once() {
    let mut lab = Lab::new("stranger").await;
    lab.get("/admin")
        .await
        .has("This page opens with a link from your server.");
    assert_eq!(lab.get("/admin/computers").await.status, 401);
    let nowhere = lab.get("/admin/nowhere").await;
    assert_eq!(nowhere.status, 404);
    nowhere.has("There is no such page.");
    lab.get("/v1/chat/completions").await.has("/v1/responses");
    let code = lab.door.codes.fresh(Opens::Page, crate::now()).unwrap();
    let path = format!("/admin/in/{code}");
    for _preview in 0..2 {
        assert_eq!(lab.get(&path).await.status, 200);
    }
    let foreign = lab
        .http
        .post(format!("{}{path}", lab.at))
        .header("origin", "http://evil.example");
    assert_eq!(lab.send(foreign).await.status, 403);
    let first = lab.post(&path, &[]).await;
    first.goes_to("/admin");
    let spent = lab.post(&path, &[]).await;
    assert_eq!(spent.status, 401);
    spent
        .has("That link no longer works.")
        .has("Without Docker the command is");

    lab.cookie = first.cookie.split(';').next().unwrap().to_owned();
    let again = lab.door.codes.fresh(Opens::Page, crate::now()).unwrap();
    let said = lab.post(&format!("/admin/in/{again}"), &[]).await;
    said.goes_to("/admin");
    assert_eq!(said.cookie, "");
    assert!(!lab.door.codes.is_open(&again, Opens::Page, crate::now()));
    assert_eq!(lab.door.book().view().computers.len(), 1);

    let page_key = lab.cookie.split_once('=').unwrap().1.to_owned();
    assert_eq!(lab.asks_with(&page_key).await, 401);
    let without_origin = lab
        .http
        .post(format!("{}/admin/computers/phone", lab.at))
        .header("cookie", &lab.cookie);
    assert_eq!(lab.send(without_origin).await.status, 403);

    let computer = session::new_key().unwrap();
    lab.door
        .book()
        .add_computer("laptop", Role::Computer, &computer, None)
        .unwrap();
    lab.cookie = format!("opengateway={computer}");
    assert_eq!(lab.get("/admin").await.status, 401);
}

#[tokio::test]
async fn accounts_are_added_renamed_paused_and_removed() {
    let mut lab = Lab::new("accounts").await;
    lab.sign_in().await;
    lab.get("/admin")
        .await
        .has("Nothing can answer yet.")
        .has("Add your first plan.")
        .has("href=\"/admin/add/claude\"");

    let token = [("token", "Your token:\nsk-ant-oat01-\nAAA\n"), ("name", "")];
    lab.post("/admin/add/claude", &token)
        .await
        .goes_to("/admin/added/1");
    lab.get("/admin/added/1")
        .await
        .has("Claude&nbsp;<b>A</b> is added. It takes part from the next request.")
        .has("<button>Done</button>");
    lab.post(
        "/admin/account/1/rename",
        &[("name", "my plan"), ("from", "added")],
    )
    .await
    .goes_to("/admin/added/1?wrong=form");
    lab.get("/admin/added/1?wrong=form")
        .await
        .has("A name is one word of up to 12 letters, digits, dots or dashes.")
        .has("aria-invalid=\"true\" aria-describedby=\"wrong\"");
    lab.post(
        "/admin/account/1/rename",
        &[("name", "A"), ("from", "added")],
    )
    .await
    .goes_to("/admin");
    lab.post("/admin/add/claude", &token)
        .await
        .goes_to("/admin/added/1?again=1");
    lab.get("/admin/added/1?again=1")
        .await
        .has("That was Claude&nbsp;<b>A</b> again. It has the new sign-in now.");
    lab.post("/admin/add/claude", &[("token", "hello")])
        .await
        .has("That holds no sign-in.");
    lab.post("/admin/add/claude", &[("token", "sk-ant-oat01-bad")])
        .await
        .has("Anthropic refused it: 401 invalid x-api-key")
        .has("sk-ant-oat01-bad</textarea><p class=\"error\"")
        .has("<details class=\"named\">");
    let misnamed = [("token", "sk-ant-oat01-BBB"), ("name", "my plan")];
    lab.post("/admin/add/claude", &misnamed)
        .await
        .has("<details class=\"named\" open>")
        .has("aria-label=\"Name\" aria-invalid=\"true\"");

    let asked = lab.get("/admin/add/chatgpt").await;
    assert_eq!(asked.status, 303);
    let waiting = asked.to;
    lab.get(&waiting).await.has("data-copy=\"ABCD-EFGH\"");
    lab.vendor.is_approved.store(true, Ordering::SeqCst);
    // Nobody looks at the page that waits.
    lab.eventually("/admin", "ChatGPT&nbsp;<b>B</b>").await;
    lab.eventually_goes_to(&waiting, "/admin/added/2").await;

    lab.post("/admin/add/anthropic", &[("key", "sk-paid"), ("name", "")])
        .await
        .goes_to("/admin/added/3");
    let address = format!("{}/other", lab.vendor_at);
    let other = [
        ("vendor", "address"),
        ("address", address.as_str()),
        ("key", "k"),
        ("model", ""),
        ("model", "glm-9"),
    ];
    lab.post("/admin/add/other", &other)
        .await
        .goes_to("/admin/added/4");
    let dead = [
        ("vendor", "address"),
        ("address", "http://127.0.0.1:1"),
        ("key", "kept-key"),
        ("model", "glm-9"),
    ];
    lab.post("/admin/add/other", &dead)
        .await
        .has("127.0.0.1 cannot be reached. Try again.")
        .has("value=\"kept-key\"")
        .has("value=\"http://127.0.0.1:1\"");

    lab.get("/admin")
        .await
        .has(
            "Claude&nbsp;<b>A</b>, ChatGPT&nbsp;<b>B</b>, Anthropic key&nbsp;<b>P</b> and \
             127.0.0.1&nbsp;<b>C</b> can answer.",
        )
        .has("steps in with glm-9")
        .has("Paid, only when no plan can answer")
        .has("/join/");

    lab.post("/admin/account/1/rename", &[("name", "work")])
        .await
        .goes_to("/admin#a1");
    lab.post("/admin/account/2/rename", &[("name", "Work")])
        .await
        .goes_to("/admin?open=2&do=rename&wrong=taken#name2");
    lab.get("/admin?open=2&do=rename&wrong=taken")
        .await
        .has("Another account already has that name.");
    lab.post("/admin/account/2/pause", &[])
        .await
        .goes_to("/admin#a2");
    lab.get("/admin").await.has("Paused").has("Resume");
    lab.post("/admin/account/2/resume", &[])
        .await
        .goes_to("/admin#a2");
    lab.get("/admin?open=4")
        .await
        .has("href=\"/admin?open=4&amp;do=remove#a4\"")
        .has("New key");
    lab.get("/admin/signin/3")
        .await
        .has("data-busy=\"Asking Anthropic…\">Use this key</button>");
    lab.get("/admin?open=1&do=remove")
        .await
        .has("This does not end the sign-in at Anthropic. Do that in your Claude account.");
    lab.post("/admin/account/1/remove", &[])
        .await
        .goes_to("/admin?removed=Claude+work");
    lab.get("/admin?removed=Claude+work")
        .await
        .has("Claude work is removed.");
    lab.eventually("/admin/history", "Claude&nbsp;<b>work</b> was removed.")
        .await;
    lab.get("/admin/history?q=paused")
        .await
        .has("1 match for “paused”.");
    lab.get("/admin/add/nothing")
        .await
        .has("There is no such page.");
}

#[tokio::test]
async fn the_pasted_line_sets_both_agents_up_and_shutting_out_ends_it() {
    let mut lab = Lab::new("join").await;
    lab.sign_in().await;
    lab.post("/admin/add/claude", &[("token", "sk-ant-oat01-AAA")])
        .await
        .goes_to("/admin/added/1");
    let asked = lab.get("/admin/add/chatgpt").await;
    lab.vendor.is_approved.store(true, Ordering::SeqCst);
    lab.eventually_goes_to(&asked.to, "/admin/added/2").await;
    lab.stand_ins();

    let home = lab.folder.join("home");
    let claude = home.join(".claude/settings.json");
    let codex = home.join(".codex/config.toml");
    let dotfile = home.join("dotfiles/claude.json");
    for folder in [".claude", ".codex", "dotfiles"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    std::fs::write(&dotfile, "{\n  \"model\": \"opus\"\n}\n").unwrap();
    std::os::unix::fs::symlink("../dotfiles/claude.json", &claude).unwrap();

    std::fs::write(&codex, "model = [\n").unwrap();
    let line = lab.line();
    let (ran, said) = lab.paste("sh", &line, &[]).await;
    assert!(!ran);
    assert!(
        said.contains("Codex's config.toml is not valid TOML"),
        "{said}"
    );
    assert!(said.contains("Nothing was changed."));
    assert_eq!(
        std::fs::read_to_string(&dotfile).unwrap(),
        "{\n  \"model\": \"opus\"\n}\n"
    );
    assert!(
        !home
            .join("dotfiles/claude.json.before-opengateway")
            .exists()
    );

    std::fs::write(&codex, "# mine\n").unwrap();
    let (ran, said) = lab.paste("sh", &line, &[]).await;
    assert!(ran, "{said}");
    assert!(said.contains("This computer is \""), "{said}");
    assert!(
        said.contains("Claude Code: Claude A answered. Codex: ChatGPT B answered."),
        "{said}"
    );
    assert!(said.contains("in files that end in .before-opengateway"));
    assert!(claude.symlink_metadata().unwrap().is_symlink());
    let merged = std::fs::read_to_string(&dotfile).unwrap();
    assert!(
        merged.starts_with("{\n  \"model\": \"opus\",\n  \"env\": {"),
        "{merged}"
    );
    let kept = home.join("dotfiles/claude.json.before-opengateway");
    assert_eq!(
        std::fs::read_to_string(&kept).unwrap(),
        "{\n  \"model\": \"opus\"\n}\n"
    );
    for file in [&dotfile, &codex, &kept] {
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(file).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600, "{}", file.display());
    }

    let (ran, said) = lab.paste("sh", &line, &[]).await;
    assert!(!ran);
    assert!(said.contains("This line no longer works."), "{said}");
    assert_eq!(lab.get("/join/done").await.status, 401);

    let shell = if std::path::Path::new("/bin/dash").exists() {
        "dash"
    } else {
        "sh"
    };
    std::fs::remove_file(lab.folder.join("programs/codex")).unwrap();
    let elsewhere = lab.folder.join("elsewhere");
    let env = [
        ("CLAUDE_CONFIG_DIR", elsewhere.to_str().unwrap()),
        ("CODEX_HOME", elsewhere.to_str().unwrap()),
    ];
    let (ran, said) = lab.paste(shell, &lab.line(), &env).await;
    assert!(ran, "{said}");
    assert!(
        said.contains("Another computer is already called"),
        "{said}"
    );
    assert!(
        said.contains("Codex: not installed, set up for when it is."),
        "{said}"
    );
    assert!(!said.contains("before-opengateway"), "{said}");
    assert!(elsewhere.join("config.toml").exists());

    let key_in = |file: &std::path::Path| {
        let text = std::fs::read_to_string(file).unwrap();
        let (_, rest) = text.split_once("\"ANTHROPIC_AUTH_TOKEN\": \"").unwrap();
        rest.split_once('"').unwrap().0.to_owned()
    };
    let old = key_in(&dotfile);
    let (ran, said) = lab.paste("sh", &lab.line(), &[]).await;
    assert!(ran);
    assert!(!said.contains("already called"), "{said}");
    assert_eq!(lab.asks_with(&old).await, 401);
    assert_eq!(
        std::fs::read_to_string(&kept).unwrap(),
        "{\n  \"model\": \"opus\"\n}\n"
    );

    let key = &key_in(&dotfile);
    assert_eq!(lab.asks_with(key).await, 200);
    let bare = lab
        .http
        .get(format!("{}/join/done", lab.at))
        .bearer_auth(key);
    let said = lab.send(bare).await;
    assert_eq!(said.status, 200);
    said.has("This computer is \"").has("Restart agents");
    let first = lab.door.book().view().computers;
    let first = first.iter().find(|c| c.role == Role::Computer).unwrap();
    lab.get("/admin/computers")
        .await
        .has(&format!("Shut out {}?", first.name));
    for computer in lab.door.book().view().computers {
        if computer.role == Role::Computer {
            let id = computer.id.to_string();
            let said = lab.post("/admin/computers/shut", &[("id", &id)]).await;
            assert!(said.to.starts_with("/admin/computers?gone="), "{}", said.to);
        }
    }
    assert_eq!(lab.asks_with(key).await, 401);
    lab.get("/admin/history?view=answers")
        .await
        .has("ChatGPT&nbsp;<b>B</b>");
    lab.eventually("/admin/history", "was shut out.").await;
}

#[tokio::test]
async fn other_programs_get_a_key_and_a_phone_a_code() {
    let mut lab = Lab::new("keys").await;
    lab.sign_in().await;
    let made = lab
        .post("/admin/computers/key", &[("name", "opencode")])
        .await;
    let key = made
        .has("opencode has a key.")
        .body
        .split("<code>og_")
        .nth(1)
        .unwrap();
    let key = format!("og_{}", key.split('<').next().unwrap());
    assert_eq!(lab.door.book().whose_key(&key).unwrap().role, Role::Program);
    lab.get("/admin/computers")
        .await
        .has("This browser")
        .has("You are using it now. To come back you need a new link from the server.");
    let shown = lab.post("/admin/computers/phone", &[]).await;
    lab.get(&shown.to).await.has("<svg class=\"qr\"");
}

#[tokio::test]
async fn a_program_is_named_whole_when_it_is_shut_out() {
    let mut lab = Lab::new("shut-named").await;
    lab.sign_in().await;
    lab.post("/admin/computers/key", &[("name", "R&D #2")])
        .await
        .has("has a key.");
    let computers = lab.door.book().view().computers;
    let program = computers.iter().find(|c| c.role == Role::Program).unwrap();
    let id = program.id.to_string();
    let said = lab.post("/admin/computers/shut", &[("id", &id)]).await;
    lab.get(&said.to).await.has("R&amp;D #2 is shut out.");
}

#[tokio::test]
async fn the_commands_ask_the_running_server() {
    let lab = Lab::new("terminal").await;
    let data = lab.folder.join("data");
    let listening = terminal::listen(Arc::clone(&lab.door), &data).unwrap();
    let mode = std::fs::metadata(data.join("socket"))
        .unwrap()
        .permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );
    let ask = |words: &'static [&'static str]| {
        let data = data.clone();
        tokio::task::spawn_blocking(move || terminal::ask(&data, words).unwrap())
    };
    let home = ask(&[]).await.unwrap();
    assert!(
        home.starts_with("Nothing can answer yet.\nAdd your first plan.\n"),
        "{home}"
    );
    assert!(
        home.contains("/admin/in/") && home.contains("behind this server's address"),
        "{home}"
    );
    let log = ask(&["log"]).await.unwrap();
    assert_eq!(log, "Nothing has happened yet.\n");
    listening.abort();
    let gone = lab.folder.join("nowhere");
    let error = terminal::ask(&gone, &[]).unwrap_err().to_string();
    assert!(error.contains("opengateway serve"), "{error}");
}

#[tokio::test]
async fn a_search_that_finds_more_than_it_shows_says_so() {
    let mut lab = Lab::new("search").await;
    lab.sign_in().await;
    for _ in 0..101 {
        let failure = crate::book::Failure {
            computer: "laptop".to_owned(),
            program: "Claude Code".to_owned(),
            model: format!("model-{}", crate::now()),
            account: "Claude A".to_owned(),
            status: 400,
            words: "no".to_owned(),
            conversation: None,
        };
        lab.door
            .book()
            .happened(crate::book::Event::BrokeOff(failure));
    }
    lab.eventually(
        "/admin/history?q=laptop",
        "The newest 100 matches for \u{201c}laptop\u{201d}.",
    )
    .await;
}

#[tokio::test]
async fn links_lead_to_where_the_owner_said_or_was() {
    let lab = Lab::new("address").await;
    let door = |public: Option<&str>, listen| {
        Door::new(
            Arc::clone(&lab.door.relay),
            public.map(str::to_owned),
            listen,
        )
    };
    let said = door(Some("https://og.example/"), "10.0.0.1:8787");
    let unsaid = door(None, "10.0.0.1:8787");
    assert_eq!(door(None, "0.0.0.0:8787").address(), None);
    assert_eq!(unsaid.address().unwrap(), "http://10.0.0.1:8787");

    let host = |host: &str| {
        let mut headers = HeaderMap::new();
        headers.insert("host", host.parse().unwrap());
        headers
    };
    unsaid.is_reached(&host("127.0.0.1:8787")).unwrap();
    assert_eq!(unsaid.address().unwrap(), "http://10.0.0.1:8787");
    unsaid.is_reached(&host("gate:8787")).unwrap();
    assert_eq!(unsaid.address().unwrap(), "http://gate:8787");
    assert_eq!(said.address().unwrap(), "https://og.example");

    assert_eq!(said.address_for(&host("gate:8787")), "http://gate:8787");
    assert_eq!(said.address_for(&host("localhost")), "https://og.example");
    assert_eq!(unsaid.address_for(&host("localhost")), "http://localhost");
}

#[tokio::test]
async fn every_door_an_agent_knocks_at_answers_in_its_own_way() {
    let mut lab = Lab::new("doors").await;
    lab.sign_in().await;
    lab.post("/admin/add/claude", &[("token", "sk-ant-oat01-AAA")])
        .await
        .goes_to("/admin/added/1");
    lab.door
        .book()
        .add_computer("laptop", Role::Computer, "og_known", None)
        .unwrap();
    for path in ["/healthz", "/api/hello"] {
        assert_eq!(lab.get(path).await.status, 200, "{path}");
    }
    let ask = |path: &str, key: &str, words: &str| {
        let request = lab
            .http
            .post(format!("{}{path}", lab.at))
            .bearer_auth(key)
            .header("x-claude-code-session-id", "s")
            .json(&json!({ "model": "claude-opus-5-6", "max_tokens": 1,
                "messages": [{ "role": "user", "content": words }] }));
        lab.send(request)
    };
    ask("/v1/messages/count_tokens", "og_known", "hi")
        .await
        .has("{\"input_tokens\":");
    // Longer than what the web framework takes when nobody says otherwise.
    let long = "word ".repeat(600_000);
    let said = ask("/v1/messages", "og_known", &long).await;
    assert_eq!(said.status, 200, "{}", said.body);
    ask("/v1/messages", "og_unknown", "hi")
        .await
        .has("\"type\":\"authentication_error\"");
    ask("/v1/responses", "og_unknown", "hi")
        .await
        .has("\"code\":\"invalid_api_key\"");
}

#[tokio::test]
async fn settings_copied_from_another_computer_make_a_new_one() {
    let lab = Lab::new("copied").await;
    let book = lab.door.book();
    book.add_computer("laptop", Role::Computer, "og_known", None)
        .unwrap();
    let join = async |name| {
        let form = [("name", name), ("zone", "Asia/Seoul"), ("old", "og_known")];
        let said = lab.post(&lab.line(), &form).await;
        assert_eq!(said.status, 200, "{}", said.body);
        book.whose_key(&said.body).unwrap()
    };
    assert_eq!(join("desktop").await.name, "desktop");
    assert!(book.whose_key("og_known").is_some());
    let again = join("laptop").await;
    assert_eq!(again.name, "laptop");
    assert_eq!(again.zone.as_deref(), Some("Asia/Seoul"));
    assert!(book.whose_key("og_known").is_none());
}
