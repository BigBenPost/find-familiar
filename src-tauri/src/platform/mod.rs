#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostWindowState {
    Stopped,
    #[allow(dead_code)]
    HiddenOrMinimized,
    Visible,
}

#[derive(Debug, Clone, Copy)]
pub struct HostRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub is_physical: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct HostWindowInfo {
    pub state: HostWindowState,
    pub rect: Option<HostRect>,
}

impl Default for HostWindowInfo {
    fn default() -> Self {
        Self {
            state: HostWindowState::Stopped,
            rect: None,
        }
    }
}

/// Exact matching for built-in default editor names (including macOS VS Code owner names)
/// so `"Code"` never matches `"Xcode"` and `"Cursor"` never matches `"CursorUIViewService"`.
/// Substring matching is allowed only for user-entered custom patterns.
pub fn matches_process_name(owner_lower: &str, needle_lower: &str) -> bool {
    match needle_lower {
        "code" => owner_lower == "code" || owner_lower == "visual studio code",
        "code - insiders" => {
            owner_lower == "code - insiders" || owner_lower == "visual studio code - insiders"
        }
        "antigravity" | "cursor" => owner_lower == needle_lower,
        _ => owner_lower == needle_lower || owner_lower.contains(needle_lower),
    }
}

/// Returns true if the primary mouse button is currently held down at the OS level.
pub fn is_primary_mouse_button_down() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::is_primary_mouse_button_down()
    }
    #[cfg(target_os = "macos")]
    {
        macos::is_primary_mouse_button_down()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

/// Starts an OS-native drag of `win`, bypassing tao's Windows drag-latch deadlock.
pub fn start_window_drag(win: &tauri::WebviewWindow) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::start_window_drag(win)
    }
    #[cfg(not(target_os = "windows"))]
    {
        win.start_dragging().is_ok()
    }
}

/// Atomically moves and resizes a window in a single OS call to prevent flicker on bubble toggle.
pub fn set_window_frame_atomic(
    win: &tauri::WebviewWindow,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    is_physical: bool,
) -> bool {
    #[cfg(target_os = "macos")]
    {
        if is_physical {
            return false;
        }
        macos::set_window_frame_atomic(win, x, y, w, h)
    }
    #[cfg(target_os = "windows")]
    {
        windows::set_window_frame_atomic(win, x, y, w, h, is_physical)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (win, x, y, w, h, is_physical);
        false
    }
}

/// Shows a window without activating the application or stealing keyboard focus.
pub fn show_window_no_activate(win: &tauri::WebviewWindow) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::show_window_no_activate(win)
    }
    #[cfg(target_os = "windows")]
    {
        windows::show_window_no_activate(win)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = win;
        false
    }
}

/// Hides a window reliably across platforms, avoiding stale visibility flags on Windows.
pub fn hide_window_native(win: &tauri::WebviewWindow) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::hide_window_native(win)
    }
    #[cfg(not(target_os = "windows"))]
    {
        win.hide().is_ok()
    }
}

/// Queries the OS preferred UI language (e.g. macOS `AppleLanguages`) for tray `auto` locale.
pub fn system_prefers_zh() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        macos::system_prefers_zh()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Finds the frontmost visible top-level window matching any configured process name.
pub fn find_host_window(process_names: &[String]) -> HostWindowInfo {
    if process_names.is_empty() {
        return HostWindowInfo::default();
    }
    #[cfg(target_os = "windows")]
    {
        windows::find_host_window(process_names)
    }
    #[cfg(target_os = "macos")]
    {
        macos::find_host_window(process_names)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = process_names;
        HostWindowInfo::default()
    }
}

/// Picks the nearest dock corner for a window center inside an area rect.
pub fn nearest_corner(area: HostRect, center_x: f64, center_y: f64) -> &'static str {
    let mid_x = area.x + area.width / 2.0;
    let mid_y = area.y + area.height / 2.0;
    let left = center_x < mid_x;
    let top = center_y < mid_y;
    match (top, left) {
        (true, true) => "top-left",
        (true, false) => "top-right",
        (false, true) => "bottom-left",
        (false, false) => "bottom-right",
    }
}

/// Computes the target top-left position for a window anchored to a corner inside `area`.
pub fn corner_position(
    area: HostRect,
    win_w: f64,
    win_h: f64,
    corner: &str,
    margin: f64,
) -> (f64, f64) {
    let x = if corner.ends_with("left") {
        area.x + margin
    } else {
        area.x + area.width - win_w - margin
    };
    let y = if corner.starts_with("top") {
        area.y + margin
    } else {
        area.y + area.height - win_h - margin
    };
    let min_x = area.x;
    let max_x = (area.x + area.width - win_w).max(area.x);
    let min_y = area.y;
    let max_y = (area.y + area.height - win_h).max(area.y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// If a freely dropped collapsed frame lands within `threshold` logical pixels of any of the
/// four work-area corners (relative to `margin`), returns the snapped corner position and name.
pub fn magnetic_corner_snap(
    area: HostRect,
    win_x: f64,
    win_y: f64,
    win_w: f64,
    win_h: f64,
    margin: f64,
    threshold: f64,
) -> Option<(f64, f64, &'static str)> {
    const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];
    let mut best: Option<(f64, f64, &'static str, f64)> = None;
    for corner in CORNERS {
        let (cx, cy) = corner_position(area, win_w, win_h, corner, margin);
        let dx = (win_x - cx).abs();
        let dy = (win_y - cy).abs();
        if dx <= threshold && dy <= threshold {
            let dist = dx.hypot(dy);
            if best.is_none_or(|(_, _, _, d)| dist < d) {
                best = Some((cx, cy, corner, dist));
            }
        }
    }
    best.map(|(x, y, c, _)| (x, y, c))
}
