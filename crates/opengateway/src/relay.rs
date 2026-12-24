mod alive;
mod attempt;
mod frames;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use proto::error::{ErrorBody, ErrorKind};
use proto::{Api, sealed};
use tokio::sync::watch;
use tokio::time::timeout;

use crate::book::{Account, Asked, Book, Computer, Doing, Event, Failure, Left, Reason, Role};
use crate::decide::{AccountId, Call, Choice, Question, Trouble};
use crate::vendor::sign_in::{self, Problem};
use crate::vendor::{self, Vendors, Verdict};
use crate::words;
use attempt::{Failed, Outcome, Sending, attempt};

const PATIENCE: i64 = 240_000;
// Without a stream there can be no sign of life, and proxies cut a silent connection after 100 s.
const PATIENCE_WITHOUT_STREAM: i64 = 90_000;
const SILENT_AT_MOST: Duration = Duration::from_secs(50);
// The second silent account in a row is more likely a hard question than a second hanging account.
const SILENCE_AFTER_SILENCE: Duration = Duration::from_secs(240);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Running,
    Stopping,
    Over,
}

#[derive(Debug, Clone)]
pub(crate) struct Stopping(pub(crate) watch::Receiver<Phase>);

impl Stopping {
    async fn reaches(&mut self, phase: fn(&Phase) -> bool) {
        // A closed channel means the server is gone, and this task with it.
        if self.0.wait_for(phase).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    async fn has_begun(&mut self) {
        self.reaches(|phase| *phase != Phase::Running).await;
    }

    async fn is_over(&mut self) {
        self.reaches(|phase| *phase == Phase::Over).await;
    }
}

#[derive(Debug)]
pub(crate) struct Relay {
    pub(crate) book: Arc<Book>,
    pub(crate) vendors: Vendors,
    stopping: Stopping,
    renewals: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    stand_ins: Mutex<HashMap<AccountId, String>>,
}

#[derive(Debug, Clone)]
struct Asker {
    computer: String,
    program: String,
    // The session, one for an agent and everything it starts.
    agent: Option<String>,
    model: String,
    asked_at: i64,
}

pub(crate) struct Arrived {
    pub(crate) api: Api,
    pub(crate) computer: Computer,
    pub(crate) address: String,
    pub(crate) query: String,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
}

struct Ask {
    asker: Asker,
    api: Api,
    query: String,
    headers: HeaderMap,
    body: Bytes,
    stream: bool,
    claude_code: bool,
    conversation: Option<String>,
    tokens: u64,
    address: String,
    zone: Option<String>,
}

impl Ask {
    fn asked(&self) -> Asked<'_> {
        Asked {
            computer: &self.asker.computer,
            program: &self.asker.program,
            agent: self.asker.agent.as_deref(),
            conversation: self.conversation.as_deref(),
            model: &self.asker.model,
        }
    }

    fn fail(&self, error: &ErrorBody) -> Response<Body> {
        refusal(self.api, error)
    }
}

fn json_response(status: u16, body: Bytes) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

// A client that is told not to try again shows the message at once, instead of after minutes.
pub(crate) fn refusal(api: Api, error: &ErrorBody) -> Response<Body> {
    let mut response = json_response(error.status, error.json(api));
    let (name, value) = match error.kind {
        ErrorKind::Overloaded => ("retry-after", "5"),
        ErrorKind::InvalidRequest
        | ErrorKind::Authentication
        | ErrorKind::Permission
        | ErrorKind::NotFound
        | ErrorKind::RateLimit
        | ErrorKind::UsageLimit
        | ErrorKind::Server => ("x-should-retry", "false"),
    };
    response
        .headers_mut()
        .insert(name, HeaderValue::from_static(value));
    response
}

// Pictures travel as base64, which is far longer than what a model counts for them.
fn tokens(body: &[u8]) -> u64 {
    const A_PICTURE: u64 = 1_600;
    let rough = body.len() as u64 / 4;
    if rough < 150_000 {
        return rough;
    }
    let (mut text, mut pictures) = (0, 0);
    for run in body.split(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))) {
        if run.len() > 4_096 {
            pictures += 1;
        } else {
            text += run.len() as u64 + 1;
        }
    }
    text / 4 + pictures * A_PICTURE
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn program(headers: &HeaderMap, computer: &Computer) -> String {
    let agent = header_text(headers, "user-agent").unwrap_or_default();
    if agent.starts_with("claude-cli") {
        "Claude Code".to_owned()
    } else if agent.starts_with("codex") || agent.starts_with("Codex") {
        "Codex".to_owned()
    } else {
        computer.name.clone()
    }
}

fn read(arrived: Arrived) -> Result<Ask, ErrorBody> {
    let Arrived {
        api,
        computer,
        address,
        query,
        headers,
        body,
    } = arrived;
    let peeked = proto::peek(api, &body)
        .map_err(|error| ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string()))?;
    let of = |name| header_text(&headers, name).map(str::to_owned);
    let claude_code_session = of("x-claude-code-session-id");
    let agent = claude_code_session
        .clone()
        .or_else(|| of("session-id"))
        .or(peeked.cache_key);
    // An agent started by an agent has a history of its own under the same session.
    let conversation = match (&agent, of("x-claude-code-agent-id"), of("thread-id")) {
        (Some(session), Some(started), _) => Some(format!("{session}/{started}")),
        (_, _, Some(thread)) => Some(thread),
        (agent, ..) => agent.clone(),
    };
    Ok(Ask {
        asker: Asker {
            program: program(&headers, &computer),
            computer: computer.name,
            agent,
            model: peeked.model,
            asked_at: crate::now(),
        },
        claude_code: computer.role == Role::Computer && claude_code_session.is_some(),
        tokens: tokens(&body),
        stream: peeked.stream,
        zone: computer.zone,
        api,
        query,
        headers,
        body,
        conversation,
        address,
    })
}

// While a question is on its way its agent counts as asking, however the question ends.
struct Asking {
    book: Arc<Book>,
    agent: Option<String>,
}

impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(agent) = &self.agent {
            self.book.has_asked(agent);
        }
    }
}

fn with_guard(response: Response<Body>, asking: Asking) -> Response<Body> {
    let (parts, body) = response.into_parts();
    let stream = futures_util::stream::unfold(
        (body.into_data_stream(), asking),
        |(mut body, asking)| async move {
            let chunk = futures_util::StreamExt::next(&mut body).await?;
            Some((chunk, (body, asking)))
        },
    );
    Response::from_parts(parts, Body::from_stream(stream))
}

impl Relay {
    pub(crate) fn new(book: Arc<Book>, vendors: Vendors, stopping: Stopping) -> Self {
        Self {
            book,
            vendors,
            stopping,
            renewals: Mutex::default(),
            stand_ins: Mutex::default(),
        }
    }

    pub(crate) async fn ask(self: Arc<Self>, arrived: Arrived) -> Response<Body> {
        let api = arrived.api;
        let ask = match read(arrived) {
            Ok(ask) => ask,
            Err(error) => return refusal(api, &error),
        };
        let asking = Asking {
            book: Arc::clone(&self.book),
            agent: ask.asker.agent.clone(),
        };
        self.book.asks(&ask.asked(), Doing::Asking);
        if !ask.stream {
            let response = self.answer(&ask).await;
            drop(asking);
            return response;
        }
        let mut work: alive::Work = Box::pin(async move { self.answer(&ask).await });
        let response = match timeout(SILENT_AT_MOST, &mut work).await {
            Ok(response) => response,
            Err(_) => alive::open(api, work),
        };
        with_guard(alive::keep(api, response), asking)
    }

    // Counting is free and only Anthropic can do it exactly, for its own models.
    pub(crate) async fn count(&self, arrived: Arrived) -> Response<Body> {
        let api = arrived.api;
        let ask = match read(arrived) {
            Ok(ask) => ask,
            Err(error) => return refusal(api, &error),
        };
        if let Choice::Send {
            account,
            knock: false,
        } = self.choose(&ask, &[], 0, false)
            && vendor::speaks_natively(&self.book, account, &ask.asker.model, api)
            && let Some(account) = self.book.account(account)
        {
            let url = self.vendors.url(&account);
            let counted = self
                .vendors
                .http
                .post(format!("{url}/count_tokens{}", ask.query))
                .headers(vendor::relayed_headers(&account, &ask.headers))
                .timeout(Duration::from_secs(20))
                .body(ask.body.clone())
                .send()
                .await;
            if let Ok(counted) = counted
                && counted.status().is_success()
                && let Ok(body) = counted.bytes().await
            {
                return json_response(200, body);
            }
        }
        json_response(200, format!("{{\"input_tokens\":{}}}", ask.tokens).into())
    }

    fn choose(
        &self,
        ask: &Ask,
        cannot_read: &[AccountId],
        patience: i64,
        may_knock: bool,
    ) -> Choice {
        let conversation = ask
            .conversation
            .as_deref()
            .and_then(|id| self.book.conversation(id));
        let of_the_agent = || self.book.conversation(ask.asker.agent.as_deref()?);
        let last = conversation
            .as_ref()
            .map(|c| c.account)
            .or_else(|| of_the_agent().map(|c| c.account));
        let question = Question {
            model: &ask.asker.model,
            claude_code: ask.claude_code,
            tokens: ask.tokens,
            patience_until: ask.asker.asked_at + patience,
            cannot_read,
            last,
            called_invalid_by: conversation.filter(|c| c.called_invalid).map(|c| c.account),
        };
        self.book.choose(&question, may_knock)
    }

    async fn stand_in(&self, account: &Account) -> Option<String> {
        let known = || {
            self.stand_ins
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if let Some(model) = known().get(&account.id) {
            return Some(model.clone());
        }
        let model = self.vendors.stand_in(account).await?;
        known().insert(account.id, model.clone());
        Some(model)
    }

    // One renewal for everybody. It is a task of its own, so that a client that hangs up cannot
    // lose a sign-in the vendor has already replaced.
    async fn renew(self: &Arc<Self>, stale: &Account) -> Result<Arc<Account>, Trouble> {
        let turn = {
            let mut renewals = self.renewals.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(renewals.entry(stale.id).or_default())
        };
        let turn = turn.lock_owned().await;
        let account = self.book.account(stale.id).ok_or(Trouble::SignIn)?;
        if account.sign_in != stale.sign_in {
            return Ok(account);
        }
        let relay = Arc::clone(self);
        let renewal = tokio::spawn(async move {
            let _turn = turn;
            let fresh = relay
                .vendors
                .renew(&account.sign_in, crate::now())
                .await
                .map_err(|problem| match problem {
                    Problem::Refused | Problem::CodesSwitchedOff | Problem::Expired => {
                        Trouble::SignIn
                    }
                    Problem::Unreachable => Trouble::Outage,
                })?;
            let lost = |error: anyhow::Error| {
                crate::note(format_args!("cannot save a renewed sign-in: {error:#}"));
                Trouble::Outage
            };
            relay.book.write_down(account.id, &fresh).map_err(lost)?;
            let book = Arc::clone(&relay.book);
            tokio::task::spawn_blocking(move || book.renew(account.id, fresh))
                .await
                .unwrap_or_else(|error| Err(error.into()))
                .map_err(lost)
        });
        renewal.await.unwrap_or(Err(Trouble::Outage))
    }

    // Before the process ends, a renewal that is on its way has to reach the disk.
    pub(crate) async fn finish_renewals(&self) {
        let turns: Vec<_> = self
            .renewals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for turn in turns {
            drop(turn.lock().await);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one question, from arrival to answer"
    )]
    async fn answer(self: &Arc<Self>, ask: &Ask) -> Response<Body> {
        let patience = if ask.stream {
            PATIENCE
        } else {
            PATIENCE_WITHOUT_STREAM
        };
        let whole_history = sealed::len(ask.api, &ask.body);
        let mut cannot_read = Vec::new();
        let mut last_words = None;
        let mut unsealed = Vec::new();
        let mut sign_in_refused = Vec::new();
        let mut was_silent = false;
        let mut left: Option<Left> = None;
        let mut same_again = None;
        let mut is_waiting = false;
        let mut stopping = self.stopping.clone();
        loop {
            let id = if let Some(id) = same_again.take() {
                id
            } else {
                let changed = self.book.changed.notified();
                match self.choose(ask, &cannot_read, patience, true) {
                    Choice::Send { account, .. } => {
                        if std::mem::take(&mut is_waiting) {
                            self.book.asks(&ask.asked(), Doing::Asking);
                        }
                        account
                    }
                    Choice::Wait(until) => {
                        is_waiting = true;
                        self.book.asks(&ask.asked(), Doing::Waiting { until });
                        let pause = u64::try_from(until - crate::now()).unwrap_or(0).max(50);
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(pause)) => {}
                            () = changed => {}
                            () = stopping.has_begun() => return restarting(ask),
                        }
                        continue;
                    }
                    Choice::Refuse(back) => {
                        if let (Some(words), None) = (last_words, back) {
                            return words;
                        }
                        self.book.stopped(&ask.asked(), back);
                        let zone = ask.zone.as_deref();
                        let error =
                            words::nothing_left(&self.book.view(), back, zone, &ask.address);
                        return ask.fail(&error);
                    }
                }
            };
            let Some(mut account) = self.book.account(id) else {
                continue;
            };
            if sign_in::has_to_be_renewed(&account.sign_in, crate::now()) {
                match self.renew(&account).await {
                    Ok(renewed) => account = renewed,
                    Err(trouble) => {
                        let call = Call {
                            account: id,
                            model: &ask.asker.model,
                            sent_at: crate::now(),
                        };
                        self.book.failed(&call, trouble, None);
                        left.get_or_insert_with(|| left_by(&account, trouble));
                        continue;
                    }
                }
            }
            let native = vendor::speaks_natively(&self.book, id, &ask.asker.model, ask.api);
            let model = if self.book.has_model(id, &ask.asker.model) {
                ask.asker.model.clone()
            } else if let Some(model) = self.stand_in(&account).await {
                model
            } else {
                cannot_read.push(id);
                continue;
            };
            let conversation = ask
                .conversation
                .as_deref()
                .and_then(|id| self.book.conversation(id));
            let sealed_from = match &conversation {
                _ if unsealed.contains(&id) => whole_history,
                Some(c) if c.account != id && vendor::seals(account.kind) => whole_history,
                Some(c) if c.account == id && c.sealed_from <= whole_history => c.sealed_from,
                _ => 0,
            };
            let moved = match conversation {
                Some(c) if c.account == id => None,
                Some(c) => self.book.account(c.account).map(|from| Left {
                    why: self.book.why_out(c.account, &ask.asker.model),
                    account: from.label(),
                }),
                None => left.clone(),
            };
            let sending = Sending {
                account: &account,
                translated: !native,
                model,
                sealed_from,
                silence: if was_silent {
                    SILENCE_AFTER_SILENCE
                } else {
                    vendor::longest_silence(account.kind)
                },
                left: moved,
            };
            let failed = match attempt(self, ask, sending).await {
                Outcome::Answered(response) => return response,
                Outcome::Stopping => return restarting(ask),
                Outcome::CannotRead(reason) => {
                    cannot_read.push(id);
                    last_words.get_or_insert_with(|| {
                        ask.fail(&ErrorBody::new(400, ErrorKind::InvalidRequest, reason))
                    });
                    continue;
                }
                Outcome::Failed(failed) => failed,
            };
            let call = Call {
                account: id,
                model: &failed.model,
                sent_at: failed.sent_at,
            };
            let trouble = match failed.verdict {
                Verdict::Out(trouble) => trouble,
                Verdict::SignInRefused if sign_in_refused.contains(&id) => Trouble::SignIn,
                Verdict::SignInRefused => {
                    // Asked once more before the owner is told: with a renewed sign-in where there
                    // is one, else as it is.
                    sign_in_refused.push(id);
                    let renewed = if account.sign_in.refresh.is_some() {
                        self.renew(&account).await.map(drop)
                    } else {
                        Ok(())
                    };
                    match renewed {
                        Ok(()) => {
                            same_again = Some(id);
                            continue;
                        }
                        Err(trouble) => trouble,
                    }
                }
                Verdict::Sealed if !unsealed.contains(&id) => {
                    unsealed.push(id);
                    same_again = Some(id);
                    continue;
                }
                // About what OpenGateway made of the question, not about the agent's own bytes.
                Verdict::Sealed | Verdict::Invalid if !native => {
                    cannot_read.push(id);
                    last_words = failed.response.or(last_words);
                    continue;
                }
                Verdict::Sealed => {
                    cannot_read.push(id);
                    last_words = failed.response.or(last_words);
                    continue;
                }
                Verdict::Invalid => return self.invalid(ask, &account, sealed_from, failed),
            };
            was_silent |= trouble == Trouble::Silent;
            let words = (!failed.words.is_empty()).then_some(failed.words);
            self.book.failed(&call, trouble, words);
            left.get_or_insert_with(|| left_by(&account, trouble));
        }
    }

    // The vendor's words go to the agent at once, after one call. What this account may lack must
    // not hold the conversation for ever, so its next question goes elsewhere if it can.
    fn invalid(
        &self,
        ask: &Ask,
        account: &Account,
        sealed_from: usize,
        failed: Failed,
    ) -> Response<Body> {
        if let Some(id) = &ask.conversation {
            self.book.called_invalid(id, account.id, sealed_from);
        }
        self.book.happened(Event::Failed(Failure {
            computer: ask.asker.computer.clone(),
            program: ask.asker.program.clone(),
            model: ask.asker.model.clone(),
            account: account.label(),
            status: failed.status,
            words: failed.words,
            conversation: ask.asker.agent.clone(),
        }));
        failed.response.unwrap_or_else(|| {
            let message = "The vendor called this question invalid.";
            ask.fail(&ErrorBody::new(400, ErrorKind::InvalidRequest, message))
        })
    }
}

fn left_by(account: &Account, trouble: Trouble) -> Left {
    let window_minutes = if let Trouble::Limit { window_minutes, .. } = trouble {
        window_minutes
    } else {
        None
    };
    Left {
        account: account.label(),
        why: Some(Reason {
            why: trouble.why(),
            window_minutes,
        }),
    }
}

fn restarting(ask: &Ask) -> Response<Body> {
    ask.fail(&ErrorBody::new(
        503,
        ErrorKind::Overloaded,
        "OpenGateway is restarting.",
    ))
}

#[cfg(test)]
mod tests;
