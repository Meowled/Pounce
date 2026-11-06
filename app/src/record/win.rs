//! The recording session on Windows: the real `RecPort` (shell thread, engine, toasts, folders, exports), the
//! recording bar's window (always excluded from capture, never activates, rounded, slides in) and its tip window.
use super::bar::{BarAction, BarState, bar_rect, bar_ui, bar_width, tip_rect};
use super::gif_window::{GifEvent, GifWindows};
use super::video_window::{VideoEvent, VideoWindows};
use super::session::{Kind, RecPort, Session};
use crate::app::RecordReq;
use crate::geom::RectI;
use crate::platform::windows::record::{ExportJob, export};
use crate::platform::windows::shell::Shell;
use crate::platform::windows::{clipboard, window as win};
use crate::shell::ShellCommand;
use crate::toast::{ToastAction, ToastSpec, Toasts};
use eframe::egui;
use pounce_core::motion::Tween;
use pounce_core::settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One pass of a quit (C# Quit + CloseEditorsForQuit).
#[derive(Debug, PartialEq, Eq)]
pub enum QuitStep { Wait, Abort, Finish }

/// `settling`: a GIF window is asking "Discard this recording?" or closing; `open`: GIF windows still up; `busy`: an
/// export is running; `waited`: since the quit began. Exports get up to 10 min; a window the user kept stops the quit.
pub fn quit_step(settling: bool, open: bool, busy: bool, waited: Duration) -> QuitStep {
    if settling || (busy && waited < Duration::from_secs(600)) { QuitStep::Wait }
    else if open { QuitStep::Abort }
    else { QuitStep::Finish }
}

pub enum RecEvent { Exported { file: Option<PathBuf>, kind: Kind, dir: PathBuf } }

#[derive(Default)]
struct BarShared { on: Option<(RectI, Kind)>, st: BarState, action: Option<BarAction>, tip: Option<(&'static str, egui::Rect)>, shown_at: u64, rect: Option<RectI>,
    /// the tip window: its text and physical rect, and whether it has been styled
    tip_at: Option<(&'static str, RectI)> }

pub struct WinRec {
    shell: Shell, toasts: Toasts, ctx: egui::Context, settings: PathBuf, data: PathBuf,
    pub gifs: GifWindows, pub videos: VideoWindows, bar: Arc<Mutex<BarShared>>, tx: Sender<RecEvent>, rx: Receiver<RecEvent>, pub pick_delay: u32, start: Instant,
    /// background exports not yet delivered
    exports: usize,
}

impl WinRec {
    pub fn new(shell: Shell, toasts: Toasts, ctx: egui::Context, settings: PathBuf, data: PathBuf) -> WinRec {
        let (tx, rx) = channel();
        WinRec { shell, toasts, ctx, settings, data, gifs: GifWindows::default(), videos: VideoWindows::default(), bar: Default::default(), tx, rx, pick_delay: 0, start: Instant::now(), exports: 0 }
    }
    fn s(&self) -> Settings { Settings::load(self.settings.clone()) }
}

impl RecPort for WinRec {
    fn pick(&mut self) { self.shell.send(ShellCommand::Pick(std::mem::take(&mut self.pick_delay))); }
    fn start(&mut self, rect: RectI, window: isize, mic: bool, dir: &Path) { self.shell.send(ShellCommand::RecordStart { rect, hwnd: window, mic, dir: dir.to_path_buf() }); }
    fn border(&mut self, b: Option<(RectI, isize)>) { self.shell.send(ShellCommand::Border(b)); }
    fn bar(&mut self, b: Option<(RectI, Kind)>) {
        let mut s = self.bar.lock().unwrap();
        *s = BarShared { on: b, shown_at: self.start.elapsed().as_millis() as u64, ..Default::default() };
        self.ctx.request_repaint();
    }
    fn pause(&mut self, on: bool) { pounce_engine::record::pause(on); }
    fn mic(&mut self, on: bool) { pounce_engine::record::set_mic(on); } // muted time is silence, so sound stays in sync
    fn elapsed(&self) -> i64 { pounce_engine::record::elapsed_ms() }
    fn stop(&mut self) -> i32 {
        match pounce_engine::record::stop() { Ok(s) => s.frames as i32, Err(e) => { crate::log::error(&format!("capture engine record stop: {e}")); -1 } }
    }
    fn discard(&mut self) { let _ = pounce_engine::record::discard(); }
    fn delete_dir(&mut self, dir: &Path) { let _ = std::fs::remove_dir_all(dir); }
    fn new_take_dir(&mut self) -> PathBuf { self.data.join("takes").join(pounce_core::files::take_dir_name(&crate::platform::windows::time::now())) }
    fn toast(&mut self, spec: ToastSpec) { let hide = self.s().get_bool("HideUi", true); self.toasts.show(&self.ctx, spec, hide); }
    fn toast_message(&mut self, text: &str) { self.toasts.set_message(&self.ctx, text); }
    fn close_toast(&mut self) { self.toasts.close(&self.ctx); }
    fn setting(&self, key: &str, default: bool) -> bool { self.s().get_bool(key, default) }
    fn save_folder(&self) -> PathBuf { PathBuf::from(self.s().get_str("SaveFolder", &crate::actions::default_folder().to_string_lossy())) }
    fn clips_folder(&self) -> PathBuf { self.data.join("clips") }
    fn now_name(&self, gif: bool) -> String { pounce_core::rec::output_name(&crate::platform::windows::time::now(), gif) }
    fn open_gif_window(&mut self, dir: &Path, size: (u32, u32)) -> bool { self.gifs.open(&self.ctx, dir.to_path_buf(), size, &self.settings) }
    fn open_video_window(&mut self, dir: &Path) -> bool { self.videos.open(&self.ctx, dir.to_path_buf()) }
    fn video_zooms(&self, dir: &Path) -> Vec<pounce_core::wand::Zoom> {
        // ponytail: the take's length is its last cursor sample; read take.json if that drifts
        let t = pounce_core::wand::load_telemetry(dir);
        let total = t.iter().map(|p| p.time_ms).max().unwrap_or(0);
        pounce_core::wand::auto_zooms(&t, total, &[], 0)
    }
    fn export(&mut self, job: ExportJob, kind: Kind) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.exports += 1;
        std::thread::spawn(move || {
            let ok = export(&job).map_err(|e| crate::log::error(&format!("export: {e}"))).is_ok();
            let _ = tx.send(RecEvent::Exported { file: ok.then_some(job.out), kind, dir: job.dir });
            ctx.request_repaint();
        });
    }
    fn export_now(&mut self, job: &ExportJob) -> bool { export(job).map_err(|e| crate::log::error(&format!("export: {e}"))).is_ok() }
    fn copy_file(&mut self, file: &Path) -> bool { clipboard::copy_files(&[file.to_path_buf()]) }
}

/// The session and its windows, as the app drives them.
pub struct Recorder { pub session: Session, pub port: WinRec, last_tick: Instant, quitting: Option<(Instant, bool)> }

impl Recorder {
    pub fn new(port: WinRec) -> Recorder { Recorder { session: Session::default(), port, last_tick: Instant::now(), quitting: None } }

    pub fn request(&mut self, r: RecordReq) {
        match r {
            RecordReq::Toggle(k, delay) => self.session.toggle(&mut self.port, k, delay),
            // the tray's wait is only for a pick; when this stops a recording it must not linger for the next one
            RecordReq::StopOrStart(k, after) => { self.port.pick_delay = after; self.session.stop_or_start(&mut self.port, k, 0); self.port.pick_delay = 0; }
            RecordReq::Stop => self.session.stop(&mut self.port),
        }
    }

    pub fn picked(&mut self, p: Option<(RectI, isize)>) { self.session.on_picked(&mut self.port, p, Instant::now()); }
    pub fn started(&mut self, r: Result<RectI, String>) { self.session.on_started(&mut self.port, r); }
    /// One pass of a quit, in the C# order: the running recording is stopped and saved (synchronously), every GIF
    /// window is asked to close (each may ask "Discard this recording?"), running exports finish (up to 10 min, with a
    /// toast). Abort = the user kept a window open; the app keeps running.
    pub fn quit_pass(&mut self, ctx: &egui::Context) -> QuitStep {
        if self.quitting.is_none() {
            self.session.stop_for_exit(&mut self.port);
            self.port.gifs.ask_close_all(ctx);
            self.port.videos.ask_close_all(ctx);
            self.quitting = Some((Instant::now(), false));
        }
        let Some((since, toasted)) = self.quitting else { unreachable!() };
        let (g, v) = (&self.port.gifs, &self.port.videos);
        let busy = g.exporting() || v.exporting() || self.port.exports > 0;
        let step = quit_step(g.settling() || v.settling(), g.any() || v.any(), busy, since.elapsed());
        if step == QuitStep::Wait && busy && !toasted { self.port.toast(ToastSpec::text("Finishing your recording…", 0)); self.quitting = Some((since, true)); }
        if step == QuitStep::Abort { if toasted { self.port.close_toast(); } self.quitting = None; }
        if step == QuitStep::Wait { ctx.request_repaint_after(Duration::from_millis(100)); }
        step
    }

    /// Anything that needs the root to keep painting.
    pub fn active(&self) -> bool { self.session.recording().is_some() || self.port.gifs.any() || self.port.videos.any() || self.port.exports > 0 || self.port.bar.lock().unwrap().on.is_some() }

    /// Call every root pass.
    pub fn ui(&mut self, ctx: &egui::Context) {
        // finished exports: deliver
        while let Ok(RecEvent::Exported { file, kind, dir }) = self.port.rx.try_recv() { self.port.exports -= 1; Session::on_exported(&mut self.port, file.as_deref(), kind, &dir); }
        // the GIF windows
        let (save, clips, settings) = (self.port.save_folder(), self.port.clips_folder(), self.port.settings.clone());
        for e in self.port.gifs.ui(ctx, &settings, save, clips) {
            match e {
                GifEvent::Exported { file: Some(f), saved_as: true, .. } => {
                    let folder = f.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.port.toast(ToastSpec { text: format!("GIF saved to {folder}"), ms: 3500, thumb: None, action: Some(ToastAction::Reveal(f)) });
                }
                GifEvent::Exported { file: Some(f), saved_as: false, dir } => Session::on_exported(&mut self.port, Some(&f), Kind::Gif, &dir),
                GifEvent::Exported { file: None, .. } => self.port.toast(ToastSpec::text("Couldn't export the recording. See error.log.", 4000)),
                // the video editor takes the take over; if it can't open, the GIF window keeps it
                GifEvent::OpenEditor { id, dir } => if self.port.open_video_window(&dir) { self.port.gifs.hand_off(id); } else { self.port.toast(ToastSpec::text("Couldn't open the video editor.", 4000)); },
                GifEvent::Closed { dir, keep } => if !keep { let _ = std::fs::remove_dir_all(dir); },
            }
        }
        // the video editors
        let (save, clips) = (self.port.save_folder(), self.port.clips_folder());
        for e in self.port.videos.ui(ctx, &settings, save, clips) {
            match e {
                VideoEvent::Copied(f) => { let ok = self.port.copy_file(&f); self.port.toast(ToastSpec::text(if ok { "Video copied" } else { "Clipboard busy" }, 3000)); }
                VideoEvent::Saved { file, gif } => {
                    let folder = file.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.port.toast(ToastSpec { text: format!("{} saved to {folder}", if gif { "GIF" } else { "Video" }), ms: 3500, thumb: None, action: Some(ToastAction::Reveal(file)) });
                }
                VideoEvent::Failed => self.port.toast(ToastSpec::text("Couldn't export the recording. See error.log.", 4000)),
                VideoEvent::Closed(dir) => { let _ = std::fs::remove_dir_all(dir); }
            }
        }
        // the bar's clock (250 ms): the delayed start, a recorder that ended on its own
        if self.last_tick.elapsed() >= Duration::from_millis(250) { self.last_tick = Instant::now(); self.session.tick(&mut self.port, Instant::now()); }
        if self.session.recording().is_some() || self.port.bar.lock().unwrap().on.is_some() { ctx.request_repaint_after(Duration::from_millis(250)); }
        // the bar
        let action = {
            let mut b = self.port.bar.lock().unwrap();
            b.st = BarState { paused: self.session.paused(), mic: self.session.mic_on(), video: b.on.is_some_and(|o| o.1 == Kind::Video),
                elapsed_ms: self.session.elapsed(&self.port), blink_off: self.port.start.elapsed().as_millis() % 1000 < 500 }; // paused: the dot blinks
            b.action.take()
        };
        match action {
            Some(BarAction::Pause) => { let p = !self.session.paused(); self.session.set_paused(&mut self.port, p); }
            Some(BarAction::Stop) => self.session.stop(&mut self.port),
            Some(BarAction::Mic) => { let m = !self.session.mic_on(); self.session.set_mic(&mut self.port, m); }
            Some(BarAction::Discard) => self.session.discard(&mut self.port), // immediate, no question (C# too)
            None => {}
        }
        self.bar_window(ctx);
    }

    fn bar_window(&self, ctx: &egui::Context) {
        let shared = self.port.bar.clone();
        if shared.lock().unwrap().on.is_none() { return; }
        let (start, root) = (self.port.start, ctx.clone());
        let builder = egui::ViewportBuilder::default().with_title("Pounce recording").with_decorations(false).with_always_on_top()
            .with_taskbar(false).with_resizable(false).with_active(false).with_inner_size([320.0, 44.0]).with_position([-32000.0, -32000.0]);
        ctx.show_viewport_deferred(egui::ViewportId::from_hash_of("pounce-bar"), builder, move |ui, _| {
            let ctx = ui.ctx().clone();
            let mut b = shared.lock().unwrap();
            let Some((area, _)) = b.on else { return };
            let st = b.st;
            let width_pt = bar_width(ui, &st);
            if let Some(h) = win::find("Pounce recording") {
                let (_, work, scale) = win::monitor_at(area.l + area.w() / 2, area.t + area.h() / 2);
                let size = ((width_pt * scale).ceil() as i32, (44.0 * scale) as i32);
                let want = bar_rect(area, work, size, scale);
                // the bar slides up 12 px into place over 160 ms (user critique: nice motion when opening)
                let now = start.elapsed().as_millis() as u64;
                let lift = (12.0 * scale) as i32;
                let t = Tween { from: [want.l, want.t + lift, want.r, want.b + lift], to: [want.l, want.t, want.r, want.b], start_ms: b.shown_at, dur_ms: pounce_core::motion::PANEL_MS };
                let r = t.at(now);
                let r = RectI { l: r[0], t: r[1], r: r[2], b: r[3] };
                if b.rect != Some(r) {
                    if b.rect.is_none() { win::make_tool_noactivate(h); win::exclude_from_capture(h, true); } // always: never in the recording
                    win::place(h, r);
                    win::round_corners(h, r.w(), r.h(), r.h());
                    b.rect = Some(r);
                }
                if !t.done(now) { ctx.request_repaint(); }
            }
            let (action, tip) = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| bar_ui(ui, &st)).inner;
            if action.is_some() { b.action = action; root.request_repaint(); }
            // the hovered button's tip, in its own window above it (a stock tooltip would show up in the recording)
            b.tip_at = match (tip, b.rect) {
                (Some((text, r)), Some(bar)) => {
                    let scale = ctx.pixels_per_point();
                    let button = RectI { l: bar.l + (r.left() * scale) as i32, t: bar.t + (r.top() * scale) as i32, r: bar.l + (r.right() * scale) as i32, b: bar.t + (r.bottom() * scale) as i32 };
                    let w = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(11.5), egui::Color32::WHITE).size().x;
                    Some((text, tip_rect(button, w, scale)))
                }
                _ => None,
            };
            if b.tip.map(|t| t.0) != tip.map(|t| t.0) { root.request_repaint(); }
            b.tip = tip;
            ctx.request_repaint_after(Duration::from_millis(250));
        });
        let shared = self.port.bar.clone();
        let Some((text, at)) = shared.lock().unwrap().tip_at else { return };
        let builder = egui::ViewportBuilder::default().with_title("Pounce tip").with_decorations(false).with_always_on_top()
            .with_taskbar(false).with_resizable(false).with_active(false).with_inner_size([120.0, 26.0]).with_position([-32000.0, -32000.0]);
        ctx.show_viewport_deferred(egui::ViewportId::from_hash_of("pounce-bar-tip"), builder, move |ui, _| {
            if let Some(h) = win::find("Pounce tip") {
                // every pass, no flag: the tip closes between hovers and comes back as a new window (final review)
                win::make_tool_noactivate(h);
                win::exclude_from_capture(h, true);
                if win::ensure_placed(h, at) { win::round_corners(h, at.w(), at.h(), (6.0 * ui.ctx().pixels_per_point()) as i32); }
            }
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(crate::theme::CARD)).show(ui, |ui| {
                ui.centered_and_justified(|ui| ui.label(egui::RichText::new(text).size(11.5).color(crate::theme::BODY)));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_steps() {
        let s = Duration::from_secs(1);
        assert_eq!(quit_step(false, false, false, s), QuitStep::Finish, "nothing open: go");
        assert_eq!(quit_step(true, true, false, s), QuitStep::Wait, "a window is asking");
        assert_eq!(quit_step(false, true, true, s), QuitStep::Wait, "an export is running");
        assert_eq!(quit_step(false, false, true, s), QuitStep::Wait, "a background export is running");
        assert_eq!(quit_step(false, false, true, Duration::from_secs(601)), QuitStep::Finish, "up to 10 min");
        assert_eq!(quit_step(false, true, false, s), QuitStep::Abort, "the user kept editing");
        assert_eq!(quit_step(true, true, true, Duration::from_secs(601)), QuitStep::Wait, "an open question is never cut off");
    }
}
