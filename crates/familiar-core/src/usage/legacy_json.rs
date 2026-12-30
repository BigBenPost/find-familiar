use crate::models::{SourceHealth, TokenCounts, UsageRecord};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Default)]
pub struct LegacyJsonUsageReader {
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

/// Parses either:
/// 1. Legacy `ai-usage-monitor` / v1-v3 JSON (`{ days: { "YYYY-MM-DD": { source: { model: TokenBucket } } } }`)
/// 2. Generic custom JSON (`{ records: [UsageRecord, ...] }`)
pub fn parse_legacy_or_custom_json(root: &Value, id_prefix: &str) -> Result<Vec<UsageRecord>, String> {
    let obj = root.as_object().ok_or("JSON root is not an object")?;

    // Format A: explicit `records` array (v3 store or custom usage JSON).
    if let Some(arr) = obj.get("records").and_then(|v| v.as_array()) {
        let mut out = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            if let Ok(rec) = serde_json::from_value::<UsageRecord>(item.clone()) {
                out.push(rec);
                continue;
            }
            let Some(m) = item.as_object() else { continue };
            let day = m
                .get("day")
                .or_else(|| m.get("dayUtc"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let source = m
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("custom")
                .to_string();
            let model = m
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown-model")
                .to_string();
            if day.is_empty() {
                continue;
            }
            let tok_obj = m.get("tokens").and_then(|v| v.as_object());
            let read_u64 = |key: &str| {
                tok_obj
                    .and_then(|t| t.get(key))
                    .or_else(|| m.get(key))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
            };
            let id = m
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("{id_prefix}:rec:{i}"));
            out.push(UsageRecord {
                id,
                source,
                day_utc: day,
                ts_ms: m.get("ts").or_else(|| m.get("tsMs")).and_then(|v| v.as_i64()),
                model,
                provider: m.get("provider").and_then(|v| v.as_str()).map(|s| s.to_string()),
                session: m.get("session").and_then(|v| v.as_str()).map(|s| s.to_string()),
                title: m.get("title").and_then(|v| v.as_str()).map(|s| s.to_string()),
                project: m.get("project").and_then(|v| v.as_str()).map(|s| s.to_string()),
                requests: m.get("requests").and_then(|v| v.as_u64()).unwrap_or(1),
                tokens: TokenCounts {
                    input: read_u64("input"),
                    cache_read: read_u64("cacheRead"),
                    cache_write: read_u64("cacheWrite"),
                    cache_write_1h: read_u64("cacheWrite1h"),
                    output: read_u64("output"),
                },
                billed_cents: m.get("billedCents").and_then(|v| v.as_f64()),
                metadata_at_ms: None,
                evidence_rank: 0,
            });
        }
        return Ok(out);
    }

    // Format B: `days[YYYY-MM-DD][source][model]` (legacy ai-usage-monitor JSON).
    let days = obj
        .get("days")
        .and_then(|v| v.as_object())
        .ok_or("JSON contains neither `days` nor `records`")?;

    let mut out = Vec::new();
    for (day, sources_val) in days {
        let Some(sources) = sources_val.as_object() else { continue };
        for (source, models_val) in sources {
            let Some(models) = models_val.as_object() else { continue };
            for (model, bucket_val) in models {
                let Some(b) = bucket_val.as_object() else { continue };
                let requests = b.get("requests").and_then(|v| v.as_u64()).unwrap_or(1);
                let input = b.get("input").and_then(|v| v.as_u64()).unwrap_or(0);
                let cache_read = b.get("cacheRead").and_then(|v| v.as_u64()).unwrap_or(0);
                let cache_write = b.get("cacheWrite").and_then(|v| v.as_u64()).unwrap_or(0);
                let cache_write_1h = b.get("cacheWrite1h").and_then(|v| v.as_u64()).unwrap_or(0);
                let output = b.get("output").and_then(|v| v.as_u64()).unwrap_or(0);
                out.push(UsageRecord {
                    id: format!("{id_prefix}:day:{day}:{source}:{model}"),
                    source: source.clone(),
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
                        cache_write_1h,
                        output,
                    },
                    billed_cents: None,
                    metadata_at_ms: None,
                    evidence_rank: 0,
                });
            }
        }
    }

    Ok(out)
}

impl LegacyJsonUsageReader {
    pub fn read_cached(
        &mut self,
        json_path: &Path,
        enabled: bool,
        id: &str,
        label: &str,
    ) -> (&[UsageRecord], SourceHealth, u64) {
        if !enabled {
            if !self.cached_records.is_empty() || self.cached_sig.is_some() {
                self.cached_records.clear();
                self.cached_sig = None;
                self.rev = self.rev.wrapping_add(1);
            }
            return (
                &self.cached_records,
                SourceHealth {
                    id: id.to_string(),
                    label: label.to_string(),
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
                    id: id.to_string(),
                    label: label.to_string(),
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
                    id: id.to_string(),
                    label: label.to_string(),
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
            .and_then(|val| parse_legacy_or_custom_json(&val, id));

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
                        id: id.to_string(),
                        label: label.to_string(),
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
                    id: id.to_string(),
                    label: label.to_string(),
                    status: "error".to_string(),
                    record_count: self.cached_records.len(),
                    message: Some(err),
                },
                self.rev,
            ),
        }
    }

    pub fn read(
        &mut self,
        json_path: &Path,
        enabled: bool,
        id: &str,
        label: &str,
    ) -> (Vec<UsageRecord>, SourceHealth) {
        let (slice, health, _) = self.read_cached(json_path, enabled, id, label);
        (slice.to_vec(), health)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ai_usage_monitor_days_schema() {
        let json = serde_json::json!({
            "version": 1,
            "days": {
                "2026-12-28": {
                    "claude": {
                        "claude-sonnet-4.5": {
                            "requests": 4,
                            "input": 2000,
                            "cacheRead": 8000,
                            "cacheWrite": 500,
                            "cacheWrite1h": 0,
                            "output": 1200
                        }
                    }
                }
            }
        });
        let recs = parse_legacy_or_custom_json(&json, "legacy").unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].source, "claude");
        assert_eq!(recs[0].day_utc, "2026-12-28");
        assert_eq!(recs[0].tokens.total(), 11700);
    }
}
