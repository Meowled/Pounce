//! The Preferences window: one at a time, opened from the tray menu, the paw and the welcome window. Fixed size
//! (560 wide, its height from the rows), opens with motion, never leaves the shortcuts let go when it closes.
use crate::platform::windows::shell::Shell;
use crate::prefs::{PrefsOut, PrefsPort, PrefsState, prefs_ui};
use crate::record::opening::Opening;
use eframe::egui;
use pounce_core::settings::Settings;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

enum Picked { Folder(Option<PathBuf>), App(Option<PathBuf>) }

#[derive(Default)]
struct Shared { open: bool, closing: bool, st: PrefsState, opening: Opening, changed: bool, height: f32 }

/// `shell` None: the tray isn't running (the welcome window); each shortcut is then tried and let go at once, which
/// still says when another app owns it.
pub struct PrefsWindow { shared: Arc<Mutex<Shared>>, picked: Arc<Mutex<Option<Picked>>>, shell: Option<Shell>, settings: PathBuf }

struct WinPrefsPort<'a> { shell: Option<&'a Shell>, settings: &'a PathBuf, changed: &'a mut bool, picked: Arc<Mutex<Option<Picked>>>, ctx: egui::Context }

impl PrefsPort for WinPrefsPort<'_> {
    fn suspend(&mut self) { if let Some(s) = self.shell { s.send(crate::shell::ShellCommand::Suspend); } }
    fn rebind_all(&mut self) -> Option<[bool; 3]> {
        if let Some(s) = self.shell { return s.rebind_all(); }
        let s = Settings::load(self.settings.clone());
        pounce_core::hotkey::Action::all().map(|a| {
            let mut k = crate::platform::windows::hotkeys::Hotkeys::new(windows::Win32::Foundation::HWND::default());
            let ok = k.register(a, pounce_core::hotkey::get(&s, a));
            k.suspend();
            ok
        }).into()
    }
    fn pick_folder(&mut self, current: PathBuf) {
        let (p, c) = (self.picked.clone(), self.ctx.clone());
        std::thread::spawn(move || crate::platform::windows::com::sta(|| { *p.lock().unwrap() = Some(Picked::Folder(crate::platform::windows::pick::folder(&current))); c.request_repaint(); }));
    }
    fn pick_app(&mut self) {
        let (p, c) = (self.picked.clone(), self.ctx.clone());
        std::thread::spawn(move || crate::platform::windows::com::sta(|| { *p.lock().unwrap() = Some(Picked::App(crate::platform::windows::pick::program())); c.request_repaint(); }));
    }
    fn app_name(&self, app: &str) -> String { crate::platform::windows::shellexec::app_name(app) }
    fn changed(&mut self) { *self.changed = true; }
}

fn id() -> egui::ViewportId { egui::ViewportId::from_hash_of("pounce-prefs") }

impl PrefsWindow {
    pub fn new(shell: Option<Shell>, settings: PathBuf) -> PrefsWindow {
        PrefsWindow { shared: Default::default(), picked: Default::default(), shell, settings }
    }

    pub fn is_open(&self) -> bool { self.shared.lock().unwrap().open }

    /// Opens it, or brings the open one forward.
    pub fn open(&self, ctx: &egui::Context) {
        let mut s = self.shared.lock().unwrap();
        if s.open { ctx.send_viewport_cmd_to(id(), egui::ViewportCommand::Focus); return; }
        *s = Shared { open: true, st: PrefsState::new(crate::actions::default_folder()), ..Default::default() };
        *self.picked.lock().unwrap() = None; // a picker answered after the last one closed: not for this one
        ctx.request_repaint();
    }

    /// Something changed since the last call (the app re-applies the panel, exclusion and tooltip).
    pub fn take_changed(&self) -> bool { std::mem::take(&mut self.shared.lock().unwrap().changed) }

    /// Call every root pass.
    pub fn ui(&self, ctx: &egui::Context) {
        if !self.is_open() { return; }
        let h = self.shared.lock().unwrap().st.height();
        let builder = egui::ViewportBuilder::default().with_title("Pounce preferences").with_resizable(false).with_maximize_button(false)
            .with_minimize_button(false).with_inner_size([560.0, h]).with_position([-32000.0, -32000.0]);
        let (shared, picked, shell, path, root) = (self.shared.clone(), self.picked.clone(), self.shell.clone(), self.settings.clone(), ctx.clone());
        ctx.show_viewport_deferred(id(), builder, move |ui, _| {
            let ctx = ui.ctx().clone();
            let mut guard = shared.lock().unwrap();
            let sh = &mut *guard;
            let mut s = Settings::load(path.clone()); // fresh: the tray and the panel write it too
            if let Some(p) = picked.lock().unwrap().take() {
                match p { Picked::Folder(f) => sh.st.folder_picked(f, &mut s), Picked::App(a) => sh.st.app_picked(a, &mut s) }
                sh.changed = true;
            }
            let mut port = WinPrefsPort { shell: shell.as_ref(), settings: &path, changed: &mut sh.changed, picked: picked.clone(), ctx: ctx.clone() };
            let x = ctx.input(|i| i.viewport().close_requested());
            let out = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| prefs_ui(ui, &mut sh.st, &mut s, &mut port)).inner;
            let now = crate::record::opening::now_ms();
            if x { ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose); } // it fades out first
            if !sh.closing && (x || out == Some(PrefsOut::Close)) {
                if sh.st.listening.is_some() { sh.st.stop_listening(&mut port); } // never leave the global shortcuts let go
                sh.closing = true;
                sh.opening.close(now);
            }
            if sh.closing && sh.opening.gone(now) { sh.open = false; root.request_repaint(); return; }
            if sh.changed { root.request_repaint(); }
            let h = sh.st.height();
            sh.opening.step(&ctx, "Pounce preferences", "Pounce preferences", (560.0, h), now);
            if sh.height != 0.0 && sh.height != h { ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(560.0, h))); } // a note gets its own line
            sh.height = h;
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        });
    }
}
