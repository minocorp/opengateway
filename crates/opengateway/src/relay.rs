mod alive;
mod attempt;
mod frames;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use futures_util::StreamExt as _;
use proto::error::{ErrorBody, ErrorKind};
use proto::{Api, sealed};
use tokio::sync::watch;
use tokio::time::{Instant, timeout};

use crate::book::{
    Account, Asked, Book, Computer, Doing, Event, Failure, Left, Reason, Role, SignIn,
};
use crate::decide::{AccountId, Call, Choice, Kind, Question, Trouble, Why};
use crate::header;
use crate::vendor::sign_in::{self, Problem};
use crate::vendor::{self, Vendors, Verdict};
use crate::words::{self, CLAUDE_CODE, CODEX};
use attempt::{Outcome, Said, Sending, attempt};

const PATIENCE: Duration = Duration::from_secs(240);
// Without a stream there can be no sign of life, and proxies cut a silent connection after 100 s.
const PATIENCE_WITHOUT_STREAM: Duration = Duration::from_secs(90);
const SAVED_AGAIN_EVERY: Duration = Duration::from_secs(5);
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

    pub(crate) async fn is_over_for(&mut self, longer: Duration) {
        self.is_over().await;
        tokio::time::sleep(longer).await;
    }
}

#[derive(Debug)]
pub(crate) struct Relay {
    pub(crate) book: Arc<Book>,
    pub(crate) vendors: Vendors,
    stopping: Stopping,
    renewals: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    stand_ins: Mutex<HashMap<AccountId, VecDeque<String>>>,
}

#[derive(Debug, Clone)]
struct Asker {
    computer: String,
    program: String,
    // The session, one for an agent and everything it starts.
    agent: Option<String>,
    model: String,
    asked: Instant,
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

fn millis(time: Duration) -> i64 {
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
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
        | ErrorKind::TooLong
        | ErrorKind::Authentication
        | ErrorKind::Permission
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

fn program(headers: &HeaderMap, computer: &Computer) -> String {
    let agent = header(headers, "user-agent").unwrap_or_default();
    if agent.starts_with("claude-cli") {
        CLAUDE_CODE.to_owned()
    } else if agent.starts_with("codex") || agent.starts_with("Codex") {
        CODEX.to_owned()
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
    let encoding = header(&headers, "content-encoding").unwrap_or("identity");
    if encoding != "identity" {
        let message = format!("OpenGateway cannot read a question compressed with {encoding}.");
        return Err(ErrorBody::new(415, ErrorKind::InvalidRequest, message));
    }
    let peeked = proto::peek(api, &body)
        .map_err(|error| ErrorBody::new(400, ErrorKind::InvalidRequest, error.to_string()))?;
    let of = |name| header(&headers, name).map(str::to_owned);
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
            asked: Instant::now(),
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
    let stream = body.into_data_stream().map(move |chunk| {
        let _held = &asking;
        chunk
    });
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
        } = self.choose(&ask, &[], Duration::ZERO, false)
            && let Some(account) = self.book.account(account)
            && self.is_native(&ask, &account)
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
        patience: Duration,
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
        // The clock of the server may be set while a question waits.
        let patience = patience.saturating_sub(ask.asker.asked.elapsed());
        let question = Question {
            model: &ask.asker.model,
            claude_code: ask.claude_code,
            tokens: ask.tokens,
            patience_until: crate::now() + millis(patience),
            cannot_read,
            last,
            called_invalid_by: conversation.filter(|c| c.called_invalid).map(|c| c.account),
        };
        self.book.choose(&question, may_knock)
    }

    fn never_asked(
        &self,
        ask: &Ask,
        cannot_read: &[AccountId],
        tried: &[AccountId],
    ) -> Option<AccountId> {
        match self.choose(ask, &[cannot_read, tried].concat(), Duration::ZERO, true) {
            Choice::Send { account, .. } => Some(account),
            Choice::Wait(_) | Choice::Refuse(_) | Choice::TooLong(_) => None,
        }
    }

    // Whether the agent's own bytes can go to this account: its vendor's model, in its vendor's API.
    // The ChatGPT backend is made for Codex. It refuses what others leave out, so their questions
    // are written anew.
    fn is_native(&self, ask: &Ask, account: &Account) -> bool {
        !account.kind.is_other()
            && vendor::speaks(account.kind) == ask.api
            && self.book.has_model(account.id, &ask.asker.model)
            && (account.kind != Kind::ChatGptPlan || (ask.stream && ask.asker.program == CODEX))
    }

    fn stand_ins(&self) -> MutexGuard<'_, HashMap<AccountId, VecDeque<String>>> {
        self.stand_ins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn stand_in(&self, account: &Account) -> Result<String, Problem> {
        let known = self
            .stand_ins()
            .get(&account.id)
            .and_then(|m| m.front().cloned());
        if let Some(model) = known {
            return Ok(model);
        }
        let listed = self.vendors.stand_ins(account).await?;
        let first = listed.first().cloned().ok_or(Problem::Unreachable)?;
        self.stand_ins().insert(account.id, listed.into());
        Ok(first)
    }

    // An account can lose a model after its list was read. Without another one the list is read
    // anew the next time.
    fn has_another_stand_in(&self, account: AccountId, refused: &str) -> bool {
        let mut stand_ins = self.stand_ins();
        let Some(models) = stand_ins.get_mut(&account) else {
            return false;
        };
        if models.front().is_some_and(|model| model == refused) {
            models.pop_front();
        }
        let has_another = !models.is_empty();
        if !has_another {
            stand_ins.remove(&account);
        }
        has_another
    }

    // One renewal for everybody. It is a task of its own, so that a client that hangs up cannot
    // lose a sign-in the vendor has already replaced.
    async fn renew(
        self: &Arc<Self>,
        stale: &Account,
        model: &str,
    ) -> Result<Arc<Account>, Trouble> {
        let began = crate::now();
        let turn = {
            let mut renewals = self.renewals.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(renewals.entry(stale.id).or_default())
        };
        let turn = turn.lock_owned().await;
        let account = self.book.account(stale.id).ok_or(Trouble::SignIn)?;
        if account.sign_in != stale.sign_in {
            return Ok(account);
        }
        // Whoever waited does not repeat what has just failed.
        match self.book.went_out_since(stale.id, began) {
            Some(Why::SignIn) => return Err(Trouble::SignIn),
            Some(Why::Limit | Why::NoMoney | Why::Outage | Why::Silent | Why::Refused) => {
                return Err(Trouble::Outage);
            }
            None => {}
        }
        let relay = Arc::clone(self);
        let model = model.to_owned();
        let renewal = tokio::spawn(async move {
            let _turn = turn;
            let renewed = relay.vendors.renew(&account.sign_in, crate::now()).await;
            let trouble = match renewed {
                Ok(fresh) => return relay.keep(account.id, fresh).await.ok_or(Trouble::SignIn),
                Err(Problem::Refused | Problem::CodesSwitchedOff | Problem::Expired) => {
                    Trouble::SignIn
                }
                Err(Problem::Unreachable) => Trouble::Outage,
            };
            let call = Call {
                account: account.id,
                model: &model,
                sent_at: began,
            };
            relay.book.failed(&call, trouble, None);
            Err(trouble)
        });
        renewal.await.unwrap_or(Err(Trouble::Outage))
    }

    // A refused sign-in is tried once more before the owner is told: renewed where that is possible,
    // else as it is.
    async fn once_more(self: &Arc<Self>, account: &Account, model: &str) -> Result<(), Trouble> {
        if account.sign_in.refresh.is_some() {
            self.renew(account, model).await?;
        }
        Ok(())
    }

    async fn keep(self: Arc<Self>, id: AccountId, fresh: SignIn) -> Option<Arc<Account>> {
        // Written down before anything else, because the vendor has forgotten the old one.
        let written = self.book.write_down(id, &fresh);
        let book = Arc::clone(&self.book);
        let settled = match written {
            Ok(()) => tokio::task::spawn_blocking(move || book.settle())
                .await
                .unwrap_or_else(|error| Err(error.into())),
            Err(error) => Err(error),
        };
        if let Err(error) = settled {
            crate::note(format_args!("cannot save a renewed sign-in yet: {error:#}"));
            tokio::spawn(Arc::clone(&self).save_later(id));
        }
        self.book.hold(id, fresh).ok()
    }

    // A full disk must not cost a sign-in that works.
    async fn save_later(self: Arc<Self>, id: AccountId) {
        loop {
            tokio::time::sleep(SAVED_AGAIN_EVERY).await;
            let Some(account) = self.book.account(id) else {
                return;
            };
            let book = Arc::clone(&self.book);
            let saved = tokio::task::spawn_blocking(move || {
                book.write_down(id, &account.sign_in)?;
                book.settle()
            });
            if matches!(saved.await, Ok(Ok(()))) {
                return;
            }
        }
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
        // Reads all of the question, so only a conversation that has moved pays for it.
        let whole_history = || sealed::len(ask.api, &ask.body);
        let mut cannot_read = Vec::new();
        let mut tried = Vec::new();
        let mut last_words: Option<Said> = None;
        let mut no_such_model: Option<(Arc<Account>, Option<Said>)> = None;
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
                        // An account that fails slowly is free again before the next one has
                        // failed, and the two could go on for ever.
                        if tried.contains(&account) && ask.asker.asked.elapsed() >= patience {
                            match self.never_asked(ask, &cannot_read, &tried) {
                                Some(account) => account,
                                None => return ask.fail(&words::nobody_answers()),
                            }
                        } else {
                            account
                        }
                    }
                    Choice::Wait(until) => {
                        is_waiting = true;
                        self.book.asks(&ask.asked(), Doing::Waiting);
                        let pause = u64::try_from(until - crate::now()).unwrap_or(0).max(50);
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(pause)) => {}
                            () = changed => {}
                            () = stopping.has_begun() => return restarting(ask),
                        }
                        continue;
                    }
                    Choice::TooLong(reads) => {
                        let message = format!(
                            "{}: {} tokens > {reads} maximum",
                            vendor::TOO_LONG,
                            ask.tokens
                        );
                        return ask.fail(&ErrorBody::new(400, ErrorKind::TooLong, message));
                    }
                    Choice::Refuse(back) => {
                        let mut also = String::new();
                        if let Some((account, said)) = no_such_model {
                            if back.is_none() {
                                return self.invalid(ask, &account, said);
                            }
                            also = said.map_or_default(|said| {
                                format!(" {} says: {}", account.label(), said.words)
                            });
                        }
                        // A question that is too long can be shortened now, by the agent itself.
                        if let Some(said) = last_words
                            && (said.is_about_length || back.is_none())
                        {
                            return *said.response;
                        }
                        let view = self.book.view();
                        let zone = ask.zone.as_deref();
                        let mut error =
                            words::nothing_left(&view, &ask.asker.model, back, zone, &ask.address);
                        error.message.push_str(&also);
                        // An agent that is told of an outage tries again by itself.
                        if !view.accounts.is_empty() && error.kind != ErrorKind::Overloaded {
                            self.book.stopped(&ask.asked(), back);
                        }
                        return ask.fail(&error);
                    }
                }
            };
            let Some(mut account) = self.book.account(id) else {
                continue;
            };
            tried.push(id);
            if sign_in::has_to_be_renewed(&account.sign_in, crate::now()) {
                match self.renew(&account, &ask.asker.model).await {
                    Ok(renewed) => account = renewed,
                    Err(trouble) => {
                        left.get_or_insert_with(|| left_by(&account, trouble));
                        continue;
                    }
                }
            }
            let model = if self.book.has_model(id, &ask.asker.model) {
                ask.asker.model.clone()
            } else {
                let asked_at = crate::now();
                match self.stand_in(&account).await {
                    Ok(model) => model,
                    Err(Problem::Refused | Problem::CodesSwitchedOff | Problem::Expired)
                        if !sign_in_refused.contains(&id) =>
                    {
                        match self.once_more(&account, &ask.asker.model).await {
                            Ok(()) => {
                                sign_in_refused.push(id);
                                same_again = Some(id);
                            }
                            Err(trouble) => {
                                left.get_or_insert_with(|| left_by(&account, trouble));
                            }
                        }
                        continue;
                    }
                    Err(problem) => {
                        let trouble = match problem {
                            Problem::Unreachable => Trouble::Outage,
                            Problem::Refused | Problem::CodesSwitchedOff | Problem::Expired => {
                                Trouble::SignIn
                            }
                        };
                        let call = Call {
                            account: id,
                            model: &ask.asker.model,
                            sent_at: asked_at,
                        };
                        self.book.failed(&call, trouble, None);
                        left.get_or_insert_with(|| left_by(&account, trouble));
                        continue;
                    }
                }
            };
            let native = self.is_native(ask, &account);
            let conversation = ask
                .conversation
                .as_deref()
                .and_then(|id| self.book.conversation(id));
            let sealed_from = match &conversation {
                _ if unsealed.contains(&id) => whole_history(),
                Some(c) if c.account != id && vendor::seals(account.kind) => whole_history(),
                Some(c) if c.account == id && c.sealed_from > 0 => {
                    // A shorter history is another one.
                    Some(c.sealed_from)
                        .filter(|from| *from <= whole_history())
                        .unwrap_or(0)
                }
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
                model: model.clone(),
                sealed_from,
                silence: if was_silent {
                    SILENCE_AFTER_SILENCE
                } else {
                    vendor::longest_silence(account.kind)
                },
                left: moved,
            };
            let outcome = tokio::select! {
                outcome = attempt(self, ask, sending) => outcome,
                () = stopping.is_over() => Outcome::Stopping,
            };
            let failed = match outcome {
                Outcome::Answered(response) => return response,
                Outcome::Stopping => return restarting(ask),
                Outcome::CannotRead(reason) => {
                    cannot_read.push(id);
                    last_words.get_or_insert_with(|| Said::own(ask.api, reason));
                    continue;
                }
                Outcome::Failed(failed) => failed,
            };
            let call = Call {
                account: id,
                model: &ask.asker.model,
                sent_at: failed.sent_at,
            };
            let trouble = match failed.verdict {
                // Of the model that stepped in, not of the one the agent asked for.
                Verdict::Out(Trouble::Limit {
                    this_model: true, ..
                }) if model != ask.asker.model && self.has_another_stand_in(id, &model) => {
                    same_again = Some(id);
                    continue;
                }
                Verdict::Out(trouble) => trouble,
                Verdict::SignInRefused if sign_in_refused.contains(&id) => Trouble::SignIn,
                Verdict::SignInRefused => {
                    match self.once_more(&account, &ask.asker.model).await {
                        Ok(()) => {
                            sign_in_refused.push(id);
                            same_again = Some(id);
                        }
                        Err(trouble) => {
                            left.get_or_insert_with(|| left_by(&account, trouble));
                        }
                    }
                    continue;
                }
                Verdict::Sealed if !unsealed.contains(&id) => {
                    unsealed.push(id);
                    same_again = Some(id);
                    continue;
                }
                Verdict::Invalid if native => {
                    let is_to_blame = failed.said.as_ref().is_none_or(|s| !s.is_about_length);
                    if let Some(id) = &ask.conversation
                        && is_to_blame
                    {
                        self.book.called_invalid(id, account.id, sealed_from);
                    }
                    return self.invalid(ask, &account, failed.said);
                }
                // The list is old: this account has lost the model that stepped in.
                Verdict::NoSuchModel if model != ask.asker.model => {
                    if self.has_another_stand_in(id, &model) {
                        same_again = Some(id);
                    } else {
                        cannot_read.push(id);
                        last_words = failed.said.or(last_words);
                    }
                    continue;
                }
                Verdict::NoSuchModel => {
                    cannot_read.push(id);
                    // Where nobody of the vendor knows the model its name is wrong, and a stand-in
                    // would hide that.
                    if !account.kind.is_other()
                        && !self.book.may_know(&model, ask.claude_code, &cannot_read)
                    {
                        cannot_read.extend(self.book.without_model(&model));
                    }
                    no_such_model.get_or_insert((account, failed.said));
                    continue;
                }
                // About what OpenGateway made of the question or about its length, so that another
                // account may still read it.
                Verdict::Invalid | Verdict::Sealed | Verdict::TooMuch => {
                    cannot_read.push(id);
                    last_words = failed.said.or(last_words);
                    continue;
                }
            };
            was_silent |= trouble == Trouble::Silent;
            let words = failed.said.map(|said| said.words).filter(|w| !w.is_empty());
            self.book.failed(&call, trouble, words);
            left.get_or_insert_with(|| left_by(&account, trouble));
        }
    }

    // The vendor's words go to the agent at once, after one call. What this account may lack must
    // not hold the conversation for ever, so its next question goes elsewhere if it can.
    fn invalid(&self, ask: &Ask, account: &Account, said: Option<Said>) -> Response<Body> {
        let said = said.unwrap_or_else(|| {
            Said::own(
                ask.api,
                "The vendor called this question invalid.".to_owned(),
            )
        });
        self.book.happened(Event::Failed(Failure {
            computer: ask.asker.computer.clone(),
            program: ask.asker.program.clone(),
            model: ask.asker.model.clone(),
            account: account.label(),
            status: said.status,
            words: said.words,
            conversation: ask.asker.agent.clone(),
        }));
        *said.response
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
