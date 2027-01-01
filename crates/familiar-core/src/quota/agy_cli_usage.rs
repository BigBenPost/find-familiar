use crate::config::home_dir;
use crate::models::{
    format_countdown, AgentState, ProviderInfo, QuotaAvailability, QuotaBucket, QuotaSnapshot,
    QuotaStatus,
};
use crate::quota::custom::kill_process_tree;
use crate::quota::{normalize_agy_bucket_metrics, QuotaContext, QuotaProvider};
use chrono::DateTime;
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const AGY_USAGE_MIN_INTERVAL_MS: i64 = 60_000;
const AGY_USAGE_STALE_AFTER_MS: i64 = 15 * 60_000;
const AGY_USAGE_TIMEOUT: Duration = Duration::from_secs(10);
const AGY_USAGE_MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
struct CachedUsagePayload {
    buckets: Vec<QuotaBucket>,
    fetched_at_ms: i64,
    error_message: Option<String>,
}

#[derive(Debug, Default)]
struct AgyUsageState {
    last_started_ms: i64,
    in_flight: bool,
    cached: Option<CachedUsagePayload>,
    last_error: Option<String>,
}

/// Polls the official `agy usage --json` CLI subcommand asynchronously on a 60s cache.
/// Designed as a zero-config fallback for Antigravity-only hosts (without disturbing
/// multi-tool setups where Cursor, Custom Quota, or explicit bridge/RPC providers are active).
#[derive(Debug, Default)]
pub struct AgyCliUsageProvider {
    state: Arc<Mutex<AgyUsageState>>,
}

pub fn resolve_agy_cli_bin() -> Option<PathBuf> {
    if let Ok(override_path) = std::env::var("FIND_FAMILIAR_AGY_BIN") {
        let trimmed = override_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let p = PathBuf::from(trimmed);
        return if p.is_file() { Some(p) } else { None };
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        candidates.push(home_dir().join(".gemini").join("bin").join("agy.exe"));
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                candidates.push(dir.join("agy.exe"));
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        candidates.push(home_dir().join(".gemini").join("bin").join("agy"));
        candidates.push(PathBuf::from("/opt/homebrew/bin/agy"));
        candidates.push(PathBuf::from("/usr/local/bin/agy"));
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                candidates.push(dir.join("agy"));
            }
        }
    }

    candidates.into_iter().find(|p| p.is_file())
}

fn model_prefers_3p(active_model: Option<&str>) -> bool {
    active_model.is_some_and(|m| {
        let low = m.to_ascii_lowercase();
        low.contains("claude")
            || low.contains("opus")
            || low.contains("sonnet")
            || low.contains("haiku")
            || low.contains("gpt")
            || low.contains("openai")
            || low.contains("codex")
            || low.contains("3p")
    })
}

fn friendly_usage_label(id: &str, group: &str, window: Option<&str>) -> String {
    match id {
        "gemini-5h" => "Gemini 5h".to_string(),
        "gemini-weekly" => "Gemini Weekly".to_string(),
        "3p-5h" => "3P 5h".to_string(),
        "3p-weekly" => "3P Weekly".to_string(),
        _ => match window {
            Some("5h") => format!("{group} 5h"),
            Some("weekly") => format!("{group} Weekly"),
            _ => id.to_string(),
        },
    }
}

/// Parses the JSON emitted by `agy usage --json` into normalized quota buckets across all groups.
pub fn parse_agy_usage_json(raw: &str, now_ms: i64) -> Result<Vec<QuotaBucket>, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid agy usage JSON: {e}"))?;
    let groups = val
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .and_then(|g| g.as_array())
        .ok_or_else(|| "agy usage JSON missing command.data.groups".to_string())?;

    let mut buckets = Vec::new();
    for group in groups {
        let group_name_raw = group
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Antigravity");
        let group_low = group_name_raw.to_ascii_lowercase();
        let group_short = if group_low.contains("gemini") {
            "Gemini"
        } else if group_low.contains("claude") || group_low.contains("gpt") || group_low.contains("3p")
        {
            "3P"
        } else {
            group_name_raw
        };

        let Some(arr) = group.get("buckets").and_then(|v| v.as_array()) else {
            continue;
        };
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let id = obj
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("agy-quota")
                .to_string();
            let window = obj.get("window").and_then(|v| v.as_str());
            let disabled = obj
                .get("disabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let reset_at_ms = obj
                .get("reset_time")
                .or_else(|| obj.get("resetTime"))
                .and_then(|v| v.as_str())
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis());

            let window_minutes = match window {
                Some("5h") => Some(300),
                Some("weekly") => Some(10_080),
                _ if id.contains("5h") => Some(300),
                _ if id.contains("week") => Some(10_080),
                _ => None,
            };

            let rem_frac = obj
                .get("remaining_fraction")
                .or_else(|| obj.get("remainingFraction"))
                .and_then(|v| v.as_f64());
            let metrics =
                normalize_agy_bucket_metrics(disabled, rem_frac, None, reset_at_ms, now_ms);

            buckets.push(QuotaBucket {
                id: id.clone(),
                label: friendly_usage_label(&id, group_short, window),
                remaining_pct: metrics.remaining_pct,
                used_pct: metrics.used_pct,
                unit: metrics.unit,
                used_value: None,
                limit_value: None,
                remaining_value: None,
                window_minutes,
                reset_at_ms,
                reset_text: metrics.reset_text,
                status: metrics.status,
                group: Some(group_short.to_string()),
            });
        }
    }

    if buckets.is_empty() {
        return Err("agy usage JSON contained no quota buckets".to_string());
    }
    Ok(buckets)
}

/// Selects the active model's 5h + weekly pool (Gemini by default, 3P when using Claude/GPT)
/// and refreshes countdown labels against `now_ms`.
pub fn select_active_pool_buckets(
    all_buckets: &[QuotaBucket],
    active_model: Option<&str>,
    now_ms: i64,
) -> Vec<QuotaBucket> {
    let want_3p = model_prefers_3p(active_model);
    let wanted_group = if want_3p { "3P" } else { "Gemini" };

    let mut chosen: Vec<QuotaBucket> = all_buckets
        .iter()
        .filter(|b| {
            b.group
                .as_deref()
                .is_some_and(|g| g.eq_ignore_ascii_case(wanted_group))
        })
        .cloned()
        .collect();

    if chosen.is_empty() {
        chosen = all_buckets.to_vec();
    }

    chosen.sort_by(|a, b| {
        let win_rank = |bkt: &QuotaBucket| match bkt.window_minutes {
            Some(300) => 0,
            Some(10_080) => 1,
            _ if bkt.id.contains("5h") => 0,
            _ if bkt.id.contains("week") => 1,
            _ => 2,
        };
        win_rank(a)
            .cmp(&win_rank(b))
            .then_with(|| a.id.cmp(&b.id))
    });

    for b in &mut chosen {
        if b.status != QuotaStatus::Disabled {
            if let Some(ts) = b.reset_at_ms {
                b.reset_text = Some(format_countdown(ts, now_ms));
            }
        }
    }

    chosen
}

fn run_agy_usage(bin: &Path, timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    cmd.args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", bin.display()))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "agy usage stdout unavailable".to_string())?;

    let (tx, rx) = mpsc::channel::<Result<(Vec<u8>, bool), String>>();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout.by_ref().take((AGY_USAGE_MAX_OUTPUT_BYTES + 1) as u64);
        match limited.read_to_end(&mut buf) {
            Ok(_) => {
                let truncated = buf.len() > AGY_USAGE_MAX_OUTPUT_BYTES;
                if truncated {
                    buf.truncate(AGY_USAGE_MAX_OUTPUT_BYTES);
                }
                let _ = tx.send(Ok((buf, truncated)));
            }
            Err(e) => {
                let _ = tx.send(Err(format!("agy usage stdout read failed: {e}")));
            }
        }
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_tree(&mut child);
                    return Err(format!(
                        "agy usage timed out after {}s",
                        timeout.as_secs().max(1)
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                kill_process_tree(&mut child);
                return Err(format!("agy usage wait failed: {e}"));
            }
        }
    };

    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_millis(500));
    let (bytes, truncated) = match rx.recv_timeout(remaining) {
        Ok(res) => res?,
        Err(_) => {
            kill_process_tree(&mut child);
            return Err("agy usage left a child process holding stdout open".to_string());
        }
    };

    if !status.success() {
        return Err(format!("agy usage exited {status}"));
    }
    if truncated {
        return Err("agy usage output exceeded maximum size".to_string());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl QuotaProvider for AgyCliUsageProvider {
    fn id(&self) -> &'static str {
        "agy_cli_usage"
    }

    fn label(&self) -> &'static str {
        "Antigravity CLI (agy usage)"
    }

    fn probe(&self, _ctx: &QuotaContext<'_>) -> ProviderInfo {
        let bin = resolve_agy_cli_bin();
        ProviderInfo {
            id: self.id().to_string(),
            label: self.label().to_string(),
            available: bin.is_some(),
            detail: match bin {
                Some(p) => format!("Uses {} usage --json (async, 60s cache)", p.display()),
                None => "Install Antigravity CLI (agy) to enable automatic 5h & weekly quota"
                    .to_string(),
            },
        }
    }

    fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot {
        let Some(bin) = resolve_agy_cli_bin() else {
            return QuotaSnapshot::unavailable(
                self.id(),
                self.label(),
                "agy CLI binary not found",
                ctx.now_ms,
            );
        };

        let min_interval = AGY_USAGE_MIN_INTERVAL_MS;
        let timeout = AGY_USAGE_TIMEOUT;

        let mut should_spawn = false;
        let (cached, last_err) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.in_flight
                && (st.last_started_ms == 0
                    || ctx.now_ms.saturating_sub(st.last_started_ms) >= min_interval)
            {
                st.in_flight = true;
                st.last_started_ms = ctx.now_ms;
                should_spawn = true;
            }
            (st.cached.clone(), st.last_error.clone())
        };

        if should_spawn {
            let state_arc = Arc::clone(&self.state);
            std::thread::spawn(move || {
                let finish_ms = chrono::Utc::now().timestamp_millis();
                match run_agy_usage(&bin, timeout)
                    .and_then(|stdout| parse_agy_usage_json(&stdout, finish_ms))
                {
                    Ok(buckets) => {
                        let mut st = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                        st.cached = Some(CachedUsagePayload {
                            buckets,
                            fetched_at_ms: finish_ms,
                            error_message: None,
                        });
                        st.last_error = None;
                        st.in_flight = false;
                    }
                    Err(err) => {
                        let mut st = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(ref mut prev) = st.cached {
                            prev.error_message = Some(err.clone());
                        }
                        st.last_error = Some(err);
                        st.in_flight = false;
                    }
                }
            });
        }

        if let Some(payload) = cached {
            let buckets = select_active_pool_buckets(&payload.buckets, ctx.active_model, ctx.now_ms);
            let stale = ctx.now_ms.saturating_sub(payload.fetched_at_ms) > AGY_USAGE_STALE_AFTER_MS
                || payload.error_message.is_some();
            return QuotaSnapshot {
                provider_id: self.id().to_string(),
                provider_label: self.label().to_string(),
                plan_label: "Antigravity".to_string(),
                fetched_at_ms: payload.fetched_at_ms,
                stale,
                availability: if stale {
                    QuotaAvailability::Cached
                } else {
                    QuotaAvailability::Live
                },
                buckets,
                credits_label: None,
                active_model: ctx.active_model.map(String::from),
                agent_state: AgentState::Unknown,
                context_used_pct: None,
                conversation_id: None,
                error_message: payload.error_message,
            };
        }

        QuotaSnapshot::unavailable(
            self.id(),
            self.label(),
            last_err.unwrap_or_else(|| "Fetching Antigravity quota via agy usage...".to_string()),
            ctx.now_ms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_AGY_USAGE_JSON: &str = r#"{
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 0.42419276,
                                "reset_time": "2027-01-03T05:25:38Z"
                            },
                            {
                                "id": "gemini-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 0.2399076,
                                "reset_time": "2026-12-30T10:13:22Z"
                            }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {
                                "id": "3p-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 0,
                                "reset_time": "2027-01-03T05:27:09Z"
                            },
                            {
                                "id": "3p-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "disabled": true,
                                "remaining_fraction": 1
                            }
                        ]
                    }
                ]
            }
        }
    }"#;

    #[test]
    fn parses_agy_usage_json_and_selects_active_model_pool() {
        let now = 1_798_624_000_000_i64;
        let all = parse_agy_usage_json(SAMPLE_AGY_USAGE_JSON, now).unwrap();
        assert_eq!(all.len(), 4);

        // Default / Gemini active model selects Gemini 5h first, then Gemini Weekly.
        let gemini = select_active_pool_buckets(&all, Some("gemini-4-neon-high"), now);
        assert_eq!(gemini.len(), 2);
        assert_eq!(gemini[0].id, "gemini-5h");
        assert_eq!(gemini[0].label, "Gemini 5h");
        assert_eq!(gemini[0].window_minutes, Some(300));
        assert!((gemini[0].remaining_pct.unwrap() - 23.99076).abs() < 1e-3);
        assert_eq!(gemini[1].id, "gemini-weekly");
        assert_eq!(gemini[1].label, "Gemini Weekly");
        assert_eq!(gemini[1].window_minutes, Some(10_080));
        assert!((gemini[1].remaining_pct.unwrap() - 42.419276).abs() < 1e-3);

        // Claude active model selects 3P 5h (disabled, not 100%) and 3P Weekly (0%).
        let claude = select_active_pool_buckets(&all, Some("claude-opus-5.5"), now);
        assert_eq!(claude.len(), 2);
        assert_eq!(claude[0].id, "3p-5h");
        assert_eq!(claude[0].status, QuotaStatus::Disabled);
        assert_eq!(claude[0].remaining_pct, None);
        assert_eq!(claude[0].reset_text.as_deref(), Some("disabled"));
        assert_eq!(claude[1].id, "3p-weekly");
        assert!((claude[1].remaining_pct.unwrap() - 0.0).abs() < 1e-4);
    }

    #[test]
    fn treats_omitted_remaining_fraction_with_future_reset_as_exhausted() {
        let now = 1_798_624_000_000_i64;
        let raw = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-5h",
                                    "window": "5h",
                                    "reset_time": "2027-01-03T05:25:38Z"
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;
        let buckets = parse_agy_usage_json(raw, now).unwrap();
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].status, QuotaStatus::Critical);
        assert!((buckets[0].remaining_pct.unwrap() - 0.0).abs() < 1e-6);
        assert!((buckets[0].used_pct.unwrap() - 100.0).abs() < 1e-6);
    }
}
