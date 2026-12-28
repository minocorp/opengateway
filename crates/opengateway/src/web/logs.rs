use std::collections::HashMap;
use std::convert::Infallible;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse as _, Response};
use futures_util::stream;
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;

use super::{Web, auth, error_json, failure};
use crate::id::{AccountId, KeyId};
use crate::ops;
use crate::ops::log::Filter;
use crate::store::LogRow;

const PAGE_ROWS: usize = 100;
const SCAN_CHUNK: u32 = 1000;
const SCAN_LIMIT: usize = if cfg!(test) { 3_000 } else { 50_000 };
const SESSION_ROWS: u32 = 1000;
const NEIGHBOURS: usize = 4;
const SSE_AUTH_RECHECK: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    All,
    Errors,
    Limits,
}

const OUTCOMES: [Outcome; 3] = [Outcome::All, Outcome::Errors, Outcome::Limits];

impl Outcome {
    fn parse(text: Option<&str>) -> Self {
        OUTCOMES
            .into_iter()
            .find(|outcome| Some(outcome.query()) == text)
            .unwrap_or(Self::All)
    }

    fn query(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Errors => "error",
            Self::Limits => "limit",
        }
    }

    fn matches(self, row: &LogRow) -> bool {
        match self {
            Self::All => true,
            Self::Errors => kind(row) == Kind::Error,
            Self::Limits => kind(row) == Kind::Limit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ok,
    Limit,
    Capability,
    Error,
}

fn kind(row: &LogRow) -> Kind {
    if row.reason == "limit" {
        Kind::Limit
    } else if row.is_capability_negotiation() {
        Kind::Capability
    } else if row.status >= 400 || row.error.is_some() {
        Kind::Error
    } else {
        Kind::Ok
    }
}

fn tone_of(row: &LogRow) -> &'static str {
    match kind(row) {
        Kind::Ok => "ok",
        Kind::Limit => "warn",
        Kind::Capability => "idle",
        Kind::Error => "bad",
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct LogItem {
    pub(super) id: i64,
    pub(super) ts: i64,
    pub(super) key_id: Option<KeyId>,
    pub(super) key: Option<String>,
    pub(super) key_deleted: bool,
    pub(super) session: Option<String>,
    pub(super) api: String,
    pub(super) model: String,
    pub(super) requested_model: Option<String>,
    pub(super) account_id: Option<AccountId>,
    pub(super) account: Option<String>,
    pub(super) account_deleted: bool,
    pub(super) reason: String,
    pub(super) status: u16,
    pub(super) tone: &'static str,
    pub(super) error: Option<String>,
    pub(super) note: Option<String>,
    pub(super) input: Option<i64>,
    pub(super) cache_read: Option<i64>,
    pub(super) cache_write: Option<i64>,
    pub(super) output: Option<i64>,
    pub(super) reasoning_tokens: Option<i64>,
    pub(super) duration_ms: i64,
    pub(super) ttft_ms: Option<i64>,
    pub(super) cost_usd: Option<f64>,
    pub(super) estimated_value_usd: Option<f64>,
    pub(super) cache_status: Option<String>,
}

impl From<&LogRow> for LogItem {
    fn from(row: &LogRow) -> Self {
        Self {
            id: row.id,
            ts: row.ts,
            key_id: row.key_id.clone(),
            key: row.key.clone(),
            key_deleted: row.key_deleted,
            session: row.session.clone(),
            api: row.api.clone(),
            model: row.model.clone(),
            requested_model: row.requested_model.clone(),
            account_id: row.account_id.clone(),
            account: row.account.clone(),
            account_deleted: row.account_deleted,
            reason: row.reason.clone(),
            status: row.status,
            tone: tone_of(row),
            error: row.error.clone(),
            note: row.note.clone(),
            input: row.input,
            cache_read: row.cache_read,
            cache_write: row.cache_write,
            output: row.output,
            reasoning_tokens: row.reasoning_tokens,
            duration_ms: row.duration_ms,
            ttft_ms: row.ttft_ms,
            cost_usd: row.cost_usd,
            estimated_value_usd: row.estimated_value_usd,
            cache_status: row.cache_status.clone(),
        }
    }
}

#[derive(Serialize)]
struct LogsBody {
    rows: Vec<LogItem>,
    next_before: Option<i64>,
    scanned_out: bool,
    latest_id: i64,
}

struct Scan {
    rows: Vec<LogRow>,
    next: Option<i64>,
    gave_up: bool,
}

struct LogQuery {
    filter: Filter,
    outcome: Outcome,
    account_id: Option<AccountId>,
    account: Option<String>,
    key_id: Option<KeyId>,
    key: Option<String>,
    model: Option<String>,
    api: Option<String>,
}

impl LogQuery {
    fn from_params(query: &HashMap<String, String>) -> Self {
        let q = query.get("q").map_or_default(String::as_str);
        let param = |name: &str| {
            query
                .get(name)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Self {
            filter: Filter::parse_loose(q),
            outcome: Outcome::parse(query.get("outcome").map(String::as_str)),
            account_id: param("account_id").map(AccountId::from_stored),
            account: param("account"),
            key_id: param("key_id").map(KeyId::from_stored),
            key: param("key"),
            model: param("model"),
            api: param("api"),
        }
    }

    fn is_filtered(&self) -> bool {
        !self.filter.is_empty()
            || self.outcome != Outcome::All
            || self.account_id.is_some()
            || self.account.is_some()
            || self.key_id.is_some()
            || self.key.is_some()
            || self.model.is_some()
            || self.api.is_some()
    }

    fn matches(&self, row: &LogRow) -> bool {
        if !self.filter.matches(row) || !self.outcome.matches(row) {
            return false;
        }
        if let Some(account_id) = &self.account_id
            && row.account_id.as_ref() != Some(account_id)
        {
            return false;
        }
        if let Some(account) = &self.account
            && row.account.as_deref() != Some(account.as_str())
        {
            return false;
        }
        if let Some(key_id) = &self.key_id
            && row.key_id.as_ref() != Some(key_id)
        {
            return false;
        }
        if let Some(key) = &self.key
            && row.key.as_deref() != Some(key.as_str())
        {
            return false;
        }
        if let Some(model) = &self.model
            && row.model != *model
            && crate::select::parse_model(&row.model).id != model.as_str()
        {
            return false;
        }
        if let Some(api) = &self.api
            && !row.api.eq_ignore_ascii_case(api)
        {
            return false;
        }
        true
    }
}

pub(super) async fn list(
    State(web): State<Web>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let log_query = LogQuery::from_params(&query);
    let before = query
        .get("before")
        .and_then(|text| text.parse::<i64>().ok());
    let after = query.get("after").and_then(|text| text.parse::<i64>().ok());
    let filtered = log_query.is_filtered();

    if let Some(after_id) = after {
        let loaded = ops::with_store(&web.0.home, move |store| {
            let rows = store.log_after(after_id, SCAN_CHUNK)?;
            Ok(rows)
        })
        .await;
        let rows = match loaded {
            Ok(rows) => rows,
            Err(error) => return failure(&error),
        };
        let latest_id = rows.last().map_or(after_id, |row| row.id);
        let matched: Vec<LogItem> = rows
            .iter()
            .rev()
            .filter(|row| log_query.matches(row))
            .take(PAGE_ROWS)
            .map(LogItem::from)
            .collect();
        return Json(LogsBody {
            rows: matched,
            next_before: None,
            scanned_out: false,
            latest_id,
        })
        .into_response();
    }

    let start = before.unwrap_or(i64::MAX);
    let chunk_rows = if filtered {
        SCAN_CHUNK
    } else {
        u32::try_from(PAGE_ROWS + 1).unwrap_or(SCAN_CHUNK)
    };
    let scan = ops::with_store(&web.0.home, move |store| {
        let mut found: Vec<LogRow> = Vec::new();
        let mut cursor = start;
        let mut scanned = 0;
        loop {
            let chunk = store.log_before(cursor, chunk_rows)?;
            if chunk.is_empty() {
                return Ok(Scan {
                    rows: found,
                    next: None,
                    gave_up: false,
                });
            }
            for row in chunk {
                cursor = row.id;
                scanned += 1;
                if log_query.matches(&row) {
                    if found.len() == PAGE_ROWS {
                        let next = found.last().map(|last| last.id);
                        return Ok(Scan {
                            rows: found,
                            next,
                            gave_up: false,
                        });
                    }
                    found.push(row);
                }
                if scanned >= SCAN_LIMIT {
                    return Ok(Scan {
                        rows: found,
                        next: Some(cursor),
                        gave_up: true,
                    });
                }
            }
        }
    })
    .await;
    let scan = match scan {
        Ok(scan) => scan,
        Err(error) => return failure(&error),
    };
    let latest_id = scan.rows.first().map_or(0, |row| row.id);
    Json(LogsBody {
        rows: scan.rows.iter().map(LogItem::from).collect(),
        next_before: scan.next,
        scanned_out: scan.gave_up,
        latest_id,
    })
    .into_response()
}

struct StreamState {
    web: Web,
    headers: HeaderMap,
    query: LogQuery,
    rx: tokio::sync::broadcast::Receiver<LogRow>,
    shutdown: tokio::sync::watch::Receiver<bool>,
    tick: tokio::time::Interval,
    backlog: std::collections::VecDeque<LogRow>,
}

pub(super) async fn stream(
    State(web): State<Web>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let log_query = LogQuery::from_params(&query);
    let after = query.get("after").and_then(|text| text.parse::<i64>().ok());
    let rx = web.0.log_events.subscribe();
    let shutdown = web.0.shutdown.clone();
    let backlog = if let Some(after_id) = after {
        ops::with_store(&web.0.home, move |store| store.log_after(after_id, 200))
            .await
            .unwrap_or_default()
            .into()
    } else {
        std::collections::VecDeque::new()
    };
    let mut tick = tokio::time::interval(SSE_AUTH_RECHECK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let init = StreamState {
        web,
        headers,
        query: log_query,
        rx,
        shutdown,
        tick,
        backlog,
    };

    let body = stream::unfold(init, |mut st| async move {
        loop {
            if let Some(row) = st.backlog.pop_front() {
                if st.query.matches(&row)
                    && let Ok(json) = serde_json::to_string(&LogItem::from(&row))
                {
                    return Some((
                        Ok::<Event, Infallible>(Event::default().event("log").data(json)),
                        st,
                    ));
                }
                continue;
            }
            if *st.shutdown.borrow() {
                return None;
            }
            tokio::select! {
                changed = st.shutdown.changed() => {
                    if changed.is_err() || *st.shutdown.borrow() {
                        return None;
                    }
                }
                _ = st.tick.tick() => {
                    match auth::is_authorized(&st.web, &st.headers).await {
                        Ok(true) => {
                            return Some((Ok(Event::default().event("ping").data("ok")), st));
                        }
                        Ok(false) | Err(_) => return None,
                    }
                }
                recv = st.rx.recv() => match recv {
                    Ok(row) => {
                        if st.query.matches(&row)
                            && let Ok(json) = serde_json::to_string(&LogItem::from(&row))
                        {
                            return Some((Ok(Event::default().event("log").data(json)), st));
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        return Some((Ok(Event::default().event("resync").data("1")), st));
                    }
                    Err(RecvError::Closed) => return None,
                }
            }
        }
    });

    let mut response = Sse::new(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    response
}

#[derive(Serialize)]
struct RequestDetail {
    request: LogItem,
    neighbours: Vec<LogItem>,
    session_turns: Vec<SessionTurn>,
}

#[derive(Serialize)]
struct SessionTurn {
    id: i64,
    ts: i64,
    account: Option<String>,
    reason: String,
    status: u16,
    tone: &'static str,
    input: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    duration_ms: i64,
    moved_from: Option<String>,
}

pub(super) async fn request(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<i64>() else {
        return error_json(StatusCode::NOT_FOUND, "request not found");
    };
    let loaded = ops::with_store(&web.0.home, move |store| {
        let Some(row) = store.log_row(id)? else {
            return Ok(None);
        };
        let session = match &row.session {
            Some(session) => store.log_session(session, SESSION_ROWS)?,
            None => Vec::new(),
        };
        Ok(Some((row, session)))
    })
    .await;
    let (row, session) = match loaded {
        Ok(Some(found)) => found,
        Ok(None) => return error_json(StatusCode::NOT_FOUND, "request not found"),
        Err(error) => return failure(&error),
    };
    let position = session.iter().position(|other| other.id == row.id);
    let neighbours = position.map_or_else(Vec::new, |index| {
        let first = index.saturating_sub(NEIGHBOURS);
        session
            .iter()
            .skip(first)
            .take(NEIGHBOURS * 2 + 1)
            .map(LogItem::from)
            .collect()
    });
    let (session_turns, _, _) = build_turns(&session);
    Json(RequestDetail {
        request: LogItem::from(&row),
        neighbours,
        session_turns,
    })
    .into_response()
}

#[derive(Serialize)]
struct SessionDetail {
    id: String,
    requests: usize,
    first_ts: i64,
    last_ts: i64,
    key: Option<String>,
    accounts: Vec<String>,
    moves: usize,
    cache_ratio: Option<f64>,
    truncated: bool,
    turns: Vec<SessionTurn>,
}

pub(super) async fn session(State(web): State<Web>, Path(id): Path<String>) -> Response {
    let wanted = id.clone();
    let rows = match ops::with_store(&web.0.home, move |store| {
        store.log_session(&wanted, SESSION_ROWS)
    })
    .await
    {
        Ok(rows) => rows,
        Err(error) => return failure(&error),
    };
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return error_json(StatusCode::NOT_FOUND, "session not found");
    };
    let (turns, accounts, moves) = build_turns(&rows);
    let read: i64 = rows.iter().filter_map(|row| row.cache_read).sum();
    let input: i64 = rows
        .iter()
        .map(|row| {
            row.input.unwrap_or_default()
                + row.cache_read.unwrap_or_default()
                + row.cache_write.unwrap_or_default()
        })
        .sum();
    let cache_ratio = (input > 0).then(|| super::zone::float(read) / super::zone::float(input));
    Json(SessionDetail {
        id,
        requests: rows.len(),
        first_ts: first.ts,
        last_ts: last.ts,
        key: last.key.clone(),
        accounts,
        moves,
        cache_ratio,
        truncated: rows.len() >= usize::try_from(SESSION_ROWS).unwrap_or(usize::MAX),
        turns,
    })
    .into_response()
}

fn build_turns(rows: &[LogRow]) -> (Vec<SessionTurn>, Vec<String>, usize) {
    let mut accounts: Vec<String> = Vec::new();
    let mut moves = 0;
    let mut previous: Option<(Option<&AccountId>, &str)> = None;
    let mut turns = Vec::with_capacity(rows.len());
    for row in rows {
        let current = row
            .account
            .as_deref()
            .map(|name| (row.account_id.as_ref(), name));
        let moved_from = match (previous, current) {
            (Some((prev_id, prev_name)), Some((cur_id, cur_name))) => {
                let same = match (prev_id, cur_id) {
                    (Some(a), Some(b)) => a == b,
                    _ => prev_name == cur_name,
                };
                if same {
                    None
                } else {
                    moves += 1;
                    Some(prev_name.to_owned())
                }
            }
            _ => None,
        };
        if let Some((cur_id, cur_name)) = current {
            if !accounts.iter().any(|known| known == cur_name) {
                accounts.push(cur_name.to_owned());
            }
            previous = Some((cur_id, cur_name));
        }
        let tone = tone_of(row);
        turns.push(SessionTurn {
            id: row.id,
            ts: row.ts,
            account: row.account.clone(),
            reason: row.reason.clone(),
            status: row.status,
            tone,
            input: row.input.unwrap_or_default(),
            cache_read: row.cache_read.unwrap_or_default(),
            cache_write: row.cache_write.unwrap_or_default(),
            output: row.output.unwrap_or_default(),
            duration_ms: row.duration_ms,
            moved_from,
        });
    }
    (turns, accounts, moves)
}
