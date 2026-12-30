pub mod config;
pub mod models;
pub mod pack;
pub mod quota;
pub mod state_machine;
pub mod usage;

use crate::config::PetPrefs;
use crate::models::{
    ActiveSessionInfo, DailyRow, DailyTokensReport, ProviderInfo, SourceHealth, TelemetrySnapshot,
};
use crate::quota::{demo_quota_snapshot, QuotaContext, QuotaRouter};
use crate::usage::{build_daily_report, today_date_string, UsageEngine};
use chrono::Duration;

pub struct TelemetryHub {
    usage: UsageEngine,
    quota: QuotaRouter,
    last_sources: Vec<String>,
    demo_mode: bool,
    demo_tick: u64,
}

impl TelemetryHub {
    pub fn new(demo_mode: bool) -> Self {
        Self {
            usage: UsageEngine::default(),
            quota: QuotaRouter::new_default(),
            last_sources: Vec::new(),
            demo_mode,
            demo_tick: 0,
        }
    }

    pub fn is_demo(&self) -> bool {
        self.demo_mode
    }

    pub fn refresh(&mut self, prefs: &PetPrefs, now_ms: i64) -> TelemetrySnapshot {
        if self.demo_mode {
            return self.demo_snapshot(prefs, now_ms);
        }

        let agg = self.usage.collect(prefs, now_ms);
        self.last_sources = agg.available_sources.clone();

        let qctx = QuotaContext {
            prefs,
            now_ms,
            month_total_tokens: agg.month_total_tokens,
            month_billed_cents: agg.month_billed_cents,
            active_model: agg.active_session.as_ref().map(|s| s.model.as_str()),
        };
        let available_providers = self.quota.list_providers(&qctx);
        let quota = self.quota.fetch(&qctx);

        let mut session = agg.active_session;
        if let Some(ref mut sess) = session {
            let bridge_fresh = !quota.stale;
            let cid_matches = quota
                .conversation_id
                .as_deref()
                .is_some_and(|cid| !cid.is_empty() && cid == sess.id);
            if bridge_fresh && cid_matches {
                if let Some(ctx_pct) = quota.context_used_pct {
                    sess.ctx_pct = ctx_pct;
                }
            }
            let cid_allows_state = quota
                .conversation_id
                .as_deref()
                .is_none_or(|cid| cid.is_empty() || cid == sess.id);
            if bridge_fresh
                && cid_allows_state
                && matches!(
                    quota.agent_state,
                    models::AgentState::Thinking | models::AgentState::ToolUse
                )
            {
                sess.is_thinking = true;
            }
        }

        TelemetrySnapshot {
            ok: true,
            ts_ms: now_ms,
            idle_minutes: agg.idle_minutes,
            has_sessions: session.is_some(),
            session,
            quota,
            today: agg.today,
            recent_sessions: agg.recent_sessions,
            available_providers,
            source_health: agg.source_health,
            available_sources: agg.available_sources,
            demo_mode: false,
        }
    }

    pub fn daily_report(
        &mut self,
        prefs: &PetPrefs,
        days: usize,
        source_filter_override: Option<&str>,
        now_ms: i64,
    ) -> DailyTokensReport {
        if self.demo_mode {
            return self.demo_daily_report(days, source_filter_override.unwrap_or("all"), &prefs.timezone, now_ms);
        }
        if self.usage.merged_records().is_empty() {
            let agg = self.usage.collect(prefs, now_ms);
            self.last_sources = agg.available_sources;
        }
        let filter = source_filter_override.unwrap_or(&prefs.source_filter);
        build_daily_report(
            self.usage.merged_records(),
            &self.last_sources,
            filter,
            &prefs.timezone,
            days,
            now_ms,
        )
    }

    fn demo_snapshot(&mut self, prefs: &PetPrefs, now_ms: i64) -> TelemetrySnapshot {
        self.demo_tick = self.demo_tick.wrapping_add(1);
        let phase = self.demo_tick / 4;
        let demo_sleep = (phase % 6) == 5;
        let mut quota = demo_quota_snapshot(now_ms, phase);
        if demo_sleep {
            quota.agent_state = models::AgentState::Idle;
            for b in &mut quota.buckets {
                b.remaining_pct = Some(82.0);
                b.used_pct = Some(18.0);
                b.status = models::QuotaStatus::Ok;
            }
        }
        let total = 1_420_000 + (self.demo_tick * 4_200);
        let session = ActiveSessionInfo {
            id: "demo-session-1".to_string(),
            source: "antigravity".to_string(),
            title: "Build Find Familiar Desktop Pet".to_string(),
            project: "find-familiar".to_string(),
            model: "gemini-4-neon".to_string(),
            rounds: 12 + (self.demo_tick / 5),
            is_thinking: !demo_sleep && matches!(quota.agent_state, models::AgentState::Thinking),
            total_tokens: total,
            input_tokens: total / 5,
            cached_tokens: (total * 7) / 10,
            output_tokens: total / 10,
            ctx_used: 56_800,
            ctx_max: 200_000,
            ctx_pct: 28.4,
            cache_hit_pct: 77.8,
            last_active_ms: if demo_sleep {
                now_ms - 20 * 60_000
            } else {
                now_ms
            },
        };
        let today_date = today_date_string(now_ms, &prefs.timezone)
            .format("%Y-%m-%d")
            .to_string();
        TelemetrySnapshot {
            ok: true,
            ts_ms: now_ms,
            idle_minutes: if demo_sleep { 20 } else { 0 },
            has_sessions: true,
            session: Some(session.clone()),
            quota,
            today: DailyRow {
                date: today_date,
                total: total + 850_000,
                input: 420_000,
                cached: 1_550_000,
                cache_write: 50_000,
                output: 250_000,
                requests: 42,
                sessions: 3,
                billed_cents: 0.0,
            },
            recent_sessions: vec![session],
            available_providers: vec![ProviderInfo {
                id: "demo".to_string(),
                label: "Demo Quota".to_string(),
                available: true,
                detail: "Synthetic live demo telemetry".to_string(),
            }],
            source_health: vec![SourceHealth {
                id: "demo".to_string(),
                label: "Demo Data".to_string(),
                status: "ready".to_string(),
                record_count: 126,
                message: None,
            }],
            available_sources: vec!["antigravity".to_string(), "cursor".to_string()],
            demo_mode: true,
        }
    }

    fn demo_daily_report(
        &self,
        days: usize,
        source_filter: &str,
        timezone: &str,
        now_ms: i64,
    ) -> DailyTokensReport {
        let clamped = days.clamp(7, 365);
        let today_date = today_date_string(now_ms, timezone);
        let start = today_date - Duration::days((clamped - 1) as i64);
        let mut series = Vec::with_capacity(clamped);
        for i in 0..clamped {
            let d = (start + Duration::days(i as i64)).format("%Y-%m-%d").to_string();
            let active = (i % 7) != 6;
            let total = if active {
                ((i as u64 * 79_193 + 123_457) % 6_500_000) + 180_000
            } else {
                0
            };
            let cached = (total * 72) / 100;
            let input = (total * 18) / 100;
            let output = total.saturating_sub(cached + input);
            series.push(DailyRow {
                date: d,
                total,
                input,
                cached,
                cache_write: 0,
                output,
                requests: if active { ((i % 25) + 4) as u64 } else { 0 },
                sessions: if active { (i % 4) + 1 } else { 0 },
                billed_cents: 0.0,
            });
        }
        let today = series.last().cloned().unwrap_or_default();
        let summarize = |win: usize| {
            let slice = &series[series.len().saturating_sub(win)..];
            let mut total = 0u64;
            let mut input = 0u64;
            let mut cached = 0u64;
            let mut output = 0u64;
            let mut requests = 0u64;
            let mut active_days = 0usize;
            for r in slice {
                total += r.total;
                input += r.input;
                cached += r.cached;
                output += r.output;
                requests += r.requests;
                if r.total > 0 {
                    active_days += 1;
                }
            }
            let denom = input + cached;
            models::DailySummary {
                days: win,
                total,
                input,
                cached,
                cache_write: 0,
                output,
                requests,
                active_days,
                cache_hit_pct: if denom == 0 { 0.0 } else { cached as f64 * 100.0 / denom as f64 },
                billed_cents: 0.0,
            }
        };
        DailyTokensReport {
            ok: true,
            days: clamped,
            source_filter: source_filter.to_string(),
            timezone: timezone.to_string(),
            today,
            summary_7d: summarize(7),
            summary_14d: summarize(14),
            summary_30d: summarize(30),
            series,
            available_sources: vec!["antigravity".to_string(), "cursor".to_string()],
        }
    }
}
