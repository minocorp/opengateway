use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use http::HeaderMap;
use proto::decision::ir::canonical_json;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{CacheConfig, CacheMode, CacheScope};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS cache_entries (
    cache_key TEXT PRIMARY KEY,
    api TEXT NOT NULL,
    model TEXT NOT NULL,
    status INTEGER NOT NULL,
    content_type TEXT NOT NULL,
    is_stream INTEGER NOT NULL,
    body BLOB NOT NULL,
    size_bytes INTEGER NOT NULL,
    saved_input_tokens INTEGER NOT NULL DEFAULT 0,
    saved_output_tokens INTEGER NOT NULL DEFAULT 0,
    saved_cost_usd REAL NOT NULL DEFAULT 0.0,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    last_hit_at INTEGER NOT NULL,
    hit_count INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS cache_expires ON cache_entries (expires_at);
CREATE INDEX IF NOT EXISTS cache_lru ON cache_entries (last_hit_at);
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheDirective {
    Default,
    ForceOn,
    BypassRead,
    NoStore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheOutcome {
    Hit,
    Miss,
    Bypass,
}

impl CacheOutcome {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "HIT",
            Self::Miss => "MISS",
            Self::Bypass => "BYPASS",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndpointClass {
    Generation,
    Embeddings,
    Decision,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedEntry {
    pub(crate) status: u16,
    pub(crate) content_type: String,
    pub(crate) is_stream: bool,
    pub(crate) body: Bytes,
    pub(crate) saved_cost_usd: f64,
}

struct CachedRow {
    status: i64,
    content_type: String,
    is_stream: i64,
    body: Vec<u8>,
    saved_cost_usd: f64,
    expires_at: i64,
}

pub(crate) struct NewEntry<'a> {
    pub(crate) cache_key: &'a str,
    pub(crate) api: &'a str,
    pub(crate) model: &'a str,
    pub(crate) status: u16,
    pub(crate) content_type: &'a str,
    pub(crate) is_stream: bool,
    pub(crate) body: &'a [u8],
    pub(crate) saved_input_tokens: u64,
    pub(crate) saved_output_tokens: u64,
    pub(crate) saved_cost_usd: f64,
    pub(crate) ttl_secs: u64,
    pub(crate) now: i64,
}

pub(crate) struct ResponseCache {
    conn: Mutex<Connection>,
    config: CacheConfig,
}

impl ResponseCache {
    pub(crate) fn open(path: &Path, config: CacheConfig) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        restrict_permissions(path);
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
            config,
        })
    }

    pub(crate) fn config(&self) -> &CacheConfig {
        &self.config
    }

    pub(crate) fn should_use(
        &self,
        class: EndpointClass,
        deterministic: bool,
        directive: CacheDirective,
    ) -> (bool, bool) {
        if self.config.mode == CacheMode::Off {
            return (false, false);
        }
        match directive {
            CacheDirective::NoStore => (false, false),
            CacheDirective::BypassRead => (false, true),
            CacheDirective::ForceOn => (true, true),
            CacheDirective::Default => {
                let eligible = match class {
                    EndpointClass::Embeddings | EndpointClass::Decision => true,
                    EndpointClass::Generation => match self.config.mode {
                        CacheMode::Off => false,
                        CacheMode::Deterministic => deterministic,
                        CacheMode::All => true,
                    },
                };
                (eligible, eligible)
            }
        }
    }

    pub(crate) fn ttl_for(&self, class: EndpointClass, override_secs: Option<u64>) -> u64 {
        if let Some(ttl) = override_secs {
            return ttl;
        }
        match class {
            EndpointClass::Generation => self.config.default_ttl_secs,
            EndpointClass::Embeddings => self.config.embeddings_ttl_secs,
            EndpointClass::Decision => self.config.decision_ttl_secs,
        }
    }

    pub(crate) fn build_key(
        &self,
        key_id: &str,
        api: &str,
        endpoint: &str,
        model: &str,
        stream: bool,
        body: &[u8],
    ) -> String {
        let mut hasher = Sha256::new();
        match self.config.scope {
            CacheScope::Key => {
                hasher.update(b"key:");
                hasher.update(key_id.as_bytes());
            }
            CacheScope::Shared => hasher.update(b"shared"),
        }
        hasher.update(b"\0");
        hasher.update(api.as_bytes());
        hasher.update(b"\0");
        hasher.update(endpoint.as_bytes());
        hasher.update(b"\0");
        hasher.update(model.as_bytes());
        hasher.update(b"\0");
        hasher.update(if stream { b"1" } else { b"0" });
        hasher.update(b"\0");
        if let Ok(value) = serde_json::from_slice::<Value>(body) {
            hasher.update(canonical_json(&value).as_bytes());
        } else {
            hasher.update(body);
        }
        hasher
            .finalize()
            .iter()
            .flat_map(|byte| [byte >> 4, byte & 0x0f])
            .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
            .collect()
    }

    pub(crate) fn get(&self, cache_key: &str, now: i64) -> Option<CachedEntry> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let row = conn
            .query_row(
                "SELECT status, content_type, is_stream, body, saved_cost_usd, expires_at
                 FROM cache_entries
                 WHERE cache_key = ?1",
                [cache_key],
                |row| {
                    Ok(CachedRow {
                        status: row.get(0)?,
                        content_type: row.get(1)?,
                        is_stream: row.get(2)?,
                        body: row.get(3)?,
                        saved_cost_usd: row.get(4)?,
                        expires_at: row.get(5)?,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()?;
        if row.expires_at <= now {
            if let Err(error) = conn.execute(
                "DELETE FROM cache_entries WHERE cache_key = ?1",
                [cache_key],
            ) {
                tracing::debug!(%error, "cache expire delete failed");
            }
            return None;
        }
        if let Err(error) = conn.execute(
            "UPDATE cache_entries SET last_hit_at = ?1, hit_count = hit_count + 1 WHERE cache_key = ?2",
            params![now, cache_key],
        ) {
            tracing::debug!(%error, "cache hit counter update failed");
        }
        Some(CachedEntry {
            status: u16::try_from(row.status).unwrap_or(200),
            content_type: row.content_type,
            is_stream: row.is_stream != 0,
            body: Bytes::from(row.body),
            saved_cost_usd: row.saved_cost_usd,
        })
    }

    pub(crate) fn put(&self, entry: &NewEntry<'_>) {
        let max_bytes = self.config.max_bytes();
        let size = u64::try_from(entry.body.len()).unwrap_or(u64::MAX);
        if max_bytes == 0 || size > max_bytes {
            return;
        }
        let expires_at = entry
            .now
            .saturating_add(i64::try_from(entry.ttl_secs).unwrap_or(i64::MAX));
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(error) = conn.execute(
            "INSERT OR REPLACE INTO cache_entries
             (cache_key, api, model, status, content_type, is_stream, body, size_bytes,
              saved_input_tokens, saved_output_tokens, saved_cost_usd,
              created_at, expires_at, last_hit_at, hit_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?12, 0)",
            params![
                entry.cache_key,
                entry.api,
                entry.model,
                i64::from(entry.status),
                entry.content_type,
                i64::from(entry.is_stream),
                entry.body,
                i64::try_from(size).unwrap_or(i64::MAX),
                i64::try_from(entry.saved_input_tokens).unwrap_or(i64::MAX),
                i64::try_from(entry.saved_output_tokens).unwrap_or(i64::MAX),
                entry.saved_cost_usd,
                entry.now,
                expires_at,
            ],
        ) {
            tracing::debug!(%error, "cache insert failed");
            return;
        }
        evict_if_needed(&conn, max_bytes, entry.now);
    }
}

fn evict_if_needed(conn: &Connection, max_bytes: u64, now: i64) {
    if let Err(error) = conn.execute("DELETE FROM cache_entries WHERE expires_at <= ?1", [now]) {
        tracing::debug!(%error, "cache ttl eviction failed");
    }
    let total: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM cache_entries",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let mut excess = u64::try_from(total).unwrap_or(0).saturating_sub(max_bytes);
    if excess == 0 {
        return;
    }
    let Ok(mut stmt) =
        conn.prepare("SELECT cache_key, size_bytes FROM cache_entries ORDER BY last_hit_at ASC")
    else {
        return;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    }) else {
        return;
    };
    let mut to_delete = Vec::new();
    for row in rows.flatten() {
        to_delete.push(row.0);
        excess = excess.saturating_sub(u64::try_from(row.1).unwrap_or(0));
        if excess == 0 {
            break;
        }
    }
    for key in to_delete {
        if let Err(error) = conn.execute("DELETE FROM cache_entries WHERE cache_key = ?1", [key]) {
            tracing::debug!(%error, "cache lru eviction failed");
        }
    }
}

pub(crate) fn parse_directive(headers: &HeaderMap) -> (CacheDirective, Option<u64>) {
    let ttl = headers
        .get("x-opengateway-cache-ttl")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if let Some(cc) = headers
        .get(http::header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
    {
        let lower = cc.to_ascii_lowercase();
        if lower.contains("no-store") {
            return (CacheDirective::NoStore, ttl);
        }
        if lower.contains("no-cache") {
            return (CacheDirective::BypassRead, ttl);
        }
    }
    if let Some(custom) = headers
        .get("x-opengateway-cache")
        .and_then(|v| v.to_str().ok())
    {
        match custom.trim().to_ascii_lowercase().as_str() {
            "no-store" | "off" => return (CacheDirective::NoStore, ttl),
            "bypass" => return (CacheDirective::BypassRead, ttl),
            "on" | "force" => return (CacheDirective::ForceOn, ttl),
            _ => {}
        }
    }
    (CacheDirective::Default, ttl)
}

fn restrict_permissions(db: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        let path = PathBuf::from(name);
        if path.exists()
            && let Err(error) = std::fs::set_permissions(&path, Permissions::from_mode(0o600))
        {
            tracing::debug!(%error, path = %path.display(), "cache chmod failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_key_ignores_json_field_order_and_isolates_by_key() {
        let path = std::env::temp_dir().join(format!("og-cache-key-{}.db", std::process::id()));
        let cache = ResponseCache::open(&path, CacheConfig::default()).unwrap();
        let k1 = cache.build_key(
            "key_a",
            "chat",
            "/v1/chat/completions",
            "m",
            false,
            br#"{"b":2,"a":1}"#,
        );
        let k2 = cache.build_key(
            "key_a",
            "chat",
            "/v1/chat/completions",
            "m",
            false,
            br#"{"a":1,"b":2}"#,
        );
        let k3 = cache.build_key(
            "key_b",
            "chat",
            "/v1/chat/completions",
            "m",
            false,
            br#"{"a":1,"b":2}"#,
        );
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn stores_hits_expires_and_evicts_lru() {
        let path = std::env::temp_dir().join(format!("og-cache-lru-{}.db", std::process::id()));
        let config = CacheConfig {
            max_mb: 1,
            ..CacheConfig::default()
        };
        let cache = ResponseCache::open(&path, config).unwrap();
        cache.put(&NewEntry {
            cache_key: "k1",
            api: "chat",
            model: "m",
            status: 200,
            content_type: "application/json",
            is_stream: false,
            body: b"{\"ok\":true}",
            saved_input_tokens: 10,
            saved_output_tokens: 5,
            saved_cost_usd: 0.01,
            ttl_secs: 60,
            now: 1000,
        });
        let hit = cache.get("k1", 1010).unwrap();
        assert_eq!(hit.body.as_ref(), b"{\"ok\":true}");
        assert!((hit.saved_cost_usd - 0.01).abs() < 1e-9);
        assert!(cache.get("k1", 1061).is_none());
        std::fs::remove_file(&path).ok();
    }
}
