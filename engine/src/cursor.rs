//! Cursor telemetry for a recording: position and shape every tick, clicks from a low-level mouse hook. The take never
//! has the cursor burned in; the exporter draws it from this (so the editor can smooth it and add click ripples).
//! Everything here runs on the recorder thread (the hook is called from that thread's message waits).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::*;

/// One telemetry point. `kind` uses OpenScreen's names (move, click, double-click, right-click, middle-click, mouseup).
/// Positions are screen pixels; `origin` is the recorded rect at that moment (it moves with a recorded window).
pub struct Sample { pub t_ms: i64, pub x: i32, pub y: i32, pub visible: bool, pub kind: &'static str, pub shape: usize, pub origin: RECT }

/// A cursor image: straight-alpha BGRA, top-down, with its hotspot.
pub struct Shape { pub hot_x: i32, pub hot_y: i32, pub w: u32, pub h: u32, pub px: Vec<u8> }

// Written by the hook thread, drained by the recorder thread.
static CLICKS: Mutex<Vec<(Instant, &'static str, POINT)>> = Mutex::new(Vec::new());

thread_local! {
    static LAST_DOWN: std::cell::Cell<Option<(u32, POINT)>> = const { std::cell::Cell::new(None) };
}

unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let m = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let kind = match wp.0 as u32 {
            WM_LBUTTONDOWN => {
                let dbl = LAST_DOWN.get().is_some_and(|(t, p)| {
                    m.time.wrapping_sub(t) <= unsafe { GetDoubleClickTime() }
                        && (m.pt.x - p.x).abs() <= unsafe { GetSystemMetrics(SM_CXDOUBLECLK) } / 2
                        && (m.pt.y - p.y).abs() <= unsafe { GetSystemMetrics(SM_CYDOUBLECLK) } / 2
                });
                LAST_DOWN.set(if dbl { None } else { Some((m.time, m.pt)) });
                Some(if dbl { "double-click" } else { "click" })
            }
            WM_RBUTTONDOWN => Some("right-click"),
            WM_MBUTTONDOWN => Some("middle-click"),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => Some("mouseup"),
            _ => None,
        };
        if let Some(k) = kind && let Ok(mut c) = CLICKS.lock() { c.push((Instant::now(), k, m.pt)); }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

pub struct Tracker {
    hook: Option<(u32, std::thread::JoinHandle<()>)>, // the hook's own thread: id (to post WM_QUIT) and handle
    ids: HashMap<isize, usize>,
    pub shapes: Vec<Shape>,
    pub samples: Vec<Sample>,
}

impl Tracker {
    /// Installs the click hook on a thread of its own: a low-level hook delays every mouse move on the machine while
    /// its thread is busy, and the recorder thread blocks in GDI grabs and the encoder.
    pub fn start() -> Self {
        if let Ok(mut c) = CLICKS.lock() { c.clear(); }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("pounce-clicks".into()).spawn(move || unsafe {
            LAST_DOWN.set(None);
            let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
            let h = SetWindowsHookExW(WH_MOUSE_LL, Some(hook), module, 0).ok();
            let _ = tx.send(windows::Win32::System::Threading::GetCurrentThreadId());
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 { let _ = TranslateMessage(&msg); DispatchMessageW(&msg); }
            if let Some(h) = h { let _ = UnhookWindowsHookEx(h); }
        });
        let hook = thread.ok().and_then(|t| rx.recv().ok().map(|id| (id, t)));
        Tracker { hook, ids: HashMap::new(), shapes: Vec::new(), samples: Vec::new() }
    }

    #[cfg(test)]
    pub fn hook_thread_id(&self) -> u32 { self.hook.as_ref().map_or(0, |(id, _)| *id) }

    /// Removes the click hook (also on drop).
    pub fn stop_hook(&mut self) {
        if let Some((id, t)) = self.hook.take() {
            unsafe { let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)); }
            let _ = t.join();
        }
    }

    /// Position and shape right now, at timeline time `t_ms`.
    pub fn tick(&mut self, t_ms: i64, origin: RECT) {
        let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        if unsafe { GetCursorInfo(&mut ci) }.is_err() { return; }
        let visible = ci.flags.0 & CURSOR_SHOWING.0 != 0 && !ci.hCursor.is_invalid();
        let shape = if visible { self.shape_id(ci.hCursor) } else { self.samples.last().map_or(0, |s| s.shape) };
        self.samples.push(Sample { t_ms, x: ci.ptScreenPos.x, y: ci.ptScreenPos.y, visible, kind: "move", shape, origin });
    }

    /// Moves the clicks the hook saw into the samples. `at` maps a click's instant to timeline ms (None: during a
    /// pause, dropped).
    pub fn take_clicks(&mut self, at: impl Fn(Instant) -> Option<i64>, origin: RECT) {
        let clicks = CLICKS.lock().map(|mut c| std::mem::take(&mut *c)).unwrap_or_default();
        let shape = self.samples.last().map_or(0, |s| s.shape);
        for (t, kind, p) in clicks {
            if let Some(t_ms) = at(t) { self.samples.push(Sample { t_ms, x: p.x, y: p.y, visible: true, kind, shape, origin }); }
        }
    }

    fn shape_id(&mut self, h: HCURSOR) -> usize {
        if let Some(&id) = self.ids.get(&(h.0 as isize)) { return id; }
        let id = self.shapes.len();
        self.shapes.push(capture_shape(h).unwrap_or(Shape { hot_x: 0, hot_y: 0, w: 1, h: 1, px: vec![0; 4] }));
        self.ids.insert(h.0 as isize, id);
        id
    }

    /// cursor.json: samples in time order (positions relative to their recorded rect, 0..1) and the shape files.
    pub fn json(&mut self) -> String {
        self.samples.sort_by_key(|s| s.t_ms);
        let samples: Vec<String> = self.samples.iter().map(|s| {
            let a = s.origin;
            let (w, h) = ((a.right - a.left).max(1) as f64, (a.bottom - a.top).max(1) as f64);
            format!("{{\"timeMs\":{},\"cx\":{:.5},\"cy\":{:.5},\"visible\":{},\"interactionType\":\"{}\",\"shape\":{}}}",
                s.t_ms, (s.x - a.left) as f64 / w, (s.y - a.top) as f64 / h, s.visible, s.kind, s.shape)
        }).collect();
        let shapes: Vec<String> = self.shapes.iter().enumerate().map(|(i, s)| format!(
            "{{\"id\":{i},\"file\":\"cursors/{i}.png\",\"hotX\":{},\"hotY\":{}}}", s.hot_x, s.hot_y)).collect();
        format!("{{\"samples\":[\n{}\n],\n\"shapes\":[\n{}\n]}}\n", samples.join(",\n"), shapes.join(",\n"))
    }
}

impl Drop for Tracker {
    fn drop(&mut self) { self.stop_hook(); }
}

/// The cursor's pixels with real alpha: draw it on black and on white; alpha is how much the background shows
/// through. Works for colour, monochrome and alpha cursors alike.
fn capture_shape(h: HCURSOR) -> Option<Shape> {
    unsafe {
        let icon = HICON(h.0);
        let mut ii = ICONINFO::default();
        GetIconInfo(icon, &mut ii).ok()?;
        let mut bm = BITMAP::default();
        GetObjectW(ii.hbmMask.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
        let color = !ii.hbmColor.is_invalid();
        let (w, ht) = (bm.bmWidth, if color { bm.bmHeight } else { bm.bmHeight / 2 });
        let _ = DeleteObject(ii.hbmMask.into());
        if color { let _ = DeleteObject(ii.hbmColor.into()); }
        if w <= 0 || ht <= 0 || w > 256 || ht > 256 { return None; }
        let on = |fill: u8| -> Option<Vec<u8>> {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -ht, biPlanes: 1,
                    biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok();
            let out = dib.and_then(|dib| {
                let old = SelectObject(dc, dib.into());
                std::ptr::write_bytes(bits as *mut u8, fill, (w * ht * 4) as usize);
                let ok = DrawIconEx(dc, 0, 0, icon, w, ht, 0, None, DI_NORMAL).is_ok();
                let px = ok.then(|| std::slice::from_raw_parts(bits as *const u8, (w * ht * 4) as usize).to_vec());
                SelectObject(dc, old);
                let _ = DeleteObject(dib.into());
                px
            });
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            out
        };
        let (black, white) = (on(0)?, on(255)?);
        let mut px = vec![0u8; black.len()];
        for i in (0..px.len()).step_by(4) {
            let a = 255 - (white[i + 1] as i32 - black[i + 1] as i32).clamp(0, 255);
            if a > 0 {
                for c in 0..3 { px[i + c] = (black[i + c] as i32 * 255 / a).min(255) as u8; }
            }
            px[i + 3] = a as u8;
        }
        Some(Shape { hot_x: ii.xHotspot as i32, hot_y: ii.yHotspot as i32, w: w as u32, h: ht as u32, px })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_hook_runs_on_its_own_thread() {
        // a low-level mouse hook stalls every mouse move on the machine while its thread is busy (GDI grabs, the
        // encoder): it must not share the recorder thread
        let t = Tracker::start();
        let id = t.hook_thread_id();
        assert!(id != 0 && id != unsafe { windows::Win32::System::Threading::GetCurrentThreadId() });
    }
}

#[cfg(test)]
mod race_tests {
    use super::*;

    #[test]
    fn hook_starts_and_stops_back_to_back() {
        // stopping right after starting must not lose the quit message (a thread has no message queue until it asks
        // for one; a WM_QUIT posted before that is dropped and the join waits forever)
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..300 { let mut t = Tracker::start(); t.stop_hook(); }
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_secs(30)).is_ok(), "start/stop hung");
    }
}
