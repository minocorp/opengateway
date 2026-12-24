use std::collections::HashMap;
use std::io::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Response, StatusCode, Uri, header};
use proto::Api;
use proto::error::{ErrorBody, ErrorKind};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;

use crate::decide::{
    Account, Billing, Choice, Failed, Out, Question, Rules, Trouble, Vendor, Why, answered, decide,
    probed, record,
};
use crate::relay::{Answer, Frames};
use crate::store::{Conversation, Conversations, Credentials, Lasting, Login};
use crate::vendor::{self, Renewal, Verdict};
use crate::{alive, translate, unseal};

const RENEW_BEFORE: i64 = 300_000;
// Claude Code gives up on a silent connection after 300 s and proxies cut far earlier, so a
// streaming answer is opened after this long and kept alive. A request that did not ask for a
// stream cannot be, and must end before the proxy does.
const HELD_SILENT: Duration = Duration::from_secs(50);
const HELD_WITHOUT_STREAM: i64 = 90_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sealing {
    Position,
    Mark,
    Neither,
}

#[derive(Debug)]
pub(crate) struct Silence {
    pub(crate) anthropic: Duration,
    pub(crate) openai: Duration,
}

#[derive(Debug)]
pub(crate) struct App {
    pub(crate) credentials: Credentials,
    pub(crate) conversations: Conversations,
    pub(crate) keys: (String, String),
    pub(crate) http: reqwest::Client,
    pub(crate) rules: Rules,
    pub(crate) silence: Silence,
    pub(crate) outs: Mutex<Vec<Out>>,
    pub(crate) usage: Mutex<Vec<vendor::Usage>>,
    pub(crate) stand_ins: Mutex<HashMap<usize, String>>,
    pub(crate) lasting: Lasting,
    pub(crate) sealing: Sealing,
    pub(crate) renewals: Vec<Arc<tokio::sync::Mutex<()>>>,
    pub(crate) changed: Notify,
    pub(crate) draining: watch::Receiver<bool>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn note(line: std::fmt::Arguments<'_>) {
    // A log line that cannot be written is not worth failing a request.
    drop(writeln!(std::io::stderr(), "{} {line}", now()));
}

struct Ask {
    api: Api,
    headers: HeaderMap,
    rest: &'static str,
    query: String,
    body: Bytes,
    model: String,
    stream: bool,
    claude_code: bool,
    conversation: Option<String>,
    tokens: u64,
}

// Screenshots travel as base64, which is far longer than what a model counts for them.
fn estimate(body: &[u8]) -> u64 {
    let rough = body.len() as u64 / 4;
    if rough < 150_000 {
        return rough;
    }
    let mut text = 0u64;
    let mut pictures = 0u64;
    for run in body.split(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))) {
        if run.len() > 4096 {
            pictures += 1;
        } else {
            text += run.len() as u64 + 1;
        }
    }
    text / 4 + pictures * 1_600
}

fn json_response(status: u16, body: Bytes) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

fn failure(api: Api, status: u16, kind: ErrorKind, message: impl Into<String>) -> Response<Body> {
    let mut response = json_response(status, ErrorBody::new(status, kind, message).json(api));
    response
        .headers_mut()
        .insert("x-should-retry", header::HeaderValue::from_static("false"));
    response
}

fn retry_soon(api: Api, status: u16, message: &str) -> Response<Body> {
    let mut response = json_response(
        status,
        ErrorBody::new(status, ErrorKind::Overloaded, message).json(api),
    );
    response
        .headers_mut()
        .insert("retry-after", header::HeaderValue::from_static("5"));
    response
}

fn clock(at: i64, now: i64) -> String {
    let time = jiff::Timestamp::from_millisecond(at).map_or_else(
        |_| String::new(),
        |t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%H:%M %Z")
                .to_string()
        },
    );
    let minutes = ((at - now).max(0) + 59_999) / 60_000;
    let span = match minutes {
        1 => "1 minute".to_owned(),
        2..120 => format!("{minutes} minutes"),
        120..2880 => format!("{} hours", minutes / 60),
        _ => format!("{} days", minutes / 1440),
    };
    format!("{time} (in {span})")
}

impl App {
    fn accounts(&self, logins: &[Login]) -> Vec<Account> {
        let usage = locked(&self.usage);
        logins
            .iter()
            .enumerate()
            .map(|(index, login)| {
                let seen = usage.get(index).copied().unwrap_or_default();
                Account {
                    name: login.name.clone(),
                    vendor: login.vendor,
                    billing: if login.plan {
                        Billing::Plan
                    } else {
                        Billing::Key
                    },
                    week_ends: seen.week_ends,
                    extra_until: seen.extra_until,
                }
            })
            .collect()
    }

    fn record(&self, index: usize, model: &str, trouble: Trouble, sent_at: i64) {
        let call = Failed {
            account: index,
            model,
            sent_at,
        };
        let mut outs = locked(&self.outs);
        record(&mut outs, &call, trouble, &self.rules, now());
        self.keep(&outs);
    }

    fn answered(&self, index: usize, model: &str, sent_at: i64) {
        let mut outs = locked(&self.outs);
        answered(&mut outs, index, model, sent_at);
        self.keep(&outs);
        self.changed.notify_waiters();
    }

    fn keep(&self, outs: &[Out]) {
        if let Err(error) = self.lasting.write(outs, &self.credentials.logins()) {
            note(format_args!("cannot save what is out: {error}"));
        }
    }

    fn saw(&self, index: usize, seen: vendor::Usage) {
        if let Some(slot) = locked(&self.usage).get_mut(index) {
            slot.week_ends = seen.week_ends.or(slot.week_ends);
            slot.extra_until = seen.extra_until;
        }
    }

    // One renewal for everybody, on disk before the new token is used. It runs as a task of its
    // own, so that a client that hangs up cannot lose a token the vendor has already replaced.
    async fn renew(self: &Arc<Self>, index: usize, stale: &str) -> Result<(), Trouble> {
        let Some(lock) = self.renewals.get(index) else {
            return Err(Trouble::SignIn);
        };
        let guard = Arc::clone(lock).lock_owned().await;
        let Some(login) = self.credentials.login(index) else {
            return Err(Trouble::SignIn);
        };
        if login.token != stale {
            return Ok(());
        }
        let app = Arc::clone(self);
        let task = tokio::spawn(async move {
            let outcome = match vendor::renew(&app.http, &login, now()).await {
                Renewal::Done(fresh) => app.credentials.renewed(index, fresh).map_err(|error| {
                    note(format_args!("cannot save the sign-in: {error}"));
                    Trouble::Outage
                }),
                Renewal::Refused => Err(Trouble::SignIn),
                Renewal::Failed => Err(Trouble::Outage),
            };
            drop(guard);
            outcome
        });
        task.await.unwrap_or(Err(Trouble::Outage))
    }

    // The client gets the vendor's words at once; what the account may lack must not hold the
    // conversation for ever.
    fn refused(&self, ask: &Ask, account: &str, sealed_from: usize) {
        if let Some(id) = &ask.conversation {
            let kept = self.conversations.put(
                id,
                Conversation {
                    account: account.to_owned(),
                    sealed_from,
                    used: now(),
                    refused: true,
                },
            );
            if let Err(error) = kept {
                note(format_args!("cannot save the conversation: {error}"));
            }
        }
    }

    async fn stand_in(&self, index: usize, login: &Login) -> Option<String> {
        let listed =
            login.vendor == Vendor::OpenAi || (login.vendor == Vendor::Anthropic && !login.plan);
        if !listed && login.model.is_some() {
            return login.model.clone();
        }
        let known = locked(&self.stand_ins).get(&index).cloned();
        if known.is_some() {
            return known;
        }
        let first = vendor::first_model(&self.http, login).await?;
        locked(&self.stand_ins).insert(index, first.clone());
        Some(first)
    }
}

enum Attempt {
    Answered(Response<Body>),
    Failed(Verdict, i64, Option<Response<Body>>),
    Cannot(String),
}

struct Sent<'a> {
    index: usize,
    login: &'a Login,
    sealed_from: usize,
}

fn words(
    client: Api,
    translated: bool,
    status: u16,
    headers: &HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if !translated {
        let mut response = json_response(status, body);
        for name in ["request-id", "x-request-id", "x-should-retry"] {
            if let Some(value) = headers.get(name) {
                response.headers_mut().insert(name, value.clone());
            }
        }
        return response;
    }
    let message = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.pointer("/error/message")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(&body).chars().take(300).collect());
    failure(client, status, ErrorKind::InvalidRequest, message)
}

#[expect(clippy::too_many_lines, reason = "one call, from request to answer")]
async fn attempt(app: &Arc<App>, ask: &Ask, sent: Sent<'_>) -> Attempt {
    let Sent {
        index,
        login,
        sealed_from,
    } = sent;
    let asked = Vendor::of(&ask.model);
    let upstream = vendor::speaks(login.vendor);
    let translated = !(login.vendor == asked && upstream == ask.api);
    let stripped = unseal::without_sealed(ask.api, &ask.body, sealed_from).map(Bytes::from);
    let body = stripped.as_ref().unwrap_or(&ask.body);

    let model = if login.vendor == asked {
        ask.model.clone()
    } else {
        match app.stand_in(index, login).await {
            Some(model) => model,
            None => return Attempt::Cannot("no stand-in model".to_owned()),
        }
    };
    let (headers, body, rest, back, notes) = if translated {
        if !ask.rest.ends_with("messages") && !ask.rest.ends_with("responses") {
            return Attempt::Cannot("only one vendor answers this".to_owned());
        }
        let to = translate::To {
            upstream,
            model: &model,
            chatgpt: vendor::is_chatgpt(login),
            conversation: ask.conversation.as_deref(),
        };
        let made = match translate::request(ask.api, &to, body) {
            Ok(made) => made,
            Err(reason) => return Attempt::Cannot(reason),
        };
        let rest = match upstream {
            Api::Messages => "/messages",
            Api::Responses | Api::Chat => "/responses",
        };
        let notes: Vec<&str> = made.notes.iter().map(|n| n.as_str()).collect();
        (
            vendor::own_headers(login, ask.conversation.as_deref()),
            made.body,
            rest.to_owned(),
            made.back,
            notes.join("; ").replace('→', "->"),
        )
    } else {
        (
            vendor::relayed_headers(login, &ask.headers),
            body.clone(),
            format!("{}{}", ask.rest, ask.query),
            translate::Back::default(),
            String::new(),
        )
    };

    let silence = match login.vendor {
        Vendor::OpenAi => app.silence.openai,
        Vendor::Anthropic | Vendor::MiniMax => app.silence.anthropic,
    };
    let sent_at = now();
    let request = app
        .http
        .post(vendor::url(login, &rest))
        .headers(headers)
        .body(body);
    let response = match timeout(silence, request.send()).await {
        Err(_) => return Attempt::Failed(Verdict::Out(Trouble::Hung), sent_at, None),
        Ok(Err(_)) => return Attempt::Failed(Verdict::Out(Trouble::Outage), sent_at, None),
        Ok(Ok(response)) => response,
    };
    let status = response.status().as_u16();
    let upstream_headers = response.headers().clone();
    app.saw(index, vendor::usage(&upstream_headers));
    if !(200..300).contains(&status) {
        let body = timeout(silence, response.bytes())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        let verdict = vendor::refusal(status, &upstream_headers, &value, now());
        let relayed = words(ask.api, translated, status, &upstream_headers, body);
        return Attempt::Failed(verdict, sent_at, Some(relayed));
    }

    let mut client_headers = HeaderMap::new();
    if translated {
        if !notes.is_empty()
            && let Ok(value) = notes.parse()
        {
            client_headers.insert("x-opengateway-note", value);
        }
    } else {
        for (name, value) in &upstream_headers {
            if !matches!(
                name.as_str(),
                "connection" | "content-length" | "transfer-encoding" | "keep-alive"
            ) {
                client_headers.append(name, value.clone());
            }
        }
    }
    let settle = {
        let app = Arc::clone(app);
        let name = login.name.clone();
        let conversation = ask.conversation.clone();
        move || {
            if let Some(id) = conversation {
                let kept = app.conversations.put(
                    &id,
                    Conversation {
                        account: name,
                        sealed_from: match app.sealing {
                            Sealing::Position => sealed_from,
                            Sealing::Mark if sealed_from > 0 => usize::MAX,
                            Sealing::Mark | Sealing::Neither => 0,
                        },
                        used: now(),
                        refused: false,
                    },
                );
                if let Err(error) = kept {
                    note(format_args!("cannot save the conversation: {error}"));
                }
            }
        }
    };
    let ended = {
        let app = Arc::clone(app);
        let model = model.clone();
        let name = login.name.clone();
        move |verdict: Option<Verdict>| match verdict {
            None => app.answered(index, &model, sent_at),
            Some(verdict) => {
                note(format_args!(
                    "{name} {model} broke after content: {verdict:?}"
                ));
                match verdict {
                    Verdict::Out(trouble) => app.record(index, &model, trouble, sent_at),
                    Verdict::SignInRefused => {
                        app.record(index, &model, Trouble::SignIn, sent_at);
                    }
                    Verdict::Sealed | Verdict::TooLong | Verdict::Invalid => {}
                }
            }
        }
    };

    let is_stream = upstream_headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    let mut reply = if is_stream {
        let mut answer = Answer {
            frames: Frames::new(response, silence),
            client: ask.api,
            upstream,
            translation: translated.then(|| translate::Stream::new(ask.api, upstream, back)),
            response_id: String::new(),
        };
        if ask.stream {
            let (held, whole) = match answer.begin().await {
                Ok(begun) => begun,
                Err(verdict) => return Attempt::Failed(verdict, sent_at, None),
            };
            settle();
            client_headers.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("text/event-stream"),
            );
            Response::new(Body::from_stream(answer.rest(held, whole, ended)))
        } else {
            let body = match answer.collect().await {
                Ok(body) => body,
                Err(verdict) => return Attempt::Failed(verdict, sent_at, None),
            };
            settle();
            ended(None);
            json_response(200, body)
        }
    } else {
        let Ok(Ok(body)) = timeout(silence, response.bytes()).await else {
            return Attempt::Failed(Verdict::Out(Trouble::Outage), sent_at, None);
        };
        let body = if translated {
            match translate::answer(ask.api, upstream, &back, &body) {
                Ok(body) => body,
                Err(_) => return Attempt::Failed(Verdict::Out(Trouble::Outage), sent_at, None),
            }
        } else {
            body
        };
        settle();
        ended(None);
        json_response(200, body)
    };
    for (name, value) in &client_headers {
        reply.headers_mut().insert(name, value.clone());
    }
    Attempt::Answered(reply)
}

fn refuse(app: &App, ask: &Ask, logins: &[Login], back: Option<(i64, usize)>) -> Response<Body> {
    let at = now();
    let mine: Vec<Out> = locked(&app.outs)
        .iter()
        .filter(|out| out.until > at)
        .cloned()
        .collect();
    if !mine.is_empty()
        && mine
            .iter()
            .all(|out| matches!(out.why, Why::Outage | Why::Hung))
    {
        return retry_soon(ask.api, 529, "Every account is overloaded or unreachable.");
    }
    let name = |index: usize| logins.get(index).map_or("?", |l| l.name.as_str());
    let due = back.filter(|_| mine.iter().any(|out| out.why == Why::Limit));
    let message = if let Some((until, index)) = due {
        format!(
            "Every plan is used up. {} is free first, at {}. Then type continue.",
            name(index),
            clock(until, at)
        )
    } else {
        {
            let causes: Vec<String> = mine
                .iter()
                .map(|out| {
                    let cause = match out.why {
                        Why::Limit => "is at its limit",
                        Why::NoMoney => "has no money left",
                        Why::Outage | Why::Hung => "does not answer",
                        Why::SignIn => "needs a new sign-in",
                        Why::Banned => "was refused by the vendor",
                    };
                    format!("{} {cause}", name(out.account))
                })
                .collect();
            if causes.is_empty() {
                format!("No account serves {} for this program.", ask.model)
            } else {
                format!("No account can answer: {}.", causes.join(", "))
            }
        }
    };
    let mut body = ErrorBody::new(429, ErrorKind::UsageLimit, message);
    body.resets_at = due.and_then(|(until, _)| u64::try_from((until + 999) / 1000).ok());
    let mut response = json_response(429, body.json(ask.api));
    response
        .headers_mut()
        .insert("x-should-retry", header::HeaderValue::from_static("false"));
    response
}

async fn answer(app: &Arc<App>, ask: Ask) -> Response<Body> {
    let asked_at = now();
    let mut excluded: Vec<usize> = Vec::new();
    let mut renewed: Vec<usize> = Vec::new();
    let mut unsealed: Vec<usize> = Vec::new();
    let mut again: Option<usize> = None;
    let mut last_words: Option<Response<Body>> = None;
    let patience = if ask.stream {
        app.rules.wait_limit
    } else {
        app.rules.wait_limit.min(HELD_WITHOUT_STREAM)
    };
    let history = unseal::len(ask.api, &ask.body);
    let mut draining = app.draining.clone();
    loop {
        let logins = app.credentials.logins();
        let conversation = ask
            .conversation
            .as_deref()
            .and_then(|id| app.conversations.get(id));
        let index = if let Some(index) = again.take() {
            index
        } else {
            let accounts = app.accounts(&logins);
            let question = Question {
                model: &ask.model,
                claude_code: ask.claude_code,
                tokens: ask.tokens,
                asked_at,
                patience_until: asked_at + patience,
                excluded: &excluded,
                last: conversation.as_ref().map(|c| c.account.as_str()),
                refused: conversation
                    .as_ref()
                    .filter(|c| c.refused)
                    .map(|c| c.account.as_str()),
            };
            let changed = app.changed.notified();
            let choice = {
                let mut outs = locked(&app.outs);
                let choice = decide(&question, &accounts, &outs, &app.rules, now());
                if let Choice::Send {
                    account,
                    probe: true,
                } = choice
                {
                    probed(&mut outs, account, now());
                }
                choice
            };
            match choice {
                Choice::Send { account, probe } => {
                    if probe {
                        note(format_args!("probe account {account}"));
                    }
                    account
                }
                Choice::Wait(until) => {
                    let pause = u64::try_from(until - now()).unwrap_or(0).max(50);
                    note(format_args!("holding {} for {pause} ms", ask.model));
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(pause)) => {}
                        () = changed => {}
                        _ = draining.wait_for(|d| *d) => {
                            return retry_soon(ask.api, 503, "OpenGateway is restarting.");
                        }
                    }
                    continue;
                }
                Choice::Refuse(back) => {
                    note(format_args!("refuse {}", ask.model));
                    return last_words.unwrap_or_else(|| refuse(app, &ask, &logins, back));
                }
            }
        };
        let Some(login) = logins.get(index) else {
            return failure(ask.api, 403, ErrorKind::Permission, "No such account.");
        };
        if login
            .expires_at
            .is_some_and(|at| at <= now() + RENEW_BEFORE)
            && login.refresh.is_some()
        {
            match app.renew(index, &login.token).await {
                Ok(()) => {}
                Err(trouble) => {
                    note(format_args!("{} renewal: {trouble:?}", login.name));
                    app.record(index, &ask.model, trouble, now());
                    continue;
                }
            }
        }
        let Some(login) = app.credentials.login(index) else {
            continue;
        };
        let moved = login.vendor == Vendor::OpenAi
            && conversation
                .as_ref()
                .is_some_and(|c| c.account != login.name);
        let kept = conversation.as_ref().map_or(0, |c| match app.sealing {
            Sealing::Position if c.account == login.name && c.sealed_from <= history => {
                c.sealed_from
            }
            Sealing::Mark if c.sealed_from > 0 => history,
            Sealing::Position | Sealing::Mark | Sealing::Neither => 0,
        });
        let sealed_from = if unsealed.contains(&index) || moved {
            history
        } else {
            kept
        };
        let sent = Sent {
            index,
            login: &login,
            sealed_from,
        };
        let outcome = attempt(app, &ask, sent).await;
        let (verdict, sent_at, words) = match outcome {
            Attempt::Answered(response) => {
                note(format_args!("{} {} answered", login.name, ask.model));
                return response;
            }
            Attempt::Cannot(reason) => {
                note(format_args!("{} cannot: {reason}", login.name));
                excluded.push(index);
                last_words.get_or_insert_with(|| {
                    failure(ask.api, 400, ErrorKind::InvalidRequest, reason)
                });
                continue;
            }
            Attempt::Failed(verdict, sent_at, words) => (verdict, sent_at, words),
        };
        note(format_args!("{} {} {verdict:?}", login.name, ask.model));
        let own = Vendor::of(&ask.model) == login.vendor;
        let translated = !(own && vendor::speaks(login.vendor) == ask.api);
        let model = if own {
            ask.model.clone()
        } else {
            app.stand_in(index, &login).await.unwrap_or_default()
        };
        // Which sealed part a vendor dislikes it does not always say, so without the position
        // every refusal of the client's own bytes is tried once more without any of them.
        let verdict = match verdict {
            Verdict::Invalid
                if !translated
                    && app.sealing != Sealing::Position
                    && !unsealed.contains(&index)
                    && unseal::without_sealed(ask.api, &ask.body, history).is_some() =>
            {
                Verdict::Sealed
            }
            verdict @ (Verdict::Out(_)
            | Verdict::SignInRefused
            | Verdict::Sealed
            | Verdict::TooLong
            | Verdict::Invalid) => verdict,
        };
        match verdict {
            Verdict::Out(trouble) => app.record(index, &model, trouble, sent_at),
            Verdict::SignInRefused => {
                if renewed.contains(&index) {
                    app.record(index, &model, Trouble::SignIn, sent_at);
                } else {
                    renewed.push(index);
                    match app.renew(index, &login.token).await {
                        Ok(()) => again = Some(index),
                        Err(trouble) => app.record(index, &model, trouble, sent_at),
                    }
                }
            }
            Verdict::Sealed => {
                if unsealed.contains(&index) {
                    excluded.push(index);
                } else {
                    unsealed.push(index);
                    again = Some(index);
                }
            }
            // A translated request is not the client's own bytes, so the refusal may be about
            // what this gateway made of them.
            Verdict::TooLong | Verdict::Invalid if translated => {
                excluded.push(index);
                last_words = words.or(last_words);
            }
            Verdict::TooLong | Verdict::Invalid => {
                app.refused(&ask, &login.name, sealed_from);
                return words.unwrap_or_else(|| {
                    failure(
                        ask.api,
                        400,
                        ErrorKind::InvalidRequest,
                        "The vendor refused the request.",
                    )
                });
            }
        }
    }
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

pub(crate) async fn handle(
    State(app): State<Arc<App>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    if method != Method::POST {
        let known = matches!(uri.path(), "/" | "/healthz" | "/api/hello");
        return json_response(if known { 200 } else { 404 }, Bytes::from_static(b"{}"));
    }
    let (api, rest) = match uri.path() {
        "/v1/messages" => (Api::Messages, "/messages"),
        "/v1/messages/count_tokens" => (Api::Messages, "/messages/count_tokens"),
        "/v1/responses" => (Api::Responses, "/responses"),
        "/v1/responses/compact" => (Api::Responses, "/responses/compact"),
        _ => return json_response(404, Bytes::from_static(b"{}")),
    };
    let key = header_text(&headers, "x-api-key")
        .or_else(|| header_text(&headers, "authorization").and_then(|v| v.strip_prefix("Bearer ")));
    let (other_key, claude_code_key) = &app.keys;
    let for_claude_code = key == Some(claude_code_key.as_str());
    if !for_claude_code && key != Some(other_key.as_str()) {
        return failure(
            api,
            401,
            ErrorKind::Authentication,
            "Invalid OpenGateway API key.",
        );
    }
    let peeked = match proto::passthrough::peek(api, &body) {
        Ok(peeked) => peeked,
        Err(error) => return failure(api, 400, ErrorKind::InvalidRequest, error.to_string()),
    };
    let conversation = header_text(&headers, "x-claude-code-session-id")
        .or_else(|| header_text(&headers, "session-id"))
        .map(str::to_owned)
        .or(peeked.cache_key);
    let tokens = estimate(&body);
    let ask = Ask {
        api,
        rest,
        query: uri.query().map_or_default(|q| format!("?{q}")),
        model: peeked.model,
        stream: peeked.stream,
        claude_code: for_claude_code && headers.contains_key("x-claude-code-session-id"),
        conversation,
        tokens,
        body,
        headers,
    };
    if rest == "/messages/count_tokens" && Vendor::of(&ask.model) != Vendor::Anthropic {
        let body = format!("{{\"input_tokens\":{tokens}}}");
        return json_response(200, Bytes::from(body));
    }
    if !ask.stream {
        return answer(&app, ask).await;
    }
    let api = ask.api;
    let mut work = Box::pin(async move { answer(&app, ask).await });
    let response = match timeout(HELD_SILENT, &mut work).await {
        Ok(response) => response,
        Err(_) => alive::open(api, work),
    };
    alive::keep(api, response)
}
