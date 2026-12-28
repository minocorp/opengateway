use std::collections::HashMap;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::account::{Account, Block, Secret, State};
use crate::catalog::{Capabilities, Catalog};
use crate::id::{AccountId, KeyId, Name};
use crate::policy::KeyPolicy;
use crate::provider::{Kind, Method, Provider, Scope, Usage};

mod history;
mod migrate;
mod stats;

pub(crate) use history::Sample;
pub(crate) use stats::{Point, PointOutcome};

pub(crate) type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("invalid stored value {0}")]
    Invalid(String),
}

#[derive(Debug)]
pub(crate) struct Store {
    conn: Connection,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KeyRow {
    pub(crate) id: KeyId,
    pub(crate) name: String,
    pub(crate) policy: KeyPolicy,
    pub(crate) expires_at: Option<i64>,
    pub(crate) created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResourceRow {
    pub(crate) resource_id: String,
    pub(crate) kind: String,
    pub(crate) account_id: AccountId,
    pub(crate) key_id: Option<KeyId>,
    pub(crate) model: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) expires_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LogSummary {
    pub(crate) requests: i64,
    pub(crate) limits: i64,
    pub(crate) errors: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountUse {
    pub(crate) account_id: AccountId,
    pub(crate) requests: i64,
    pub(crate) input: i64,
    pub(crate) cached: i64,
    pub(crate) output: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct LogRow {
    pub(crate) id: i64,
    pub(crate) ts: i64,
    pub(crate) key_id: Option<KeyId>,
    pub(crate) key: Option<String>,
    pub(crate) key_deleted: bool,
    pub(crate) session: Option<String>,
    pub(crate) api: String,
    pub(crate) model: String,
    pub(crate) requested_model: Option<String>,
    pub(crate) account_id: Option<AccountId>,
    pub(crate) account: Option<String>,
    pub(crate) account_deleted: bool,
    pub(crate) reason: String,
    pub(crate) status: u16,
    pub(crate) error: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) input: Option<i64>,
    pub(crate) cache_read: Option<i64>,
    pub(crate) cache_write: Option<i64>,
    pub(crate) output: Option<i64>,
    pub(crate) reasoning_tokens: Option<i64>,
    pub(crate) ttft_ms: Option<i64>,
    pub(crate) cost_usd: Option<f64>,
    pub(crate) estimated_value_usd: Option<f64>,
    pub(crate) cache_status: Option<String>,
    pub(crate) duration_ms: i64,
}

impl LogRow {
    pub(crate) fn is_capability_negotiation(&self) -> bool {
        self.reason == "capability"
            || self
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("capability_rejected:"))
    }
}

pub(super) const LOG_SELECT: &str = "
    l.id,
    l.ts,
    l.key_id,
    COALESCE(k.name, l.key_name),
    CASE WHEN k.deleted_at IS NOT NULL OR (l.key_id IS NULL AND l.key_name IS NOT NULL) THEN 1 ELSE 0 END,
    l.session,
    l.api,
    l.model,
    l.requested_model,
    l.account_id,
    COALESCE(a.name, l.account_name),
    CASE WHEN a.deleted_at IS NOT NULL OR (l.account_id IS NULL AND l.account_name IS NOT NULL) THEN 1 ELSE 0 END,
    l.reason,
    l.status,
    l.error,
    l.note,
    l.input,
    l.cache_read,
    l.cache_write,
    l.output,
    l.reasoning_tokens,
    l.ttft_ms,
    l.cost_usd,
    l.estimated_value_usd,
    l.cache_status,
    l.duration_ms
";

// Upstream credentials are stored in plain text. SQLite creates the -wal and -shm files with the
// permissions of the database file, so restricting it before WAL mode starts covers all three.
// https://sqlite.org/src/file?name=src/os_unix.c (findCreateFileMode)
fn restrict_permissions(db: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        let path = PathBuf::from(name);
        match std::fs::set_permissions(&path, Permissions::from_mode(0o600)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "could not restrict database permissions");
            }
        }
    }
}

pub(super) const LOG_FROM: &str = "
    FROM log l
    LEFT JOIN keys k ON k.id = l.key_id
    LEFT JOIN accounts a ON a.id = l.account_id
";

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        restrict_permissions(path);
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate::run(&mut conn)?;
        Ok(Self { conn })
    }

    pub(crate) fn accounts(&self) -> Result<Vec<Account>> {
        let mut blocks_by_account = self.all_blocks()?;
        let mut stmt = self.conn.prepare(
            "SELECT id, name, provider, method, secret, state, inactive_reason,
                    usage, usage_at, usage_error, usage_error_at, created_at
             FROM accounts
             WHERE deleted_at IS NULL
             ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map([], read_account)?;
        let mut out = Vec::new();
        for row in rows {
            let mut account = row??;
            if let Some(blocks) = blocks_by_account.remove(&account.id) {
                account.blocks = blocks;
            }
            out.push(account);
        }
        Ok(out)
    }

    pub(crate) fn account(&self, id: &AccountId) -> Result<Option<Account>> {
        let account = self
            .conn
            .query_row(
                "SELECT id, name, provider, method, secret, state, inactive_reason,
                        usage, usage_at, usage_error, usage_error_at, created_at
                 FROM accounts
                 WHERE id = ?1 AND deleted_at IS NULL",
                [id.as_str()],
                read_account,
            )
            .optional()?
            .transpose()?;
        match account {
            Some(mut account) => {
                account.blocks = self.blocks_for(&account.id)?;
                Ok(Some(account))
            }
            None => Ok(None),
        }
    }

    pub(crate) fn account_by_name(&self, name: &str) -> Result<Option<Account>> {
        let account = self
            .conn
            .query_row(
                "SELECT id, name, provider, method, secret, state, inactive_reason,
                        usage, usage_at, usage_error, usage_error_at, created_at
                 FROM accounts
                 WHERE name = ?1 AND deleted_at IS NULL",
                [name],
                read_account,
            )
            .optional()?
            .transpose()?;
        match account {
            Some(mut account) => {
                account.blocks = self.blocks_for(&account.id)?;
                Ok(Some(account))
            }
            None => Ok(None),
        }
    }

    pub(crate) fn resolve_account(&self, ident: &str) -> Result<Option<Account>> {
        let id = AccountId::from_stored(ident.to_owned());
        if let Some(account) = self.account(&id)? {
            return Ok(Some(account));
        }
        self.account_by_name(ident)
    }

    pub(crate) fn insert_account(&self, account: &Account) -> Result<()> {
        let secret = encode_secret(&account.secret)?;
        self.conn.execute(
            "INSERT INTO accounts (id, name, provider, method, secret, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                account.id.as_str(),
                account.name,
                account.kind.provider().as_str(),
                account.kind.method().as_str(),
                secret,
                account.created_at,
            ],
        )?;
        Ok(())
    }

    pub(crate) fn account_secret(&self, id: &AccountId) -> Result<Option<Secret>> {
        let stored: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT secret FROM accounts WHERE id = ?1 AND deleted_at IS NULL",
                [id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        match stored.flatten() {
            Some(text) => Ok(Some(decode_secret(&text)?)),
            None => Ok(None),
        }
    }

    pub(crate) fn compare_and_swap_secret(
        &mut self,
        id: &AccountId,
        expected: &Secret,
        fresh: &Secret,
    ) -> Result<Option<Secret>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored: Option<Option<String>> = tx
            .query_row(
                "SELECT secret FROM accounts WHERE id = ?1 AND deleted_at IS NULL",
                [id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(text) = stored.flatten() else {
            return Ok(None);
        };
        let current = decode_secret(&text)?;
        if &current != expected {
            return Ok(Some(current));
        }
        tx.execute(
            "UPDATE accounts SET secret = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), encode_secret(fresh)?],
        )?;
        tx.commit()?;
        Ok(Some(fresh.clone()))
    }

    pub(crate) fn replace_secret(&mut self, id: &AccountId, secret: &Secret) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let updated = tx.execute(
            "UPDATE accounts
             SET secret = ?2,
                 state = CASE state WHEN 'disabled' THEN 'disabled' ELSE 'active' END,
                 inactive_reason = NULL,
                 usage_error = NULL, usage_error_at = NULL
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), encode_secret(secret)?],
        )?;
        if updated > 0 {
            tx.execute(
                "DELETE FROM account_blocks WHERE account_id = ?1",
                [id.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(updated > 0)
    }

    pub(crate) fn set_state(&self, id: &AccountId, state: &State) -> Result<bool> {
        let (label, reason) = match state {
            State::Active => ("active", None),
            State::Inactive { reason } => ("inactive", Some(reason.as_str())),
            State::Disabled => ("disabled", None),
        };
        let updated = self.conn.execute(
            "UPDATE accounts SET state = ?2, inactive_reason = ?3
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), label, reason],
        )?;
        Ok(updated > 0)
    }

    pub(crate) fn set_block(
        &self,
        id: &AccountId,
        scope: &Scope,
        reset_at: Option<i64>,
        reason: Option<&str>,
        at: i64,
    ) -> Result<bool> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1 AND deleted_at IS NULL)",
            [id.as_str()],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        self.conn.execute(
            "INSERT INTO account_blocks (account_id, scope, reset_at, reason, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (account_id, scope)
             DO UPDATE SET reset_at = excluded.reset_at,
                           reason = excluded.reason,
                           created_at = excluded.created_at",
            params![id.as_str(), scope_text(scope), reset_at, reason, at],
        )?;
        Ok(true)
    }

    pub(crate) fn clear_blocks(&self, id: &AccountId) -> Result<bool> {
        let deleted = self.conn.execute(
            "DELETE FROM account_blocks WHERE account_id = ?1",
            [id.as_str()],
        )?;
        Ok(deleted > 0)
    }

    pub(crate) fn set_usage(&mut self, id: &AccountId, usage: &Usage, at: i64) -> Result<()> {
        if usage.windows.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let updated = tx.execute(
            "UPDATE accounts
             SET usage = ?2, usage_at = ?3, usage_error = NULL, usage_error_at = NULL
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), serde_json::to_string(usage)?, at],
        )?;
        if updated > 0 {
            history::record(&tx, id, usage, at)?;
            if let Some(reset_at) = open_block_reset(usage, at) {
                tx.execute(
                    "UPDATE account_blocks SET reset_at = ?3
                     WHERE account_id = ?1 AND scope = 'account'
                       AND reset_at IS NULL AND created_at <= ?2",
                    params![id.as_str(), at, reset_at],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn set_usage_error(&self, id: &AccountId, message: &str, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET usage_error = ?2, usage_error_at = ?3
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), message, at],
        )?;
        Ok(())
    }

    pub(crate) fn rename_account(&mut self, id: &AccountId, new: &Name) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let taken: bool = tx.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM accounts
                 WHERE name = ?1 AND id != ?2 AND deleted_at IS NULL
             )",
            params![new.as_str(), id.as_str()],
            |row| row.get(0),
        )?;
        if taken {
            return Err(Error::Invalid(format!("account {new} already exists")));
        }
        let renamed = tx.execute(
            "UPDATE accounts SET name = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), new.as_str()],
        )?;
        tx.commit()?;
        Ok(renamed > 0)
    }

    pub(crate) fn remove_account(&mut self, id: &AccountId, at: i64) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let removed = tx.execute(
            "UPDATE accounts
             SET deleted_at = ?2, secret = NULL, state = 'inactive', inactive_reason = NULL
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), at],
        )?;
        if removed > 0 {
            tx.execute("DELETE FROM catalog WHERE account_id = ?1", [id.as_str()])?;
            tx.execute(
                "DELETE FROM account_blocks WHERE account_id = ?1",
                [id.as_str()],
            )?;
            tx.execute(
                "DELETE FROM usage_history WHERE account_id = ?1",
                [id.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(removed > 0)
    }

    pub(crate) fn catalog(&self) -> Result<Catalog> {
        let mut stmt = self.conn.prepare(
            "SELECT c.account_id, c.model, c.caps
             FROM catalog c
             JOIN accounts a ON a.id = c.account_id
             WHERE a.deleted_at IS NULL
             ORDER BY c.account_id, c.model",
        )?;
        let mut rows = stmt.query([])?;
        let mut catalog = Catalog::default();
        while let Some(row) = rows.next()? {
            let account_id = AccountId::from_stored(row.get(0)?);
            let model: String = row.get(1)?;
            let caps: String = row.get(2)?;
            catalog.insert(&account_id, &model, serde_json::from_str(&caps)?);
        }
        Ok(catalog)
    }

    pub(crate) fn replace_catalog(
        &mut self,
        account_id: &AccountId,
        models: &[(String, Capabilities)],
        at: i64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1 AND deleted_at IS NULL)",
            [account_id.as_str()],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(());
        }
        tx.execute(
            "DELETE FROM catalog WHERE account_id = ?1",
            [account_id.as_str()],
        )?;
        for (model, caps) in models {
            tx.execute(
                "INSERT INTO catalog (account_id, model, caps, fetched_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![account_id.as_str(), model, serde_json::to_string(caps)?, at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn insert_key(&self, id: &KeyId, name: &Name, hash: &str, at: i64) -> Result<()> {
        self.insert_key_with_policy(id, name, hash, &KeyPolicy::default(), None, at)
    }

    pub(crate) fn insert_key_with_policy(
        &self,
        id: &KeyId,
        name: &Name,
        hash: &str,
        policy: &KeyPolicy,
        expires_at: Option<i64>,
        at: i64,
    ) -> Result<()> {
        let policy_json = (!policy.is_empty())
            .then(|| serde_json::to_string(policy))
            .transpose()?;
        self.conn.execute(
            "INSERT INTO keys (id, name, hash, policy, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id.as_str(),
                name.as_str(),
                hash,
                policy_json,
                expires_at,
                at
            ],
        )?;
        Ok(())
    }

    pub(crate) fn update_key_policy(
        &self,
        id: &KeyId,
        policy: &KeyPolicy,
        expires_at: Option<i64>,
    ) -> Result<bool> {
        let policy_json = (!policy.is_empty())
            .then(|| serde_json::to_string(policy))
            .transpose()?;
        Ok(self.conn.execute(
            "UPDATE keys SET policy = ?2, expires_at = ?3
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), policy_json, expires_at],
        )? > 0)
    }

    pub(crate) fn key_record_by_hash(&self, hash: &str) -> Result<Option<KeyRow>> {
        self.conn
            .query_row(
                "SELECT id, name, policy, expires_at, created_at
                 FROM keys
                 WHERE hash = ?1 AND deleted_at IS NULL",
                [hash],
                read_key,
            )
            .optional()?
            .transpose()
    }

    pub(crate) fn keys(&self) -> Result<Vec<KeyRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, policy, expires_at, created_at
             FROM keys
             WHERE deleted_at IS NULL
             ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map([], read_key)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub(crate) fn key(&self, id: &KeyId) -> Result<Option<KeyRow>> {
        self.conn
            .query_row(
                "SELECT id, name, policy, expires_at, created_at
                 FROM keys
                 WHERE id = ?1 AND deleted_at IS NULL",
                [id.as_str()],
                read_key,
            )
            .optional()?
            .transpose()
    }

    pub(crate) fn resolve_key(&self, ident: &str) -> Result<Option<KeyRow>> {
        let id = KeyId::from_stored(ident.to_owned());
        if let Some(key) = self.key(&id)? {
            return Ok(Some(key));
        }
        self.conn
            .query_row(
                "SELECT id, name, policy, expires_at, created_at
                 FROM keys
                 WHERE name = ?1 AND deleted_at IS NULL",
                [ident],
                read_key,
            )
            .optional()?
            .transpose()
    }

    pub(crate) fn revoke_key(&self, id: &KeyId, at: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE keys SET deleted_at = ?2, hash = NULL
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.as_str(), at],
        )? > 0)
    }

    pub(crate) fn key_spend_since(&self, since: i64) -> Result<Vec<(KeyId, f64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT key_id, COALESCE(SUM(COALESCE(cost_usd, 0.0)), 0.0)
             FROM log
             WHERE ts >= ?1 AND key_id IS NOT NULL
             GROUP BY key_id",
        )?;
        let rows = stmt.query_map([since], |row| {
            Ok((KeyId::from_stored(row.get(0)?), row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn upsert_resource(&self, row: &ResourceRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO resources (resource_id, kind, account_id, key_id, model, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (kind, resource_id) DO UPDATE SET
                 account_id = excluded.account_id,
                 key_id = excluded.key_id,
                 model = excluded.model,
                 expires_at = excluded.expires_at",
            params![
                row.resource_id,
                row.kind,
                row.account_id.as_str(),
                row.key_id.as_ref().map(KeyId::as_str),
                row.model,
                row.created_at,
                row.expires_at,
            ],
        )?;
        Ok(())
    }

    pub(crate) fn lookup_resource(
        &self,
        kind: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT resource_id, kind, account_id, key_id, model, created_at, expires_at
                 FROM resources
                 WHERE kind = ?1 AND resource_id = ?2",
                params![kind, resource_id],
                |row| {
                    Ok(ResourceRow {
                        resource_id: row.get(0)?,
                        kind: row.get(1)?,
                        account_id: AccountId::from_stored(row.get(2)?),
                        key_id: row.get::<_, Option<String>>(3)?.map(KeyId::from_stored),
                        model: row.get(4)?,
                        created_at: row.get(5)?,
                        expires_at: row.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    pub(crate) fn delete_resource(&self, kind: &str, resource_id: &str) -> Result<bool> {
        Ok(self.conn.execute(
            "DELETE FROM resources WHERE kind = ?1 AND resource_id = ?2",
            params![kind, resource_id],
        )? > 0)
    }

    pub(crate) fn insert_log(&self, row: &LogRow) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO log (ts, key_id, key_name, session, api, model, requested_model,
                              account_id, account_name, reason, status, error, note,
                              input, cache_read, cache_write, output, reasoning_tokens,
                              ttft_ms, cost_usd, estimated_value_usd, cache_status, duration_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
            params![
                row.ts,
                row.key_id.as_ref().map(KeyId::as_str),
                row.key,
                row.session,
                row.api,
                row.model,
                row.requested_model,
                row.account_id.as_ref().map(AccountId::as_str),
                row.account,
                row.reason,
                row.status,
                row.error,
                row.note,
                row.input,
                row.cache_read,
                row.cache_write,
                row.output,
                row.reasoning_tokens,
                row.ttft_ms,
                row.cost_usd,
                row.estimated_value_usd,
                row.cache_status,
                row.duration_ms,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub(crate) fn log_after(&self, after_id: i64, limit: u32) -> Result<Vec<LogRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {LOG_SELECT}
             FROM (SELECT * FROM log WHERE id > ?1 ORDER BY id DESC LIMIT ?2) l
             LEFT JOIN keys k ON k.id = l.key_id
             LEFT JOIN accounts a ON a.id = l.account_id
             ORDER BY l.id"
        ))?;
        let rows = stmt.query_map(params![after_id, limit], read_log)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub(crate) fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    pub(crate) fn log_summary(&self, since: i64) -> Result<LogSummary> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(reason = 'limit'), 0),
                    COALESCE(SUM(
                        status >= 400
                        AND reason NOT IN ('limit', 'capability')
                        AND COALESCE(error, '') NOT LIKE 'capability_rejected:%'
                    ), 0)
             FROM log WHERE ts >= ?1",
            [since],
            |row| {
                Ok(LogSummary {
                    requests: row.get(0)?,
                    limits: row.get(1)?,
                    errors: row.get(2)?,
                })
            },
        )?)
    }

    pub(crate) fn account_use_since(&self, since: i64) -> Result<Vec<AccountUse>> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, COUNT(*),
                    COALESCE(SUM(COALESCE(input, 0) + COALESCE(cache_read, 0) + COALESCE(cache_write, 0)), 0),
                    COALESCE(SUM(COALESCE(cache_read, 0)), 0),
                    COALESCE(SUM(COALESCE(output, 0)), 0)
             FROM log
             WHERE ts >= ?1
               AND account_id IS NOT NULL
               AND reason NOT IN ('limit', 'capability')
               AND COALESCE(error, '') NOT LIKE 'capability_rejected:%'
             GROUP BY account_id",
        )?;
        let rows = stmt.query_map([since], |row| {
            Ok(AccountUse {
                account_id: AccountId::from_stored(row.get(0)?),
                requests: row.get(1)?,
                input: row.get(2)?,
                cached: row.get(3)?,
                output: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn key_last_used(&self) -> Result<Vec<(KeyId, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key_id, MAX(ts) FROM log WHERE key_id IS NOT NULL GROUP BY key_id")?;
        let rows = stmt.query_map([], |row| Ok((KeyId::from_stored(row.get(0)?), row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn heartbeat(&self, listen: &str, at: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('heartbeat', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [format!("{at} {listen}")],
        )?;
        Ok(())
    }

    pub(crate) fn last_heartbeat(&self) -> Result<Option<(i64, String)>> {
        let value: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'heartbeat'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.and_then(|value| {
            let (at, listen) = value.split_once(' ')?;
            Some((at.parse().ok()?, listen.to_owned()))
        }))
    }

    fn all_blocks(&self) -> Result<HashMap<AccountId, Vec<Block>>> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, scope, reset_at, reason, created_at
             FROM account_blocks
             ORDER BY account_id, created_at",
        )?;
        let mut rows = stmt.query([])?;
        let mut grouped: HashMap<AccountId, Vec<Block>> = HashMap::new();
        while let Some(row) = rows.next()? {
            let account_id = AccountId::from_stored(row.get(0)?);
            let scope: String = row.get(1)?;
            grouped.entry(account_id).or_default().push(Block {
                scope: parse_scope(&scope),
                reset_at: row.get(2)?,
                reason: row.get(3)?,
                created_at: row.get(4)?,
            });
        }
        Ok(grouped)
    }

    fn blocks_for(&self, id: &AccountId) -> Result<Vec<Block>> {
        let mut stmt = self.conn.prepare(
            "SELECT scope, reset_at, reason, created_at
             FROM account_blocks
             WHERE account_id = ?1
             ORDER BY created_at",
        )?;
        let rows = stmt.query_map([id.as_str()], |row| {
            let scope: String = row.get(0)?;
            Ok(Block {
                scope: parse_scope(&scope),
                reset_at: row.get(1)?,
                reason: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StoredSecret {
    Oauth {
        access: String,
        refresh: String,
        expires_at: i64,
        account_id: Option<String>,
        client_id: Option<String>,
    },
    Token {
        token: String,
        expires_at: Option<i64>,
    },
    Key {
        key: String,
    },
    Devin {
        api_key: String,
        user_jwt: String,
        expires_at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_url: Option<String>,
    },
    Copilot {
        oauth_token: String,
        token: String,
        expires_at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_url: Option<String>,
    },
    Cloudflare {
        account_id: String,
        token: String,
    },
    Custom {
        url: String,
        api: String,
        key: Option<String>,
    },
}

fn encode_secret(secret: &Secret) -> Result<String> {
    let stored = match secret.clone() {
        Secret::Oauth {
            access,
            refresh,
            expires_at,
            account_id,
            client_id,
        } => StoredSecret::Oauth {
            access,
            refresh,
            expires_at,
            account_id,
            client_id,
        },
        Secret::Token { token, expires_at } => StoredSecret::Token { token, expires_at },
        Secret::Key { key } => StoredSecret::Key { key },
        Secret::Devin {
            api_key,
            user_jwt,
            expires_at,
            server_url,
        } => StoredSecret::Devin {
            api_key,
            user_jwt,
            expires_at,
            server_url,
        },
        Secret::Copilot {
            oauth_token,
            token,
            expires_at,
            api_url,
        } => StoredSecret::Copilot {
            oauth_token,
            token,
            expires_at,
            api_url,
        },
        Secret::Cloudflare { account_id, token } => StoredSecret::Cloudflare { account_id, token },
        Secret::Custom { url, api, key } => StoredSecret::Custom { url, api, key },
    };
    Ok(serde_json::to_string(&stored)?)
}

fn decode_secret(text: &str) -> Result<Secret> {
    Ok(match serde_json::from_str(text)? {
        StoredSecret::Oauth {
            access,
            refresh,
            expires_at,
            account_id,
            client_id,
        } => Secret::Oauth {
            access,
            refresh,
            expires_at,
            account_id,
            client_id,
        },
        StoredSecret::Token { token, expires_at } => Secret::Token { token, expires_at },
        StoredSecret::Key { key } => Secret::Key { key },
        StoredSecret::Devin {
            api_key,
            user_jwt,
            expires_at,
            server_url,
        } => Secret::Devin {
            api_key,
            user_jwt,
            expires_at,
            server_url,
        },
        StoredSecret::Copilot {
            oauth_token,
            token,
            expires_at,
            api_url,
        } => Secret::Copilot {
            oauth_token,
            token,
            expires_at,
            api_url,
        },
        StoredSecret::Cloudflare { account_id, token } => Secret::Cloudflare { account_id, token },
        StoredSecret::Custom { url, api, key } => Secret::Custom { url, api, key },
    })
}

fn open_block_reset(usage: &Usage, at: i64) -> Option<i64> {
    usage
        .windows
        .iter()
        .filter(|window| window.used >= 1.0)
        .try_fold(at, |latest, window| {
            window.reset_at.map(|reset_at| latest.max(reset_at))
        })
}

fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::Account => "account".to_owned(),
        Scope::Family(family) => format!("family:{family}"),
    }
}

fn parse_scope(text: &str) -> Scope {
    text.strip_prefix("family:")
        .map_or(Scope::Account, |family| Scope::Family(family.to_owned()))
}

fn read_account(row: &Row<'_>) -> rusqlite::Result<Result<Account>> {
    let id: String = row.get(0)?;
    let name: String = row.get(1)?;
    let provider: String = row.get(2)?;
    let method: String = row.get(3)?;
    let secret: Option<String> = row.get(4)?;
    let state: String = row.get(5)?;
    let inactive_reason: Option<String> = row.get(6)?;
    let usage: Option<String> = row.get(7)?;
    let usage_at: Option<i64> = row.get(8)?;
    let usage_error: Option<String> = row.get(9)?;
    let usage_error_at: Option<i64> = row.get(10)?;
    let created_at: i64 = row.get(11)?;
    Ok((|| {
        let kind = provider
            .parse::<Provider>()
            .and_then(|p| Kind::new(p, method.parse::<Method>()?))
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let state = match state.as_str() {
            "inactive" => State::Inactive {
                reason: inactive_reason.unwrap_or_default(),
            },
            "active" => State::Active,
            "disabled" => State::Disabled,
            other => return Err(Error::Invalid(format!("state {other}"))),
        };
        let secret = secret.ok_or_else(|| Error::Invalid("missing secret".to_owned()))?;
        Ok(Account {
            id: AccountId::from_stored(id),
            name,
            kind,
            secret: decode_secret(&secret)?,
            state,
            blocks: Vec::new(),
            usage: usage.as_deref().map(serde_json::from_str).transpose()?,
            usage_at,
            usage_error,
            usage_error_at,
            created_at,
        })
    })())
}

fn read_key(row: &Row<'_>) -> rusqlite::Result<Result<KeyRow>> {
    let id = KeyId::from_stored(row.get(0)?);
    let name: String = row.get(1)?;
    let policy_raw: Option<String> = row.get(2)?;
    let expires_at: Option<i64> = row.get(3)?;
    let created_at: i64 = row.get(4)?;
    Ok((|| {
        let policy = match policy_raw {
            Some(text) if !text.trim().is_empty() => serde_json::from_str(&text)?,
            Some(_) | None => KeyPolicy::default(),
        };
        Ok(KeyRow {
            id,
            name,
            policy,
            expires_at,
            created_at,
        })
    })())
}

pub(super) fn read_log(row: &Row<'_>) -> rusqlite::Result<LogRow> {
    Ok(LogRow {
        id: row.get(0)?,
        ts: row.get(1)?,
        key_id: row.get::<_, Option<String>>(2)?.map(KeyId::from_stored),
        key: row.get(3)?,
        key_deleted: row.get::<_, i64>(4)? != 0,
        session: row.get(5)?,
        api: row.get(6)?,
        model: row.get(7)?,
        requested_model: row.get(8)?,
        account_id: row.get::<_, Option<String>>(9)?.map(AccountId::from_stored),
        account: row.get(10)?,
        account_deleted: row.get::<_, i64>(11)? != 0,
        reason: row.get(12)?,
        status: row.get(13)?,
        error: row.get(14)?,
        note: row.get(15)?,
        input: row.get(16)?,
        cache_read: row.get(17)?,
        cache_write: row.get(18)?,
        output: row.get(19)?,
        reasoning_tokens: row.get(20)?,
        ttft_ms: row.get(21)?,
        cost_usd: row.get(22)?,
        estimated_value_usd: row.get(23)?,
        cache_status: row.get(24)?,
        duration_ms: row.get(25)?,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn db_path() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("opengateway-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{n}.db"));
        std::fs::remove_file(&path).ok();
        path
    }

    fn store() -> Store {
        Store::open(&db_path()).unwrap()
    }

    #[test]
    fn restricts_database_files_to_the_owner() {
        let path = db_path();
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        let store = Store::open(&path).unwrap();
        store.insert_account(&account("a")).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(Path::new(&wal)), 0o600);
    }

    fn account(name: &str) -> Account {
        Account {
            id: AccountId::generate().unwrap(),
            name: name.to_owned(),
            kind: Kind::new(Provider::OpenAi, Method::Codex).unwrap(),
            secret: Secret::Oauth {
                access: "a1".to_owned(),
                refresh: "r1".to_owned(),
                expires_at: 10,
                account_id: Some("acct".to_owned()),
                client_id: None,
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 1,
        }
    }

    #[test]
    fn account_round_trips_with_blocks_and_state() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        store
            .set_block(
                &acct.id,
                &Scope::Family("opus".to_owned()),
                Some(99),
                Some("opus limit"),
                10,
            )
            .unwrap();
        store
            .set_block(&acct.id, &Scope::Account, None, Some("quota exhausted"), 11)
            .unwrap();
        let loaded = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(loaded.blocks.len(), 2);
        assert_eq!(loaded.secret, acct.secret);

        let fresh = Secret::Key {
            key: "fresh".to_owned(),
        };
        assert!(store.replace_secret(&acct.id, &fresh).unwrap());
        let reloaded = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(reloaded.blocks, []);
        assert_eq!(reloaded.secret, fresh);
    }

    #[test]
    fn disabled_state_round_trips_and_survives_a_new_login() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        store.set_state(&acct.id, &State::Disabled).unwrap();
        let loaded = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(loaded.state, State::Disabled);

        let fresh = Secret::Key {
            key: "fresh".to_owned(),
        };
        store.replace_secret(&acct.id, &fresh).unwrap();
        let reloaded = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(reloaded.state, State::Disabled);
        assert_eq!(reloaded.secret, fresh);

        store.set_state(&acct.id, &State::Active).unwrap();
        assert_eq!(
            store.account(&acct.id).unwrap().unwrap().state,
            State::Active
        );
    }

    #[test]
    fn devin_secret_round_trips_through_store() {
        let store = store();
        let devin = Account {
            id: AccountId::generate().unwrap(),
            name: "devin-1".to_owned(),
            kind: Kind::new(Provider::Devin, Method::Oauth).unwrap(),
            secret: Secret::Devin {
                api_key: "devin-session-token$abc".to_owned(),
                user_jwt: "eyJ.jwt".to_owned(),
                expires_at: 1_700_000_000,
                server_url: Some("https://enterprise.example.com".to_owned()),
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 2,
        };
        store.insert_account(&devin).unwrap();
        let loaded = store.account(&devin.id).unwrap().unwrap();
        assert_eq!(loaded.kind, devin.kind);
        assert_eq!(loaded.secret, devin.secret);
    }

    #[test]
    fn copilot_secret_round_trips_through_store() {
        let store = store();
        let copilot = Account {
            id: AccountId::generate().unwrap(),
            name: "copilot-1".to_owned(),
            kind: Kind::new(Provider::Copilot, Method::Oauth).unwrap(),
            secret: Secret::Copilot {
                oauth_token: "ghu_secret".to_owned(),
                token: "tid=session".to_owned(),
                expires_at: 1_700_000_000,
                api_url: Some("https://api.individual.githubcopilot.com".to_owned()),
            },
            state: State::Active,
            blocks: Vec::new(),
            usage: None,
            usage_at: None,
            usage_error: None,
            usage_error_at: None,
            created_at: 2,
        };
        store.insert_account(&copilot).unwrap();
        let loaded = store.account(&copilot.id).unwrap().unwrap();
        assert_eq!(loaded.kind, copilot.kind);
        assert_eq!(loaded.secret, copilot.secret);
    }

    #[test]
    fn compare_and_swap_skips_when_another_writer_already_refreshed() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        let stale = acct.secret.clone();
        let other = Secret::Key {
            key: "other".to_owned(),
        };
        let mine = Secret::Key {
            key: "mine".to_owned(),
        };
        store.replace_secret(&acct.id, &other).unwrap();
        let result = store
            .compare_and_swap_secret(&acct.id, &stale, &mine)
            .unwrap();
        assert_eq!(result, Some(other));
    }

    #[test]
    fn catalog_is_replaced_per_account() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        store
            .replace_catalog(&acct.id, &[("m1".to_owned(), Capabilities::default())], 1)
            .unwrap();
        store
            .replace_catalog(&acct.id, &[("m2".to_owned(), Capabilities::default())], 2)
            .unwrap();
        let catalog = store.catalog().unwrap();
        assert!(catalog.get(&acct.id, "m1").is_none());
        assert!(catalog.get(&acct.id, "m2").is_some());
    }

    #[test]
    fn log_after_returns_newest_rows_in_order() {
        let store = store();
        for ts in 1..=5 {
            store
                .insert_log(&LogRow {
                    ts,
                    api: "messages".to_owned(),
                    model: "m".to_owned(),
                    reason: "new".to_owned(),
                    status: 200,
                    ..LogRow::default()
                })
                .unwrap();
        }
        let rows = store.log_after(0, 2).unwrap();
        let ts: Vec<i64> = rows.iter().map(|r| r.ts).collect();
        assert_eq!(ts, [4, 5]);
    }

    #[test]
    fn rename_keeps_identity_and_updates_resolved_log_names() {
        let mut store = store();
        let acct = account("old");
        store.insert_account(&acct).unwrap();
        store
            .replace_catalog(&acct.id, &[("m".to_owned(), Capabilities::default())], 1)
            .unwrap();
        store
            .insert_log(&LogRow {
                account_id: Some(acct.id.clone()),
                account: Some("old".to_owned()),
                ..LogRow::default()
            })
            .unwrap();
        assert!(
            store
                .rename_account(&acct.id, &Name::parse("new").unwrap())
                .unwrap()
        );
        assert_eq!(store.account(&acct.id).unwrap().unwrap().name, "new");
        assert!(store.catalog().unwrap().get(&acct.id, "m").is_some());
        let row = store.log_after(0, 10).unwrap().pop().unwrap();
        assert_eq!(row.account_id, Some(acct.id));
        assert_eq!(row.account.as_deref(), Some("new"));
        assert!(!row.account_deleted);
    }

    #[test]
    fn delete_and_recreate_with_same_name_does_not_bleed_logs() {
        let mut store = store();
        let first = account("anthropic-oauth-1");
        store.insert_account(&first).unwrap();
        store
            .insert_log(&LogRow {
                ts: 100,
                account_id: Some(first.id.clone()),
                account: Some(first.name.clone()),
                model: "m".to_owned(),
                reason: "new".to_owned(),
                status: 200,
                input: Some(50),
                ..LogRow::default()
            })
            .unwrap();
        assert!(store.remove_account(&first.id, 200).unwrap());

        let second = account("anthropic-oauth-1");
        store.insert_account(&second).unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(store.log_for_account(&second.id, 10).unwrap(), []);
        assert_eq!(store.log_points_for_account(&second.id, 0).unwrap(), []);

        let old_rows = store.log_after(0, 10).unwrap();
        assert_eq!(old_rows.len(), 1);
        assert_eq!(old_rows[0].account_id, Some(first.id));
        assert_eq!(old_rows[0].account.as_deref(), Some("anthropic-oauth-1"));
        assert!(old_rows[0].account_deleted);

        let key1 = KeyId::generate().unwrap();
        store
            .insert_key(&key1, &Name::parse("macbook").unwrap(), "hash1", 10)
            .unwrap();
        store
            .insert_log(&LogRow {
                ts: 100,
                key_id: Some(key1.clone()),
                key: Some("macbook".to_owned()),
                model: "m".to_owned(),
                reason: "new".to_owned(),
                status: 200,
                ..LogRow::default()
            })
            .unwrap();
        assert!(store.revoke_key(&key1, 200).unwrap());
        let key2 = KeyId::generate().unwrap();
        store
            .insert_key(&key2, &Name::parse("macbook").unwrap(), "hash2", 300)
            .unwrap();
        let last_used = store.key_last_used().unwrap();
        assert!(last_used.iter().all(|(id, _)| id != &key2));
    }

    #[test]
    fn rename_refuses_a_taken_name() {
        let mut store = store();
        let a = account("a");
        let b = account("b");
        store.insert_account(&a).unwrap();
        store.insert_account(&b).unwrap();
        assert!(
            store
                .rename_account(&a.id, &Name::parse("b").unwrap())
                .is_err()
        );
        assert_eq!(store.account(&a.id).unwrap().unwrap().name, "a");
    }

    #[test]
    fn summaries_count_limits_errors_and_tokens() {
        let store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        let key_id = KeyId::generate().unwrap();
        store
            .insert_key(&key_id, &Name::parse("k").unwrap(), "hash", 1)
            .unwrap();
        let row = |reason: &str, status: u16, input: i64| LogRow {
            ts: 100,
            key_id: Some(key_id.clone()),
            key: Some("k".to_owned()),
            account_id: Some(acct.id.clone()),
            account: Some("a".to_owned()),
            reason: reason.to_owned(),
            status,
            input: Some(input),
            cache_read: Some(5),
            output: Some(2),
            ..LogRow::default()
        };
        store.insert_log(&row("new", 200, 10)).unwrap();
        store.insert_log(&row("limit", 429, 0)).unwrap();
        store.insert_log(&row("new", 502, 10)).unwrap();
        let summary = store.log_summary(0).unwrap();
        assert_eq!(
            (summary.requests, summary.limits, summary.errors),
            (3, 1, 1)
        );
        let used = store.account_use_since(0).unwrap();
        assert_eq!(
            used.first()
                .map(|u| (&u.account_id, u.requests, u.input, u.cached)),
            Some((&acct.id, 2, 30, 10))
        );
        assert_eq!(store.key_last_used().unwrap(), vec![(key_id, 100)]);
    }

    fn usage(windows: &[(&str, f64, Option<i64>)]) -> Usage {
        Usage {
            windows: windows
                .iter()
                .map(|(label, used, reset_at)| crate::provider::Window {
                    label: (*label).to_owned(),
                    used: *used,
                    reset_at: *reset_at,
                })
                .collect(),
        }
    }

    fn block_resets(store: &Store, id: &AccountId) -> Vec<(Scope, Option<i64>)> {
        store
            .account(id)
            .unwrap()
            .unwrap()
            .blocks
            .into_iter()
            .map(|block| (block.scope, block.reset_at))
            .collect()
    }

    #[test]
    fn usage_reading_ends_open_account_block_at_latest_exhausted_reset() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        let family = Scope::Family("opus".to_owned());
        store
            .set_block(&acct.id, &Scope::Account, None, None, 10)
            .unwrap();
        store.set_block(&acct.id, &family, None, None, 10).unwrap();

        let reading = usage(&[
            ("5h", 1.0, Some(400)),
            ("7d", 1.0, Some(900)),
            ("1mo", 0.5, Some(5000)),
        ]);
        store.set_usage(&acct.id, &reading, 20).unwrap();

        assert_eq!(
            block_resets(&store, &acct.id),
            vec![(Scope::Account, Some(900)), (family, None)]
        );
    }

    #[test]
    fn usage_reading_without_exhausted_window_ends_open_block_now() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        store
            .set_block(&acct.id, &Scope::Account, None, None, 10)
            .unwrap();

        store
            .set_usage(&acct.id, &usage(&[("5h", 0.2, Some(400))]), 20)
            .unwrap();

        assert_eq!(
            block_resets(&store, &acct.id),
            vec![(Scope::Account, Some(20))]
        );
    }

    #[test]
    fn usage_reading_keeps_block_open_when_reset_is_unknown_or_reading_is_older() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        store
            .set_block(&acct.id, &Scope::Account, None, None, 10)
            .unwrap();

        store
            .set_usage(&acct.id, &usage(&[("7d", 0.3, Some(400))]), 5)
            .unwrap();
        store
            .set_usage(&acct.id, &usage(&[("7d", 1.0, None)]), 20)
            .unwrap();

        assert_eq!(block_resets(&store, &acct.id), vec![(Scope::Account, None)]);
    }

    #[test]
    fn usage_reading_leaves_timed_block_alone() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        store
            .set_block(&acct.id, &Scope::Account, Some(700), None, 10)
            .unwrap();

        store
            .set_usage(&acct.id, &usage(&[("7d", 0.1, Some(400))]), 20)
            .unwrap();

        assert_eq!(
            block_resets(&store, &acct.id),
            vec![(Scope::Account, Some(700))]
        );
    }

    #[test]
    fn usage_history_keeps_only_changed_readings() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        store
            .set_usage(
                &acct.id,
                &usage(&[("5h", 0.1, Some(50)), ("7d", 0.2, None)]),
                10,
            )
            .unwrap();
        store
            .set_usage(
                &acct.id,
                &usage(&[("5h", 0.1, Some(50)), ("7d", 0.3, None)]),
                20,
            )
            .unwrap();
        store
            .set_usage(
                &acct.id,
                &usage(&[("5h", 0.1, Some(90)), ("7d", 0.3, None)]),
                30,
            )
            .unwrap();
        let samples: Vec<(String, i64)> = store
            .usage_history(0)
            .unwrap()
            .into_iter()
            .map(|s| (s.label, s.at))
            .collect();
        assert_eq!(
            samples,
            [
                ("5h".to_owned(), 10),
                ("5h".to_owned(), 30),
                ("7d".to_owned(), 10),
                ("7d".to_owned(), 20)
            ]
        );
    }

    #[test]
    fn usage_history_starts_with_the_reading_before_the_range() {
        let mut store = store();
        let acct = account("a");
        store.insert_account(&acct).unwrap();
        for (at, used) in [(10, 0.1), (20, 0.2), (30, 0.3)] {
            store
                .set_usage(&acct.id, &usage(&[("7d", used, None)]), at)
                .unwrap();
        }
        let ats: Vec<i64> = store
            .usage_history(25)
            .unwrap()
            .iter()
            .map(|s| s.at)
            .collect();
        assert_eq!(ats, [20, 30]);
    }

    #[test]
    fn usage_history_follows_renames_and_clears_on_remove() {
        let mut store = store();
        let acct = account("old");
        store.insert_account(&acct).unwrap();
        store
            .set_usage(&acct.id, &usage(&[("7d", 0.5, None)]), 1)
            .unwrap();
        store
            .rename_account(&acct.id, &Name::parse("new").unwrap())
            .unwrap();
        let ids: Vec<AccountId> = store
            .usage_history(0)
            .unwrap()
            .into_iter()
            .map(|s| s.account_id)
            .collect();
        assert_eq!(ids, std::slice::from_ref(&acct.id));
        store.remove_account(&acct.id, 10).unwrap();
        assert_eq!(store.usage_history(0).unwrap(), []);
    }

    #[test]
    fn usage_for_an_unknown_account_records_nothing() {
        let mut store = store();
        let ghost = AccountId::from_stored("acc_ghost".to_owned());
        store
            .set_usage(&ghost, &usage(&[("7d", 0.5, None)]), 1)
            .unwrap();
        assert_eq!(store.usage_history(0).unwrap(), []);
    }

    #[test]
    fn log_pages_rows_and_sessions() {
        let store = store();
        for (ts, session) in [(1, "s1"), (2, "s2"), (3, "s1"), (4, "s1")] {
            store
                .insert_log(&LogRow {
                    ts,
                    session: Some(session.to_owned()),
                    reason: "new".to_owned(),
                    status: if ts == 3 { 500 } else { 200 },
                    input: Some(ts),
                    ..LogRow::default()
                })
                .unwrap();
        }
        let page: Vec<i64> = store
            .log_before(4, 2)
            .unwrap()
            .iter()
            .map(|r| r.ts)
            .collect();
        assert_eq!(page, [3, 2]);
        assert_eq!(store.log_row(2).unwrap().map(|r| r.ts), Some(2));
        assert_eq!(store.log_row(99).unwrap(), None);
        let session: Vec<i64> = store
            .log_session("s1", 2)
            .unwrap()
            .iter()
            .map(|r| r.ts)
            .collect();
        assert_eq!(session, [3, 4]);
        let points = store.log_points(2).unwrap();
        assert_eq!(points.len(), 3);
        assert_eq!(
            points
                .iter()
                .filter(|p| p.outcome == PointOutcome::Error)
                .count(),
            1
        );
        assert_eq!(points.first().map(|p| p.input), Some(2));
    }

    #[test]
    fn capability_negotiation_is_excluded_from_error_summaries_and_failed_points() {
        let store = store();
        let acct = account("devin-1");
        store.insert_account(&acct).unwrap();
        for row in [
            LogRow {
                ts: 10,
                account_id: Some(acct.id.clone()),
                account: Some("devin-1".to_owned()),
                reason: "capability".to_owned(),
                status: 400,
                error: Some(
                    "capability_rejected: beta_header:advanced-tool-use-2025-11-20".to_owned(),
                ),
                ..LogRow::default()
            },
            LogRow {
                ts: 11,
                account_id: Some(acct.id.clone()),
                account: Some("devin-1".to_owned()),
                reason: "new".to_owned(),
                status: 400,
                error: Some(
                    "capability_rejected: beta_header:context-management-2025-06-27".to_owned(),
                ),
                ..LogRow::default()
            },
            LogRow {
                ts: 12,
                account_id: Some(acct.id),
                account: Some("devin-1".to_owned()),
                reason: "new".to_owned(),
                status: 502,
                error: Some("upstream failed".to_owned()),
                ..LogRow::default()
            },
        ] {
            store.insert_log(&row).unwrap();
        }
        let summary = store.log_summary(0).unwrap();
        assert_eq!(summary.requests, 3);
        assert_eq!(summary.limits, 0);
        assert_eq!(summary.errors, 1);

        let points = store.log_points(0).unwrap();
        assert_eq!(
            points
                .iter()
                .filter(|p| p.outcome == PointOutcome::Capability)
                .count(),
            2
        );
        assert_eq!(
            points
                .iter()
                .filter(|p| p.outcome == PointOutcome::Error)
                .count(),
            1
        );

        let account_use = store.account_use_since(0).unwrap();
        assert_eq!(account_use.len(), 1);
        assert_eq!(account_use[0].requests, 1);
    }

    #[test]
    fn migrates_legacy_v0_database_losslessly() {
        let path = db_path();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE accounts (
                    name TEXT PRIMARY KEY,
                    provider TEXT NOT NULL,
                    method TEXT NOT NULL,
                    secret TEXT NOT NULL,
                    state TEXT NOT NULL DEFAULT 'active',
                    block_scope TEXT,
                    block_reset INTEGER,
                    inactive_reason TEXT,
                    usage TEXT,
                    usage_at INTEGER,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE keys (
                    name TEXT PRIMARY KEY,
                    hash TEXT NOT NULL UNIQUE,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE catalog (
                    account TEXT NOT NULL REFERENCES accounts(name) ON DELETE CASCADE,
                    model TEXT NOT NULL,
                    caps TEXT NOT NULL,
                    fetched_at INTEGER NOT NULL,
                    PRIMARY KEY (account, model)
                );
                CREATE TABLE log (
                    id INTEGER PRIMARY KEY,
                    ts INTEGER NOT NULL,
                    key TEXT,
                    session TEXT,
                    api TEXT NOT NULL,
                    model TEXT NOT NULL,
                    account TEXT,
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
                CREATE TABLE usage_history (
                    account TEXT NOT NULL REFERENCES accounts(name) ON DELETE CASCADE,
                    label TEXT NOT NULL,
                    at INTEGER NOT NULL,
                    used REAL NOT NULL,
                    reset_at INTEGER
                );
                CREATE TABLE meta (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                INSERT INTO accounts VALUES (
                    'claude-1', 'anthropic', 'oauth',
                    '{\"type\":\"key\",\"key\":\"secret-1\"}',
                    'blocked', 'family:opus', 9999999999, NULL, NULL, NULL, 100
                );
                INSERT INTO accounts VALUES (
                    'dead-1', 'openai', 'key',
                    '{\"type\":\"key\",\"key\":\"secret-2\"}',
                    'inactive', NULL, NULL, 'expired', NULL, NULL, 200
                );
                INSERT INTO keys VALUES ('macbook', 'hash-mac', 50);
                INSERT INTO catalog VALUES ('claude-1', 'claude-opus-4-6', '{}', 100);
                INSERT INTO usage_history VALUES ('claude-1', '5h', 120, 0.5, 500);
                INSERT INTO log VALUES (
                    1, 150, 'macbook', 'sess-1', 'messages', 'claude-opus-4-6',
                    'claude-1', 'new', 200, NULL, NULL, 10, 5, 0, 2, 100
                );
                INSERT INTO log VALUES (
                    2, 160, 'removed-key', 'sess-2', 'messages', 'claude-opus-4-6',
                    'removed-acct', 'new', 200, NULL, NULL, 10, 0, 0, 2, 100
                );
                INSERT INTO meta VALUES ('host_id', 'urn:uuid:abc');
                ",
            )
            .unwrap();
        }

        let store = Store::open(&path).unwrap();
        let accounts = store.accounts().unwrap();
        assert_eq!(accounts.len(), 2);
        let claude = accounts.iter().find(|a| a.name == "claude-1").unwrap();
        assert!(claude.id.as_str().starts_with("acc_"));
        assert_eq!(claude.state, State::Active);
        assert_eq!(claude.blocks.len(), 1);
        assert_eq!(claude.blocks[0].scope, Scope::Family("opus".to_owned()));
        assert_eq!(claude.blocks[0].reset_at, Some(9_999_999_999));

        let dead = accounts.iter().find(|a| a.name == "dead-1").unwrap();
        assert_eq!(
            dead.state,
            State::Inactive {
                reason: "expired".to_owned()
            }
        );

        let keys = store.keys().unwrap();
        assert_eq!(keys.len(), 1);
        assert!(keys[0].id.as_str().starts_with("key_"));
        assert_eq!(keys[0].name, "macbook");

        let catalog = store.catalog().unwrap();
        assert!(catalog.get(&claude.id, "claude-opus-4-6").is_some());

        let history = store.usage_history(0).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].account_id, claude.id);

        let logs = store.log_after(0, 10).unwrap();
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].account_id, Some(claude.id.clone()));
        assert_eq!(logs[0].account.as_deref(), Some("claude-1"));
        assert!(!logs[0].account_deleted);
        assert_eq!(logs[0].key_id, Some(keys[0].id.clone()));
        assert!(!logs[0].key_deleted);

        assert_eq!(logs[1].account_id, None);
        assert_eq!(logs[1].account.as_deref(), Some("removed-acct"));
        assert!(logs[1].account_deleted);
        assert_eq!(logs[1].key_id, None);
        assert_eq!(logs[1].key.as_deref(), Some("removed-key"));
        assert!(logs[1].key_deleted);

        assert_eq!(
            store.meta("host_id").unwrap().as_deref(),
            Some("urn:uuid:abc")
        );
    }

    #[test]
    fn usage_error_preserves_last_usage_and_clears_on_success_or_relogin() {
        let mut store = store();
        let acct = account("devin-1");
        store.insert_account(&acct).unwrap();

        let reading = usage(&[("7d", 0.4, Some(500))]);
        store.set_usage(&acct.id, &reading, 100).unwrap();
        store
            .set_usage_error(&acct.id, "upstream 502", 200)
            .unwrap();

        let loaded = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(loaded.usage, Some(reading.clone()));
        assert_eq!(loaded.usage_at, Some(100));
        assert_eq!(loaded.usage_error.as_deref(), Some("upstream 502"));
        assert_eq!(loaded.usage_error_at, Some(200));

        store.set_usage(&acct.id, &Usage::default(), 250).unwrap();
        let after_empty = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(after_empty.usage, Some(reading));
        assert_eq!(after_empty.usage_error.as_deref(), Some("upstream 502"));

        let next = usage(&[("7d", 0.5, Some(500))]);
        store.set_usage(&acct.id, &next, 300).unwrap();
        let cleared = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(cleared.usage, Some(next));
        assert_eq!(cleared.usage_error, None);
        assert_eq!(cleared.usage_error_at, None);

        store.set_usage_error(&acct.id, "expired", 400).unwrap();
        store
            .replace_secret(
                &acct.id,
                &Secret::Key {
                    key: "fresh".to_owned(),
                },
            )
            .unwrap();
        let relogged = store.account(&acct.id).unwrap().unwrap();
        assert_eq!(relogged.usage_error, None);
    }

    #[test]
    fn migrates_v1_database_to_v2_adding_usage_error_columns() {
        let path = db_path();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE accounts (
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
                CREATE TABLE account_blocks (
                    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                    scope TEXT NOT NULL,
                    reset_at INTEGER,
                    reason TEXT,
                    created_at INTEGER NOT NULL,
                    PRIMARY KEY (account_id, scope)
                );
                CREATE TABLE keys (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    hash TEXT UNIQUE,
                    created_at INTEGER NOT NULL,
                    deleted_at INTEGER
                );
                CREATE TABLE catalog (
                    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                    model TEXT NOT NULL,
                    caps TEXT NOT NULL,
                    fetched_at INTEGER NOT NULL,
                    PRIMARY KEY (account_id, model)
                );
                CREATE TABLE log (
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
                CREATE TABLE usage_history (
                    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                    label TEXT NOT NULL,
                    at INTEGER NOT NULL,
                    used REAL NOT NULL,
                    reset_at INTEGER
                );
                CREATE TABLE meta (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                INSERT INTO accounts VALUES (
                    'acc_v1', 'devin-1', 'devin', 'oauth',
                    '{\"type\":\"key\",\"key\":\"k\"}',
                    'active', NULL, NULL, NULL, 100, NULL
                );
                PRAGMA user_version = 1;
                ",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let id = AccountId::from_stored("acc_v1".to_owned());
        store.set_usage_error(&id, "timeout", 500).unwrap();
        let loaded = store.account(&id).unwrap().unwrap();
        assert_eq!(loaded.usage_error.as_deref(), Some("timeout"));
        assert_eq!(loaded.usage_error_at, Some(500));
    }

    #[test]
    fn migrates_v2_database_to_v3_preserving_rows() {
        let path = db_path();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE accounts (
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
                CREATE TABLE account_blocks (
                    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                    scope TEXT NOT NULL,
                    reset_at INTEGER,
                    reason TEXT,
                    created_at INTEGER NOT NULL,
                    PRIMARY KEY (account_id, scope)
                );
                CREATE TABLE keys (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    hash TEXT UNIQUE,
                    created_at INTEGER NOT NULL,
                    deleted_at INTEGER
                );
                CREATE TABLE catalog (
                    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                    model TEXT NOT NULL,
                    caps TEXT NOT NULL,
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (account_id, model)
                );
                CREATE TABLE log (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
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
                CREATE TABLE usage_history (
                    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                    label TEXT NOT NULL,
                    at INTEGER NOT NULL,
                    used REAL NOT NULL,
                    reset_at INTEGER
                );
                CREATE TABLE meta (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                INSERT INTO accounts VALUES (
                    'acc_r', 'acct-v2', 'openai', 'key',
                    '{\"type\":\"key\",\"key\":\"k\"}',
                    'active', NULL, NULL, NULL, NULL, NULL, 100, NULL
                );
                INSERT INTO keys VALUES ('key_v2', 'laptop', 'deadbeef', 100, NULL);
                INSERT INTO log (ts, key_id, key_name, api, model, reason, status, input, output, duration_ms)
                VALUES (200, 'key_v2', 'laptop', 'chat', 'gpt-5', 'new', 200, 10, 5, 42);
                PRAGMA user_version = 2;
                ",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let keys = store.keys().unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].name, "laptop");
        assert!(keys[0].policy.is_empty());
        assert_eq!(keys[0].expires_at, None);

        let logs = store.log_after(0, 10).unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].model, "gpt-5");
        assert_eq!(logs[0].cost_usd, None);

        let acc = AccountId::from_stored("acc_r".to_owned());
        store
            .upsert_resource(&ResourceRow {
                kind: "file".to_owned(),
                resource_id: "file-1".to_owned(),
                account_id: acc.clone(),
                key_id: Some(keys[0].id.clone()),
                model: None,
                created_at: 300,
                expires_at: None,
            })
            .unwrap();
        assert_eq!(
            store
                .lookup_resource("file", "file-1")
                .unwrap()
                .map(|r| r.account_id),
            Some(acc)
        );
    }
}
