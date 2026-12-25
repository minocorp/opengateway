mod accounts;
mod history;

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::Context as _;
use rusqlite::Connection;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;

pub(crate) use accounts::{Account, Computer, Other, Role, Secret, Share, Shares, SignIn, product};
pub(crate) use history::{
    Agent, Answer, Conversation, Day, Event, Failure, Happened, History, Left, PaidUse, Reason,
};

use crate::decide::{
    self, AccountId, Call, Choice, Kind, Out, Question, Trouble, Why, answered, decide, knocked,
    record,
};
use history::{CONVERSATIONS_KEPT, Write, Writer};

const AN_AGENT_IS_WORKING: i64 = 5 * 60_000;
const A_STOPPED_AGENT_WAITS: i64 = 12 * 3_600_000;
const SHARES_SAVED_EVERY: i64 = 10_000;
const EXTRA_BELIEVED: i64 = 3_600_000;
const CONVERSATION_TOUCHED_EVERY: i64 = 86_400_000;
const FORGOTTEN_EVERY: usize = 1_000;
const CLAUDE_READS: u64 = 1_000_000;
const GPT_READS: u64 = 400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Doing {
    Asking,
    Waiting,
    Stopped,
    Thinking,
}

#[derive(Debug, Clone)]
pub(crate) struct Working {
    pub(crate) computer: String,
    pub(crate) program: String,
    pub(crate) model: String,
    pub(crate) account: Option<AccountId>,
    pub(crate) doing: Doing,
    pub(crate) at: i64,
}

impl Working {
    pub(crate) fn is_working(&self) -> bool {
        self.doing != Doing::Stopped
    }
}

#[derive(Debug)]
struct State {
    accounts: Vec<Arc<Account>>,
    shares: HashMap<AccountId, Shares>,
    shares_saved_at: HashMap<AccountId, i64>,
    // When a plan that billed extra was last asked whether it still does.
    extra_asked_at: HashMap<AccountId, i64>,
    outs: Vec<Out>,
    computers: Vec<Computer>,
    conversations: HashMap<String, Conversation>,
    working: HashMap<String, Working>,
    address: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Book {
    state: Mutex<State>,
    db: Mutex<Connection>,
    writer: Mutex<Option<Writer>>,
    pub(crate) history: History,
    pub(crate) changed: Notify,
    _lock: File,
}

// A refused sign-in and an empty key stay true after their time is up, until an answer or a new
// sign-in.
fn still_stands(out: &Out, now: i64) -> bool {
    out.holds(now) || matches!(out.why, Why::SignIn | Why::Refused | Why::NoMoney)
}

// Everything the pages and the agents' messages are made from.
#[derive(Debug, Clone)]
pub(crate) struct View {
    pub(crate) now: i64,
    pub(crate) accounts: Vec<Seen>,
    pub(crate) computers: Vec<Computer>,
    pub(crate) working: Vec<Working>,
    pub(crate) address: Option<String>,
}

impl View {
    pub(crate) fn label(&self, id: AccountId) -> Option<String> {
        self.accounts
            .iter()
            .find(|seen| seen.account.id == id)
            .map(|seen| seen.account.label())
    }

    pub(crate) fn has_stopped_agents(&self) -> bool {
        self.working.iter().any(|w| !w.is_working())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) account: Arc<Account>,
    pub(crate) shares: Option<Shares>,
    pub(crate) outs: Vec<Out>,
}

fn connect(path: &Path, schema: &str) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.execute_batch(schema)?;
    Ok(db)
}

fn json<T: Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn parsed<T: DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(unreadable)
}

fn unreadable(error: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hashed(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

impl State {
    fn for_the_rule(&self) -> Vec<decide::Account> {
        self.accounts
            .iter()
            .map(|a| {
                let shares = self.shares.get(&a.id);
                decide::Account {
                    id: a.id,
                    kind: a.kind,
                    models: a.other.as_ref().map_or_default(|o| o.models.clone()),
                    reads: match a.kind {
                        Kind::ClaudePlan | Kind::AnthropicKey => CLAUDE_READS,
                        Kind::ChatGptPlan | Kind::OpenAiKey => GPT_READS,
                        Kind::OtherPlan | Kind::OtherKey => a.other.as_ref().map_or(0, |o| o.reads),
                    },
                    ends_at: shares.and_then(|s| {
                        s.windows
                            .iter()
                            .max_by_key(|w| w.window_minutes)
                            .and_then(|w| w.ends_at)
                    }),
                    // Only an answer shows that a window was refilled early.
                    extra_until: shares.and_then(|s| {
                        let asked_at = self.extra_asked_at.get(&a.id).copied().unwrap_or(0);
                        Some(s.extra_until?.min(s.seen_at.max(asked_at) + EXTRA_BELIEVED))
                    }),
                    paused: a.paused,
                }
            })
            .collect()
    }

    fn forget_finished_agents(&mut self, now: i64) {
        self.working.retain(|_, w| {
            let kept = match w.doing {
                Doing::Asking | Doing::Waiting | Doing::Stopped => A_STOPPED_AGENT_WAITS,
                Doing::Thinking => AN_AGENT_IS_WORKING,
            };
            now - w.at < kept
        });
    }

    fn account(&self, id: AccountId) -> Option<&Arc<Account>> {
        self.accounts.iter().find(|a| a.id == id)
    }

    fn label(&self, id: AccountId) -> Option<String> {
        self.account(id).map(|a| a.label())
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Asked<'a> {
    pub(crate) computer: &'a str,
    pub(crate) program: &'a str,
    pub(crate) agent: Option<&'a str>,
    pub(crate) conversation: Option<&'a str>,
    pub(crate) model: &'a str,
}

impl Book {
    pub(crate) fn open(home: &Path) -> anyhow::Result<Self> {
        fs::create_dir_all(home).with_context(|| format!("cannot make {}", home.display()))?;
        match fs::set_permissions(home, fs::Permissions::from_mode(0o700)) {
            // A volume of Kubernetes belongs to root. The files in it are closed to others anyway.
            Err(error) if error.kind() != ErrorKind::PermissionDenied => {
                return Err(error).with_context(|| format!("cannot protect {}", home.display()));
            }
            Ok(()) | Err(_) => {}
        }
        // SQLite gives the files beside a database the permissions of the database.
        for name in ["accounts.db", "history.db", "lock"] {
            let path = home.join(name);
            OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&path)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        let lock = File::open(home.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                anyhow::bail!("OpenGateway is already running with {}", home.display())
            }
            Err(TryLockError::Error(error)) => return Err(error).context("cannot lock the folder"),
        }
        let now = crate::now();
        let db = accounts::open(&home.join("accounts.db")).context("cannot open accounts.db")?;
        let loaded = accounts::load(&db).context("cannot read accounts.db")?;
        let path = home.join("history.db");
        let (writer, learned) = history::open(&path, now).context("cannot open history.db")?;
        Ok(Self {
            state: Mutex::new(State {
                accounts: loaded.accounts.into_iter().map(Arc::new).collect(),
                shares: learned.shares,
                extra_asked_at: HashMap::new(),
                shares_saved_at: HashMap::new(),
                outs: learned.outs,
                computers: loaded.computers,
                conversations: learned.conversations,
                working: HashMap::new(),
                address: loaded.address,
            }),
            db: Mutex::new(db),
            writer: Mutex::new(Some(writer)),
            history: History::new(path),
            changed: Notify::new(),
            _lock: lock,
        })
    }

    pub(crate) fn close(&self) {
        let shares: Vec<_> = locked(&self.state)
            .shares
            .iter()
            .map(|(id, shares)| (*id, shares.clone()))
            .collect();
        for (id, shares) in shares {
            self.write(Write::Shares(id, shares));
        }
        if let Some(writer) = locked(&self.writer).take() {
            writer.finish();
        }
    }

    fn write(&self, write: Write) {
        if let Some(writer) = &*locked(&self.writer) {
            writer.send(write);
        }
    }

    pub(crate) fn happened(&self, event: Event) {
        self.write(Write::Event(crate::now(), event));
    }

    pub(crate) fn whose_key(&self, key: &str) -> Option<Computer> {
        let hash = hashed(key);
        locked(&self.state)
            .computers
            .iter()
            .find(|c| c.key_hash == hash)
            .cloned()
    }

    pub(crate) fn account(&self, id: AccountId) -> Option<Arc<Account>> {
        locked(&self.state).account(id).cloned()
    }

    pub(crate) fn conversation(&self, id: &str) -> Option<Conversation> {
        locked(&self.state).conversations.get(id).cloned()
    }

    pub(crate) fn choose(&self, question: &Question<'_>, may_knock: bool) -> Choice {
        let now = crate::now();
        let mut state = locked(&self.state);
        let accounts = state.for_the_rule();
        let choice = decide(question, &accounts, &state.outs, now);
        if may_knock
            && let Choice::Send {
                account,
                knock: true,
            } = choice
        {
            knocked(&mut state.outs, account, now);
        }
        // One question asks, and the others stay where they are until it is answered.
        if may_knock
            && let Choice::Send { account, .. } = choice
            && state
                .shares
                .get(&account)
                .and_then(|s| s.extra_until)
                .is_some_and(|until| until > now)
        {
            state.extra_asked_at.insert(account, now);
        }
        choice
    }

    pub(crate) fn has_model(&self, account: AccountId, model: &str) -> bool {
        let accounts = locked(&self.state).for_the_rule();
        accounts
            .iter()
            .find(|a| a.id == account)
            .is_some_and(|a| decide::has_model(a, model, &accounts))
    }

    // Whether an account that has not refused yet knows the model.
    pub(crate) fn may_know(&self, model: &str, claude_code: bool, refused: &[AccountId]) -> bool {
        let accounts = locked(&self.state).for_the_rule();
        accounts.iter().any(|a| {
            !a.paused
                && !refused.contains(&a.id)
                && decide::may_serve(a.kind, claude_code)
                && decide::has_model(a, model, &accounts)
        })
    }

    pub(crate) fn without_model(&self, model: &str) -> Vec<AccountId> {
        let accounts = locked(&self.state).for_the_rule();
        accounts
            .iter()
            .filter(|a| !decide::has_model(a, model, &accounts))
            .map(|a| a.id)
            .collect()
    }

    pub(crate) fn is_back(&self, call: &Call<'_>) {
        let mut state = locked(&self.state);
        if decide::is_back(&mut state.outs, call) {
            self.save_outs(&state);
            drop(state);
            self.changed.notify_waiters();
        }
    }

    pub(crate) fn failed(&self, call: &Call<'_>, trouble: Trouble, words: Option<String>) {
        let mut state = locked(&self.state);
        let Some(out) = record(&mut state.outs, call, trouble, crate::now()) else {
            return;
        };
        if out.times == 0
            && let Some(account) = state.label(call.account)
        {
            self.write(Write::Event(
                out.since,
                Event::WentOut {
                    account,
                    reason: Reason {
                        why: out.why,
                        window_minutes: out.window_minutes,
                    },
                    model: out.model.clone(),
                    until: out.time_is_named.then_some(out.until),
                    words,
                },
            ));
        }
        self.save_outs(&state);
    }

    // Short troubles are not worth a write: they are over before the next start.
    fn save_outs(&self, state: &State) {
        let lasting: Vec<Out> = state
            .outs
            .iter()
            .filter(|out| !matches!(out.why, Why::Outage | Why::Silent))
            .cloned()
            .collect();
        self.write(Write::Outs(lasting));
    }

    pub(crate) fn saw(&self, account: AccountId, shares: Shares) {
        let mut state = locked(&self.state);
        let due = state
            .shares_saved_at
            .get(&account)
            .is_none_or(|at| shares.seen_at - at >= SHARES_SAVED_EVERY);
        if due {
            state.shares_saved_at.insert(account, shares.seen_at);
            self.write(Write::Shares(account, shares.clone()));
        }
        state.shares.insert(account, shares);
    }

    pub(crate) fn asks(&self, asked: &Asked<'_>, doing: Doing) {
        let Some(id) = asked.agent else {
            return;
        };
        let now = crate::now();
        let mut state = locked(&self.state);
        if state.working.len() >= FORGOTTEN_EVERY {
            state.forget_finished_agents(now);
        }
        let account = state.working.get(id).and_then(|w| w.account);
        state.working.insert(
            id.to_owned(),
            Working {
                computer: asked.computer.to_owned(),
                program: asked.program.to_owned(),
                model: asked.model.to_owned(),
                account,
                doing,
                at: now,
            },
        );
    }

    pub(crate) fn has_asked(&self, agent: &str) {
        if let Some(working) = locked(&self.state).working.get_mut(agent)
            && working.doing != Doing::Stopped
        {
            working.doing = Doing::Thinking;
            working.at = crate::now();
        }
    }

    // The answer has begun: from here on the conversation belongs to this account.
    pub(crate) fn belongs(&self, asked: &Asked<'_>, account: AccountId, sealed_from: usize) {
        let now = crate::now();
        let mut state = locked(&self.state);
        if let Some(working) = asked.agent.and_then(|id| state.working.get_mut(id)) {
            working.account = Some(account);
        }
        let Some(id) = asked.conversation else {
            return;
        };
        let next = Conversation {
            account,
            sealed_from,
            called_invalid: false,
            used_at: now,
        };
        self.keep(&mut state, id, next);
    }

    pub(crate) fn called_invalid(&self, id: &str, account: AccountId, sealed_from: usize) {
        let next = Conversation {
            account,
            sealed_from,
            called_invalid: true,
            used_at: crate::now(),
        };
        self.keep(&mut locked(&self.state), id, next);
    }

    fn keep(&self, state: &mut State, id: &str, next: Conversation) {
        let is_known = state.conversations.get(id).is_some_and(|old| {
            old.account == next.account
                && old.sealed_from == next.sealed_from
                && old.called_invalid == next.called_invalid
                && next.used_at - old.used_at < CONVERSATION_TOUCHED_EVERY
        });
        if !is_known {
            if state.conversations.len() % FORGOTTEN_EVERY == FORGOTTEN_EVERY - 1 {
                state
                    .conversations
                    .retain(|_, c| next.used_at - c.used_at < CONVERSATIONS_KEPT);
            }
            state.conversations.insert(id.to_owned(), next.clone());
            self.write(Write::Conversation(id.to_owned(), next));
        }
    }

    pub(crate) fn why_out(&self, account: AccountId, model: &str) -> Option<Reason> {
        let now = crate::now();
        locked(&self.state)
            .outs
            .iter()
            .find(|out| out.covers(account, model) && out.holds(now))
            .map(|out| Reason {
                why: out.why,
                window_minutes: out.window_minutes,
            })
    }

    pub(crate) fn went_out_since(&self, account: AccountId, since: i64) -> Option<Why> {
        locked(&self.state)
            .outs
            .iter()
            .find(|out| out.account == account && out.model.is_none() && out.since >= since)
            .map(|out| out.why)
    }

    pub(crate) fn answered(&self, call: &Call<'_>, answer: Answer) {
        let mut state = locked(&self.state);
        if !answered(&mut state.outs, call).is_empty() {
            self.save_outs(&state);
        }
        drop(state);
        if let (Some(conversation), Some(left)) = (&answer.conversation, &answer.left)
            && left.why.is_some()
        {
            self.write(Write::Moved {
                from: left.account.clone(),
                agent: Agent {
                    conversation: conversation.clone(),
                    program: answer.program.clone(),
                    account: Some(answer.account.clone()),
                    until: None,
                },
            });
        }
        self.write(Write::Answer(answer));
        self.changed.notify_waiters();
    }

    pub(crate) fn stopped(&self, asked: &Asked<'_>, back: Option<(i64, AccountId)>) {
        self.asks(asked, Doing::Stopped);
        let account = back.and_then(|(_, id)| locked(&self.state).label(id));
        self.write(Write::Stopped {
            at: crate::now(),
            agent: Agent {
                conversation: asked.agent.unwrap_or(asked.computer).to_owned(),
                program: asked.program.to_owned(),
                account,
                until: back.map(|(until, _)| until),
            },
        });
    }

    pub(crate) fn view(&self) -> View {
        let now = crate::now();
        let mut state = locked(&self.state);
        state.forget_finished_agents(now);
        View {
            now,
            accounts: state
                .accounts
                .iter()
                .map(|account| Seen {
                    shares: state.shares.get(&account.id).cloned(),
                    outs: state
                        .outs
                        .iter()
                        .filter(|out| out.account == account.id && still_stands(out, now))
                        .cloned()
                        .collect(),
                    account: Arc::clone(account),
                })
                .collect(),
            computers: state.computers.clone(),
            working: state.working.values().cloned().collect(),
            address: state.address.clone(),
        }
    }

    pub(crate) fn add_account(
        &self,
        name: &str,
        kind: Kind,
        sign_in: SignIn,
        other: Option<Other>,
    ) -> anyhow::Result<Arc<Account>> {
        let id = accounts::add_account(&locked(&self.db), name, kind, &sign_in, other.as_ref())?;
        let account = Arc::new(Account {
            id,
            name: name.to_owned(),
            kind,
            sign_in,
            other,
            paused: false,
        });
        locked(&self.state).accounts.push(Arc::clone(&account));
        self.settle()?;
        self.happened(Event::AccountAdded {
            account: account.label(),
        });
        self.changed.notify_waiters();
        Ok(account)
    }

    // The vendor has already forgotten the old sign-in, so the new one is written down at once and
    // used only when `settle` is through.
    pub(crate) fn write_down(&self, id: AccountId, sign_in: &SignIn) -> anyhow::Result<()> {
        Ok(accounts::save_sign_in(&locked(&self.db), id, sign_in)?)
    }

    pub(crate) fn settle(&self) -> anyhow::Result<()> {
        Ok(accounts::settle(&locked(&self.db))?)
    }

    pub(crate) fn renew(&self, id: AccountId, sign_in: SignIn) -> anyhow::Result<Arc<Account>> {
        self.write_down(id, &sign_in)?;
        self.settle()?;
        self.hold(id, sign_in)
    }

    pub(crate) fn hold(&self, id: AccountId, sign_in: SignIn) -> anyhow::Result<Arc<Account>> {
        self.edit(id, |account| account.sign_in = sign_in)
            .context("the account was removed meanwhile")
    }

    pub(crate) fn sign_in_again(&self, id: AccountId, sign_in: SignIn) -> anyhow::Result<()> {
        self.renew(id, sign_in)?;
        let mut state = locked(&self.state);
        state
            .outs
            .retain(|out| out.account != id || out.time_is_named);
        self.save_outs(&state);
        let label = state.label(id);
        drop(state);
        if let Some(account) = label {
            self.happened(Event::SignedInAgain { account });
        }
        self.changed.notify_waiters();
        Ok(())
    }

    fn edit(&self, id: AccountId, change: impl FnOnce(&mut Account)) -> Option<Arc<Account>> {
        let mut state = locked(&self.state);
        let slot = state.accounts.iter_mut().find(|a| a.id == id)?;
        change(Arc::make_mut(slot));
        Some(Arc::clone(slot))
    }

    pub(crate) fn rename(&self, id: AccountId, name: &str) -> anyhow::Result<()> {
        let from = self.account(id).map(|a| a.label());
        let account = self.edit(id, |account| name.clone_into(&mut account.name));
        if let (Some(from), Some(account)) = (from, account) {
            accounts::save_account(&locked(&self.db), &account)?;
            self.settle()?;
            self.write(Write::Renamed {
                from,
                to: account.label(),
            });
        }
        Ok(())
    }

    pub(crate) fn pause(&self, id: AccountId, paused: bool) -> anyhow::Result<()> {
        if let Some(account) = self.edit(id, |account| account.paused = paused) {
            accounts::save_account(&locked(&self.db), &account)?;
            self.settle()?;
            if !paused {
                // The owner wants it tried again. What the vendor named an end for stands, and
                // what is refused stays on the page until it answers.
                let now = crate::now();
                let mut state = locked(&self.state);
                for out in &mut state.outs {
                    if out.account == id && !out.time_is_named {
                        out.until = out.until.min(now);
                    }
                }
                self.save_outs(&state);
            }
            let account = account.label();
            self.happened(if paused {
                Event::Paused { account }
            } else {
                Event::Resumed { account }
            });
        }
        self.changed.notify_waiters();
        Ok(())
    }

    pub(crate) fn remove_account(&self, id: AccountId) -> anyhow::Result<()> {
        accounts::remove_account(&locked(&self.db), id)?;
        let mut state = locked(&self.state);
        let label = state.label(id);
        state.accounts.retain(|a| a.id != id);
        state.outs.retain(|out| out.account != id);
        state.shares.remove(&id);
        drop(state);
        self.settle()?;
        if let Some(account) = label {
            self.happened(Event::AccountRemoved { account });
        }
        self.changed.notify_waiters();
        Ok(())
    }

    pub(crate) fn add_computer(
        &self,
        wanted: &str,
        role: Role,
        key: &str,
        zone: Option<&str>,
    ) -> anyhow::Result<Computer> {
        // Held until the name is taken. The state is never locked while something is written,
        // because every question needs it.
        let db = locked(&self.db);
        let mut name = wanted.to_owned();
        let mut number = 1_usize;
        while locked(&self.state).computers.iter().any(|c| c.name == name) {
            number += 1;
            name = format!("{wanted} {number}");
        }
        let key_hash = hashed(key);
        let id = accounts::add_computer(&db, &name, role, key_hash, zone)?;
        let computer = Computer {
            id,
            name: name.clone(),
            role,
            key_hash,
            zone: zone.map(str::to_owned),
        };
        locked(&self.state).computers.push(computer.clone());
        drop(db);
        self.settle()?;
        self.happened(match role {
            Role::Computer => Event::Joined { computer: name },
            Role::Program => Event::KeyMade { computer: name },
            Role::Page => Event::MayLook { computer: name },
        });
        Ok(computer)
    }

    // The same computer with a new key, so that it does not stand there twice.
    pub(crate) fn join_again(
        &self,
        known: &Computer,
        key: &str,
        zone: Option<&str>,
    ) -> anyhow::Result<()> {
        let key_hash = hashed(key);
        accounts::replace_key(&locked(&self.db), known.id, key_hash, zone)?;
        for computer in &mut locked(&self.state).computers {
            if computer.id == known.id {
                computer.key_hash = key_hash;
                computer.zone = zone.map(str::to_owned);
            }
        }
        self.settle()?;
        self.happened(Event::Joined {
            computer: known.name.clone(),
        });
        Ok(())
    }

    pub(crate) fn is_in_zone(&self, id: i64, zone: &str) -> anyhow::Result<()> {
        let is_new = |c: &Computer| c.id == id && c.zone.as_deref() != Some(zone);
        if locked(&self.state).computers.iter().any(is_new) {
            accounts::save_zone(&locked(&self.db), id, zone)?;
            for computer in &mut locked(&self.state).computers {
                if computer.id == id {
                    computer.zone = Some(zone.to_owned());
                }
            }
        }
        Ok(())
    }

    pub(crate) fn shut_out(&self, id: i64) -> anyhow::Result<Option<Computer>> {
        accounts::remove_computer(&locked(&self.db), id)?;
        let mut state = locked(&self.state);
        let Some(at) = state.computers.iter().position(|c| c.id == id) else {
            return Ok(None);
        };
        let computer = state.computers.remove(at);
        state.working.retain(|_, w| w.computer != computer.name);
        drop(state);
        self.settle()?;
        self.happened(Event::ShutOut {
            computer: computer.name.clone(),
        });
        Ok(Some(computer))
    }

    pub(crate) fn is_reached_at(&self, address: &str) -> anyhow::Result<()> {
        let is_known = locked(&self.state).address.as_deref() == Some(address);
        if !is_known {
            accounts::save_address(&locked(&self.db), address)?;
            locked(&self.state).address = Some(address.to_owned());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
