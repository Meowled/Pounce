#![windows_subsystem = "windows"]
//! Pounce: screenshots, GIFs and videos for Windows (egui on wgpu).
use eframe::egui;
use pounce_core::hotkey::{self, Action, Hotkey};
use pounce_core::settings::Settings;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod actions;
mod app;
mod editor;
mod geom;
mod icons;
mod image;
mod log;
mod menu;
mod panel;
mod paths;
mod prefs;
mod prefs_window;
mod welcome;
mod record;
mod platform;
mod selftest;
mod shell;
mod theme;
mod toast;
#[cfg(test)]
mod testutil;

use editor::Opened;
use editor::pin::Pins;
use editor::window::Editors;

use app::{Core, Port, RecordReq};
use record::win::{Recorder, WinRec};
use image::Image;
use menu::{MenuModel, MenuPick};
use panel::{Panel, PanelAction};
use platform::windows::{shell as winshell, shellexec, window as win};
use shell::{ShellCommand, ShellEvent};
use toast::{ToastAction, ToastSpec, Toasts};

/// The root viewport only exists because eframe needs one: 1x1, off-screen, no taskbar button, hidden on the first
/// pass (eframe shows the root after its first frame whatever the builder says; stage 0 results).
pub fn hidden_root() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default().with_title("Pounce").with_visible(false).with_taskbar(false)
        .with_decorations(false).with_inner_size([1.0, 1.0]).with_position([-32000.0, -32000.0])
}

/// How every Pounce window gets its GPU. eframe's defaults (the discrete GPU, wgpu's "Performance" memory blocks of
/// 64-256 MB) cost ~300 MB to draw a few small windows and keep a laptop's dGPU awake (measured 2026-11-05).
pub fn gpu() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew, wgpu};
    let mut new = WgpuSetupCreateNew::without_display_handle();
    new.instance_descriptor.backends = wgpu::Backends::DX12;
    new.power_preference = wgpu::PowerPreference::LowPower;
    let base = new.device_descriptor.clone();
    new.device_descriptor = std::sync::Arc::new(move |a| wgpu::DeviceDescriptor { memory_hints: MEMORY, ..base(a) });
    eframe::egui_wgpu::WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(new), ..Default::default() }
}
const MEMORY: eframe::wgpu::MemoryHints = eframe::wgpu::MemoryHints::MemoryUsage;

#[cfg(test)]
mod gpu_tests {
    use eframe::egui_wgpu::{WgpuSetup, wgpu};

    #[test]
    fn small_memory_blocks_on_the_low_power_gpu() {
        let WgpuSetup::CreateNew(new) = super::gpu().wgpu_setup else { panic!("eframe creates the device") };
        assert_eq!(new.power_preference, wgpu::PowerPreference::LowPower);
        assert_eq!(new.instance_descriptor.backends, wgpu::Backends::DX12, "DirectX 12 only (stage 0)");
        assert!(matches!(super::MEMORY, wgpu::MemoryHints::MemoryUsage), "the device descriptor uses this (it needs an adapter to call)");
    }
}

/// The real `Port`: the shell thread, toasts, settings on disk.
/// After a capture: the notes, the picture, and whether it goes to the editor (else the summary toast).
type Captured = (Vec<String>, Image, bool);

struct WinPort { shell: winshell::Shell, toasts: Toasts, ctx: egui::Context, settings: PathBuf, notes: Sender<Captured>, quit: bool, open: Vec<(Image, Opened)>,
    /// recording requests for the session (Root owns it) and whether one is running
    recq: Vec<RecordReq>, rec_on: bool, prefs_req: bool }

impl WinPort {
    fn s(&self) -> Settings { Settings::load(self.settings.clone()) }
}

impl Port for WinPort {
    fn send(&mut self, c: ShellCommand) { self.shell.send(c); }
    fn copy_text(&mut self, s: &str) -> bool { platform::windows::clipboard::copy_text(s) }
    fn toast(&mut self, spec: ToastSpec) { let hide = self.s().get_bool("HideUi", true); self.toasts.show(&self.ctx, spec, hide); }
    fn toast_message(&mut self, text: &str) { self.toasts.set_message(&self.ctx, text); }
    fn close_toast(&mut self) { self.toasts.close(&self.ctx); }
    fn after_capture(&mut self, img: Image) {
        let (path, tx, ctx) = (self.settings.clone(), self.notes.clone(), self.ctx.clone());
        // off the UI thread: the PNG encode and the print dialog must not hold up the windows
        // in a COM apartment: the print dialog and ShellExecute host shell UI
        std::thread::spawn(move || platform::windows::com::sta(|| {
            let s = Settings::load(path);
            let (notes, _) = actions::after_capture(&img, &s, &mut platform::windows::effects::WinEffects);
            let _ = tx.send((notes, img, s.get_bool("OpenEditor", true)));
            ctx.request_repaint();
        }));
    }
    fn open_captures_folder(&mut self) {
        let folder = PathBuf::from(self.s().get_str("SaveFolder", &actions::default_folder().to_string_lossy()));
        let _ = std::fs::create_dir_all(&folder);
        shellexec::open(&folder);
    }
    fn set_panel(&mut self, on: bool) { self.s().set_bool("Panel", on); self.ctx.request_repaint(); }
    fn panel_on(&self) -> bool { self.s().get_bool("Panel", true) }
    fn delay(&self) -> bool { self.s().get_bool("Delay", false) }
    /// Root runs the quit steps (record::win::Recorder::quit_pass), then tells the shell.
    fn quit(&mut self) { self.quit = true; self.ctx.request_repaint(); }
    fn key_state(&self, a: Action) -> shell::KeyState { winshell::key_state(a) }
    fn hotkey(&self, a: Action) -> Hotkey { hotkey::get(&self.s(), a) }
    fn open_editor(&mut self, img: Image, copy_when_shown: bool) {
        self.open.push((img, if copy_when_shown { Opened::CopyWhenShown } else { Opened::Ready }));
        self.ctx.request_repaint();
    }
    fn clipboard_image(&mut self) -> Option<Image> { platform::windows::clipboard::read_image() }
    fn copy_on(&self) -> bool { self.s().get_bool("Copy", true) }
    fn reveal(&mut self, file: &std::path::Path) { platform::windows::record::reveal(file); }
    fn open_prefs(&mut self) { self.prefs_req = true; self.ctx.request_repaint(); }
    fn record(&mut self, r: RecordReq) { self.recq.push(r); self.ctx.request_repaint(); }
    fn recording(&self) -> bool { self.rec_on }
}

#[derive(Default)]
struct MenuWin { at: Option<(i32, i32)>, placed: bool, was_focused: bool, pick: Option<MenuPick>, model: MenuModel }

#[derive(Default)]
struct PanelWin { panel: Panel, styled: bool, since: Option<Instant>, action: Option<PanelAction>, shape: Option<bool>, tween: Option<pounce_core::motion::Tween>, vis: Option<crate::geom::RectI>, bare: bool,
    /// the tucked paw's soft-edged picture (box off): its window, and where it shows
    tip: Option<isize>, tip_at: Option<crate::geom::RectI> }

impl PanelWin {
    /// Shows the paw's picture at `at` (physical px), or hides it. The panel underneath, cut to a circle a little
    /// smaller, still takes the hover and the click; this only gives it a smooth edge (a cut window's is pixelated).
    fn tip(&mut self, at: Option<crate::geom::RectI>, hide_ui: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{HWND_TOPMOST, SW_HIDE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow};
        if self.tip_at == at { return; }
        let Some(r) = at else {
            if let Some(h) = self.tip { unsafe { let _ = ShowWindow(windows::Win32::Foundation::HWND(h as _), SW_HIDE); } }
            self.tip_at = None;
            return;
        };
        if self.tip.is_none() { self.tip = platform::windows::border::layered_window(windows::core::w!("Pounce paw"), r).map(|h| h.0 as isize); }
        let Some(h) = self.tip.map(|h| windows::Win32::Foundation::HWND(h as _)) else { return };
        win::exclude_from_capture(h, hide_ui);
        platform::windows::border::show_layered(h, r, &icons::paw_button_bitmap(r.w() as usize));
        unsafe { let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.l, r.t, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW); }
        self.tip_at = Some(r);
    }
}

struct Root {
    hidden: bool,
    started: bool,
    /// started by the installer: show where the settings are
    installed_hint: bool,
    core: Core,
    port: WinPort,
    events: Receiver<ShellEvent>,
    notes: Receiver<Captured>,
    editors: Editors,
    pins: Pins,
    rec: Recorder,
    prefs: prefs_window::PrefsWindow,
    data: PathBuf,
    menu: Arc<Mutex<MenuWin>>,
    panel: Arc<Mutex<PanelWin>>,
    quit_at: Option<Instant>,
}

static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

fn menu_id() -> egui::ViewportId { egui::ViewportId::from_hash_of("pounce-menu") }
fn panel_id() -> egui::ViewportId { egui::ViewportId::from_hash_of("pounce-panel") }

impl Root {
    fn open_menu(&mut self, x: i32, y: i32) {
        let s = self.port.s();
        let model = MenuModel {
            status: Action::all().iter().map(|&a| (a.label().to_string(), hotkey::get(&s, a).to_string(), winshell::key_state(a))).collect(),
            panel_on: s.get_bool("Panel", true),
            recording: self.rec.session.recording().is_some(),
            keys: Action::all().map(|a| hotkey::get(&s, a).to_string()),
        };
        *self.menu.lock().unwrap() = MenuWin { at: Some((x, y)), model, ..Default::default() };
        self.port.ctx.request_repaint_of(menu_id());
    }

    fn show_menu(&self, ctx: &egui::Context) {
        let model = { let m = self.menu.lock().unwrap(); if m.at.is_none() { return; } m.model.clone() };
        let size = menu::menu_size(&model);
        let builder = egui::ViewportBuilder::default().with_title("Pounce menu").with_decorations(false).with_always_on_top()
            .with_taskbar(false).with_resizable(false).with_inner_size(size).with_position([-32000.0, -32000.0]);
        let (shared, root) = (self.menu.clone(), ctx.clone());
        ctx.show_viewport_deferred(menu_id(), builder, move |ui, _| {
            let ctx = ui.ctx().clone();
            let mut m = shared.lock().unwrap();
            let Some((x, y)) = m.at else { return };
            if let Some(h) = win::find("Pounce menu") {
                // every pass: winit resizes it when it lands on a monitor of another scale
                let (_, work, scale) = win::monitor_at(x, y);
                win::ensure_placed(h, menu::menu_rect((x, y), ((size.x * scale) as i32, (size.y * scale) as i32), work));
                if !m.placed {
                    m.placed = true;
                    // the classic tray-menu rule: take the keyboard, or click-away never closes it
                    win::foreground(h);
                }
            }
            let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
            if focused { m.was_focused = true; }
            let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            let model = m.model.clone();
            drop(m);
            let pick = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| menu::menu_ui(ui, &model)).inner;
            let mut m = shared.lock().unwrap();
            if pick.is_some() { m.pick = pick; }
            if pick.is_some() || esc || (m.was_focused && !focused) { m.at = None; root.request_repaint(); }
        });
    }

    fn show_panel(&self, ctx: &egui::Context) {
        let path = self.port.settings.clone();
        let recording = self.rec.session.recording().is_some();
        let builder = egui::ViewportBuilder::default().with_title("Pounce panel").with_decorations(false).with_always_on_top()
            .with_taskbar(false).with_resizable(false).with_active(false).with_inner_size([410.0, 222.0]).with_position([-32000.0, -32000.0]);
        let (shared, root) = (self.panel.clone(), ctx.clone());
        ctx.show_viewport_deferred(panel_id(), builder, move |ui, _| {
            let ctx = ui.ctx().clone();
            // read fresh every pass: the switches, the tray and Preferences all write this file
            let mut settings = Settings::load(path.clone());
            let mut w = shared.lock().unwrap();
            if let Some(h) = win::find("Pounce panel") {
                if !w.styled { w.styled = true; win::make_tool_noactivate(h); win::exclude_from_capture(h, settings.get_bool("HideUi", true)); }
                // hover the tab ~0.2 s to open; leave the panel ~1.5 s to tuck it away; never under a drag
                if !winshell::CAPTURING.load(std::sync::atomic::Ordering::SeqCst) {
                    let (cx, cy) = win::cursor();
                    let inside = w.vis.is_some_and(|v| v.contains(cx, cy)); // the part that shows, not the whole window
                    if inside == w.panel.expanded { w.since = None; } else {
                        let since = *w.since.get_or_insert_with(Instant::now);
                        if since.elapsed() > Duration::from_millis(if w.panel.expanded { 1500 } else { 200 }) { w.panel.expanded = !w.panel.expanded; w.since = None; }
                    }
                }
                // the window is always the full panel (every pass re-checks the place: a DPI change resizes it behind our
                // back; the work area can change). Opening and tucking uncover and cover it from the bottom-right corner
                // over 280 ms (eased): only the visible part moves, nothing is resized, so nothing jitters (user 2026-11-05)
                let (work, scale) = win::primary_work_area();
                let (full, tab) = (panel::panel_rect(work, scale, true), panel::panel_rect(work, scale, false));
                win::ensure_placed(h, full);
                let target = if w.panel.expanded { full } else { tab };
                let now = START.elapsed().as_millis() as u64;
                if w.shape.is_some_and(|e| e != w.panel.expanded) {
                    let cur = w.vis.unwrap_or(tab);
                    w.tween = Some(pounce_core::motion::Tween { from: [cur.l, cur.t, cur.r, cur.b], to: [target.l, target.t, target.r, target.b], start_ms: now, dur_ms: pounce_core::motion::PANEL_MS });
                }
                w.shape = Some(w.panel.expanded);
                let vis = match w.tween {
                    Some(t) if !t.done(now) => { ctx.request_repaint(); let r = t.at(now); crate::geom::RectI { l: r[0], t: r[1], r: r[2], b: r[3] } }
                    _ => { w.tween = None; target }
                };
                // tucked with the box off: only the red disc shows (user 2026-11-05); opening grows the box as before
                let bare = vis == tab && !settings.get_bool("PawBox", true);
                if w.vis != Some(vis) || w.bare != bare {
                    let rel = |r: crate::geom::RectI| crate::geom::RectI { l: r.l - full.l, t: r.t - full.t, r: r.r - full.l, b: r.b - full.t };
                    if bare { win::clip_circle(h, rel(panel::paw_circle(tab, (36.0 * scale) as i32))); } else { win::clip_round(h, rel(vis), (panel::BOX_RADIUS * scale) as i32); }
                    w.vis = Some(vis);
                    w.bare = bare;
                }
                let hide_ui = settings.get_bool("HideUi", true);
                w.tip(bare.then(|| panel::paw_circle(tab, (38.0 * scale) as i32)), hide_ui);
                let ppp = ctx.pixels_per_point();
                let pt = |v: i32| v as f32 / ppp;
                w.panel.shown = Some(egui::Rect::from_min_max(egui::pos2(pt(vis.l - full.l), pt(vis.t - full.t)), egui::pos2(pt(vis.r - full.l), pt(vis.b - full.t))));
                w.panel.reveal = ((vis.w() - tab.w()) as f32 / (full.w() - tab.w()).max(1) as f32).clamp(0.0, 1.0);
            }
            let keys: [Hotkey; 3] = Action::all().map(|a| hotkey::get(&settings, a));
            let action = {
                let PanelWin { panel, .. } = &mut *w;
                egui::CentralPanel::default().frame(egui::Frame::NONE)
                    .show(ui, |ui| panel.ui(ui, &mut settings, |a| keys[Action::all().iter().position(|x| *x == a).unwrap()], recording)).inner
            };
            if let Some(a) = action { w.action = Some(a); root.request_repaint(); }
            ctx.request_repaint_after(Duration::from_millis(200));
        });
    }
}

impl eframe::App for Root {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.started {
            self.started = true;
            self.core.startup(&mut self.port);
            if self.installed_hint { self.core.installed_hint(&mut self.port); }
        }
        while let Ok(e) = self.events.try_recv() {
            match e {
                ShellEvent::TrayRight { x, y } => self.open_menu(x, y),
                ShellEvent::Picked(p) => self.rec.picked(p),
                ShellEvent::RecordStarted(r) => self.rec.started(r),
                e => self.core.on_event(e, &mut self.port),
            }
        }
        while let Ok((notes, img, editor)) = self.notes.try_recv() {
            if editor { let c = self.port.copy_on(); self.port.open_editor(img, c); continue; }
            let spec = ToastSpec { text: actions::summary(&notes), ms: 3500, thumb: Some(img.clone()), action: Some(ToastAction::OpenEditor(img)) };
            self.port.toast(spec);
        }
        if let Some(a) = self.port.toasts.take_click() { self.core.on_toast_click(a, &mut self.port); }
        let pick = self.menu.lock().unwrap().pick.take();
        if let Some(p) = pick { self.core.on_menu(p, &mut self.port); }
        let act = self.panel.lock().unwrap().action.take();
        if let Some(a) = act { self.core.on_panel(a, &mut self.port, Instant::now()); }
        if let Some(wait) = self.core.tick(&mut self.port, Instant::now()) { ctx.request_repaint_after(wait); }
        for r in std::mem::take(&mut self.port.recq) { self.rec.request(r); }
        if std::mem::take(&mut self.port.prefs_req) { self.prefs.open(ctx); }
        self.port.rec_on = self.rec.session.recording().is_some();
        if self.quit_at.is_some_and(|t| Instant::now() >= t) { self.quit_at = None; self.port.quit(); }
        if let Some(t) = self.quit_at { ctx.request_repaint_after(t.saturating_duration_since(Instant::now())); }
        if self.port.quit {
            match self.rec.quit_pass(ctx) {
                record::win::QuitStep::Finish => { self.port.shell.send(ShellCommand::Quit); ctx.send_viewport_cmd(egui::ViewportCommand::Close); return; }
                record::win::QuitStep::Abort => self.port.quit = false, // the user kept editing
                record::win::QuitStep::Wait => {}
            }
        }
        for (img, opened) in std::mem::take(&mut self.port.open) {
            let b = pounce_core::edit::Bgra { px: img.packed(), w: img.width, h: img.height };
            self.editors.open(ctx, b, opened);
        }
        for p in self.editors.take_pins() { self.pins.open(ctx, p); }
        let windows_up = self.menu.lock().unwrap().at.is_some() || self.port.panel_on() || self.port.toasts.active() || self.editors.any() || self.pins.any() || self.rec.active() || self.port.quit || self.prefs.is_open();
        if windows_up { ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden); }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.hidden { self.hidden = true; ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false)); }
        self.port.toasts.ui(&ctx);
        self.show_menu(&ctx);
        self.editors.ui(&ctx, &self.port.settings, &self.data);
        self.pins.ui(&ctx);
        self.rec.ui(&ctx);
        self.prefs.ui(&ctx);
        if self.prefs.take_changed() {
            // re-apply what Preferences may have changed: the panel's capture exclusion, the tray tooltip
            self.panel.lock().unwrap().styled = false;
            let shot = hotkey::get(&self.port.s(), Action::Screenshot).to_string();
            self.port.shell.send(ShellCommand::SetTooltip(shell::tooltip(&shot, winshell::key_state(Action::Screenshot))));
        }
        if self.port.panel_on() { self.show_panel(&ctx); }
        else { let mut w = self.panel.lock().unwrap(); w.styled = false; w.panel.expanded = false; w.shape = None; w.tween = None; w.vis = None; w.tip(None, true); }
        // toasts sit above the panel (and follow it as it opens and tucks)
        let top = if self.port.panel_on() { self.panel.lock().unwrap().vis.map(|v| v.t) } else { None };
        self.port.toasts.set_above(&ctx, top);
    }
}

fn main() -> eframe::Result {
    let paths = paths::Paths::detect();
    log::init(paths.log());
    log::install_panic_hook();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--selftest") { std::process::exit(selftest::run()); }
    if args.iter().any(|a| a == "--welcome") { std::process::exit(welcome::run(&paths)); }
    // first open from outside the install folder: the welcome (its own short process, before the tray). True when
    // this launch showed it, i.e. it is acting as Setup.
    let setup_shown = {
        use platform::windows::install;
        let exe = std::env::current_exe().unwrap_or_default();
        let dir = install::dir();
        let s = Settings::load(paths.settings());
        let installed = install::exists(&dir);
        let offer = pounce_core::install::should_offer(&exe, &dir, paths.dev, installed, &s.get_str("NoInstall", ""));
        if offer {
            match std::process::Command::new(&exe).arg("--welcome").status().ok().and_then(|st| st.code()) {
                Some(welcome::INSTALLED) => return Ok(()), // the welcome started the installed copy
                Some(welcome::REMOVED) => return Ok(()),
                // with Pounce installed, Setup is only the installer (Update / Uninstall): closing it never runs this
                // file as the app (user 2026-11-06)
                _ if installed => return Ok(()),
                Some(0) => Settings::load(paths.settings()).set_str("NoInstall", &pounce_core::install::build_id(&exe)), // Not now on a first open: run from here, don't ask again for this build
                _ => {} // the welcome crashed or couldn't start: run, and offer again next time
            }
        }
        offer
    };
    let quit_after = args.iter().position(|a| a == "--quit-after").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<u64>().ok());
    let Some(_instance) = platform::windows::instance::claim(platform::windows::instance::name(paths.dev)) else {
        // Pounce is already running. Launching the app again brings up its Preferences; closing Setup (Not now, or an
        // install refused because Pounce is running) leaves it alone (user 2026-11-06: setup is not the app)
        if !setup_shown { winshell::show_running(); }
        return Ok(());
    };
    let hotkeys_on = !paths.dev || std::env::var_os("POUNCE_HOTKEYS").is_some();
    let settings = paths.settings();
    // takes and clipboard-only clips stay local and only for a week
    let old = paths.data.clone();
    std::thread::spawn(move || for d in ["takes", "clips"] { pounce_core::files::cleanup(&old.join(d), Duration::from_secs(7 * 86400), std::time::SystemTime::now()); });
    let data = paths.data.clone();
    let opts = eframe::NativeOptions { viewport: hidden_root(), wgpu_options: gpu(), ..Default::default() };
    eframe::run_native("Pounce", opts, Box::new(move |cc| {
        theme::install(&cc.egui_ctx);
        let s = Settings::load(settings.clone());
        let shot = hotkey::get(&s, Action::Screenshot).to_string();
        let (shell, events) = winshell::start(cc.egui_ctx.clone(), settings.clone(), shell::tooltip(&shot, if hotkeys_on { shell::KeyState::Taken } else { shell::KeyState::Off }), hotkeys_on);
        let (notes_tx, notes) = channel();
        let toasts = Toasts::new();
        let rec = Recorder::new(WinRec::new(shell.clone(), toasts.clone(), cc.egui_ctx.clone(), settings.clone(), data.clone()));
        let port = WinPort { shell, toasts, ctx: cc.egui_ctx.clone(), settings, notes: notes_tx, quit: false, open: Vec::new(), recq: Vec::new(), rec_on: false, prefs_req: false };
        let prefs = prefs_window::PrefsWindow::new(Some(port.shell.clone()), port.settings.clone());
        Ok(Box::new(Root {
            hidden: false, started: false, installed_hint: args.iter().any(|a| a == "--installed"), core: Core::default(), port, events, notes, editors: Editors::default(), pins: Pins::default(), rec, prefs, data,
            menu: Default::default(), panel: Default::default(),
            quit_at: quit_after.map(|s| Instant::now() + Duration::from_secs(s)),
        }))
    }))
}
