//! The GIF windows on screen: one deferred viewport per recording, the engine player in image mode (the frames
//! are drawn by egui; stage 0), export and Save as off the UI thread, open motion (user critique 2026-11-04).
use super::gif::{GifOut, GifState, Preview, gif_ui, preview_rect};
use crate::platform::windows::record::{ExportJob, export, save_as};
use crate::platform::windows::shell as winshell;
use eframe::egui;
use pounce_core::rec;
use pounce_core::settings::Settings;
use pounce_core::wand::{self, Zoom};
use pounce_engine::player::Player;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// What the app hears from the GIF windows.
pub enum GifEvent {
    /// An export finished: the file (None = it failed), whether it was Save as, and the take.
    Exported { file: Option<PathBuf>, saved_as: bool, dir: PathBuf },
    /// "Open in video editor": the window `id` and its take.
    OpenEditor { id: u64, dir: PathBuf },
    /// A window closed; `keep` = the take was handed over.
    Closed { dir: PathBuf, keep: bool },
}

struct PlayerPreview<'a>(&'a Player);

impl Preview for PlayerPreview<'_> {
    fn duration_ms(&self) -> f64 { self.0.duration_ms() }
    fn time_ms(&self) -> f64 { self.0.time_ms() }
    fn playing(&self) -> bool { self.0.playing() }
    fn play(&mut self, on: bool) { self.0.play(on) }
    fn seek(&mut self, ms: f64) { self.0.seek(ms) }
    fn tick(&mut self) -> bool { self.0.tick().unwrap_or(false) }
    fn set_project(&mut self, zooms: &[Zoom], look: pounce_core::vedit::Look) {
        let z: Vec<_> = zooms.iter().map(|z| pounce_engine::compose::PZoom { start_ms: z.start, end_ms: z.end, scale: z.scale as f32, auto: z.auto as i32 }).collect();
        let _ = self.0.set_project(&z, pounce_engine::compose::PLook { background: look.background, cursor: 1, smooth: look.smooth as i32, ripple: look.ripple as i32 });
    }
    fn set_rate(&mut self, rate: f64) { self.0.set_rate(rate) }
    fn set_muted(&mut self, muted: bool) { self.0.set_muted(muted) }
}

// the players are !Send: they live on the UI thread, where eframe runs every viewport's callback
thread_local! { static PLAYERS: RefCell<HashMap<u64, Player>> = RefCell::new(HashMap::new()); }

struct Win { id: u64, dir: PathBuf, title: String, state: Arc<Mutex<WinState>> }

struct WinState { gif: GifState, tex: Option<egui::TextureHandle>, opening: super::opening::Opening, closed: bool, out: Option<GifOut>, started: bool }

pub struct GifWindows { wins: Vec<Win>, next: u64, tx: Sender<GifEvent>, rx: Receiver<GifEvent> }

impl Default for GifWindows {
    fn default() -> GifWindows { let (tx, rx) = channel(); GifWindows { wins: vec![], next: 0, tx, rx } }
}

impl GifWindows {
    pub fn any(&self) -> bool { !self.wins.is_empty() }
    /// The video editor took this window's take over: it closes and leaves the take.
    pub fn hand_off(&self, id: u64) {
        if let Some(w) = self.wins.iter().find(|w| w.id == id) { let mut s = w.state.lock().unwrap(); s.gif.leaving = true; s.closed = true; }
    }

    pub fn exporting(&self) -> bool { self.wins.iter().any(|w| w.state.lock().unwrap().gif.exporting) }
    /// A window is asking "Discard this recording?" or about to close.
    pub fn settling(&self) -> bool { self.wins.iter().any(|w| { let s = w.state.lock().unwrap(); s.gif.confirm || s.out.is_some() || s.closed }) }

    /// Quit: each window closes, or asks first (brought forward so the question is seen); an exporting one waits.
    pub fn ask_close_all(&self, ctx: &egui::Context) {
        for w in &self.wins {
            let mut s = w.state.lock().unwrap();
            if s.gif.close_request() { s.closed = true; }
            else if s.gif.confirm { ctx.send_viewport_cmd_to(egui::ViewportId::from_hash_of(("pounce-gif", w.id)), egui::ViewportCommand::Focus); }
        }
        ctx.request_repaint();
    }

    /// Opens a GIF window for the take in `dir`; false when the preview player can't be made (the caller then
    /// saves the recording as is).
    pub fn open(&mut self, ctx: &egui::Context, dir: PathBuf, video: (u32, u32), settings: &std::path::Path) -> bool {
        let Ok(player) = Player::open_image(&dir.to_string_lossy(), (640, 360)) else { return false };
        player.set_muted(true); // a GIF has no sound
        self.next += 1;
        let s = Settings::load(settings.to_path_buf());
        let gif = GifState::new(video, player.duration_ms(), wand::load_telemetry(&dir), s.get_bool("Copy", true), s.get_bool("AutoSave", false));
        PLAYERS.with(|p| p.borrow_mut().insert(self.next, player));
        self.wins.push(Win { id: self.next, dir, title: format!("Pounce GIF {}", self.next),
            state: Arc::new(Mutex::new(WinState { gif, tex: None, opening: Default::default(), closed: false, out: None, started: false })) });
        ctx.request_repaint();
        true
    }

    /// Call every root pass. Returns what happened.
    pub fn ui(&mut self, ctx: &egui::Context, settings: &std::path::Path, save_folder: PathBuf, clips: PathBuf) -> Vec<GifEvent> {
        let mut events: Vec<GifEvent> = self.rx.try_iter().collect();
        for w in &self.wins {
            let out = w.state.lock().unwrap().out.take();
            match out {
                Some(GifOut::Export { save_as: ask }) => {
                    let mut st = w.state.lock().unwrap();
                    if st.gif.exporting { continue; }
                    st.gif.exporting = true;
                    let job = st.gif.export_job(w.dir.clone());
                    let (tx, dir, s, ctx2) = (self.tx.clone(), w.dir.clone(), Settings::load(settings.to_path_buf()), ctx.clone());
                    let (save_folder, clips, settings_path) = (save_folder.clone(), clips.clone(), settings.to_path_buf());
                    let name = rec::output_name(&crate::platform::windows::time::now(), true);
                    let state = w.state.clone();
                    std::thread::spawn(move || crate::platform::windows::com::sta(|| {
                        let (s2, c2) = (state.clone(), ctx2.clone());
                        let _done = super::opening::Finally(Some(move || { s2.lock().unwrap_or_else(|e| e.into_inner()).gif.exporting = false; c2.request_repaint(); }));
                        let out = if ask {
                            let folder = PathBuf::from(s.get_str("SaveAsFolder", &save_folder.to_string_lossy()));
                            match save_as(true, &name, &folder) {
                                Some(p) => { if let Some(d) = p.parent() { Settings::load(settings_path).set_str("SaveAsFolder", &d.to_string_lossy()); } p }
                                None => { state.lock().unwrap().gif.exporting = false; ctx2.request_repaint(); return; } // Save as cancelled
                            }
                        } else { rec::output_dir(s.get_bool("AutoSave", false), s.get_bool("Copy", true), &save_folder, &clips).join(&name) };
                        let ok = export(&ExportJob { out: out.clone(), ..job }).map_err(|e| crate::log::error(&format!("export: {e}"))).is_ok();
                        {
                            let mut st = state.lock().unwrap();
                            st.gif.exporting = false;
                            if ok { st.gif.exported = true; st.closed = true; } // success closes the window; a failure keeps it open
                        }
                        let _ = tx.send(GifEvent::Exported { file: ok.then_some(out), saved_as: ask, dir });
                        ctx2.request_repaint();
                    }));
                }
                Some(GifOut::OpenEditor) if !w.state.lock().unwrap().gif.leaving => events.push(GifEvent::OpenEditor { id: w.id, dir: w.dir.clone() }),
                Some(GifOut::OpenEditor) => {} // already handed over
                Some(GifOut::Close) => w.state.lock().unwrap().closed = true,
                None => {}
            }
        }
        // closing drops the player and its textures; the take goes unless it was handed over
        // a closed window fades out first (still drawn, no longer listening), then goes
        let now = super::opening::now_ms();
        self.wins.retain(|w| {
            let mut st = w.state.lock().unwrap();
            if !st.closed { return true; }
            st.opening.close(now);
            if !st.opening.gone(now) { ctx.request_repaint(); return true; }
            PLAYERS.with(|p| p.borrow_mut().remove(&w.id));
            events.push(GifEvent::Closed { dir: w.dir.clone(), keep: st.gif.leaving });
            false
        });
        for w in &self.wins {
            let builder = egui::ViewportBuilder::default().with_title(&w.title).with_min_inner_size([560.0, 420.0])
                .with_inner_size([760.0, 560.0]).with_position([-32000.0, -32000.0]);
            let (state, id, title, root) = (w.state.clone(), w.id, w.title.clone(), ctx.clone());
            ctx.show_viewport_deferred(egui::ViewportId::from_hash_of(("pounce-gif", id)), builder, move |ui, _| {
                let ctx = ui.ctx().clone();
                let now = super::opening::now_ms(); // read every frame: the motion advances between root passes
                let mut st = state.lock().unwrap();
                if ctx.input(|i| i.viewport().close_requested()) {
                    if st.gif.close_request() { st.closed = true; root.request_repaint(); }
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose); // asks first, or waits for the export
                }
                PLAYERS.with(|players| {
                    let players = players.borrow();
                    let Some(player) = players.get(&id) else { return };
                    let mut prev = PlayerPreview(player);
                    if !st.started { st.started = true; st.gif.project(&mut prev); prev.seek(st.gif.trim.0 as f64); prev.play(true); }
                    // a snip is open on the shell thread: stay out of its way
                    if !winshell::CAPTURING.load(std::sync::atomic::Ordering::SeqCst) { st.gif.tick(&mut prev); }
                    let tex = super::opening::frame(&ctx, player, preview_rect(ui.max_rect()).size(), &mut st.tex, "gif-preview");
                    let WinState { gif, .. } = &mut *st;
                    let out = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| gif_ui(ui, gif, &mut prev, tex)).inner;
                    if let Some(o) = out.filter(|_| !st.closed) { st.out = Some(o); root.request_repaint(); }
                });
                st.opening.step(&ctx, &title, "Pounce GIF", (760.0, 560.0), now);
                ctx.request_repaint_after(std::time::Duration::from_millis(15));
            });
        }
        events
    }
}
