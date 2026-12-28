use std::collections::HashMap;

use rusqlite::{Connection, TransactionBehavior, params};

use super::{Error, Result};
use crate::clock;
use crate::id::{AccountId, KeyId};

pub(super) const LATEST_VERSION: i64 = 3;

const SCHEMA_V3: &str = "
CREATE TABLE IF NOT EXISTS accounts (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    provider TEXT NOT NULL,
    method TEXT NOT NULL,
    secret TEXT,
    state TEXT NOT NULL DEFAULT 'active',
    inactive_reason TEXT,
    usage TEXT,
    usage_at INTEGER,
    usage_error TEXT,
    usage_error_at INTEGER,
    created_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS accounts_active_name
    ON accounts (name) WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS account_blocks (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    reset_at INTEGER,
    reason TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, scope)
);

CREATE TABLE IF NOT EXISTS keys (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    hash TEXT UNIQUE,
    policy TEXT,
    expires_at INTEGER,
    created_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS keys_active_name
    ON keys (name) WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS catalog (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    caps TEXT NOT NULL,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, model)
);

CREATE TABLE IF NOT EXISTS log (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    key_id TEXT REFERENCES keys(id),
    key_name TEXT,
    session TEXT,
    api TEXT NOT NULL,
    model TEXT NOT NULL,
    requested_model TEXT,
    account_id TEXT REFERENCES accounts(id),
    account_name TEXT,
    reason TEXT NOT NULL,
    status INTEGER NOT NULL,
    error TEXT,
    note TEXT,
    input INTEGER,
    cache_read INTEGER,
    cache_write INTEGER,
    output INTEGER,
    reasoning_tokens INTEGER,
    ttft_ms INTEGER,
    cost_usd REAL,
    estimated_value_usd REAL,
    cache_status TEXT,
    duration_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS log_ts ON log (ts);
CREATE INDEX IF NOT EXISTS log_key ON log (key_id, ts);
CREATE INDEX IF NOT EXISTS log_account ON log (account_id, ts);
CREATE INDEX IF NOT EXISTS log_session ON log (session, id);

CREATE TABLE IF NOT EXISTS usage_history (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    at INTEGER NOT NULL,
    used REAL NOT NULL,
    reset_at INTEGER
);
CREATE INDEX IF NOT EXISTS usage_history_window ON usage_history (account_id, label, at);

CREATE TABLE IF NOT EXISTS resources (
    resource_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    key_id TEXT REFERENCES keys(id),
    model TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    PRIMARY KEY (kind, resource_id)
);
CREATE INDEX IF NOT EXISTS resources_account ON resources (account_id);

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

const V1_STAGING: &str = "
CREATE TABLE accounts_v1 (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    provider TEXT NOT NULL,
    method TEXT NOT NULL,
    secret TEXT,
    state TEXT NOT NULL DEFAULT 'active',
    inactive_reason TEXT,
    usage TEXT,
    usage_at INTEGER,
    created_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE TABLE account_blocks_v1 (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    scope TEXT NOT NULL,
    reset_at INTEGER,
    reason TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, scope)
);
CREATE TABLE keys_v1 (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    hash TEXT UNIQUE,
    created_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE TABLE catalog_v1 (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    caps TEXT NOT NULL,
    fetched_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, model)
);
CREATE TABLE log_v1 (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    key_id TEXT REFERENCES keys(id),
    key_name TEXT,
    session TEXT,
    api TEXT NOT NULL,
    model TEXT NOT NULL,
    account_id TEXT REFERENCES accounts(id),
    account_name TEXT,
    reason TEXT NOT NULL,
    status INTEGER NOT NULL,
    error TEXT,
    note TEXT,
    input INTEGER,
    cache_read INTEGER,
    cache_write INTEGER,
    output INTEGER,
    duration_ms INTEGER NOT NULL
);
CREATE TABLE usage_history_v1 (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    at INTEGER NOT NULL,
    used REAL NOT NULL,
    reset_at INTEGER
);
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

const V1_SWAP_AND_INDEXES: &str = "
DROP TABLE IF EXISTS catalog;
DROP TABLE IF EXISTS usage_history;
DROP TABLE IF EXISTS log;
DROP TABLE IF EXISTS keys;
DROP TABLE IF EXISTS accounts;

ALTER TABLE accounts_v1 RENAME TO accounts;
ALTER TABLE account_blocks_v1 RENAME TO account_blocks;
ALTER TABLE keys_v1 RENAME TO keys;
ALTER TABLE catalog_v1 RENAME TO catalog;
ALTER TABLE log_v1 RENAME TO log;
ALTER TABLE usage_history_v1 RENAME TO usage_history;

CREATE UNIQUE INDEX accounts_active_name ON accounts (name) WHERE deleted_at IS NULL;
CREATE UNIQUE INDEX keys_active_name ON keys (name) WHERE deleted_at IS NULL;
CREATE INDEX log_ts ON log (ts);
CREATE INDEX log_key ON log (key_id, ts);
CREATE INDEX log_account ON log (account_id, ts);
CREATE INDEX log_session ON log (session, id);
CREATE INDEX usage_history_window ON usage_history (account_id, label, at);
";

pub(super) fn run(conn: &mut Connection) -> Result<()> {
    let mut version = user_version(conn)?;
    if version == LATEST_VERSION {
        return Ok(());
    }
    if version > LATEST_VERSION {
        return Err(Error::Invalid(format!(
            "database schema version {version} is newer than supported version {LATEST_VERSION}"
        )));
    }
    if version == 0 {
        let has_legacy: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'accounts')",
            [],
            |row| row.get(0),
        )?;
        if has_legacy {
            migrate_v0_to_v1(conn)?;
            version = 1;
        } else {
            init_latest(conn)?;
            return Ok(());
        }
    }
    if version == 1 {
        migrate_v1_to_v2(conn)?;
        version = 2;
    }
    if version == 2 {
        migrate_v2_to_v3(conn)?;
    }
    Ok(())
}

fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

fn init_latest(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= LATEST_VERSION {
        return Ok(());
    }
    tx.execute_batch(SCHEMA_V3)?;
    tx.pragma_update(None, "user_version", LATEST_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn migrate_v1_to_v2(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= 2 {
        return Ok(());
    }
    tx.execute_batch(
        "ALTER TABLE accounts ADD COLUMN usage_error TEXT;
         ALTER TABLE accounts ADD COLUMN usage_error_at INTEGER;",
    )?;
    tx.pragma_update(None, "user_version", 2_i64)?;
    tx.commit()?;
    Ok(())
}

fn migrate_v2_to_v3(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= 3 {
        return Ok(());
    }
    tx.execute_batch(
        "ALTER TABLE keys ADD COLUMN policy TEXT;
         ALTER TABLE keys ADD COLUMN expires_at INTEGER;
         ALTER TABLE log ADD COLUMN requested_model TEXT;
         ALTER TABLE log ADD COLUMN ttft_ms INTEGER;
         ALTER TABLE log ADD COLUMN reasoning_tokens INTEGER;
         ALTER TABLE log ADD COLUMN cost_usd REAL;
         ALTER TABLE log ADD COLUMN estimated_value_usd REAL;
         ALTER TABLE log ADD COLUMN cache_status TEXT;
         CREATE TABLE IF NOT EXISTS resources (
             resource_id TEXT NOT NULL,
             kind TEXT NOT NULL,
             account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
             key_id TEXT REFERENCES keys(id),
             model TEXT,
             created_at INTEGER NOT NULL,
             expires_at INTEGER,
             PRIMARY KEY (kind, resource_id)
         );
         CREATE INDEX IF NOT EXISTS resources_account ON resources (account_id);",
    )?;
    tx.pragma_update(None, "user_version", 3_i64)?;
    tx.commit()?;
    Ok(())
}

fn migrate_v0_to_v1(conn: &mut Connection) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let result = migrate_v0_to_v1_inner(conn);
    let fk_restore = conn.pragma_update(None, "foreign_keys", "ON");
    result?;
    fk_restore?;
    let mut check = conn.prepare("PRAGMA foreign_key_check")?;
    if check.exists([])? {
        return Err(Error::Invalid(
            "foreign key check failed after migration".to_owned(),
        ));
    }
    Ok(())
}

fn migrate_v0_to_v1_inner(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= 1 {
        return Ok(());
    }
    tx.execute_batch(V1_STAGING)?;

    let now = clock::now();
    let mut account_ids: HashMap<String, AccountId> = HashMap::new();
    {
        let mut select = tx.prepare(
            "SELECT name, provider, method, secret, state, block_scope, block_reset,
                    inactive_reason, usage, usage_at, created_at
             FROM accounts",
        )?;
        let mut insert_account = tx.prepare(
            "INSERT INTO accounts_v1 (id, name, provider, method, secret, state, inactive_reason,
                                      usage, usage_at, created_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL)",
        )?;
        let mut insert_block = tx.prepare(
            "INSERT INTO account_blocks_v1 (account_id, scope, reset_at, reason, created_at)
             VALUES (?1, ?2, ?3, NULL, ?4)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let provider: String = row.get(1)?;
            let method: String = row.get(2)?;
            let secret: String = row.get(3)?;
            let state: String = row.get(4)?;
            let block_scope: Option<String> = row.get(5)?;
            let block_reset: Option<i64> = row.get(6)?;
            let inactive_reason: Option<String> = row.get(7)?;
            let usage: Option<String> = row.get(8)?;
            let usage_at: Option<i64> = row.get(9)?;
            let created_at: i64 = row.get(10)?;

            let id = AccountId::generate().map_err(|e| Error::Invalid(e.to_string()))?;
            let normalized_state = if state == "inactive" {
                "inactive"
            } else {
                "active"
            };
            insert_account.execute(params![
                id.as_str(),
                name,
                provider,
                method,
                secret,
                normalized_state,
                inactive_reason,
                usage,
                usage_at,
                created_at,
            ])?;
            if state == "blocked"
                && let Some(scope) = block_scope
            {
                insert_block.execute(params![id.as_str(), scope, block_reset, now])?;
            }
            account_ids.insert(name, id);
        }
    }

    let mut key_ids: HashMap<String, KeyId> = HashMap::new();
    {
        let mut select = tx.prepare("SELECT name, hash, created_at FROM keys")?;
        let mut insert = tx.prepare(
            "INSERT INTO keys_v1 (id, name, hash, created_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, NULL)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let hash: String = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            let id = KeyId::generate().map_err(|e| Error::Invalid(e.to_string()))?;
            insert.execute(params![id.as_str(), name, hash, created_at])?;
            key_ids.insert(name, id);
        }
    }

    {
        let mut select = tx.prepare("SELECT account, model, caps, fetched_at FROM catalog")?;
        let mut insert = tx.prepare(
            "INSERT INTO catalog_v1 (account_id, model, caps, fetched_at)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let account: String = row.get(0)?;
            let model: String = row.get(1)?;
            let caps: String = row.get(2)?;
            let fetched_at: i64 = row.get(3)?;
            if let Some(account_id) = account_ids.get(&account) {
                insert.execute(params![account_id.as_str(), model, caps, fetched_at])?;
            }
        }
    }

    {
        let mut select =
            tx.prepare("SELECT account, label, at, used, reset_at FROM usage_history")?;
        let mut insert = tx.prepare(
            "INSERT INTO usage_history_v1 (account_id, label, at, used, reset_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let account: String = row.get(0)?;
            let label: String = row.get(1)?;
            let at: i64 = row.get(2)?;
            let used: f64 = row.get(3)?;
            let reset_at: Option<i64> = row.get(4)?;
            if let Some(account_id) = account_ids.get(&account) {
                insert.execute(params![account_id.as_str(), label, at, used, reset_at])?;
            }
        }
    }

    {
        let mut select = tx.prepare(
            "SELECT id, ts, key, session, api, model, account, reason, status, error, note,
                    input, cache_read, cache_write, output, duration_ms
             FROM log",
        )?;
        let mut insert = tx.prepare(
            "INSERT INTO log_v1 (id, ts, key_id, key_name, session, api, model,
                                 account_id, account_name, reason, status, error, note,
                                 input, cache_read, cache_write, output, duration_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let ts: i64 = row.get(1)?;
            let key: Option<String> = row.get(2)?;
            let session: Option<String> = row.get(3)?;
            let api: String = row.get(4)?;
            let model: String = row.get(5)?;
            let account: Option<String> = row.get(6)?;
            let reason: String = row.get(7)?;
            let status: u16 = row.get(8)?;
            let error: Option<String> = row.get(9)?;
            let note: Option<String> = row.get(10)?;
            let input: Option<i64> = row.get(11)?;
            let cache_read: Option<i64> = row.get(12)?;
            let cache_write: Option<i64> = row.get(13)?;
            let output: Option<i64> = row.get(14)?;
            let duration_ms: i64 = row.get(15)?;

            let key_id = key
                .as_deref()
                .and_then(|name| key_ids.get(name))
                .map(KeyId::as_str);
            let account_id = account
                .as_deref()
                .and_then(|name| account_ids.get(name))
                .map(AccountId::as_str);
            insert.execute(params![
                id,
                ts,
                key_id,
                key,
                session,
                api,
                model,
                account_id,
                account,
                reason,
                status,
                error,
                note,
                input,
                cache_read,
                cache_write,
                output,
                duration_ms,
            ])?;
        }
    }

    tx.execute_batch(V1_SWAP_AND_INDEXES)?;
    tx.pragma_update(None, "user_version", 1_i64)?;
    tx.commit()?;
    Ok(())
}
