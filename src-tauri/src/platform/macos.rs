use super::{matches_process_name, HostRect, HostWindowInfo, HostWindowState};
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::display::CGDisplay;
use core_graphics::window::{
    create_description_from_array, create_window_list, kCGNullWindowID,
    kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly,
};
use objc2_app_kit::{NSScreen, NSWindow};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};
use std::time::Duration;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFLocaleCopyPreferredLanguages() -> CFArrayRef;
}

pub fn is_primary_mouse_button_down() -> bool {
    const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE: i32 = 1;
    const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
    unsafe {
        CGEventSourceButtonState(
            K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE,
            K_CG_MOUSE_BUTTON_LEFT,
        )
    }
}

pub fn system_prefers_zh() -> Option<bool> {
    let raw = unsafe { CFLocaleCopyPreferredLanguages() };
    if raw.is_null() {
        return None;
    }
    let langs: CFArray<CFString> = unsafe { CFArray::wrap_under_create_rule(raw) };
    let first = langs.get(0)?;
    Some(first.to_string().to_ascii_lowercase().starts_with("zh"))
}

fn apply_frame_on_main(
    win: &tauri::WebviewWindow,
    mtm: MainThreadMarker,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> bool {
    let Ok(ns_ptr) = win.ns_window() else {
        return false;
    };
    let primary_h = NSScreen::screens(mtm)
        .into_iter()
        .next()
        .map(|s| NSScreen::frame(&s).size.height)
        .unwrap_or_else(|| {
            let scale = win.scale_factor().unwrap_or(1.0).max(1.0);
            CGDisplay::main().pixels_high() as f64 / scale
        });
    let cocoa_y = primary_h - (y + h);
    let frame = NSRect::new(NSPoint::new(x, cocoa_y), NSSize::new(w, h));
    let ns_win: &NSWindow = unsafe { &*(ns_ptr as *const NSWindow) };
    ns_win.setFrame_display_animate(frame, true, false);
    true
}

pub fn set_window_frame_atomic(
    win: &tauri::WebviewWindow,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> bool {
    if let Some(mtm) = MainThreadMarker::new() {
        return apply_frame_on_main(win, mtm, x, y, w, h);
    }

    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let win_clone = win.clone();
    if win
        .run_on_main_thread(move || {
            let ok = MainThreadMarker::new()
                .is_some_and(|mtm| apply_frame_on_main(&win_clone, mtm, x, y, w, h));
            let _ = tx.send(ok);
        })
        .is_ok()
    {
        return rx.recv_timeout(Duration::from_millis(250)).unwrap_or(false);
    }
    false
}

fn order_front_on_main(win: &tauri::WebviewWindow) -> bool {
    let Ok(ns_ptr) = win.ns_window() else {
        return false;
    };
    let ns_win: &NSWindow = unsafe { &*(ns_ptr as *const NSWindow) };
    ns_win.orderFrontRegardless();
    true
}

pub fn show_window_no_activate(win: &tauri::WebviewWindow) -> bool {
    if MainThreadMarker::new().is_some() {
        return order_front_on_main(win);
    }

    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let win_clone = win.clone();
    if win
        .run_on_main_thread(move || {
            let ok = order_front_on_main(&win_clone);
            let _ = tx.send(ok);
        })
        .is_ok()
    {
        return rx.recv_timeout(Duration::from_millis(250)).unwrap_or(false);
    }
    false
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

    let key_owner = CFString::from_static_string("kCGWindowOwnerName");
    let key_layer = CFString::from_static_string("kCGWindowLayer");
    let key_bounds = CFString::from_static_string("kCGWindowBounds");
    let key_alpha = CFString::from_static_string("kCGWindowAlpha");
    let key_name = CFString::from_static_string("kCGWindowName");
    let key_x = CFString::from_static_string("X");
    let key_y = CFString::from_static_string("Y");
    let key_w = CFString::from_static_string("Width");
    let key_h = CFString::from_static_string("Height");

    let read_bounds = |item: &CFDictionary<CFString, CFType>| -> Option<(f64, f64, f64, f64)> {
        let raw_bounds = item
            .find(&key_bounds)
            .and_then(|v| v.downcast::<CFDictionary>())?;
        let bounds: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(raw_bounds.as_concrete_TypeRef()) };
        let read_num = |k: &CFString| -> f64 {
            bounds
                .find(k)
                .and_then(|v| v.downcast::<CFNumber>())
                .and_then(|n| n.to_f64())
                .unwrap_or(0.0)
        };
        Some((
            read_num(&key_x),
            read_num(&key_y),
            read_num(&key_w),
            read_num(&key_h),
        ))
    };

    // 1. Check on-screen windows first.
    let on_screen_opts = kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements;
    if let Some(ids) = create_window_list(on_screen_opts, kCGNullWindowID) {
        if let Some(arr) = create_description_from_array(ids) {
            for item in arr.iter() {
                let Some(owner_val) = item.find(&key_owner).and_then(|v| v.downcast::<CFString>())
                else {
                    continue;
                };
                let owner = owner_val.to_string().to_ascii_lowercase();
                if !needles.iter().any(|n| matches_process_name(&owner, n)) {
                    continue;
                }
                let layer = item
                    .find(&key_layer)
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_i32())
                    .unwrap_or(0);
                if layer != 0 {
                    continue;
                }
                let Some((x, y, width, height)) = read_bounds(&item) else {
                    continue;
                };
                if width < 240.0 || height < 180.0 {
                    continue;
                }
                return HostWindowInfo {
                    state: HostWindowState::Visible,
                    rect: Some(HostRect {
                        x,
                        y,
                        width,
                        height,
                        is_physical: false,
                    }),
                };
            }
        }
    }

    // 2. No on-screen host window: inspect off-screen windows while filtering out Cocoa/Electron
    // system menubar strips (1920x30), zero-alpha surfaces, and nameless 500x500 offscreen helpers
    // so a windowless running host falls back to Stopped instead of hiding the pet.
    let all_opts = kCGWindowListExcludeDesktopElements;
    if let Some(ids) = create_window_list(all_opts, kCGNullWindowID) {
        if let Some(arr) = create_description_from_array(ids) {
            for item in arr.iter() {
                let Some(owner_val) = item.find(&key_owner).and_then(|v| v.downcast::<CFString>())
                else {
                    continue;
                };
                let owner = owner_val.to_string().to_ascii_lowercase();
                if !needles.iter().any(|n| matches_process_name(&owner, n)) {
                    continue;
                }
                let layer = item
                    .find(&key_layer)
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_i32())
                    .unwrap_or(0);
                if layer != 0 {
                    continue;
                }
                let Some((_, _, width, height)) = read_bounds(&item) else {
                    continue;
                };
                if width < 240.0 || height < 180.0 {
                    continue;
                }
                let alpha = item
                    .find(&key_alpha)
                    .and_then(|v| v.downcast::<CFNumber>())
                    .and_then(|n| n.to_f64())
                    .unwrap_or(1.0);
                if alpha <= 0.0 {
                    continue;
                }
                let win_name = item
                    .find(&key_name)
                    .and_then(|v| v.downcast::<CFString>())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let is_offscreen_helper = (width - 500.0).abs() < 1.0
                    && (height - 500.0).abs() < 1.0
                    && win_name.trim().is_empty();
                if is_offscreen_helper {
                    continue;
                }
                return HostWindowInfo {
                    state: HostWindowState::HiddenOrMinimized,
                    rect: None,
                };
            }
        }
    }

    HostWindowInfo {
        state: HostWindowState::Stopped,
        rect: None,
    }
}
