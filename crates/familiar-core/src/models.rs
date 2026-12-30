use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaUnit {
    Percent,
    Usd,
    Tokens,
    Credits,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaStatus {
    Ok,
    Warning,
    Critical,
    Disabled,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaAvailability {
    Live,
    Cached,
    Unavailable,
    Informational,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum AgentState {
    Idle,
    Thinking,
    ToolUse,
    Error,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaBucket {
    pub id: String,
    pub label: String,
    pub remaining_pct: Option<f64>,
    pub used_pct: Option<f64>,
    pub unit: QuotaUnit,
    pub used_value: Option<f64>,
    pub limit_value: Option<f64>,
    pub remaining_value: Option<f64>,
    pub window_minutes: Option<u32>,
    pub reset_at_ms: Option<i64>,
    pub reset_text: Option<String>,
    pub status: QuotaStatus,
    pub group: Option<String>,
}

impl QuotaBucket {
    pub fn classify_remaining(remaining_pct: f64) -> QuotaStatus {
        if remaining_pct <= 15.0 {
            QuotaStatus::Critical
        } else if remaining_pct <= 40.0 {
            QuotaStatus::Warning
        } else {
            QuotaStatus::Ok
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub provider_id: String,
    pub provider_label: String,
    pub plan_label: String,
    pub fetched_at_ms: i64,
    pub stale: bool,
    pub availability: QuotaAvailability,
    pub buckets: Vec<QuotaBucket>,
    pub credits_label: Option<String>,
    pub active_model: Option<String>,
    pub agent_state: AgentState,
    pub context_used_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub conversation_id: Option<String>,
    pub error_message: Option<String>,
}

impl QuotaSnapshot {
    pub fn unavailable(provider_id: &str, provider_label: &str, reason: impl Into<String>, now_ms: i64) -> Self {
        Self {
            provider_id: provider_id.to_string(),
            provider_label: provider_label.to_string(),
            plan_label: String::new(),
            fetched_at_ms: now_ms,
            stale: false,
            availability: QuotaAvailability::Unavailable,
            buckets: Vec::new(),
            credits_label: None,
            active_model: None,
            agent_state: AgentState::Unknown,
            context_used_pct: None,
            conversation_id: None,
            error_message: Some(reason.into()),
        }
    }

    /// Lowest remaining active non-expired bucket, driving alert badges even when cached >15m.
    pub fn lowest_active_bucket_at(&self, now_ms: i64) -> Option<&QuotaBucket> {
        self.buckets
            .iter()
            .filter(|b| b.status != QuotaStatus::Disabled && b.status != QuotaStatus::Info)
            .filter(|b| b.reset_at_ms.is_none_or(|reset| reset > now_ms))
            .filter(|b| b.remaining_pct.is_some())
            .min_by(|a, b| {
                a.remaining_pct
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&b.remaining_pct.unwrap_or(f64::INFINITY))
            })
    }

    /// Lowest remaining percentage across non-expired active buckets, driving alert badges.
    pub fn lowest_remaining_pct_at(&self, now_ms: i64) -> Option<f64> {
        self.lowest_active_bucket_at(now_ms)
            .and_then(|b| b.remaining_pct)
    }

    pub fn lowest_remaining_pct(&self) -> Option<f64> {
        self.lowest_remaining_pct_at(self.fetched_at_ms)
    }

    pub fn primary_bucket(&self) -> Option<&QuotaBucket> {
        self.buckets.first()
    }

    pub fn secondary_bucket(&self) -> Option<&QuotaBucket> {
        self.buckets.get(1)
    }

    pub fn bucket_for_window(&self, target_minutes: u32) -> Option<&QuotaBucket> {
        self.buckets
            .iter()
            .find(|b| b.window_minutes == Some(target_minutes))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub label: String,
    pub available: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenCounts {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub output: u64,
}

impl TokenCounts {
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.cache_write_1h)
            .saturating_add(self.output)
    }

    pub fn total_cache_write(&self) -> u64 {
        self.cache_write.saturating_add(self.cache_write_1h)
    }

    pub fn add_assign(&mut self, other: &TokenCounts) {
        self.input = self.input.saturating_add(other.input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.output = self.output.saturating_add(other.output);
    }

    pub fn cache_hit_pct(&self) -> f64 {
        let denom = self.input.saturating_add(self.cache_read);
        if denom == 0 {
            0.0
        } else {
            (self.cache_read as f64) * 100.0 / (denom as f64)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecord {
    pub id: String,
    pub source: String,
    pub day_utc: String,
    pub ts_ms: Option<i64>,
    pub model: String,
    pub provider: Option<String>,
    pub session: Option<String>,
    pub title: Option<String>,
    pub project: Option<String>,
    pub requests: u64,
    pub tokens: TokenCounts,
    pub billed_cents: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub metadata_at_ms: Option<i64>,
    #[serde(skip)]
    pub evidence_rank: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyRow {
    pub date: String,
    pub total: u64,
    pub input: u64,
    pub cached: u64,
    pub cache_write: u64,
    pub output: u64,
    pub requests: u64,
    pub sessions: usize,
    pub billed_cents: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailySummary {
    pub days: usize,
    pub total: u64,
    pub input: u64,
    pub cached: u64,
    pub cache_write: u64,
    pub output: u64,
    pub requests: u64,
    pub active_days: usize,
    pub cache_hit_pct: f64,
    pub billed_cents: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyTokensReport {
    pub ok: bool,
    pub days: usize,
    pub source_filter: String,
    pub timezone: String,
    pub today: DailyRow,
    pub summary_7d: DailySummary,
    pub summary_14d: DailySummary,
    pub summary_30d: DailySummary,
    pub series: Vec<DailyRow>,
    pub available_sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveSessionInfo {
    pub id: String,
    pub source: String,
    pub title: String,
    pub project: String,
    pub model: String,
    pub rounds: u64,
    pub is_thinking: bool,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub ctx_used: u64,
    pub ctx_max: u64,
    pub ctx_pct: f64,
    pub cache_hit_pct: f64,
    pub last_active_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceHealth {
    pub id: String,
    pub label: String,
    pub status: String, // "ready" | "missing" | "disabled" | "error"
    pub record_count: usize,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshot {
    pub ok: bool,
    pub ts_ms: i64,
    pub idle_minutes: u32,
    pub has_sessions: bool,
    pub session: Option<ActiveSessionInfo>,
    pub quota: QuotaSnapshot,
    pub today: DailyRow,
    pub recent_sessions: Vec<ActiveSessionInfo>,
    pub available_providers: Vec<ProviderInfo>,
    pub source_health: Vec<SourceHealth>,
    pub available_sources: Vec<String>,
    pub demo_mode: bool,
}

pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_countdown(reset_at_ms: i64, now_ms: i64) -> String {
    let diff_ms = reset_at_ms - now_ms;
    if diff_ms <= 0 {
        return "Resetting".to_string();
    }
    let total_mins = diff_ms / 60_000;
    if total_mins < 1 {
        return "<1m".to_string();
    }
    let days = total_mins / (60 * 24);
    let hours = (total_mins % (60 * 24)) / 60;
    let mins = total_mins % 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

pub fn format_bucket_short_for_mode(bucket: &QuotaBucket, show_used: bool) -> String {
    let pct_for = || {
        if show_used {
            bucket
                .used_pct
                .or_else(|| bucket.remaining_pct.map(|r| (100.0 - r).clamp(0.0, 100.0)))
        } else {
            bucket
                .remaining_pct
                .or_else(|| bucket.used_pct.map(|u| (100.0 - u).clamp(0.0, 100.0)))
        }
    };
    match bucket.unit {
        QuotaUnit::Usd => {
            if let Some(lim) = bucket.limit_value {
                let amount = if show_used {
                    bucket
                        .used_value
                        .or_else(|| bucket.remaining_value.map(|r| (lim - r).max(0.0)))
                } else {
                    bucket
                        .remaining_value
                        .or_else(|| bucket.used_value.map(|u| (lim - u).max(0.0)))
                };
                if let Some(val) = amount {
                    if let Some(pct) = pct_for() {
                        return format!("${val:.2}/${lim:.0} ({pct:.0}%)");
                    }
                    return format!("${val:.2}/${lim:.0}");
                }
            }
            pct_for()
                .map(|p| format!("{p:.1}%"))
                .unwrap_or_else(|| "--".to_string())
        }
        QuotaUnit::Tokens => {
            if let Some(lim) = bucket.limit_value {
                let amount = if show_used {
                    bucket
                        .used_value
                        .or_else(|| bucket.remaining_value.map(|r| (lim - r).max(0.0)))
                } else {
                    bucket
                        .remaining_value
                        .or_else(|| bucket.used_value.map(|u| (lim - u).max(0.0)))
                };
                if let Some(val) = amount {
                    let s_val = format_tokens(val.max(0.0).round() as u64);
                    let s_lim = format_tokens(lim.max(0.0).round() as u64);
                    if let Some(pct) = pct_for() {
                        return format!("{s_val}/{s_lim} ({pct:.0}%)");
                    }
                    return format!("{s_val}/{s_lim}");
                }
            }
            pct_for()
                .map(|p| format!("{p:.1}%"))
                .unwrap_or_else(|| "--".to_string())
        }
        QuotaUnit::Credits => {
            if let Some(rem) = bucket.remaining_value {
                return format!("{rem:.0} credits");
            }
            pct_for()
                .map(|p| format!("{p:.1}%"))
                .unwrap_or_else(|| "--".to_string())
        }
        QuotaUnit::Info => bucket.reset_text.clone().unwrap_or_else(|| "Info".to_string()),
        QuotaUnit::Percent => pct_for()
            .map(|p| format!("{p:.1}%"))
            .unwrap_or_else(|| "--".to_string()),
    }
}

pub fn format_bucket_short(bucket: &QuotaBucket) -> String {
    format_bucket_short_for_mode(bucket, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_tokens_and_countdowns() {
        assert_eq!(format_tokens(512), "512");
        assert_eq!(format_tokens(12_340), "12.3K");
        assert_eq!(format_tokens(4_567_890), "4.57M");
        assert_eq!(format_tokens(2_500_000_000), "2.50B");

        let now = 1_700_000_000_000_i64;
        assert_eq!(format_countdown(now - 1000, now), "Resetting");
        assert_eq!(format_countdown(now + 30_000, now), "<1m");
        assert_eq!(format_countdown(now + 45 * 60_000, now), "45m");
        assert_eq!(format_countdown(now + 195 * 60_000, now), "3h 15m");
        assert_eq!(format_countdown(now + 52 * 3_600_000, now), "2d 4h");
    }

    #[test]
    fn token_cache_hit_ratio_handles_zero_and_normal() {
        let zero = TokenCounts::default();
        assert_eq!(zero.cache_hit_pct(), 0.0);

        let sample = TokenCounts {
            input: 200,
            cache_read: 800,
            cache_write: 50,
            cache_write_1h: 0,
            output: 100,
        };
        assert_eq!(sample.total(), 1150);
        assert!((sample.cache_hit_pct() - 80.0).abs() < 1e-6);
    }
}
