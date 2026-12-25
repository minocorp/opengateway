use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;

use rusqlite::{Connection, OpenFlags, OptionalExtension as _, Row, params};
use serde::{Deserialize, Serialize};

use super::accounts::Shares;
use crate::decide::{AccountId, Out, Why};

const DAY: i64 = 86_400_000;
const CONVERSATIONS_KEPT: i64 = 30 * DAY;
const EVENTS_KEPT: i64 = 90 * DAY;
const ANSWERS_KEPT: i64 = 100_000;
const TIDY_EVERY: u32 = 2_000;
// Several seconds of them at full load. The queue takes the room for all at once, so it holds boxes.
const WAITING_WRITES: usize = 16_384;
const ONE_TROUBLE: i64 = 600_000;
const ONE_STOP: i64 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Conversation {
    pub(crate) account: AccountId,
    pub(crate) sealed_from: usize,
    pub(crate) called_invalid: bool,
    pub(crate) used_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) at: i64,
    pub(crate) computer: String,
    pub(crate) program: String,
    pub(crate) conversation: Option<String>,
    pub(crate) asked: String,
    pub(crate) answered: Option<String>,
    pub(crate) account: String,
    pub(crate) ms: i64,
    pub(crate) left: Option<Left>,
}

// The account the conversation was on before, and why it did not stay there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Left {
    pub(crate) account: String,
    pub(crate) why: Option<Reason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Reason {
    pub(crate) why: Why,
    pub(crate) window_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Event {
    WentOut {
        account: String,
        reason: Reason,
        model: Option<String>,
        until: Option<i64>,
        words: Option<String>,
    },
    Stopped {
        until: Option<i64>,
    },
    Failed(Failure),
    // An answer that had begun did not come to its end. The agent asks again by itself.
    BrokeOff(Failure),
    AccountAdded {
        account: String,
    },
    AccountRemoved {
        account: String,
    },
    SignedInAgain {
        account: String,
    },
    Paused {
        account: String,
    },
    Resumed {
        account: String,
    },
    Joined {
        computer: String,
    },
    MayLook {
        computer: String,
    },
    KeyMade {
        computer: String,
    },
    ShutOut {
        computer: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Failure {
    pub(crate) computer: String,
    pub(crate) program: String,
    pub(crate) model: String,
    pub(crate) account: String,
    pub(crate) status: u16,
    pub(crate) words: String,
    pub(crate) conversation: Option<String>,
}

// What one agent did because of an event: it went on with an account, or was told a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Agent {
    pub(crate) conversation: String,
    pub(crate) program: String,
    pub(crate) account: Option<String>,
    pub(crate) until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Happened {
    pub(crate) at: i64,
    pub(crate) event: Event,
    pub(crate) agents: Vec<Agent>,
    pub(crate) went_on_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Day {
    pub(crate) questions: i64,
    pub(crate) moved: i64,
    pub(crate) failed: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaidUse {
    pub(crate) account: String,
    pub(crate) questions: i64,
    pub(crate) last_at: i64,
    // Program and asked model, most questions first.
    pub(crate) asked_by: Vec<(String, String)>,
}

#[derive(Debug)]
pub(super) enum Write {
    Conversation(String, Conversation),
    Answer(Answer),
    Event(i64, Event),
    // An agent left an account that went out.
    Moved { from: String, agent: Agent },
    Stopped { at: i64, agent: Agent },
    Renamed { from: String, to: String },
    Outs(Vec<Out>),
    Shares(AccountId, Shares),
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS out (
  account INTEGER NOT NULL, model TEXT, until INTEGER NOT NULL, why TEXT NOT NULL,
  time_is_named INTEGER NOT NULL, window_minutes INTEGER, since INTEGER NOT NULL, times INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS shares (account INTEGER PRIMARY KEY, facts TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS conversation (
  id TEXT PRIMARY KEY, account INTEGER NOT NULL, sealed_from INTEGER NOT NULL,
  called_invalid INTEGER NOT NULL, used_at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS answer (
  id INTEGER PRIMARY KEY, at INTEGER NOT NULL, computer TEXT NOT NULL, program TEXT NOT NULL,
  conversation TEXT, asked TEXT NOT NULL, answered TEXT, account TEXT NOT NULL, ms INTEGER NOT NULL,
  tried TEXT, tried_why TEXT);
CREATE INDEX IF NOT EXISTS answer_at ON answer (at);
CREATE INDEX IF NOT EXISTS answer_account ON answer (account, at);
CREATE INDEX IF NOT EXISTS answer_conversation ON answer (conversation, at);
CREATE TABLE IF NOT EXISTS event (
  id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL, account TEXT, facts TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS event_at ON event (at);
CREATE TABLE IF NOT EXISTS agent (
  event INTEGER NOT NULL, conversation TEXT NOT NULL, program TEXT NOT NULL, account TEXT, until INTEGER,
  PRIMARY KEY (event, conversation)) WITHOUT ROWID;
";

fn json<T: Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn parsed<T: serde::de::DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

#[derive(Debug)]
pub(super) struct Writer {
    queue: SyncSender<Box<Write>>,
    thread: JoinHandle<()>,
}

impl Writer {
    // History may be deleted at any time, so a full queue or a full disk costs a line of it and
    // never a question.
    pub(super) fn send(&self, write: Write) {
        match self.queue.try_send(Box::new(write)) {
            Ok(()) | Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {}
        }
    }

    pub(super) fn finish(self) {
        drop(self.queue);
        if self.thread.join().is_err() {
            crate::note("the history could not be finished");
        }
    }
}

// What was learned from the vendors' answers and is worth knowing at the next start.
#[derive(Debug, Default)]
pub(super) struct Learned {
    pub(super) outs: Vec<Out>,
    pub(super) shares: HashMap<AccountId, Shares>,
    pub(super) conversations: HashMap<String, Conversation>,
}

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.execute_batch(SCHEMA)?;
    Ok(db)
}

fn load(path: &Path, now: i64) -> rusqlite::Result<(Connection, Learned)> {
    let db = connect(path)?;
    let learned = learned(&db, now)?;
    Ok((db, learned))
}

// A damaged history is put aside: it must not keep the agents from being answered.
fn load_or_start_anew(path: &Path, now: i64) -> anyhow::Result<(Connection, Learned)> {
    let error = match load(path, now) {
        Ok(loaded) => return Ok(loaded),
        Err(error) => error,
    };
    crate::note(format_args!(
        "{} cannot be read and is put aside as history.db.damaged: {error}",
        path.display()
    ));
    for end in ["", "-wal", "-shm"] {
        let of = |name: &str| path.with_file_name(format!("{name}{end}"));
        match std::fs::rename(of("history.db"), of("history.db.damaged")) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            Ok(()) | Err(_) => {}
        }
    }
    Ok(load(path, now)?)
}

pub(super) fn open(path: &Path, now: i64) -> anyhow::Result<(Writer, Learned)> {
    let (db, learned) = load_or_start_anew(path, now)?;
    let path = path.to_owned();
    let (queue, writes) = sync_channel(WAITING_WRITES);
    let thread = std::thread::Builder::new()
        .name("history".to_owned())
        .spawn(move || keep_writing(db, &path, &writes))?;
    Ok((Writer { queue, thread }, learned))
}

fn learned(db: &Connection, now: i64) -> rusqlite::Result<Learned> {
    // A refused sign-in is not over when its time is: see `still_stands`.
    let outs = db
        .prepare("SELECT * FROM out WHERE until > ?1 OR why IN ('\"sign_in\"', '\"refused\"')")?
        .query_map([now], |row| {
            let since = row.get("since")?;
            Ok(Out {
                account: row.get("account")?,
                model: row.get("model")?,
                until: row.get("until")?,
                why: parsed(&row.get::<_, String>("why")?)?,
                time_is_named: row.get("time_is_named")?,
                window_minutes: row.get("window_minutes")?,
                since,
                times: row.get("times")?,
                knocked_at: since,
                knocks: 0,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let shares = db
        .prepare("SELECT account, facts FROM shares")?
        .query_map([], |row| {
            Ok((row.get(0)?, parsed(&row.get::<_, String>(1)?)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let conversations = db
        .prepare("SELECT * FROM conversation WHERE used_at > ?1")?
        .query_map([now - CONVERSATIONS_KEPT], |row| {
            Ok((
                row.get("id")?,
                Conversation {
                    account: row.get("account")?,
                    sealed_from: usize::try_from(row.get::<_, i64>("sealed_from")?).unwrap_or(0),
                    called_invalid: row.get("called_invalid")?,
                    used_at: row.get("used_at")?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Learned {
        outs,
        shares,
        conversations,
    })
}

fn keep_writing(mut db: Connection, path: &Path, writes: &Receiver<Box<Write>>) {
    if let Err(error) = tidy(&db, crate::now()) {
        crate::note(format_args!("cannot tidy the history: {error}"));
    }
    let mut since_tidy = 0;
    while let Ok(first) = writes.recv() {
        let mut batch = vec![first];
        batch.extend(writes.try_iter().take(1_000));
        since_tidy += u32::try_from(batch.len()).unwrap_or(u32::MAX);
        // Somebody deleted it, which is allowed at any time.
        if !path.exists()
            && let Ok(new) = connect(path)
        {
            db = new;
        }
        let kept = apply(&mut db, &batch).and_then(|()| {
            if since_tidy < TIDY_EVERY {
                return Ok(());
            }
            since_tidy = 0;
            tidy(&db, crate::now())
        });
        if let Err(error) = kept {
            crate::note(format_args!("cannot write the history: {error}"));
        }
    }
}

fn apply(db: &mut Connection, batch: &[Box<Write>]) -> rusqlite::Result<()> {
    let db = db.transaction()?;
    for write in batch {
        match write.as_ref() {
            Write::Conversation(id, c) => {
                db.prepare_cached(
                    "INSERT OR REPLACE INTO conversation VALUES (?1, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![
                    id,
                    c.account,
                    i64::try_from(c.sealed_from).unwrap_or(i64::MAX),
                    c.called_invalid,
                    c.used_at
                ])?;
            }
            Write::Answer(a) => {
                let left = a.left.as_ref();
                db.prepare_cached(
                    "INSERT INTO answer (at, computer, program, conversation, asked, answered,
                       account, ms, tried, tried_why) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )?
                .execute(params![
                    a.at,
                    a.computer,
                    a.program,
                    a.conversation,
                    a.asked,
                    a.answered,
                    a.account,
                    a.ms,
                    left.map(|l| &l.account),
                    left.and_then(|l| l.why.as_ref()).map(json).transpose()?,
                ])?;
            }
            Write::Outs(outs) => {
                db.execute("DELETE FROM out", [])?;
                let mut insert =
                    db.prepare_cached("INSERT INTO out VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?;
                for out in outs {
                    insert.execute(params![
                        out.account,
                        out.model,
                        out.until,
                        json(&out.why)?,
                        out.time_is_named,
                        out.window_minutes,
                        out.since,
                        out.times,
                    ])?;
                }
            }
            Write::Shares(account, shares) => {
                db.prepare_cached("INSERT OR REPLACE INTO shares VALUES (?1, ?2)")?
                    .execute(params![account, json(shares)?])?;
            }
            Write::Event(at, event) => add_event(&db, *at, event)?,
            Write::Moved { from, agent } => {
                let event = db
                    .prepare_cached(
                        "SELECT id FROM event WHERE kind = 'went_out' AND account = ?1
                         ORDER BY at DESC, id DESC LIMIT 1",
                    )?
                    .query_row([from], |row| row.get(0))
                    .optional()?;
                if let Some(event) = event {
                    add_agent(&db, event, agent)?;
                }
            }
            Write::Stopped { at, agent } => {
                let event = last_stop(&db, *at)?;
                let event = if let Some(event) = event {
                    event
                } else {
                    add_event(&db, *at, &Event::Stopped { until: agent.until })?;
                    db.last_insert_rowid()
                };
                add_agent(&db, event, agent)?;
            }
            Write::Renamed { from, to } => {
                for (table, column) in [
                    ("answer", "account"),
                    ("answer", "tried"),
                    ("agent", "account"),
                    ("event", "account"),
                ] {
                    db.execute(
                        &format!("UPDATE {table} SET {column} = ?2 WHERE {column} = ?1"),
                        [from, to],
                    )?;
                }
                db.execute(
                    "UPDATE event SET facts = replace(facts, ?1, ?2)",
                    [json(from)?, json(to)?],
                )?;
            }
        }
    }
    db.commit()
}

fn account_of(event: &Event) -> Option<&str> {
    match event {
        Event::WentOut { account, .. }
        | Event::AccountAdded { account }
        | Event::AccountRemoved { account }
        | Event::SignedInAgain { account }
        | Event::Paused { account }
        | Event::Resumed { account } => Some(account),
        Event::Failed(failure) | Event::BrokeOff(failure) => Some(&failure.account),
        Event::Stopped { .. }
        | Event::Joined { .. }
        | Event::MayLook { .. }
        | Event::KeyMade { .. }
        | Event::ShutOut { .. } => None,
    }
}

fn kind_of(event: &Event) -> &'static str {
    match event {
        Event::WentOut { .. } => "went_out",
        Event::Stopped { .. } => "stopped",
        Event::Failed(_) => "failed",
        Event::BrokeOff(_) => "broke_off",
        Event::AccountAdded { .. }
        | Event::AccountRemoved { .. }
        | Event::SignedInAgain { .. }
        | Event::Paused { .. }
        | Event::Resumed { .. }
        | Event::Joined { .. }
        | Event::MayLook { .. }
        | Event::KeyMade { .. }
        | Event::ShutOut { .. } => "owner",
    }
}

fn add_event(db: &Connection, at: i64, event: &Event) -> rusqlite::Result<()> {
    // An account that stumbles every few seconds is one line, not a hundred.
    if let Event::WentOut {
        account, reason, ..
    } = event
        && matches!(reason.why, Why::Outage | Why::Silent)
    {
        let last: Option<(i64, String)> = db
            .prepare_cached(
                "SELECT at, facts FROM event WHERE kind = 'went_out' AND account = ?1
                 ORDER BY at DESC, id DESC LIMIT 1",
            )?
            .query_row([account], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        if let Some((last_at, facts)) = last
            && at - last_at < ONE_TROUBLE
            && matches!(parsed(&facts)?, Event::WentOut { reason: r, .. } if r.why == reason.why)
        {
            return Ok(());
        }
    }
    db.prepare_cached("INSERT INTO event (at, kind, account, facts) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![at, kind_of(event), account_of(event), json(event)?])
        .map(drop)
}

fn add_agent(db: &Connection, event: i64, agent: &Agent) -> rusqlite::Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO agent VALUES (?1, ?2, ?3, ?4, ?5)")?
        .execute(params![
            event,
            agent.conversation,
            agent.program,
            agent.account,
            agent.until
        ])
        .map(drop)
}

fn last_stop(db: &Connection, now: i64) -> rusqlite::Result<Option<i64>> {
    let last: Option<(i64, i64, String)> = db
        .prepare_cached(
            "SELECT id, at, facts FROM event WHERE kind = 'stopped' ORDER BY at DESC, id DESC LIMIT 1",
        )?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .optional()?;
    let Some((id, at, facts)) = last else {
        return Ok(None);
    };
    let until = if let Event::Stopped { until } = parsed(&facts)? {
        until
    } else {
        None
    };
    Ok((now < until.unwrap_or(at + ONE_STOP)).then_some(id))
}

fn tidy(db: &Connection, now: i64) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM answer WHERE at <= (SELECT at FROM answer ORDER BY at DESC LIMIT 1 OFFSET ?1)",
        [ANSWERS_KEPT],
    )?;
    db.execute("DELETE FROM event WHERE at < ?1", [now - EVENTS_KEPT])?;
    db.execute(
        "DELETE FROM agent WHERE event NOT IN (SELECT id FROM event)",
        [],
    )?;
    db.execute(
        "DELETE FROM conversation WHERE used_at < ?1",
        [now - CONVERSATIONS_KEPT],
    )?;
    let pages = |name| db.pragma_query_value(None, name, |row| row.get::<_, i64>(0));
    if pages("freelist_count")? * 2 > pages("page_count")?.max(4_096) {
        db.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct History {
    path: PathBuf,
}

impl History {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub(crate) fn read(&self) -> rusqlite::Result<Reader> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = match Connection::open_with_flags(&self.path, flags) {
            // It may be deleted at any time and is there again after the next write.
            Err(_) if !self.path.exists() => {
                let empty = Connection::open_in_memory()?;
                empty.execute_batch(SCHEMA)?;
                empty
            }
            opened => opened?,
        };
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Reader(db))
    }
}

#[derive(Debug)]
pub(crate) struct Reader(Connection);

fn answer(row: &Row<'_>) -> rusqlite::Result<Answer> {
    let why: Option<String> = row.get("tried_why")?;
    let why = why.as_deref().map(parsed).transpose()?;
    Ok(Answer {
        at: row.get("at")?,
        computer: row.get("computer")?,
        program: row.get("program")?,
        conversation: row.get("conversation")?,
        asked: row.get("asked")?,
        answered: row.get("answered")?,
        account: row.get("account")?,
        ms: row.get("ms")?,
        left: row
            .get::<_, Option<String>>("tried")?
            .map(|account| Left { account, why }),
    })
}

impl Reader {
    pub(crate) fn day(&self, from: i64, to: i64) -> rusqlite::Result<Day> {
        let (questions, moved) = self.0.query_row(
            "SELECT count(*), count(tried_why) FROM answer WHERE at >= ?1 AND at < ?2",
            [from, to],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let failed = self.0.query_row(
            "SELECT count(*) FROM event WHERE kind IN ('failed', 'stopped') AND at >= ?1 AND at < ?2",
            [from, to],
            |row| row.get(0),
        )?;
        Ok(Day {
            questions,
            moved,
            failed,
        })
    }

    pub(crate) fn paid_use(&self, account: &str, from: i64) -> rusqlite::Result<Option<PaidUse>> {
        let last_at: Option<i64> = self.0.query_row(
            "SELECT max(at) FROM answer WHERE account = ?1",
            [account],
            |row| row.get(0),
        )?;
        let Some(last_at) = last_at else {
            return Ok(None);
        };
        let asked_by: Vec<(String, String, i64)> = self
            .0
            .prepare(
                "SELECT program, asked, count(*) AS n FROM answer WHERE account = ?1 AND at >= ?2
                 GROUP BY program, asked ORDER BY n DESC",
            )?
            .query_map(params![account, from], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(PaidUse {
            account: account.to_owned(),
            questions: asked_by.iter().map(|(.., n)| n).sum(),
            last_at,
            asked_by: asked_by.into_iter().map(|(p, m, _)| (p, m)).collect(),
        }))
    }

    pub(crate) fn last_answer_of(
        &self,
        computer: &str,
        program: &str,
        from: i64,
    ) -> rusqlite::Result<Option<Answer>> {
        self.0
            .query_row(
                "SELECT * FROM answer WHERE computer = ?1 AND program = ?2 AND at >= ?3
                 ORDER BY at DESC LIMIT 1",
                params![computer, program, from],
                answer,
            )
            .optional()
    }

    pub(crate) fn answers(
        &self,
        before: i64,
        most: usize,
        wanted: impl Fn(&Answer) -> bool,
    ) -> rusqlite::Result<Vec<Answer>> {
        let mut found = Vec::new();
        let mut query = self
            .0
            .prepare("SELECT * FROM answer WHERE at < ?1 ORDER BY at DESC, id DESC")?;
        let mut rows = query.query([before])?;
        while found.len() < most
            && let Some(row) = rows.next()?
        {
            let answer = answer(row)?;
            if wanted(&answer) {
                found.push(answer);
            }
        }
        Ok(found)
    }

    pub(crate) fn happened(&self) -> rusqlite::Result<Vec<Happened>> {
        let mut agents: HashMap<i64, Vec<Agent>> = HashMap::new();
        let mut query = self.0.prepare("SELECT * FROM agent")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            agents.entry(row.get("event")?).or_default().push(Agent {
                conversation: row.get("conversation")?,
                program: row.get("program")?,
                account: row.get("account")?,
                until: row.get("until")?,
            });
        }
        let events: Vec<(i64, i64, String)> = self
            .0
            .prepare("SELECT id, at, facts FROM event ORDER BY at DESC, id DESC")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        events
            .into_iter()
            .map(|(id, at, facts)| {
                let event: Event = parsed(&facts)?;
                let went_on_at = if let Event::Failed(failure) | Event::BrokeOff(failure) = &event
                    && let Some(conversation) = &failure.conversation
                {
                    self.0.query_row(
                        "SELECT min(at) FROM answer WHERE conversation = ?1 AND at > ?2",
                        params![conversation, at],
                        |row| row.get(0),
                    )?
                } else {
                    None
                };
                Ok(Happened {
                    at,
                    event,
                    agents: agents.remove(&id).unwrap_or_default(),
                    went_on_at,
                })
            })
            .collect()
    }
}
