use crate::models::{
    format_countdown, AgentState, ProviderInfo, QuotaAvailability, QuotaBucket, QuotaSnapshot,
    QuotaStatus, QuotaUnit,
};
use crate::quota::agy_cli_usage::select_active_pool_buckets;
use crate::quota::{QuotaContext, QuotaProvider};
use chrono::DateTime;
use serde_json::{json, Value};
use std::time::Duration;

/// Connects to an explicitly configured local Antigravity Connect-RPC endpoint
/// (via `ANTIGRAVITY_LS_ADDRESS` + `ANTIGRAVITY_CSRF_TOKEN` environment variables)
/// without scraping third-party process command lines or blind-scanning ports.
#[derive(Debug, Default)]
pub struct AgyLocalRpcProvider {
    last_good: Option<QuotaSnapshot>,
    backoff_until_ms: i64,
}

fn resolve_rpc_endpoint() -> Option<(String, String)> {
    let addr = std::env::var("ANTIGRAVITY_LS_ADDRESS").ok()?;
    let token = std::env::var("ANTIGRAVITY_CSRF_TOKEN").ok()?;
    let addr = addr.trim().to_string();
    let token = token.trim().to_string();
    if addr.is_empty() || token.is_empty() {
        return None;
    }
    Some((addr, token))
}

fn friendly_group_bucket_label(id: &str, group: &str, window: Option<&str>) -> String {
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

fn parse_grouped_quota_summary(
    groups: &[Value],
    active_model: Option<&str>,
    now_ms: i64,
) -> Vec<QuotaBucket> {
    let mut all_buckets = Vec::new();
    for group in groups {
        let Some(gobj) = group.as_object() else {
            continue;
        };
        let Some(arr) = gobj.get("buckets").and_then(|v| v.as_array()) else {
            continue;
        };
        let group_name_raw = gobj
            .get("displayName")
            .or_else(|| gobj.get("name"))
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

        for (idx, item) in arr.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let id = obj
                .get("bucketId")
                .or_else(|| obj.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("bucket-{idx}"));
            let window = obj.get("window").and_then(|v| v.as_str());
            let disabled = obj
                .get("disabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let reset_at_ms = obj
                .get("resetTime")
                .or_else(|| obj.get("reset_time"))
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

            let (remaining_pct, used_pct, unit, status, reset_text) = if disabled {
                (
                    None,
                    None,
                    QuotaUnit::Info,
                    QuotaStatus::Disabled,
                    Some("disabled".to_string()),
                )
            } else {
                let rem_pct = obj
                    .get("remainingFraction")
                    .or_else(|| obj.get("remaining_fraction"))
                    .and_then(|v| v.as_f64())
                    .map(|f| (f * 100.0).clamp(0.0, 100.0))
                    .or_else(|| reset_at_ms.filter(|&ts| ts > now_ms).map(|_| 0.0));
                let used = rem_pct.map(|p| (100.0 - p).clamp(0.0, 100.0));
                let st = rem_pct
                    .map(QuotaBucket::classify_remaining)
                    .unwrap_or(QuotaStatus::Info);
                let u = if rem_pct.is_some() {
                    QuotaUnit::Percent
                } else {
                    QuotaUnit::Info
                };
                (
                    rem_pct,
                    used,
                    u,
                    st,
                    reset_at_ms.map(|ts| format_countdown(ts, now_ms)),
                )
            };

            all_buckets.push(QuotaBucket {
                id: id.clone(),
                label: friendly_group_bucket_label(&id, group_short, window),
                remaining_pct,
                used_pct,
                unit,
                used_value: None,
                limit_value: None,
                remaining_value: None,
                window_minutes,
                reset_at_ms,
                reset_text,
                status,
                group: Some(group_short.to_string()),
            });
        }
    }

    if all_buckets.is_empty() {
        return all_buckets;
    }
    select_active_pool_buckets(&all_buckets, active_model, now_ms)
}

/// Parses either `RetrieveUserQuotaSummary` or `GetUserStatus` JSON responses tolerantly.
pub fn parse_agy_rpc_quota_response(val: &Value, now_ms: i64) -> Result<QuotaSnapshot, String> {
    parse_agy_rpc_quota_response_for_model(val, None, now_ms)
}

/// Parses either `RetrieveUserQuotaSummary` or `GetUserStatus` JSON responses, selecting the
/// active model's 5h + weekly pool when grouped quota summary data is present.
pub fn parse_agy_rpc_quota_response_for_model(
    val: &Value,
    active_model: Option<&str>,
    now_ms: i64,
) -> Result<QuotaSnapshot, String> {
    let root = val.as_object().ok_or("RPC response is not a JSON object")?;
    let user_status = root
        .get("userStatus")
        .or_else(|| root.get("response"))
        .and_then(|v| v.as_object())
        .unwrap_or(root);

    let plan_label = user_status
        .get("planStatus")
        .and_then(|p| p.get("planInfo"))
        .and_then(|i| i.get("planName").or_else(|| i.get("teamsTier")))
        .and_then(|v| v.as_str())
        .or_else(|| user_status.get("planTier").and_then(|v| v.as_str()))
        .unwrap_or("Antigravity")
        .to_string();

    let mut buckets = Vec::new();

    // Shape 0: `RetrieveUserQuotaSummary` (`response.groups[].buckets[]` or `groups[].buckets[]`)
    if let Some(groups) = user_status
        .get("groups")
        .or_else(|| root.get("groups"))
        .or_else(|| {
            root.get("command")
                .and_then(|c| c.get("data"))
                .and_then(|d| d.get("groups"))
        })
        .and_then(|v| v.as_array())
    {
        buckets = parse_grouped_quota_summary(groups, active_model, now_ms);
    }

    // Shape A: `cascadeModelConfigData.clientModelConfigs[].quotaInfo`
    // Collapse per-model entries sharing a quota family (e.g. all Gemini effort variants
    // share one pool; all Claude variants share another) by keeping the lowest remaining fraction
    // per (family, resetTime) so the bubble shows clean distinct pools instead of 20+ duplicates.
    if buckets.is_empty() {
        if let Some(configs) = user_status
            .get("cascadeModelConfigData")
            .and_then(|c| c.get("clientModelConfigs"))
            .and_then(|v| v.as_array())
        {
            struct PoolAcc {
                label: String,
                rem_pct: Option<f64>,
                reset_at_ms: Option<i64>,
            }
            let pool_family = |label: &str| -> String {
                let low = label.to_ascii_lowercase();
                if low.contains("gemini") || low.contains("orchestrator") {
                    "Gemini".to_string()
                } else if low.contains("claude")
                    || low.contains("opus")
                    || low.contains("sonnet")
                    || low.contains("haiku")
                {
                    "Claude".to_string()
                } else if low.contains("gpt") || low.contains("codex") || low.contains("openai") {
                    "OpenAI".to_string()
                } else {
                    label.to_string()
                }
            };

            let mut pools: Vec<(String, PoolAcc)> = Vec::new();
            for cfg in configs {
                let Some(cobj) = cfg.as_object() else { continue };
                let Some(qinfo) = cobj.get("quotaInfo").and_then(|v| v.as_object()) else {
                    continue;
                };
                let raw_label = cobj
                    .get("label")
                    .or_else(|| cobj.get("modelOrAlias").and_then(|m| m.get("model")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Model Quota");
                let family = pool_family(raw_label);
                let reset_at_ms = qinfo
                    .get("resetTime")
                    .and_then(|v| v.as_str())
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.timestamp_millis());
                let rem_pct = qinfo
                    .get("remainingFraction")
                    .and_then(|v| v.as_f64())
                    .map(|f| (f * 100.0).clamp(0.0, 100.0))
                    .or_else(|| {
                        // When the server omits remainingFraction while reporting a future resetTime,
                        // treat the pool as exhausted (0%) rather than letting sibling entries outvote it.
                        reset_at_ms.filter(|&ts| ts > now_ms).map(|_| 0.0)
                    });

                let pool_key = format!(
                    "{}:{}",
                    family.to_ascii_lowercase(),
                    reset_at_ms.map(|t| t / 60_000).unwrap_or(-1)
                );
                if let Some((_, existing)) = pools.iter_mut().find(|(k, _)| *k == pool_key) {
                    if let Some(new_rem) = rem_pct {
                        existing.rem_pct =
                            Some(existing.rem_pct.map_or(new_rem, |old| old.min(new_rem)));
                    }
                } else {
                    pools.push((
                        pool_key,
                        PoolAcc {
                            label: family,
                            rem_pct,
                            reset_at_ms,
                        },
                    ));
                }
            }

            for (idx, (_, pool)) in pools.into_iter().enumerate() {
                let used_pct = pool.rem_pct.map(|p| (100.0 - p).clamp(0.0, 100.0));
                let reset_text = pool.reset_at_ms.map(|ts| format_countdown(ts, now_ms));
                buckets.push(QuotaBucket {
                    id: format!(
                        "agy:{}-{idx}",
                        pool.label.to_ascii_lowercase().replace(' ', "-")
                    ),
                    label: pool.label,
                    remaining_pct: pool.rem_pct,
                    used_pct,
                    unit: if pool.rem_pct.is_some() {
                        QuotaUnit::Percent
                    } else {
                        QuotaUnit::Info
                    },
                    used_value: None,
                    limit_value: None,
                    remaining_value: None,
                    window_minutes: None,
                    reset_at_ms: pool.reset_at_ms,
                    reset_text,
                    status: pool
                        .rem_pct
                        .map(QuotaBucket::classify_remaining)
                        .unwrap_or(QuotaStatus::Info),
                    group: Some("Antigravity".to_string()),
                });
            }
        }
    }

    // Shape B: `buckets` or `quotaGroups` array (RetrieveUserQuotaSummary style)
    if buckets.is_empty() {
        if let Some(arr) = user_status
            .get("buckets")
            .or_else(|| user_status.get("quotaGroups"))
            .and_then(|v| v.as_array())
        {
            for (idx, item) in arr.iter().enumerate() {
                let Some(obj) = item.as_object() else { continue };
                let id = obj
                    .get("id")
                    .or_else(|| obj.get("bucketId"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("bucket-{idx}"));
                let label = obj
                    .get("label")
                    .or_else(|| obj.get("displayName"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&id)
                    .to_string();
                let reset_at_ms = obj
                    .get("resetTime")
                    .or_else(|| obj.get("reset_time"))
                    .and_then(|v| v.as_str())
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.timestamp_millis());
                let rem_pct = obj
                    .get("remainingFraction")
                    .or_else(|| obj.get("remaining_fraction"))
                    .and_then(|v| v.as_f64())
                    .map(|f| (f * 100.0).clamp(0.0, 100.0))
                    .or_else(|| reset_at_ms.filter(|&ts| ts > now_ms).map(|_| 0.0));
                buckets.push(QuotaBucket {
                    id,
                    label,
                    remaining_pct: rem_pct,
                    used_pct: rem_pct.map(|p| (100.0 - p).clamp(0.0, 100.0)),
                    unit: if rem_pct.is_some() {
                        QuotaUnit::Percent
                    } else {
                        QuotaUnit::Info
                    },
                    used_value: None,
                    limit_value: None,
                    remaining_value: None,
                    window_minutes: None,
                    reset_at_ms,
                    reset_text: reset_at_ms.map(|ts| format_countdown(ts, now_ms)),
                    status: rem_pct
                        .map(QuotaBucket::classify_remaining)
                        .unwrap_or(QuotaStatus::Info),
                    group: Some("Antigravity".to_string()),
                });
            }
        }
    }

    let credits_label = user_status
        .get("planStatus")
        .and_then(|p| p.get("availablePromptCredits"))
        .and_then(|v| v.as_i64())
        .map(|c| format!("{c} credits"));

    let availability = if buckets.is_empty() {
        QuotaAvailability::Informational
    } else {
        QuotaAvailability::Live
    };

    Ok(QuotaSnapshot {
        provider_id: "agy_local_rpc".to_string(),
        provider_label: "Antigravity Local RPC".to_string(),
        plan_label,
        fetched_at_ms: now_ms,
        stale: false,
        availability,
        buckets,
        credits_label,
        active_model: active_model.map(String::from),
        agent_state: AgentState::Unknown,
        context_used_pct: None,
        conversation_id: None,
        error_message: None,
    })
}

pub fn validate_loopback_base_url(addr: &str) -> Result<String, String> {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return Err("RPC address is empty".to_string());
    }
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.trim_end_matches('/').to_string()
    } else {
        format!("http://{}", trimmed.trim_end_matches('/'))
    };
    let parsed = reqwest::Url::parse(&candidate)
        .map_err(|e| format!("invalid RPC address URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("RPC address must use http or https".to_string());
    }
    let Some(host) = parsed.host_str() else {
        return Err("RPC address missing host".to_string());
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let is_loopback = host_unbracketed.eq_ignore_ascii_case("localhost")
        || host_unbracketed
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !is_loopback {
        return Err(format!(
            "Refusing to send CSRF token to non-loopback host '{host}'"
        ));
    }
    Ok(candidate)
}

fn query_local_rpc(
    addr: &str,
    csrf: &str,
    active_model: Option<&str>,
    now_ms: i64,
) -> Result<QuotaSnapshot, String> {
    let base = validate_loopback_base_url(addr)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(2))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| format!("http client init failed: {e}"))?;

    // Prefer RetrieveUserQuotaSummary (includes both 5h and weekly windows + disabled flags)
    // and fall back to GetUserStatus when unavailable or empty.
    let endpoints = [
        format!("{base}/exa.language_server_pb.LanguageServerService/RetrieveUserQuotaSummary"),
        format!("{base}/exa.language_server_pb.LanguageServerService/GetUserStatus"),
    ];

    let mut last_err = String::from("no local RPC endpoint responded");
    let mut empty_fallback: Option<QuotaSnapshot> = None;
    for url in endpoints {
        let resp = client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Connect-Protocol-Version", "1")
            .header("x-antigravity-csrf-token", csrf)
            .header("X-Codeium-Csrf-Token", csrf)
            .json(&json!({}))
            .send();

        match resp {
            Ok(r) if r.status().is_success() => {
                let val: Value = r.json().map_err(|e| format!("invalid RPC JSON: {e}"))?;
                let snap = parse_agy_rpc_quota_response_for_model(&val, active_model, now_ms)?;
                if !snap.buckets.is_empty() {
                    return Ok(snap);
                }
                empty_fallback = Some(snap);
            }
            Ok(r) => {
                last_err = format!("RPC HTTP {}", r.status());
            }
            Err(e) => {
                last_err = format!("RPC request error: {e}");
            }
        }
    }
    if let Some(snap) = empty_fallback {
        return Ok(snap);
    }
    Err(last_err)
}

impl QuotaProvider for AgyLocalRpcProvider {
    fn id(&self) -> &'static str {
        "agy_local_rpc"
    }

    fn label(&self) -> &'static str {
        "Antigravity Local RPC"
    }

    fn probe(&self, _ctx: &QuotaContext<'_>) -> ProviderInfo {
        let configured = resolve_rpc_endpoint().is_some();
        ProviderInfo {
            id: self.id().to_string(),
            label: self.label().to_string(),
            available: configured,
            detail: if configured {
                "ANTIGRAVITY_LS_ADDRESS configured".to_string()
            } else {
                "Requires ANTIGRAVITY_LS_ADDRESS + ANTIGRAVITY_CSRF_TOKEN env".to_string()
            },
        }
    }

    fn fetch(&mut self, ctx: &QuotaContext<'_>) -> QuotaSnapshot {
        let Some((addr, csrf)) = resolve_rpc_endpoint() else {
            return QuotaSnapshot::unavailable(
                self.id(),
                self.label(),
                "ANTIGRAVITY_LS_ADDRESS / ANTIGRAVITY_CSRF_TOKEN not set",
                ctx.now_ms,
            );
        };

        if ctx.now_ms < self.backoff_until_ms {
            if let Some(mut cached) = self.last_good.clone() {
                cached.stale = true;
                cached.availability = QuotaAvailability::Cached;
                return cached;
            }
            return QuotaSnapshot::unavailable(
                self.id(),
                self.label(),
                "Local RPC cooling down after failure",
                ctx.now_ms,
            );
        }

        match query_local_rpc(&addr, &csrf, ctx.active_model, ctx.now_ms) {
            Ok(snap) => {
                self.last_good = Some(snap.clone());
                self.backoff_until_ms = 0;
                snap
            }
            Err(err) => {
                self.backoff_until_ms = ctx.now_ms + 30_000;
                if let Some(mut cached) = self.last_good.clone() {
                    cached.stale = true;
                    cached.availability = QuotaAvailability::Cached;
                    cached.error_message = Some(err);
                    return cached;
                }
                QuotaSnapshot::unavailable(self.id(), self.label(), err, ctx.now_ms)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_get_user_status_shape() {
        let now = 1_798_588_800_000_i64;
        let payload = serde_json::json!({
            "userStatus": {
                "planStatus": {
                    "planInfo": { "planName": "Google AI Pro" },
                    "availablePromptCredits": 1200
                },
                "cascadeModelConfigData": {
                    "clientModelConfigs": [
                        {
                            "label": "Gemini Neon (High)",
                            "quotaInfo": {
                                "remainingFraction": 0.78,
                                "resetTime": "2026-12-30T05:00:00Z"
                            }
                        },
                        {
                            "label": "Gemini Carbon (Low)",
                            "quotaInfo": {
                                "remainingFraction": 0.72,
                                "resetTime": "2026-12-30T05:00:00Z"
                            }
                        },
                        {
                            "label": "Claude Sonnet 5.5 (High)",
                            "quotaInfo": {
                                "remainingFraction": 0.35,
                                "resetTime": "2027-01-04T00:00:00Z"
                            }
                        },
                        {
                            "label": "Claude Opus 5.5 (Medium)",
                            "quotaInfo": {
                                "remainingFraction": 0.35,
                                "resetTime": "2027-01-04T00:00:00Z"
                            }
                        }
                    ]
                }
            }
        });

        let snap = parse_agy_rpc_quota_response(&payload, now).unwrap();
        assert_eq!(snap.plan_label, "Google AI Pro");
        assert_eq!(snap.credits_label.as_deref(), Some("1200 credits"));
        // 4 per-model configs collapse into 2 distinct pools (Gemini takes min 72%, Claude 35%).
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].label, "Gemini");
        assert!((snap.buckets[0].remaining_pct.unwrap() - 72.0).abs() < 1e-4);
        assert_eq!(snap.buckets[1].label, "Claude");
        assert_eq!(snap.buckets[1].status, QuotaStatus::Warning);
    }

    #[test]
    fn parses_retrieve_user_quota_summary_groups_and_disabled_buckets() {
        let now = 1_798_624_000_000_i64;
        let payload = serde_json::json!({
            "response": {
                "groups": [
                    {
                        "displayName": "Gemini Models",
                        "buckets": [
                            {
                                "bucketId": "gemini-weekly",
                                "displayName": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remainingFraction": 0.3697,
                                "resetTime": "2027-01-03T05:25:38Z"
                            },
                            {
                                "bucketId": "gemini-5h",
                                "displayName": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remainingFraction": 0.7576,
                                "resetTime": "2026-12-30T15:13:22Z"
                            }
                        ]
                    },
                    {
                        "displayName": "Claude and GPT models",
                        "buckets": [
                            {
                                "bucketId": "3p-weekly",
                                "displayName": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remainingFraction": 0,
                                "resetTime": "2027-01-03T05:27:09Z"
                            },
                            {
                                "bucketId": "3p-5h",
                                "displayName": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remainingFraction": 1,
                                "disabled": true
                            }
                        ]
                    }
                ]
            }
        });

        let gemini = parse_agy_rpc_quota_response_for_model(
            &payload,
            Some("gemini-4-neon-high"),
            now,
        )
        .unwrap();
        assert_eq!(gemini.availability, QuotaAvailability::Live);
        assert_eq!(gemini.buckets.len(), 2);
        assert_eq!(gemini.buckets[0].id, "gemini-5h");
        assert_eq!(gemini.buckets[0].label, "Gemini 5h");
        assert_eq!(gemini.buckets[0].window_minutes, Some(300));
        assert!((gemini.buckets[0].remaining_pct.unwrap() - 75.76).abs() < 1e-3);
        assert_eq!(gemini.buckets[1].id, "gemini-weekly");
        assert_eq!(gemini.buckets[1].label, "Gemini Weekly");
        assert_eq!(gemini.buckets[1].window_minutes, Some(10_080));
        assert_eq!(gemini.buckets[1].status, QuotaStatus::Warning);

        let claude = parse_agy_rpc_quota_response_for_model(
            &payload,
            Some("claude-opus-5.5"),
            now,
        )
        .unwrap();
        assert_eq!(claude.buckets.len(), 2);
        assert_eq!(claude.buckets[0].id, "3p-5h");
        assert_eq!(claude.buckets[0].status, QuotaStatus::Disabled);
        assert_eq!(claude.buckets[0].remaining_pct, None);
        assert_eq!(claude.buckets[0].reset_text.as_deref(), Some("disabled"));
        assert_eq!(claude.buckets[1].id, "3p-weekly");
        assert!((claude.buckets[1].remaining_pct.unwrap() - 0.0).abs() < 1e-4);
        assert_eq!(claude.buckets[1].status, QuotaStatus::Critical);
    }
}
