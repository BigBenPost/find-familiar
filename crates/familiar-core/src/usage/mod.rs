pub mod agy_local;
pub mod cursor_monitor;
pub mod legacy_json;
pub mod usage_dock;

use crate::config::{
    resolve_antigravity_home, resolve_cursor_monitor_file, resolve_legacy_json_file,
    resolve_usage_dock_db, PetPrefs,
};
use crate::models::{
    ActiveSessionInfo, DailyRow, DailySummary, DailyTokensReport, SourceHealth, TokenCounts,
    UsageRecord,
};
use crate::usage::agy_local::AntigravityMeta;
use crate::usage::usage_dock::{consume_legacy_models, TokenCountsWithReq};
use chrono::{Duration, FixedOffset, Local, NaiveDate, TimeZone, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const DEFAULT_CTX_MAX: u64 = 200_000;
const CURSOR_DAILY_PREFIX: &str = "cursor:daily:";

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheKey {
    source_filter: String,
    timezone: String,
    today_key: String,
    dock_rev: u64,
    agy_rev: u64,
    cursor_rev: u64,
    legacy_rev: u64,
    custom_rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BaseKey {
    dock_rev: u64,
    cursor_rev: u64,
    legacy_rev: u64,
    custom_rev: u64,
}

#[derive(Debug, Default)]
pub struct UsageEngine {
    usage_dock: usage_dock::UsageDockReader,
    agy_local: agy_local::LocalAgyReader,
    cursor_json: cursor_monitor::CursorMonitorUsageReader,
    legacy_json: legacy_json::LegacyJsonUsageReader,
    custom_json: legacy_json::LegacyJsonUsageReader,
    cached_base_key: Option<BaseKey>,
    cached_base_records: Vec<UsageRecord>,
    cached_base_index: HashMap<String, usize>,
    cached_key: Option<CacheKey>,
    cached_merged: Vec<UsageRecord>,
    cached_sessions: Vec<ActiveSessionInfo>,
    cached_agg: Option<UsageAggregation>,
    cached_last_active_ms: i64,
}

#[derive(Debug, Clone)]
pub struct UsageAggregation {
    pub record_count: usize,
    pub source_health: Vec<SourceHealth>,
    pub available_sources: Vec<String>,
    pub today: DailyRow,
    pub month_total_tokens: u64,
    pub month_billed_cents: f64,
    pub active_session: Option<ActiveSessionInfo>,
    pub recent_sessions: Vec<ActiveSessionInfo>,
    pub idle_minutes: u32,
}

fn day_for_record(rec: &UsageRecord, timezone: &str) -> String {
    if let Some(ts_ms) = rec.ts_ms {
        match timezone {
            "UTC" => {
                if let Some(dt) = Utc.timestamp_millis_opt(ts_ms).single() {
                    return dt.format("%Y-%m-%d").to_string();
                }
            }
            "SGT" => {
                if let Some(tz) = FixedOffset::east_opt(8 * 3600) {
                    if let Some(dt) = tz.timestamp_millis_opt(ts_ms).single() {
                        return dt.format("%Y-%m-%d").to_string();
                    }
                }
            }
            _ => {
                if let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() {
                    return dt.format("%Y-%m-%d").to_string();
                }
            }
        }
    }
    rec.day_utc.clone()
}

pub fn today_date_string(now_ms: i64, timezone: &str) -> NaiveDate {
    match timezone {
        "UTC" => Utc
            .timestamp_millis_opt(now_ms)
            .single()
            .map(|dt| dt.date_naive())
            .unwrap_or_else(|| Utc::now().date_naive()),
        "SGT" => FixedOffset::east_opt(8 * 3600)
            .and_then(|tz| tz.timestamp_millis_opt(now_ms).single())
            .map(|dt| dt.date_naive())
            .unwrap_or_else(|| Utc::now().date_naive()),
        _ => Local
            .timestamp_millis_opt(now_ms)
            .single()
            .map(|dt| dt.date_naive())
            .unwrap_or_else(|| Local::now().date_naive()),
    }
}

fn shift_day(day: &str, delta_days: i64) -> Option<String> {
    let d = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    Some((d + Duration::days(delta_days)).format("%Y-%m-%d").to_string())
}

fn estimate_ctx_max(model: &str) -> u64 {
    let lower = model.to_ascii_lowercase();
    if lower.contains("gemini") {
        1_000_000
    } else if lower.contains("gpt-5") || lower.contains("gpt-6") || lower.contains("o3") {
        400_000
    } else {
        DEFAULT_CTX_MAX
    }
}

fn is_cursor_daily_id(id: &str) -> bool {
    id.starts_with(CURSOR_DAILY_PREFIX)
}

fn cursor_token_key(rec: &UsageRecord) -> (Option<i64>, u64, u64, u64, u64, u64) {
    (
        rec.ts_ms,
        rec.tokens.input,
        rec.tokens.output,
        rec.tokens.cache_read,
        rec.tokens.cache_write,
        rec.tokens.cache_write_1h,
    )
}

type CursorExactKey = (String, Option<i64>, u64, u64, u64, u64, u64);
type CursorRenameKey = (Option<i64>, u64, u64, u64, u64, u64, String);

/// Merges Cursor monitor records onto dock records one-to-one using agent-usage-dock's
/// `CursorMatcher` rules: exact `(ts, model, tokens)` first, then `(ts, tokens, session)`
/// for `unknown-model` renames, copying `billed_cents` onto matched dock records.
fn merge_cursor_records(base: &mut Vec<UsageRecord>, index: &mut HashMap<String, usize>, cursor_records: &[UsageRecord]) {
    let mut exact_groups: HashMap<CursorExactKey, Vec<usize>> = HashMap::new();
    let mut rename_groups: HashMap<CursorRenameKey, Vec<usize>> = HashMap::new();

    for (idx, rec) in base.iter().enumerate() {
        if rec.source != "cursor" || is_cursor_daily_id(&rec.id) {
            continue;
        }
        let tk = cursor_token_key(rec);
        exact_groups
            .entry((rec.model.clone(), tk.0, tk.1, tk.2, tk.3, tk.4, tk.5))
            .or_default()
            .push(idx);
        rename_groups
            .entry((
                tk.0,
                tk.1,
                tk.2,
                tk.3,
                tk.4,
                tk.5,
                rec.session.clone().unwrap_or_default(),
            ))
            .or_default()
            .push(idx);
    }

    let mut ordered: Vec<&UsageRecord> = cursor_records.iter().collect();
    ordered.sort_by_key(|r| (r.model == "unknown-model", r.session.is_none()));

    let mut used: HashSet<usize> = HashSet::new();

    for rec in ordered {
        if is_cursor_daily_id(&rec.id) {
            if let Some(&idx) = index.get(&rec.id) {
                if base[idx].billed_cents.is_none() && rec.billed_cents.is_some() {
                    base[idx].billed_cents = rec.billed_cents;
                }
            } else {
                let idx = base.len();
                index.insert(rec.id.clone(), idx);
                base.push(rec.clone());
            }
            continue;
        }

        let tk = cursor_token_key(rec);
        let exact_key = (rec.model.clone(), tk.0, tk.1, tk.2, tk.3, tk.4, tk.5);
        let mut matched_idx = exact_groups.get(&exact_key).and_then(|slots| {
            slots
                .iter()
                .copied()
                .find(|&i| !used.contains(&i) && base[i].session == rec.session)
                .or_else(|| {
                    slots.iter().copied().find(|&i| {
                        !used.contains(&i)
                            && (base[i].session.is_none() || rec.session.is_none())
                    })
                })
        });

        if matched_idx.is_none() {
            let rename_key = (
                tk.0,
                tk.1,
                tk.2,
                tk.3,
                tk.4,
                tk.5,
                rec.session.clone().unwrap_or_default(),
            );
            matched_idx = rename_groups.get(&rename_key).and_then(|slots| {
                if rec.model == "unknown-model" {
                    slots
                        .iter()
                        .copied()
                        .find(|&i| !used.contains(&i) && base[i].session == rec.session)
                } else {
                    slots.iter().copied().find(|&i| {
                        !used.contains(&i)
                            && base[i].session == rec.session
                            && base[i].model == "unknown-model"
                    })
                }
            });
        }

        if let Some(idx) = matched_idx {
            used.insert(idx);
            if base[idx].billed_cents.is_none() && rec.billed_cents.is_some() {
                base[idx].billed_cents = rec.billed_cents;
            }
            if base[idx].model == "unknown-model" && rec.model != "unknown-model" {
                base[idx].model = rec.model.clone();
            }
            if base[idx].session.is_none() && rec.session.is_some() {
                base[idx].session = rec.session.clone();
            }
        } else if let Some(&idx) = index.get(&rec.id) {
            used.insert(idx);
            if base[idx].billed_cents.is_none() && rec.billed_cents.is_some() {
                base[idx].billed_cents = rec.billed_cents;
            }
        } else {
            let idx = base.len();
            index.insert(rec.id.clone(), idx);
            base.push(rec.clone());
        }
    }

    // Drop cursor:daily:<day>:* records when merged non-daily Cursor events cover day (+/- 1).
    let event_days: HashSet<String> = base
        .iter()
        .filter(|r| r.source == "cursor" && !is_cursor_daily_id(&r.id))
        .map(|r| r.day_utc.clone())
        .collect();
    if !event_days.is_empty() {
        let mut retained = Vec::with_capacity(base.len());
        let mut next_index = HashMap::with_capacity(base.len());
        for rec in base.drain(..) {
            if is_cursor_daily_id(&rec.id) {
                let prev = shift_day(&rec.day_utc, -1);
                let next = shift_day(&rec.day_utc, 1);
                if event_days.contains(&rec.day_utc)
                    || prev.as_ref().is_some_and(|d| event_days.contains(d))
                    || next.as_ref().is_some_and(|d| event_days.contains(d))
                {
                    continue;
                }
            }
            let idx = retained.len();
            next_index.insert(rec.id.clone(), idx);
            retained.push(rec);
        }
        *base = retained;
        *index = next_index;
    }
}

/// Applies legacy JSON records using consume()-style subtraction so a lagging dock never
/// hides larger legacy totals and covered totals are never double-counted.
fn merge_legacy_records(
    base: &mut Vec<UsageRecord>,
    index: &mut HashMap<String, usize>,
    legacy_records: &[UsageRecord],
) {
    if legacy_records.is_empty() {
        return;
    }

    let mut remaining: BTreeMap<(String, String), BTreeMap<String, TokenCountsWithReq>> =
        BTreeMap::new();
    for rec in legacy_records {
        let entry = remaining
            .entry((rec.day_utc.clone(), rec.source.clone()))
            .or_default()
            .entry(rec.model.clone())
            .or_default();
        entry.requests = entry.requests.saturating_add(rec.requests);
        entry.tokens.add_assign(&rec.tokens);
    }

    for rec in base.iter() {
        if let Some(models) = remaining.get_mut(&(rec.day_utc.clone(), rec.source.clone())) {
            consume_legacy_models(models, &rec.model, rec.requests, &rec.tokens);
        }
    }

    for ((day, source), models) in remaining {
        for (model, rem) in models {
            if rem.tokens.total() == 0 && rem.requests == 0 {
                continue;
            }
            let id = format!("legacy_usage_json:excess:{day}:{source}:{model}");
            if !index.contains_key(&id) {
                let idx = base.len();
                index.insert(id.clone(), idx);
                base.push(UsageRecord {
                    id,
                    source: source.clone(),
                    day_utc: day.clone(),
                    ts_ms: None,
                    model,
                    provider: None,
                    session: None,
                    title: None,
                    project: None,
                    requests: rem.requests,
                    tokens: rem.tokens,
                    billed_cents: None,
                    metadata_at_ms: None,
                    evidence_rank: 0,
                });
            }
        }
    }
}

fn overlay_agy_record(target: &mut UsageRecord, incoming: &UsageRecord) {
    if incoming.evidence_rank > target.evidence_rank {
        let prev_model = if incoming.model == "unknown-model" && target.model != "unknown-model" {
            Some(target.model.clone())
        } else {
            None
        };
        let prev_title = target.title.clone();
        let prev_project = target.project.clone();
        let prev_meta_at = target.metadata_at_ms;
        *target = incoming.clone();
        if let Some(m) = prev_model {
            target.model = m;
        }
        if prev_meta_at.unwrap_or(-1) > target.metadata_at_ms.unwrap_or(-1) {
            target.title = prev_title;
            target.project = prev_project;
            target.metadata_at_ms = prev_meta_at;
        }
    } else {
        if target.model == "unknown-model" && incoming.model != "unknown-model" {
            target.model = incoming.model.clone();
        }
        if incoming.metadata_at_ms.unwrap_or(-1) > target.metadata_at_ms.unwrap_or(-1) {
            if incoming.title.is_some() {
                target.title = incoming.title.clone();
            }
            if incoming.project.is_some() {
                target.project = incoming.project.clone();
            }
            target.metadata_at_ms = incoming.metadata_at_ms;
        }
    }
}

impl UsageEngine {
    pub fn merged_records(&self) -> &[UsageRecord] {
        &self.cached_merged
    }

    pub fn collect(&mut self, prefs: &PetPrefs, now_ms: i64) -> UsageAggregation {
        let mut health = Vec::new();

        // 1. Authoritative historical ledger from agent-usage-dock SQLite.
        let dock_db = resolve_usage_dock_db(&prefs.paths.usage_dock_home);
        let (_, dock_health, dock_rev) = self
            .usage_dock
            .read_cached(&dock_db, prefs.enabled_usage_sources.usage_dock_sqlite);
        health.push(dock_health);

        // 2. Live local Antigravity transcripts + active DBs.
        let agy_home = resolve_antigravity_home(&prefs.paths.antigravity_home);
        let agy_out = self
            .agy_local
            .read(&agy_home, prefs.enabled_usage_sources.agy_local_live, now_ms);
        let agy_rev = agy_out.rev;
        health.push(agy_out.health);

        // 3. Cursor monitor v1 JSON.
        let cursor_file = resolve_cursor_monitor_file(&prefs.paths.cursor_monitor_home);
        let (_, cursor_health, cursor_rev) = self
            .cursor_json
            .read_cached(&cursor_file, prefs.enabled_usage_sources.cursor_monitor_json);
        health.push(cursor_health);

        // 4. Legacy JSON store (ai-usage-monitor / v1-v3 JSON).
        let legacy_file = resolve_legacy_json_file(&prefs.paths.legacy_json_path);
        let (_, legacy_health, legacy_rev) = self.legacy_json.read_cached(
            &legacy_file,
            prefs.enabled_usage_sources.legacy_usage_json,
            "legacy_usage_json",
            "Legacy Usage (JSON)",
        );
        health.push(legacy_health);

        // 5. Optional custom usage JSON file.
        let mut custom_rev = 0u64;
        if prefs.enabled_usage_sources.custom_usage_json
            && !prefs.paths.custom_usage_json_path.trim().is_empty()
        {
            let custom_path = crate::config::expand_tilde(&prefs.paths.custom_usage_json_path);
            let (_, custom_health, crev) = self.custom_json.read_cached(
                &custom_path,
                true,
                "custom_usage_json",
                "Custom Usage (JSON)",
            );
            custom_rev = crev;
            health.push(custom_health);
        }

        let today_date = today_date_string(now_ms, &prefs.timezone);
        let today_key = today_date.format("%Y-%m-%d").to_string();

        let next_key = CacheKey {
            source_filter: prefs.source_filter.clone(),
            timezone: prefs.timezone.clone(),
            today_key: today_key.clone(),
            dock_rev,
            agy_rev,
            cursor_rev,
            legacy_rev,
            custom_rev,
        };

        // Fast path: when none of the underlying stores or filters changed, reuse cached rollup
        // and only refresh live thinking/idle state (including brand-new conversations).
        if self.cached_key.as_ref() == Some(&next_key) {
            if let Some(mut agg) = self.cached_agg.clone() {
                agg.source_health = health;
                let effective_last_active = self.cached_last_active_ms.max(agy_out.latest_write_ms);
                agg.idle_minutes = if effective_last_active <= 0 || now_ms <= effective_last_active {
                    0
                } else {
                    ((now_ms - effective_last_active) / 60_000).min(u32::MAX as i64) as u32
                };
                apply_live_thinking_session(
                    &mut agg.active_session,
                    &self.cached_sessions,
                    &prefs.source_filter,
                    &agy_out.latest_active_cid,
                    agy_out.latest_write_ms,
                    agy_out.is_actively_writing,
                    &agy_out.meta_overrides,
                );
                return agg;
            }
        }

        // Rebuild base store (dock + cursor + legacy + custom) ONLY when one of those changes.
        let next_base_key = BaseKey {
            dock_rev,
            cursor_rev,
            legacy_rev,
            custom_rev,
        };
        if self.cached_base_key.as_ref() != Some(&next_base_key) {
            let (dock_slice, _, _) = self
                .usage_dock
                .read_cached(&dock_db, prefs.enabled_usage_sources.usage_dock_sqlite);
            let (cursor_slice, _, _) = self
                .cursor_json
                .read_cached(&cursor_file, prefs.enabled_usage_sources.cursor_monitor_json);
            let (legacy_slice, _, _) = self.legacy_json.read_cached(
                &legacy_file,
                prefs.enabled_usage_sources.legacy_usage_json,
                "legacy_usage_json",
                "Legacy Usage (JSON)",
            );
            let custom_slice: &[UsageRecord] = if prefs.enabled_usage_sources.custom_usage_json
                && !prefs.paths.custom_usage_json_path.trim().is_empty()
            {
                let custom_path = crate::config::expand_tilde(&prefs.paths.custom_usage_json_path);
                self.custom_json
                    .read_cached(&custom_path, true, "custom_usage_json", "Custom Usage (JSON)")
                    .0
            } else {
                &[]
            };

            let mut base_vec: Vec<UsageRecord> =
                Vec::with_capacity(dock_slice.len() + cursor_slice.len() + custom_slice.len());
            let mut base_idx: HashMap<String, usize> = HashMap::with_capacity(dock_slice.len());
            for rec in dock_slice {
                let idx = base_vec.len();
                base_idx.insert(rec.id.clone(), idx);
                base_vec.push(rec.clone());
            }

            merge_cursor_records(&mut base_vec, &mut base_idx, cursor_slice);
            merge_legacy_records(&mut base_vec, &mut base_idx, legacy_slice);

            for rec in custom_slice {
                if !base_idx.contains_key(&rec.id) {
                    let idx = base_vec.len();
                    base_idx.insert(rec.id.clone(), idx);
                    base_vec.push(rec.clone());
                }
            }

            self.cached_base_records = base_vec;
            self.cached_base_index = base_idx;
            self.cached_base_key = Some(next_base_key);
        }

        // Overlay live Antigravity records onto the cached base without rebuilding the base index.
        let mut all_records = self.cached_base_records.clone();
        let mut agy_extra_index: HashMap<String, usize> = HashMap::new();
        for rec in &agy_out.records {
            if let Some(&idx) = self.cached_base_index.get(&rec.id) {
                overlay_agy_record(&mut all_records[idx], rec);
            } else if let Some(&idx) = agy_extra_index.get(&rec.id) {
                overlay_agy_record(&mut all_records[idx], rec);
            } else {
                let idx = all_records.len();
                agy_extra_index.insert(rec.id.clone(), idx);
                all_records.push(rec.clone());
            }
        }

        let mut sources_set: BTreeSet<String> = BTreeSet::new();
        for rec in &all_records {
            sources_set.insert(rec.source.clone());
        }
        let available_sources: Vec<String> = sources_set.into_iter().collect();

        let month_prefix = today_date.format("%Y-%m").to_string();

        // Monthly budgets always aggregate across ALL records regardless of display source filter.
        let mut month_total_tokens = 0u64;
        let mut month_billed_cents = 0.0f64;
        for rec in &all_records {
            let rec_day = day_for_record(rec, &prefs.timezone);
            if rec_day.starts_with(&month_prefix) {
                month_total_tokens = month_total_tokens.saturating_add(rec.tokens.total());
                month_billed_cents += rec.billed_cents.unwrap_or(0.0);
            }
        }

        let mut today_row = DailyRow {
            date: today_key.clone(),
            ..Default::default()
        };
        let mut today_sessions: HashSet<String> = HashSet::new();

        #[derive(Default)]
        struct SessionAcc {
            id: String,
            source: String,
            title: String,
            title_meta_at: i64,
            title_id: String,
            project: String,
            project_meta_at: i64,
            project_id: String,
            model: String,
            rounds: u64,
            tokens: TokenCounts,
            last_active_ms: i64,
            latest_step_ctx: u64,
            latest_step_ts: i64,
        }
        let mut sessions_map: HashMap<String, SessionAcc> = HashMap::new();
        let mut global_last_active_ms = agy_out.latest_write_ms;

        for rec in &all_records {
            if prefs.source_filter != "all" && rec.source != prefs.source_filter {
                continue;
            }
            let rec_day = day_for_record(rec, &prefs.timezone);
            if rec_day == today_key {
                today_row.total = today_row.total.saturating_add(rec.tokens.total());
                today_row.input = today_row.input.saturating_add(rec.tokens.input);
                today_row.cached = today_row.cached.saturating_add(rec.tokens.cache_read);
                today_row.cache_write = today_row
                    .cache_write
                    .saturating_add(rec.tokens.total_cache_write());
                today_row.output = today_row.output.saturating_add(rec.tokens.output);
                today_row.requests = today_row.requests.saturating_add(rec.requests);
                today_row.billed_cents += rec.billed_cents.unwrap_or(0.0);
                if let Some(ref sid) = rec.session {
                    today_sessions.insert(sid.clone());
                }
            }

            if let Some(ts) = rec.ts_ms {
                if ts > global_last_active_ms {
                    global_last_active_ms = ts;
                }
            }

            if let Some(ref sid) = rec.session {
                let key = format!("{}:{sid}", rec.source);
                let acc = sessions_map.entry(key).or_insert_with(|| SessionAcc {
                    id: sid.clone(),
                    source: rec.source.clone(),
                    title_meta_at: i64::MIN,
                    project_meta_at: i64::MIN,
                    ..Default::default()
                });
                acc.rounds = acc.rounds.saturating_add(rec.requests);
                acc.tokens.add_assign(&rec.tokens);

                // Deterministic metadata selection: prefer highest antigravityMetadataAt, tie-break by id.
                let meta_at = rec.metadata_at_ms.unwrap_or(0);
                if let Some(ref t) = rec.title {
                    if !t.is_empty()
                        && (meta_at > acc.title_meta_at
                            || (meta_at == acc.title_meta_at && rec.id > acc.title_id))
                    {
                        acc.title = t.clone();
                        acc.title_meta_at = meta_at;
                        acc.title_id = rec.id.clone();
                    }
                }
                if let Some(ref p) = rec.project {
                    if !p.is_empty()
                        && (meta_at > acc.project_meta_at
                            || (meta_at == acc.project_meta_at && rec.id > acc.project_id))
                    {
                        acc.project = p.clone();
                        acc.project_meta_at = meta_at;
                        acc.project_id = rec.id.clone();
                    }
                }

                let ts = rec.ts_ms.unwrap_or(0);
                if ts >= acc.latest_step_ts {
                    acc.latest_step_ts = ts;
                    if rec.model != "unknown-model" || acc.model.is_empty() {
                        acc.model = rec.model.clone();
                    }
                    acc.latest_step_ctx = rec.tokens.input.saturating_add(rec.tokens.cache_read);
                }
                if ts > acc.last_active_ms {
                    acc.last_active_ms = ts;
                }
            }
        }
        today_row.sessions = today_sessions.len();

        // Let live conversation_summaries metadata override stale dock titles/projects.
        for acc in sessions_map.values_mut() {
            if acc.source == "antigravity" {
                if let Some(live_meta) = agy_out.meta_overrides.get(&acc.id) {
                    if live_meta.last_modified_ms >= acc.title_meta_at {
                        if let Some(ref t) = live_meta.title {
                            if !t.is_empty() {
                                acc.title = t.clone();
                            }
                        }
                    }
                    if live_meta.last_modified_ms >= acc.project_meta_at {
                        if let Some(ref p) = live_meta.project {
                            if !p.is_empty() {
                                acc.project = p.clone();
                            }
                        }
                    }
                }
            }
        }

        let mut sessions_list: Vec<ActiveSessionInfo> = sessions_map
            .into_values()
            .map(|acc| {
                let ctx_max = estimate_ctx_max(&acc.model);
                let ctx_pct = if ctx_max == 0 {
                    0.0
                } else {
                    ((acc.latest_step_ctx as f64) * 100.0 / (ctx_max as f64)).clamp(0.0, 100.0)
                };
                let is_thinking = agy_out.is_actively_writing
                    && agy_out.latest_active_cid.as_deref() == Some(acc.id.as_str());
                let last_active_ms = if is_thinking {
                    acc.last_active_ms.max(agy_out.latest_write_ms)
                } else {
                    acc.last_active_ms
                };
                ActiveSessionInfo {
                    id: acc.id,
                    source: acc.source,
                    title: if acc.title.is_empty() {
                        "Untitled Session".to_string()
                    } else {
                        acc.title
                    },
                    project: if acc.project.is_empty() {
                        "workspace".to_string()
                    } else {
                        acc.project
                    },
                    model: if acc.model.is_empty() {
                        "unknown-model".to_string()
                    } else {
                        acc.model
                    },
                    rounds: acc.rounds,
                    is_thinking,
                    total_tokens: acc.tokens.total(),
                    input_tokens: acc.tokens.input,
                    cached_tokens: acc.tokens.cache_read,
                    output_tokens: acc.tokens.output,
                    ctx_used: acc.latest_step_ctx,
                    ctx_max,
                    ctx_pct,
                    cache_hit_pct: acc.tokens.cache_hit_pct(),
                    last_active_ms,
                }
            })
            .collect();

        sessions_list.sort_by_key(|a| std::cmp::Reverse(a.last_active_ms));
        let mut active_session = sessions_list.first().cloned();
        apply_live_thinking_session(
            &mut active_session,
            &sessions_list,
            &prefs.source_filter,
            &agy_out.latest_active_cid,
            agy_out.latest_write_ms,
            agy_out.is_actively_writing,
            &agy_out.meta_overrides,
        );
        let recent_sessions = sessions_list.iter().take(6).cloned().collect();

        let idle_minutes = if global_last_active_ms <= 0 || now_ms <= global_last_active_ms {
            0
        } else {
            ((now_ms - global_last_active_ms) / 60_000).min(u32::MAX as i64) as u32
        };

        let agg = UsageAggregation {
            record_count: all_records.len(),
            source_health: health,
            available_sources,
            today: today_row,
            month_total_tokens,
            month_billed_cents,
            active_session,
            recent_sessions,
            idle_minutes,
        };
        self.cached_merged = all_records;
        self.cached_sessions = sessions_list;
        self.cached_last_active_ms = global_last_active_ms;
        self.cached_key = Some(next_key);
        self.cached_agg = Some(agg.clone());
        agg
    }
}

/// Promotes an existing session when resuming an older Antigravity conversation (preserving its
/// historical `total_tokens` so turn-end deltas never report the whole session), and synthesizes
/// a 0-token placeholder only when `cid` has no prior records.
fn apply_live_thinking_session(
    active_session: &mut Option<ActiveSessionInfo>,
    sessions_list: &[ActiveSessionInfo],
    source_filter: &str,
    latest_active_cid: &Option<String>,
    latest_write_ms: i64,
    is_actively_writing: bool,
    meta_overrides: &HashMap<String, AntigravityMeta>,
) {
    let agy_allowed = source_filter == "all" || source_filter == "antigravity";
    if !is_actively_writing || !agy_allowed {
        if let Some(ref mut sess) = active_session {
            sess.is_thinking = false;
        }
        return;
    }
    let Some(cid) = latest_active_cid.as_deref() else {
        return;
    };
    if let Some(ref mut sess) = active_session {
        if sess.id == cid {
            sess.is_thinking = true;
            sess.last_active_ms = sess.last_active_ms.max(latest_write_ms);
            return;
        }
        if latest_write_ms <= sess.last_active_ms {
            sess.is_thinking = false;
            return;
        }
    }
    // If the actively writing conversation already has historical records, promote it directly
    // so its existing token baseline is preserved instead of resetting to 0.
    if let Some(existing) = sessions_list
        .iter()
        .find(|s| s.source == "antigravity" && s.id == cid)
    {
        let mut promoted = existing.clone();
        promoted.is_thinking = true;
        promoted.last_active_ms = promoted.last_active_ms.max(latest_write_ms);
        *active_session = Some(promoted);
        return;
    }
    let meta = meta_overrides.get(cid);
    *active_session = Some(ActiveSessionInfo {
        id: cid.to_string(),
        source: "antigravity".to_string(),
        title: meta
            .and_then(|m| m.title.clone())
            .unwrap_or_else(|| "New Conversation".to_string()),
        project: meta
            .and_then(|m| m.project.clone())
            .unwrap_or_else(|| "workspace".to_string()),
        model: "unknown-model".to_string(),
        rounds: 0,
        is_thinking: true,
        total_tokens: 0,
        input_tokens: 0,
        cached_tokens: 0,
        output_tokens: 0,
        ctx_used: 0,
        ctx_max: DEFAULT_CTX_MAX,
        ctx_pct: 0.0,
        cache_hit_pct: 0.0,
        last_active_ms: latest_write_ms,
    });
}

pub fn build_daily_report(
    records: &[UsageRecord],
    available_sources: &[String],
    source_filter: &str,
    timezone: &str,
    days: usize,
    now_ms: i64,
) -> DailyTokensReport {
    let clamped_days = days.clamp(7, 365);
    let today_date = today_date_string(now_ms, timezone);
    let start_date = today_date - Duration::days((clamped_days - 1) as i64);

    let mut by_day: BTreeMap<String, (DailyRow, HashSet<String>)> = BTreeMap::new();
    for offset in 0..clamped_days {
        let d = (start_date + Duration::days(offset as i64))
            .format("%Y-%m-%d")
            .to_string();
        by_day.insert(
            d.clone(),
            (
                DailyRow {
                    date: d,
                    ..Default::default()
                },
                HashSet::new(),
            ),
        );
    }

    for rec in records {
        if source_filter != "all" && rec.source != source_filter {
            continue;
        }
        let d = day_for_record(rec, timezone);
        if let Some((row, sess)) = by_day.get_mut(&d) {
            row.total = row.total.saturating_add(rec.tokens.total());
            row.input = row.input.saturating_add(rec.tokens.input);
            row.cached = row.cached.saturating_add(rec.tokens.cache_read);
            row.cache_write = row
                .cache_write
                .saturating_add(rec.tokens.total_cache_write());
            row.output = row.output.saturating_add(rec.tokens.output);
            row.requests = row.requests.saturating_add(rec.requests);
            row.billed_cents += rec.billed_cents.unwrap_or(0.0);
            if let Some(ref s) = rec.session {
                sess.insert(s.clone());
            }
        }
    }

    let series: Vec<DailyRow> = by_day
        .into_values()
        .map(|(mut row, sess)| {
            row.sessions = sess.len();
            row
        })
        .collect();

    let today = series.last().cloned().unwrap_or_default();
    let summary_7d = summarize_tail(&series, 7);
    let summary_14d = summarize_tail(&series, 14);
    let summary_30d = summarize_tail(&series, 30);

    DailyTokensReport {
        ok: true,
        days: clamped_days,
        source_filter: source_filter.to_string(),
        timezone: timezone.to_string(),
        today,
        summary_7d,
        summary_14d,
        summary_30d,
        series,
        available_sources: available_sources.to_vec(),
    }
}

fn summarize_tail(series: &[DailyRow], window: usize) -> DailySummary {
    let start = series.len().saturating_sub(window);
    let slice = &series[start..];
    let mut sum = DailySummary {
        days: window,
        ..Default::default()
    };
    for row in slice {
        sum.total = sum.total.saturating_add(row.total);
        sum.input = sum.input.saturating_add(row.input);
        sum.cached = sum.cached.saturating_add(row.cached);
        sum.cache_write = sum.cache_write.saturating_add(row.cache_write);
        sum.output = sum.output.saturating_add(row.output);
        sum.requests = sum.requests.saturating_add(row.requests);
        sum.billed_cents += row.billed_cents;
        if row.total > 0 {
            sum.active_days += 1;
        }
    }
    let denom = sum.input.saturating_add(sum.cached);
    sum.cache_hit_pct = if denom == 0 {
        0.0
    } else {
        (sum.cached as f64) * 100.0 / (denom as f64)
    };
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::usage_dock::{USAGE_DOCK_APP_ID, USAGE_DOCK_MIN_SCHEMA};
    use rusqlite::Connection;

    #[test]
    fn deduplicates_usage_dock_and_live_agy_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let dock_dir = dir.path().join("dock");
        let agy_dir = dir.path().join("agy");
        std::fs::create_dir_all(&dock_dir).unwrap();
        let log_dir = agy_dir.join("brain/conv-42/.system_generated/logs");
        std::fs::create_dir_all(&log_dir).unwrap();

        let db_path = dock_dir.join("usage.db");
        {
            let conn = Connection::open(&db_path).unwrap();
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
                 INSERT INTO meta VALUES ('role', '\"working\"'), ('epoch', '\"ep-1\"'), ('records_rev', '1');
                 INSERT INTO records VALUES (
                    'antigravity:conv-42:0', 'antigravity', '2026-12-30', 'gemini-4-neon', NULL,
                    'conv-42', 'Overlap Test', 'find-familiar', 1798588800000, 1, 1000, 2000, 0, 0, 500, NULL
                 );",
            )
            .unwrap();
        }

        let transcript = concat!(
            "{\"step_index\":0,\"created_at\":\"2026-12-30T00:00:00Z\",\"model\":\"gemini-4-neon\",\"input_tokens\":1000,\"cache_read_tokens\":2000,\"output_tokens\":500}\n",
            "{\"step_index\":1,\"created_at\":\"2026-12-30T00:01:00Z\",\"model\":\"gemini-4-neon\",\"input_tokens\":500,\"cache_read_tokens\":1500,\"output_tokens\":250}\n"
        );
        std::fs::write(log_dir.join("transcript.jsonl"), transcript).unwrap();

        let mut prefs = PetPrefs {
            timezone: "UTC".to_string(),
            source_filter: "antigravity".to_string(),
            ..Default::default()
        };
        prefs.paths.usage_dock_home = dock_dir.to_string_lossy().to_string();
        prefs.paths.antigravity_home = agy_dir.to_string_lossy().to_string();
        prefs.enabled_usage_sources.cursor_monitor_json = false;
        prefs.enabled_usage_sources.legacy_usage_json = false;

        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut engine = UsageEngine::default();
        let agg = engine.collect(&prefs, now_ms);

        assert_eq!(agg.record_count, 2);
        let report = build_daily_report(
            engine.merged_records(),
            &agg.available_sources,
            "antigravity",
            "UTC",
            126,
            1_798_588_900_000,
        );
        assert_eq!(report.today.total, 5_750);
        assert_eq!(report.summary_7d.active_days, 1);
    }
}
