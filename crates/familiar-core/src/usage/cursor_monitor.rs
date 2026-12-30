use crate::models::{SourceHealth, TokenCounts, UsageRecord};
use chrono::{Duration, NaiveDate, TimeZone, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone)]
pub struct CursorQuotaRaw {
    pub used_cents: Option<f64>,
    pub limit_cents: Option<f64>,
    pub remaining_cents: Option<f64>,
    pub included_used: Option<f64>,
    pub included_limit: Option<f64>,
    pub fetched_at_ms: i64,
    pub cycle_start_ms: Option<i64>,
    pub cycle_end_ms: Option<i64>,
}

#[derive(Debug, Default)]
pub struct CursorMonitorUsageReader {
    cached_path: Option<PathBuf>,
    cached_sig: Option<(u64, u128)>,
    cached_records: Vec<UsageRecord>,
    rev: u64,
}

fn file_sig(path: &Path) -> (u64, u128) {
    match fs::metadata(path) {
        Ok(m) => {
            let mt = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .unwrap_or(0);
            (m.len(), mt)
        }
        Err(_) => (0, 0),
    }
}

/// Deterministic event ID matching agent-usage-dock's cursorLedger.ts (`cursor:<ts>:<sha256_10>`).
pub fn cursor_event_base_id(
    ts_ms: i64,
    model: &str,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{model}|{input}|{output}|{cache_read}|{cache_write}").as_bytes());
    let digest = hasher.finalize();
    let hex10: String = digest.iter().take(5).map(|b| format!("{b:02x}")).collect();
    format!("cursor:{ts_ms}:{hex10}")
}

fn shift_day(day: &str, delta_days: i64) -> Option<String> {
    let d = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    Some((d + Duration::days(delta_days)).format("%Y-%m-%d").to_string())
}

fn utc_day_from_ms(ts_ms: i64) -> Option<String> {
    Utc.timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
}

pub fn parse_cursor_quota_from_value(root: &Value) -> Result<CursorQuotaRaw, String> {
    let obj = root.as_object().ok_or("JSON root is not an object")?;
    if obj.get("version").and_then(|v| v.as_u64()) != Some(1) {
        return Err("not a version 1 cursor-usage-monitor JSON store".to_string());
    }
    let summary = obj
        .get("summary")
        .and_then(|v| v.as_object())
        .ok_or("cursor usage.json has no summary block yet")?;
    let fetched_at_ms = summary
        .get("fetchedAt")
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .ok_or("summary.fetchedAt missing")?;
    let cycle = obj.get("cycle").and_then(|v| v.as_object());
    let cycle_start_ms = cycle
        .and_then(|c| c.get("start"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
    let cycle_end_ms = cycle
        .and_then(|c| c.get("end"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));

    Ok(CursorQuotaRaw {
        used_cents: summary.get("usedCents").and_then(|v| v.as_f64()),
        limit_cents: summary.get("limitCents").and_then(|v| v.as_f64()),
        remaining_cents: summary.get("remainingCents").and_then(|v| v.as_f64()),
        included_used: summary.get("includedUsed").and_then(|v| v.as_f64()),
        included_limit: summary.get("includedLimit").and_then(|v| v.as_f64()),
        fetched_at_ms,
        cycle_start_ms,
        cycle_end_ms,
    })
}

pub fn parse_cursor_usage_records(root: &Value) -> Result<Vec<UsageRecord>, String> {
    let obj = root.as_object().ok_or("JSON root is not an object")?;
    if obj.get("version").and_then(|v| v.as_u64()) != Some(1) {
        return Err("unsupported cursor-usage-monitor version".to_string());
    }
    let events = obj
        .get("events")
        .and_then(|v| v.as_array())
        .ok_or("missing events array")?;

    let mut out = Vec::with_capacity(events.len());
    let mut taken: HashMap<String, usize> = HashMap::new();
    let mut event_days: HashSet<String> = HashSet::new();
    let mut earliest_event_day: Option<String> = None;

    for ev in events {
        let Some(arr) = ev.as_array() else { continue };
        if arr.len() < 8 {
            continue;
        }
        let Some(ts_ms) = arr[0].as_i64().or_else(|| arr[0].as_f64().map(|f| f as i64)) else {
            continue;
        };
        let Some(model) = arr[1].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let input = arr[2].as_u64().or_else(|| arr[2].as_f64().map(|f| f.max(0.0) as u64)).unwrap_or(0);
        let output = arr[3].as_u64().or_else(|| arr[3].as_f64().map(|f| f.max(0.0) as u64)).unwrap_or(0);
        let cache_read = arr[4].as_u64().or_else(|| arr[4].as_f64().map(|f| f.max(0.0) as u64)).unwrap_or(0);
        let cache_write = arr[5].as_u64().or_else(|| arr[5].as_f64().map(|f| f.max(0.0) as u64)).unwrap_or(0);
        let charged_cents = arr[6].as_f64();
        let conv = arr
            .get(8)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && s.len() <= 100)
            .map(|s| s.to_string());

        let Some(day_utc) = utc_day_from_ms(ts_ms) else {
            continue;
        };
        event_days.insert(day_utc.clone());
        if earliest_event_day.as_ref().is_none_or(|e| day_utc < *e) {
            earliest_event_day = Some(day_utc.clone());
        }

        let base = cursor_event_base_id(ts_ms, model, input, output, cache_read, cache_write);
        let count = taken.entry(base.clone()).or_insert(0);
        let id = if *count == 0 {
            base
        } else {
            format!("{base}:{}", *count)
        };
        *count += 1;

        out.push(UsageRecord {
            id,
            source: "cursor".to_string(),
            day_utc,
            ts_ms: Some(ts_ms),
            model: model.to_string(),
            provider: None,
            session: conv,
            title: None,
            project: None,
            requests: 1,
            tokens: TokenCounts {
                input,
                cache_read,
                cache_write,
                cache_write_1h: 0,
                output,
            },
            billed_cents: charged_cents,
            metadata_at_ms: None,
            evidence_rank: 0,
        });
    }

    // Backfill folded daily buckets with +/- 1 day UTC/local boundary guard.
    let cutoff = earliest_event_day.as_deref().and_then(|d| shift_day(d, -1));
    if let Some(daily_map) = obj.get("daily").and_then(|v| v.as_object()) {
        for (day, models_val) in daily_map {
            let prev = shift_day(day, -1);
            let next = shift_day(day, 1);
            if event_days.contains(day)
                || prev.as_ref().is_some_and(|d| event_days.contains(d))
                || next.as_ref().is_some_and(|d| event_days.contains(d))
            {
                continue;
            }
            if let Some(ref c) = cutoff {
                if day >= c {
                    continue;
                }
            }
            let Some(models) = models_val.as_object() else { continue };
            for (model, bucket_val) in models {
                let Some(b) = bucket_val.as_object() else { continue };
                let requests = b.get("requests").and_then(|v| v.as_u64()).unwrap_or(1);
                let input = b.get("input").and_then(|v| v.as_u64()).unwrap_or(0);
                let output = b.get("output").and_then(|v| v.as_u64()).unwrap_or(0);
                let cache_read = b.get("cacheRead").and_then(|v| v.as_u64()).unwrap_or(0);
                let cache_write = b.get("cacheWrite").and_then(|v| v.as_u64()).unwrap_or(0);
                let charged_cents = b.get("chargedCents").and_then(|v| v.as_f64());

                out.push(UsageRecord {
                    id: format!("cursor:daily:{day}:{model}"),
                    source: "cursor".to_string(),
                    day_utc: day.clone(),
                    ts_ms: None,
                    model: model.clone(),
                    provider: None,
                    session: None,
                    title: None,
                    project: None,
                    requests,
                    tokens: TokenCounts {
                        input,
                        cache_read,
                        cache_write,
                        cache_write_1h: 0,
                        output,
                    },
                    billed_cents: charged_cents,
                    metadata_at_ms: None,
                    evidence_rank: 0,
                });
            }
        }
    }

    Ok(out)
}

impl CursorMonitorUsageReader {
    pub fn read_cached(&mut self, json_path: &Path, enabled: bool) -> (&[UsageRecord], SourceHealth, u64) {
        if !enabled {
            if !self.cached_records.is_empty() || self.cached_sig.is_some() {
                self.cached_records.clear();
                self.cached_sig = None;
                self.rev = self.rev.wrapping_add(1);
            }
            return (
                &self.cached_records,
                SourceHealth {
                    id: "cursor_monitor_json".to_string(),
                    label: "Cursor Monitor (JSON)".to_string(),
                    status: "disabled".to_string(),
                    record_count: 0,
                    message: None,
                },
                self.rev,
            );
        }
        if !json_path.is_file() {
            if !self.cached_records.is_empty() || self.cached_sig.is_some() {
                self.cached_records.clear();
                self.cached_sig = None;
                self.rev = self.rev.wrapping_add(1);
            }
            return (
                &self.cached_records,
                SourceHealth {
                    id: "cursor_monitor_json".to_string(),
                    label: "Cursor Monitor (JSON)".to_string(),
                    status: "missing".to_string(),
                    record_count: 0,
                    message: Some(format!("Not found: {}", json_path.display())),
                },
                self.rev,
            );
        }

        let sig = file_sig(json_path);
        if self.cached_path.as_deref() == Some(json_path) && self.cached_sig == Some(sig) {
            return (
                &self.cached_records,
                SourceHealth {
                    id: "cursor_monitor_json".to_string(),
                    label: "Cursor Monitor (JSON)".to_string(),
                    status: "ready".to_string(),
                    record_count: self.cached_records.len(),
                    message: None,
                },
                self.rev,
            );
        }

        let res = fs::read_to_string(json_path)
            .map_err(|e| format!("cannot read {}: {e}", json_path.display()))
            .and_then(|raw| {
                serde_json::from_str::<Value>(&raw).map_err(|e| format!("invalid JSON: {e}"))
            })
            .and_then(|val| parse_cursor_usage_records(&val));

        match res {
            Ok(records) => {
                let count = records.len();
                self.cached_path = Some(json_path.to_path_buf());
                self.cached_sig = Some(sig);
                self.cached_records = records;
                self.rev = self.rev.wrapping_add(1);
                (
                    &self.cached_records,
                    SourceHealth {
                        id: "cursor_monitor_json".to_string(),
                        label: "Cursor Monitor (JSON)".to_string(),
                        status: "ready".to_string(),
                        record_count: count,
                        message: None,
                    },
                    self.rev,
                )
            }
            Err(err) => (
                &self.cached_records,
                SourceHealth {
                    id: "cursor_monitor_json".to_string(),
                    label: "Cursor Monitor (JSON)".to_string(),
                    status: "error".to_string(),
                    record_count: self.cached_records.len(),
                    message: Some(err),
                },
                self.rev,
            ),
        }
    }

    pub fn read(&mut self, json_path: &Path, enabled: bool) -> (Vec<UsageRecord>, SourceHealth) {
        let (slice, health, _) = self.read_cached(json_path, enabled);
        (slice.to_vec(), health)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cursor_v1_events_daily_and_summary() {
        let json = serde_json::json!({
            "version": 1,
            "cycle": { "start": 1796083200000_i64, "end": 1798761600000_i64 },
            "summary": {
                "usedCents": 12500,
                "limitCents": 50000,
                "remainingCents": 37500,
                "fetchedAt": 1798588800000_i64
            },
            "meta": { "lastFetchAt": 1798588800000_i64 },
            "events": [
                [1798588800000_i64, "claude-4.5-sonnet", 1000, 400, 3000, 200, 12.5, 15.0, "abc123def456"]
            ],
            "daily": {
                "2026-12-29": {
                    "claude-4.5-sonnet": { "requests": 5, "input": 500, "output": 200, "cacheRead": 100, "cacheWrite": 0, "chargedCents": 5.0, "valueCents": 5.0 }
                },
                "2025-10-01": {
                    "gpt-5": { "requests": 3, "input": 900, "output": 300, "cacheRead": 100, "cacheWrite": 0, "chargedCents": 8.0, "valueCents": 8.0 }
                }
            }
        });

        let quota = parse_cursor_quota_from_value(&json).unwrap();
        assert_eq!(quota.used_cents, Some(12500.0));
        assert_eq!(quota.limit_cents, Some(50000.0));

        let records = parse_cursor_usage_records(&json).unwrap();
        // 2026-12-29 is adjacent to event day 2026-12-30, so boundary guard skips it; 2025-10-01 is kept.
        assert_eq!(records.len(), 2);
        assert!(records[0].id.starts_with("cursor:1798588800000:"));
        assert_eq!(records[0].billed_cents, Some(12.5));
        assert_eq!(records[1].id, "cursor:daily:2025-10-01:gpt-5");
    }
}
