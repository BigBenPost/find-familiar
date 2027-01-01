use crate::config::resolve_agy_cli_state_file;
use crate::models::{
    AgentState, ProviderInfo, QuotaAvailability, QuotaBucket, QuotaSnapshot,
};
use crate::quota::{normalize_agy_bucket_metrics, QuotaContext, QuotaProvider};
use chrono::DateTime;
use serde_json::Value;
use std::fs;
use std::path::Path;

const STALE_AFTER_MS: i64 = 15 * 60_000;
const ACTIVITY_STALE_AFTER_MS: i64 = 2 * 60_000;

#[derive(Debug, Default)]
pub struct AgyCliBridgeProvider;

fn parse_agent_state(raw: Option<&str>) -> AgentState {
    match raw.unwrap_or("unknown") {
        "idle" => AgentState::Idle,
        "working" | "initializing" | "authenticating" | "reviewing" => AgentState::Thinking,
        "tool_use" => AgentState::ToolUse,
        "error" => AgentState::Error,
        _ => AgentState::Unknown,
    }
}

fn friendly_bucket_label(id: &str) -> String {
    match id {
        "gemini-5h" => "Gemini 5h".to_string(),
        "gemini-weekly" => "Gemini Weekly".to_string(),
        "3p-5h" => "3P 5h".to_string(),
        "3p-weekly" => "3P Weekly".to_string(),
        other => other
            .split(['-', '_'])
            .filter(|s| !s.is_empty())
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), ch.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn parse_agy_cli_state_json(val: &Value, now_ms: i64) -> Result<QuotaSnapshot, String> {
    let obj = val.as_object().ok_or("agy CLI state JSON must be an object")?;
    let updated_at_ms = obj
        .get("updatedAtMs")
        .and_then(|v| v.as_i64())
        .unwrap_or(now_ms);
    let plan_label = obj
        .get("planTier")
        .or_else(|| obj.get("plan_tier"))
        .and_then(|v| v.as_str())
        .unwrap_or("Antigravity")
        .to_string();

    let conversation_id = obj
        .get("conversationId")
        .or_else(|| obj.get("conversation_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    let raw_agent_state = parse_agent_state(
        obj.get("agentState")
            .or_else(|| obj.get("agent_state"))
            .and_then(|v| v.as_str()),
    );

    let active_model = obj
        .get("model")
        .and_then(|v| v.as_object())
        .and_then(|m| {
            m.get("displayName")
                .and_then(|s| s.as_str())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    m.get("display_name")
                        .and_then(|s| s.as_str())
                        .filter(|s| !s.trim().is_empty())
                })
                .or_else(|| {
                    m.get("id")
                        .and_then(|s| s.as_str())
                        .filter(|s| !s.trim().is_empty())
                })
        })
        .map(|s| s.to_string());

    let raw_context_used_pct = obj
        .get("contextWindow")
        .or_else(|| obj.get("context_window"))
        .and_then(|v| v.as_object())
        .and_then(|c| {
            c.get("usedPercentage")
                .or_else(|| c.get("used_percentage"))
                .and_then(|n| n.as_f64())
        });

    let mut buckets = Vec::new();
    if let Some(qmap) = obj.get("quota").and_then(|v| v.as_object()) {
        for (bucket_id, bval) in qmap {
            let Some(bobj) = bval.as_object() else { continue };
            let disabled = bobj
                .get("disabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let rem_frac = bobj
                .get("remaining_fraction")
                .or_else(|| bobj.get("remainingFraction"))
                .and_then(|v| v.as_f64());
            let rem_amount = bobj
                .get("remaining_amount")
                .or_else(|| bobj.get("remainingAmount"))
                .and_then(|v| v.as_f64());

            let reset_at_ms = bobj
                .get("reset_time")
                .or_else(|| bobj.get("resetTime"))
                .and_then(|v| v.as_str())
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis())
                .or_else(|| {
                    bobj.get("reset_in_seconds")
                        .or_else(|| bobj.get("resetInSeconds"))
                        .and_then(|v| v.as_i64())
                        .map(|sec| updated_at_ms + sec.saturating_mul(1000))
                });

            let metrics =
                normalize_agy_bucket_metrics(disabled, rem_frac, rem_amount, reset_at_ms, now_ms);

            let window_minutes = if bucket_id.contains("5h") {
                Some(300)
            } else if bucket_id.contains("week") {
                Some(10_080)
            } else {
                None
            };

            let group = if bucket_id.starts_with("gemini") {
                Some("Gemini".to_string())
            } else if bucket_id.starts_with("3p") {
                Some("3P".to_string())
            } else {
                None
            };

            buckets.push(QuotaBucket {
                id: bucket_id.clone(),
                label: friendly_bucket_label(bucket_id),
                remaining_pct: metrics.remaining_pct,
                used_pct: metrics.used_pct,
                unit: metrics.unit,
                used_value: None,
                limit_value: None,
                remaining_value: if disabled { None } else { rem_amount },
                window_minutes,
                reset_at_ms,
                reset_text: metrics.reset_text,
                status: metrics.status,
                group,
            });
        }
    }

    // Prefer the active model's pool (defaulting to Gemini before 3P), then 5h before weekly.
    let active_is_3p = active_model.as_deref().is_some_and(|m| {
        let low = m.to_ascii_lowercase();
        low.contains("claude")
            || low.contains("opus")
            || low.contains("sonnet")
            || low.contains("haiku")
            || low.contains("gpt")
            || low.contains("openai")
            || low.contains("3p")
    });
    buckets.sort_by(|a, b| {
        let pool_rank = |id: &str| {
            let low = id.to_ascii_lowercase();
            let is_gemini = low.starts_with("gemini");
            let is_3p = low.starts_with("3p");
            if active_is_3p {
                if is_3p {
                    0
                } else if is_gemini {
                    1
                } else {
                    2
                }
            } else if is_gemini {
                0
            } else if is_3p {
                1
            } else {
                2
            }
        };
        let win_rank = |id: &str| {
            if id.contains("5h") {
                0
            } else if id.contains("week") {
                1
            } else {
                2
            }
        };
        pool_rank(&a.id)
            .cmp(&pool_rank(&b.id))
            .then_with(|| win_rank(&a.id).cmp(&win_rank(&b.id)))
            .then_with(|| a.id.cmp(&b.id))
    });

    let age_ms = now_ms.saturating_sub(updated_at_ms);
    let stale = age_ms > STALE_AFTER_MS;
    let activity_stale = age_ms > ACTIVITY_STALE_AFTER_MS;
    let agent_state = if activity_stale {
        AgentState::Unknown
    } else {
        raw_agent_state
    };
    let context_used_pct = if activity_stale {
        None
    } else {
        raw_context_used_pct
    };
    let availability = if buckets.is_empty() {
        QuotaAvailability::Informational
    } else if stale {
        QuotaAvailability::Cached
    } else {
        QuotaAvailability::Live
    };

    Ok(QuotaSnapshot {
        provider_id: "agy_cli_bridge".to_string(),
        provider_label: "Antigravity CLI Bridge".to_string(),
        plan_label,
        fetched_at_ms: updated_at_ms,
        stale,
        availability,
        buckets,
        credits_label: None,
        active_model,
        agent_state,
        context_used_pct,
        conversation_id,
        error_message: None,
    })
}

fn read_state_file(path: &Path, now_ms: i64) -> Result<QuotaSnapshot, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("invalid JSON: {e}"))?;
    parse_agy_cli_state_json(&val, now_ms)
}

impl QuotaProvider for AgyCliBridgeProvider {
    fn id(&self) -> &'static str {
        "agy_cli_bridge"
    }

    fn label(&self) -> &'static str {
        "Antigravity CLI Bridge"
    }

    fn probe(&self, ctx: &QuotaContext<'_>) -> ProviderInfo {
        let path = resolve_agy_cli_state_file(&ctx.prefs.paths.agy_cli_state_file);
        let available = path.is_file();
        ProviderInfo {
            id: self.id().to_string(),
            label: self.label().to_string(),
            available,
            detail: if available {
                format!("Watching {}", path.display())
            } else {
                "Waiting for official agy CLI statusLine hook".to_string()
            },
        }
    }

    fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot {
        let path = resolve_agy_cli_state_file(&ctx.prefs.paths.agy_cli_state_file);
        if !path.is_file() {
            return QuotaSnapshot::unavailable(
                self.id(),
                self.label(),
                "No agy-cli-state.json yet; configure statusLine bridge in ~/.gemini/antigravity-cli/settings.json",
                ctx.now_ms,
            );
        }
        match read_state_file(&path, ctx.now_ms) {
            Ok(snap) => snap,
            Err(err) => QuotaSnapshot::unavailable(self.id(), self.label(), err, ctx.now_ms),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_antigravity_cli_statusline_payload() {
        let now = 1_782_800_000_000_i64;
        let payload = serde_json::json!({
            "updatedAtMs": now - 5_000,
            "planTier": "Pro",
            "agentState": "working",
            "model": { "id": "gemini-4-neon-medium", "displayName": "Gemini Neon (Medium)" },
            "contextWindow": { "usedPercentage": 14.24 },
            "quota": {
                "gemini-weekly": {
                    "remaining_fraction": 0.9378,
                    "reset_time": "2026-07-06T07:50:32Z",
                    "reset_in_seconds": 560580
                },
                "gemini-5h": {
                    "remaining_fraction": 0.62,
                    "reset_in_seconds": 7200
                }
            }
        });

        let snap = parse_agy_cli_state_json(&payload, now).unwrap();
        assert_eq!(snap.availability, QuotaAvailability::Live);
        assert_eq!(snap.agent_state, AgentState::Thinking);
        assert_eq!(snap.plan_label, "Pro");
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].id, "gemini-5h");
        assert!((snap.buckets[0].remaining_pct.unwrap() - 62.0).abs() < 1e-4);
        assert_eq!(snap.buckets[1].id, "gemini-weekly");
        assert!((snap.buckets[1].remaining_pct.unwrap() - 93.78).abs() < 1e-4);
    }

    #[test]
    fn normalizes_disabled_and_protobuf_zero_omitted_buckets() {
        use crate::models::{QuotaStatus, QuotaUnit};
        let now = 1_782_800_000_000_i64;
        let payload = serde_json::json!({
            "updatedAtMs": now - 5_000,
            "planTier": "Pro",
            "quota": {
                "3p-5h": {
                    "disabled": true,
                    "remaining_fraction": 1.0
                },
                "3p-weekly": {
                    "reset_time": "2026-07-06T07:50:32Z"
                }
            }
        });
        let snap = parse_agy_cli_state_json(&payload, now).unwrap();
        let b5h = snap.buckets.iter().find(|b| b.id == "3p-5h").unwrap();
        assert_eq!(b5h.status, QuotaStatus::Disabled);
        assert_eq!(b5h.unit, QuotaUnit::Info);
        assert_eq!(b5h.remaining_pct, None);
        assert_eq!(b5h.used_pct, None);
        assert_eq!(b5h.reset_text.as_deref(), Some("disabled"));

        let bwk = snap.buckets.iter().find(|b| b.id == "3p-weekly").unwrap();
        assert_eq!(bwk.status, QuotaStatus::Critical);
        assert_eq!(bwk.unit, QuotaUnit::Percent);
        assert!((bwk.remaining_pct.unwrap() - 0.0).abs() < 1e-6);
        assert!((bwk.used_pct.unwrap() - 100.0).abs() < 1e-6);
    }
}
