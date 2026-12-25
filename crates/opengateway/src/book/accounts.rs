use std::fmt;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, Row, params};
use serde::{Deserialize, Serialize};

use crate::decide::{AccountId, Kind};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Secret(String);

impl Secret {
    pub(crate) fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignIn {
    pub(crate) token: Secret,
    pub(crate) refresh: Option<Secret>,
    pub(crate) expires_at: Option<i64>,
    // Who the vendor says this is. The same person's plan signed in twice is one account.
    pub(crate) identity: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Account {
    pub(crate) id: AccountId,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) sign_in: SignIn,
    pub(crate) other: Option<Other>,
    pub(crate) paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Other {
    pub(crate) vendor: String,
    pub(crate) address: String,
    pub(crate) models: Vec<String>,
    pub(crate) steps_in_with: String,
    pub(crate) reads: u64,
}

impl Account {
    pub(crate) fn label(&self) -> String {
        let vendor = match self.kind {
            Kind::ClaudePlan => "Claude",
            Kind::ChatGptPlan => "ChatGPT",
            Kind::AnthropicKey => "Anthropic key",
            Kind::OpenAiKey => "OpenAI key",
            Kind::OtherPlan | Kind::OtherKey => self
                .other
                .as_ref()
                .map_or("Another plan", |other| other.vendor.as_str()),
        };
        format!("{vendor} {}", self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Role {
    Computer,
    Program,
    Page,
}

#[derive(Debug, Clone)]
pub(crate) struct Computer {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) role: Role,
    pub(crate) key_hash: [u8; 32],
    pub(crate) zone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub(crate) struct Share {
    pub(crate) window_minutes: u32,
    pub(crate) left: u8,
    pub(crate) ends_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
pub(crate) struct Shares {
    pub(crate) windows: Vec<Share>,
    pub(crate) extra_until: Option<i64>,
    pub(crate) seen_at: i64,
}

#[derive(Debug, Default)]
pub(super) struct Loaded {
    pub(super) accounts: Vec<Account>,
    pub(super) computers: Vec<Computer>,
    pub(super) address: Option<String>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS account (
  id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, kind TEXT NOT NULL, other TEXT,
  token TEXT NOT NULL, refresh TEXT, expires_at INTEGER, identity TEXT,
  paused INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS computer (
  id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, role TEXT NOT NULL,
  key_hash BLOB NOT NULL UNIQUE, zone TEXT);
CREATE TABLE IF NOT EXISTS address (one INTEGER PRIMARY KEY CHECK (one = 1), url TEXT NOT NULL);
";

fn word<T: Serialize>(value: T) -> rusqlite::Result<String> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(word)) => Ok(word),
        Ok(_) => Err(rusqlite::Error::InvalidQuery),
        Err(error) => Err(rusqlite::Error::ToSqlConversionFailure(Box::new(error))),
    }
}

fn json<T: Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn parsed<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: &str) -> rusqlite::Result<T> {
    let text: String = row.get(column)?;
    serde_json::from_str(&text)
        .or_else(|_| serde_json::from_value(serde_json::Value::String(text)))
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

fn parsed_if_any<T: serde::de::DeserializeOwned>(
    row: &Row<'_>,
    column: &str,
) -> rusqlite::Result<Option<T>> {
    match row.get::<_, Option<String>>(column)? {
        Some(_) => parsed(row, column).map(Some),
        None => Ok(None),
    }
}

pub(super) fn open(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.execute_batch(SCHEMA)?;
    Ok(db)
}

// A commit reaches the system within microseconds and survives the end of this process. This makes
// it survive the end of the machine, which takes milliseconds.
pub(super) fn settle(db: &Connection) -> rusqlite::Result<()> {
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    db.prepare(sql)?.query_map([], read)?.collect()
}

pub(super) fn load(db: &Connection) -> rusqlite::Result<Loaded> {
    Ok(Loaded {
        accounts: rows(db, "SELECT * FROM account ORDER BY id", |row| {
            Ok(Account {
                id: row.get("id")?,
                name: row.get("name")?,
                kind: parsed(row, "kind")?,
                sign_in: SignIn {
                    token: Secret(row.get("token")?),
                    refresh: row.get::<_, Option<String>>("refresh")?.map(Secret),
                    expires_at: row.get("expires_at")?,
                    identity: row.get("identity")?,
                },
                other: parsed_if_any(row, "other")?,
                paused: row.get("paused")?,
            })
        })?,
        computers: rows(db, "SELECT * FROM computer ORDER BY id", |row| {
            Ok(Computer {
                id: row.get("id")?,
                name: row.get("name")?,
                role: parsed(row, "role")?,
                key_hash: row.get("key_hash")?,
                zone: row.get("zone")?,
            })
        })?,
        address: db
            .query_row("SELECT url FROM address", [], |row| row.get(0))
            .optional()?,
    })
}

pub(super) fn add_account(
    db: &Connection,
    name: &str,
    kind: Kind,
    sign_in: &SignIn,
    other: Option<&Other>,
) -> rusqlite::Result<AccountId> {
    db.execute(
        "INSERT INTO account (name, kind, other, token, refresh, expires_at, identity)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            name,
            word(kind)?,
            other.map(json).transpose()?,
            sign_in.token.expose(),
            sign_in.refresh.as_ref().map(Secret::expose),
            sign_in.expires_at,
            sign_in.identity,
        ],
    )?;
    Ok(db.last_insert_rowid())
}

pub(super) fn save_sign_in(
    db: &Connection,
    id: AccountId,
    sign_in: &SignIn,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE account SET token = ?2, refresh = ?3, expires_at = ?4, identity = ?5 WHERE id = ?1",
        params![
            id,
            sign_in.token.expose(),
            sign_in.refresh.as_ref().map(Secret::expose),
            sign_in.expires_at,
            sign_in.identity,
        ],
    )
    .map(drop)
}

pub(super) fn save_account(db: &Connection, account: &Account) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE account SET name = ?2, paused = ?3 WHERE id = ?1",
        params![account.id, account.name, account.paused],
    )
    .map(drop)
}

pub(super) fn remove_account(db: &Connection, id: AccountId) -> rusqlite::Result<()> {
    db.execute("DELETE FROM account WHERE id = ?1", [id])
        .map(drop)
}

pub(super) fn add_computer(
    db: &Connection,
    name: &str,
    role: Role,
    key_hash: [u8; 32],
    zone: Option<&str>,
) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO computer (name, role, key_hash, zone) VALUES (?1, ?2, ?3, ?4)",
        params![name, word(role)?, key_hash, zone],
    )?;
    Ok(db.last_insert_rowid())
}

pub(super) fn replace_key(
    db: &Connection,
    id: i64,
    key_hash: [u8; 32],
    zone: Option<&str>,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE computer SET key_hash = ?2, zone = ?3 WHERE id = ?1",
        params![id, key_hash, zone],
    )
    .map(drop)
}

pub(super) fn save_zone(db: &Connection, id: i64, zone: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE computer SET zone = ?2 WHERE id = ?1",
        params![id, zone],
    )
    .map(drop)
}

pub(super) fn remove_computer(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM computer WHERE id = ?1", [id])
        .map(drop)
}

pub(super) fn save_address(db: &Connection, url: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO address VALUES (1, ?1) ON CONFLICT DO UPDATE SET url = ?1",
        [url],
    )
    .map(drop)
}
