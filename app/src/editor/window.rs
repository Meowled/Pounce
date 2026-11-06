//! Every open editor window: a deferred viewport each, opened centred on the monitor under the mouse, sized by
//! `editor_size`, shown only after its first paint (it is drawn off-screen first: no white flash), dark title bar,
//! textures freed with the window.
use super::ui::{ViewCache, editor_ui};
use super::{Editor, Env, Opened, Out};
use crate::platform::windows::{clipboard, window as win};
use eframe::egui;
use pounce_core::edit::{Bgra, editor_size};
use pounce_core::settings::Settings;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// The real `Env`: clipboard, captures folder and redact.txt from the app's data folder.
pub struct WinEnv { pub settings: PathBuf, pub data: PathBuf }

fn to_image(b: &Bgra) -> crate::image::Image { crate::image::Image { bgra: b.px.clone(), width: b.w, height: b.h, stride: b.w as usize * 4, x: 0, y: 0 } }

impl Env for WinEnv {
    fn copy_image(&mut self, img: &Bgra) -> bool { clipboard::copy_image(&to_image(img)) }
    fn copy_text(&mut self, s: &str) -> bool { clipboard::copy_text(s) }
    fn save(&mut self, img: &Bgra) -> Result<String, String> {
        let p = crate::actions::save_png(&to_image(img), &PathBuf::from(self.folder()), &crate::platform::windows::time::now()).map_err(|e| e.to_string())?;
        Ok(p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default())
    }
    fn auto_copy(&self) -> bool { Settings::load(self.settings.clone()).get_bool("Copy", true) }
    fn folder(&self) -> String { Settings::load(self.settings.clone()).get_str("SaveFolder", &crate::actions::default_folder().to_string_lossy()) }
    fn redact_file(&self) -> PathBuf { self.data.join("redact.txt") }
}

struct Win { id: egui::ViewportId, temp_title: String, state: Arc<Mutex<WinState>> }

struct WinState { editor: Editor, view: ViewCache, place: crate::geom::Placement, shown: bool, title: String, closed: bool, pin: Option<Bgra>, hwnd: Option<isize>, fade: crate::record::opening::Fade }

#[derive(Default)]
pub struct Editors { wins: Vec<Win>, next: u64 }

impl Editors {
    pub fn open(&mut self, ctx: &egui::Context, img: Bgra, opened: Opened) {
        self.next += 1;
        let temp_title = format!("Pounce editor {}", self.next); // unique, to find the window; the real title follows
        let editor = Editor::new(img, opened);
        let state = WinState { editor, view: ViewCache::default(), place: Default::default(), shown: false, title: String::new(), closed: false, pin: None, hwnd: None, fade: Default::default() };
        self.wins.push(Win { id: egui::ViewportId::from_hash_of(("pounce-editor", self.next)), temp_title, state: Arc::new(Mutex::new(state)) });
        ctx.request_repaint();
    }

    pub fn any(&self) -> bool { !self.wins.is_empty() }

    /// Pins asked for since the last call.
    pub fn take_pins(&mut self) -> Vec<Bgra> { self.wins.iter().filter_map(|w| w.state.lock().unwrap().pin.take()).collect() }

    /// Call every root pass.
    pub fn ui(&mut self, ctx: &egui::Context, settings: &std::path::Path, data: &std::path::Path) {
        // closing fades it out, then drops the editor, its snapshots and its textures
        let now = crate::record::opening::now_ms();
        self.wins.retain(|w| {
            let mut s = w.state.lock().unwrap();
            if !s.closed { return true; }
            s.fade.close(now);
            if s.fade.gone(now) { return false; }
            ctx.request_repaint();
            true
        });
        for w in &self.wins {
            let builder = egui::ViewportBuilder::default().with_title(&w.temp_title).with_min_inner_size([720.0, 420.0])
                .with_inner_size([1180.0, 640.0]).with_position([-32000.0, -32000.0]);
            let (state, temp, root) = (w.state.clone(), w.temp_title.clone(), ctx.clone());
            let (sp, dp) = (settings.to_path_buf(), data.to_path_buf());
            ctx.show_viewport_deferred(w.id, builder, move |ui, _| {
                let ctx = ui.ctx().clone();
                let mut env = WinEnv { settings: sp.clone(), data: dp.clone() };
                let mut s = state.lock().unwrap();
                if ctx.input(|i| i.viewport().close_requested()) { s.closed = true; root.request_repaint(); ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose); }
                let WinState { editor, view, .. } = &mut *s;
                let out = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| editor_ui(ui, editor, &mut env, view)).inner;
                // pass 1 paints off-screen; pass 2 moves it into place (physical pixels); a few more passes put it back if
                // winit rescaled it for a monitor of another DPI (stage 2 review)
                let mut hwnd = s.hwnd;
                let found = win::find_cached(&mut hwnd, &temp); // renamed once placed; the DPI re-checks still need it
                s.hwnd = hwnd;
                if let Some(h) = found {
                    let first = !s.place.placed();
                    let size = (s.editor.img.w, s.editor.img.h);
                    let want = || {
                        let (cx, cy) = win::cursor();
                        let (_, work, scale) = win::monitor_at(cx, cy);
                        let (ww, wh) = editor_size(size, (work.w(), work.h()), scale, (31.0 * scale) as i32);
                        let (l, t) = (work.l + (work.w() - ww) / 2, work.t + (work.h() - wh) / 2);
                        crate::geom::RectI { l, t, r: l + ww, b: t + wh }
                    };
                    if let Some(r) = s.place.step(win::rect(h), want) {
                        // it fades in where it lands (its place is its own: no rise)
                        if first { win::dark_chrome(h); win::set_app_icon(h); s.fade.show(h, crate::record::opening::now_ms()); }
                        win::place_normal(h, r);
                    }
                    if !s.place.settled() { ctx.request_repaint(); }
                    if s.fade.tick(h, crate::record::opening::now_ms()).is_some() { ctx.request_repaint(); }
                }
                if s.place.placed() && !s.shown {
                    s.shown = true;
                    s.editor.shown(&mut env); // copies now when it was asked to
                }
                let title = s.editor.title();
                if s.place.placed() && title != s.title { s.title = title.clone(); ctx.send_viewport_cmd(egui::ViewportCommand::Title(title)); }
                match out {
                    Some(Out::Close) if !s.closed => { s.closed = true; root.request_repaint(); }
                    Some(Out::Close) => {}
                    Some(Out::Pin(img)) => { s.pin = Some(img); root.request_repaint(); }
                    None => {}
                }
            });
        }
    }
}
