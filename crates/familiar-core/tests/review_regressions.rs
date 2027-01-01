use familiar_core::config::{resolve_agy_cli_state_file, PetPrefs};
use familiar_core::models::{
    ActiveSessionInfo, AgentState, DailyRow, QuotaAvailability, QuotaBucket, QuotaSnapshot,
    QuotaStatus, QuotaUnit, TelemetrySnapshot,
};
use familiar_core::pack::{load_pack_from_dir, PackStates};
use familiar_core::quota::agy_cli_bridge::parse_agy_cli_state_json;
use familiar_core::quota::agy_local_rpc::{parse_agy_rpc_quota_response, validate_loopback_base_url};
use familiar_core::quota::cursor_monitor::CursorMonitorQuotaProvider;
use familiar_core::quota::custom::{
    parse_custom_json, parse_custom_json_with_mtime, run_command_with_timeout,
};
use familiar_core::quota::{QuotaContext, QuotaProvider, QuotaRouter};
use familiar_core::state_machine::{interpolate_dialogue, PetMood, PetStateMachine};
use familiar_core::usage::agy_local::{extract_model_selection, LocalAgyReader};
use familiar_core::usage::usage_dock::{UsageDockReader, USAGE_DOCK_APP_ID, USAGE_DOCK_MIN_SCHEMA};
use familiar_core::usage::UsageEngine;
use familiar_core::TelemetryHub;
use rusqlite::Connection;
use std::time::Duration;

fn init_dock_db(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "application_id", USAGE_DOCK_APP_ID)
        .unwrap();
    conn.pragma_update(None, "user_version", USAGE_DOCK_MIN_SCHEMA)
        .unwrap();
    conn.execute_batch(
        "CREATE TABLE records (
            id TEXT PRIMARY KEY, source TEXT NOT NULL, day TEXT NOT NULL, model TEXT NOT NULL,
            provider TEXT, session TEXT, title TEXT, project TEXT, ts INTEGER, requests INTEGER,
            input INTEGER NOT NULL DEFAULT 0, cache_read INTEGER NOT NULL DEFAULT 0,
            cache_write INTEGER NOT NULL DEFAULT 0, cache_write_1h INTEGER NOT NULL DEFAULT 0,
            output INTEGER NOT NULL DEFAULT 0, evidence TEXT
         );
         CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta VALUES ('role', '\"working\"'), ('epoch', '\"ep-1\"'), ('records_rev', '1');",
    )
    .unwrap();
    conn
}

#[test]
fn default_prefs_count_all_sources_and_budgets_ignore_display_filter() {
    let dir = tempfile::tempdir().unwrap();
    let dock_dir = dir.path().join("dock");
    let cursor_dir = dir.path().join("cursor");
    std::fs::create_dir_all(&dock_dir).unwrap();
    std::fs::create_dir_all(&cursor_dir).unwrap();

    let ts = 1_798_588_800_000_i64; // 2026-12-30T00:00:00Z
    let db_path = dock_dir.join("usage.db");
    {
        let conn = init_dock_db(&db_path);
        conn.execute_batch(&format!(
            "INSERT INTO records VALUES
                ('antigravity:c1:0', 'antigravity', '2026-12-30', 'gemini-neon', NULL, 'c1', 'AGY', 'p', {ts}, 1, 1000, 0, 0, 0, 500, NULL),
                ('claude:m1', 'claude', '2026-12-30', 'claude-sonnet', NULL, 's1', 'Claude', 'p', {ts}, 1, 2000, 0, 0, 0, 500, NULL);"
        ))
        .unwrap();
    }
    std::fs::write(
        cursor_dir.join("usage.json"),
        serde_json::json!({
            "version": 1,
            "summary": { "usedCents": 250, "limitCents": 1000, "remainingCents": 750, "fetchedAt": ts },
            "events": [
                [ts, "gpt-5", 500, 200, 0, 0, 250.0, 250.0, "cur-1"]
            ],
            "daily": {}
        })
        .to_string(),
    )
    .unwrap();

    // Default prefs must use source_filter = "all".
    let mut prefs = PetPrefs::default();
    assert_eq!(prefs.source_filter, "all");
    prefs.timezone = "UTC".to_string();
    prefs.paths.usage_dock_home = dock_dir.to_string_lossy().to_string();
    prefs.paths.cursor_monitor_home = cursor_dir.to_string_lossy().to_string();
    prefs.enabled_usage_sources.agy_local_live = false;
    prefs.enabled_usage_sources.legacy_usage_json = false;

    let mut engine = UsageEngine::default();
    let agg_all = engine.collect(&prefs, ts + 1000);
    assert_eq!(agg_all.today.total, 1500 + 2500 + 700);
    assert!((agg_all.month_billed_cents - 250.0).abs() < 1e-6);

    // Even when display filter is restricted to antigravity, monthly budgets still count all sources.
    prefs.source_filter = "antigravity".to_string();
    let agg_filtered = engine.collect(&prefs, ts + 2000);
    assert_eq!(agg_filtered.today.total, 1500);
    assert_eq!(agg_filtered.month_total_tokens, 1500 + 2500 + 700);
    assert!((agg_filtered.month_billed_cents - 250.0).abs() < 1e-6);
}

#[test]
fn prefs_load_strips_bom_and_backs_up_corrupt_file() {
    let dir = tempfile::tempdir().unwrap();
    let bom_path = dir.path().join("bom.json");
    std::fs::write(&bom_path, "\u{feff}{\"patCount\": 17}").unwrap();
    let loaded = PetPrefs::load_from(&bom_path);
    assert_eq!(loaded.pat_count, 17);

    let corrupt_path = dir.path().join("prefs.json");
    std::fs::write(&corrupt_path, "{ broken json ").unwrap();
    let fallback = PetPrefs::load_from(&corrupt_path);
    assert_eq!(fallback.pat_count, 0);
    assert!(dir.path().join("prefs.json.bad").is_file());
}

#[test]
fn resolve_agy_cli_state_honors_env_override() {
    let key = "FIND_FAMILIAR_AGY_CLI_STATE";
    let prev = std::env::var(key).ok();
    std::env::set_var(key, "/tmp/custom-agy-bridge.json");
    let resolved = resolve_agy_cli_state_file("");
    assert_eq!(resolved, std::path::PathBuf::from("/tmp/custom-agy-bridge.json"));
    if let Some(v) = prev {
        std::env::set_var(key, v);
    } else {
        std::env::remove_var(key);
    }
}

#[test]
fn bridge_handles_null_display_name_pool_order_and_staleness() {
    let now = 1_798_588_800_000_i64;
    let payload = serde_json::json!({
        "updatedAtMs": now - 5_000,
        "conversationId": "conv-a",
        "agentState": "working",
        "model": { "id": "gemini-4-neon", "displayName": null },
        "contextWindow": { "usedPercentage": 45.0 },
        "quota": {
            "3p-5h": { "remaining_fraction": 0.90 },
            "3p-weekly": { "remaining_fraction": 0.85 },
            "gemini-5h": { "remaining_fraction": 0.60 },
            "gemini-weekly": { "remaining_fraction": 0.12 }
        }
    });
    let snap = parse_agy_cli_state_json(&payload, now).unwrap();
    assert_eq!(snap.active_model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(snap.conversation_id.as_deref(), Some("conv-a"));
    // Gemini pool must sort before 3P when Gemini model is active.
    assert_eq!(snap.buckets[0].id, "gemini-5h");
    assert_eq!(snap.buckets[1].id, "gemini-weekly");
    assert_eq!(snap.agent_state, AgentState::Thinking);
    assert_eq!(snap.context_used_pct, Some(45.0));

    // Activity stale (>2m) clears agent_state and context_used_pct even before 15m quota staleness.
    let stale_act = parse_agy_cli_state_json(&payload, now + 3 * 60_000).unwrap();
    assert_eq!(stale_act.agent_state, AgentState::Unknown);
    assert_eq!(stale_act.context_used_pct, None);
    assert!(!stale_act.stale);

    // Full quota stale (>15m) marks snapshot Cached + stale.
    let stale_full = parse_agy_cli_state_json(&payload, now + 20 * 60_000).unwrap();
    assert!(stale_full.stale);
    assert_eq!(stale_full.availability, QuotaAvailability::Cached);
}

#[test]
fn rpc_validates_loopback_and_treats_missing_fraction_with_future_reset_as_zero() {
    assert!(validate_loopback_base_url("127.0.0.1:42100").is_ok());
    assert!(validate_loopback_base_url("http://localhost:8080").is_ok());
    assert!(validate_loopback_base_url("http://[::1]:8080").is_ok());
    assert!(validate_loopback_base_url("http://example.com:8080").is_err());
    assert!(validate_loopback_base_url("http://192.168.1.5:8080").is_err());

    let now = 1_798_588_800_000_i64;
    let payload = serde_json::json!({
        "userStatus": {
            "cascadeModelConfigData": {
                "clientModelConfigs": [
                    {
                        "label": "Gemini Exhausted",
                        "quotaInfo": { "resetTime": "2026-12-30T05:00:00Z" }
                    },
                    {
                        "label": "Gemini Sibling",
                        "quotaInfo": { "remainingFraction": 0.5, "resetTime": "2026-12-30T05:00:00Z" }
                    }
                ]
            }
        }
    });
    let snap = parse_agy_rpc_quota_response(&payload, now).unwrap();
    assert_eq!(snap.buckets.len(), 1);
    assert_eq!(snap.buckets[0].remaining_pct, Some(0.0));
    assert_eq!(snap.buckets[0].status, QuotaStatus::Critical);
}

#[test]
fn cursor_fallback_limit_ignores_server_remaining_cents() {
    let dir = tempfile::tempdir().unwrap();
    let now = 1_798_588_800_000_i64;
    std::fs::write(
        dir.path().join("usage.json"),
        serde_json::json!({
            "version": 1,
            "summary": { "usedCents": 1000, "limitCents": 0, "remainingCents": 0, "fetchedAt": now },
            "events": [],
            "daily": {}
        })
        .to_string(),
    )
    .unwrap();

    let mut prefs = PetPrefs {
        cursor_fallback_usd_limit: 50.0,
        ..Default::default()
    };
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
    assert_eq!(snap.buckets.len(), 1);
    assert!((snap.buckets[0].remaining_value.unwrap() - 40.0).abs() < 1e-6);
    assert!((snap.buckets[0].remaining_pct.unwrap() - 80.0).abs() < 1e-6);
}

#[test]
fn custom_quota_marks_stale_and_kills_hanging_command_on_timeout() {
    let now = 1_798_588_800_000_i64;
    let stale_json = serde_json::json!({
        "providerId": "custom",
        "providerLabel": "Custom",
        "planLabel": "Pro",
        "fetchedAtMs": now - 30 * 60_000,
        "stale": false,
        "availability": "live",
        "buckets": [{
            "id": "b1", "label": "5h", "remainingPct": 50.0, "usedPct": 50.0,
            "unit": "percent", "usedValue": null, "limitValue": null, "remainingValue": null,
            "windowMinutes": 300, "resetAtMs": null, "resetText": null, "status": "ok", "group": null
        }],
        "creditsLabel": null, "activeModel": null, "agentState": "thinking",
        "contextUsedPct": 55.0, "errorMessage": null
    })
    .to_string();
    let snap = parse_custom_json(&stale_json, now).unwrap();
    assert!(snap.stale);
    assert_eq!(snap.availability, QuotaAvailability::Cached);
    assert_eq!(snap.agent_state, AgentState::Unknown);
    assert_eq!(snap.context_used_pct, None);

    let hang_cmd = if cfg!(target_os = "windows") {
        "ping -n 6 127.0.0.1 >nul"
    } else {
        "sleep 5"
    };
    let res = run_command_with_timeout(hang_cmd, Duration::from_millis(200), 1024);
    assert!(res.is_err());
    assert!(res.unwrap_err().contains("timed out"));
}

#[test]
fn state_machine_holds_implicit_turn_across_pause_guards_session_switch_and_skips_expired_reset() {
    let states = PackStates::default();
    let mut sm = PetStateMachine::default();

    let make_snap = |sid: &str, thinking: bool, tokens: u64, reset_at_ms: Option<i64>, stale: bool| {
        TelemetrySnapshot {
            ok: true,
            ts_ms: 1_000_000,
            idle_minutes: 0,
            has_sessions: true,
            session: Some(ActiveSessionInfo {
                id: sid.to_string(),
                source: "antigravity".to_string(),
                title: "T".to_string(),
                project: "P".to_string(),
                model: "gemini-neon".to_string(),
                rounds: 1,
                is_thinking: thinking,
                total_tokens: tokens,
                input_tokens: tokens,
                cached_tokens: 0,
                output_tokens: 0,
                ctx_used: 1000,
                ctx_max: 200_000,
                ctx_pct: 5.0,
                cache_hit_pct: 0.0,
                last_active_ms: 1_000_000,
            }),
            quota: QuotaSnapshot {
                provider_id: "agy_cli_bridge".to_string(),
                provider_label: "Bridge".to_string(),
                plan_label: "Pro".to_string(),
                fetched_at_ms: 1_000_000,
                stale,
                availability: if stale { QuotaAvailability::Cached } else { QuotaAvailability::Live },
                buckets: vec![
                    QuotaBucket {
                        id: "weekly".to_string(),
                        label: "Weekly".to_string(),
                        remaining_pct: Some(10.0),
                        used_pct: Some(90.0),
                        unit: QuotaUnit::Percent,
                        used_value: None,
                        limit_value: None,
                        remaining_value: None,
                        window_minutes: Some(10_080),
                        reset_at_ms,
                        reset_text: None,
                        status: QuotaStatus::Critical,
                        group: None,
                    },
                    QuotaBucket {
                        id: "5h".to_string(),
                        label: "5h".to_string(),
                        remaining_pct: Some(75.0),
                        used_pct: Some(25.0),
                        unit: QuotaUnit::Percent,
                        used_value: None,
                        limit_value: None,
                        remaining_value: None,
                        window_minutes: Some(300),
                        reset_at_ms: Some(2_000_000),
                        reset_text: None,
                        status: QuotaStatus::Ok,
                        group: None,
                    },
                ],
                credits_label: None,
                active_model: Some("gemini-neon".to_string()),
                agent_state: AgentState::Unknown,
                context_used_pct: None,
                conversation_id: None,
                error_message: None,
            },
            today: DailyRow::default(),
            recent_sessions: Vec::new(),
            available_providers: Vec::new(),
            source_health: Vec::new(),
            available_sources: vec!["antigravity".to_string()],
            demo_mode: false,
        }
    };

    // Expired reset_at_ms (<= now) must not trigger critical alert/mood.
    let expired = make_snap("s1", false, 1000, Some(900_000), false);
    let v_exp = sm.evaluate(1_000_000, Some(&expired), &states, true, true);
    assert_eq!(v_exp.alert_level, None);
    assert_eq!(v_exp.mood, PetMood::Idle);

    // Dialogue placeholders {quota_5h} and {quota_week} pick by window_minutes, not index.
    let prefs = PetPrefs::default();
    let line = interpolate_dialogue("5h={quota_5h} wk={quota_week}", Some(&expired), &prefs);
    assert_eq!(line, "5h=75.0 wk=10.0");

    // Implicit thinking (no CLI bridge): a 20s pause does NOT fire turn_end or reset baseline.
    let t0 = make_snap("s1", true, 1_000, Some(2_000_000), false);
    sm.evaluate(1_000_000, Some(&t0), &states, true, true);

    let pause = make_snap("s1", false, 2_500, Some(2_000_000), false);
    let v_pause = sm.evaluate(1_020_000, Some(&pause), &states, true, true);
    assert!(v_pause.turn_end_event.is_none());

    // Thinking resumes and reaches 91_500 tokens, then stays quiet >= 135s -> full 90_500 delta!
    let t1 = make_snap("s1", true, 91_500, Some(2_000_000), false);
    sm.evaluate(1_025_000, Some(&t1), &states, true, true);
    let q0 = make_snap("s1", false, 91_500, Some(2_000_000), false);
    assert!(sm.evaluate(1_030_000, Some(&q0), &states, true, true).turn_end_event.is_none());
    // Still inside the 135s quiet grace window at +90s -> must NOT prematurely end turn.
    assert!(sm.evaluate(1_120_000, Some(&q0), &states, true, true).turn_end_event.is_none());
    let done = sm.evaluate(1_170_000, Some(&q0), &states, true, true);
    let ev = done.turn_end_event.expect("turn end should fire after grace period");
    assert_eq!(ev.delta_tokens, 90_500);

    // Session switch as thinking ends must NOT subtract s1 baseline from s2 total.
    let s1_think = make_snap("s1", true, 1_000, Some(2_000_000), false);
    sm.evaluate(1_300_000, Some(&s1_think), &states, true, true);
    let s2_idle = make_snap("s2", false, 5_000_000, Some(2_000_000), false);
    assert!(sm.evaluate(1_310_000, Some(&s2_idle), &states, true, true).turn_end_event.is_none());
    let switched = sm.evaluate(1_455_000, Some(&s2_idle), &states, true, true);
    assert!(switched.turn_end_event.is_none());
}

#[test]
fn v1_prefs_migrate_once_to_v2_and_preserve_user_data_and_v2_choices() {
    let dir = tempfile::tempdir().unwrap();
    let v1_path = dir.path().join("prefs.json");
    std::fs::write(
        &v1_path,
        serde_json::json!({
            "prefsVersion": 1,
            "sourceFilter": "antigravity",
            "snapToCorners": true,
            "patCount": 77,
            "customDialogues": ["Hi dragon"],
            "customFrames": { "idle": "/opt/idle.png" }
        })
        .to_string(),
    )
    .unwrap();

    let migrated = PetPrefs::load_from(&v1_path);
    assert_eq!(migrated.prefs_version, 2);
    assert_eq!(migrated.source_filter, "all");
    assert!(!migrated.snap_to_corners);
    assert_eq!(migrated.pat_count, 77);
    assert_eq!(migrated.custom_dialogues, vec!["Hi dragon"]);
    assert_eq!(migrated.custom_frames.get("idle").map(String::as_str), Some("/opt/idle.png"));
    assert!(migrated.custom_frames.contains_key("drag"));

    // Explicit choices saved at prefsVersion 2 must NOT be overridden on reload.
    let mut explicit = migrated;
    explicit.source_filter = "antigravity".to_string();
    explicit.snap_to_corners = true;
    explicit.save_to(&v1_path).unwrap();
    let reloaded = PetPrefs::load_from(&v1_path);
    assert_eq!(reloaded.prefs_version, 2);
    assert_eq!(reloaded.source_filter, "antigravity");
    assert!(reloaded.snap_to_corners);
}

#[test]
fn stale_non_expired_usd_quota_still_alerts_with_used_pct_pill() {
    let states = PackStates::default();
    let mut sm = PetStateMachine::default();
    let now = 2_000_000;
    let snap = TelemetrySnapshot {
        ok: true,
        ts_ms: now,
        idle_minutes: 0,
        has_sessions: false,
        session: None,
        quota: QuotaSnapshot {
            provider_id: "cursor_monitor_json".to_string(),
            provider_label: "Cursor Monitor".to_string(),
            plan_label: "Cursor".to_string(),
            fetched_at_ms: now - 30 * 60_000,
            stale: true,
            availability: QuotaAvailability::Cached,
            buckets: vec![QuotaBucket {
                id: "cursor-cycle-spend".to_string(),
                label: "Cursor".to_string(),
                remaining_pct: Some(16.0),
                used_pct: Some(84.0),
                unit: QuotaUnit::Usd,
                used_value: Some(420.0),
                limit_value: Some(500.0),
                remaining_value: Some(80.0),
                window_minutes: Some(43_200),
                reset_at_ms: Some(now + 3_600_000),
                reset_text: Some("1h 0m".to_string()),
                status: QuotaStatus::Warning,
                group: Some("Cursor".to_string()),
            }],
            credits_label: None,
            active_model: None,
            agent_state: AgentState::Unknown,
            context_used_pct: None,
            conversation_id: None,
            error_message: None,
        },
        today: DailyRow::default(),
        recent_sessions: Vec::new(),
        available_providers: Vec::new(),
        source_health: Vec::new(),
        available_sources: Vec::new(),
        demo_mode: false,
    };

    let visual = sm.evaluate(now, Some(&snap), &states, true, true);
    assert_eq!(visual.mood, PetMood::Warn);
    assert_eq!(visual.alert_level.as_deref(), Some("warning"));
    assert_eq!(visual.alert_badge.as_deref(), Some("16%"));
}

#[test]
fn resuming_five_million_token_agy_session_reports_true_turn_delta() {
    let dir = tempfile::tempdir().unwrap();
    let dock_dir = dir.path().join("dock");
    let agy_dir = dir.path().join("agy");
    std::fs::create_dir_all(&dock_dir).unwrap();
    let log_dir = agy_dir.join("brain/conv-5m/.system_generated/logs");
    std::fs::create_dir_all(&log_dir).unwrap();

    let now = chrono::Utc::now().timestamp_millis();
    let old_ts = now - 3_600_000;
    let newer_other_ts = now - 60_000;
    let db_path = dock_dir.join("usage.db");
    {
        let conn = init_dock_db(&db_path);
        // conv-5m has 5,000,000 historical tokens; conv-other was more recent so conv-5m is NOT sessions_list[0].
        conn.execute_batch(&format!(
            "INSERT INTO records VALUES
                ('antigravity:conv-5m:0', 'antigravity', '2026-12-30', 'gemini-neon', NULL, 'conv-5m', 'Big Thread', 'p', {old_ts}, 1, 1000000, 3900000, 0, 0, 100000, NULL),
                ('antigravity:conv-other:0', 'antigravity', '2026-12-30', 'gemini-neon', NULL, 'conv-other', 'Other Thread', 'p', {newer_other_ts}, 1, 500, 0, 0, 0, 100, NULL);"
        ))
        .unwrap();
    }

    // User resumes conv-5m: transcript gets touched before the new token step is written.
    let transcript = log_dir.join("transcript.jsonl");
    std::fs::write(&transcript, "{\"event\":\"user_prompt\"}\n").unwrap();

    let mut prefs = PetPrefs {
        timezone: "UTC".to_string(),
        ..Default::default()
    };
    prefs.paths.usage_dock_home = dock_dir.to_string_lossy().to_string();
    prefs.paths.antigravity_home = agy_dir.to_string_lossy().to_string();
    prefs.enabled_usage_sources.cursor_monitor_json = false;
    prefs.enabled_usage_sources.legacy_usage_json = false;

    let mut engine = UsageEngine::default();
    let agg_start = engine.collect(&prefs, now + 100);
    let active = agg_start.active_session.expect("resumed session should be active");
    assert_eq!(active.id, "conv-5m");
    assert!(active.is_thinking);
    assert_eq!(
        active.total_tokens, 5_000_000,
        "promoted session must keep its 5M token baseline instead of resetting to 0"
    );

    // State machine records baseline 5,000,000 while thinking.
    let states = PackStates::default();
    let mut sm = PetStateMachine::default();
    let make_tele = |sess: ActiveSessionInfo, ts_ms: i64| TelemetrySnapshot {
        ok: true,
        ts_ms,
        idle_minutes: 0,
        has_sessions: true,
        session: Some(sess),
        quota: QuotaSnapshot::unavailable("auto", "Auto", "none", ts_ms),
        today: DailyRow::default(),
        recent_sessions: Vec::new(),
        available_providers: Vec::new(),
        source_health: Vec::new(),
        available_sources: vec!["antigravity".to_string()],
        demo_mode: false,
    };
    sm.evaluate(now + 100, Some(&make_tele(active, now + 100)), &states, true, true);

    // New 800-token reply lands in transcript.jsonl.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(
        &transcript,
        "{\"event\":\"user_prompt\"}\n{\"step_index\":1,\"created_at\":\"2026-12-30T03:00:00Z\",\"model\":\"gemini-neon\",\"input_tokens\":500,\"cache_read_tokens\":200,\"output_tokens\":100}\n",
    )
    .unwrap();
    let agg_reply = engine.collect(&prefs, now + 500);
    let active_reply = agg_reply.active_session.unwrap();
    assert_eq!(active_reply.total_tokens, 5_000_800);

    // After thinking stops + grace window elapses, reported delta must be 800 (not 5,000,800!).
    let mut idle_sess = active_reply;
    idle_sess.is_thinking = false;
    sm.evaluate(now + 60_000, Some(&make_tele(idle_sess.clone(), now + 60_000)), &states, true, true);
    let finished = sm.evaluate(now + 200_000, Some(&make_tele(idle_sess, now + 200_000)), &states, true, true);
    let ev = finished.turn_end_event.expect("turn end should fire");
    assert_eq!(ev.delta_tokens, 800);
}

#[test]
fn agy_local_handles_invalid_utf8_replaced_file_zero_wal_and_new_conv_thinking() {
    let dir = tempfile::tempdir().unwrap();
    let agy_dir = dir.path().join("agy");
    let log_dir = agy_dir.join("brain/conv-utf8/.system_generated/logs");
    std::fs::create_dir_all(&log_dir).unwrap();
    let transcript = log_dir.join("transcript.jsonl");

    // Line 1 has invalid UTF-8 bytes; Line 2 is a valid token step.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"{\"bad\": \"\xff\xfe\"}\n");
    bytes.extend_from_slice(
        b"{\"step_index\":0,\"created_at\":\"2026-12-30T00:00:00Z\",\"model\":\"gemini-neon\",\"input_tokens\":400,\"cache_read_tokens\":100,\"output_tokens\":50}\n",
    );
    std::fs::write(&transcript, &bytes).unwrap();

    let now = chrono::Utc::now().timestamp_millis();
    let mut reader = LocalAgyReader::default();
    let out1 = reader.read(&agy_dir, true, now);
    assert_eq!(out1.records.len(), 1);
    assert_eq!(out1.records[0].tokens.total(), 550);

    // Replace transcript with a longer completely different file -> cursor must reset and parse new step!
    let mut replaced = String::new();
    replaced.push_str(&format!("{{\"pad\":\"{}\"}}\n", "x".repeat(400)));
    replaced.push_str(
        "{\"step_index\":1,\"created_at\":\"2026-12-30T00:05:00Z\",\"model\":\"gemini-neon\",\"input_tokens\":900,\"cache_read_tokens\":0,\"output_tokens\":100}\n",
    );
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&transcript, replaced).unwrap();
    let out2 = reader.read(&agy_dir, true, now + 50);
    assert_eq!(out2.records.len(), 1);
    assert_eq!(out2.records[0].id, "antigravity:conv-utf8:1");

    // Brand-new conversation writing a transcript with zero token steps yet still marks Thinking.
    let new_log_dir = agy_dir.join("brain/conv-brand-new/.system_generated/logs");
    std::fs::create_dir_all(&new_log_dir).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(new_log_dir.join("transcript.jsonl"), "{\"event\":\"start\"}\n").unwrap();

    let mut prefs = PetPrefs {
        timezone: "UTC".to_string(),
        ..Default::default()
    };
    prefs.paths.antigravity_home = agy_dir.to_string_lossy().to_string();
    prefs.enabled_usage_sources.usage_dock_sqlite = false;
    prefs.enabled_usage_sources.cursor_monitor_json = false;
    prefs.enabled_usage_sources.legacy_usage_json = false;

    let mut engine = UsageEngine::default();
    let agg = engine.collect(&prefs, chrono::Utc::now().timestamp_millis());
    let active = agg.active_session.expect("brand-new conversation should be active");
    assert_eq!(active.id, "conv-brand-new");
    assert!(active.is_thinking);
}

#[test]
fn cursor_matcher_dedups_unknown_model_rename_preserves_cents_and_drops_overlapping_daily() {
    let dir = tempfile::tempdir().unwrap();
    let dock_dir = dir.path().join("dock");
    let cursor_dir = dir.path().join("cursor");
    std::fs::create_dir_all(&dock_dir).unwrap();
    std::fs::create_dir_all(&cursor_dir).unwrap();

    let ts = 1_798_588_800_000_i64; // 2026-12-30
    let db_path = dock_dir.join("usage.db");
    {
        let conn = init_dock_db(&db_path);
        // Dock imported event before unknown-model rename (different hash ID) + meta.legacy uncovered day.
        conn.execute_batch(&format!(
            "INSERT INTO records VALUES
                ('cursor:{ts}:0000000000', 'cursor', '2026-12-30', 'unknown-model', NULL, 'cur-sess', NULL, NULL, {ts}, 1, 1000, 3000, 200, 0, 400, NULL);
             INSERT INTO meta VALUES ('legacy', '{{\"before\":1798502400000,\"days\":{{\"2026-12-20\":{{\"claude\":{{\"claude-sonnet\":{{\"requests\":2,\"input\":500,\"cacheRead\":1000,\"cacheWrite\":0,\"cacheWrite1h\":0,\"output\":200}}}}}}}}}}');"
        ))
        .unwrap();
    }

    // Monitor has the renamed model with billed_cents = 42.5 AND a folded daily bucket on 2026-12-29 (adjacent to dock event on 2026-12-30).
    std::fs::write(
        cursor_dir.join("usage.json"),
        serde_json::json!({
            "version": 1,
            "summary": { "usedCents": 42.5, "limitCents": 5000, "remainingCents": 4957.5, "fetchedAt": ts },
            "events": [
                [ts, "claude-4.5-sonnet", 1000, 400, 3000, 200, 42.5, 50.0, "cur-sess"]
            ],
            "daily": {
                "2026-12-29": {
                    "claude-4.5-sonnet": { "requests": 1, "input": 9999, "output": 9999, "cacheRead": 0, "cacheWrite": 0, "chargedCents": 99.0 }
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let mut prefs = PetPrefs {
        timezone: "UTC".to_string(),
        ..Default::default()
    };
    prefs.paths.usage_dock_home = dock_dir.to_string_lossy().to_string();
    prefs.paths.cursor_monitor_home = cursor_dir.to_string_lossy().to_string();
    prefs.enabled_usage_sources.agy_local_live = false;
    prefs.enabled_usage_sources.legacy_usage_json = false;

    let mut engine = UsageEngine::default();
    let agg = engine.collect(&prefs, ts + 1000);

    // Exactly 1 cursor event (not 2!) + 1 meta.legacy record from 2026-12-20 = 2 total records.
    assert_eq!(agg.record_count, 2);
    assert_eq!(agg.today.total, 4600);
    assert!((agg.today.billed_cents - 42.5).abs() < 1e-6);
    assert_eq!(agg.month_total_tokens, 4600 + 1700);
    assert!((agg.month_billed_cents - 42.5).abs() < 1e-6);
}

#[test]
fn dock_reader_extracts_antigravity_metadata_at_and_short_circuits_on_records_rev() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("usage.db");
    let ts = 1_798_588_800_000_i64;
    {
        let conn = init_dock_db(&db_path);
        conn.execute_batch(&format!(
            "INSERT INTO records VALUES
                ('antigravity:c1:0', 'antigravity', '2026-12-30', 'gemini-neon', NULL, 'c1', 'Old Title', 'old-proj', {ts}, 1, 100, 0, 0, 0, 50, '{{\"antigravityMetadataAt\":1000}}'),
                ('antigravity:c1:1', 'antigravity', '2026-12-30', 'gemini-neon', NULL, 'c1', 'Renamed Title', 'new-proj', {}, 1, 100, 0, 0, 0, 50, '{{\"antigravityMetadataAt\":5000}}');",
            ts + 1000
        ))
        .unwrap();
    }

    let mut reader = UsageDockReader::default();
    let (recs1, h1, rev1) = reader.read_cached(&db_path, true);
    assert_eq!(h1.status, "ready");
    assert_eq!(recs1.len(), 2);

    // Touch a non-records meta key without bumping records_rev -> rev must NOT change!
    std::thread::sleep(Duration::from_millis(20));
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("INSERT OR REPLACE INTO meta VALUES ('last_writer', '\"x\"')", [])
            .unwrap();
    }
    let (_, _, rev2) = reader.read_cached(&db_path, true);
    assert_eq!(rev1, rev2, "unchanged records_rev + epoch should short-circuit");

    // Verify deterministic metadata_at_ms picks 'Renamed Title' in UsageEngine.
    let mut prefs = PetPrefs {
        timezone: "UTC".to_string(),
        ..Default::default()
    };
    prefs.paths.usage_dock_home = dir.path().to_string_lossy().to_string();
    prefs.enabled_usage_sources.agy_local_live = false;
    prefs.enabled_usage_sources.cursor_monitor_json = false;
    prefs.enabled_usage_sources.legacy_usage_json = false;
    let mut engine = UsageEngine::default();
    let agg = engine.collect(&prefs, ts + 2000);
    let sess = agg.active_session.unwrap();
    assert_eq!(sess.title, "Renamed Title");
    assert_eq!(sess.project, "new-proj");
}

#[test]
fn legacy_consume_preserves_excess_and_cache_key_detects_in_place_json_edits() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("legacy.json");
    let ts = 1_798_588_800_000_i64;
    std::fs::write(
        &legacy_path,
        serde_json::json!({
            "version": 1,
            "days": {
                "2026-12-30": {
                    "claude": {
                        "claude-sonnet": { "requests": 1, "input": 1000, "cacheRead": 0, "cacheWrite": 0, "cacheWrite1h": 0, "output": 500 }
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let mut prefs = PetPrefs {
        timezone: "UTC".to_string(),
        ..Default::default()
    };
    prefs.paths.legacy_json_path = legacy_path.to_string_lossy().to_string();
    prefs.enabled_usage_sources.usage_dock_sqlite = false;
    prefs.enabled_usage_sources.agy_local_live = false;
    prefs.enabled_usage_sources.cursor_monitor_json = false;

    let mut engine = UsageEngine::default();
    let agg1 = engine.collect(&prefs, ts);
    assert_eq!(agg1.today.total, 1500);

    // In-place bucket update (same record count = 1, higher token count) must invalidate CacheKey!
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(
        &legacy_path,
        serde_json::json!({
            "version": 1,
            "days": {
                "2026-12-30": {
                    "claude": {
                        "claude-sonnet": { "requests": 2, "input": 4000, "cacheRead": 0, "cacheWrite": 0, "cacheWrite1h": 0, "output": 1000 }
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let agg2 = engine.collect(&prefs, ts + 50);
    assert_eq!(agg2.today.total, 5000);
}

#[test]
fn demo_mode_reaches_sleep_mood_and_extract_model_rejects_prompt_noise() {
    let mut hub = TelemetryHub::new(true);
    let prefs = PetPrefs::default();
    let mut saw_sleep = false;
    for tick in 0..30 {
        let snap = hub.refresh(&prefs, 1_798_588_800_000 + tick * 2_000);
        if snap.idle_minutes >= 15 {
            saw_sleep = true;
            break;
        }
    }
    assert!(saw_sleep, "demo mode should periodically enter sleep mood");

    let noisy = r#"{"text":"Switch from A to B in prose, not settings.\n<USER_SETTINGS_CHANGE>No model change here</USER_SETTINGS_CHANGE>"}"#;
    assert_eq!(extract_model_selection(noisy), None);
}

#[test]
fn legacy_prefs_missing_prefs_version_still_migrates_to_v2() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("prefs.json");
    // Legacy v1 prefs file without any prefsVersion field must still trigger v1 -> v2 migration.
    std::fs::write(
        &legacy_path,
        serde_json::json!({
            "sourceFilter": "antigravity",
            "snapToCorners": true,
            "patCount": 12
        })
        .to_string(),
    )
    .unwrap();

    let migrated = PetPrefs::load_from(&legacy_path);
    assert_eq!(migrated.prefs_version, 2);
    assert_eq!(migrated.source_filter, "all");
    assert!(!migrated.snap_to_corners);
    assert!(migrated.hide_from_dock);
    assert_eq!(migrated.pat_count, 12);
}

#[test]
fn dragon_default_drag_expression_is_excluded_from_poke_pool() {
    let def = PackStates::default();
    let drag_idx = def.drag.expect("default states must define drag expression");
    assert!(!def.poke_pool.contains(&drag_idx));

    let pack_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/packs/dragon-default");
    let pack = load_pack_from_dir(&pack_dir).unwrap();
    let pack_drag = pack.states.drag.expect("dragon-default must define drag");
    assert_eq!(pack_drag, 11);
    assert!(
        !pack.states.poke_pool.contains(&pack_drag),
        "drag expression must never appear in pokePool"
    );
}

#[test]
fn compact_custom_quota_json_parses_and_derives_stale_from_mtime() {
    let now = 1_798_601_231_142_i64;
    let raw = serde_json::json!({
        "schemaVersion": 1,
        "label": "Monthly Budget",
        "planLabel": "AI Spend",
        "usedUsd": 420.5,
        "limitUsd": 700.0,
        "resetAtMs": now + 2 * 86_400_000
    })
    .to_string();

    // Fresh mtime -> Live snapshot with auto-computed remaining/used/pct/status/countdown.
    let live = parse_custom_json_with_mtime(&raw, now, Some(now - 5_000)).unwrap();
    assert_eq!(live.availability, QuotaAvailability::Live);
    assert!(!live.stale);
    assert_eq!(live.plan_label, "AI Spend");
    assert_eq!(live.buckets.len(), 1);
    let b = &live.buckets[0];
    assert_eq!(b.label, "Monthly Budget");
    assert_eq!(b.unit, QuotaUnit::Usd);
    assert!((b.used_value.unwrap() - 420.5).abs() < 1e-6);
    assert!((b.limit_value.unwrap() - 700.0).abs() < 1e-6);
    assert!((b.remaining_value.unwrap() - 279.5).abs() < 1e-6);
    assert!((b.remaining_pct.unwrap() - (279.5 / 700.0 * 100.0)).abs() < 1e-4);
    assert_eq!(b.status, QuotaStatus::Warning);
    assert!(b.reset_text.is_some());

    // Old file mtime (>15m) without fetchedAtMs marks snapshot stale/Cached.
    let stale = parse_custom_json_with_mtime(&raw, now, Some(now - 30 * 60_000)).unwrap();
    assert!(stale.stale);
    assert_eq!(stale.availability, QuotaAvailability::Cached);
}

#[test]
fn auto_quota_router_merges_multiple_active_providers_side_by_side() {
    let dir = tempfile::tempdir().unwrap();
    let now = 1_798_601_231_142_i64;

    let cursor_file = dir.path().join("cursor.json");
    std::fs::write(
        &cursor_file,
        serde_json::json!({
            "version": 1,
            "cycle": { "start": now - 86_400_000, "end": now + 3 * 86_400_000 },
            "summary": { "usedCents": 30000, "limitCents": 50000, "remainingCents": 20000, "fetchedAt": now - 5_000 },
            "events": [],
            "daily": {}
        })
        .to_string(),
    )
    .unwrap();

    let custom_file = dir.path().join("quota.json");
    std::fs::write(
        &custom_file,
        serde_json::json!({
            "schemaVersion": 1,
            "label": "Monthly Budget",
            "planLabel": "AI Spend",
            "usedUsd": 616.0,
            "limitUsd": 700.0,
            "fetchedAtMs": now - 2_000,
            "resetAtMs": now + 5 * 86_400_000
        })
        .to_string(),
    )
    .unwrap();

    // Start with a legacy quota_priority missing "custom_command" to verify normalize() auto-adds it.
    let mut prefs = PetPrefs {
        quota_provider_mode: "auto".to_string(),
        quota_priority: vec![
            "cursor_monitor_json".to_string(),
            "usage_dock_budget".to_string(),
        ],
        ..Default::default()
    };
    prefs.paths.cursor_monitor_home = cursor_file.to_string_lossy().to_string();
    prefs.paths.custom_quota_json_path = custom_file.to_string_lossy().to_string();
    prefs.normalize();
    assert!(prefs.quota_priority.iter().any(|p| p == "custom_command"));

    let ctx = QuotaContext {
        prefs: &prefs,
        now_ms: now,
        month_total_tokens: 0,
        month_billed_cents: 0.0,
        active_model: None,
    };
    let mut router = QuotaRouter::new_default();
    let merged = router.fetch(&ctx);
    assert_eq!(merged.provider_id, "auto");
    assert_eq!(merged.availability, QuotaAvailability::Live);
    assert_eq!(merged.plan_label, "Cursor + AI Spend");
    assert_eq!(merged.buckets.len(), 2);
    assert_eq!(merged.buckets[0].label, "Cursor");
    assert_eq!(merged.buckets[1].label, "Monthly Budget");

    // Lowest remaining across merged buckets is 12% (84/700) -> Critical USD pill!
    let mut sm = PetStateMachine::default();
    let states = PackStates::default();
    let tele = TelemetrySnapshot {
        ok: true,
        ts_ms: now,
        idle_minutes: 0,
        has_sessions: false,
        session: None,
        quota: merged,
        today: DailyRow::default(),
        recent_sessions: Vec::new(),
        available_providers: Vec::new(),
        source_health: Vec::new(),
        available_sources: Vec::new(),
        demo_mode: false,
    };
    let visual = sm.evaluate(now, Some(&tele), &states, true, true);
    assert_eq!(visual.alert_level.as_deref(), Some("critical"));
    assert_eq!(visual.alert_is_usd, Some(true));
    assert!((visual.alert_remaining_pct.unwrap() - 12.0).abs() < 1e-4);
}

#[test]
fn compact_usd_quota_accepts_snake_case_pct_aliases_and_clamps_bounds() {
    let now = 1_798_601_231_142_i64;
    let raw = serde_json::json!({
        "label": "AI Gateway",
        "used_usd": 720.0,
        "limit_usd": 700.0,
        "used_pct": 140.0,
        "remaining_pct": -12.5
    })
    .to_string();

    let snap = parse_custom_json_with_mtime(&raw, now, Some(now - 1_000)).unwrap();
    assert_eq!(snap.buckets.len(), 1);
    let b = &snap.buckets[0];
    assert_eq!(b.used_pct, Some(100.0));
    assert_eq!(b.remaining_pct, Some(0.0));
    assert_eq!(b.status, QuotaStatus::Critical);
}
