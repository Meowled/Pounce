//! The interactive capture: one borderless topmost window per monitor (so mixed-DPI setups render natively), each
//! presenting through a DXGI flip-model swap chain on the GPU that drives that monitor. Upright monitors are drawn
//! straight from their duplication texture, so the overlay can appear before any pixel has been copied to the CPU.
//! Windows and swap chains are created once and reused. Runs its own message loop until the user picks something,
//! like a modal dialog, on the caller's (UI) thread.

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObjectEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, Result, w};

use crate::grab::{self, Grabber, Shot};
use crate::render::{self, Purpose, Res, Scene};
use crate::snap;

pub enum Outcome {
    Cancel,
    Image(RECT, HWND), // the window, when one was clicked (HWND::default() for a drag, Enter or the desktop)
    Color(u32),
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Timings {
    pub acquire_ms: f32, // GPU-side grab of every monitor
    pub shown_ms: f32,   // hotkey → overlay on screen (upright monitors)
    pub ready_ms: f32,   // hotkey → everything ready (CPU copy, rotated/GDI monitors)
}

pub struct Captured {
    pub outcome: Outcome,
    pub px: Vec<u8>,
    pub stride: usize,
    pub t: Timings,
}

struct Win {
    hwnd: HWND,
    rect: RECT,
    monitor: usize,
    adapter: usize,
    swap: Option<IDXGISwapChain1>,
    target: Option<ID2D1Bitmap1>,
    upload: Option<ID2D1Bitmap1>, // CPU-sourced frame for rotated / GDI monitors
    latency: Option<HANDLE>,      // signalled when this swap chain can take another frame (max latency 1)
    shown: bool,
}

pub struct Engine {
    grabber: Grabber,
    res: Res,
    wins: Vec<Win>,
    shots: Vec<Shot>,
    snaps: Vec<(HWND, RECT)>,
    shown: Vec<crate::wgc::Shown>, // the windows as the snip started (a menu may close on the click)
    cur: POINT,
    down: Option<POINT>,
    hover: Option<RECT>,
    hover_window: Option<HWND>,
    done: Option<Outcome>,
    purpose: Purpose,
    dirty: bool,              // mouse moved since the last draw; drawn once the message queue is empty
    unread: Vec<usize>,       // monitors whose pixels aren't on the CPU yet (read between moves, or at the end)
    drawn_sel: Option<RECT>,  // what the last draw showed, so the next one redraws only monitors that change
    drawn_cur: POINT,
}

thread_local! {
    // ManuallyDrop: never release GPU objects from a thread-exit destructor (graphics DLLs may already be unloading at
    // process exit). The app calls `release` (lib.rs) to let go explicitly.
    // true only while hit() is asking Windows which window is under the cursor
    static PROBING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ENGINE: std::mem::ManuallyDrop<RefCell<Option<Engine>>> = const { std::mem::ManuallyDrop::new(RefCell::new(None)) };
}

/// Run `f` against the engine unless it's already borrowed (re-entrant window messages fall through to DefWindowProc).
fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> Option<R> {
    ENGINE.with(|e| e.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

const CLASS: windows::core::PCWSTR = w!("PounceCaptureOverlay");

/// Factories, devices, duplication sessions, window class and one hidden window + swap chain per monitor, so the
/// first capture is as fast as every other. Rebuilds itself when the monitor layout changes.
pub fn init() -> Result<()> {
    let mons = grab::monitors();
    let fresh = ENGINE.with(|e| e.borrow().as_ref().is_none_or(|e| e.grabber.mons != mons));
    if fresh {
        ENGINE.with(|e| { if let Some(old) = e.borrow_mut().take() { old.destroy(); } });
        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None)?.into();
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance,
                hCursor: LoadCursorW(None, IDC_CROSS)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&wc); // 0 when already registered by an earlier engine in this process: fine
        }
        let grabber = Grabber::new(&mons)?;
        let res = Res::new(&grabber.d2d)?;
        let mut engine = Engine { grabber, res, wins: Vec::new(), shots: Vec::new(), snaps: Vec::new(), shown: Vec::new(), cur: POINT::default(), down: None, hover: None, hover_window: None, done: None, purpose: Purpose::Screenshot, dirty: false, unread: Vec::new(), drawn_sel: None, drawn_cur: POINT::default() };
        engine.build_windows()?;
        // One hidden dry run: first-use costs (shader compiles, glyph caches, first frames) land here, not on the hotkey.
        let _ = engine.begin(false);
        engine.finish();
        ENGINE.with(|e| *e.borrow_mut() = Some(engine));
    }
    Ok(())
}

/// Tear everything down (windows, GPU objects). Safe to call any time; `init` brings it back.
pub fn shutdown() {
    ENGINE.with(|e| { if let Some(old) = e.borrow_mut().take() { old.destroy(); } });
}

/// What a finished pick is: a drag is always an area; a click picks the hovered window (or, over the desktop, the
/// monitor, with no window).
pub(crate) fn picked(sel: RECT, hover_window: Option<HWND>, dragging: bool) -> (RECT, HWND) {
    (sel, if dragging { HWND::default() } else { hover_window.unwrap_or_default() })
}

/// Held for the length of one interactive capture. The capture's modal loop dispatches every message on the thread
/// (hotkeys included); a second capture started from inside it would leave the outer one waiting forever.
pub(crate) struct CaptureGuard;

thread_local! { static IN_CAPTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

impl CaptureGuard {
    pub(crate) fn enter() -> Option<CaptureGuard> {
        IN_CAPTURE.with(|f| if f.get() { None } else { f.set(true); Some(CaptureGuard) })
    }
}

impl Drop for CaptureGuard {
    fn drop(&mut self) { IN_CAPTURE.with(|f| f.set(false)); }
}

pub fn capture(purpose: Purpose) -> Result<Captured> {
    let Some(_busy) = CaptureGuard::enter() else {
        return Ok(Captured { outcome: Outcome::Cancel, px: Vec::new(), stride: 0, t: Timings::default() });
    };
    init()?;
    with(|e| e.purpose = purpose);
    let t = with(|e| e.begin(true)).unwrap_or(Ok(Timings::default()))?;
    loop {
        if with(|e| e.done.is_some()).unwrap_or(true) { break; }
        if let Some(code) = drain() {
            unsafe { PostQuitMessage(code) }; // hand WM_QUIT back to the host's loop
            with(|e| e.done = Some(Outcome::Cancel));
            break;
        }
        if with(|e| e.done.is_some()).unwrap_or(true) { break; }
        // all pending input handled: draw once for all of it, then any idle work, then sleep until the next message
        if with(|e| e.flush()).unwrap_or(false) { continue; }
        if with(|e| e.read_next()).unwrap_or(false) { continue; }
        unsafe { let _ = MsgWaitForMultipleObjectsEx(None, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE); }
    }
    let mut c = with(|e| e.finish()).unwrap_or(Captured { outcome: Outcome::Cancel, px: Vec::new(), stride: 0, t: Timings::default() });
    c.t = t;
    Ok(c)
}

/// Bench hook: the full capture pipeline (grab, render, present to the hidden windows, CPU copy) without showing.
pub fn prepare_only() -> Result<Timings> {
    init()?;
    let r = with(|e| e.begin(false)).unwrap_or(Ok(Timings::default()));
    with(|e| { e.finish(); });
    r
}

/// Non-interactive grab of every monitor to CPU memory (for "capture this screen").
pub fn shots() -> Result<Vec<Shot>> {
    init()?;
    with(|e| { e.grabber.acquire(); e.grabber.readback() }).ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))
}

impl Engine {
    fn destroy(self) {
        for w in self.wins {
            unsafe {
                if let Some(h) = w.latency { let _ = CloseHandle(h); }
                let _ = DestroyWindow(w.hwnd);
            }
        }
    }

    fn build_windows(&mut self) -> Result<()> {
        for (i, &m) in self.grabber.mons.clone().iter().enumerate() {
            let hwnd = unsafe {
                CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("Pounce capture"), WS_POPUP,
                    m.left, m.top, m.right - m.left, m.bottom - m.top, None, None, Some(GetModuleHandleW(None)?.into()), None)?
            };
            unsafe {
                let off = BOOL(1);
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &off as *const _ as _, 4); // no fade-in
            }
            let mut win = Win { hwnd, rect: m, monitor: i, adapter: self.grabber.adapter_for(i), swap: None, target: None, upload: None, latency: None, shown: false };
            let _ = self.make_swap(&mut win); // retried lazily if it fails now
            self.wins.push(win);
        }
        Ok(())
    }

    fn make_swap(&self, w: &mut Win) -> Result<()> {
        let a = &self.grabber.adapters[w.adapter];
        let factory: IDXGIFactory2 = unsafe { a.device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()? };
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: (w.rect.right - w.rect.left) as u32,
            Height: (w.rect.bottom - w.rect.top) as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            // waitable + max latency 1: a frame is never queued behind another, so what's on screen is the latest move
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            ..Default::default()
        };
        let swap = unsafe { factory.CreateSwapChainForHwnd(&a.device, w.hwnd, &desc, None, None)? };
        if let Ok(s2) = swap.cast::<IDXGISwapChain2>() {
            unsafe {
                let _ = s2.SetMaximumFrameLatency(1);
                if let Some(old) = w.latency.take() { let _ = CloseHandle(old); }
                let h = s2.GetFrameLatencyWaitableObject();
                if !h.is_invalid() { w.latency = Some(h); }
            }
        }
        let surface: IDXGISurface = unsafe { swap.GetBuffer(0)? };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0, dpiY: 96.0, // 1 DIP = 1 physical pixel; UI scale is applied by hand
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        w.target = Some(unsafe { a.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))? });
        w.swap = Some(swap);
        Ok(())
    }

    /// Grab, draw, show. Upright GPU monitors go on screen first; the CPU copy (for the result, the colour readout,
    /// rotated and GDI monitors) follows right behind while the user is already looking at the overlay.
    fn begin(&mut self, show: bool) -> Result<Timings> {
        let t0 = Instant::now();
        let ms = |t: Instant| t.elapsed().as_secs_f32() * 1000.0;
        let mut t = Timings::default();
        // whoever triggered us (a button click, a tray click) may still hold the mouse; take it back so the overlay
        // gets every mouse move from the first frame
        if show { unsafe { let _ = ReleaseCapture(); } }
        self.grabber.acquire();
        t.acquire_ms = ms(t0);
        self.snaps = snap::windows();
        self.shown = crate::wgc::shown(None);
        unsafe { let _ = GetCursorPos(&mut self.cur); }
        self.down = None;
        self.done = None;
        self.shots = Vec::new();
        (self.hover, self.hover_window) = self.hit();
        for w in &mut self.wins { w.upload = None; }

        let gpu: Vec<usize> = (0..self.wins.len()).filter(|&i| self.grabber.output(self.wins[i].monitor).is_some_and(|o| o.drawable())).collect();
        for &i in &gpu { self.render(i, false); }
        if show { for &i in &gpu { self.show(i); } }
        t.shown_ms = ms(t0);

        // only a monitor the GPU can't draw needs its pixels now (to be shown at all); the rest are read between mouse
        // moves or at the end, so a big monitor's 15+ ms copy never holds up the start of a drag
        self.unread = (0..self.grabber.mons.len()).collect();
        for i in 0..self.wins.len() {
            if gpu.contains(&i) { continue; }
            let m = self.wins[i].monitor;
            self.read(m);
            let _ = self.upload(i);
            self.render(i, false);
            if show { self.show(i); }
        }
        if show {
            unsafe { let _ = SetCursor(None); } // ours is drawn with the picture (see render::draw)
            self.render_all();
        }
        t.ready_ms = ms(t0);
        if grab::trace() { eprintln!("  {t:?}"); }
        Ok(t)
    }

    /// Brings one monitor's pixels to the CPU, if they aren't yet.
    fn read(&mut self, monitor: usize) {
        let Some(k) = self.unread.iter().position(|&m| m == monitor) else { return };
        self.unread.remove(k);
        if let Some(s) = self.grabber.readback_one(monitor) { self.shots.push(s); }
    }

    /// Idle work: the cursor's monitor, for the loupe colour, and never mid-drag (a 4K copy is ~16 ms). The other
    /// monitors wait for the end, where nobody feels it. False when there's nothing to do.
    fn read_next(&mut self) -> bool {
        if self.down.is_some() { return false; }
        let Some(m) = self.win_at(self.cur).map(|w| w.monitor).filter(|m| self.unread.contains(m)) else { return false };
        self.read(m);
        self.dirty = true;
        true
    }

    fn show(&mut self, i: usize) {
        let w = &mut self.wins[i];
        unsafe {
            let _ = SetWindowPos(w.hwnd, Some(HWND_TOPMOST), w.rect.left, w.rect.top, w.rect.right - w.rect.left,
                w.rect.bottom - w.rect.top, SWP_SHOWWINDOW | SWP_NOACTIVATE);
        }
        w.shown = true;
        let p = self.cur;
        if p.x >= w.rect.left && p.x < w.rect.right && p.y >= w.rect.top && p.y < w.rect.bottom {
            unsafe { let _ = SetForegroundWindow(w.hwnd); } // keyboard focus for Esc / Enter / C / arrows
        }
    }

    fn upload(&mut self, i: usize) -> Result<()> {
        let w = &self.wins[i];
        let Some(shot) = self.shots.iter().find(|s| s.rect == w.rect) else { return Ok(()) };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, ..Default::default()
        };
        let size = D2D_SIZE_U { width: shot.width() as u32, height: shot.height() as u32 };
        let bmp = unsafe { self.grabber.adapters[w.adapter].dc.CreateBitmap(size, Some(shot.px.as_ptr() as _), shot.stride as u32, &props)? };
        self.wins[i].upload = Some(bmp);
        Ok(())
    }

    fn finish(&mut self) -> Captured {
        for w in &mut self.wins {
            if w.shown { unsafe { let _ = ShowWindow(w.hwnd, SW_HIDE); } }
            w.shown = false;
            w.upload = None;
        }
        unsafe { let _ = ReleaseCapture(); }
        let mut outcome = self.done.take().unwrap_or(Outcome::Cancel);
        if self.purpose == Purpose::Screenshot && matches!(outcome, Outcome::Image(..)) {
            while let Some(&m) = self.unread.first() { self.read(m); } // the picture needs every monitor it covers
        }
        let (px, stride) = match outcome {
            // a window clicked: that window on its own, not what covers it (the screen as it was, if it can't be had)
            Outcome::Image(r, w) if self.purpose == Purpose::Screenshot && !w.is_invalid() => match crate::wgc::snapshot(w) {
                Ok((b, live)) => {
                    // as it showed when the snip started (the click ends hovers and menus); live only where covered
                    let px = crate::wgc::as_shown(w, b, live, &self.shown, &self.shots);
                    outcome = Outcome::Image(b, w);
                    (px, (b.right - b.left) as usize * 4)
                }
                Err(e) => { crate::warn(format!("window screenshot unavailable ({e}); using the screen")); grab::compose(&self.shots, r) }
            },
            Outcome::Image(r, _) if self.purpose == Purpose::Screenshot => grab::compose(&self.shots, r),
            _ => (Vec::new(), 0), // picking an area to record needs only the rect
        };
        self.purpose = Purpose::Screenshot;
        self.shots = Vec::new(); // the CPU copy is only needed while capturing
        Captured { outcome, px, stride, t: Timings::default() }
    }

    fn win_at(&self, p: POINT) -> Option<&Win> {
        self.wins.iter().find(|w| p.x >= w.rect.left && p.x < w.rect.right && p.y >= w.rect.top && p.y < w.rect.bottom)
    }

    /// The window under the cursor. Asks Windows' own hit test (what a click would land on) with our overlay made
    /// hit-test transparent for the duration, so invisible/transparent overlay windows from other apps are skipped.
    /// And the window itself (None for the desktop, which picks the monitor).
    fn hit(&self) -> (Option<RECT>, Option<HWND>) {
        let p = self.cur;
        let inside = |r: &RECT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
        PROBING.with(|f| f.set(true));
        let root = snap::root_at(p);
        PROBING.with(|f| f.set(false));
        if !root.is_invalid() {
            if snap::is_desktop(root) { return (self.win_at(p).map(|w| w.rect), None); } // wallpaper → just this monitor
            if let Some(r) = snap::rect_of(root).filter(inside) { return (Some(self.clip(r)), Some(root)); }
        }
        // fallback (e.g. the hit window is hidden from captures): front-most listed window containing the point
        match self.snaps.iter().find(|(_, r)| inside(r)) {
            Some((h, r)) => (Some(self.clip(*r)), Some(*h)),
            None => (None, None),
        }
    }

    fn bounds(&self) -> RECT {
        self.grabber.mons.iter().fold(RECT { left: i32::MAX, top: i32::MAX, right: i32::MIN, bottom: i32::MIN }, |a, m| RECT {
            left: a.left.min(m.left), top: a.top.min(m.top), right: a.right.max(m.right), bottom: a.bottom.max(m.bottom),
        })
    }

    fn clip(&self, r: RECT) -> RECT {
        let b = self.bounds();
        RECT { left: r.left.max(b.left), top: r.top.max(b.top), right: r.right.min(b.right), bottom: r.bottom.min(b.bottom) }
    }

    fn dragging(&self) -> bool {
        self.down.is_some_and(|d| (self.cur.x - d.x).abs() > 3 || (self.cur.y - d.y).abs() > 3)
    }

    fn selection(&self) -> Option<RECT> {
        if !self.dragging() { return self.hover; }
        let d = self.down?;
        Some(self.clip(RECT {
            left: d.x.min(self.cur.x), top: d.y.min(self.cur.y),
            right: d.x.max(self.cur.x) + 1, bottom: d.y.max(self.cur.y) + 1,
        }))
    }

    fn pixel(&self) -> Option<u32> {
        self.shots.iter().find_map(|s| s.pixel(self.cur.x, self.cur.y))
    }

    fn render_all(&mut self) {
        for i in 0..self.wins.len() { if self.wins[i].shown { self.render(i, false); } }
        self.drawn();
    }

    /// Redraw after mouse moves, once the message queue is empty: only the monitors whose picture changes (the old
    /// and new cursor monitor for the crosshair, loupe and hint; any monitor the old or new selection touches, padded
    /// for its size badge). Returns whether anything was drawn.
    fn flush(&mut self) -> bool {
        if !self.dirty { return false; }
        self.dirty = false;
        let at = |p: POINT, w: &Win| p.x >= w.rect.left && p.x < w.rect.right && p.y >= w.rect.top && p.y < w.rect.bottom;
        // wait until the cursor's monitor can take a frame, THEN read the mouse: the frame shows where it is now, not
        // where it was when the move came in up to a frame earlier (that gap is what makes a drag feel heavy)
        let first = self.wins.iter().position(|w| w.shown && at(self.cur, w));
        if let Some(h) = first.and_then(|i| self.wins[i].latency) { unsafe { let _ = WaitForSingleObjectEx(h, 16, true); } }
        let mut now = POINT::default();
        unsafe { let _ = GetCursorPos(&mut now); }
        if now != self.cur {
            self.cur = now;
            if self.down.is_none() { (self.hover, self.hover_window) = self.hit(); }
        }
        let grow = |r: RECT, m: i32| RECT { left: r.left - m, top: r.top - m, right: r.right + m, bottom: r.bottom + m };
        let touches = |a: &RECT, b: &RECT| a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
        let areas: Vec<RECT> = [self.drawn_sel, self.selection()].into_iter().flatten().map(|r| grow(r, 96)).collect();
        for i in 0..self.wins.len() {
            let w = &self.wins[i];
            if !w.shown { continue; }
            // the monitor waited for is drawn whatever happened (its frame slot is taken)
            if Some(i) == first || at(self.cur, w) || at(self.drawn_cur, w) || areas.iter().any(|a| touches(a, &w.rect)) { self.render(i, Some(i) == first); }
        }
        self.drawn();
        true
    }

    fn drawn(&mut self) {
        self.drawn_sel = self.selection();
        self.drawn_cur = self.cur;
        probe(|p| {
            p.s.renders += 1;
            let t = POSTED_NS.swap(0, std::sync::atomic::Ordering::SeqCst);
            if t != 0 {
                let ms = (probe_ns() - t) as f32 / 1e6;
                p.lat_sum += ms;
                if let Some(slot) = p.s.first_ms.iter_mut().find(|x| **x == 0.0) { *slot = ms; }
                p.s.max_ms = p.s.max_ms.max(ms);
            }
        });
    }

    /// `waited`: the caller already waited for this swap chain's frame slot.
    fn render(&mut self, i: usize, waited: bool) {
        if self.wins[i].swap.is_none() {
            let mut w = std::mem::replace(&mut self.wins[i], Win { hwnd: HWND::default(), rect: RECT::default(), monitor: 0, adapter: 0, swap: None, target: None, upload: None, latency: None, shown: false });
            let _ = self.make_swap(&mut w);
            self.wins[i] = w;
        }
        let cursor = self.win_at(self.cur).map(|w| (w.rect, w.hwnd)).unwrap_or((self.wins[i].rect, self.wins[i].hwnd));
        let s = unsafe { GetDpiForWindow(cursor.1) } as f32 / 96.0;
        let scene = Scene {
            purpose: self.purpose,
            monitor: self.wins[i].rect,
            cursor_monitor: cursor.0,
            cur: (self.cur.x, self.cur.y),
            sel: self.selection(),
            dragging: self.dragging(),
            s: if s > 0.0 { s } else { 1.0 },
            pixel: self.pixel(),
        };
        let w = &self.wins[i];
        let source: Option<&ID2D1Bitmap1> = w.upload.as_ref().or_else(|| self.grabber.output(w.monitor).filter(|o| o.drawable()).and_then(|o| o.bitmap.as_ref()));
        let (Some(swap), Some(target), Some(source)) = (&w.swap, &w.target, source) else { return };
        let dc = &self.grabber.adapters[w.adapter].dc;
        // wait (bounded) until this swap chain can take a frame, so the frame we draw is shown next, not queued
        if !waited && let Some(h) = w.latency { unsafe { let _ = WaitForSingleObjectEx(h, 16, true); } }
        let lost = unsafe {
            dc.SetTarget(target);
            dc.BeginDraw();
            let drawn = render::draw(dc, &self.res, source, &scene);
            let ended = dc.EndDraw(None, None);
            dc.SetTarget(None);
            // never vsync-wait here: Present(1) on a 4K monitor made the whole mouse lag (tried and reverted)
            let presented = swap.Present(0, DXGI_PRESENT(0));
            let cap = swap.cast::<IDXGISwapChain2>().ok().and_then(|s2| s2.GetMaximumFrameLatency().ok()).unwrap_or(3);
            probe(|p| {
                p.s.monitors_drawn += 1;
                p.s.latency_cap = p.s.latency_cap.max(cap);
                let mut now = POINT::default();
                let _ = GetCursorPos(&mut now);
                p.trail_sum += (((now.x - scene.cur.0).pow(2) + (now.y - scene.cur.1).pow(2)) as f32).sqrt();
                p.trail_n += 1;
            });
            drawn.is_err() || ended.is_err() || presented.is_err()
        };
        if lost {
            // device removed / reset (driver update, GPU switch): rebuild everything on the next capture
            let w = &mut self.wins[i];
            w.swap = None;
            w.target = None;
        }
    }

    fn set_done(&mut self, o: Outcome) {
        if self.done.is_none() { self.done = Some(o); }
    }

    fn on_message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM) -> Option<LRESULT> {
        let idx = self.wins.iter().position(|w| w.hwnd == hwnd)?;
        // the real cursor position, not client coords + our window origin: immune to any window placement surprise
        let at = || { let mut p = POINT::default(); unsafe { let _ = GetCursorPos(&mut p); } p };
        match msg {
            WM_MOUSEMOVE => {
                let p = at();
                if p != self.cur {
                    probe(|p| p.s.moves += 1);
                    self.cur = p;
                    if self.down.is_none() { (self.hover, self.hover_window) = self.hit(); }
                    self.dirty = true;
                }
            }
            WM_LBUTTONDOWN => {
                self.cur = at();
                self.down = Some(self.cur);
                unsafe { SetCapture(hwnd); } // keep getting moves when the drag crosses onto another monitor
            }
            WM_LBUTTONUP if self.down.is_some() => {
                self.cur = at();
                unsafe { let _ = ReleaseCapture(); }
                match self.selection() {
                    Some(r) if r.right - r.left >= 2 && r.bottom - r.top >= 2 => {
                        let (r, w) = picked(r, self.hover_window, self.dragging());
                        self.set_done(Outcome::Image(r, w));
                    }
                    _ => { self.down = None; self.render_all(); }
                }
            }
            WM_RBUTTONDOWN => self.set_done(Outcome::Cancel),
            WM_KEYDOWN => {
                let k = wp.0 as u16;
                if k == VK_ESCAPE.0 { self.set_done(Outcome::Cancel); }
                else if k == VK_RETURN.0 {
                    if let Some(w) = self.win_at(self.cur) { let r = w.rect; self.set_done(Outcome::Image(r, HWND::default())); }
                } else if k == b'C' as u16 && self.purpose == Purpose::Screenshot {
                    if let Some(m) = self.win_at(self.cur).map(|w| w.monitor) { self.read(m); }
                    let c = self.pixel().unwrap_or(0);
                    self.set_done(Outcome::Color(c));
                } else {
                    let (dx, dy) = match k {
                        x if x == VK_LEFT.0 => (-1, 0), x if x == VK_RIGHT.0 => (1, 0),
                        x if x == VK_UP.0 => (0, -1), x if x == VK_DOWN.0 => (0, 1), _ => (0, 0),
                    };
                    if (dx, dy) != (0, 0) { unsafe { let _ = SetCursorPos(self.cur.x + dx, self.cur.y + dy); } }
                }
            }
            WM_PAINT => {
                unsafe {
                    let mut ps = PAINTSTRUCT::default();
                    BeginPaint(hwnd, &mut ps);
                    let _ = EndPaint(hwnd, &ps);
                }
                if self.wins[idx].shown { self.render(idx, false); }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // while hit() asks "what's under the cursor?", our overlay steps aside (only same-thread windows are asked)
        WM_NCHITTEST if PROBING.with(|f| f.get()) => return LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => return LRESULT(1),
        // no system cursor over the overlay: it's drawn with the picture, so it can't run ahead of the selection
        WM_SETCURSOR => { unsafe { let _ = SetCursor(None); } return LRESULT(1); }
        WM_DPICHANGED => return LRESULT(0), // monitor-sized on purpose; don't let Windows rescale it
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        _ => {}
    }
    if let Some(Some(r)) = with(|e| e.on_message(hwnd, msg, wp)) { return r; }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Self-test for the hover targeting: a small test window of the overlay's class must be what Windows reports under
/// the cursor normally, and must step aside while probing. Also reports which window each method picks right there.
pub fn probe_selftest() -> std::result::Result<String, String> {
    init().map_err(|e| e.to_string())?;
    let mut p = POINT::default();
    unsafe { let _ = GetCursorPos(&mut p); }
    let hwnd = unsafe {
        CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, CLASS, w!("Pounce probe test"), WS_POPUP,
            p.x - 40, p.y - 40, 80, 80, None, None, GetModuleHandleW(None).ok().map(|m| m.into()), None)
    }.map_err(|e| e.to_string())?;
    unsafe { let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), p.x - 40, p.y - 40, 80, 80, SWP_SHOWWINDOW | SWP_NOACTIVATE); }
    let seen = snap::root_at(p);
    PROBING.with(|f| f.set(true));
    let through = snap::root_at(p);
    PROBING.with(|f| f.set(false));
    unsafe { let _ = DestroyWindow(hwnd); }
    if seen != hwnd { return Err("hit test did not see the overlay window".into()); }
    if through == hwnd { return Err("overlay did not step aside while probing".into()); }
    let class = |h: HWND| { let mut b = [0u16; 64]; let n = unsafe { GetClassNameW(h, &mut b) } as usize; String::from_utf16_lossy(&b[..n]) };
    let inside = |r: &RECT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
    let old = snap::windows().into_iter().find(|(_, r)| inside(r)).map(|(h, _)| h).unwrap_or_default();
    Ok(format!("ok; under cursor: hit test → {} | old list method → {}", class(through), class(old)))
}

/// Diagnostic: sample a grid over every monitor and report where the old z-order list disagrees with Windows' hit test,
/// naming the window class the list wrongly picked (class names only).
pub fn probe_disagreements() -> String {
    let class = |h: HWND| { let mut b = [0u16; 64]; let n = unsafe { GetClassNameW(h, &mut b) } as usize; String::from_utf16_lossy(&b[..n]) };
    let list = snap::windows();
    let mut wrong: std::collections::BTreeMap<String, usize> = Default::default();
    let (mut total, mut bad) = (0, 0);
    for m in grab::monitors() {
        for gy in 0..20 {
            for gx in 0..40 {
                let p = POINT { x: m.left + (m.right - m.left) * (2 * gx + 1) / 80, y: m.top + (m.bottom - m.top) * (2 * gy + 1) / 40 };
                let truth = snap::root_at(p);
                if truth.is_invalid() || snap::is_desktop(truth) { continue; }
                total += 1;
                let inside = |r: &RECT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
                if let Some((h, _)) = list.iter().find(|(_, r)| inside(r))
                    && *h != truth { bad += 1; *wrong.entry(format!("{} (over {})", class(*h), class(truth))).or_default() += 1; }
            }
        }
    }
    format!("old method wrong at {bad}/{total} sampled points: {wrong:?}")
}

/// Diagnostic: each overlay window's real rect vs the monitor it is meant to cover.
pub fn window_rects() -> Vec<String> {
    let _ = init();
    with(|e| e.wins.iter().map(|w| {
        let mut r = RECT::default();
        unsafe { let _ = GetWindowRect(w.hwnd, &mut r); }
        let ok = if r == w.rect { "ok" } else { "MISMATCH" };
        format!("{ok}: want {},{} {}x{} got {},{} {}x{} (dpi {})", w.rect.left, w.rect.top, w.rect.right - w.rect.left, w.rect.bottom - w.rect.top,
            r.left, r.top, r.right - r.left, r.bottom - r.top, unsafe { GetDpiForWindow(w.hwnd) })
    }).collect()).unwrap_or_default()
}

/// Drag-latency numbers from `drag_probe` (bench `--drag`).
#[derive(Default, Clone, Copy, Debug)]
pub struct DragStats {
    pub moves: u32,          // mouse moves the overlay saw
    pub renders: u32,        // redraw passes
    pub monitors_drawn: u32, // monitor draws across all passes
    pub avg_ms: f32,         // move posted → the Present that shows it
    pub max_ms: f32,
    pub latency_cap: u32,    // most frames any swap chain may queue (DXGI default 3; the fix sets 1)
    pub trail_px: f32,       // at each Present: how far the real mouse is from where the frame drew it (the lag you see)
    pub first_ms: [f32; 5],  // the first frames after the button went down (a slow drag start shows here)
    pub fps: f32,            // frames drawn per second while the mouse moved (a GPU-bound monitor shows here)
}

#[derive(Default)]
struct Probe { s: DragStats, lat_sum: f32, trail_sum: f32, trail_n: u32 }

// First move posted since the last draw, in ns since PROBE_T0 (0 = none). Written by the probe's poster thread.
static PROBE_T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
static POSTED_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn probe_ns() -> u64 { PROBE_T0.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1 }

thread_local! { static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) }; }

fn probe(f: impl FnOnce(&mut Probe)) { PROBE.with(|p| { if let Some(p) = p.borrow_mut().as_mut() { f(p) } }); }

/// Shows the overlay and fakes a drag: button down at the primary monitor's centre, then `moves` cursor steps 4 px
/// apart, 1 ms apart, posted from another thread (like real input, they arrive while a frame is being drawn) while
/// this thread runs the capture loop. Moves the real mouse for about a second, then cancels.
pub fn drag_probe(moves: u32) -> Result<DragStats> {
    init()?;
    let mut home = POINT::default();
    unsafe { let _ = GetCursorPos(&mut home); }
    // POUNCE_DRAG_MONITOR=<index> drags on that monitor; default the primary
    let mons = grab::monitors();
    let pick = std::env::var("POUNCE_DRAG_MONITOR").ok().and_then(|v| v.parse::<usize>().ok()).and_then(|i| mons.get(i).copied());
    let start = pick.or_else(|| mons.into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0))
        .map(|m| POINT { x: (m.left + m.right) / 2 - 240, y: (m.top + m.bottom) / 2 - 120 }).unwrap_or_default();
    unsafe { let _ = SetCursorPos(start.x, start.y); }
    with(|e| e.begin(true)).unwrap_or(Ok(Timings::default()))?;
    pump_for(50);
    PROBE.with(|p| *p.borrow_mut() = Some(Probe::default()));
    let hwnd = with(|e| e.win_at(start).map(|w| w.hwnd)).flatten().unwrap_or_default();
    unsafe { let _ = PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(1), LPARAM(0)); }
    pump_for(5);
    POSTED_NS.store(0, std::sync::atomic::Ordering::SeqCst);
    let target = hwnd.0 as isize;
    let poster = std::thread::spawn(move || {
        let hwnd = HWND(target as _);
        for i in 0..moves as i32 {
            unsafe { let _ = SetCursorPos(start.x + 4 * i, start.y + 2 * i); }
            let _ = POSTED_NS.compare_exchange(0, probe_ns(), std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst);
            unsafe { let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(1), LPARAM(0)); }
            std::thread::sleep(std::time::Duration::from_millis(4)); // ~250 moves a second, like a real mouse
        }
    });
    let t_post = Instant::now();
    let renders_before = PROBE.with(|p| p.borrow().as_ref().map_or(0, |p| p.s.renders));
    while !poster.is_finished() { pump_for(1); }
    let drag_s = t_post.elapsed().as_secs_f32();
    let drag_renders = PROBE.with(|p| p.borrow().as_ref().map_or(0, |p| p.s.renders)) - renders_before;
    if grab::trace() { eprintln!("  poster ran {:.0} ms", t_post.elapsed().as_secs_f32() * 1000.0); }
    let _ = poster.join();
    pump_for(100);
    with(|e| { e.set_done(Outcome::Cancel); e.finish(); });
    unsafe { let _ = SetCursorPos(home.x, home.y); }
    let p = PROBE.with(|p| p.borrow_mut().take()).unwrap_or_default();
    let mut s = p.s;
    s.avg_ms = if s.renders > 0 { p.lat_sum / s.renders as f32 } else { 0.0 };
    s.trail_px = if p.trail_n > 0 { p.trail_sum / p.trail_n as f32 } else { 0.0 };
    s.fps = drag_renders as f32 / drag_s.max(0.001);
    Ok(s)
}

/// Dispatch messages for `ms` milliseconds (the probe's stand-in for the capture loop).
fn pump_for(ms: u64) {
    let until = Instant::now() + std::time::Duration::from_millis(ms);
    while Instant::now() < until {
        let _ = drain();
        with(|e| e.flush());
        std::thread::yield_now();
    }
}

/// Dispatch every queued message. Some(exit code) if WM_QUIT came out of the queue.
fn drain() -> Option<i32> {
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
        if msg.message == WM_QUIT { return Some(msg.wParam.0 as i32); }
        unsafe { let _ = TranslateMessage(&msg); DispatchMessageW(&msg); }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_carries_window() {
        let sel = RECT { left: 10, top: 10, right: 210, bottom: 110 };
        let win = HWND(0x1234 as _);
        assert_eq!(picked(sel, Some(win), false), (sel, win), "a click on a window picks that window");
        assert_eq!(picked(sel, Some(win), true), (sel, HWND::default()), "a drag is an area, never a window");
        assert_eq!(picked(sel, None, false), (sel, HWND::default()), "the desktop picks the monitor");
    }

    #[test]
    fn nested_capture_is_refused() {
        // a hotkey dispatched inside the overlay's modal loop must not start a second, nested capture
        let outer = CaptureGuard::enter();
        assert!(outer.is_some());
        assert!(CaptureGuard::enter().is_none());
        drop(outer);
        assert!(CaptureGuard::enter().is_some());
    }
}
