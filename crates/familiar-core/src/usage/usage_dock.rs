use crate::models::{SourceHealth, TokenCounts, UsageRecord};
use chrono::NaiveDate;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

pub const USAGE_DOCK_APP_ID: i64 = 1_096_041_777;
pub const USAGE_DOCK_MIN_SCHEMA: i64 = 1_005_000;
/// Minimum WAL-reset safe SQLite version required alongside agent-usage-dock v1.5+.
pub const MIN_SAFE_SQLITE_VERSION_NUM: i32 = 3_051_003;

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbRevision {
    db_len: u64,
    db_mtime_ms: u128,
    wal_len: u64,
    wal_mtime_ms: u128,
    epoch: String,
    records_rev: i64,
}

#[derive(Debug, Default)]
pub struct UsageDockReader {
    cached_path: Option<PathBuf>,
    cached_rev: Option<DbRevision>,
    cached_records: Vec<UsageRecord>,
    rev: u64,
}

#[derive(Debug, Clone, Default)]
struct LegacyBucket {
    requests: u64,
    input: u64,
    cache_read: u64,
    cache_write: u64,
    cache_write_1h: u64,
    output: u64,
}

impl LegacyBucket {
    fn is_empty(&self) -> bool {
        self.requests == 0
            && self.input == 0
            && self.cache_read == 0
            && self.cache_write == 0
            && self.cache_write_1h == 0
            && self.output == 0
    }
}

fn file_sig(path: &Path) -> (u64, u128) {
    match fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .unwrap_or(0);
            (meta.len(), mtime)
        }
        Err(_) => (0, 0),
    }
}

fn normalized_wal_sig(path: &Path) -> (u64, u128) {
    let (len, mt) = file_sig(path);
    if len == 0 {
        (0, 0)
    } else {
        (len, mt)
    }
}

pub fn sqlite_version_is_wal_safe() -> bool {
    rusqlite::version_number() >= MIN_SAFE_SQLITE_VERSION_NUM
}

/// Opens an external SQLite database strictly read-only with a short busy timeout.
pub fn open_readonly_sqlite(path: &Path) -> Result<Connection, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| format!("cannot open {} read-only: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_millis(250))
        .map_err(|e| format!("busy_timeout failed: {e}"))?;
    let _ = conn.pragma_update(None, "query_only", "ON");
    Ok(conn)
}

fn parse_evidence(raw: Option<&str>) -> (Option<i64>, u8) {
    let Some(text) = raw else {
        return (None, 2);
    };
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return (None, 2);
    };
    let meta_at = val
        .get("antigravityMetadataAt")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
    let rank = match val.get("kind").and_then(|v| v.as_str()) {
        Some("database") => 2,
        Some("transcript") => 1,
        _ => 2,
    };
    (meta_at, rank)
}

fn day_midnight_utc_ms(day: &str) -> Option<i64> {
    let d = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    d.and_hms_opt(0, 0, 0)
        .map(|dt| dt.and_utc().timestamp_millis())
}

/// Subtracts one record's counters from a map of `(model -> LegacyBucket)`, preferring the exact
/// model match first, mirroring `agent-usage-dock`'s `reconcile.ts::consume()`.
pub(crate) fn consume_legacy_models(
    models: &mut BTreeMap<String, TokenCountsWithReq>,
    rec_model: &str,
    rec_requests: u64,
    rec_tokens: &TokenCounts,
) {
    let mut keys: Vec<String> = models.keys().cloned().collect();
    keys.sort_by(|a, b| (b == rec_model).cmp(&(a == rec_model)).then_with(|| a.cmp(b)));

    let mut pend_req = rec_requests;
    let mut pend_in = rec_tokens.input;
    let mut pend_cr = rec_tokens.cache_read;
    let mut pend_cw = rec_tokens.cache_write;
    let mut pend_cw1h = rec_tokens.cache_write_1h;
    let mut pend_out = rec_tokens.output;

    for key in keys {
        if let Some(old) = models.get_mut(&key) {
            let sub = |a: &mut u64, b: &mut u64| {
                let cov = (*a).min(*b);
                *a -= cov;
                *b -= cov;
            };
            sub(&mut old.requests, &mut pend_req);
            sub(&mut old.tokens.input, &mut pend_in);
            sub(&mut old.tokens.cache_read, &mut pend_cr);
            sub(&mut old.tokens.cache_write, &mut pend_cw);
            sub(&mut old.tokens.cache_write_1h, &mut pend_cw1h);
            sub(&mut old.tokens.output, &mut pend_out);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TokenCountsWithReq {
    pub requests: u64,
    pub tokens: TokenCounts,
}

fn parse_meta_legacy_records(raw: &str, existing: &[UsageRecord]) -> Vec<UsageRecord> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    let before = obj
        .get("before")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(i64::MAX);
    let Some(days_obj) = obj.get("days").and_then(|v| v.as_object()) else {
        return Vec::new();
    };

    let mut remaining: BTreeMap<(String, String), BTreeMap<String, TokenCountsWithReq>> =
        BTreeMap::new();
    for (day, sources_val) in days_obj {
        let Some(sources) = sources_val.as_object() else {
            continue;
        };
        for (source, models_val) in sources {
            let Some(models) = models_val.as_object() else {
                continue;
            };
            let entry = remaining
                .entry((day.clone(), source.clone()))
                .or_default();
            for (model, bval) in models {
                let Some(b) = bval.as_object() else {
                    continue;
                };
                let bucket = LegacyBucket {
                    requests: b.get("requests").and_then(|v| v.as_u64()).unwrap_or(0),
                    input: b.get("input").and_then(|v| v.as_u64()).unwrap_or(0),
                    cache_read: b.get("cacheRead").and_then(|v| v.as_u64()).unwrap_or(0),
                    cache_write: b.get("cacheWrite").and_then(|v| v.as_u64()).unwrap_or(0),
                    cache_write_1h: b.get("cacheWrite1h").and_then(|v| v.as_u64()).unwrap_or(0),
                    output: b.get("output").and_then(|v| v.as_u64()).unwrap_or(0),
                };
                if !bucket.is_empty() {
                    entry.insert(
                        model.clone(),
                        TokenCountsWithReq {
                            requests: bucket.requests,
                            tokens: TokenCounts {
                                input: bucket.input,
                                cache_read: bucket.cache_read,
                                cache_write: bucket.cache_write,
                                cache_write_1h: bucket.cache_write_1h,
                                output: bucket.output,
                            },
                        },
                    );
                }
            }
        }
    }

    if remaining.is_empty() {
        return Vec::new();
    }

    let mut sorted_refs: Vec<&UsageRecord> = existing.iter().collect();
    sorted_refs.sort_by(|a, b| a.id.cmp(&b.id));
    for rec in sorted_refs {
        let ts = rec
            .ts_ms
            .or_else(|| day_midnight_utc_ms(&rec.day_utc))
            .unwrap_or(i64::MAX);
        if ts <= before {
            if let Some(models) = remaining.get_mut(&(rec.day_utc.clone(), rec.source.clone())) {
                consume_legacy_models(models, &rec.model, rec.requests, &rec.tokens);
            }
        }
    }

    let mut out = Vec::new();
    for ((day, source), models) in remaining {
        for (model, rem) in models {
            if rem.tokens.total() == 0 && rem.requests == 0 {
                continue;
            }
            out.push(UsageRecord {
                id: format!("dock:legacy:{day}:{source}:{model}"),
                source: source.clone(),
                day_utc: day.clone(),
                ts_ms: None,
                model,
                provider: None,
                session: None,
                title: None,
                project: None,
                requests: rem.requests,
                tokens: rem.tokens,
                billed_cents: None,
                metadata_at_ms: None,
                evidence_rank: 0,
            });
        }
    }
    out
}

impl UsageDockReader {
    /// Returns `(records_slice, health, monotonic_rev)` without cloning cached records.
    pub fn read_cached(
        &mut self,
        db_path: &Path,
        enabled: bool,
    ) -> (&[UsageRecord], SourceHealth, u64) {
        if !enabled {
            if !self.cached_records.is_empty() || self.cached_rev.is_some() {
                self.cached_records.clear();
                self.cached_rev = None;
                self.rev = self.rev.wrapping_add(1);
            }
            return (
                &self.cached_records,
                SourceHealth {
                    id: "usage_dock_sqlite".to_string(),
                    label: "agent-usage-dock (SQLite)".to_string(),
                    status: "disabled".to_string(),
                    record_count: 0,
                    message: None,
                },
                self.rev,
            );
        }

        if !db_path.is_file() {
            if !self.cached_records.is_empty() || self.cached_rev.is_some() {
                self.cached_records.clear();
                self.cached_rev = None;
                self.rev = self.rev.wrapping_add(1);
            }
            return (
                &self.cached_records,
                SourceHealth {
                    id: "usage_dock_sqlite".to_string(),
                    label: "agent-usage-dock (SQLite)".to_string(),
                    status: "missing".to_string(),
                    record_count: 0,
                    message: Some(format!("Not found: {}", db_path.display())),
                },
                self.rev,
            );
        }

        if !sqlite_version_is_wal_safe() {
            return (
                &self.cached_records,
                SourceHealth {
                    id: "usage_dock_sqlite".to_string(),
                    label: "agent-usage-dock (SQLite)".to_string(),
                    status: "error".to_string(),
                    record_count: 0,
                    message: Some(format!(
                        "Bundled SQLite {} is older than WAL-safe floor 3.51.3",
                        rusqlite::version()
                    )),
                },
                self.rev,
            );
        }

        let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
        let (db_len, db_mtime_ms) = file_sig(db_path);
        let (wal_len, wal_mtime_ms) = normalized_wal_sig(&wal_path);

        if self.cached_path.as_deref() == Some(db_path) {
            if let Some(prev) = &self.cached_rev {
                if prev.db_len == db_len
                    && prev.db_mtime_ms == db_mtime_ms
                    && prev.wal_len == wal_len
                    && prev.wal_mtime_ms == wal_mtime_ms
                {
                    return (
                        &self.cached_records,
                        SourceHealth {
                            id: "usage_dock_sqlite".to_string(),
                            label: "agent-usage-dock (SQLite)".to_string(),
                            status: "ready".to_string(),
                            record_count: self.cached_records.len(),
                            message: None,
                        },
                        self.rev,
                    );
                }
            }
        }

        match self.load_snapshot(db_path, db_len, db_mtime_ms, wal_len, wal_mtime_ms) {
            Ok((rev, maybe_records)) => {
                if let Some(records) = maybe_records {
                    self.cached_records = records;
                    self.rev = self.rev.wrapping_add(1);
                }
                let count = self.cached_records.len();
                self.cached_path = Some(db_path.to_path_buf());
                self.cached_rev = Some(rev);
                (
                    &self.cached_records,
                    SourceHealth {
                        id: "usage_dock_sqlite".to_string(),
                        label: "agent-usage-dock (SQLite)".to_string(),
                        status: "ready".to_string(),
                        record_count: count,
                        message: None,
                    },
                    self.rev,
                )
            }
            Err(err) => {
                // Retain prior cached records on transient SQLITE_BUSY so UI stays stable.
                (
                    &self.cached_records,
                    SourceHealth {
                        id: "usage_dock_sqlite".to_string(),
                        label: "agent-usage-dock (SQLite)".to_string(),
                        status: "error".to_string(),
                        record_count: self.cached_records.len(),
                        message: Some(err),
                    },
                    self.rev,
                )
            }
        }
    }

    pub fn read(&mut self, db_path: &Path, enabled: bool) -> (Vec<UsageRecord>, SourceHealth) {
        let (slice, health, _) = self.read_cached(db_path, enabled);
        (slice.to_vec(), health)
    }

    fn load_snapshot(
        &self,
        db_path: &Path,
        db_len: u64,
        db_mtime_ms: u128,
        wal_len: u64,
        wal_mtime_ms: u128,
    ) -> Result<(DbRevision, Option<Vec<UsageRecord>>), String> {
        let conn = open_readonly_sqlite(db_path)?;

        let app_id: i64 = conn
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(|e| format!("failed reading application_id: {e}"))?;
        if app_id != USAGE_DOCK_APP_ID {
            return Err(format!(
                "unexpected application_id {app_id} (not an agent-usage-dock store)"
            ));
        }

        let user_version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|e| format!("failed reading user_version: {e}"))?;
        if user_version < USAGE_DOCK_MIN_SCHEMA {
            return Err(format!(
                "incompatible schema user_version {user_version} (expected >= {USAGE_DOCK_MIN_SCHEMA})"
            ));
        }

        let records_rev: i64 = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'records_rev'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|v| serde_json::from_str::<i64>(&v).ok().or_else(|| v.parse().ok()))
            .unwrap_or(-1);

        let epoch: String = conn
            .query_row("SELECT value FROM meta WHERE key = 'epoch'", [], |row| {
                row.get::<_, String>(0)
            })
            .ok()
            .and_then(|v| serde_json::from_str::<String>(&v).ok().or(Some(v)))
            .unwrap_or_default();

        let rev = DbRevision {
            db_len,
            db_mtime_ms,
            wal_len,
            wal_mtime_ms,
            epoch: epoch.clone(),
            records_rev,
        };

        // Short-circuit full table reload when records_rev + epoch match even if WAL/db mtime changed.
        if self.cached_path.as_deref() == Some(db_path) {
            if let Some(prev) = &self.cached_rev {
                if records_rev >= 0 && prev.records_rev == records_rev && prev.epoch == epoch {
                    return Ok((rev, None));
                }
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT id, source, day, model, provider, session, title, project, ts, requests, \
                 input, cache_read, cache_write, cache_write_1h, output, evidence FROM records",
            )
            .map_err(|e| format!("prepare records query failed: {e}"))?;

        let rows = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let source: String = row.get(1)?;
                let day_utc: String = row.get(2)?;
                let model: String = row.get(3)?;
                let provider: Option<String> = row.get(4)?;
                let session: Option<String> = row.get(5)?;
                let title: Option<String> = row.get(6)?;
                let project: Option<String> = row.get(7)?;
                let ts_ms: Option<i64> = row.get(8)?;
                let requests: Option<i64> = row.get(9)?;
                let input: i64 = row.get(10)?;
                let cache_read: i64 = row.get(11)?;
                let cache_write: i64 = row.get(12)?;
                let cache_write_1h: i64 = row.get(13)?;
                let output: i64 = row.get(14)?;
                let evidence: Option<String> = row.get(15)?;
                let (metadata_at_ms, evidence_rank) = parse_evidence(evidence.as_deref());

                Ok(UsageRecord {
                    id,
                    source,
                    day_utc,
                    ts_ms,
                    model,
                    provider,
                    session,
                    title,
                    project,
                    requests: requests.unwrap_or(1).max(0) as u64,
                    tokens: TokenCounts {
                        input: input.max(0) as u64,
                        cache_read: cache_read.max(0) as u64,
                        cache_write: cache_write.max(0) as u64,
                        cache_write_1h: cache_write_1h.max(0) as u64,
                        output: output.max(0) as u64,
                    },
                    billed_cents: None,
                    metadata_at_ms,
                    evidence_rank,
                })
            })
            .map_err(|e| format!("query records failed: {e}"))?;

        let mut records = Vec::new();
        for row_res in rows {
            records.push(row_res.map_err(|e| format!("decode record row failed: {e}"))?);
        }

        // Include uncovered historical totals from meta.legacy mirroring dock's consume() logic.
        if let Ok(legacy_raw) = conn.query_row(
            "SELECT value FROM meta WHERE key = 'legacy'",
            [],
            |row| row.get::<_, String>(0),
        ) {
            let legacy_recs = parse_meta_legacy_records(&legacy_raw, &records);
            records.extend(legacy_recs);
        }

        // Connection drops immediately here so WAL checkpoints are never blocked.
        Ok((rev, Some(records)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_sqlite_is_wal_reset_safe() {
        assert!(
            sqlite_version_is_wal_safe(),
            "Bundled SQLite {} must be >= 3.51.3",
            rusqlite::version()
        );
    }

    #[test]
    fn reads_synthetic_wal_usage_dock_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("usage.db");

        {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.pragma_update(None, "application_id", USAGE_DOCK_APP_ID)
                .unwrap();
            conn.pragma_update(None, "user_version", USAGE_DOCK_MIN_SCHEMA)
                .unwrap();
            conn.execute_batch(
                "CREATE TABLE records (
                    id TEXT PRIMARY KEY,
                    source TEXT NOT NULL,
                    day TEXT NOT NULL,
                    model TEXT NOT NULL,
                    provider TEXT,
                    session TEXT,
                    title TEXT,
                    project TEXT,
                    ts INTEGER,
                    requests INTEGER,
                    input INTEGER NOT NULL DEFAULT 0,
                    cache_read INTEGER NOT NULL DEFAULT 0,
                    cache_write INTEGER NOT NULL DEFAULT 0,
                    cache_write_1h INTEGER NOT NULL DEFAULT 0,
                    output INTEGER NOT NULL DEFAULT 0,
                    evidence TEXT
                 );
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta VALUES ('role', '\"working\"'), ('epoch', '\"ep-1\"'), ('records_rev', '3');
                 INSERT INTO records VALUES (
                    'antigravity:conv-1:0', 'antigravity', '2026-12-30', 'gemini-4-neon', NULL,
                    'conv-1', 'Test Chat', 'find-familiar', 1798588800000, 1, 1000, 2000, 0, 0, 500, NULL
                 );",
            )
            .unwrap();
        }

        let mtime_before = fs::metadata(&db_path).unwrap().modified().unwrap();
        let mut reader = UsageDockReader::default();
        let (records, health) = reader.read(&db_path, true);
        let mtime_after = fs::metadata(&db_path).unwrap().modified().unwrap();

        assert_eq!(health.status, "ready");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "antigravity:conv-1:0");
        assert_eq!(records[0].tokens.total(), 3500);
        assert_eq!(mtime_before, mtime_after);
    }
}
