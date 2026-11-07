//! The shell thread: tray icon, global shortcuts and every engine call, on its own message loop so egui's messages
//! are never dispatched inside the engine overlay's modal loop (stage 0: on one thread the overlay lost Enter).
use crate::image::Image;
use crate::log;
use crate::platform::windows::hotkeys::{self, Hotkeys};
use crate::shell::{ShellCommand, ShellEvent, SnipResult};
use eframe::egui;
use pounce_core::hotkey::{self, Action};
use pounce_core::settings::Settings;
use pounce_engine::Snip;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const WM_TRAY: u32 = WM_APP + 1;
const WM_COMMANDS: u32 = WM_APP + 2;
/// From a second Pounce: show this one (it then exits).
const WM_SHOW_PREFS: u32 = WM_APP + 3;
const TIMER_SNIP: usize = 1;
const TIMER_GRAB: usize = 2;
const TIMER_RETRY: usize = 3;
const TIMER_WARM: usize = 4;
const TIMER_BORDER: usize = 5;
const TIMER_PICK: usize = 6;

static PONG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static REGISTERED: [AtomicBool; 3] = [AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false)];

/// True while the snip overlay is up (the panel doesn't expand or tuck under a drag).
pub static CAPTURING: AtomicBool = AtomicBool::new(false);

static HOTKEYS_ON: AtomicBool = AtomicBool::new(true);

/// How `a`'s shortcut stands right now (for the tray menu's status lines).
pub fn key_state(a: Action) -> crate::shell::KeyState {
    use crate::shell::KeyState;
    if !HOTKEYS_ON.load(SeqCst) { return KeyState::Off; }
    if REGISTERED[hotkeys::id(a) as usize - 1].load(SeqCst) { KeyState::Ready } else { KeyState::Taken }
}

/// Sends commands to the shell thread.
#[derive(Clone)]
pub struct Shell { hwnd: isize, queue: Arc<Mutex<VecDeque<ShellCommand>>> }

impl Shell {
    pub fn send(&self, c: ShellCommand) {
        if let Ok(mut q) = self.queue.lock() { q.push_back(c); }
        unsafe { let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_COMMANDS, WPARAM(0), LPARAM(0)); }
    }

    /// Registers every shortcut again and says which ones took (Preferences needs the answer at once). Waits at most
    /// 2 s for the shell thread (None: no answer in time); with the shortcuts off (a developer build), each counts as free.
    pub fn rebind_all(&self) -> Option<[bool; 3]> {
        for a in Action::all() { self.send(ShellCommand::Rebind(a)); }
        let n = PING.fetch_add(1, SeqCst) + 1;
        self.send(ShellCommand::Ping(n));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while PONG.load(SeqCst) < n && std::time::Instant::now() < until { std::thread::sleep(std::time::Duration::from_millis(1)); }
        (PONG.load(SeqCst) >= n).then(|| Action::all().map(|a| key_state(a) != crate::shell::KeyState::Taken))
    }
}

struct State {
    events: Sender<ShellEvent>,
    ctx: egui::Context,
    queue: Arc<Mutex<VecDeque<ShellCommand>>>,
    settings: PathBuf,
    keys: Hotkeys,
    hotkeys_on: bool,
    capturing: bool,
    tip: String,
    taskbar_created: u32,
    border: Option<crate::platform::windows::border::Border>,
}

thread_local! { static STATE: RefCell<Option<State>> = const { RefCell::new(None) }; }

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> { STATE.with(|s| s.borrow_mut().as_mut().map(f)) }

fn emit(e: ShellEvent) { with(|s| { let _ = s.events.send(e); s.ctx.request_repaint(); }); }

fn current_hotkey(settings: &std::path::Path, a: Action) -> hotkey::Hotkey { hotkey::get(&Settings::load(settings.to_path_buf()), a) }

unsafe extern "system" fn default_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, wp, lp) } }

/// A hidden window for tests and helpers (message-only: no broadcasts needed).
pub fn message_window(class: &str) -> HWND {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let name: Vec<u16> = class.encode_utf16().chain([0]).collect();
        let wc = WNDCLASSW { lpfnWndProc: Some(default_proc), hInstance: inst, lpszClassName: PCWSTR(name.as_ptr()), ..Default::default() };
        RegisterClassW(&wc);
        CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(name.as_ptr()), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst), None).unwrap()
    }
}

fn icon() -> HICON {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        LoadImageW(Some(inst), PCWSTR(1 as _), IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR).map(|h| HICON(h.0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default()
    }
}

fn tray_data(h: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: h, uID: 1, ..Default::default() }
}

fn copy_into(dst: &mut [u16], s: &str) { for (i, c) in s.encode_utf16().take(dst.len() - 1).enumerate() { dst[i] = c; } }

fn add_tray(h: HWND, tip: &str) {
    let mut d = tray_data(h);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = icon();
    copy_into(&mut d.szTip, tip);
    unsafe { let _ = Shell_NotifyIconW(NIM_ADD, &d); }
}

/// Engine warnings (e.g. "monitor 2 came back black via gdi") go to the log after every capture and grab.
fn drain_warnings() {
    for w in pounce_engine::take_warnings() { log::error(&format!("capture engine warning: {w}")); }
}

fn image(r: RECT, bgra: Vec<u8>, stride: usize) -> Image {
    Image { bgra, width: (r.right - r.left) as u32, height: (r.bottom - r.top) as u32, stride, x: r.left, y: r.top }
}

/// The interactive snip (blocks in the engine's own message loop). A second one while one is open is ignored.
fn snip() {
    if with(|s| std::mem::replace(&mut s.capturing, true)) != Some(false) { return; }
    CAPTURING.store(true, SeqCst);
    let out = match pounce_engine::capture() {
        Ok(Snip::Image { rect, px, stride }) => SnipResult::Image(image(rect, px, stride)),
        Ok(Snip::Color(c)) => SnipResult::Color(c),
        Ok(Snip::Cancel) => SnipResult::Cancel,
        Err(e) => { log::error(&format!("capture engine capture: {e}")); SnipResult::Cancel }
    };
    drain_warnings();
    with(|s| s.capturing = false);
    CAPTURING.store(false, SeqCst);
    emit(ShellEvent::Snipped(out));
}

/// The overlay in record mode: an area or a window to record.
fn pick() {
    // a snip is already up: answer cancelled, or the session waits for this pick forever (final review)
    if with(|s| std::mem::replace(&mut s.capturing, true)) != Some(false) { emit(ShellEvent::Picked(None)); return; }
    CAPTURING.store(true, SeqCst);
    let picked = pounce_engine::pick().unwrap_or_else(|e| { log::error(&format!("capture engine pick: {e}")); None });
    drain_warnings();
    with(|s| s.capturing = false);
    CAPTURING.store(false, SeqCst);
    emit(ShellEvent::Picked(picked.map(|(r, hw)| (crate::geom::RectI { l: r.left, t: r.top, r: r.right, b: r.bottom }, hw))));
}

/// The monitor under the mouse, non-interactive.
fn grab_under_mouse() {
    let mut p = POINT::default();
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { let _ = GetCursorPos(&mut p); let _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi); }
    let m = mi.rcMonitor;
    let img = pounce_engine::grab(m).map(|(px, stride)| image(m, px, stride)).map_err(|e| log::error(&format!("capture engine grab: {e}"))).ok();
    drain_warnings();
    emit(ShellEvent::Grabbed(img));
}

fn command(h: HWND, c: ShellCommand) {
    match c {
        ShellCommand::SnipLater(ms) => unsafe { SetTimer(Some(h), TIMER_SNIP, ms.max(1), None); },
        ShellCommand::GrabScreenUnderMouse(ms) => unsafe { SetTimer(Some(h), TIMER_GRAB, ms.max(1), None); },
        ShellCommand::Balloon { title, body } => {
            let mut d = tray_data(h);
            d.uFlags = NIF_INFO;
            copy_into(&mut d.szInfoTitle, &title);
            copy_into(&mut d.szInfo, &body);
            d.dwInfoFlags = NIIF_NONE;
            unsafe { let _ = Shell_NotifyIconW(NIM_MODIFY, &d); }
        }
        ShellCommand::SetTooltip(t) => {
            with(|s| s.tip = t.clone());
            let mut d = tray_data(h);
            d.uFlags = NIF_TIP;
            copy_into(&mut d.szTip, &t);
            unsafe { let _ = Shell_NotifyIconW(NIM_MODIFY, &d); }
        }
        ShellCommand::Rebind(a) => {
            with(|s| if s.hotkeys_on { let hk = current_hotkey(&s.settings, a); let ok = s.keys.register(a, hk); REGISTERED[hotkeys::id(a) as usize - 1].store(ok, SeqCst); }
                else { REGISTERED[hotkeys::id(a) as usize - 1].store(true, SeqCst); }); // shortcuts off (developer build): nothing to clash with
        }
        ShellCommand::Pick(0) => pick(),
        ShellCommand::Pick(ms) => unsafe { SetTimer(Some(h), TIMER_PICK, ms, None); },
        ShellCommand::RecordStart { rect, hwnd, mic, dir } => {
            use pounce_engine::record;
            pounce_engine::release(); // the recorder needs its own duplication sessions; the next snip rebuilds them
            let flags = if mic { record::FLAG_MIC } else { 0 };
            let d = dir.to_string_lossy().into_owned();
            let r = if hwnd != 0 { record::start_window(HWND(hwnd as _), flags, &d) }
                else { record::start(RECT { left: rect.l, top: rect.t, right: rect.r, bottom: rect.b }, flags, &d) };
            if let Err(e) = &r { log::error(&format!("capture engine record start: {e}")); }
            emit(ShellEvent::RecordStarted(r.map(|r| crate::geom::RectI { l: r.left, t: r.top, r: r.right, b: r.bottom })));
        }
        ShellCommand::Border(b) => {
            with(|s| s.border = None); // drops (destroys) any border first
            unsafe { let _ = KillTimer(Some(h), TIMER_BORDER); }
            if let Some((rect, window)) = b {
                let border = crate::platform::windows::border::Border::show(rect, window);
                with(|s| s.border = border);
                if window != 0 { unsafe { SetTimer(Some(h), TIMER_BORDER, 16, None); } }
            }
        }
        ShellCommand::Ping(n) => PONG.store(n, SeqCst),
        ShellCommand::Suspend => { with(|s| { s.keys.suspend(); for r in &REGISTERED { r.store(false, SeqCst); } }); }
        ShellCommand::Quit => unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(h));
            STATE.with(|s| s.borrow_mut().take()); // drops the hotkeys (unregisters)
            pounce_engine::release();
            let _ = DestroyWindow(h);
            PostQuitMessage(0);
        },
    }
}

fn handle(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_HOTKEY => {
            match hotkeys::action_of(wp.0 as i32) {
                Some(Action::Screenshot) => snip(), // right here, not on egui's next frame (that cost up to 263 ms)
                Some(a) => emit(ShellEvent::Hotkey(a)),
                None => {}
            }
            Some(LRESULT(0))
        }
        WM_SHOW_PREFS => { emit(ShellEvent::ShowPrefs); Some(LRESULT(0)) }
        WM_TRAY => {
            match lp.0 as u32 {
                WM_LBUTTONUP => emit(ShellEvent::TrayLeft),
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    let mut p = POINT::default();
                    unsafe { let _ = GetCursorPos(&mut p); }
                    emit(ShellEvent::TrayRight { x: p.x, y: p.y });
                }
                _ => {}
            }
            Some(LRESULT(0))
        }
        WM_COMMANDS => {
            loop {
                let next = with(|s| s.queue.lock().ok().and_then(|mut q| q.pop_front())).flatten();
                let Some(c) = next else { break };
                command(h, c);
            }
            Some(LRESULT(0))
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_SNIP => { unsafe { let _ = KillTimer(Some(h), TIMER_SNIP); } snip(); }
                TIMER_BORDER => { with(|s| if let Some(b) = s.border.as_mut() { b.follow(); }); }
                TIMER_PICK => { unsafe { let _ = KillTimer(Some(h), TIMER_PICK); } pick(); }
                TIMER_GRAB => { unsafe { let _ = KillTimer(Some(h), TIMER_GRAB); } grab_under_mouse(); }
                TIMER_WARM => {
                    unsafe { let _ = KillTimer(Some(h), TIMER_WARM); }
                    // GPU devices, duplication sessions, per-monitor overlay windows: the first hotkey is then as fast as any
                    if let Err(e) = pounce_engine::init() { log::error(&format!("capture engine init: {e}")); }
                }
                TIMER_RETRY => {
                    let ready = with(|s| {
                        if !s.hotkeys_on { return vec![]; }
                        let settings = s.settings.clone();
                        let ready = s.keys.retry(|a| current_hotkey(&settings, a));
                        for a in Action::all() { REGISTERED[hotkeys::id(a) as usize - 1].store(s.keys.is_registered(a), SeqCst); }
                        ready
                    }).unwrap_or_default();
                    for a in ready { emit(ShellEvent::HotkeyReady(a)); }
                }
                _ => return None,
            }
            Some(LRESULT(0))
        }
        m if with(|s| s.taskbar_created == m) == Some(true) => {
            // Explorer restarted: the tray icon is gone until it is added again
            let tip = with(|s| s.tip.clone()).unwrap_or_default();
            add_tray(h, &tip);
            Some(LRESULT(0))
        }
        _ => None,
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // a panic must never unwind into Windows: log it (the panic hook) and carry on
    match std::panic::catch_unwind(|| handle(h, msg, wp, lp)) {
        Ok(Some(r)) => r,
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// Pounce opened while it already runs: the running one shows Preferences, so opening it is never silent.
pub fn show_running() {
    if let Ok(h) = unsafe { FindWindowW(w!("PounceShell"), w!("Pounce shell")) } { unsafe { let _ = PostMessageW(Some(h), WM_SHOW_PREFS, WPARAM(0), LPARAM(0)); } }
}

/// Starts the shell thread. `hotkeys_on` is false for dev builds unless POUNCE_HOTKEYS=1.
pub fn start(ctx: egui::Context, settings: PathBuf, tip: String, hotkeys_on: bool) -> (Shell, Receiver<ShellEvent>) {
    HOTKEYS_ON.store(hotkeys_on, SeqCst);
    let (events, rx) = channel();
    let queue: Arc<Mutex<VecDeque<ShellCommand>>> = Default::default();
    let (hwnd_tx, hwnd_rx) = channel();
    let q = queue.clone();
    std::thread::Builder::new().name("pounce-shell".into()).spawn(move || unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: w!("PounceShell"), ..Default::default() };
        RegisterClassW(&wc);
        // a hidden top-level window (not message-only) so it hears "TaskbarCreated" when Explorer restarts
        let h = CreateWindowExW(WS_EX_TOOLWINDOW, w!("PounceShell"), w!("Pounce shell"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None).unwrap();
        let mut keys = Hotkeys::new(h);
        if hotkeys_on {
            for a in Action::all() { let ok = keys.register(a, current_hotkey(&settings, a)); REGISTERED[hotkeys::id(a) as usize - 1].store(ok, SeqCst); }
        }
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        STATE.with(|s| *s.borrow_mut() = Some(State { events, ctx, queue: q, settings, keys, hotkeys_on, capturing: false, tip: tip.clone(), taskbar_created, border: None }));
        add_tray(h, &tip);
        SetTimer(Some(h), TIMER_WARM, 400, None);
        SetTimer(Some(h), TIMER_RETRY, 5000, None); // another app may own a shortcut right now; keep trying
        let _ = hwnd_tx.send(h.0 as isize);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 { let _ = TranslateMessage(&msg); DispatchMessageW(&msg); }
    }).expect("shell thread");
    let hwnd = hwnd_rx.recv().expect("shell window");
    (Shell { hwnd, queue }, rx)
}
