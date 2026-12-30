use crate::models::{SourceHealth, TokenCounts, UsageRecord};
use crate::usage::usage_dock::open_readonly_sqlite;
use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const ACTIVE_WINDOW_MS: i64 = 48 * 3_600_000;
const INITIAL_SCAN_WINDOW_MS: i64 = 35 * 86_400_000;
const RETENTION_WINDOW_MS: i64 = 130 * 86_400_000;
const THINKING_WINDOW_MS: i64 = 45_000;

#[derive(Debug, Clone)]
pub struct AntigravityMeta {
    pub title: Option<String>,
    pub project: Option<String>,
    pub last_modified_ms: i64,
}

#[derive(Debug, Clone, Default)]
struct TranscriptCursor {
    offset: u64,
    mtime_ms: u128,
    file_id: Option<(u64, u64)>,
    prefix_hash: Option<[u8; 32]>,
    tail_hash: Option<[u8; 32]>,
    detected_model: Option<String>,
    records: Vec<UsageRecord>,
    last_write_ms: i64,
}

type DbFileSig = (u64, u128, u64, u128);

#[derive(Debug, Default)]
pub struct LocalAgyReader {
    initial_scan_done: bool,
    meta_sig: Option<DbFileSig>,
    meta_cache: HashMap<String, AntigravityMeta>,
    transcripts: HashMap<PathBuf, TranscriptCursor>,
    conv_db_cache: HashMap<PathBuf, (DbFileSig, i64, Vec<UsageRecord>)>,
    rev: u64,
}

#[derive(Debug, Clone)]
pub struct LocalAgyOutput {
    pub records: Vec<UsageRecord>,
    pub latest_active_cid: Option<String>,
    pub latest_write_ms: i64,
    pub is_actively_writing: bool,
    pub meta_overrides: HashMap<String, AntigravityMeta>,
    pub health: SourceHealth,
    pub rev: u64,
}

fn file_sig(path: &Path) -> (u64, u128) {
    match fs::metadata(path) {
        Ok(m) => {
            let mt = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .unwrap_or(0);
            (m.len(), mt)
        }
        Err(_) => (0, 0),
    }
}

fn file_identity(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path).ok()?;
        Some((m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn compute_prefix_and_tail_hashes(f: &mut File, offset: u64) -> Option<([u8; 32], [u8; 32])> {
    if offset == 0 {
        return None;
    }
    let head_len = offset.min(4096) as usize;
    let mut head_buf = vec![0u8; head_len];
    f.seek(SeekFrom::Start(0)).ok()?;
    f.read_exact(&mut head_buf).ok()?;
    let head_hash: [u8; 32] = Sha256::digest(&head_buf).into();

    let tail_len = offset.min(256) as usize;
    let mut tail_buf = vec![0u8; tail_len];
    f.seek(SeekFrom::Start(offset - tail_len as u64)).ok()?;
    f.read_exact(&mut tail_buf).ok()?;
    let tail_hash: [u8; 32] = Sha256::digest(&tail_buf).into();

    Some((head_hash, tail_hash))
}

pub fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn normalize_antigravity_model(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "unknown-model" {
        return "unknown-model".to_string();
    }
    let mut cleaned = String::with_capacity(lower.len());
    let mut depth = 0usize;
    for ch in lower.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => cleaned.push(ch),
            _ => {}
        }
    }
    let slug: String = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    if slug.starts_with("sonnet-") || slug.starts_with("opus-") || slug.starts_with("haiku-") {
        format!("claude-{slug}")
    } else if slug.is_empty() {
        "unknown-model".to_string()
    } else {
        slug
    }
}

pub fn model_from_enum(id: u64) -> &'static str {
    match id {
        1035 => "claude-sonnet-4.6",
        1026 => "claude-opus-4.6",
        1318 | 1319 => "gemini-3.8-flash",
        1525 => "gemini-4-hydrogen",
        1526 => "gemini-4-hydrogen-medium",
        _ => "unknown-model",
    }
}

#[derive(Debug)]
enum ProtoVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

fn decode_proto_fields(buf: &[u8]) -> Result<Vec<(u64, ProtoVal<'_>)>, String> {
    let mut pos = 0usize;
    let mut fields = Vec::new();
    let read_varint = |p: &mut usize| -> Result<u64, String> {
        let mut out = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            if *p >= buf.len() {
                return Err("truncated protobuf varint".to_string());
            }
            let b = buf[*p];
            *p += 1;
            out |= ((b & 0x7f) as u64) << shift;
            if (b & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
        }
        Err("overflowed protobuf varint".to_string())
    };

    while pos < buf.len() {
        let key = read_varint(&mut pos)?;
        let field_num = key >> 3;
        let wire = key & 0x7;
        if field_num == 0 {
            return Err("invalid protobuf field 0".to_string());
        }
        match wire {
            0 => {
                let v = read_varint(&mut pos)?;
                fields.push((field_num, ProtoVal::Varint(v)));
            }
            2 => {
                let len = read_varint(&mut pos)? as usize;
                if len > buf.len().saturating_sub(pos) {
                    return Err("truncated protobuf bytes".to_string());
                }
                fields.push((field_num, ProtoVal::Bytes(&buf[pos..pos + len])));
                pos += len;
            }
            1 => {
                if pos + 8 > buf.len() {
                    return Err("truncated protobuf fixed64".to_string());
                }
                pos += 8;
            }
            5 => {
                if pos + 4 > buf.len() {
                    return Err("truncated protobuf fixed32".to_string());
                }
                pos += 4;
            }
            _ => return Err(format!("unsupported protobuf wire type {wire}")),
        }
    }
    Ok(fields)
}

fn utc_day_from_ms(ts_ms: i64) -> Option<String> {
    Utc.timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
}

fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn parse_model_from_settings_block(text: &str) -> Option<String> {
    const OPEN: &str = "<USER_SETTINGS_CHANGE>";
    const CLOSE: &str = "</USER_SETTINGS_CHANGE>";
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let after_open = &rest[start + OPEN.len()..];
        let block = match after_open.find(CLOSE) {
            Some(end) => &after_open[..end],
            None => after_open,
        };
        if let Some(ms_idx) = block.find("setting `Model Selection` from ") {
            let after_marker = &block[ms_idx + "setting `Model Selection` from ".len()..];
            if let Some(to_idx) = after_marker.find(" to ") {
                let target = &after_marker[to_idx + 4..];
                let end = target
                    .find(". No need")
                    .or_else(|| target.find('.'))
                    .or_else(|| target.find('<'))
                    .or_else(|| target.find('\n'))
                    .unwrap_or(target.len());
                let candidate = target[..end].trim();
                if !candidate.is_empty()
                    && candidate.len() <= 64
                    && !candidate.chars().any(|c| c.is_control())
                    && candidate.split_whitespace().count() <= 8
                {
                    let norm = normalize_antigravity_model(candidate);
                    if norm != "unknown-model" {
                        return Some(norm);
                    }
                }
            }
        }
        rest = after_open;
    }
    None
}

fn find_model_selection_in_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => parse_model_from_settings_block(s),
        Value::Array(arr) => arr.iter().rev().find_map(find_model_selection_in_value),
        Value::Object(map) => map.values().find_map(find_model_selection_in_value),
        _ => None,
    }
}

pub fn extract_model_selection(line: &str) -> Option<String> {
    if !line.contains("<USER_SETTINGS_CHANGE>") || !line.contains("Model Selection") {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(line) {
        return find_model_selection_in_value(&val);
    }
    parse_model_from_settings_block(line)
}

pub fn parse_transcript_line(
    line: &str,
    cid: &str,
    meta: Option<&AntigravityMeta>,
    detected_model: Option<&str>,
) -> Option<UsageRecord> {
    if !line.contains("\"input_tokens\"")
        && !line.contains("\"output_tokens\"")
        && !line.contains("\"cache_read_tokens\"")
    {
        return None;
    }
    let entry: Value = serde_json::from_str(line).ok()?;
    let obj = entry.as_object()?;
    let input = obj.get("input_tokens").and_then(|v| v.as_u64());
    let output = obj.get("output_tokens").and_then(|v| v.as_u64());
    let cache_read = obj.get("cache_read_tokens").and_then(|v| v.as_u64());
    if input.is_none() && output.is_none() && cache_read.is_none() {
        return None;
    }
    let step_index = obj.get("step_index").and_then(|v| v.as_u64())?;
    let created_at = obj.get("created_at").and_then(|v| v.as_str())?;
    let ts_ms = parse_rfc3339_ms(created_at)?;
    let day_utc = utc_day_from_ms(ts_ms)?;
    let model_raw = obj
        .get("model")
        .and_then(|v| v.as_str())
        .or(detected_model)
        .unwrap_or("unknown-model");

    Some(UsageRecord {
        id: format!("antigravity:{cid}:{step_index}"),
        source: "antigravity".to_string(),
        day_utc,
        ts_ms: Some(ts_ms),
        model: normalize_antigravity_model(model_raw),
        provider: None,
        session: Some(cid.to_string()),
        title: meta.and_then(|m| m.title.clone()),
        project: meta.and_then(|m| m.project.clone()),
        requests: 1,
        tokens: TokenCounts {
            input: input.unwrap_or(0),
            cache_read: cache_read.unwrap_or(0),
            cache_write: 0,
            cache_write_1h: 0,
            output: output.unwrap_or(0),
        },
        billed_cents: None,
        metadata_at_ms: meta.map(|m| m.last_modified_ms).filter(|&t| t > 0),
        evidence_rank: 1,
    })
}

pub fn parse_db_step_metadata(
    meta_bytes: &[u8],
    cid: &str,
    idx: i64,
    meta: Option<&AntigravityMeta>,
) -> Option<UsageRecord> {
    let top = decode_proto_fields(meta_bytes).ok()?;
    let f9_bytes = top.iter().find_map(|(n, v)| match (n, v) {
        (9, ProtoVal::Bytes(b)) => Some(*b),
        _ => None,
    })?;
    let f9 = decode_proto_fields(f9_bytes).ok()?;

    let mut input = None;
    let mut output = None;
    let mut cache_read = None;
    let mut model_enum = 0u64;
    for (n, v) in &f9 {
        if let ProtoVal::Varint(val) = v {
            match n {
                1 => model_enum = *val,
                2 => input = Some(*val),
                3 => output = Some(*val),
                5 => cache_read = Some(*val),
                _ => {}
            }
        }
    }
    if input.is_none() && output.is_none() && cache_read.is_none() {
        return None;
    }

    let ts_sec = top.iter().find_map(|(n, v)| match (n, v) {
        (1, ProtoVal::Bytes(b)) => decode_proto_fields(b).ok()?.into_iter().find_map(|(k, vv)| {
            if k == 1 {
                if let ProtoVal::Varint(sec) = vv {
                    return Some(sec as i64);
                }
            }
            None
        }),
        _ => None,
    })?;
    let ts_ms = ts_sec.saturating_mul(1000);
    let day_utc = utc_day_from_ms(ts_ms)?;

    Some(UsageRecord {
        id: format!("antigravity:{cid}:{idx}"),
        source: "antigravity".to_string(),
        day_utc,
        ts_ms: Some(ts_ms),
        model: model_from_enum(model_enum).to_string(),
        provider: None,
        session: Some(cid.to_string()),
        title: meta.and_then(|m| m.title.clone()),
        project: meta.and_then(|m| m.project.clone()),
        requests: 1,
        tokens: TokenCounts {
            input: input.unwrap_or(0),
            cache_read: cache_read.unwrap_or(0),
            cache_write: 0,
            cache_write_1h: 0,
            output: output.unwrap_or(0),
        },
        billed_cents: None,
        metadata_at_ms: meta.map(|m| m.last_modified_ms).filter(|&t| t > 0),
        evidence_rank: 2,
    })
}

fn decode_hex(hex_str: &str) -> Option<Vec<u8>> {
    let bytes = hex_str.as_bytes();
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for chunk in pairs {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn merge_preferred_agy(map: &mut HashMap<String, UsageRecord>, incoming: UsageRecord) {
    match map.get_mut(&incoming.id) {
        Some(existing) => {
            if incoming.evidence_rank > existing.evidence_rank {
                let fallback_model = if incoming.model == "unknown-model" && existing.model != "unknown-model" {
                    Some(existing.model.clone())
                } else {
                    None
                };
                *existing = incoming;
                if let Some(m) = fallback_model {
                    existing.model = m;
                }
            } else if existing.model == "unknown-model" && incoming.model != "unknown-model" {
                existing.model = incoming.model;
            }
        }
        None => {
            map.insert(incoming.id.clone(), incoming);
        }
    }
}

impl LocalAgyReader {
    pub fn read(&mut self, agy_home: &Path, enabled: bool, now_ms: i64) -> LocalAgyOutput {
        if !enabled {
            if !self.transcripts.is_empty() || !self.conv_db_cache.is_empty() {
                self.transcripts.clear();
                self.conv_db_cache.clear();
                self.initial_scan_done = false;
                self.rev = self.rev.wrapping_add(1);
            }
            return LocalAgyOutput {
                records: Vec::new(),
                latest_active_cid: None,
                latest_write_ms: 0,
                is_actively_writing: false,
                meta_overrides: HashMap::new(),
                health: SourceHealth {
                    id: "agy_local_live".to_string(),
                    label: "Local Antigravity (Live)".to_string(),
                    status: "disabled".to_string(),
                    record_count: 0,
                    message: None,
                },
                rev: self.rev,
            };
        }

        if !agy_home.is_dir() {
            if !self.transcripts.is_empty() || !self.conv_db_cache.is_empty() {
                self.transcripts.clear();
                self.conv_db_cache.clear();
                self.initial_scan_done = false;
                self.rev = self.rev.wrapping_add(1);
            }
            return LocalAgyOutput {
                records: Vec::new(),
                latest_active_cid: None,
                latest_write_ms: 0,
                is_actively_writing: false,
                meta_overrides: HashMap::new(),
                health: SourceHealth {
                    id: "agy_local_live".to_string(),
                    label: "Local Antigravity (Live)".to_string(),
                    status: "missing".to_string(),
                    record_count: 0,
                    message: Some(format!("Not found: {}", agy_home.display())),
                },
                rev: self.rev,
            };
        }

        let mut mutated = false;
        if self.refresh_metadata(&agy_home.join("conversation_summaries.db")) {
            mutated = true;
        }

        let scan_window = if self.initial_scan_done {
            ACTIVE_WINDOW_MS
        } else {
            INITIAL_SCAN_WINDOW_MS
        };
        let mut latest_write_ms = 0i64;
        let mut latest_active_cid: Option<String> = None;
        let mut last_error: Option<String> = None;

        // 1. Scan transcript.jsonl files under brain/<cid>/.system_generated/logs/
        let brain_dir = agy_home.join("brain");
        if let Ok(entries) = fs::read_dir(&brain_dir) {
            for entry in entries.flatten() {
                let cid = entry.file_name().to_string_lossy().to_string();
                let transcript = entry
                    .path()
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl");
                if !transcript.is_file() {
                    continue;
                }
                let (len, mtime_ms) = file_sig(&transcript);
                let mtime_i64 = mtime_ms as i64;
                if mtime_i64 > latest_write_ms && now_ms.saturating_sub(mtime_i64) <= ACTIVE_WINDOW_MS {
                    latest_write_ms = mtime_i64;
                    latest_active_cid = Some(cid.clone());
                }

                let already_cached = self.transcripts.contains_key(&transcript);
                if !already_cached && now_ms.saturating_sub(mtime_i64) > scan_window {
                    continue;
                }

                let meta = self.meta_cache.get(&cid).cloned();
                let fid = file_identity(&transcript);
                let cursor = self.transcripts.entry(transcript.clone()).or_default();

                let needs_read = cursor.mtime_ms != mtime_ms
                    || len != cursor.offset
                    || (fid.is_some() && cursor.file_id != fid);

                if needs_read {
                    if let Ok(mut f) = File::open(&transcript) {
                        let mut must_reset = len < cursor.offset
                            || (fid.is_some() && cursor.file_id.is_some() && cursor.file_id != fid);
                        if !must_reset && cursor.offset > 0 {
                            match compute_prefix_and_tail_hashes(&mut f, cursor.offset) {
                                Some((h, t))
                                    if cursor.prefix_hash == Some(h)
                                        && cursor.tail_hash == Some(t) => {}
                                _ => {
                                    must_reset = true;
                                }
                            }
                        }
                        if must_reset {
                            cursor.offset = 0;
                            cursor.records.clear();
                            cursor.detected_model = None;
                            cursor.prefix_hash = None;
                            cursor.tail_hash = None;
                            mutated = true;
                        }
                        if f.seek(SeekFrom::Start(cursor.offset)).is_ok() {
                            let mut reader = BufReader::new(f);
                            let mut raw_buf = Vec::new();
                            while let Ok(read_n) = reader.read_until(b'\n', &mut raw_buf) {
                                if read_n == 0 {
                                    break;
                                }
                                if !raw_buf.ends_with(b"\n") {
                                    // Partial line mid-write; retry next tick.
                                    break;
                                }
                                cursor.offset += read_n as u64;
                                let line = String::from_utf8_lossy(&raw_buf);
                                if let Some(m) = extract_model_selection(&line) {
                                    cursor.detected_model = Some(m);
                                }
                                if let Some(rec) = parse_transcript_line(
                                    &line,
                                    &cid,
                                    meta.as_ref(),
                                    cursor.detected_model.as_deref(),
                                ) {
                                    if rec.model != "unknown-model" {
                                        cursor.detected_model = Some(rec.model.clone());
                                    }
                                    cursor.records.push(rec);
                                    mutated = true;
                                }
                                raw_buf.clear();
                            }
                            let mut f_inner = reader.into_inner();
                            if cursor.offset > 0 {
                                if let Some((h, t)) =
                                    compute_prefix_and_tail_hashes(&mut f_inner, cursor.offset)
                                {
                                    cursor.prefix_hash = Some(h);
                                    cursor.tail_hash = Some(t);
                                }
                            }
                        }
                    }
                    cursor.file_id = fid;
                    cursor.mtime_ms = mtime_ms;
                    cursor.last_write_ms = mtime_i64;
                }
            }
        }

        // 2. Always scan conversations/<cid>.db as well (never suppress DB because transcript exists).
        let conv_dir = agy_home.join("conversations");
        if let Ok(entries) = fs::read_dir(&conv_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.ends_with(".db") || name.contains("-wal") || name.contains("-shm") {
                    continue;
                }
                let cid = name.trim_end_matches(".db").to_string();
                let wal = PathBuf::from(format!("{}-wal", path.display()));
                let (d_len, d_mt) = file_sig(&path);
                let (w_len, w_mt_raw) = file_sig(&wal);
                // Ignore zero-length WAL mtime so read-only opening never fakes activity.
                let w_mt = if w_len > 0 { w_mt_raw } else { 0 };
                let latest_mt = d_mt.max(w_mt) as i64;
                if latest_mt > latest_write_ms && now_ms.saturating_sub(latest_mt) <= ACTIVE_WINDOW_MS {
                    latest_write_ms = latest_mt;
                    latest_active_cid = Some(cid.clone());
                }

                let already_cached = self.conv_db_cache.contains_key(&path);
                if !already_cached && now_ms.saturating_sub(latest_mt) > scan_window {
                    continue;
                }

                let sig = (d_len, d_mt, w_len, w_mt);
                let is_fresh_hit = self
                    .conv_db_cache
                    .get(&path)
                    .is_some_and(|(prev_sig, _, _)| *prev_sig == sig);
                if !is_fresh_hit {
                    let meta = self.meta_cache.get(&cid);
                    match read_conversation_db(&path, &cid, meta) {
                        Ok(loaded) => {
                            self.conv_db_cache
                                .insert(path.clone(), (sig, latest_mt, loaded));
                            mutated = true;
                        }
                        Err(err) => {
                            // Keep previous cached records on error and surface error in SourceHealth.
                            last_error = Some(err);
                        }
                    }
                }
            }
        }

        // Retain already-parsed records across the full heatmap/month range; prune only very old entries.
        let prev_t_len = self.transcripts.len();
        self.transcripts
            .retain(|_, cur| now_ms.saturating_sub(cur.last_write_ms) <= RETENTION_WINDOW_MS);
        let prev_db_len = self.conv_db_cache.len();
        self.conv_db_cache
            .retain(|_, (_, mt, _)| now_ms.saturating_sub(*mt) <= RETENTION_WINDOW_MS);
        if self.transcripts.len() != prev_t_len || self.conv_db_cache.len() != prev_db_len {
            mutated = true;
        }

        self.initial_scan_done = true;
        if mutated {
            self.rev = self.rev.wrapping_add(1);
        }

        // Merge transcript and DB records by canonical ID, preferring database records over transcript.
        let mut merged: HashMap<String, UsageRecord> = HashMap::new();
        for cur in self.transcripts.values() {
            for rec in &cur.records {
                merge_preferred_agy(&mut merged, rec.clone());
            }
        }
        for (_, _, recs) in self.conv_db_cache.values() {
            for rec in recs {
                merge_preferred_agy(&mut merged, rec.clone());
            }
        }
        let records: Vec<UsageRecord> = merged.into_values().collect();
        let is_actively_writing =
            latest_write_ms > 0 && now_ms.saturating_sub(latest_write_ms) <= THINKING_WINDOW_MS;
        let count = records.len();

        let (status, message) = if let Some(err) = last_error {
            ("error".to_string(), Some(err))
        } else {
            ("ready".to_string(), None)
        };

        LocalAgyOutput {
            records,
            latest_active_cid,
            latest_write_ms,
            is_actively_writing,
            meta_overrides: self.meta_cache.clone(),
            health: SourceHealth {
                id: "agy_local_live".to_string(),
                label: "Local Antigravity (Live)".to_string(),
                status,
                record_count: count,
                message,
            },
            rev: self.rev,
        }
    }

    fn refresh_metadata(&mut self, db_path: &Path) -> bool {
        if !db_path.is_file() {
            return false;
        }
        let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
        let (d_len, d_mt) = file_sig(db_path);
        let (w_len, w_mt_raw) = file_sig(&wal_path);
        let w_mt = if w_len > 0 { w_mt_raw } else { 0 };
        let sig = (d_len, d_mt, w_len, w_mt);
        if self.meta_sig == Some(sig) {
            return false;
        }
        let Ok(conn) = open_readonly_sqlite(db_path) else {
            return false;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT conversation_id, title, workspace_uris, last_modified_time FROM conversation_summaries",
        ) else {
            return false;
        };
        let mut next = HashMap::new();
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        }) {
            for row in rows.flatten() {
                let (cid, title, uris_json, last_mod) = row;
                let project = uris_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                    .and_then(|arr| arr.into_iter().next())
                    .and_then(|uri| {
                        let stripped = uri
                            .trim_start_matches("file://")
                            .trim_end_matches(['/', '\\']);
                        stripped
                            .rsplit(['/', '\\'])
                            .next()
                            .filter(|s| !s.is_empty())
                            .map(percent_decode)
                    });
                let last_modified_ms = last_mod
                    .as_deref()
                    .and_then(parse_rfc3339_ms)
                    .unwrap_or(0);
                next.insert(
                    cid,
                    AntigravityMeta {
                        title: title.filter(|t| !t.trim().is_empty()),
                        project,
                        last_modified_ms,
                    },
                );
            }
        }
        self.meta_cache = next;
        self.meta_sig = Some(sig);
        true
    }
}

fn read_conversation_db(
    db_path: &Path,
    cid: &str,
    meta: Option<&AntigravityMeta>,
) -> Result<Vec<UsageRecord>, String> {
    let conn = open_readonly_sqlite(db_path)?;
    let mut stmt = conn
        .prepare("SELECT idx, hex(metadata) FROM steps WHERE step_type = 15 ORDER BY idx")
        .map_err(|e| format!("prepare steps failed: {e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| format!("query steps failed: {e}"))?;
    let mut out = Vec::new();
    for row_res in rows {
        let (idx, hex_meta) = row_res.map_err(|e| format!("decode step row failed: {e}"))?;
        if let Some(bytes) = decode_hex(&hex_meta) {
            if let Some(rec) = parse_db_step_metadata(&bytes, cid, idx, meta) {
                out.push(rec);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_transcript_line_and_model_switch() {
        let switch = "<USER_SETTINGS_CHANGE>The user changed setting `Model Selection` from None to Gemini Neon (XHigh). No need to comment.</USER_SETTINGS_CHANGE>";
        assert_eq!(extract_model_selection(switch).as_deref(), Some("gemini-neon"));

        // Prompt text containing ' to ' before the settings block must not pollute model name.
        let json_line = serde_json::json!({
            "content": "Please go to production now.\n<USER_SETTINGS_CHANGE>The user changed setting `Model Selection` from None to Claude Sonnet 5.5 (High). No need to comment.</USER_SETTINGS_CHANGE>"
        })
        .to_string();
        assert_eq!(
            extract_model_selection(&json_line).as_deref(),
            Some("claude-sonnet-5.5")
        );

        let line = r#"{"step_index":4,"created_at":"2026-12-30T01:00:00Z","input_tokens":1200,"cache_read_tokens":3800,"output_tokens":450}"#;
        let meta = AntigravityMeta {
            title: Some("Build pet".to_string()),
            project: Some("find-familiar".to_string()),
            last_modified_ms: 0,
        };
        let rec = parse_transcript_line(line, "cid-abc", Some(&meta), Some("gemini-neon")).unwrap();
        assert_eq!(rec.id, "antigravity:cid-abc:4");
        assert_eq!(rec.model, "gemini-neon");
        assert_eq!(rec.tokens.input, 1200);
        assert_eq!(rec.tokens.cache_read, 3800);
        assert_eq!(rec.tokens.output, 450);
        assert_eq!(rec.project.as_deref(), Some("find-familiar"));
    }

    #[test]
    fn percent_decodes_project_names() {
        assert_eq!(percent_decode("my%20cool%20project"), "my cool project");
        assert_eq!(percent_decode("%E4%B8%AD%E6%96%87"), "中文");
    }

    #[test]
    fn decodes_protobuf_step_metadata() {
        fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
            loop {
                let mut b = (v & 0x7f) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                out.push(b);
                if v == 0 {
                    break;
                }
            }
        }
        let mut f1 = Vec::new();
        f1.push(1 << 3);
        encode_varint(1_798_588_800, &mut f1);

        let mut f9 = Vec::new();
        f9.push(1 << 3);
        encode_varint(1525, &mut f9);
        f9.push(2 << 3);
        encode_varint(300, &mut f9);
        f9.push(3 << 3);
        encode_varint(100, &mut f9);
        f9.push(5 << 3);
        encode_varint(600, &mut f9);

        let mut top = Vec::new();
        top.push((1 << 3) | 2);
        encode_varint(f1.len() as u64, &mut top);
        top.extend_from_slice(&f1);
        top.push((9 << 3) | 2);
        encode_varint(f9.len() as u64, &mut top);
        top.extend_from_slice(&f9);

        let rec = parse_db_step_metadata(&top, "cid-db", 7, None).unwrap();
        assert_eq!(rec.id, "antigravity:cid-db:7");
        assert_eq!(rec.model, "gemini-4-hydrogen");
        assert_eq!(rec.tokens.input, 300);
        assert_eq!(rec.tokens.output, 100);
        assert_eq!(rec.tokens.cache_read, 600);
    }
}
