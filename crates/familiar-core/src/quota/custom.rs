use crate::config::expand_tilde;
use crate::models::{
    format_countdown, AgentState, ProviderInfo, QuotaAvailability, QuotaBucket, QuotaSnapshot,
    QuotaStatus, QuotaUnit,
};
use crate::quota::{QuotaContext, QuotaProvider};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

const CUSTOM_STALE_AFTER_MS: i64 = 15 * 60_000;
const CUSTOM_CMD_MIN_INTERVAL_MS: i64 = 60_000;
const CUSTOM_CMD_TIMEOUT: Duration = Duration::from_secs(5);
const CUSTOM_CMD_MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Debug, Default)]
struct CustomCmdState {
    last_cmd: String,
    last_started_ms: i64,
    in_flight: bool,
    cached: Option<QuotaSnapshot>,
}

#[derive(Debug, Default)]
pub struct CustomQuotaProvider {
    cmd_state: Arc<Mutex<CustomCmdState>>,
    timeout: Option<Duration>,
    min_interval_ms: Option<i64>,
}

impl CustomQuotaProvider {
    #[cfg(test)]
    pub fn with_timing(timeout: Duration, min_interval_ms: i64) -> Self {
        Self {
            cmd_state: Arc::new(Mutex::new(CustomCmdState::default())),
            timeout: Some(timeout),
            min_interval_ms: Some(min_interval_ms),
        }
    }
}

fn apply_staleness(mut snap: QuotaSnapshot, now_ms: i64) -> QuotaSnapshot {
    if snap.fetched_at_ms > 0 && now_ms.saturating_sub(snap.fetched_at_ms) > CUSTOM_STALE_AFTER_MS {
        snap.stale = true;
        snap.agent_state = AgentState::Unknown;
        snap.context_used_pct = None;
        if !snap.buckets.is_empty() && snap.availability == QuotaAvailability::Live {
            snap.availability = QuotaAvailability::Cached;
        }
    }
    snap
}

fn file_mtime_ms(path: &Path) -> Option<i64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

fn build_compact_bucket(
    obj: &serde_json::Map<String, Value>,
    idx: usize,
    default_group: Option<&str>,
    now_ms: i64,
) -> Option<QuotaBucket> {
    let label = obj
        .get("label")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Custom Budget")
        .to_string();
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| {
            let slug: String = label
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            format!("custom-{slug}-{idx}")
        });

    let reset_at_ms = obj
        .get("resetAtMs")
        .or_else(|| obj.get("reset_at_ms"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
    let reset_text = obj
        .get("resetText")
        .or_else(|| obj.get("reset_text"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| reset_at_ms.map(|ts| format_countdown(ts, now_ms)));
    let window_minutes = obj
        .get("windowMinutes")
        .or_else(|| obj.get("window_minutes"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let group = obj
        .get("group")
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| default_group.map(String::from));

    let limit_usd = obj
        .get("limitUsd")
        .or_else(|| obj.get("limit_usd"))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0);
    let used_usd_raw = obj
        .get("usedUsd")
        .or_else(|| obj.get("used_usd"))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v >= 0.0);
    let rem_usd_raw = obj
        .get("remainingUsd")
        .or_else(|| obj.get("remaining_usd"))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v >= 0.0);

    if let Some(limit) = limit_usd {
        let used = used_usd_raw.or_else(|| rem_usd_raw.map(|r| (limit - r).max(0.0)))?;
        let remaining = rem_usd_raw.unwrap_or_else(|| (limit - used).max(0.0));
        let used_pct = obj
            .get("usedPct")
            .or_else(|| obj.get("used_pct"))
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))
            .unwrap_or_else(|| ((used / limit) * 100.0).clamp(0.0, 100.0));
        let rem_pct = obj
            .get("remainingPct")
            .or_else(|| obj.get("remaining_pct"))
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))
            .unwrap_or_else(|| ((remaining / limit) * 100.0).clamp(0.0, 100.0));
        return Some(QuotaBucket {
            id,
            label,
            remaining_pct: Some(rem_pct),
            used_pct: Some(used_pct),
            unit: QuotaUnit::Usd,
            used_value: Some(used),
            limit_value: Some(limit),
            remaining_value: Some(remaining),
            window_minutes: window_minutes.or(Some(43_200)),
            reset_at_ms,
            reset_text,
            status: QuotaBucket::classify_remaining(rem_pct),
            group,
        });
    }

    let rem_pct = obj
        .get("remainingPct")
        .or_else(|| obj.get("remaining_pct"))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .map(|p| p.clamp(0.0, 100.0))
        .or_else(|| {
            obj.get("usedPct")
                .or_else(|| obj.get("used_pct"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .map(|u| (100.0 - u).clamp(0.0, 100.0))
        })?;
    let used_pct = (100.0 - rem_pct).clamp(0.0, 100.0);
    Some(QuotaBucket {
        id,
        label,
        remaining_pct: Some(rem_pct),
        used_pct: Some(used_pct),
        unit: QuotaUnit::Percent,
        used_value: None,
        limit_value: None,
        remaining_value: None,
        window_minutes,
        reset_at_ms,
        reset_text,
        status: QuotaBucket::classify_remaining(rem_pct),
        group,
    })
}

fn try_parse_compact_custom_json(
    val: &Value,
    now_ms: i64,
    fallback_fetched_at_ms: Option<i64>,
) -> Option<QuotaSnapshot> {
    let obj = val.as_object()?;
    let plan_label = obj
        .get("planLabel")
        .or_else(|| obj.get("plan_label"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Custom Quota")
        .to_string();
    let provider_label = obj
        .get("providerLabel")
        .or_else(|| obj.get("provider_label"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Custom Provider")
        .to_string();
    let provider_id = obj
        .get("providerId")
        .or_else(|| obj.get("provider_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("custom_command")
        .to_string();

    let fetched_at_ms = obj
        .get("fetchedAtMs")
        .or_else(|| obj.get("fetched_at_ms"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .filter(|&t| t > 0)
        .or(fallback_fetched_at_ms)
        .unwrap_or(now_ms);

    let mut buckets = Vec::new();
    if let Some(arr) = obj.get("buckets").and_then(|v| v.as_array()) {
        for (idx, item) in arr.iter().enumerate() {
            if let Some(bobj) = item.as_object() {
                if let Some(b) = build_compact_bucket(bobj, idx, Some(&plan_label), now_ms) {
                    buckets.push(b);
                }
            }
        }
    } else if let Some(b) = build_compact_bucket(obj, 0, Some(&plan_label), now_ms) {
        buckets.push(b);
    }

    if buckets.is_empty() {
        return None;
    }

    let snap = QuotaSnapshot {
        provider_id,
        provider_label,
        plan_label,
        fetched_at_ms,
        stale: false,
        availability: QuotaAvailability::Live,
        buckets,
        credits_label: None,
        active_model: obj
            .get("activeModel")
            .and_then(|v| v.as_str())
            .map(String::from),
        agent_state: AgentState::Unknown,
        context_used_pct: None,
        conversation_id: None,
        error_message: None,
    };
    Some(apply_staleness(snap, now_ms))
}

pub fn parse_custom_json_with_mtime(
    raw: &str,
    now_ms: i64,
    fallback_fetched_at_ms: Option<i64>,
) -> Result<QuotaSnapshot, String> {
    if let Ok(mut snap) = serde_json::from_str::<QuotaSnapshot>(raw) {
        if snap.provider_id.is_empty() {
            snap.provider_id = "custom_command".to_string();
        }
        if snap.provider_label.is_empty() {
            snap.provider_label = "Custom Provider".to_string();
        }
        if snap.fetched_at_ms == 0 {
            snap.fetched_at_ms = fallback_fetched_at_ms.unwrap_or(now_ms);
        }
        if snap.availability == QuotaAvailability::Unavailable && !snap.buckets.is_empty() {
            snap.availability = QuotaAvailability::Live;
        }
        for b in &mut snap.buckets {
            if b.reset_text.is_none() {
                if let Some(ts) = b.reset_at_ms {
                    b.reset_text = Some(format_countdown(ts, now_ms));
                }
            }
            if b.status == QuotaStatus::Ok {
                if let Some(rem) = b.remaining_pct {
                    b.status = QuotaBucket::classify_remaining(rem);
                }
            }
        }
        return Ok(apply_staleness(snap, now_ms));
    }

    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid custom quota JSON: {e}"))?;
    try_parse_compact_custom_json(&val, now_ms, fallback_fetched_at_ms)
        .ok_or_else(|| "Invalid QuotaSnapshot v1 or compact custom quota JSON".to_string())
}

pub fn parse_custom_json(raw: &str, now_ms: i64) -> Result<QuotaSnapshot, String> {
    parse_custom_json_with_mtime(raw, now_ms, None)
}

pub(crate) fn kill_process_tree(child: &mut std::process::Child) {
    let pid = child.id();
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe {
            let _ = kill(-(pid as i32), 9);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn run_command_with_timeout(
    cmd: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<String, String> {
    let mut command = if cfg!(target_os = "windows") {
        let mut c = Command::new("cmd");
        c.args(["/C", cmd]);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd]);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        c
    };

    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Custom command spawn failed: {e}"))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Custom command stdout unavailable".to_string())?;

    let (tx, rx) = mpsc::channel::<Result<(Vec<u8>, bool), String>>();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout.by_ref().take((max_bytes + 1) as u64);
        match limited.read_to_end(&mut buf) {
            Ok(_) => {
                let truncated = buf.len() > max_bytes;
                if truncated {
                    buf.truncate(max_bytes);
                }
                let _ = tx.send(Ok((buf, truncated)));
            }
            Err(e) => {
                let _ = tx.send(Err(format!("Custom command stdout read failed: {e}")));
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
                        "Custom command timed out after {}s",
                        timeout.as_secs().max(1)
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                kill_process_tree(&mut child);
                return Err(format!("Custom command wait failed: {e}"));
            }
        }
    };

    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_millis(500));
    let output = match rx.recv_timeout(remaining) {
        Ok(res) => res?,
        Err(_) => {
            kill_process_tree(&mut child);
            return Err("Custom command left a background process holding stdout open".to_string());
        }
    };

    if !status.success() {
        return Err(format!("Custom command exited {status}"));
    }
    let (bytes, truncated) = output;
    if truncated {
        return Err(format!(
            "Custom command output exceeded {} bytes",
            max_bytes
        ));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl QuotaProvider for CustomQuotaProvider {
    fn id(&self) -> &'static str {
        "custom_command"
    }

    fn label(&self) -> &'static str {
        "Custom JSON / Command"
    }

    fn probe(&self, ctx: &QuotaContext<'_>) -> ProviderInfo {
        let has_json = !ctx.prefs.paths.custom_quota_json_path.trim().is_empty();
        let has_cmd = !ctx.prefs.paths.custom_quota_command.trim().is_empty();
        ProviderInfo {
            id: self.id().to_string(),
            label: self.label().to_string(),
            available: has_json || has_cmd,
            detail: if has_json {
                format!("JSON file: {}", ctx.prefs.paths.custom_quota_json_path)
            } else if has_cmd {
                "Custom shell command configured (async, 60s cache)".to_string()
            } else {
                "Configure JSON path or command in Settings".to_string()
            },
        }
    }

    fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot {
        let json_path = ctx.prefs.paths.custom_quota_json_path.trim();
        if !json_path.is_empty() {
            let expanded = expand_tilde(json_path);
            let mtime = file_mtime_ms(&expanded);
            match fs::read_to_string(&expanded)
                .map_err(|e| format!("cannot read {}: {e}", expanded.display()))
                .and_then(|s| parse_custom_json_with_mtime(&s, ctx.now_ms, mtime))
            {
                Ok(snap) => return snap,
                Err(e) => return QuotaSnapshot::unavailable(self.id(), self.label(), e, ctx.now_ms),
            }
        }

        let cmd = ctx.prefs.paths.custom_quota_command.trim();
        if cmd.is_empty() {
            return QuotaSnapshot::unavailable(
                self.id(),
                self.label(),
                "No custom quota JSON path or command configured",
                ctx.now_ms,
            );
        }

        let min_interval = self.min_interval_ms.unwrap_or(CUSTOM_CMD_MIN_INTERVAL_MS);
        let timeout = self.timeout.unwrap_or(CUSTOM_CMD_TIMEOUT);
        let mut should_spawn = false;
        let cached_snap = {
            let mut st = self.cmd_state.lock().unwrap_or_else(|e| e.into_inner());
            if st.last_cmd != cmd {
                st.last_cmd = cmd.to_string();
                st.last_started_ms = 0;
                st.cached = None;
            }
            if !st.in_flight
                && (st.last_started_ms == 0
                    || ctx.now_ms.saturating_sub(st.last_started_ms) >= min_interval)
            {
                st.in_flight = true;
                st.last_started_ms = ctx.now_ms;
                should_spawn = true;
            }
            st.cached.clone()
        };

        if should_spawn {
            let state_arc = Arc::clone(&self.cmd_state);
            let cmd_owned = cmd.to_string();
            let id = self.id().to_string();
            let label = self.label().to_string();
            std::thread::spawn(move || {
                let finish_ms = chrono::Utc::now().timestamp_millis();
                let next_snap = match run_command_with_timeout(
                    &cmd_owned,
                    timeout,
                    CUSTOM_CMD_MAX_OUTPUT_BYTES,
                )
                .and_then(|stdout| parse_custom_json(&stdout, finish_ms))
                {
                    Ok(snap) => snap,
                    Err(err) => {
                        let st = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(mut prev) = st.cached.clone() {
                            if !prev.buckets.is_empty() {
                                prev.stale = true;
                                prev.availability = QuotaAvailability::Cached;
                                prev.error_message = Some(err);
                                prev
                            } else {
                                QuotaSnapshot::unavailable(&id, &label, err, finish_ms)
                            }
                        } else {
                            QuotaSnapshot::unavailable(&id, &label, err, finish_ms)
                        }
                    }
                };
                let mut st = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                if st.last_cmd == cmd_owned {
                    st.cached = Some(next_snap);
                }
                st.in_flight = false;
            });
        }

        if let Some(cached) = cached_snap {
            return apply_staleness(cached, ctx.now_ms);
        }

        QuotaSnapshot::unavailable(
            self.id(),
            self.label(),
            "Running custom quota command in background...",
            ctx.now_ms,
        )
    }
}
