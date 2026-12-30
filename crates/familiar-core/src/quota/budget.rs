use crate::models::{
    format_tokens, AgentState, ProviderInfo, QuotaAvailability, QuotaBucket, QuotaSnapshot,
    QuotaStatus, QuotaUnit,
};
use crate::quota::{QuotaContext, QuotaProvider};

#[derive(Debug, Default)]
pub struct UsageDockBudgetProvider;

impl QuotaProvider for UsageDockBudgetProvider {
    fn id(&self) -> &'static str {
        "usage_dock_budget"
    }

    fn label(&self) -> &'static str {
        "Monthly Budget (Offline)"
    }

    fn probe(&self, ctx: &QuotaContext<'_>) -> ProviderInfo {
        let configured =
            ctx.prefs.monthly_token_budget_millions > 0.0 || ctx.prefs.monthly_usd_budget > 0.0;
        ProviderInfo {
            id: self.id().to_string(),
            label: self.label().to_string(),
            available: configured,
            detail: if configured {
                "Offline monthly budget active".to_string()
            } else {
                "Set monthly token or USD budget in Settings".to_string()
            },
        }
    }

    fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot {
        let mut buckets = Vec::new();

        if ctx.prefs.monthly_token_budget_millions > 0.0 {
            let cap_tokens = ctx.prefs.monthly_token_budget_millions * 1_000_000.0;
            let used = ctx.month_total_tokens as f64;
            let rem = (cap_tokens - used).max(0.0);
            let rem_pct = ((rem / cap_tokens) * 100.0).clamp(0.0, 100.0);
            let used_pct = ((used / cap_tokens) * 100.0).clamp(0.0, 100.0);
            buckets.push(QuotaBucket {
                id: "monthly-token-budget".to_string(),
                label: "Monthly Tokens".to_string(),
                remaining_pct: Some(rem_pct),
                used_pct: Some(used_pct),
                unit: QuotaUnit::Tokens,
                used_value: Some(used),
                limit_value: Some(cap_tokens),
                remaining_value: Some(rem),
                window_minutes: Some(43_200),
                reset_at_ms: None,
                reset_text: None,
                status: QuotaBucket::classify_remaining(rem_pct),
                group: Some("Budget".to_string()),
            });
        }

        if ctx.prefs.monthly_usd_budget > 0.0 {
            let cap_usd = ctx.prefs.monthly_usd_budget;
            let used_usd = ctx.month_billed_cents / 100.0;
            let rem = (cap_usd - used_usd).max(0.0);
            let rem_pct = ((rem / cap_usd) * 100.0).clamp(0.0, 100.0);
            let used_pct = ((used_usd / cap_usd) * 100.0).clamp(0.0, 100.0);
            buckets.push(QuotaBucket {
                id: "monthly-usd-budget".to_string(),
                label: "Monthly USD".to_string(),
                remaining_pct: Some(rem_pct),
                used_pct: Some(used_pct),
                unit: QuotaUnit::Usd,
                used_value: Some(used_usd),
                limit_value: Some(cap_usd),
                remaining_value: Some(rem),
                window_minutes: Some(43_200),
                reset_at_ms: None,
                reset_text: None,
                status: QuotaBucket::classify_remaining(rem_pct),
                group: Some("Budget".to_string()),
            });
        }

        if buckets.is_empty() {
            return QuotaSnapshot {
                provider_id: self.id().to_string(),
                provider_label: self.label().to_string(),
                plan_label: "Local Usage".to_string(),
                fetched_at_ms: ctx.now_ms,
                stale: false,
                availability: QuotaAvailability::Informational,
                buckets: vec![QuotaBucket {
                    id: "month-tokens-info".to_string(),
                    label: "Month Total".to_string(),
                    remaining_pct: None,
                    used_pct: None,
                    unit: QuotaUnit::Info,
                    used_value: Some(ctx.month_total_tokens as f64),
                    limit_value: None,
                    remaining_value: None,
                    window_minutes: None,
                    reset_at_ms: None,
                    reset_text: Some(format_tokens(ctx.month_total_tokens)),
                    status: QuotaStatus::Info,
                    group: Some("Local".to_string()),
                }],
                credits_label: None,
                active_model: None,
                agent_state: AgentState::Unknown,
                context_used_pct: None,
                conversation_id: None,
                error_message: None,
            };
        }

        QuotaSnapshot {
            provider_id: self.id().to_string(),
            provider_label: self.label().to_string(),
            plan_label: "Monthly Budget".to_string(),
            fetched_at_ms: ctx.now_ms,
            stale: false,
            availability: QuotaAvailability::Live,
            buckets,
            credits_label: None,
            active_model: None,
            agent_state: AgentState::Unknown,
            context_used_pct: None,
            conversation_id: None,
            error_message: None,
        }
    }
}
