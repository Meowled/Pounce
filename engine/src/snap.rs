//! Which window is under the cursor, for click-to-capture-a-window. Physical pixels, DWM frame bounds (no invisible
//! resize border).
//!
//! The primary answer comes from Windows' own hit test (WindowFromPoint), the same one mouse clicks use, so fully
//! transparent overlay windows, click-through layers and per-pixel-transparent regions are skipped exactly like a
//! click would skip them. The z-ordered list is only a fallback.

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

/// Frame bounds of a top-level window if it's something you can actually see and capture.
pub fn rect_of(h: HWND) -> Option<RECT> {
    unsafe {
        if h.is_invalid() || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() { return None; }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4).is_ok() && cloaked != 0 { return None; }
        let mut affinity = 0u32;
        if GetWindowDisplayAffinity(h, &mut affinity).is_ok() && affinity != 0 { return None; } // not in the screenshot
        let mut r = RECT::default();
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32).ok()?;
        (r.right - r.left > 20 && r.bottom - r.top > 20).then_some(r)
    }
}

/// The desktop itself (wallpaper / icons) — snapping to it should mean "this monitor", not the whole virtual screen.
pub fn is_desktop(h: HWND) -> bool {
    let mut buf = [0u16; 32];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    matches!(String::from_utf16_lossy(&buf[..n]).as_str(), "Progman" | "WorkerW")
}

/// Top-level window that a click at `p` would land on (the caller must make its own overlay hit-test transparent).
pub fn root_at(p: POINT) -> HWND {
    unsafe {
        let h = WindowFromPoint(p);
        if h.is_invalid() { h } else { GetAncestor(h, GA_ROOT) }
    }
}

/// Fallback: visible top-level windows, front to back.
pub fn windows() -> Vec<(HWND, RECT)> {
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<(HWND, RECT)>) };
        let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
        if ex & (WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0) == 0
            && let Some(r) = rect_of(h) { out.push((h, r)); }
        BOOL(1)
    }
    let mut out = Vec::new();
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize)); }
    out
}
