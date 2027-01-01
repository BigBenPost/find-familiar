use crate::config::PetPrefs;
use crate::models::{
    format_bucket_short_for_mode, format_tokens, AgentState, QuotaBucket, QuotaStatus, QuotaUnit,
    TelemetrySnapshot,
};
use crate::pack::{CharacterPack, DialogueModeHealthTemplates, PackStates};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PetMood {
    Idle,
    Sleep,
    Thinking,
    Celebrate,
    Warn,
    Critical,
    Poke,
    Combo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnEndEvent {
    pub delta_tokens: u64,
    pub delta_primary_pct: f64,
    pub session_total_tokens: u64,
    pub ctx_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PetVisualState {
    pub mood: PetMood,
    pub expression_index: usize,
    pub custom_slot: &'static str,
    pub alert_badge: Option<String>,
    pub alert_level: Option<String>, // "warning" | "critical"
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub alert_remaining_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub alert_is_usd: Option<bool>,
    pub turn_end_event: Option<TurnEndEvent>,
}

const IMPLICIT_TURN_END_GRACE_MS: i64 = 135_000;

#[derive(Debug, Clone)]
pub struct PetStateMachine {
    current_expr: usize,
    prev_poke_expr: Option<usize>,
    poke_until_ms: i64,
    combo_until_ms: i64,
    celebrate_until_ms: i64,
    last_poke_ms: i64,
    rapid_poke_count: u32,
    was_thinking: bool,
    had_explicit_bridge_thinking: bool,
    thinking_quiet_since_ms: Option<i64>,
    thinking_session_id: String,
    turn_start_tokens: u64,
    turn_start_bucket_id: Option<String>,
    turn_start_primary_used: Option<f64>,
    think_tick: u64,
    poke_cursor: usize,
}

impl Default for PetStateMachine {
    fn default() -> Self {
        Self {
            current_expr: 1,
            prev_poke_expr: None,
            poke_until_ms: 0,
            combo_until_ms: 0,
            celebrate_until_ms: 0,
            last_poke_ms: 0,
            rapid_poke_count: 0,
            was_thinking: false,
            had_explicit_bridge_thinking: false,
            thinking_quiet_since_ms: None,
            thinking_session_id: String::new(),
            turn_start_tokens: 0,
            turn_start_bucket_id: None,
            turn_start_primary_used: None,
            think_tick: 0,
            poke_cursor: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PokeOutcome {
    pub expression_index: usize,
    pub triggered_combo: bool,
}

impl PetStateMachine {
    pub fn on_poke(&mut self, now_ms: i64, states: &PackStates, enable_easter_egg: bool) -> PokeOutcome {
        if now_ms.saturating_sub(self.last_poke_ms) <= 1_200 {
            self.rapid_poke_count += 1;
        } else {
            self.rapid_poke_count = 1;
        }
        self.last_poke_ms = now_ms;

        let triggered_combo = enable_easter_egg && self.rapid_poke_count >= 3;
        if triggered_combo {
            self.rapid_poke_count = 0;
            self.combo_until_ms = now_ms + 3_500;
        }

        let expr = self.pick_next_poke_expression(&states.poke_pool);
        self.current_expr = expr;
        self.poke_until_ms = now_ms + 4_000;

        PokeOutcome {
            expression_index: if triggered_combo { states.celebrate } else { expr },
            triggered_combo,
        }
    }

    fn pick_next_poke_expression(&mut self, pool: &[usize]) -> usize {
        if pool.is_empty() {
            return 0;
        }
        let candidates: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&idx| idx != self.current_expr && Some(idx) != self.prev_poke_expr)
            .collect();
        let chosen = if candidates.is_empty() {
            pool[self.poke_cursor % pool.len()]
        } else {
            candidates[self.poke_cursor % candidates.len()]
        };
        self.poke_cursor = self.poke_cursor.wrapping_add(1);
        self.prev_poke_expr = Some(self.current_expr);
        chosen
    }

    pub fn evaluate(
        &mut self,
        now_ms: i64,
        snapshot: Option<&TelemetrySnapshot>,
        states: &PackStates,
        enable_turn_cost: bool,
        enable_easter_egg: bool,
    ) -> PetVisualState {
        let mut turn_end_event = None;

        let bridge_thinking = snapshot.is_some_and(|s| {
            !s.quota.stale
                && matches!(s.quota.agent_state, AgentState::Thinking | AgentState::ToolUse)
        });
        let bridge_explicit_idle = snapshot.is_some_and(|s| {
            !s.quota.stale && matches!(s.quota.agent_state, AgentState::Idle | AgentState::Error)
        });
        let session_thinking = snapshot.is_some_and(|s| {
            s.session.as_ref().is_some_and(|sess| sess.is_thinking)
        });
        let is_thinking = bridge_thinking || session_thinking;

        if let Some(snap) = snapshot {
            let sid = snap.session.as_ref().map(|s| s.id.as_str()).unwrap_or("");
            let sess_tokens = snap.session.as_ref().map(|s| s.total_tokens).unwrap_or(0);
            let primary_bucket = snap
                .quota
                .bucket_for_window(300)
                .or_else(|| snap.quota.primary_bucket());
            let primary_bucket_id = primary_bucket.map(|b| b.id.clone());
            let primary_used = primary_bucket.and_then(|b| b.used_pct);

            if is_thinking {
                if !self.was_thinking || self.thinking_session_id != sid {
                    self.thinking_session_id = sid.to_string();
                    self.turn_start_tokens = sess_tokens;
                    self.turn_start_bucket_id = primary_bucket_id;
                    self.turn_start_primary_used = primary_used;
                }
                if bridge_thinking {
                    self.had_explicit_bridge_thinking = true;
                }
                self.thinking_quiet_since_ms = None;
                self.was_thinking = true;
            } else if self.was_thinking {
                // End immediately on an explicit bridge Idle/Error transition; without the bridge,
                // keep the baseline across short pauses (e.g., long tool calls) until the grace period elapses.
                let should_finish = if self.had_explicit_bridge_thinking && bridge_explicit_idle {
                    true
                } else {
                    let quiet_since = *self.thinking_quiet_since_ms.get_or_insert(now_ms);
                    now_ms.saturating_sub(quiet_since) >= IMPLICIT_TURN_END_GRACE_MS
                };

                if should_finish {
                    self.was_thinking = false;
                    self.had_explicit_bridge_thinking = false;
                    self.thinking_quiet_since_ms = None;

                    // Match the session that was actually thinking; never subtract one session's
                    // baseline from another session's total.
                    let matched_session = if !self.thinking_session_id.is_empty() {
                        snap.session
                            .as_ref()
                            .filter(|s| s.id == self.thinking_session_id)
                            .or_else(|| {
                                snap.recent_sessions
                                    .iter()
                                    .find(|s| s.id == self.thinking_session_id)
                            })
                    } else {
                        snap.session.as_ref()
                    };

                    if let Some(msess) = matched_session {
                        let delta_tokens = msess.total_tokens.saturating_sub(self.turn_start_tokens);
                        let matched_bucket_used = self
                            .turn_start_bucket_id
                            .as_deref()
                            .and_then(|bid| snap.quota.buckets.iter().find(|b| b.id == bid))
                            .and_then(|b| b.used_pct);
                        let delta_primary = match (matched_bucket_used, self.turn_start_primary_used) {
                            (Some(now_used), Some(start_used)) if now_used > start_used => {
                                now_used - start_used
                            }
                            _ => 0.0,
                        };
                        if enable_easter_egg {
                            self.celebrate_until_ms = now_ms + 5_000;
                        }
                        if enable_turn_cost && (delta_tokens > 0 || delta_primary > 0.0) {
                            let ctx_pct = if !snap.quota.stale
                                && snap
                                    .quota
                                    .conversation_id
                                    .as_deref()
                                    .is_some_and(|cid| cid == msess.id)
                            {
                                snap.quota.context_used_pct.unwrap_or(msess.ctx_pct)
                            } else {
                                msess.ctx_pct
                            };
                            turn_end_event = Some(TurnEndEvent {
                                delta_tokens,
                                delta_primary_pct: delta_primary,
                                session_total_tokens: msess.total_tokens,
                                ctx_pct,
                            });
                        }
                    }
                }
            }
        }

        let lowest_bucket = snapshot.and_then(|s| s.quota.lowest_active_bucket_at(now_ms));
        let lowest_rem = lowest_bucket.and_then(|b| b.remaining_pct);
        let is_usd_lowest = lowest_bucket.is_some_and(|b| b.unit == QuotaUnit::Usd);
        let format_pill = |rem: f64| format!("{rem:.0}%");
        let (alert_badge, alert_level, alert_remaining_pct, alert_is_usd) = match lowest_rem {
            Some(rem) if rem <= 15.0 => (
                Some(format_pill(rem)),
                Some("critical".to_string()),
                Some(rem),
                Some(is_usd_lowest),
            ),
            Some(rem) if rem <= 40.0 => (
                Some(format_pill(rem)),
                Some("warning".to_string()),
                Some(rem),
                Some(is_usd_lowest),
            ),
            _ => (None, None, None, None),
        };

        let make_state = |mood: PetMood,
                          expression_index: usize,
                          custom_slot: &'static str| PetVisualState {
            mood,
            expression_index,
            custom_slot,
            alert_badge: alert_badge.clone(),
            alert_level: alert_level.clone(),
            alert_remaining_pct,
            alert_is_usd,
            turn_end_event: turn_end_event.clone(),
        };

        // Priority order: Combo > Poke > Turn Celebrate > Thinking > Sleep > Quota Critical/Warn > Idle.
        // Low/critical quota alert pills remain visible even while sleeping.
        if now_ms < self.combo_until_ms {
            return make_state(PetMood::Combo, states.celebrate, "grin");
        }

        if now_ms < self.poke_until_ms {
            return make_state(PetMood::Poke, self.current_expr, "poke");
        }

        if now_ms < self.celebrate_until_ms {
            return make_state(PetMood::Celebrate, states.celebrate, "grin");
        }

        if is_thinking {
            self.think_tick = self.think_tick.wrapping_add(1);
            let expr = if states.thinking.is_empty() {
                states.idle
            } else {
                states.thinking[(self.think_tick as usize) % states.thinking.len()]
            };
            return make_state(PetMood::Thinking, expr, "thinking");
        }

        let idle_mins = snapshot.map(|s| s.idle_minutes).unwrap_or(0);
        if idle_mins >= 15 {
            return make_state(PetMood::Sleep, states.sleep, "wait");
        }

        if let Some(rem) = lowest_rem {
            if rem <= 15.0 {
                return make_state(PetMood::Critical, states.critical, "wait");
            }
            if rem <= 40.0 {
                return make_state(PetMood::Warn, states.warn, "wait");
            }
        }

        make_state(PetMood::Idle, states.idle, "idle")
    }
}

fn resolve_context_used_pct(snapshot: Option<&TelemetrySnapshot>) -> Option<f64> {
    snapshot.and_then(|s| {
        let sess = s.session.as_ref();
        let bridge_ctx = if !s.quota.stale
            && sess.is_some_and(|ss| {
                s.quota
                    .conversation_id
                    .as_deref()
                    .is_some_and(|cid| !cid.is_empty() && cid == ss.id)
            }) {
            s.quota.context_used_pct
        } else {
            None
        };
        bridge_ctx.or_else(|| sess.map(|ss| ss.ctx_pct))
    })
}

fn is_reportable_quota_bucket(bucket: &QuotaBucket) -> bool {
    bucket.status != QuotaStatus::Disabled && bucket.status != QuotaStatus::Info
}

fn is_bucket_low_health(bucket: &QuotaBucket) -> bool {
    matches!(bucket.status, QuotaStatus::Warning | QuotaStatus::Critical)
        || bucket.remaining_pct.is_some_and(|r| r <= 40.0)
}

fn pick_mode_health_template(
    variants: &DialogueModeHealthTemplates,
    show_used: bool,
    is_low: bool,
) -> &str {
    match (show_used, is_low) {
        (false, false) => &variants.remaining_ok,
        (false, true) => &variants.remaining_low,
        (true, false) => &variants.used_ok,
        (true, true) => &variants.used_low,
    }
}

/// Returns whether a built-in pack dialogue template has all required telemetry fields present.
pub fn pack_dialogue_is_applicable(template: &str, snapshot: Option<&TelemetrySnapshot>) -> bool {
    if template.contains("{quota_primary}")
        && !snapshot
            .and_then(|s| s.quota.primary_bucket())
            .is_some_and(is_reportable_quota_bucket)
    {
        return false;
    }
    if template.contains("{quota_secondary}")
        && !snapshot
            .and_then(|s| s.quota.secondary_bucket())
            .is_some_and(is_reportable_quota_bucket)
    {
        return false;
    }
    if (template.contains("{ctx_pct}") || template.contains("{cache_hit}"))
        && snapshot.and_then(|s| s.session.as_ref()).is_none()
    {
        return false;
    }
    true
}

/// Resolves a built-in pack template against optional mode/health `dynamicDialogues` overrides.
pub fn resolve_pack_dialogue_template<'a>(
    pack: &'a CharacterPack,
    locale_key: &str,
    template: &'a str,
    snapshot: Option<&TelemetrySnapshot>,
    prefs: &PetPrefs,
) -> &'a str {
    let Some(dyn_pack) = pack
        .dynamic_dialogues
        .get(locale_key)
        .or_else(|| pack.dynamic_dialogues.get("en"))
    else {
        return template;
    };
    let show_used = prefs.quota_display_mode == "used";

    if template.contains("{quota_primary}") {
        if let Some(variants) = &dyn_pack.quota_primary {
            let is_low = snapshot
                .and_then(|s| s.quota.primary_bucket())
                .is_some_and(is_bucket_low_health);
            return pick_mode_health_template(variants, show_used, is_low);
        }
    }
    if template.contains("{quota_secondary}") {
        if let Some(variants) = &dyn_pack.quota_secondary {
            let is_low = snapshot
                .and_then(|s| s.quota.secondary_bucket())
                .is_some_and(is_bucket_low_health);
            return pick_mode_health_template(variants, show_used, is_low);
        }
    }
    if template.contains("{ctx_pct}") {
        if let Some(variants) = &dyn_pack.context {
            let is_low = resolve_context_used_pct(snapshot).is_some_and(|used| used >= 55.0);
            return pick_mode_health_template(variants, show_used, is_low);
        }
    }
    template
}

pub fn interpolate_dialogue(template: &str, snapshot: Option<&TelemetrySnapshot>, prefs: &PetPrefs) -> String {
    let show_used = prefs.quota_display_mode == "used";
    let primary_bucket = snapshot.and_then(|s| s.quota.primary_bucket());
    let secondary_bucket = snapshot.and_then(|s| s.quota.secondary_bucket());
    let primary = primary_bucket
        .map(|b| format_bucket_short_for_mode(b, show_used))
        .unwrap_or_else(|| "--".to_string());
    let secondary = secondary_bucket
        .map(|b| format_bucket_short_for_mode(b, show_used))
        .unwrap_or_else(|| "--".to_string());
    let primary_label = primary_bucket
        .map(|b| b.label.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Primary quota");
    let secondary_label = secondary_bucket
        .map(|b| b.label.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Secondary quota");
    let bucket_num = |b: &crate::models::QuotaBucket| {
        if show_used {
            b.used_pct
                .or_else(|| b.remaining_pct.map(|r| (100.0 - r).clamp(0.0, 100.0)))
        } else {
            b.remaining_pct
                .or_else(|| b.used_pct.map(|u| (100.0 - u).clamp(0.0, 100.0)))
        }
    };
    let primary_num = snapshot
        .and_then(|s| {
            s.quota
                .bucket_for_window(300)
                .or_else(|| s.quota.primary_bucket())
        })
        .and_then(bucket_num)
        .map(|p| format!("{p:.1}"))
        .unwrap_or_else(|| "--".to_string());
    let secondary_num = snapshot
        .and_then(|s| {
            s.quota
                .bucket_for_window(10_080)
                .or_else(|| s.quota.secondary_bucket())
        })
        .and_then(bucket_num)
        .map(|p| format!("{p:.1}"))
        .unwrap_or_else(|| "--".to_string());
    let ctx_pct = resolve_context_used_pct(snapshot)
        .map(|used| {
            let clamped = used.clamp(0.0, 100.0);
            if show_used {
                clamped
            } else {
                (100.0 - clamped).clamp(0.0, 100.0)
            }
        })
        .map(|v| format!("{v:.1}"))
        .unwrap_or_else(|| "--".to_string());
    let tokens_today = snapshot
        .map(|s| format_tokens(s.today.total))
        .unwrap_or_else(|| "--".to_string());
    let tokens_session = snapshot
        .and_then(|s| s.session.as_ref())
        .map(|s| format_tokens(s.total_tokens))
        .unwrap_or_else(|| "--".to_string());
    let cache_hit = snapshot
        .and_then(|s| s.session.as_ref())
        .map(|s| format!("{:.1}", s.cache_hit_pct))
        .unwrap_or_else(|| "--".to_string());
    let model = snapshot
        .and_then(|s| {
            s.quota
                .active_model
                .as_deref()
                .or_else(|| s.session.as_ref().map(|sess| sess.model.as_str()))
        })
        .filter(|m| !m.is_empty())
        .unwrap_or("Familiar");

    template
        .replace("{quota_primary_label}", primary_label)
        .replace("{quota_secondary_label}", secondary_label)
        .replace("{quota_primary}", &primary)
        .replace("{quota_secondary}", &secondary)
        .replace("{quota_5h}", &primary_num)
        .replace("{quota_week}", &secondary_num)
        .replace("{ctx_pct}", &ctx_pct)
        .replace("{tokens_today}", &tokens_today)
        .replace("{tokens_session}", &tokens_session)
        .replace("{tokens}", &tokens_session)
        .replace("{cache_hit}", &cache_hit)
        .replace("{model}", model)
        .replace("{pat_count}", &prefs.pat_count.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ActiveSessionInfo, DailyRow, QuotaAvailability, QuotaBucket, QuotaSnapshot, QuotaUnit};

    fn sample_snapshot(thinking: bool, rem_pct: Option<f64>, idle_minutes: u32, tokens: u64) -> TelemetrySnapshot {
        let buckets = rem_pct
            .map(|p| {
                vec![QuotaBucket {
                    id: "primary".to_string(),
                    label: "5h".to_string(),
                    remaining_pct: Some(p),
                    used_pct: Some(100.0 - p),
                    unit: QuotaUnit::Percent,
                    used_value: None,
                    limit_value: None,
                    remaining_value: None,
                    window_minutes: Some(300),
                    reset_at_ms: None,
                    reset_text: None,
                    status: QuotaBucket::classify_remaining(p),
                    group: None,
                }]
            })
            .unwrap_or_default();

        TelemetrySnapshot {
            ok: true,
            ts_ms: 1_700_000_000_000,
            idle_minutes,
            has_sessions: true,
            session: Some(ActiveSessionInfo {
                id: "conv-1".to_string(),
                source: "antigravity".to_string(),
                title: "Test".to_string(),
                project: "demo".to_string(),
                model: "gemini-4-neon".to_string(),
                rounds: 2,
                is_thinking: thinking,
                total_tokens: tokens,
                input_tokens: tokens / 2,
                cached_tokens: tokens / 4,
                output_tokens: tokens / 4,
                ctx_used: 12_000,
                ctx_max: 200_000,
                ctx_pct: 6.0,
                cache_hit_pct: 50.0,
                last_active_ms: 1_700_000_000_000,
            }),
            quota: QuotaSnapshot {
                provider_id: "agy_local_rpc".to_string(),
                provider_label: "AGY".to_string(),
                plan_label: "Pro".to_string(),
                fetched_at_ms: 1_700_000_000_000,
                stale: false,
                availability: QuotaAvailability::Live,
                buckets,
                credits_label: None,
                active_model: Some("gemini-4-neon".to_string()),
                agent_state: if thinking { AgentState::Thinking } else { AgentState::Idle },
                context_used_pct: Some(6.0),
                conversation_id: Some("conv-1".to_string()),
                error_message: None,
            },
            today: DailyRow {
                date: "2026-12-30".to_string(),
                total: tokens,
                ..Default::default()
            },
            recent_sessions: Vec::new(),
            available_providers: Vec::new(),
            source_health: Vec::new(),
            available_sources: vec!["antigravity".to_string()],
            demo_mode: false,
        }
    }

    #[test]
    fn enforces_emotion_priority_and_turn_end() {
        let mut sm = PetStateMachine::default();
        let states = PackStates::default();

        // Idle -> Sleep at >= 15 min
        let sleepy = sm.evaluate(10_000, Some(&sample_snapshot(false, Some(80.0), 20, 1000)), &states, true, true);
        assert_eq!(sleepy.mood, PetMood::Sleep);
        assert_eq!(sleepy.expression_index, states.sleep);

        // Sleep takes priority over low/critical quota mood while keeping the alert pill visible
        let sleepy_crit = sm.evaluate(10_500, Some(&sample_snapshot(false, Some(10.0), 20, 1000)), &states, true, true);
        assert_eq!(sleepy_crit.mood, PetMood::Sleep);
        assert_eq!(sleepy_crit.expression_index, states.sleep);
        assert_eq!(sleepy_crit.alert_level.as_deref(), Some("critical"));
        assert_eq!(sleepy_crit.alert_badge.as_deref(), Some("10%"));

        // Active (idle < 15 min) with low/critical quota shows Warn/Critical mood
        let warn = sm.evaluate(10_800, Some(&sample_snapshot(false, Some(30.0), 5, 1000)), &states, true, true);
        assert_eq!(warn.mood, PetMood::Warn);
        assert_eq!(warn.alert_level.as_deref(), Some("warning"));

        let crit = sm.evaluate(11_000, Some(&sample_snapshot(false, Some(10.0), 5, 1000)), &states, true, true);
        assert_eq!(crit.mood, PetMood::Critical);
        assert_eq!(crit.alert_level.as_deref(), Some("critical"));

        // Thinking starts turn tracking, then stopping triggers celebrate + delta
        let think = sm.evaluate(12_000, Some(&sample_snapshot(true, Some(70.0), 0, 1_000)), &states, true, true);
        assert_eq!(think.mood, PetMood::Thinking);

        let done = sm.evaluate(15_000, Some(&sample_snapshot(false, Some(68.0), 0, 4_500)), &states, true, true);
        assert_eq!(done.mood, PetMood::Celebrate);
        let ev = done.turn_end_event.expect("turn end event should fire");
        assert_eq!(ev.delta_tokens, 3_500);
        assert!((ev.delta_primary_pct - 2.0).abs() < 1e-6);

        // Rapid 3x poke triggers combo
        let p1 = sm.on_poke(25_000, &states, true);
        assert!(!p1.triggered_combo);
        let p2 = sm.on_poke(25_400, &states, true);
        assert!(!p2.triggered_combo);
        let p3 = sm.on_poke(25_800, &states, true);
        assert!(p3.triggered_combo);
        let combo = sm.evaluate(26_000, Some(&sample_snapshot(false, Some(80.0), 0, 4_500)), &states, true, true);
        assert_eq!(combo.mood, PetMood::Combo);
    }

    #[test]
    fn interpolates_dialogue_placeholders() {
        let snap = sample_snapshot(false, Some(72.5), 0, 12_500);
        let prefs = PetPrefs { pat_count: 7, ..Default::default() };
        let rendered = interpolate_dialogue(
            "Model {model}, {quota_primary_label} {quota_primary}, ctx {ctx_pct}%, today {tokens_today}, pats {pat_count}",
            Some(&snap),
            &prefs,
        );
        // Default mode is remaining -> ctx_pct = 100.0 - 6.0 = 94.0
        assert_eq!(rendered, "Model gemini-4-neon, 5h 72.5%, ctx 94.0%, today 12.5K, pats 7");

        let used_prefs = PetPrefs {
            pat_count: 7,
            quota_display_mode: "used".to_string(),
            ..Default::default()
        };
        let rendered_used = interpolate_dialogue(
            "{quota_primary_label} {quota_primary}, ctx {ctx_pct}%",
            Some(&snap),
            &used_prefs,
        );
        assert_eq!(rendered_used, "5h 27.5%, ctx 6.0%");
    }

    #[test]
    fn resolves_mode_and_health_aware_pack_dialogues_and_skips_missing_data() {
        let pack_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/packs/dragon-default");
        let pack = crate::pack::load_pack_from_dir(&pack_dir).unwrap();

        let mut snap = sample_snapshot(false, Some(82.0), 0, 12_500);
        snap.quota.buckets[0].label = "Cursor".to_string();
        snap.quota.buckets.push(QuotaBucket {
            id: "ai-gateway".to_string(),
            label: "Monthly Budget".to_string(),
            remaining_pct: Some(5.0),
            used_pct: Some(95.0),
            unit: QuotaUnit::Usd,
            used_value: Some(663.84),
            limit_value: Some(700.0),
            remaining_value: Some(36.16),
            window_minutes: Some(43_200),
            reset_at_ms: None,
            reset_text: None,
            status: QuotaStatus::Critical,
            group: Some("AI Gateway".to_string()),
        });

        let rem_prefs = PetPrefs {
            quota_display_mode: "remaining".to_string(),
            ..Default::default()
        };
        let used_prefs = PetPrefs {
            quota_display_mode: "used".to_string(),
            ..Default::default()
        };

        // Primary (Ok, 82% rem / 18% used)
        let p_rem = resolve_pack_dialogue_template(&pack, "en", "{quota_primary}", Some(&snap), &rem_prefs);
        let p_rem_line = interpolate_dialogue(p_rem, Some(&snap), &rem_prefs);
        assert!(p_rem_line.contains("Cursor") && p_rem_line.contains("82.0% left"));

        let p_used = resolve_pack_dialogue_template(&pack, "en", "{quota_primary}", Some(&snap), &used_prefs);
        let p_used_line = interpolate_dialogue(p_used, Some(&snap), &used_prefs);
        assert!(p_used_line.contains("Cursor") && p_used_line.contains("only used 18.0%"));

        // Secondary (Critical, 5% rem / 95% used) in used mode must warn, never cheer!
        let s_used = resolve_pack_dialogue_template(&pack, "en", "{quota_secondary}", Some(&snap), &used_prefs);
        let s_used_line = interpolate_dialogue(s_used, Some(&snap), &used_prefs);
        assert!(s_used_line.contains("Watch out"));
        assert!(s_used_line.contains("Monthly Budget"));
        assert!(s_used_line.contains("$663.84/$700 (95%)"));
        assert!(!s_used_line.contains("left"));

        let s_used_zh = resolve_pack_dialogue_template(&pack, "zh-CN", "{quota_secondary}", Some(&snap), &used_prefs);
        let s_used_zh_line = interpolate_dialogue(s_used_zh, Some(&snap), &used_prefs);
        assert!(s_used_zh_line.contains("已经用掉 $663.84/$700 (95%)"));

        let s_rem = resolve_pack_dialogue_template(&pack, "en", "{quota_secondary}", Some(&snap), &rem_prefs);
        let s_rem_line = interpolate_dialogue(s_rem, Some(&snap), &rem_prefs);
        assert!(s_rem_line.contains("Heads up") && s_rem_line.contains("$36.16/$700 (5%) left"));

        // Context (6% used = 94% rem -> Ok; 75% used = 25% rem -> Low)
        let c_rem = resolve_pack_dialogue_template(&pack, "en", "{ctx_pct}", Some(&snap), &rem_prefs);
        assert!(interpolate_dialogue(c_rem, Some(&snap), &rem_prefs).contains("94.0% left"));
        snap.session.as_mut().unwrap().ctx_pct = 75.0;
        snap.quota.context_used_pct = Some(75.0);
        let c_used_low = resolve_pack_dialogue_template(&pack, "en", "{ctx_pct}", Some(&snap), &used_prefs);
        assert!(interpolate_dialogue(c_used_low, Some(&snap), &used_prefs).contains("75.0% used"));

        // Applicability skips missing secondary bucket and missing session
        snap.quota.buckets.truncate(1);
        snap.session = None;
        assert!(pack_dialogue_is_applicable("Has {quota_primary}", Some(&snap)));
        assert!(!pack_dialogue_is_applicable("Has {quota_secondary}", Some(&snap)));
        assert!(!pack_dialogue_is_applicable("Ctx {ctx_pct}%", Some(&snap)));
        assert!(!pack_dialogue_is_applicable("Cache {cache_hit}%", Some(&snap)));
    }
}
