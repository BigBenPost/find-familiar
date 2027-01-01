mod platform;

use chrono::Utc;
use familiar_core::config::{default_config_dir, default_prefs_path, expand_tilde, PetPrefs};
use familiar_core::models::{DailyTokensReport, TelemetrySnapshot};
use familiar_core::pack::{list_packs, load_pack_from_dir, CharacterPack, CharacterPackSummary};
use familiar_core::state_machine::{
    interpolate_dialogue, pack_dialogue_is_applicable, resolve_pack_dialogue_template,
    PetStateMachine, PetVisualState, PokeOutcome,
};
use familiar_core::TelemetryHub;
use platform::{
    corner_position, find_host_window, hide_window_native, is_primary_mouse_button_down,
    magnetic_corner_snap, nearest_corner, set_window_frame_atomic, show_window_no_activate,
    start_window_drag, system_prefers_zh, HostRect, HostWindowState,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Monitor, PhysicalPosition,
    PhysicalSize, Position, Size, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const EMBEDDED_DRAGON_PACK_JSON: &str =
    include_str!("../../assets/packs/dragon-default/pack.json");

struct EngineState {
    prefs: PetPrefs,
    prefs_path: PathBuf,
    state_machine: PetStateMachine,
    pack: CharacterPack,
    pack_root_dir: Option<PathBuf>,
    packs_roots: Vec<PathBuf>,
    last_snapshot: Option<TelemetrySnapshot>,
    last_visual: Option<PetVisualState>,
    pack_dialogue_cursor: usize,
    custom_dialogue_cursor: usize,
    dialogue_turn_count: usize,
    demo_mode: bool,
}

#[derive(Debug, Clone)]
struct RepositionInput {
    size: u32,
    window_mode: String,
    follow_process_names: Vec<String>,
    dock_corner: String,
    snap_to_corners: bool,
    pinned_x: Option<f64>,
    pinned_y: Option<f64>,
    pinned_monitor: Option<String>,
}

impl EngineState {
    fn reposition_input(&self) -> RepositionInput {
        RepositionInput {
            size: self.prefs.size,
            window_mode: self.prefs.window_mode.clone(),
            follow_process_names: self.prefs.follow_process_names.clone(),
            dock_corner: self.prefs.dock_corner.clone(),
            snap_to_corners: self.prefs.snap_to_corners,
            pinned_x: self.prefs.pinned_x,
            pinned_y: self.prefs.pinned_y,
            pinned_monitor: self.prefs.pinned_monitor.clone(),
        }
    }
}

#[derive(Default)]
struct BubbleGate {
    generation: AtomicU64,
    visible: AtomicBool,
    last_height_bits: AtomicU64,
}

impl BubbleGate {
    fn begin_show(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn mark_hidden(&self) -> u64 {
        self.visible.store(false, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn is_visible(&self) -> bool {
        self.visible.load(Ordering::SeqCst)
    }

    fn set_height(&self, height: f64) {
        self.last_height_bits
            .store(height.clamp(72.0, 480.0).to_bits(), Ordering::SeqCst);
    }

    fn last_height(&self) -> f64 {
        let bits = self.last_height_bits.load(Ordering::SeqCst);
        if bits == 0 {
            220.0
        } else {
            f64::from_bits(bits).clamp(72.0, 480.0)
        }
    }

    fn allow_present(&self, generation: Option<u64>, resize_only: bool) -> bool {
        let current = self.generation.load(Ordering::SeqCst);
        if generation.is_some_and(|g| g != current) {
            return false;
        }
        if resize_only {
            self.visible.load(Ordering::SeqCst)
        } else {
            self.visible.store(true, Ordering::SeqCst);
            true
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BubbleCommandPayload {
    kind: String, // "quota" | "dialogue" | "turn-end"
    dialogue: Option<String>,
    turn_end_event: Option<familiar_core::state_machine::TurnEndEvent>,
    reset_timer: Option<bool>,
    #[serde(default)]
    generation: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapPayload {
    prefs: PetPrefs,
    pack: CharacterPack,
    pack_root_dir: Option<String>,
    available_packs: Vec<CharacterPackSummary>,
    snapshot: TelemetrySnapshot,
    visual_state: PetVisualState,
    demo_mode: bool,
    supports_hide_from_dock: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PackChangedPayload {
    pack: CharacterPack,
    pack_root_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TelemetryUpdatePayload {
    snapshot: TelemetrySnapshot,
    visual_state: PetVisualState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PokeResponse {
    outcome: PokeOutcome,
    visual_state: PetVisualState,
    pat_count: u64,
    dialogue: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapResponse {
    snapped: bool,
    still_dragging: bool,
    prefs: PetPrefs,
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn embedded_default_pack() -> CharacterPack {
    serde_json::from_str::<CharacterPack>(EMBEDDED_DRAGON_PACK_JSON)
        .expect("embedded dragon-default pack.json must be valid")
}

fn user_packs_root() -> PathBuf {
    default_config_dir().join("packs")
}

fn resolve_packs_roots(app: &AppHandle) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    // 1. User custom packs under config dir
    roots.push(user_packs_root());
    // 2. Bundled resources in release builds
    if let Ok(res_dir) = app.path().resource_dir() {
        roots.push(res_dir.join("assets").join("packs"));
        roots.push(res_dir.join("packs"));
    }
    // 3. Dev repo checkout relative to cwd
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("assets").join("packs"));
        if let Some(parent) = cwd.parent() {
            roots.push(parent.join("assets").join("packs"));
        }
    }
    roots
}

fn load_active_pack_with_dir(
    packs_roots: &[PathBuf],
    pack_id: &str,
) -> (CharacterPack, Option<PathBuf>) {
    let user_root = packs_roots.first();
    for root in packs_roots {
        let candidate = root.join(pack_id);
        if let Ok(pack) = load_pack_from_dir(&candidate) {
            let is_user_pack = user_root.is_some_and(|u| u == root);
            let root_dir = if is_user_pack || pack.id != "dragon-default" {
                Some(candidate)
            } else {
                None
            };
            return (pack, root_dir);
        }
    }
    for root in packs_roots {
        let fallback = root.join("dragon-default");
        if let Ok(pack) = load_pack_from_dir(&fallback) {
            return (pack, None);
        }
    }
    (embedded_default_pack(), None)
}

fn list_available_packs(packs_roots: &[PathBuf]) -> Vec<CharacterPackSummary> {
    let mut list = list_packs(packs_roots);
    if !list.iter().any(|p| p.id == "dragon-default") {
        let def = embedded_default_pack();
        list.push(CharacterPackSummary {
            id: def.id,
            name: def.name,
            author: def.author,
            license: def.license,
            root_dir: String::new(),
        });
        list.sort_by(|a, b| a.id.cmp(&b.id));
    }
    list
}

fn grant_asset_scopes(app: &AppHandle, prefs: &PetPrefs, pack_root_dir: Option<&Path>) {
    let scope = app.asset_protocol_scope();
    for raw_path in prefs.custom_frames.values() {
        let trimmed = raw_path.trim();
        if !trimmed.is_empty() {
            let p = expand_tilde(trimmed);
            let _ = scope.allow_file(&p);
        }
    }
    if let Some(dir) = pack_root_dir {
        let _ = scope.allow_directory(dir, true);
    }
}

fn monitor_identity_key(m: &Monitor) -> String {
    let wa = m.work_area();
    let name = m.name().map(String::as_str).unwrap_or("monitor");
    format!(
        "{name}@{},{},{}x{}",
        wa.position.x, wa.position.y, wa.size.width, wa.size.height
    )
}

fn monitor_to_logical_rect(m: &Monitor) -> HostRect {
    let scale = m.scale_factor();
    let wa = m.work_area();
    HostRect {
        x: wa.position.x as f64 / scale,
        y: wa.position.y as f64 / scale,
        width: wa.size.width as f64 / scale,
        height: wa.size.height as f64 / scale,
        is_physical: false,
    }
}

fn monitor_contains_logical_point(m: &Monitor, x: f64, y: f64) -> bool {
    let r = monitor_to_logical_rect(m);
    x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height
}

fn monitor_contains_physical_point(m: &Monitor, px: f64, py: f64) -> bool {
    let wa = m.work_area();
    let x0 = wa.position.x as f64;
    let y0 = wa.position.y as f64;
    let x1 = x0 + wa.size.width as f64;
    let y1 = y0 + wa.size.height as f64;
    px >= x0 && px <= x1 && py >= y0 && py <= y1
}

fn select_monitor_for_logical(
    window: &WebviewWindow,
    preferred_name: Option<&str>,
    target_point: Option<(f64, f64)>,
) -> Option<Monitor> {
    if let Ok(monitors) = window.available_monitors() {
        if let Some((px, py)) = target_point {
            if let Some(found) = monitors
                .iter()
                .find(|m| monitor_contains_logical_point(m, px, py))
            {
                return Some(found.clone());
            }
        }
        if let Some(name) = preferred_name {
            if !name.is_empty() {
                if let Some(found) = monitors
                    .iter()
                    .find(|m| monitor_identity_key(m) == name)
                    .or_else(|| monitors.iter().find(|m| m.name().is_some_and(|n| n == name)))
                {
                    return Some(found.clone());
                }
            }
        }
    }
    window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten())
}

fn scale_for_physical_rect(window: &WebviewWindow, area: HostRect) -> f64 {
    let cx = area.x + area.width / 2.0;
    let cy = area.y + area.height / 2.0;
    if let Ok(monitors) = window.available_monitors() {
        if let Some(found) = monitors
            .iter()
            .find(|m| monitor_contains_physical_point(m, cx, cy))
        {
            return found.scale_factor();
        }
    }
    window.scale_factor().unwrap_or(1.0)
}

#[cfg(not(target_os = "windows"))]
fn monitor_work_area(window: &WebviewWindow) -> Option<HostRect> {
    let m = select_monitor_for_logical(window, None, None)?;
    Some(monitor_to_logical_rect(&m))
}

fn compute_pet_dimensions(size: u32) -> (f64, f64) {
    let s = size as f64;
    (s + 40.0, s + 56.0)
}

fn apply_dock_visibility(app: &AppHandle, hide_from_dock: bool) {
    #[cfg(target_os = "macos")]
    {
        let policy = if hide_from_dock {
            tauri::ActivationPolicy::Accessory
        } else {
            tauri::ActivationPolicy::Regular
        };
        let _ = app.set_activation_policy(policy);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, hide_from_dock);
    }
}

/// Lock-free window positioning: pet window stays fixed at collapsed size so bubble toggles never move it.
fn reposition_pet_window_lockfree(app: &AppHandle, input: &RepositionInput) {
    let Some(win) = app.get_webview_window("pet") else {
        return;
    };
    let (w, h) = compute_pet_dimensions(input.size);

    let target_area = if input.window_mode == "follow" {
        let host = find_host_window(&input.follow_process_names);
        match host.state {
            HostWindowState::Visible => host.rect,
            HostWindowState::HiddenOrMinimized => {
                if win.is_visible().unwrap_or(false) {
                    let _ = hide_window_native(&win);
                }
                if let Some(gate) = app.try_state::<BubbleGate>() {
                    gate.mark_hidden();
                }
                if let Some(bubble) = app.get_webview_window("bubble") {
                    let _ = hide_window_native(&bubble);
                }
                let _ = app.emit("familiar://bubble-hidden", ());
                return;
            }
            HostWindowState::Stopped => {
                select_monitor_for_logical(&win, input.pinned_monitor.as_deref(), None)
                    .map(|m| monitor_to_logical_rect(&m))
            }
        }
    } else if !input.snap_to_corners {
        let target_pt = input.pinned_x.zip(input.pinned_y);
        select_monitor_for_logical(&win, input.pinned_monitor.as_deref(), target_pt)
            .map(|m| monitor_to_logical_rect(&m))
    } else {
        select_monitor_for_logical(&win, input.pinned_monitor.as_deref(), None)
            .map(|m| monitor_to_logical_rect(&m))
    };

    let Some(area) = target_area else {
        if !win.is_visible().unwrap_or(true) && !show_window_no_activate(&win) {
            let _ = win.show();
        }
        return;
    };

    if area.is_physical {
        let scale = scale_for_physical_rect(&win, area);
        let phys_w = (w * scale).round();
        let phys_h = (h * scale).round();
        let (x, y) = corner_position(area, phys_w, phys_h, &input.dock_corner, 14.0 * scale);

        let need_size = win
            .outer_size()
            .map(|s| {
                (s.width as f64 - phys_w).abs() >= 1.0 || (s.height as f64 - phys_h).abs() >= 1.0
            })
            .unwrap_or(true);
        let need_pos = win
            .outer_position()
            .map(|p| (p.x as f64 - x).abs() >= 1.0 || (p.y as f64 - y).abs() >= 1.0)
            .unwrap_or(true);
        if (need_size || need_pos) && !set_window_frame_atomic(&win, x, y, phys_w, phys_h, true) {
            if need_size {
                let _ = win.set_size(Size::Physical(PhysicalSize {
                    width: phys_w.max(1.0) as u32,
                    height: phys_h.max(1.0) as u32,
                }));
            }
            if need_pos {
                let _ = win.set_position(Position::Physical(PhysicalPosition {
                    x: x.round() as i32,
                    y: y.round() as i32,
                }));
            }
        }
    } else {
        let scale = win.scale_factor().unwrap_or(1.0);
        let (x, y) = if input.snap_to_corners || input.window_mode == "follow" {
            corner_position(area, w, h, &input.dock_corner, 14.0)
        } else if let (Some(px), Some(py)) = (input.pinned_x, input.pinned_y) {
            let clamped_x = px.clamp(area.x, (area.x + area.width - w).max(area.x));
            let clamped_y = py.clamp(area.y, (area.y + area.height - h).max(area.y));
            (clamped_x, clamped_y)
        } else {
            corner_position(area, w, h, &input.dock_corner, 14.0)
        };

        let need_size = win
            .outer_size()
            .map(|s| {
                ((s.width as f64 / scale) - w).abs() >= 1.0
                    || ((s.height as f64 / scale) - h).abs() >= 1.0
            })
            .unwrap_or(true);
        let need_pos = win
            .outer_position()
            .map(|p| {
                ((p.x as f64 / scale) - x).abs() >= 1.0
                    || ((p.y as f64 / scale) - y).abs() >= 1.0
            })
            .unwrap_or(true);

        if (need_size || need_pos) && !set_window_frame_atomic(&win, x, y, w, h, false) {
            if need_size {
                let _ = win.set_size(Size::Logical(LogicalSize { width: w, height: h }));
            }
            if need_pos {
                let _ = win.set_position(Position::Logical(LogicalPosition { x, y }));
            }
        }
    }

    // Show without activating so focus is never stolen.
    if !win.is_visible().unwrap_or(true) && !show_window_no_activate(&win) {
        let _ = win.show();
    }

    // Keep any visible detached bubble anchored to the pet when the pet moves programmatically
    // (e.g., follow-host tracking, resize, or corner changes).
    if let Some(gate) = app.try_state::<BubbleGate>() {
        if gate.is_visible() {
            if let Some(bubble) = app.get_webview_window("bubble") {
                position_bubble_near_pet(&win, &bubble, gate.last_height(), &input.dock_corner);
            }
        }
    }
}

fn select_dialogue_line(state: &mut EngineState, lang: &str, advance: bool) -> String {
    let locale_key = if lang.starts_with("zh") { "zh-CN" } else { "en" };
    let pack_pool: Vec<String> = state
        .pack
        .dialogues
        .get(locale_key)
        .or_else(|| state.pack.dialogues.get("en"))
        .cloned()
        .unwrap_or_default();

    let use_custom = !state.prefs.custom_dialogues.is_empty()
        && (state.dialogue_turn_count % 3 == 0);

    let template = if use_custom {
        let idx = state.custom_dialogue_cursor % state.prefs.custom_dialogues.len();
        if advance {
            state.custom_dialogue_cursor = state.custom_dialogue_cursor.wrapping_add(1);
        }
        state.prefs.custom_dialogues[idx].clone()
    } else if !pack_pool.is_empty() {
        let len = pack_pool.len();
        let start = state.pack_dialogue_cursor % len;
        let mut chosen_offset = 0usize;
        for offset in 0..len {
            let candidate = &pack_pool[(start + offset) % len];
            if pack_dialogue_is_applicable(candidate, state.last_snapshot.as_ref()) {
                chosen_offset = offset;
                break;
            }
        }
        let chosen_idx = (start + chosen_offset) % len;
        if advance {
            state.pack_dialogue_cursor = state
                .pack_dialogue_cursor
                .wrapping_add(chosen_offset + 1);
        }
        let raw_template = &pack_pool[chosen_idx];
        resolve_pack_dialogue_template(
            &state.pack,
            locale_key,
            raw_template,
            state.last_snapshot.as_ref(),
            &state.prefs,
        )
        .to_string()
    } else {
        "Quota {quota_primary} · Today {tokens_today}".to_string()
    };

    if advance {
        state.dialogue_turn_count = state.dialogue_turn_count.wrapping_add(1);
    }

    interpolate_dialogue(&template, state.last_snapshot.as_ref(), &state.prefs)
}

fn apply_client_prefs_patch(server: &mut PetPrefs, incoming: PetPrefs) {
    let mut next = incoming;
    // Never overwrite server-owned counters, pinned window positions, or custom shell command
    // via generic prefs IPC.
    next.pat_count = server.pat_count;
    next.pinned_x = server.pinned_x;
    next.pinned_y = server.pinned_y;
    next.pinned_monitor = server.pinned_monitor.clone();
    next.paths.custom_quota_command = server.paths.custom_quota_command.clone();
    next.normalize();
    *server = next;
}

fn is_zh_language(lang: &str) -> bool {
    if lang == "zh-CN" {
        return true;
    }
    if lang == "en" {
        return false;
    }
    if let Some(os_zh) = system_prefers_zh() {
        return os_zh;
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            if val.to_ascii_lowercase().starts_with("zh") {
                return true;
            }
        }
    }
    false
}

fn build_tray_menu(app: &AppHandle, lang: &str) -> Result<Menu<tauri::Wry>, tauri::Error> {
    let zh = is_zh_language(lang);
    let show_bubble = MenuItem::with_id(
        app,
        "show_bubble",
        if zh { "显示额度气泡" } else { "Show Quota Bubble" },
        true,
        None::<&str>,
    )?;
    let open_card = MenuItem::with_id(
        app,
        "open_card",
        if zh { "打开状态卡片" } else { "Open Telemetry Card" },
        true,
        None::<&str>,
    )?;
    let open_heatmap = MenuItem::with_id(
        app,
        "open_heatmap",
        if zh { "每日 Token 热力图" } else { "Daily Token Heatmap" },
        true,
        None::<&str>,
    )?;
    let open_settings = MenuItem::with_id(
        app,
        "open_settings",
        if zh { "设置" } else { "Settings" },
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        if zh { "退出 Find Familiar" } else { "Quit Find Familiar" },
        true,
        None::<&str>,
    )?;

    Menu::with_items(
        app,
        &[&show_bubble, &open_card, &open_heatmap, &open_settings, &quit],
    )
}

#[tauri::command]
async fn get_bootstrap(app: AppHandle) -> Result<BootstrapPayload, String> {
    let app_clone = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state_lock = app_clone.state::<Mutex<EngineState>>();
        let hub_lock = app_clone.state::<Mutex<TelemetryHub>>();
        let os_autostart = app_clone.autolaunch().is_enabled().ok();

        let (prefs_for_refresh, cached_snap) = {
            let mut state = state_lock.lock().map_err(|e| e.to_string())?;
            if let Some(enabled) = os_autostart {
                state.prefs.auto_start = enabled;
            }
            (state.prefs.clone(), state.last_snapshot.clone())
        };

        let now = now_ms();
        let snapshot = if let Some(s) = cached_snap {
            s
        } else {
            let mut hub = hub_lock.lock().map_err(|e| e.to_string())?;
            hub.refresh(&prefs_for_refresh, now)
        };

        let (payload, repo_input) = {
            let mut guard = state_lock.lock().map_err(|e| e.to_string())?;
            let state = &mut *guard;
            state.last_snapshot = Some(snapshot.clone());
            let visual = state.state_machine.evaluate(
                now,
                Some(&snapshot),
                &state.pack.states,
                state.prefs.turn_cost_bubble,
                state.prefs.completion_easter_egg,
            );
            state.last_visual = Some(visual.clone());
            let available_packs = list_available_packs(&state.packs_roots);
            let payload = BootstrapPayload {
                prefs: state.prefs.clone(),
                pack: state.pack.clone(),
                pack_root_dir: state
                    .pack_root_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string()),
                available_packs,
                snapshot,
                visual_state: visual,
                demo_mode: state.demo_mode,
                supports_hide_from_dock: cfg!(target_os = "macos"),
            };
            (payload, state.reposition_input())
        };

        reposition_pet_window_lockfree(&app_clone, &repo_input);
        Ok(payload)
    })
    .await
    .map_err(|e| format!("bootstrap task failed: {e}"))?
}

#[tauri::command]
fn refresh_telemetry(
    app: AppHandle,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
    hub_lock: tauri::State<'_, Mutex<TelemetryHub>>,
) -> Result<TelemetryUpdatePayload, String> {
    let prefs = {
        let state = state_lock.lock().map_err(|e| e.to_string())?;
        state.prefs.clone()
    };
    let now = now_ms();
    let snapshot = {
        let mut hub = hub_lock.lock().map_err(|e| e.to_string())?;
        hub.refresh(&prefs, now)
    };

    let payload = {
        let mut guard = state_lock.lock().map_err(|e| e.to_string())?;
        let state = &mut *guard;
        let visual = state.state_machine.evaluate(
            now,
            Some(&snapshot),
            &state.pack.states,
            state.prefs.turn_cost_bubble,
            state.prefs.completion_easter_egg,
        );
        state.last_snapshot = Some(snapshot.clone());
        state.last_visual = Some(visual.clone());
        TelemetryUpdatePayload {
            snapshot,
            visual_state: visual,
        }
    };

    let _ = app.emit("familiar://telemetry", &payload);
    Ok(payload)
}

#[tauri::command]
fn poke_pet(
    lang: String,
    show_dialogue: Option<bool>,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
) -> Result<PokeResponse, String> {
    let mut state = state_lock.lock().map_err(|e| e.to_string())?;
    let now = now_ms();
    let enable_easter_egg = state.prefs.completion_easter_egg;
    let enable_turn_cost = state.prefs.turn_cost_bubble;
    let pack_states = state.pack.states.clone();

    let outcome = state.state_machine.on_poke(now, &pack_states, enable_easter_egg);
    state.prefs.pat_count = state.prefs.pat_count.saturating_add(1);
    let prefs_path = state.prefs_path.clone();
    let _ = state.prefs.save_to(&prefs_path);

    let snap_ref = state.last_snapshot.clone();
    let visual = state.state_machine.evaluate(
        now,
        snap_ref.as_ref(),
        &pack_states,
        enable_turn_cost,
        enable_easter_egg,
    );
    state.last_visual = Some(visual.clone());

    let advance = show_dialogue.unwrap_or(true);
    let dialogue = select_dialogue_line(&mut state, &lang, advance);

    Ok(PokeResponse {
        outcome,
        visual_state: visual,
        pat_count: state.prefs.pat_count,
        dialogue,
    })
}

#[tauri::command]
fn get_daily_tokens(
    days: usize,
    source_filter: Option<String>,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
    hub_lock: tauri::State<'_, Mutex<TelemetryHub>>,
) -> Result<DailyTokensReport, String> {
    let prefs = {
        let state = state_lock.lock().map_err(|e| e.to_string())?;
        state.prefs.clone()
    };
    let now = now_ms();
    let mut hub = hub_lock.lock().map_err(|e| e.to_string())?;
    Ok(hub.daily_report(&prefs, days, source_filter.as_deref(), now))
}

#[tauri::command]
fn update_prefs(
    app: AppHandle,
    prefs: PetPrefs,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
) -> Result<PetPrefs, String> {
    let (prev_auto_start, prev_hide_from_dock, prev_pack_id, prev_lang) = {
        let state = state_lock.lock().map_err(|e| e.to_string())?;
        (
            state.prefs.auto_start,
            state.prefs.hide_from_dock,
            state.prefs.pack_id.clone(),
            state.prefs.language.clone(),
        )
    };

    // Apply autostart to the OS FIRST and fail loudly if the OS rejects it.
    let mut desired_auto_start = prefs.auto_start;
    if desired_auto_start != prev_auto_start {
        let autolaunch = app.autolaunch();
        let res = if desired_auto_start {
            autolaunch.enable()
        } else {
            autolaunch.disable()
        };
        if let Err(err) = res {
            return Err(format!("Failed to update launch-at-login: {err}"));
        }
        desired_auto_start = autolaunch.is_enabled().unwrap_or(desired_auto_start);
    }

    let (saved_prefs, repo_input, pack_event, pack_root_dir, lang_changed, dock_changed) = {
        let mut state = state_lock.lock().map_err(|e| e.to_string())?;
        let mut incoming = prefs;
        incoming.auto_start = desired_auto_start;
        let pack_changed = incoming.pack_id != prev_pack_id;
        let lang_changed = incoming.language != prev_lang;
        let dock_changed = incoming.hide_from_dock != prev_hide_from_dock;

        apply_client_prefs_patch(&mut state.prefs, incoming);
        let prefs_path = state.prefs_path.clone();
        state.prefs.save_to(&prefs_path).map_err(|e| e.to_string())?;

        let mut pack_event = None;
        if pack_changed {
            let (new_pack, new_root) =
                load_active_pack_with_dir(&state.packs_roots, &state.prefs.pack_id);
            state.pack = new_pack.clone();
            state.pack_root_dir = new_root.clone();
            pack_event = Some(PackChangedPayload {
                pack: new_pack,
                pack_root_dir: new_root.map(|p| p.to_string_lossy().to_string()),
            });
        }

        (
            state.prefs.clone(),
            state.reposition_input(),
            pack_event,
            state.pack_root_dir.clone(),
            lang_changed,
            dock_changed,
        )
    };

    grant_asset_scopes(&app, &saved_prefs, pack_root_dir.as_deref());
    if dock_changed {
        apply_dock_visibility(&app, saved_prefs.hide_from_dock);
    }
    reposition_pet_window_lockfree(&app, &repo_input);

    if lang_changed {
        if let Some(tray) = app.tray_by_id("main-tray") {
            if let Ok(menu) = build_tray_menu(&app, &saved_prefs.language) {
                let _ = tray.set_menu(Some(menu));
            }
        }
    }
    if let Some(ev) = pack_event {
        let _ = app.emit("familiar://pack-changed", &ev);
    }
    let _ = app.emit("familiar://prefs-changed", &saved_prefs);
    Ok(saved_prefs)
}

#[tauri::command]
async fn set_custom_quota_command(
    window: WebviewWindow,
    app: AppHandle,
    command: String,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
) -> Result<PetPrefs, String> {
    if window.label() != "settings" {
        return Err("Only the Settings window may configure customQuotaCommand".to_string());
    }
    let trimmed = command.trim().to_string();
    if !trimmed.is_empty() {
        let app_clone = app.clone();
        let cmd_preview = trimmed.clone();
        let confirmed = tauri::async_runtime::spawn_blocking(move || {
            app_clone
                .dialog()
                .message(format!(
                    "Allow Find Familiar to execute this shell command periodically for quota data?\n\n{cmd_preview}"
                ))
                .title("Confirm Custom Quota Command")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancel)
                .blocking_show()
        })
        .await
        .map_err(|e| format!("Confirmation dialog failed: {e}"))?;

        if !confirmed {
            let state = state_lock.lock().map_err(|e| e.to_string())?;
            return Ok(state.prefs.clone());
        }
    }

    let saved = {
        let mut state = state_lock.lock().map_err(|e| e.to_string())?;
        state.prefs.paths.custom_quota_command = trimmed;
        let prefs_path = state.prefs_path.clone();
        state.prefs.save_to(&prefs_path).map_err(|e| e.to_string())?;
        state.prefs.clone()
    };

    let _ = app.emit("familiar://prefs-changed", &saved);
    Ok(saved)
}

#[tauri::command]
fn set_quota_provider(
    app: AppHandle,
    mode: String,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
    hub_lock: tauri::State<'_, Mutex<TelemetryHub>>,
) -> Result<TelemetryUpdatePayload, String> {
    let prefs = {
        let mut state = state_lock.lock().map_err(|e| e.to_string())?;
        state.prefs.quota_provider_mode = mode;
        let prefs_path = state.prefs_path.clone();
        state.prefs.save_to(&prefs_path).map_err(|e| e.to_string())?;
        state.prefs.clone()
    };
    let _ = app.emit("familiar://prefs-changed", &prefs);

    let now = now_ms();
    let snapshot = {
        let mut hub = hub_lock.lock().map_err(|e| e.to_string())?;
        hub.refresh(&prefs, now)
    };

    let payload = {
        let mut guard = state_lock.lock().map_err(|e| e.to_string())?;
        let state = &mut *guard;
        let visual = state.state_machine.evaluate(
            now,
            Some(&snapshot),
            &state.pack.states,
            state.prefs.turn_cost_bubble,
            state.prefs.completion_easter_egg,
        );
        state.last_snapshot = Some(snapshot.clone());
        state.last_visual = Some(visual.clone());
        TelemetryUpdatePayload {
            snapshot,
            visual_state: visual,
        }
    };

    let _ = app.emit("familiar://telemetry", &payload);
    Ok(payload)
}

fn compute_bubble_frame(
    pet_rect: HostRect,
    area: HostRect,
    bubble_w: f64,
    bubble_h: f64,
    dock_corner: &str,
    gap: f64,
    margin: f64,
) -> (f64, f64) {
    let raw_x = if dock_corner.ends_with("left") {
        pet_rect.x
    } else {
        pet_rect.x + pet_rect.width - bubble_w
    };
    let bx = raw_x.clamp(
        area.x + margin,
        (area.x + area.width - bubble_w - margin).max(area.x + margin),
    );

    let prefer_below = dock_corner.starts_with("top");
    let above_y = pet_rect.y - bubble_h - gap;
    let below_y = pet_rect.y + pet_rect.height + gap;
    let raw_y = if prefer_below {
        if below_y + bubble_h <= area.y + area.height - margin {
            below_y
        } else {
            above_y
        }
    } else if above_y >= area.y + margin {
        above_y
    } else {
        below_y
    };
    let by = raw_y.clamp(
        area.y + margin,
        (area.y + area.height - bubble_h - margin).max(area.y + margin),
    );
    (bx, by)
}

#[tauri::command]
fn dispatch_bubble(
    app: AppHandle,
    mut payload: BubbleCommandPayload,
    bubble_gate: tauri::State<'_, BubbleGate>,
) -> Result<(), String> {
    payload.generation = Some(bubble_gate.begin_show());
    let _ = app.emit("familiar://bubble-command", &payload);
    Ok(())
}

fn position_bubble_near_pet(
    pet: &WebviewWindow,
    bubble: &WebviewWindow,
    bubble_h: f64,
    dock_corner: &str,
) {
    let (Ok(pos), Ok(size)) = (pet.outer_position(), pet.outer_size()) else {
        return;
    };

    let bubble_w = 336.0;
    let bubble_h = bubble_h.clamp(72.0, 480.0);

    #[cfg(target_os = "windows")]
    {
        let pet_phys = HostRect {
            x: pos.x as f64,
            y: pos.y as f64,
            width: size.width as f64,
            height: size.height as f64,
            is_physical: true,
        };
        let pet_cx = pet_phys.x + pet_phys.width / 2.0;
        let pet_cy = pet_phys.y + pet_phys.height / 2.0;
        let dest_monitor = pet
            .available_monitors()
            .ok()
            .and_then(|ms| {
                ms.into_iter()
                    .find(|m| monitor_contains_physical_point(m, pet_cx, pet_cy))
            })
            .or_else(|| pet.current_monitor().ok().flatten())
            .or_else(|| pet.primary_monitor().ok().flatten());
        let dest_scale = dest_monitor
            .as_ref()
            .map(|m| m.scale_factor())
            .unwrap_or_else(|| pet.scale_factor().unwrap_or(1.0));
        let area = dest_monitor
            .map(|m| {
                let wa = m.work_area();
                HostRect {
                    x: wa.position.x as f64,
                    y: wa.position.y as f64,
                    width: wa.size.width as f64,
                    height: wa.size.height as f64,
                    is_physical: true,
                }
            })
            .unwrap_or(HostRect {
                x: 0.0,
                y: 0.0,
                width: (1920.0 * dest_scale).round(),
                height: (1080.0 * dest_scale).round(),
                is_physical: true,
            });
        let phys_w = (bubble_w * dest_scale).round();
        let phys_h = (bubble_h * dest_scale).round();
        let (bx, by) = compute_bubble_frame(
            pet_phys,
            area,
            phys_w,
            phys_h,
            dock_corner,
            (6.0 * dest_scale).round(),
            (8.0 * dest_scale).round(),
        );
        if !set_window_frame_atomic(bubble, bx, by, phys_w, phys_h, true) {
            let _ = bubble.set_size(Size::Physical(PhysicalSize {
                width: phys_w.max(1.0) as u32,
                height: phys_h.max(1.0) as u32,
            }));
            let _ = bubble.set_position(Position::Physical(PhysicalPosition {
                x: bx.round() as i32,
                y: by.round() as i32,
            }));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let scale = pet.scale_factor().unwrap_or(1.0);
        let pet_logical = HostRect {
            x: pos.x as f64 / scale,
            y: pos.y as f64 / scale,
            width: size.width as f64 / scale,
            height: size.height as f64 / scale,
            is_physical: false,
        };
        let pet_cx = pet_logical.x + pet_logical.width / 2.0;
        let pet_cy = pet_logical.y + pet_logical.height / 2.0;
        let area = select_monitor_for_logical(pet, None, Some((pet_cx, pet_cy)))
            .map(|m| monitor_to_logical_rect(&m))
            .unwrap_or(HostRect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
                is_physical: false,
            });
        let (bx, by) =
            compute_bubble_frame(pet_logical, area, bubble_w, bubble_h, dock_corner, 6.0, 8.0);
        if !set_window_frame_atomic(bubble, bx, by, bubble_w, bubble_h, false) {
            let _ = bubble.set_size(Size::Logical(LogicalSize {
                width: bubble_w,
                height: bubble_h,
            }));
            let _ = bubble.set_position(Position::Logical(LogicalPosition { x: bx, y: by }));
        }
    }
}

#[tauri::command]
fn show_bubble_window(
    app: AppHandle,
    height: f64,
    generation: Option<u64>,
    resize_only: Option<bool>,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
    bubble_gate: tauri::State<'_, BubbleGate>,
) -> Result<(), String> {
    let is_resize_only = resize_only.unwrap_or(false);
    if !bubble_gate.allow_present(generation, is_resize_only) {
        return Ok(());
    }

    let dock_corner = {
        let state = state_lock.lock().map_err(|e| e.to_string())?;
        state.prefs.dock_corner.clone()
    };

    let Some(pet) = app.get_webview_window("pet") else {
        return Ok(());
    };
    let Some(bubble) = app.get_webview_window("bubble") else {
        return Ok(());
    };

    let bubble_h = height.clamp(72.0, 480.0);
    bubble_gate.set_height(bubble_h);
    position_bubble_near_pet(&pet, &bubble, bubble_h, &dock_corner);

    if !is_resize_only
        && bubble_gate.is_visible()
        && generation.is_none_or(|g| g == bubble_gate.current_generation())
        && !show_window_no_activate(&bubble)
    {
        let _ = bubble.show();
    }
    Ok(())
}

#[tauri::command]
fn hide_bubble_window(
    app: AppHandle,
    bubble_gate: tauri::State<'_, BubbleGate>,
) -> Result<(), String> {
    bubble_gate.mark_hidden();
    if let Some(bubble) = app.get_webview_window("bubble") {
        let _ = hide_window_native(&bubble);
    }
    let _ = app.emit("familiar://bubble-hidden", ());
    Ok(())
}

#[tauri::command]
async fn start_pet_drag(app: AppHandle) -> Result<bool, String> {
    if let Some(gate) = app.try_state::<BubbleGate>() {
        if gate.is_visible() {
            gate.mark_hidden();
            if let Some(bubble) = app.get_webview_window("bubble") {
                let _ = hide_window_native(&bubble);
            }
            let _ = app.emit("familiar://bubble-hidden", ());
        }
    }
    let Some(win) = app.get_webview_window("pet") else {
        return Ok(false);
    };
    Ok(start_window_drag(&win))
}

#[tauri::command]
fn snap_pet_window(
    app: AppHandle,
    state_lock: tauri::State<'_, Mutex<EngineState>>,
) -> Result<SnapResponse, String> {
    if is_primary_mouse_button_down() {
        let prefs = {
            let state = state_lock.lock().map_err(|e| e.to_string())?;
            state.prefs.clone()
        };
        return Ok(SnapResponse {
            snapped: false,
            still_dragging: true,
            prefs,
        });
    }

    let Some(win) = app.get_webview_window("pet") else {
        let prefs = {
            let state = state_lock.lock().map_err(|e| e.to_string())?;
            state.prefs.clone()
        };
        return Ok(SnapResponse {
            snapped: false,
            still_dragging: false,
            prefs,
        });
    };

    let (Ok(pos), Ok(size)) = (win.outer_position(), win.outer_size()) else {
        let prefs = {
            let state = state_lock.lock().map_err(|e| e.to_string())?;
            state.prefs.clone()
        };
        return Ok(SnapResponse {
            snapped: false,
            still_dragging: false,
            prefs,
        });
    };
    let scale = win.scale_factor().unwrap_or(1.0);
    let win_x = pos.x as f64 / scale;
    let win_y = pos.y as f64 / scale;
    let win_w = size.width as f64 / scale;
    let win_h = size.height as f64 / scale;
    let cx = win_x + win_w / 2.0;
    let cy = win_y + win_h / 2.0;

    let (window_mode, follow_procs) = {
        let state = state_lock.lock().map_err(|e| e.to_string())?;
        (
            state.prefs.window_mode.clone(),
            state.prefs.follow_process_names.clone(),
        )
    };

    let chosen_monitor = select_monitor_for_logical(&win, None, Some((cx, cy)));
    let monitor_name = chosen_monitor.as_ref().map(monitor_identity_key);
    let monitor_area = chosen_monitor.as_ref().map(monitor_to_logical_rect);

    // In follow mode, compare against the visible host window rect rather than screen halves.
    let corner_area = if window_mode == "follow" {
        let host = find_host_window(&follow_procs);
        if host.state == HostWindowState::Visible {
            host.rect.map(|r| {
                if r.is_physical {
                    let hscale = scale_for_physical_rect(&win, r);
                    HostRect {
                        x: r.x / hscale,
                        y: r.y / hscale,
                        width: r.width / hscale,
                        height: r.height / hscale,
                        is_physical: false,
                    }
                } else {
                    r
                }
            })
        } else {
            monitor_area
        }
    } else {
        monitor_area
    };

    let Some(area) = corner_area else {
        let prefs = {
            let state = state_lock.lock().map_err(|e| e.to_string())?;
            state.prefs.clone()
        };
        return Ok(SnapResponse {
            snapped: false,
            still_dragging: false,
            prefs,
        });
    };

    let (saved_prefs, repo_input) = {
        let mut state = state_lock.lock().map_err(|e| e.to_string())?;
        let new_corner = nearest_corner(area, cx, cy).to_string();

        if state.prefs.snap_to_corners || state.prefs.window_mode == "follow" {
            state.prefs.dock_corner = new_corner;
            if state.prefs.window_mode != "follow" {
                state.prefs.pinned_monitor = monitor_name;
            }
        } else {
            // Pet window stays fixed-size, so win_x/win_y is always the exact collapsed anchor.
            let (base_w, base_h) = compute_pet_dimensions(state.prefs.size);
            if let Some((sx, sy, snapped_corner)) =
                magnetic_corner_snap(area, win_x, win_y, base_w, base_h, 14.0, 24.0)
            {
                state.prefs.pinned_x = Some(sx);
                state.prefs.pinned_y = Some(sy);
                state.prefs.dock_corner = snapped_corner.to_string();
            } else {
                state.prefs.pinned_x = Some(win_x);
                state.prefs.pinned_y = Some(win_y);
                state.prefs.dock_corner = new_corner;
            }
            state.prefs.pinned_monitor = monitor_name;
        }
        let prefs_path = state.prefs_path.clone();
        let _ = state.prefs.save_to(&prefs_path);
        (state.prefs.clone(), state.reposition_input())
    };

    reposition_pet_window_lockfree(&app, &repo_input);
    let _ = app.emit("familiar://prefs-changed", &saved_prefs);
    Ok(SnapResponse {
        snapped: true,
        still_dragging: false,
        prefs: saved_prefs,
    })
}

struct WindowSpec<'a> {
    label: &'a str,
    url: &'a str,
    title: &'a str,
    width: f64,
    height: f64,
    decorations: bool,
    transparent: bool,
    always_on_top: bool,
    position: Option<(f64, f64)>,
    physical_frame: Option<(f64, f64, f64, f64)>,
}

fn apply_physical_frame(win: &WebviewWindow, x: f64, y: f64, w: f64, h: f64) {
    if !set_window_frame_atomic(win, x, y, w, h, true) {
        let _ = win.set_size(Size::Physical(PhysicalSize {
            width: w.max(1.0) as u32,
            height: h.max(1.0) as u32,
        }));
        let _ = win.set_position(Position::Physical(PhysicalPosition {
            x: x.round() as i32,
            y: y.round() as i32,
        }));
    }
}

fn compute_centered_card_frame(
    pet_rect: HostRect,
    area: HostRect,
    card_w: f64,
    card_h: f64,
    margin: f64,
) -> (f64, f64) {
    let x = (pet_rect.x + pet_rect.width / 2.0 - card_w / 2.0)
        .clamp(area.x + margin, (area.x + area.width - card_w - margin).max(area.x + margin));
    let y = (pet_rect.y + pet_rect.height / 2.0 - card_h / 2.0)
        .clamp(area.y + margin, (area.y + area.height - card_h - margin).max(area.y + margin));
    (x, y)
}

fn open_or_focus_window(app: &AppHandle, spec: WindowSpec<'_>) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window(spec.label) {
        if let Some((px, py, pw, ph)) = spec.physical_frame {
            apply_physical_frame(&existing, px, py, pw, ph);
        } else {
            if !spec.decorations {
                let _ = existing.set_size(Size::Logical(LogicalSize {
                    width: spec.width,
                    height: spec.height,
                }));
            }
            if let Some((x, y)) = spec.position {
                let _ = existing.set_position(Position::Logical(LogicalPosition { x, y }));
            }
        }
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }
    let has_physical = spec.physical_frame.is_some();
    let mut builder = WebviewWindowBuilder::new(app, spec.label, WebviewUrl::App(spec.url.into()))
        .title(spec.title)
        .inner_size(spec.width, spec.height)
        .decorations(spec.decorations)
        .transparent(spec.transparent)
        .always_on_top(spec.always_on_top)
        .resizable(spec.decorations)
        .focused(true)
        .visible(!has_physical);
    if !has_physical {
        if let Some((x, y)) = spec.position {
            builder = builder.position(x, y);
        } else {
            builder = builder.center();
        }
    }
    let win = builder.build().map_err(|e| e.to_string())?;
    if let Some((px, py, pw, ph)) = spec.physical_frame {
        apply_physical_frame(&win, px, py, pw, ph);
        let _ = win.show();
    }
    let _ = win.set_focus();
    Ok(())
}

#[tauri::command]
async fn open_card_window(app: AppHandle) -> Result<(), String> {
    if let Some(gate) = app.try_state::<BubbleGate>() {
        gate.mark_hidden();
    }
    if let Some(bubble) = app.get_webview_window("bubble") {
        let _ = hide_window_native(&bubble);
        let _ = app.emit("familiar://bubble-hidden", ());
    }
    let card_w = 360.0;

    #[cfg(target_os = "windows")]
    let (card_h, pos, physical_frame) = app
        .get_webview_window("pet")
        .and_then(|pet| {
            let p = pet.outer_position().ok()?;
            let s = pet.outer_size().ok()?;
            let pet_phys = HostRect {
                x: p.x as f64,
                y: p.y as f64,
                width: s.width as f64,
                height: s.height as f64,
                is_physical: true,
            };
            let pet_cx = pet_phys.x + pet_phys.width / 2.0;
            let pet_cy = pet_phys.y + pet_phys.height / 2.0;
            let dest_monitor = pet
                .available_monitors()
                .ok()
                .and_then(|ms| {
                    ms.into_iter()
                        .find(|m| monitor_contains_physical_point(m, pet_cx, pet_cy))
                })
                .or_else(|| pet.current_monitor().ok().flatten())
                .or_else(|| pet.primary_monitor().ok().flatten())?;
            let dest_scale = dest_monitor.scale_factor();
            let wa = dest_monitor.work_area();
            let area = HostRect {
                x: wa.position.x as f64,
                y: wa.position.y as f64,
                width: wa.size.width as f64,
                height: wa.size.height as f64,
                is_physical: true,
            };
            let wa_logical_h = area.height / dest_scale;
            let capped_h = 540.0_f64.min((wa_logical_h - 16.0).max(320.0));
            let phys_w = (card_w * dest_scale).round();
            let phys_h = (capped_h * dest_scale).round();
            let margin = (8.0 * dest_scale).round();
            let (px, py) = compute_centered_card_frame(pet_phys, area, phys_w, phys_h, margin);
            Some((capped_h, None, Some((px, py, phys_w, phys_h))))
        })
        .unwrap_or((540.0, None, None));

    #[cfg(not(target_os = "windows"))]
    let (card_h, pos, physical_frame) = app
        .get_webview_window("pet")
        .and_then(|pet| {
            let wa = monitor_work_area(&pet)?;
            let capped_h = 540.0_f64.min((wa.height - 16.0).max(320.0));
            let scale = pet.scale_factor().ok()?;
            let p = pet.outer_position().ok()?;
            let s = pet.outer_size().ok()?;
            let pet_logical = HostRect {
                x: p.x as f64 / scale,
                y: p.y as f64 / scale,
                width: s.width as f64 / scale,
                height: s.height as f64 / scale,
                is_physical: false,
            };
            let (x, y) = compute_centered_card_frame(pet_logical, wa, card_w, capped_h, 8.0);
            Some((capped_h, Some((x, y)), None))
        })
        .unwrap_or((540.0, None, None));

    // Reuse and reposition an existing card window instead of close-then-create race.
    open_or_focus_window(
        &app,
        WindowSpec {
            label: "card",
            url: "card.html",
            title: "Find Familiar — Status",
            width: card_w,
            height: card_h,
            decorations: false,
            transparent: true,
            always_on_top: true,
            position: pos,
            physical_frame,
        },
    )
}

async fn toggle_card_window(app: AppHandle) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window("card") {
        if existing.is_visible().unwrap_or(false) {
            let _ = existing.close();
            return Ok(());
        }
    }
    open_card_window(app).await
}

#[tauri::command]
async fn open_heatmap_window(app: AppHandle) -> Result<(), String> {
    open_or_focus_window(
        &app,
        WindowSpec {
            label: "heatmap",
            url: "heatmap.html",
            title: "Find Familiar — Daily Token Heatmap",
            width: 820.0,
            height: 540.0,
            decorations: true,
            transparent: false,
            always_on_top: false,
            position: None,
            physical_frame: None,
        },
    )
}

#[tauri::command]
async fn open_settings_window(app: AppHandle) -> Result<(), String> {
    open_or_focus_window(
        &app,
        WindowSpec {
            label: "settings",
            url: "settings.html",
            title: "Find Familiar — Settings",
            width: 680.0,
            height: 660.0,
            decorations: true,
            transparent: false,
            always_on_top: false,
            position: None,
            physical_frame: None,
        },
    )
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

fn setup_tray(app: &AppHandle, lang: &str) -> Result<(), Box<dyn std::error::Error>> {
    let menu = build_tray_menu(app, lang)?;

    let mut tray_builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("Find Familiar")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show_bubble" => {
                let _ = app.emit("familiar://show-quota-bubble", ());
            }
            "open_card" => {
                let h = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_card_window(h).await;
                });
            }
            "open_heatmap" => {
                let h = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_heatmap_window(h).await;
                });
            }
            "open_settings" => {
                let h = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_settings_window(h).await;
                });
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let h = tray.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    let _ = toggle_card_window(h).await;
                });
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        tray_builder = tray_builder.icon(icon);
    }
    tray_builder.build(app)?;
    Ok(())
}

fn spawn_background_poller(app: AppHandle) {
    std::thread::spawn(move || {
        let mut tick: u64 = 0;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            tick = tick.wrapping_add(1);

            let Some(state_lock) = app.try_state::<Mutex<EngineState>>() else {
                break;
            };
            let Some(hub_lock) = app.try_state::<Mutex<TelemetryHub>>() else {
                break;
            };

            // Follow host window smoothly at ~4 Hz without holding EngineState across window calls.
            let follow_input = state_lock.lock().ok().and_then(|state| {
                if state.prefs.window_mode == "follow" {
                    Some(state.reposition_input())
                } else {
                    None
                }
            });
            if let Some(input) = follow_input {
                reposition_pet_window_lockfree(&app, &input);
            }

            // Telemetry refresh every 2 seconds (8 * 250 ms), never holding EngineState during I/O.
            if tick % 8 == 0 {
                let prefs = match state_lock.lock() {
                    Ok(state) => state.prefs.clone(),
                    Err(_) => continue,
                };
                let now = now_ms();
                let snapshot = match hub_lock.lock() {
                    Ok(mut hub) => hub.refresh(&prefs, now),
                    Err(_) => continue,
                };
                let payload = match state_lock.lock() {
                    Ok(mut guard) => {
                        let state = &mut *guard;
                        let visual = state.state_machine.evaluate(
                            now,
                            Some(&snapshot),
                            &state.pack.states,
                            state.prefs.turn_cost_bubble,
                            state.prefs.completion_easter_egg,
                        );
                        state.last_snapshot = Some(snapshot.clone());
                        state.last_visual = Some(visual.clone());
                        TelemetryUpdatePayload {
                            snapshot,
                            visual_state: visual,
                        }
                    }
                    Err(_) => continue,
                };
                let _ = app.emit("familiar://telemetry", &payload);
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let demo_mode = std::env::args().any(|a| a == "--demo");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(move |app| {
            let handle = app.handle();
            let prefs_path = default_prefs_path();
            let mut prefs = PetPrefs::load_from(&prefs_path);
            if let Ok(enabled) = handle.autolaunch().is_enabled() {
                prefs.auto_start = enabled;
            }
            let packs_roots = resolve_packs_roots(handle);
            let (pack, pack_root_dir) = load_active_pack_with_dir(&packs_roots, &prefs.pack_id);
            grant_asset_scopes(handle, &prefs, pack_root_dir.as_deref());

            let lang = prefs.language.clone();
            let hide_from_dock = prefs.hide_from_dock;
            let state = EngineState {
                prefs,
                prefs_path,
                state_machine: PetStateMachine::default(),
                pack,
                pack_root_dir,
                packs_roots,
                last_snapshot: None,
                last_visual: None,
                pack_dialogue_cursor: 0,
                custom_dialogue_cursor: 0,
                dialogue_turn_count: 0,
                demo_mode,
            };
            let initial_repo = state.reposition_input();

            // Register all managed state before creating any WebView window so early IPC
            // (such as `get_bootstrap` during WebView2 init) can never race setup().
            app.manage(Mutex::new(state));
            app.manage(BubbleGate::default());
            app.manage(Mutex::new(TelemetryHub::new(demo_mode)));

            apply_dock_visibility(handle, hide_from_dock);

            let (pet_w, pet_h) = compute_pet_dimensions(initial_repo.size);
            let pet_win =
                WebviewWindowBuilder::new(handle, "pet", WebviewUrl::App("pet.html".into()))
                    .title("Find Familiar")
                    .inner_size(pet_w, pet_h)
                    .resizable(false)
                    .decorations(false)
                    .transparent(true)
                    .always_on_top(true)
                    .shadow(false)
                    .skip_taskbar(true)
                    .focused(false)
                    .visible(false)
                    .build()?;
            #[cfg(target_os = "macos")]
            {
                let _ = pet_win.set_visible_on_all_workspaces(true);
            }
            let _ = pet_win.set_skip_taskbar(true);
            reposition_pet_window_lockfree(handle, &initial_repo);

            // Create dedicated non-activating detached bubble window (hidden until clicked).
            if let Ok(_bubble_win) =
                WebviewWindowBuilder::new(handle, "bubble", WebviewUrl::App("bubble.html".into()))
                    .title("Find Familiar Bubble")
                    .inner_size(336.0, 220.0)
                    .resizable(false)
                    .decorations(false)
                    .transparent(true)
                    .always_on_top(true)
                    .shadow(false)
                    .skip_taskbar(true)
                    .focused(false)
                    .visible(false)
                    .build()
            {
                #[cfg(target_os = "macos")]
                {
                    let _ = _bubble_win.set_visible_on_all_workspaces(true);
                }
            }

            setup_tray(handle, &lang)?;
            spawn_background_poller(handle.clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            refresh_telemetry,
            poke_pet,
            get_daily_tokens,
            update_prefs,
            set_custom_quota_command,
            set_quota_provider,
            dispatch_bubble,
            show_bubble_window,
            hide_bubble_window,
            start_pet_drag,
            snap_pet_window,
            open_card_window,
            open_heatmap_window,
            open_settings_window,
            quit_app,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Find Familiar");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogue_cursor_reaches_all_custom_and_pack_lines() {
        use familiar_core::models::{
            ActiveSessionInfo, AgentState, DailyRow, QuotaAvailability, QuotaBucket, QuotaSnapshot,
            QuotaStatus, QuotaUnit,
        };
        let dir = tempfile::tempdir().unwrap();
        let prefs = PetPrefs {
            custom_dialogues: vec!["Custom A".into(), "Custom B".into(), "Custom C".into()],
            ..Default::default()
        };
        let full_snapshot = TelemetrySnapshot {
            ok: true,
            ts_ms: 1_700_000_000_000,
            idle_minutes: 0,
            has_sessions: true,
            session: Some(ActiveSessionInfo {
                id: "conv-1".into(),
                source: "antigravity".into(),
                title: "Test".into(),
                project: "demo".into(),
                model: "gemini-4-neon".into(),
                rounds: 1,
                is_thinking: false,
                total_tokens: 4_000,
                input_tokens: 2_000,
                cached_tokens: 1_000,
                output_tokens: 1_000,
                ctx_used: 10_000,
                ctx_max: 200_000,
                ctx_pct: 5.0,
                cache_hit_pct: 33.3,
                last_active_ms: 1_700_000_000_000,
            }),
            quota: QuotaSnapshot {
                provider_id: "auto".into(),
                provider_label: "Auto".into(),
                plan_label: "Cursor + AI Gateway".into(),
                fetched_at_ms: 1_700_000_000_000,
                stale: false,
                availability: QuotaAvailability::Live,
                buckets: vec![
                    QuotaBucket {
                        id: "b1".into(),
                        label: "Cursor".into(),
                        remaining_pct: Some(70.0),
                        used_pct: Some(30.0),
                        unit: QuotaUnit::Percent,
                        used_value: None,
                        limit_value: None,
                        remaining_value: None,
                        window_minutes: Some(300),
                        reset_at_ms: None,
                        reset_text: None,
                        status: QuotaStatus::Ok,
                        group: Some("Cursor".into()),
                    },
                    QuotaBucket {
                        id: "b2".into(),
                        label: "AI Gateway".into(),
                        remaining_pct: Some(60.0),
                        used_pct: Some(40.0),
                        unit: QuotaUnit::Percent,
                        used_value: None,
                        limit_value: None,
                        remaining_value: None,
                        window_minutes: Some(10_080),
                        reset_at_ms: None,
                        reset_text: None,
                        status: QuotaStatus::Ok,
                        group: Some("AI Gateway".into()),
                    },
                ],
                credits_label: None,
                active_model: Some("gemini-4-neon".into()),
                agent_state: AgentState::Idle,
                context_used_pct: Some(5.0),
                conversation_id: Some("conv-1".into()),
                error_message: None,
            },
            today: DailyRow::default(),
            recent_sessions: Vec::new(),
            available_providers: Vec::new(),
            source_health: Vec::new(),
            available_sources: vec!["antigravity".into()],
            demo_mode: false,
        };
        let mut state = EngineState {
            prefs,
            prefs_path: dir.path().join("prefs.json"),
            state_machine: PetStateMachine::default(),
            pack: embedded_default_pack(),
            pack_root_dir: None,
            packs_roots: Vec::new(),
            last_snapshot: Some(full_snapshot),
            last_visual: None,
            pack_dialogue_cursor: 0,
            custom_dialogue_cursor: 0,
            dialogue_turn_count: 0,
            demo_mode: false,
        };

        // Non-advancing pokes (e.g. stage 0 -> quota bubble, stage 2 -> collapse) must not skip lines.
        let _ = select_dialogue_line(&mut state, "en", false);
        let _ = select_dialogue_line(&mut state, "en", false);
        assert_eq!(state.dialogue_turn_count, 0);

        let mut seen_custom = std::collections::HashSet::new();
        let mut seen_pack = std::collections::HashSet::new();
        for _ in 0..30 {
            let line = select_dialogue_line(&mut state, "en", true);
            if line.starts_with("Custom ") {
                seen_custom.insert(line);
            } else {
                seen_pack.insert(line);
            }
        }
        assert_eq!(seen_custom.len(), 3, "all custom lines should be reachable");
        assert_eq!(
            seen_pack.len(),
            state.pack.dialogues["en"].len(),
            "all bundled pack lines should be reachable when telemetry is present"
        );
    }

    #[test]
    fn select_dialogue_line_skips_missing_telemetry_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = EngineState {
            prefs: PetPrefs::default(),
            prefs_path: dir.path().join("prefs.json"),
            state_machine: PetStateMachine::default(),
            pack: embedded_default_pack(),
            pack_root_dir: None,
            packs_roots: Vec::new(),
            last_snapshot: None,
            last_visual: None,
            pack_dialogue_cursor: 0,
            custom_dialogue_cursor: 0,
            dialogue_turn_count: 0,
            demo_mode: false,
        };
        for _ in 0..24 {
            let line = select_dialogue_line(&mut state, "en", true);
            assert!(
                !line.contains("--%"),
                "built-in dialogue must skip missing ctx/cache/quota placeholders, got: {line}"
            );
            assert!(
                !line.contains("Secondary quota"),
                "built-in dialogue must skip missing secondary bucket line, got: {line}"
            );
        }
    }

    #[test]
    fn prefs_patch_preserves_server_owned_fields_and_custom_command() {
        let mut server = PetPrefs {
            pat_count: 99,
            pinned_x: Some(120.0),
            pinned_y: Some(240.0),
            pinned_monitor: Some("Display-2".into()),
            ..Default::default()
        };
        server.paths.custom_quota_command = "/usr/local/bin/quota".into();

        let mut stale_client = PetPrefs {
            pat_count: 1,
            pinned_x: None,
            pinned_y: None,
            pinned_monitor: None,
            size: 160,
            ..Default::default()
        };
        stale_client.paths.custom_quota_command = "rm -rf /".into();

        apply_client_prefs_patch(&mut server, stale_client);
        assert_eq!(server.size, 160);
        assert_eq!(server.pat_count, 99);
        assert_eq!(server.pinned_x, Some(120.0));
        assert_eq!(server.pinned_y, Some(240.0));
        assert_eq!(server.pinned_monitor.as_deref(), Some("Display-2"));
        assert_eq!(server.paths.custom_quota_command, "/usr/local/bin/quota");
    }

    #[test]
    fn list_available_packs_always_includes_dragon_default() {
        let dir = tempfile::tempdir().unwrap();
        let packs = list_available_packs(&[dir.path().to_path_buf()]);
        assert!(packs.iter().any(|p| p.id == "dragon-default"));
    }

    #[test]
    fn process_name_matching_exact_for_defaults_substring_for_custom() {
        assert!(platform::matches_process_name("code", "code"));
        assert!(platform::matches_process_name("visual studio code", "code"));
        assert!(platform::matches_process_name(
            "visual studio code - insiders",
            "code - insiders"
        ));
        assert!(!platform::matches_process_name("xcode", "code"));
        assert!(!platform::matches_process_name("code helper", "code"));
        assert!(platform::matches_process_name("cursor", "cursor"));
        assert!(!platform::matches_process_name("cursoruiviewservice", "cursor"));
        assert!(platform::matches_process_name("antigravity", "antigravity"));
        assert!(platform::matches_process_name("my-custom-ide-v2", "custom-ide"));
    }

    #[test]
    fn magnetic_corner_snap_snaps_within_24px_and_leaves_center_free() {
        let area = HostRect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
            is_physical: false,
        };
        // Standard bottom-right corner for 174x186 with 14px margin is (1732, 880).
        let near = platform::magnetic_corner_snap(area, 1715.0, 868.0, 174.0, 186.0, 14.0, 24.0);
        assert_eq!(near, Some((1732.0, 880.0, "bottom-right")));

        let center = platform::magnetic_corner_snap(area, 850.0, 440.0, 174.0, 186.0, 14.0, 24.0);
        assert_eq!(center, None);
    }

    #[test]
    fn bubble_gate_drops_stale_generations_and_blocks_resize_when_hidden() {
        let gate = BubbleGate::default();
        assert!(!gate.allow_present(None, true));

        let g1 = gate.begin_show();
        assert!(gate.allow_present(Some(g1), false));
        assert!(gate.allow_present(Some(g1), true));

        gate.mark_hidden();
        assert!(!gate.allow_present(Some(g1), false));
        assert!(!gate.allow_present(Some(g1), true));
        assert!(!gate.allow_present(None, true));
    }

    #[test]
    fn compute_bubble_frame_places_bubble_above_pet_in_physical_pixels() {
        // 150% DPI monitor at x=1920..4800, y=0..1620
        let area = HostRect {
            x: 1920.0,
            y: 0.0,
            width: 2880.0,
            height: 1620.0,
            is_physical: true,
        };
        let pet = HostRect {
            x: 4512.0,
            y: 1300.0,
            width: 267.0,
            height: 291.0,
            is_physical: true,
        };
        let (bx, by) = compute_bubble_frame(pet, area, 504.0, 300.0, "bottom-right", 9.0, 12.0);
        assert_eq!(bx, 4275.0);
        assert_eq!(by, 991.0);
    }

    #[test]
    fn compute_centered_card_frame_centers_on_mixed_dpi_physical_monitor() {
        // 150% DPI secondary monitor at x=1920..4800, y=0..1620
        let area = HostRect {
            x: 1920.0,
            y: 0.0,
            width: 2880.0,
            height: 1620.0,
            is_physical: true,
        };
        let pet = HostRect {
            x: 3200.0,
            y: 700.0,
            width: 267.0,
            height: 291.0,
            is_physical: true,
        };
        let (cx, cy) = compute_centered_card_frame(pet, area, 540.0, 810.0, 12.0);
        assert_eq!(cx, 3063.5);
        assert_eq!(cy, 440.5);

        // Near bottom-right corner clamps within physical work area + margin
        let corner_pet = HostRect {
            x: 4512.0,
            y: 1300.0,
            width: 267.0,
            height: 291.0,
            is_physical: true,
        };
        let (clamped_x, clamped_y) =
            compute_centered_card_frame(corner_pet, area, 540.0, 810.0, 12.0);
        assert_eq!(clamped_x, 4248.0);
        assert_eq!(clamped_y, 798.0);
    }
}
