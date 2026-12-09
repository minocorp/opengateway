use rusqlite::{OptionalExtension, Row, params};

use super::{LOG_FROM, LOG_SELECT, LogRow, Result, Store, read_log};
use crate::id::{AccountId, KeyId};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum PointOutcome {
    #[default]
    Ok,
    Limit,
    Error,
    Capability,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Point {
    pub(crate) ts: i64,
    pub(crate) key_id: Option<KeyId>,
    pub(crate) key: Option<String>,
    pub(crate) key_deleted: bool,
    pub(crate) model: String,
    pub(crate) account_id: Option<AccountId>,
    pub(crate) account: Option<String>,
    pub(crate) account_deleted: bool,
    pub(crate) outcome: PointOutcome,
    pub(crate) input: i64,
    pub(crate) cache_read: i64,
    pub(crate) cache_write: i64,
    pub(crate) output: i64,
    pub(crate) duration_ms: i64,
}

const POINT_SELECT: &str = "
    l.ts,
    l.key_id,
    COALESCE(k.name, l.key_name),
    CASE WHEN k.deleted_at IS NOT NULL OR (l.key_id IS NULL AND l.key_name IS NOT NULL) THEN 1 ELSE 0 END,
    l.model,
    l.account_id,
    COALESCE(a.name, l.account_name),
    CASE WHEN a.deleted_at IS NOT NULL OR (l.account_id IS NULL AND l.account_name IS NOT NULL) THEN 1 ELSE 0 END,
    l.reason = 'limit',
    l.reason = 'capability' OR COALESCE(l.error, '') LIKE 'capability_rejected:%',
    l.status >= 400 OR l.error IS NOT NULL,
    COALESCE(l.input, 0),
    COALESCE(l.cache_read, 0),
    COALESCE(l.cache_write, 0),
    COALESCE(l.output, 0),
    l.duration_ms
";

fn read_point(row: &Row<'_>) -> rusqlite::Result<Point> {
    let limit: bool = row.get(8)?;
    let capability: bool = row.get(9)?;
    let failed: bool = row.get(10)?;
    let outcome = if limit {
        PointOutcome::Limit
    } else if capability {
        PointOutcome::Capability
    } else if failed {
        PointOutcome::Error
    } else {
        PointOutcome::Ok
    };
    Ok(Point {
        ts: row.get(0)?,
        key_id: row.get::<_, Option<String>>(1)?.map(KeyId::from_stored),
        key: row.get(2)?,
        key_deleted: row.get::<_, i64>(3)? != 0,
        model: row.get(4)?,
        account_id: row.get::<_, Option<String>>(5)?.map(AccountId::from_stored),
        account: row.get(6)?,
        account_deleted: row.get::<_, i64>(7)? != 0,
        outcome,
        input: row.get(11)?,
        cache_read: row.get(12)?,
        cache_write: row.get(13)?,
        output: row.get(14)?,
        duration_ms: row.get(15)?,
    })
}

impl Store {
    pub(crate) fn log_points(&self, since: i64) -> Result<Vec<Point>> {
        self.points("l.ts >= ?1", since)
    }

    pub(crate) fn limit_points(&self, since: i64) -> Result<Vec<Point>> {
        self.points("l.ts >= ?1 AND l.reason = 'limit'", since)
    }

    pub(crate) fn log_points_for_account(
        &self,
        account_id: &AccountId,
        since: i64,
    ) -> Result<Vec<Point>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {POINT_SELECT} {LOG_FROM}
             WHERE l.account_id = ?1 AND l.ts >= ?2 ORDER BY l.id"
        ))?;
        let rows = stmt.query_map(params![account_id.as_str(), since], read_point)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn points(&self, filter: &str, since: i64) -> Result<Vec<Point>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {POINT_SELECT} {LOG_FROM} WHERE {filter} ORDER BY l.id"
        ))?;
        let rows = stmt.query_map([since], read_point)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn log_before(&self, before_id: i64, limit: u32) -> Result<Vec<LogRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {LOG_SELECT} {LOG_FROM} WHERE l.id < ?1 ORDER BY l.id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![before_id, limit], read_log)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn log_for_account(
        &self,
        account_id: &AccountId,
        limit: u32,
    ) -> Result<Vec<LogRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {LOG_SELECT} {LOG_FROM}
             WHERE l.account_id = ?1 ORDER BY l.ts DESC, l.id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![account_id.as_str(), limit], read_log)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn log_for_account_since(
        &self,
        account_id: &AccountId,
        since: i64,
    ) -> Result<Vec<LogRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {LOG_SELECT} {LOG_FROM}
             WHERE l.account_id = ?1 AND l.ts >= ?2 ORDER BY l.id"
        ))?;
        let rows = stmt.query_map(params![account_id.as_str(), since], read_log)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn log_row(&self, id: i64) -> Result<Option<LogRow>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {LOG_SELECT} {LOG_FROM} WHERE l.id = ?1"),
                [id],
                read_log,
            )
            .optional()?)
    }

    pub(crate) fn log_session(&self, session: &str, limit: u32) -> Result<Vec<LogRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {LOG_SELECT} FROM (SELECT * FROM log WHERE session = ?1 ORDER BY id DESC LIMIT ?2) l
             LEFT JOIN keys k ON k.id = l.key_id
             LEFT JOIN accounts a ON a.id = l.account_id
             ORDER BY l.id"
        ))?;
        let rows = stmt.query_map(params![session, limit], read_log)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
