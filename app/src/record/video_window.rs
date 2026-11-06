//! The video editor windows on screen: one deferred viewport per take, the engine player in image mode with sound,
//! the waveform read in the background, exports one at a time off the UI thread, open motion.
use super::gif::Preview;
use super::opening::{Opening, frame};
use super::video::{ExportKind, VideoOut, VideoState, layout, video_ui};
use crate::platform::windows::record::{ExportJob, export, save_as};
use crate::platform::windows::shell as winshell;
use eframe::egui;
use pounce_core::settings::Settings;
use pounce_core::wand::{self, Zoom};
use pounce_engine::player::Player;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// What the app hears from the video windows.
pub enum VideoEvent {
    /// Copy finished: the MP4 in clips, for the clipboard.
    Copied(PathBuf),
    /// Saved where the user chose (gif = Save GIF).
    Saved { file: PathBuf, gif: bool },
    Failed,
    /// A window closed: its take goes.
    Closed(PathBuf),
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

struct WinState { v: VideoState, tex: Option<egui::TextureHandle>, opening: Opening, closed: bool, out: Option<VideoOut> }

pub struct VideoWindows { wins: Vec<Win>, next: u64, tx: Sender<VideoEvent>, rx: Receiver<VideoEvent> }

impl Default for VideoWindows {
    fn default() -> VideoWindows { let (tx, rx) = channel(); VideoWindows { wins: vec![], next: 0, tx, rx } }
}

fn id(n: u64) -> egui::ViewportId { egui::ViewportId::from_hash_of(("pounce-video", n)) }

impl VideoWindows {
    pub fn any(&self) -> bool { !self.wins.is_empty() }
    pub fn exporting(&self) -> bool { self.wins.iter().any(|w| w.state.lock().unwrap().v.running.is_some()) }
    pub fn settling(&self) -> bool { self.wins.iter().any(|w| { let s = w.state.lock().unwrap(); s.v.confirm || s.out.is_some() || s.closed }) }

    /// Quit: each window closes, asks first (brought forward), or closes when its export is done.
    pub fn ask_close_all(&self, ctx: &egui::Context) {
        for w in &self.wins {
            let mut s = w.state.lock().unwrap();
            if s.v.close_request() { s.closed = true; } else if s.v.confirm { ctx.send_viewport_cmd_to(id(w.id), egui::ViewportCommand::Focus); }
        }
        ctx.request_repaint();
    }

    /// Opens the editor for the take in `dir`; false when the preview player can't be made.
    pub fn open(&mut self, ctx: &egui::Context, dir: PathBuf) -> bool {
        let Ok(player) = Player::open_image(&dir.to_string_lossy(), (960, 540)) else { return false };
        self.next += 1;
        let v = VideoState::new(player.duration_ms(), wand::load_telemetry(&dir));
        PLAYERS.with(|p| p.borrow_mut().insert(self.next, player));
        let state = Arc::new(Mutex::new(WinState { v, tex: None, opening: Opening::default(), closed: false, out: None }));
        // the waveform reads the whole sound track: off the UI thread so a long recording opens at once
        let (s2, d2, c2) = (state.clone(), dir.to_string_lossy().into_owned(), ctx.clone());
        std::thread::spawn(move || crate::platform::windows::com::sta(|| {
            if let Ok(peaks) = pounce_engine::player::audio_peaks(&d2, 800) { s2.lock().unwrap().v.tl.peaks = peaks; c2.request_repaint(); }
        }));
        self.wins.push(Win { id: self.next, dir, title: format!("Pounce Video {}", self.next), state });
        ctx.request_repaint();
        true
    }

    /// Call every root pass. Returns what happened.
    pub fn ui(&mut self, ctx: &egui::Context, settings: &std::path::Path, save_folder: PathBuf, clips: PathBuf) -> Vec<VideoEvent> {
        let mut events: Vec<VideoEvent> = self.rx.try_iter().collect();
        for w in &self.wins {
            let out = w.state.lock().unwrap().out.take();
            match out {
                Some(VideoOut::Export(kind)) => self.export(ctx, w, kind, settings, &save_folder, &clips),
                Some(VideoOut::Close) => w.state.lock().unwrap().closed = true,
                None => {}
            }
        }
        // a closed window fades out first (still drawn, no longer listening), then goes
        let now = super::opening::now_ms();
        self.wins.retain(|w| {
            let mut st = w.state.lock().unwrap();
            if !st.closed { return true; }
            st.opening.close(now);
            if !st.opening.gone(now) { ctx.request_repaint(); return true; }
            drop(st);
            PLAYERS.with(|p| p.borrow_mut().remove(&w.id));
            events.push(VideoEvent::Closed(w.dir.clone()));
            false
        });
        for w in &self.wins {
            let builder = egui::ViewportBuilder::default().with_title(&w.title).with_min_inner_size([1060.0, 560.0]) // the toolbar fits
                .with_inner_size([1240.0, 740.0]).with_position([-32000.0, -32000.0]);
            let (state, n, title, root) = (w.state.clone(), w.id, w.title.clone(), ctx.clone());
            ctx.show_viewport_deferred(id(n), builder, move |ui, _| {
                let ctx = ui.ctx().clone();
                let now = super::opening::now_ms();
                let mut st = state.lock().unwrap();
                if ctx.input(|i| i.viewport().close_requested()) {
                    if st.v.close_request() { st.closed = true; root.request_repaint(); }
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose); // asks first, or closes when the export is done
                }
                PLAYERS.with(|players| {
                    let players = players.borrow();
                    let Some(player) = players.get(&n) else { return };
                    let mut prev = PlayerPreview(player);
                    st.v.start(&mut prev);
                    // a snip is open on the shell thread: stay out of its way
                    if !winshell::CAPTURING.load(std::sync::atomic::Ordering::SeqCst) { st.v.tick(&mut prev); }
                    let tex = frame(&ctx, player, layout(ui.max_rect()).0.size(), &mut st.tex, "video-preview");
                    let WinState { v, .. } = &mut *st;
                    let out = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| video_ui(ui, v, &mut prev, tex)).inner;
                    if let Some(o) = out.filter(|_| !st.closed) { st.out = Some(o); root.request_repaint(); }
                });
                st.opening.step(&ctx, &title, "Pounce Video", (1240.0, 740.0), now);
                ctx.request_repaint_after(std::time::Duration::from_millis(15));
            });
        }
        events
    }

    /// Copy goes to clips (the clipboard only); Save GIF and Export MP4 ask where (cancel = nothing exported).
    fn export(&self, ctx: &egui::Context, w: &Win, kind: ExportKind, settings: &std::path::Path, save_folder: &std::path::Path, clips: &std::path::Path) {
        let gif = kind == ExportKind::SaveGif;
        let job = super::video::export_job(kind, &w.state.lock().unwrap().v.export(), w.dir.clone());
        let name = pounce_core::rec::output_name(&crate::platform::windows::time::now(), gif);
        let (tx, state, ctx2, settings) = (self.tx.clone(), w.state.clone(), ctx.clone(), settings.to_path_buf());
        let (save_folder, clips) = (save_folder.to_path_buf(), clips.to_path_buf());
        std::thread::spawn(move || crate::platform::windows::com::sta(|| {
            let result = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (r2, s2, c2) = (result.clone(), state.clone(), ctx2.clone());
            let _done = super::opening::Finally(Some(move || {
                let mut s = s2.lock().unwrap_or_else(|e| e.into_inner());
                if s.v.export_done(r2.load(std::sync::atomic::Ordering::SeqCst)) { s.closed = true; }
                drop(s);
                c2.request_repaint();
            }));
            let out = if kind == ExportKind::CopyMp4 { Some(clips.join(&name)) } else {
                let folder = PathBuf::from(Settings::load(settings.clone()).get_str("SaveAsFolder", &save_folder.to_string_lossy()));
                let p = save_as(gif, &name, &folder);
                if let Some(d) = p.as_ref().and_then(|p| p.parent()) { Settings::load(settings.clone()).set_str("SaveAsFolder", &d.to_string_lossy()); }
                p
            };
            let ok = match &out {
                None => false, // Save as cancelled
                Some(o) => {
                    let _ = std::fs::create_dir_all(o.parent().unwrap_or(&clips));
                    let ok = export(&ExportJob { out: o.clone(), ..job }).map_err(|e| crate::log::error(&format!("export: {e}"))).is_ok();
                    let _ = tx.send(match (ok, kind) { (false, _) => VideoEvent::Failed, (true, ExportKind::CopyMp4) => VideoEvent::Copied(o.clone()), (true, _) => VideoEvent::Saved { file: o.clone(), gif } });
                    ok
                }
            };
            result.store(ok, std::sync::atomic::Ordering::SeqCst); // _done reports it
        }));
    }
}
