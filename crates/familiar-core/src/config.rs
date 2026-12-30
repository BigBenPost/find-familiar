use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DataPathsConfig {
    pub usage_dock_home: String,
    pub antigravity_home: String,
    pub agy_cli_state_file: String,
    pub cursor_monitor_home: String,
    pub legacy_json_path: String,
    pub custom_quota_command: String,
    pub custom_quota_json_path: String,
    pub custom_usage_json_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageSourcesToggle {
    pub usage_dock_sqlite: bool,
    pub agy_local_live: bool,
    pub cursor_monitor_json: bool,
    pub legacy_usage_json: bool,
    pub custom_usage_json: bool,
}

impl Default for UsageSourcesToggle {
    fn default() -> Self {
        Self {
            usage_dock_sqlite: true,
            agy_local_live: true,
            cursor_monitor_json: true,
            legacy_usage_json: true,
            custom_usage_json: false,
        }
    }
}

fn default_legacy_prefs_version() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

fn default_quota_display_mode() -> String {
    "remaining".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PetPrefs {
    #[serde(default = "default_legacy_prefs_version")]
    pub prefs_version: u32,
    pub language: String,
    pub size: u32,
    pub opacity: f64,
    pub bubble_auto_hide_sec: u32,
    pub sound_set: String,
    pub volume: f64,
    pub turn_cost_bubble: bool,
    pub completion_easter_egg: bool,
    pub window_mode: String,
    pub follow_process_names: Vec<String>,
    pub dock_corner: String,
    pub snap_to_corners: bool,
    pub pinned_x: Option<f64>,
    pub pinned_y: Option<f64>,
    pub pinned_monitor: Option<String>,
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub hide_from_dock: bool,
    pub pat_count: u64,
    pub pack_id: String,
    pub custom_dialogues: Vec<String>,
    pub custom_frames: BTreeMap<String, String>,
    pub quota_provider_mode: String,
    #[serde(default = "default_quota_display_mode")]
    pub quota_display_mode: String,
    pub quota_priority: Vec<String>,
    pub source_filter: String,
    pub timezone: String,
    pub monthly_token_budget_millions: f64,
    pub monthly_usd_budget: f64,
    pub cursor_fallback_usd_limit: f64,
    pub paths: DataPathsConfig,
    pub enabled_usage_sources: UsageSourcesToggle,
}

impl Default for PetPrefs {
    fn default() -> Self {
        let mut custom_frames = BTreeMap::new();
        for slot in ["idle", "thinking", "poke", "grin", "wait", "drag"] {
            custom_frames.insert(slot.to_string(), String::new());
        }
        Self {
            prefs_version: 2,
            language: "auto".to_string(),
            size: 138,
            opacity: 1.0,
            bubble_auto_hide_sec: 8,
            sound_set: "dragon".to_string(),
            volume: 0.65,
            turn_cost_bubble: true,
            completion_easter_egg: true,
            window_mode: "global".to_string(),
            follow_process_names: vec![
                "Antigravity".to_string(),
                "Cursor".to_string(),
                "Code".to_string(),
            ],
            dock_corner: "bottom-right".to_string(),
            snap_to_corners: false,
            pinned_x: None,
            pinned_y: None,
            pinned_monitor: None,
            auto_start: false,
            hide_from_dock: true,
            pat_count: 0,
            pack_id: "dragon-default".to_string(),
            custom_dialogues: Vec::new(),
            custom_frames,
            quota_provider_mode: "auto".to_string(),
            quota_display_mode: default_quota_display_mode(),
            quota_priority: vec![
                "agy_local_rpc".to_string(),
                "agy_cli_bridge".to_string(),
                "cursor_monitor_json".to_string(),
                "custom_command".to_string(),
                "usage_dock_budget".to_string(),
            ],
            source_filter: "all".to_string(),
            timezone: "local".to_string(),
            monthly_token_budget_millions: 0.0,
            monthly_usd_budget: 0.0,
            cursor_fallback_usd_limit: 0.0,
            paths: DataPathsConfig::default(),
            enabled_usage_sources: UsageSourcesToggle::default(),
        }
    }
}

impl PetPrefs {
    pub fn normalize(&mut self) {
        self.size = self.size.clamp(72, 220);
        self.opacity = self.opacity.clamp(0.35, 1.0);
        self.bubble_auto_hide_sec = if self.bubble_auto_hide_sec == 0 {
            0
        } else {
            self.bubble_auto_hide_sec.clamp(3, 60)
        };
        self.volume = self.volume.clamp(0.0, 1.0);
        if !matches!(self.language.as_str(), "auto" | "en" | "zh-CN") {
            self.language = "auto".to_string();
        }
        if !matches!(self.sound_set.as_str(), "dragon" | "boing" | "nya" | "duck" | "off") {
            self.sound_set = "dragon".to_string();
        }
        if !matches!(self.window_mode.as_str(), "global" | "follow") {
            self.window_mode = "global".to_string();
        }
        if !matches!(
            self.dock_corner.as_str(),
            "bottom-right" | "bottom-left" | "top-right" | "top-left"
        ) {
            self.dock_corner = "bottom-right".to_string();
        }
        if !matches!(self.timezone.as_str(), "local" | "UTC" | "SGT") {
            self.timezone = "local".to_string();
        }
        if !matches!(self.quota_display_mode.as_str(), "remaining" | "used") {
            self.quota_display_mode = default_quota_display_mode();
        }
        if self.monthly_token_budget_millions < 0.0 || !self.monthly_token_budget_millions.is_finite() {
            self.monthly_token_budget_millions = 0.0;
        }
        if self.monthly_usd_budget < 0.0 || !self.monthly_usd_budget.is_finite() {
            self.monthly_usd_budget = 0.0;
        }
        if self.cursor_fallback_usd_limit < 0.0 || !self.cursor_fallback_usd_limit.is_finite() {
            self.cursor_fallback_usd_limit = 0.0;
        }
        if self.pack_id.trim().is_empty() {
            self.pack_id = "dragon-default".to_string();
        }
        if self.quota_priority.is_empty() {
            self.quota_priority = vec![
                "agy_local_rpc".to_string(),
                "agy_cli_bridge".to_string(),
                "cursor_monitor_json".to_string(),
                "custom_command".to_string(),
                "usage_dock_budget".to_string(),
            ];
        }
        let has_custom_quota = !self.paths.custom_quota_json_path.trim().is_empty()
            || !self.paths.custom_quota_command.trim().is_empty();
        if has_custom_quota && !self.quota_priority.iter().any(|p| p == "custom_command") {
            if let Some(pos) = self
                .quota_priority
                .iter()
                .position(|p| p == "usage_dock_budget")
            {
                self.quota_priority.insert(pos, "custom_command".to_string());
            } else {
                self.quota_priority.push("custom_command".to_string());
            }
        }
        for slot in ["idle", "thinking", "poke", "grin", "wait", "drag"] {
            self.custom_frames.entry(slot.to_string()).or_default();
        }
    }

    pub fn load_from(path: &Path) -> Self {
        let raw = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut prefs = Self::default();
                prefs.normalize();
                return prefs;
            }
            Err(_) => {
                backup_corrupt_prefs(path);
                let mut prefs = Self::default();
                prefs.normalize();
                return prefs;
            }
        };
        let cleaned = raw.trim_start_matches('\u{feff}');
        let mut migrated = false;
        let mut prefs = match serde_json::from_str::<PetPrefs>(cleaned) {
            Ok(mut p) => {
                // One-time v1 -> v2 migration: adopt free movement and multi-source default
                // while preserving patCount, customDialogues, customFrames, and explicit v2+ choices.
                if p.prefs_version < 2 {
                    if p.source_filter == "antigravity" {
                        p.source_filter = "all".to_string();
                    }
                    if p.snap_to_corners {
                        p.snap_to_corners = false;
                    }
                    p.prefs_version = 2;
                    migrated = true;
                }
                p
            }
            Err(_) => {
                backup_corrupt_prefs(path);
                Self::default()
            }
        };
        prefs.normalize();
        if migrated {
            let _ = prefs.save_to(path);
        }
        prefs
    }

    pub fn save_to(&mut self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        self.normalize();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let payload = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(payload.as_bytes())?;
            f.sync_all()?;
        }
        if let Err(err) = atomic_replace_file(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

fn backup_corrupt_prefs(path: &Path) {
    if !path.exists() {
        return;
    }
    let bad = path.with_extension("json.bad");
    let _ = atomic_replace_file(path, &bad);
}

#[cfg(target_os = "windows")]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    let to_wide = |p: &Path| -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    };
    let src_w = to_wide(src);
    let dst_w = to_wide(dst);
    let ok = unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "windows"))]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

pub fn default_config_dir() -> PathBuf {
    if let Some(dir) = dirs::config_dir() {
        return dir.join("find-familiar");
    }
    home_dir().join(".find-familiar")
}

pub fn default_prefs_path() -> PathBuf {
    default_config_dir().join("prefs.json")
}

pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(trimmed)
}

pub fn resolve_usage_dock_db(configured: &str) -> PathBuf {
    if !configured.trim().is_empty() {
        let p = expand_tilde(configured);
        if p.extension().is_some_and(|e| e == "db") {
            return p;
        }
        return p.join("usage.db");
    }
    for env_key in [
        "AGENT_USAGE_DOCK_HOME",
        "AGY_TOKEN_TRACKER_HOME",
        "AGY_TOKEN_MONITOR_HOME",
    ] {
        if let Ok(val) = std::env::var(env_key) {
            if !val.trim().is_empty() {
                return expand_tilde(&val).join("usage.db");
            }
        }
    }
    home_dir().join(".agent-usage-dock").join("usage.db")
}

pub fn resolve_antigravity_home(configured: &str) -> PathBuf {
    if !configured.trim().is_empty() {
        return expand_tilde(configured);
    }
    if let Ok(val) = std::env::var("ANTIGRAVITY_HOME") {
        if !val.trim().is_empty() {
            return expand_tilde(&val);
        }
    }
    home_dir().join(".gemini").join("antigravity")
}

pub fn resolve_cursor_monitor_file(configured: &str) -> PathBuf {
    if !configured.trim().is_empty() {
        let p = expand_tilde(configured);
        if p.extension().is_some_and(|e| e == "json") {
            return p;
        }
        return p.join("usage.json");
    }
    if let Ok(val) = std::env::var("CURSOR_USAGE_MONITOR_HOME") {
        if !val.trim().is_empty() {
            return expand_tilde(&val).join("usage.json");
        }
    }
    home_dir().join(".cursor-usage-monitor").join("usage.json")
}

pub fn resolve_legacy_json_file(configured: &str) -> PathBuf {
    if !configured.trim().is_empty() {
        let p = expand_tilde(configured);
        if p.extension().is_some_and(|e| e == "json") {
            return p;
        }
        return p.join("usage.json");
    }
    if let Ok(val) = std::env::var("AI_USAGE_MONITOR_HOME") {
        if !val.trim().is_empty() {
            return expand_tilde(&val).join("usage.json");
        }
    }
    home_dir().join(".ai-usage-monitor").join("usage.json")
}

pub fn resolve_agy_cli_state_file(configured: &str) -> PathBuf {
    if !configured.trim().is_empty() {
        return expand_tilde(configured);
    }
    if let Ok(val) = std::env::var("FIND_FAMILIAR_AGY_CLI_STATE") {
        if !val.trim().is_empty() {
            return expand_tilde(&val);
        }
    }
    default_config_dir().join("agy-cli-state.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_roundtrips_prefs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        let mut p = PetPrefs {
            size: 500,
            opacity: 0.1,
            bubble_auto_hide_sec: 2,
            sound_set: "invalid".to_string(),
            dock_corner: "center".to_string(),
            pat_count: 42,
            ..Default::default()
        };
        p.save_to(&path).unwrap();

        let loaded = PetPrefs::load_from(&path);
        assert_eq!(loaded.size, 220);
        assert!((loaded.opacity - 0.35).abs() < 1e-6);
        assert_eq!(loaded.bubble_auto_hide_sec, 3);
        assert_eq!(loaded.sound_set, "dragon");
        assert_eq!(loaded.dock_corner, "bottom-right");
        assert_eq!(loaded.pat_count, 42);
    }
}
