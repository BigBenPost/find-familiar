use super::{matches_process_name, HostRect, HostWindowInfo, HostWindowState};
use std::ffi::c_void;
use std::mem::size_of;

type Hwnd = isize;
type Bool = i32;
type Dword = u32;
type Handle = *mut c_void;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

const DWMWA_EXTENDED_FRAME_BOUNDS: Dword = 9;
const DWMWA_CLOAKED: Dword = 14;
const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
const VK_LBUTTON: i32 = 0x01;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const HTCAPTION: usize = 2;

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(
        lp_enum_func: unsafe extern "system" fn(Hwnd, isize) -> Bool,
        l_param: isize,
    ) -> Bool;
    fn IsWindowVisible(h_wnd: Hwnd) -> Bool;
    fn IsIconic(h_wnd: Hwnd) -> Bool;
    fn GetWindowRect(h_wnd: Hwnd, lp_rect: *mut Rect) -> Bool;
    fn GetWindowThreadProcessId(h_wnd: Hwnd, lpdw_process_id: *mut Dword) -> Dword;
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn GetCursorPos(lp_point: *mut Point) -> Bool;
    fn ReleaseCapture() -> Bool;
    fn PostMessageW(h_wnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> Bool;
    fn ShowWindow(h_wnd: Hwnd, n_cmd_show: i32) -> Bool;
    fn SetWindowPos(
        h_wnd: Hwnd,
        h_wnd_insert_after: Hwnd,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        u_flags: u32,
    ) -> Bool;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetWindowAttribute(
        hwnd: Hwnd,
        dw_attribute: Dword,
        pv_attribute: *mut c_void,
        cb_attribute: Dword,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(dw_desired_access: Dword, b_inherit_handle: Bool, dw_process_id: Dword) -> Handle;
    fn QueryFullProcessImageNameW(
        h_process: Handle,
        dw_flags: Dword,
        lp_exe_name: *mut u16,
        lpdw_size: *mut Dword,
    ) -> Bool;
    fn CloseHandle(h_object: Handle) -> Bool;
}

pub fn is_primary_mouse_button_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) != 0 }
}

/// Initiates native Win32 caption dragging without tao's `window_state.dragging` latch,
/// which can deadlock permanently if a quick flick releases LMB before `WM_EXITSIZEMOVE`.
pub fn start_window_drag(win: &tauri::WebviewWindow) -> bool {
    if !is_primary_mouse_button_down() {
        return false;
    }
    let Ok(hwnd) = win.hwnd() else {
        return false;
    };
    let hwnd_raw = hwnd.0 as Hwnd;
    win.run_on_main_thread(move || {
        // Re-check on the UI thread right before posting so a quick release cannot start a drag.
        if !is_primary_mouse_button_down() {
            return;
        }
        let mut pt = Point::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = ReleaseCapture();
            let lparam = ((pt.y as i16 as u16 as usize) << 16) | (pt.x as i16 as u16 as usize);
            let _ = PostMessageW(hwnd_raw, WM_NCLBUTTONDOWN, HTCAPTION, lparam as isize);
        }
    })
    .is_ok()
}

pub fn set_window_frame_atomic(
    win: &tauri::WebviewWindow,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    is_physical: bool,
) -> bool {
    let Ok(hwnd) = win.hwnd() else {
        return false;
    };
    let scale = if is_physical {
        1.0
    } else {
        win.scale_factor().unwrap_or(1.0)
    };
    let px = (x * scale).round() as i32;
    let py = (y * scale).round() as i32;
    let pw = (w * scale).round().max(1.0) as i32;
    let ph = (h * scale).round().max(1.0) as i32;
    unsafe { SetWindowPos(hwnd.0 as Hwnd, 0, px, py, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE) != 0 }
}

pub fn show_window_no_activate(win: &tauri::WebviewWindow) -> bool {
    let Ok(hwnd) = win.hwnd() else {
        return false;
    };
    unsafe {
        ShowWindow(hwnd.0 as Hwnd, SW_SHOWNOACTIVATE);
    }
    true
}

/// Hides a window directly via Win32 `SW_HIDE` so windows shown with `SW_SHOWNOACTIVATE`
/// always hide reliably even if tao's cached `WindowFlags::VISIBLE` bit is stale.
pub fn hide_window_native(win: &tauri::WebviewWindow) -> bool {
    let Ok(hwnd) = win.hwnd() else {
        return win.hide().is_ok();
    };
    unsafe {
        ShowWindow(hwnd.0 as Hwnd, SW_HIDE);
    }
    let _ = win.hide();
    true
}

struct SearchCtx<'a> {
    needles: Vec<String>,
    found_any_process: bool,
    found_visible: Option<HostRect>,
    _marker: std::marker::PhantomData<&'a ()>,
}

fn process_image_stem(pid: Dword) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as Dword;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let fname = path.rsplit(['\\', '/']).next()?;
        let stem = fname
            .strip_suffix(".exe")
            .or_else(|| fname.strip_suffix(".EXE"))
            .unwrap_or(fname);
        Some(stem.to_ascii_lowercase())
    }
}

fn is_cloaked(hwnd: Hwnd) -> bool {
    let mut cloaked: Dword = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut Dword).cast::<c_void>(),
            size_of::<Dword>() as Dword,
        )
    };
    hr == 0 && cloaked != 0
}

unsafe extern "system" fn enum_cb(hwnd: Hwnd, lparam: isize) -> Bool {
    let ctx = &mut *(lparam as *mut SearchCtx<'_>);
    let mut pid: Dword = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return 1;
    }
    let Some(stem) = process_image_stem(pid) else {
        return 1;
    };
    if !ctx.needles.iter().any(|n| matches_process_name(&stem, n)) {
        return 1;
    }

    ctx.found_any_process = true;

    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || is_cloaked(hwnd) {
        return 1;
    }

    let mut rect = Rect::default();
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut rect as *mut Rect).cast::<c_void>(),
        size_of::<Rect>() as Dword,
    );
    if hr != 0 && GetWindowRect(hwnd, &mut rect) == 0 {
        return 1;
    }

    let w = (rect.right - rect.left) as f64;
    let h = (rect.bottom - rect.top) as f64;
    if w < 240.0 || h < 180.0 {
        return 1;
    }

    // Keep physical screen pixels so mixed-DPI positioning uses PhysicalPosition/PhysicalSize.
    ctx.found_visible = Some(HostRect {
        x: rect.left as f64,
        y: rect.top as f64,
        width: w,
        height: h,
        is_physical: true,
    });
    0
}

pub fn find_host_window(process_names: &[String]) -> HostWindowInfo {
    let needles: Vec<String> = process_names
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if needles.is_empty() {
        return HostWindowInfo::default();
    }
    let mut ctx = SearchCtx {
        needles,
        found_any_process: false,
        found_visible: None,
        _marker: std::marker::PhantomData,
    };
    unsafe {
        EnumWindows(enum_cb, (&mut ctx as *mut SearchCtx<'_>) as isize);
    }
    if let Some(rect) = ctx.found_visible {
        HostWindowInfo {
            state: HostWindowState::Visible,
            rect: Some(rect),
        }
    } else if ctx.found_any_process {
        HostWindowInfo {
            state: HostWindowState::HiddenOrMinimized,
            rect: None,
        }
    } else {
        HostWindowInfo {
            state: HostWindowState::Stopped,
            rect: None,
        }
    }
}
