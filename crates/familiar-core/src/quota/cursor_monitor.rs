use crate::config::resolve_cursor_monitor_file;
use crate::models::{
    format_countdown, AgentState, ProviderInfo, QuotaAvailability, QuotaBucket, QuotaSnapshot,
    QuotaUnit,
};
use crate::quota::{QuotaContext, QuotaProvider};
use crate::usage::cursor_monitor::parse_cursor_quota_from_value;
use serde_json::Value;
use std::fs;

const STALE_AFTER_MS: i64 = 15 * 60_000;

#[derive(Debug, Default)]
pub struct CursorMonitorQuotaProvider;

impl QuotaProvider for CursorMonitorQuotaProvider {
    fn id(&self) -> &'static str {
        "cursor_monitor_json"
    }

    fn label(&self) -> &'static str {
        "Cursor Monitor (JSON)"
    }

    fn probe(&self, ctx: &QuotaContext<'_>) -> ProviderInfo {
        let path = resolve_cursor_monitor_file(&ctx.prefs.paths.cursor_monitor_home);
        let available = path.is_file();
        ProviderInfo {
            id: self.id().to_string(),
            label: self.label().to_string(),
            available,
            detail: if available {
                format!("Read-only {}", path.display())
            } else {
                format!("Not found: {}", path.display())
            },
        }
    }

    fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot {
        let path = resolve_cursor_monitor_file(&ctx.prefs.paths.cursor_monitor_home);
        if !path.is_file() {
            return QuotaSnapshot::unavailable(
                self.id(),
                self.label(),
                format!("Not found: {}", path.display()),
                ctx.now_ms,
            );
        }

        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                return QuotaSnapshot::unavailable(
                    self.id(),
                    self.label(),
                    format!("Read failed: {e}"),
                    ctx.now_ms,
                )
            }
        };
        let val: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                return QuotaSnapshot::unavailable(
                    self.id(),
                    self.label(),
                    format!("Invalid JSON: {e}"),
                    ctx.now_ms,
                )
            }
        };
        let q = match parse_cursor_quota_from_value(&val) {
            Ok(parsed) => parsed,
            Err(e) => return QuotaSnapshot::unavailable(self.id(), self.label(), e, ctx.now_ms),
        };

        let mut buckets = Vec::new();
        let reset_text = q.cycle_end_ms.map(|end| format_countdown(end, ctx.now_ms));

        let used_usd = q.used_cents.unwrap_or(0.0) / 100.0;
        let server_limit_usd = q.limit_cents.filter(|c| *c > 0.0).map(|c| c / 100.0);
        let using_server_limit = server_limit_usd.is_some();
        let limit_usd = server_limit_usd.or_else(|| {
            (ctx.prefs.cursor_fallback_usd_limit > 0.0)
                .then_some(ctx.prefs.cursor_fallback_usd_limit)
        });

        if let Some(limit) = limit_usd {
            let remaining = if using_server_limit {
                q.remaining_cents
                    .map(|c| (c / 100.0).max(0.0))
                    .unwrap_or_else(|| (limit - used_usd).max(0.0))
            } else {
                (limit - used_usd).max(0.0)
            };
            let rem_pct = ((remaining / limit) * 100.0).clamp(0.0, 100.0);
            let used_pct = ((used_usd / limit) * 100.0).clamp(0.0, 100.0);
            buckets.push(QuotaBucket {
                id: "cursor-cycle-spend".to_string(),
                label: "Cursor".to_string(),
                remaining_pct: Some(rem_pct),
                used_pct: Some(used_pct),
                unit: QuotaUnit::Usd,
                used_value: Some(used_usd),
                limit_value: Some(limit),
                remaining_value: Some(remaining),
                window_minutes: Some(43_200),
                reset_at_ms: q.cycle_end_ms,
                reset_text: reset_text.clone(),
                status: QuotaBucket::classify_remaining(rem_pct),
                group: Some("Cursor".to_string()),
            });
        }

        if let (Some(inc_used), Some(inc_limit)) = (q.included_used, q.included_limit) {
            if inc_limit > 0.0 {
                let rem = (inc_limit - inc_used).max(0.0);
                let rem_pct = ((rem / inc_limit) * 100.0).clamp(0.0, 100.0);
                buckets.push(QuotaBucket {
                    id: "cursor-included".to_string(),
                    label: "Cursor".to_string(),
                    remaining_pct: Some(rem_pct),
                    used_pct: Some((100.0 - rem_pct).clamp(0.0, 100.0)),
                    unit: QuotaUnit::Percent,
                    used_value: Some(inc_used),
                    limit_value: Some(inc_limit),
                    remaining_value: Some(rem),
                    window_minutes: Some(43_200),
                    reset_at_ms: q.cycle_end_ms,
                    reset_text,
                    status: QuotaBucket::classify_remaining(rem_pct),
                    group: Some("Cursor".to_string()),
                });
            }
        }

        let stale = ctx.now_ms.saturating_sub(q.fetched_at_ms) > STALE_AFTER_MS;
        let availability = if buckets.is_empty() {
            QuotaAvailability::Informational
        } else if stale {
            QuotaAvailability::Cached
        } else {
            QuotaAvailability::Live
        };

        QuotaSnapshot {
            provider_id: self.id().to_string(),
            provider_label: self.label().to_string(),
            plan_label: "Cursor".to_string(),
            fetched_at_ms: q.fetched_at_ms,
            stale,
            availability,
            buckets,
            credits_label: Some(format!("${used_usd:.2} spent")),
            active_model: None,
            agent_state: AgentState::Unknown,
            context_used_pct: None,
            conversation_id: None,
            error_message: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PetPrefs;

    #[test]
    fn reads_cursor_monitor_json_spend_limit_readonly() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("usage.json");
        let now = 1_798_588_800_000_i64;
        std::fs::write(
            &file,
            serde_json::json!({
                "version": 1,
                "cycle": { "start": now - 86_400_000, "end": now + 5 * 86_400_000 },
                "summary": {
                    "usedCents": 15000,
                    "limitCents": 50000,
                    "remainingCents": 35000,
                    "fetchedAt": now - 10_000
                },
                "events": [],
                "daily": {}
            })
            .to_string(),
        )
        .unwrap();

        let mut prefs = PetPrefs::default();
        prefs.paths.cursor_monitor_home = dir.path().to_string_lossy().to_string();
        let ctx = QuotaContext {
            prefs: &prefs,
            now_ms: now,
            month_total_tokens: 0,
            month_billed_cents: 0.0,
            active_model: None,
        };
        let mut provider = CursorMonitorQuotaProvider;
        let snap = provider.fetch(&ctx);
        assert_eq!(snap.availability, QuotaAvailability::Live);
        assert_eq!(snap.plan_label, "Cursor");
        assert_eq!(snap.buckets.len(), 1);
        assert_eq!(snap.buckets[0].label, "Cursor");
        assert!((snap.buckets[0].remaining_pct.unwrap() - 70.0).abs() < 1e-4);
        assert_eq!(snap.buckets[0].unit, QuotaUnit::Usd);
        assert_eq!(snap.buckets[0].reset_text.as_deref(), Some("5d 0h"));
    }
}
