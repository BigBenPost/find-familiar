pub mod agy_cli_bridge;
pub mod agy_cli_usage;
pub mod agy_local_rpc;
pub mod budget;
pub mod custom;
pub mod cursor_monitor;

use crate::config::PetPrefs;
use crate::models::{
    format_countdown, AgentState, ProviderInfo, QuotaAvailability, QuotaBucket, QuotaSnapshot,
    QuotaStatus, QuotaUnit,
};

pub(crate) struct AgyBucketMetrics {
    pub remaining_pct: Option<f64>,
    pub used_pct: Option<f64>,
    pub unit: QuotaUnit,
    pub status: QuotaStatus,
    pub reset_text: Option<String>,
}

/// Normalizes Antigravity bucket fields consistently across RPC, CLI usage, and CLI bridge:
/// - Disabled buckets never report a bogus percentage (e.g., server-emitted `remaining_fraction: 1`).
/// - Protobuf3 zero-omission (`remaining_fraction` omitted alongside a future `reset_at_ms`) maps to 0% Critical.
pub(crate) fn normalize_agy_bucket_metrics(
    disabled: bool,
    remaining_fraction: Option<f64>,
    remaining_amount: Option<f64>,
    reset_at_ms: Option<i64>,
    now_ms: i64,
) -> AgyBucketMetrics {
    if disabled {
        return AgyBucketMetrics {
            remaining_pct: None,
            used_pct: None,
            unit: QuotaUnit::Info,
            status: QuotaStatus::Disabled,
            reset_text: Some("disabled".to_string()),
        };
    }
    let remaining_pct = remaining_fraction
        .filter(|f| f.is_finite())
        .map(|f| (f * 100.0).clamp(0.0, 100.0))
        .or_else(|| reset_at_ms.filter(|&ts| ts > now_ms).map(|_| 0.0));
    let used_pct = remaining_pct.map(|p| (100.0 - p).clamp(0.0, 100.0));
    let status = remaining_pct
        .map(QuotaBucket::classify_remaining)
        .unwrap_or(QuotaStatus::Info);
    let unit = if remaining_pct.is_some() {
        QuotaUnit::Percent
    } else if remaining_amount.is_some() {
        QuotaUnit::Credits
    } else {
        QuotaUnit::Info
    };
    let reset_text = reset_at_ms.map(|ts| format_countdown(ts, now_ms));
    AgyBucketMetrics {
        remaining_pct,
        used_pct,
        unit,
        status,
        reset_text,
    }
}

pub struct QuotaContext<'a> {
    pub prefs: &'a PetPrefs,
    pub now_ms: i64,
    pub month_total_tokens: u64,
    pub month_billed_cents: f64,
    pub active_model: Option<&'a str>,
}

pub trait QuotaProvider: Send {
    fn id(&self) -> &'static str;
    fn label(&self) -> &'static str;
    fn probe(&self, ctx: &QuotaContext<'_>) -> ProviderInfo;
    fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot;
}

pub struct QuotaRouter {
    providers: Vec<Box<dyn QuotaProvider>>,
}

impl Default for QuotaRouter {
    fn default() -> Self {
        Self::new_default()
    }
}

impl QuotaRouter {
    pub fn new_default() -> Self {
        Self {
            providers: vec![
                Box::new(agy_local_rpc::AgyLocalRpcProvider::default()),
                Box::new(agy_cli_bridge::AgyCliBridgeProvider),
                Box::new(agy_cli_usage::AgyCliUsageProvider::default()),
                Box::new(cursor_monitor::CursorMonitorQuotaProvider),
                Box::new(budget::UsageDockBudgetProvider),
                Box::new(custom::CustomQuotaProvider::default()),
            ],
        }
    }

    pub fn list_providers(&self, ctx: &QuotaContext<'_>) -> Vec<ProviderInfo> {
        self.providers.iter().map(|p| p.probe(ctx)).collect()
    }

    pub fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot {
        let mode = ctx.prefs.quota_provider_mode.trim();
        if mode != "auto" && !mode.is_empty() {
            if let Some(p) = self.providers.iter_mut().find(|p| p.id() == mode) {
                return p.fetch(ctx);
            }
        }

        // Auto mode: merge all active Live and Cached providers in quota_priority order
        // so multiple configured sources (e.g. Cursor + external Monthly Budget) display side-by-side.
        let mut active: Vec<QuotaSnapshot> = Vec::new();
        let mut best_info: Option<QuotaSnapshot> = None;

        for wanted_id in &ctx.prefs.quota_priority {
            let Some(p) = self.providers.iter_mut().find(|p| p.id() == wanted_id.as_str()) else {
                continue;
            };
            let snap = p.fetch(ctx);
            match snap.availability {
                QuotaAvailability::Live | QuotaAvailability::Cached => {
                    if !snap.buckets.is_empty() {
                        active.push(snap);
                    }
                }
                QuotaAvailability::Informational => {
                    if best_info.is_none() {
                        best_info = Some(snap);
                    }
                }
                QuotaAvailability::Unavailable => {}
            }
        }

        if active.is_empty() {
            // AGY-only fallback: when no higher-priority Live/Cached provider (RPC, CLI bridge,
            // Cursor, Custom Quota, or configured Monthly Budget) is active, automatically poll
            // official `agy usage --json` so AGY-only hosts display 5h + weekly quota out of the
            // box without altering multi-tool hosts.
            let already_tried_cli_usage = ctx
                .prefs
                .quota_priority
                .iter()
                .any(|id| id == "agy_cli_usage");
            if !already_tried_cli_usage {
                if let Some(p) = self
                    .providers
                    .iter_mut()
                    .find(|p| p.id() == "agy_cli_usage")
                {
                    let snap = p.fetch(ctx);
                    if matches!(
                        snap.availability,
                        QuotaAvailability::Live | QuotaAvailability::Cached
                    ) && !snap.buckets.is_empty()
                    {
                        return snap;
                    }
                }
            }

            return best_info.unwrap_or_else(|| {
                QuotaSnapshot::unavailable(
                    "auto",
                    "Auto Quota",
                    "No active quota provider responded; configure AGY CLI bridge, Cursor JSON, Custom Quota, or Monthly Budget",
                    ctx.now_ms,
                )
            });
        }

        if active.len() == 1 {
            return active.into_iter().next().unwrap();
        }

        merge_quota_snapshots(active, ctx.now_ms)
    }
}

fn merge_quota_snapshots(snapshots: Vec<QuotaSnapshot>, now_ms: i64) -> QuotaSnapshot {
    let all_stale = snapshots.iter().all(|s| s.stale || s.availability == QuotaAvailability::Cached);
    let mut plan_labels: Vec<String> = Vec::new();
    let mut buckets: Vec<QuotaBucket> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    let mut notes: Vec<String> = Vec::new();

    let mut fetched_at_ms = 0i64;
    let mut active_model: Option<String> = None;
    let mut agent_state = AgentState::Unknown;
    let mut context_used_pct: Option<f64> = None;
    let mut conversation_id: Option<String> = None;
    let mut credits_label: Option<String> = None;

    for snap in snapshots {
        if !snap.plan_label.trim().is_empty()
            && !plan_labels.iter().any(|l| l == &snap.plan_label)
        {
            plan_labels.push(snap.plan_label.clone());
        }
        let is_snap_stale = snap.stale || snap.availability == QuotaAvailability::Cached;
        if (!is_snap_stale || all_stale) && snap.fetched_at_ms > fetched_at_ms {
            fetched_at_ms = snap.fetched_at_ms;
        }
        if !is_snap_stale {
            if active_model.is_none() && snap.active_model.is_some() {
                active_model = snap.active_model.clone();
            }
            if agent_state == AgentState::Unknown && snap.agent_state != AgentState::Unknown {
                agent_state = snap.agent_state;
            }
            if context_used_pct.is_none() && snap.context_used_pct.is_some() {
                context_used_pct = snap.context_used_pct;
                conversation_id = snap.conversation_id.clone();
            }
        }
        if credits_label.is_none() && snap.credits_label.is_some() {
            credits_label = snap.credits_label.clone();
        }
        if let Some(ref err) = snap.error_message {
            if !err.trim().is_empty() {
                notes.push(format!("{}: {}", snap.provider_label, err));
            }
        } else if is_snap_stale && !all_stale {
            notes.push(format!("{} (cached)", snap.provider_label));
        }

        let default_group = if !snap.plan_label.trim().is_empty() {
            snap.plan_label.clone()
        } else {
            snap.provider_label.clone()
        };
        for mut b in snap.buckets {
            if !seen_ids.insert(b.id.clone()) {
                b.id = format!("{}:{}", snap.provider_id, b.id);
                seen_ids.insert(b.id.clone());
            }
            if b.group.is_none() {
                b.group = Some(default_group.clone());
            }
            buckets.push(b);
        }
    }

    if fetched_at_ms == 0 {
        fetched_at_ms = now_ms;
    }

    QuotaSnapshot {
        provider_id: "auto".to_string(),
        provider_label: "Auto (Merged)".to_string(),
        plan_label: if plan_labels.is_empty() {
            "Multi-Source".to_string()
        } else {
            plan_labels.join(" + ")
        },
        fetched_at_ms,
        stale: all_stale,
        availability: if all_stale {
            QuotaAvailability::Cached
        } else {
            QuotaAvailability::Live
        },
        buckets,
        credits_label,
        active_model,
        agent_state,
        context_used_pct,
        conversation_id,
        error_message: if notes.is_empty() {
            None
        } else {
            Some(notes.join(" · "))
        },
    }
}

pub fn demo_quota_snapshot(now_ms: i64, phase: u64) -> QuotaSnapshot {
    let rem_5h = match phase % 4 {
        0 => 74.5,
        1 => 34.0,
        2 => 11.5,
        _ => 86.2,
    };
    let rem_week = 68.4;
    let reset_5h = now_ms + 3 * 3_600_000 + 22 * 60_000;
    let reset_week = now_ms + 4 * 86_400_000 + 9 * 3_600_000;
    let thinking = (phase % 5) == 1;

    QuotaSnapshot {
        provider_id: "demo".to_string(),
        provider_label: "Demo Quota".to_string(),
        plan_label: "AI Pro (Demo)".to_string(),
        fetched_at_ms: now_ms,
        stale: false,
        availability: QuotaAvailability::Live,
        buckets: vec![
            QuotaBucket {
                id: "gemini-5h".to_string(),
                label: "5h Quota".to_string(),
                remaining_pct: Some(rem_5h),
                used_pct: Some(100.0 - rem_5h),
                unit: QuotaUnit::Percent,
                used_value: None,
                limit_value: None,
                remaining_value: None,
                window_minutes: Some(300),
                reset_at_ms: Some(reset_5h),
                reset_text: Some(format_countdown(reset_5h, now_ms)),
                status: QuotaBucket::classify_remaining(rem_5h),
                group: Some("Gemini".to_string()),
            },
            QuotaBucket {
                id: "gemini-weekly".to_string(),
                label: "Weekly Quota".to_string(),
                remaining_pct: Some(rem_week),
                used_pct: Some(100.0 - rem_week),
                unit: QuotaUnit::Percent,
                used_value: None,
                limit_value: None,
                remaining_value: None,
                window_minutes: Some(10_080),
                reset_at_ms: Some(reset_week),
                reset_text: Some(format_countdown(reset_week, now_ms)),
                status: QuotaStatus::Ok,
                group: Some("Gemini".to_string()),
            },
        ],
        credits_label: Some("Demo".to_string()),
        active_model: Some("gemini-4-neon".to_string()),
        agent_state: if thinking {
            AgentState::Thinking
        } else {
            AgentState::Idle
        },
        context_used_pct: Some(28.4),
        conversation_id: Some("demo-session-1".to_string()),
        error_message: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_router_falls_back_through_priority_chain() {
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = PetPrefs {
            quota_provider_mode: "auto".to_string(),
            // Hermetic priority list independent of host environment variables.
            quota_priority: vec![
                "agy_cli_bridge".to_string(),
                "cursor_monitor_json".to_string(),
                "usage_dock_budget".to_string(),
            ],
            monthly_token_budget_millions: 10.0,
            ..Default::default()
        };
        prefs.paths.agy_cli_state_file = dir.path().join("missing-cli.json").to_string_lossy().to_string();
        prefs.paths.cursor_monitor_home = dir.path().join("missing-cursor").to_string_lossy().to_string();

        let ctx = QuotaContext {
            prefs: &prefs,
            now_ms: 1_798_588_800_000,
            month_total_tokens: 2_500_000,
            month_billed_cents: 0.0,
            active_model: None,
        };
        let mut router = QuotaRouter::new_default();
        let snap = router.fetch(&ctx);
        assert_eq!(snap.provider_id, "usage_dock_budget");
        assert_eq!(snap.availability, QuotaAvailability::Live);
        assert!((snap.buckets[0].remaining_pct.unwrap() - 75.0).abs() < 1e-4);
    }
}
