//! Window chores egui doesn't do: find a viewport's HWND, make it a no-focus tool window, place it in physical pixels
//! (egui's positions are in scaled units and land wrong across mixed DPI: stage 0), keep it out of screenshots,
//! fade it, and read monitor work areas and scales.
use crate::geom::RectI;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::HSTRING;

pub fn find(title: &str) -> Option<HWND> { unsafe { FindWindowW(None, &HSTRING::from(title)) }.ok() }

/// `find` once, then the same window from `cache`: for windows that get renamed after they're found (the GIF window and
/// the editor take their real titles once placed, and must still be found for their motion and DPI re-checks).
pub fn find_cached(cache: &mut Option<isize>, title: &str) -> Option<HWND> {
    if let Some(h) = cache.map(|h| HWND(h as _)) && unsafe { IsWindow(Some(h)) }.as_bool() { return Some(h); }
    let h = find(title)?;
    *cache = Some(h.0 as isize);
    Some(h)
}

/// Never takes focus, no taskbar or Alt+Tab entry (toasts, the panel).
pub fn make_tool_noactivate(h: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize);
    }
}

/// Topmost, at `r` in physical pixels, shown without activating.
pub fn place(h: HWND, r: RectI) {
    unsafe { let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.l, r.t, r.w(), r.h(), SWP_NOACTIVATE | SWP_SHOWWINDOW); }
}

/// Moves `h` to (x, y) in physical pixels, same size (motion: no resize, so the content never jitters).
pub fn move_to(h: HWND, x: i32, y: i32) {
    unsafe { let _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE); }
}

/// Back to a plain window after a fade (see `set_opacity`).
pub fn clear_layered(h: HWND) {
    unsafe { let ex = GetWindowLongPtrW(h, GWL_EXSTYLE); SetWindowLongPtrW(h, GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as isize)); }
}

/// Places `h` at `want` unless it is already there; true when it moved. Call every pass: winit resizes a window
/// that lands on a monitor of another scale, and the taskbar or monitors can change the work area.
pub fn ensure_placed(h: HWND, want: RectI) -> bool {
    if rect(h) == want { return false; }
    place(h, want);
    true
}

/// Places a normal (activatable) window at `r` in physical pixels, not topmost, and brings it forward.
pub fn place_normal(h: HWND, r: RectI) {
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOP), r.l, r.t, r.w(), r.h(), SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(h);
    }
}

/// Where a window's drawing area sits inside its window rect (window-relative physical pixels): a frameless winit
/// window still has a 1 px frame strip at the top, which a window region would show as a light line (user 2026-11-05).
pub fn client_in_window(h: HWND) -> RectI {
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    let (w, mut c, mut o) = (rect(h), RECT::default(), POINT::default());
    unsafe { let _ = GetClientRect(h, &mut c); let _ = ClientToScreen(h, &mut o); }
    let (l, t) = (o.x - w.l, o.y - w.t);
    RectI { l, t, r: l + c.right, b: t + c.bottom }
}

/// Shows only `r` (drawing-area-relative physical pixels) of a window, with rounded corners of `radius` physical
/// pixels; the rest is neither drawn nor clicked. The panel uncovers itself this way (no resize, so nothing jitters),
/// and the rounding makes its box read as a soft floating card rather than a hard rectangle. `radius` is clamped to
/// half the shorter side (0 = square corners).
pub fn clip_round(h: HWND, r: RectI, radius: i32) {
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
    let c = client_in_window(h);
    let (l, t, rr, b) = ((r.l + c.l).max(c.l), (r.t + c.t).max(c.t), (r.r + c.l).min(c.r), (r.b + c.t).min(c.b));
    let d = (radius * 2).clamp(0, (rr - l).min(b - t));
    // right/bottom exclusive, matching the plain-rect region this replaces, so the panel keeps its exact size
    unsafe { let rgn = CreateRoundRectRgn(l, t, rr, b, d, d); let _ = SetWindowRgn(h, Some(rgn), true); }
}

/// Shows only the circle inside `r` (drawing-area-relative physical pixels): the tucked paw without its box.
pub fn clip_circle(h: HWND, r: RectI) {
    use windows::Win32::Graphics::Gdi::{CreateEllipticRgn, SetWindowRgn};
    let c = client_in_window(h);
    unsafe { let rgn = CreateEllipticRgn(r.l + c.l, r.t + c.t, r.r + c.l + 1, r.b + c.t + 1); let _ = SetWindowRgn(h, Some(rgn), true); }
}

/// Clips a window to a rounded rect (`diameter` = the corner's; the height makes a pill), as the C# Regions.
pub fn round_corners(h: HWND, w: i32, hgt: i32, diameter: i32) {
    use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
    let c = client_in_window(h); // never the 1 px frame strip a frameless window keeps at the top
    unsafe { let rgn = CreateRoundRectRgn(c.l, c.t, c.l + w.min(c.w()) + 1, c.t + hgt.min(c.h()) + 1, diameter, diameter); let _ = SetWindowRgn(h, Some(rgn), true); }
}

/// Pounce's icon in the title bar and the taskbar, at the sizes this window's monitor wants (Windows picks the
/// closest image in pounce.ico, so the 16 px one is drawn for 16 px, not a 256 px one squeezed).
pub fn set_app_icon(h: HWND) {
    use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    let dpi = unsafe { GetDpiForWindow(h) }.max(96);
    for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
        let size = unsafe { GetSystemMetricsForDpi(metric, dpi) };
        if let Some(icon) = app_icon(size) { unsafe { SendMessageW(h, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon))); } }
    }
}

/// The pounce.ico image nearest `size` (the smallest at least that big, else the largest) as an HICON; made once per
/// size and kept for the life of the app.
fn app_icon(size: i32) -> Option<isize> {
    static ICO: &[u8] = include_bytes!("../../../../pounce.ico");
    static MADE: std::sync::Mutex<Vec<(i32, isize)>> = std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().ok()?;
    if let Some(&(_, i)) = made.iter().find(|m| m.0 == size) { return Some(i); }
    let u32le = |o: usize| u32::from_le_bytes(ICO[o..o + 4].try_into().unwrap()) as usize;
    let entries = (0..u16::from_le_bytes([ICO[4], ICO[5]]) as usize).map(|i| 6 + i * 16)
        .map(|o| (if ICO[o] == 0 { 256 } else { ICO[o] as i32 }, u32le(o + 12), u32le(o + 8)));
    let (_, off, len) = entries.clone().filter(|e| e.0 >= size).min_by_key(|e| e.0).or_else(|| entries.max_by_key(|e| e.0))?;
    let icon = unsafe { CreateIconFromResourceEx(&ICO[off..off + len], true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) }.ok()?;
    made.push((size, icon.0 as isize));
    Some(icon.0 as isize)
}

/// Dark title bar (DWMWA_USE_IMMERSIVE_DARK_MODE), as Theme.DarkChrome.
pub fn dark_chrome(h: HWND) {
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let on: i32 = 1;
    unsafe { let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const i32 as _, 4); }
}

/// Keeps a window out of screenshots, recordings and screen shares (WDA_EXCLUDEFROMCAPTURE), or lets it back in.
pub fn exclude_from_capture(h: HWND, on: bool) {
    unsafe { let _ = SetWindowDisplayAffinity(h, if on { WINDOW_DISPLAY_AFFINITY(0x11) } else { WDA_NONE }); }
}

/// Whole-window opacity (1 = opaque) through a layered window.
pub fn set_opacity(h: HWND, o: f32) {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        if ex & WS_EX_LAYERED.0 as isize == 0 { SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize); }
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), (o.clamp(0.0, 1.0) * 255.0) as u8, LWA_ALPHA);
    }
}

fn info(m: HMONITOR) -> (RectI, RectI, f32) {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dx, mut dy) = (96u32, 96u32);
    unsafe { let _ = GetMonitorInfoW(m, &mut mi); let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy); }
    let r = |r: RECT| RectI { l: r.left, t: r.top, r: r.right, b: r.bottom };
    (r(mi.rcMonitor), r(mi.rcWork), dx as f32 / 96.0)
}

/// The primary monitor's work area and scale (1.0 = 96 dpi).
pub fn primary_work_area() -> (RectI, f32) { let (_, w, s) = info(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }); (w, s) }

/// The monitor nearest (x, y): its bounds, work area and scale.
pub fn monitor_at(x: i32, y: i32) -> (RectI, RectI, f32) { info(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) }) }

/// Window rect in physical pixels.
pub fn rect(h: HWND) -> RectI {
    let mut r = RECT::default();
    unsafe { let _ = GetWindowRect(h, &mut r); }
    RectI { l: r.left, t: r.top, r: r.right, b: r.bottom }
}

pub fn foreground(h: HWND) -> bool { unsafe { SetForegroundWindow(h) }.as_bool() }

pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe { let _ = GetCursorPos(&mut p); }
    (p.x, p.y)
}


#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::core::w;

    #[test]
    fn found_once_even_after_a_rename() {
        let h = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!("Pounce cache test"), WS_POPUP, -32000, -32000, 10, 10,
                None, None, GetModuleHandleW(None).ok().map(Into::into), None).unwrap()
        };
        let mut cache = None;
        assert_eq!(find_cached(&mut cache, "Pounce cache test"), Some(h));
        unsafe { let _ = SetWindowTextW(h, w!("Pounce GIF")); } // the real title, once placed
        assert_eq!(find_cached(&mut cache, "Pounce cache test"), Some(h), "still found after the rename");
        assert_eq!(find_cached(&mut None, "Pounce cache test"), None, "a plain find no longer can");
        unsafe { let _ = DestroyWindow(h); }
    }

    #[test]
    fn the_drawing_area_inside_the_frame() {
        let make = |style: WINDOW_STYLE| unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("Pounce client test"), style, -32000, -32000, 200, 100,
                None, None, GetModuleHandleW(None).ok().map(Into::into), None).unwrap()
        };
        let framed = make(WS_OVERLAPPEDWINDOW);
        let c = client_in_window(framed);
        assert!(c.t > 0 && c.l > 0 && c.r < 200 && c.b <= 100, "inside the frame: {c:?}");
        let bare = make(WS_POPUP);
        assert_eq!(client_in_window(bare), RectI { l: 0, t: 0, r: 200, b: 100 }, "no frame: all of it");
        unsafe { let _ = DestroyWindow(framed); let _ = DestroyWindow(bare); }
    }

    #[test]
    fn the_title_bar_gets_pounces_icon() {
        let h = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("Pounce icon test"), WS_OVERLAPPEDWINDOW, -32000, -32000, 100, 100,
                None, None, GetModuleHandleW(None).ok().map(Into::into), None).unwrap()
        };
        set_app_icon(h);
        for kind in [ICON_SMALL, ICON_BIG] {
            let icon = unsafe { SendMessageW(h, WM_GETICON, Some(WPARAM(kind as usize)), Some(LPARAM(0))) };
            assert_ne!(icon.0, 0, "icon {kind} set");
        }
        unsafe { let _ = DestroyWindow(h); }
    }

    #[test]
    fn placement_survives_a_resize_behind_our_back() {
        // winit resizes a window by old x new/old DPI when it lands on a monitor of another scale (stage 1 review)
        let h = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!("Pounce placement test"), WS_POPUP, -32000, -32000, 10, 10,
                None, None, GetModuleHandleW(None).ok().map(Into::into), None).unwrap()
        };
        let want = RectI { l: 100, t: 120, r: 165, b: 185 };
        assert!(ensure_placed(h, want), "first placement moves it");
        assert_eq!(rect(h), want);
        assert!(!ensure_placed(h, want), "already right: nothing to do");
        unsafe { let _ = SetWindowPos(h, None, 100, 120, 97, 97, SWP_NOZORDER | SWP_NOACTIVATE); } // the DPI resize
        assert!(ensure_placed(h, want), "a wrong size is corrected");
        assert_eq!(rect(h), want);
        unsafe { let _ = DestroyWindow(h); }
    }
}
