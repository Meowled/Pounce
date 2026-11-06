//! One recording from pick to delivered file (Recording.cs RecordingSession). At most one at a time. The OS side
//! (pick, engine, windows, export) is behind `RecPort`, so every rule here is tested with a fake.
use crate::geom::RectI;
use crate::platform::windows::record::ExportJob;
use crate::toast::{ToastAction, ToastSpec};
use pounce_core::rec;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Gif, Video }

pub trait RecPort {
    /// The overlay in record mode; `Session::on_picked` follows.
    fn pick(&mut self);
    /// Starts recording; `Session::on_started` follows.
    fn start(&mut self, rect: RectI, window: isize, mic: bool, dir: &Path);
    fn border(&mut self, b: Option<(RectI, isize)>);
    fn bar(&mut self, b: Option<(RectI, Kind)>);
    fn pause(&mut self, on: bool);
    fn mic(&mut self, on: bool);
    /// Recorded ms so far; -2 when the recorder ended on its own (an error mid-take); -1 when not recording.
    fn elapsed(&self) -> i64;
    /// Stops and finalises the take: frames written, < 0 on error.
    fn stop(&mut self) -> i32;
    fn discard(&mut self);
    fn delete_dir(&mut self, dir: &Path);
    fn new_take_dir(&mut self) -> PathBuf;
    fn toast(&mut self, spec: ToastSpec);
    fn toast_message(&mut self, text: &str);
    fn close_toast(&mut self);
    fn setting(&self, key: &str, default: bool) -> bool;
    fn save_folder(&self) -> PathBuf;
    fn clips_folder(&self) -> PathBuf;
    fn now_name(&self, gif: bool) -> String;
    /// The GIF window (true when it opened; it takes the recording from there).
    fn open_gif_window(&mut self, dir: &Path, size: (u32, u32)) -> bool;
    /// The video editor for a take; false when its preview can't be made.
    fn open_video_window(&mut self, dir: &Path) -> bool;
    /// Video auto-zooms for a direct export (the wand over the take's telemetry).
    fn video_zooms(&self, dir: &Path) -> Vec<pounce_core::wand::Zoom>;
    /// Exports in the background; `Session::on_exported` follows.
    fn export(&mut self, job: ExportJob, kind: Kind);
    /// Exports before returning (exit).
    fn export_now(&mut self, job: &ExportJob) -> bool;
    fn copy_file(&mut self, file: &Path) -> bool;
}

struct Running { kind: Kind, dir: PathBuf, area: RectI, pub paused: bool, pub mic: bool }

#[derive(Default)]
pub struct Session {
    run: Option<Running>,
    starting: Option<(Kind, PathBuf, isize, bool)>,
    pending_pick: Option<(Kind, u32)>,
    counting: Option<(Kind, (RectI, isize), u32, Instant)>,
}

pub const TOO_SHORT: &str = "Recording too short";
pub const STOP_FAILED: &str = "Couldn't save the recording. It's still in Pounce's takes folder.";
pub const START_FAILED: &str = "Couldn't start recording. See error.log.";

impl Session {
    pub fn recording(&self) -> Option<Kind> { self.run.as_ref().map(|r| r.kind) }
    pub fn paused(&self) -> bool { self.run.as_ref().is_some_and(|r| r.paused) }
    pub fn mic_on(&self) -> bool { self.run.as_ref().is_some_and(|r| r.mic) }
    /// The bar's clock. Only asks the recorder while recording: its lock is held through a start's first-frame wait
    /// (up to 8 s), which would freeze every window.
    pub fn elapsed(&self, p: &impl RecPort) -> i64 { if self.run.is_some() { p.elapsed().max(0) } else { 0 } }

    /// Hotkeys: idle starts a recording of `kind`; the same kind running stops it; the other kind is ignored.
    /// `delay_ms` (the paw's 3-second delay) counts down after the area is picked, before recording starts.
    pub fn toggle(&mut self, p: &mut impl RecPort, kind: Kind, delay_ms: u32) {
        if let Some(r) = &self.run { if r.kind == kind { self.stop(p); } return; }
        if self.counting.is_some() || self.pending_pick.is_some() || self.starting.is_some() { return; }
        self.pending_pick = Some((kind, delay_ms));
        p.pick();
    }

    /// The paw and the tray: stop whatever is recording, else start `kind`.
    pub fn stop_or_start(&mut self, p: &mut impl RecPort, kind: Kind, delay_ms: u32) {
        if self.run.is_some() { self.stop(p) } else { self.toggle(p, kind, delay_ms) }
    }

    pub fn on_picked(&mut self, p: &mut impl RecPort, picked: Option<(RectI, isize)>, now: Instant) {
        let Some((kind, delay)) = self.pending_pick.take() else { return };
        let Some(pk) = picked else { return }; // cancelled
        if delay == 0 { self.begin(p, kind, pk); return; }
        p.toast(ToastSpec::text(format!("Recording in {}…", delay.div_ceil(1000)), 0)); // kept out of the capture
        self.counting = Some((kind, pk, delay, now + Duration::from_millis(1000.min(delay) as u64)));
    }

    fn begin(&mut self, p: &mut impl RecPort, kind: Kind, (rect, window): (RectI, isize)) {
        let dir = p.new_take_dir();
        let mic = kind == Kind::Video && p.setting("Mic", true);
        p.start(rect, window, mic, &dir);
        self.starting = Some((kind, dir, window, mic));
    }

    pub fn on_started(&mut self, p: &mut impl RecPort, r: Result<RectI, String>) {
        let Some((kind, dir, window, mic)) = self.starting.take() else { return };
        match r {
            Err(_) => { p.toast(ToastSpec::text(START_FAILED, 4000)); p.delete_dir(&dir); } // nothing was recorded
            Ok(area) => {
                // the border and the bar sit on what the engine really records (one monitor, even size)
                p.border(Some((area, window)));
                p.bar(Some((area, kind)));
                self.run = Some(Running { kind, dir, area, paused: false, mic });
            }
        }
    }

    /// Every 250 ms (the bar's clock): the delayed start counts down; a recorder that ended on its own is delivered.
    pub fn tick(&mut self, p: &mut impl RecPort, now: Instant) {
        if let Some((kind, pk, left, at)) = self.counting
            && now >= at {
                let step = 1000.min(left);
                let left = left - step;
                if left > 0 {
                    p.toast_message(&format!("Recording in {}…", left.div_ceil(1000)));
                    self.counting = Some((kind, pk, left, at + Duration::from_millis(1000.min(left) as u64)));
                } else {
                    self.counting = None;
                    p.close_toast();
                    self.begin(p, kind, pk);
                }
            }
        if self.run.is_some() && p.elapsed() == -2 { self.stop(p); }
    }

    pub fn set_paused(&mut self, p: &mut impl RecPort, on: bool) { if let Some(r) = &mut self.run { r.paused = on; p.pause(on); } }
    pub fn set_mic(&mut self, p: &mut impl RecPort, on: bool) { if let Some(r) = &mut self.run { r.mic = on; p.mic(on); } }

    fn close(&mut self, p: &mut impl RecPort) -> Option<(Running, i32)> {
        let r = self.run.take()?;
        p.bar(None);
        p.border(None);
        let frames = p.stop();
        Some((r, frames))
    }

    pub fn discard(&mut self, p: &mut impl RecPort) {
        let Some((r, _)) = self.close(p) else { return };
        p.discard();
        p.delete_dir(&r.dir);
    }

    fn direct_job(p: &impl RecPort, r: &Running) -> ExportJob {
        let gif = r.kind == Kind::Gif;
        let out = rec::output_dir(p.setting("AutoSave", false), p.setting("Copy", true), &p.save_folder(), &p.clips_folder()).join(p.now_name(gif));
        // no editor: a GIF stays as recorded (zooms are yours to add); a video gets the wand's zooms and the frame
        ExportJob { dir: r.dir.clone(), out, gif, fps: 15, max_width: 960, segs: vec![], zooms: if gif { vec![] } else { p.video_zooms(&r.dir) }, look: pounce_core::vedit::Look::framed(!gif) }
    }

    /// Stop, then the GIF window (with "Open editor") or a background export and delivery.
    pub fn stop(&mut self, p: &mut impl RecPort) {
        let Some((r, frames)) = self.close(p) else { return };
        if frames < 0 { p.toast(ToastSpec::text(STOP_FAILED, 6000)); return; } // the take may still hold a playable file: keep it
        if frames == 0 { p.delete_dir(&r.dir); p.toast(ToastSpec::text(TOO_SHORT, 2500)); return; }
        if p.setting("OpenEditor", true) {
            let opened = if r.kind == Kind::Gif { p.open_gif_window(&r.dir, (r.area.w() as u32, r.area.h() as u32)) } else { p.open_video_window(&r.dir) };
            if opened { return; }
            p.toast(ToastSpec::text("Couldn't open the editor; saved the recording as is.", 4000));
        }
        let job = Self::direct_job(p, &r);
        p.export(job, r.kind);
    }

    /// Exit: stop, export and deliver before returning, so no take is left unfinished. Never opens an editor.
    pub fn stop_for_exit(&mut self, p: &mut impl RecPort) {
        let Some((r, frames)) = self.close(p) else { return };
        if frames < 0 { return; } // keep the take
        if frames == 0 { p.delete_dir(&r.dir); return; }
        let job = Self::direct_job(p, &r);
        let ok = p.export_now(&job);
        Self::deliver(p, if ok { Some(job.out.as_path()) } else { None }, r.kind, &r.dir);
    }

    /// A background export finished.
    pub fn on_exported(p: &mut impl RecPort, file: Option<&Path>, kind: Kind, dir: &Path) { Self::deliver(p, file, kind, dir); }

    /// The file goes on the clipboard (pastes as an attachment in Teams and Outlook) and/or stays saved.
    fn deliver(p: &mut impl RecPort, file: Option<&Path>, kind: Kind, dir: &Path) {
        let Some(file) = file else { p.toast(ToastSpec::text(STOP_FAILED, 6000)); return }; // the take stays for another try
        let copied = p.setting("Copy", true) && p.copy_file(file);
        let saved = rec::is_saved(file, &p.save_folder());
        let folder = p.save_folder().file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let text = rec::delivery_toast(kind == Kind::Gif, copied, saved, &folder);
        p.toast(ToastSpec { text, ms: 3500, thumb: None, action: saved.then(|| ToastAction::Reveal(file.to_path_buf())) });
        p.delete_dir(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_never_asks_the_recorder() {
        let (mut s, mut p) = (Session::default(), Fake { elapsed: 5000, ..Default::default() });
        assert_eq!(s.elapsed(&p), 0);
        s.toggle(&mut p, Kind::Gif, 0); // picking, then starting: the engine may be inside its start
        s.on_picked(&mut p, Some((RectI { l: 0, t: 0, r: 64, b: 64 }, 0)), Instant::now());
        assert_eq!(s.elapsed(&p), 0);
        assert_eq!(p.asked.get(), 0, "never while idle or starting");
        s.on_started(&mut p, Ok(RectI { l: 0, t: 0, r: 64, b: 64 }));
        assert_eq!(s.elapsed(&p), 5000);
    }

    #[derive(Default)]
    struct Fake {
        picks: u32, starts: Vec<(RectI, isize, bool)>, borders: Vec<Option<(RectI, isize)>>, bars: Vec<Option<(RectI, Kind)>>,
        paused: Vec<bool>, frames: i32, elapsed: i64, asked: std::cell::Cell<u32>, deleted: Vec<PathBuf>, toasts: Vec<String>, closed: u32,
        settings: Vec<(String, bool)>, gif_window: bool, gif_windows: u32, video_window: bool, video_windows: u32, exports: Vec<ExportJob>, export_ok: bool, copied: Vec<PathBuf>, discards: u32,
    }

    impl RecPort for Fake {
        fn pick(&mut self) { self.picks += 1; }
        fn start(&mut self, rect: RectI, window: isize, mic: bool, _: &Path) { self.starts.push((rect, window, mic)); }
        fn border(&mut self, b: Option<(RectI, isize)>) { self.borders.push(b); }
        fn bar(&mut self, b: Option<(RectI, Kind)>) { self.bars.push(b); }
        fn pause(&mut self, on: bool) { self.paused.push(on); }
        fn mic(&mut self, _: bool) {}
        fn elapsed(&self) -> i64 { self.asked.set(self.asked.get() + 1); self.elapsed }
        fn stop(&mut self) -> i32 { self.frames }
        fn discard(&mut self) { self.discards += 1; }
        fn delete_dir(&mut self, d: &Path) { self.deleted.push(d.into()); }
        fn new_take_dir(&mut self) -> PathBuf { PathBuf::from(r"C:\L\takes\t1") }
        fn toast(&mut self, s: ToastSpec) { self.toasts.push(s.text); }
        fn toast_message(&mut self, t: &str) { self.toasts.push(t.into()); }
        fn close_toast(&mut self) { self.closed += 1; }
        fn setting(&self, k: &str, d: bool) -> bool { self.settings.iter().find(|s| s.0 == k).map_or(d, |s| s.1) }
        fn save_folder(&self) -> PathBuf { PathBuf::from(r"C:\P\Pounce") }
        fn clips_folder(&self) -> PathBuf { PathBuf::from(r"C:\L\clips") }
        fn now_name(&self, gif: bool) -> String { format!("Pounce x.{}", if gif { "gif" } else { "mp4" }) }
        fn open_gif_window(&mut self, _: &Path, _: (u32, u32)) -> bool { self.gif_windows += 1; self.gif_window }
        fn open_video_window(&mut self, _: &Path) -> bool { self.video_windows += 1; self.video_window }
        fn video_zooms(&self, _: &Path) -> Vec<pounce_core::wand::Zoom> { vec![pounce_core::wand::Zoom { start: 1, end: 2, scale: 1.8, auto: true }] }
        fn export(&mut self, job: ExportJob, _: Kind) { self.exports.push(job); }
        fn export_now(&mut self, job: &ExportJob) -> bool { self.exports.push(job.clone()); self.export_ok }
        fn copy_file(&mut self, f: &Path) -> bool { self.copied.push(f.into()); true }
    }

    const AREA: RectI = RectI { l: 0, t: 0, r: 640, b: 360 };

    fn running(kind: Kind) -> (Session, Fake) {
        let (mut s, mut f) = (Session::default(), Fake { frames: 30, export_ok: true, gif_window: true, video_window: true, ..Default::default() });
        s.toggle(&mut f, kind, 0);
        s.on_picked(&mut f, Some((AREA, 0)), Instant::now());
        s.on_started(&mut f, Ok(AREA));
        (s, f)
    }

    #[test]
    fn toggle_rules() {
        let (mut s, mut f) = running(Kind::Gif);
        assert_eq!(s.recording(), Some(Kind::Gif));
        assert_eq!(f.starts, [(AREA, 0, false)], "a GIF never takes the mic");
        s.toggle(&mut f, Kind::Video, 0);
        assert_eq!((s.recording(), f.picks), (Some(Kind::Gif), 1), "the other kind is ignored");
        s.toggle(&mut f, Kind::Gif, 0);
        assert_eq!(s.recording(), None, "the same kind stops");
        let (mut s, mut f) = running(Kind::Video);
        assert!(f.starts[0].2, "video records the mic by default");
        s.stop_or_start(&mut f, Kind::Gif, 0);
        assert_eq!(s.recording(), None, "the tray and the paw stop whatever is running");
        let (mut s, mut f) = (Session::default(), Fake::default());
        s.toggle(&mut f, Kind::Gif, 0);
        s.on_picked(&mut f, None, Instant::now());
        assert!(f.starts.is_empty(), "a cancelled pick does nothing");
    }

    #[test]
    fn delayed_start_counts_down() {
        let (mut s, mut f) = (Session::default(), Fake::default());
        let t0 = Instant::now();
        s.toggle(&mut f, Kind::Gif, 3000);
        s.on_picked(&mut f, Some((AREA, 0)), t0);
        s.toggle(&mut f, Kind::Gif, 0);
        assert_eq!(f.picks, 1, "ignored while counting down");
        for i in 1..=3 { s.tick(&mut f, t0 + Duration::from_millis(i * 1000)); }
        assert_eq!(f.toasts, ["Recording in 3…", "Recording in 2…", "Recording in 1…"]);
        assert_eq!((f.closed, f.starts.len()), (1, 1));
    }

    #[test]
    fn start_failure_toasts() {
        let (mut s, mut f) = (Session::default(), Fake::default());
        s.toggle(&mut f, Kind::Video, 0);
        s.on_picked(&mut f, Some((AREA, 0)), Instant::now());
        s.on_started(&mut f, Err("no encoder".into()));
        assert_eq!((f.toasts.clone(), s.recording()), (vec![START_FAILED.to_string()], None));
        assert!(f.bars.is_empty() && f.borders.is_empty());
        assert_eq!(f.deleted, [PathBuf::from(r"C:\L\takes\t1")], "nothing was recorded: its folder goes");
    }

    #[test]
    fn ended_on_its_own_is_delivered() {
        let (mut s, mut f) = running(Kind::Video);
        f.settings.push(("OpenEditor".into(), false)); // the direct export path
        f.elapsed = 4000;
        s.tick(&mut f, Instant::now());
        assert!(s.recording().is_some());
        f.elapsed = -2;
        s.tick(&mut f, Instant::now());
        assert_eq!((s.recording(), f.exports.len()), (None, 1));
        assert_eq!(f.bars.last(), Some(&None), "the bar is gone");
    }

    #[test]
    fn zero_frames_too_short() {
        let (mut s, mut f) = running(Kind::Gif);
        f.frames = 0;
        s.stop(&mut f);
        assert_eq!((f.toasts.clone(), f.deleted.len(), f.gif_windows), (vec![TOO_SHORT.to_string()], 1, 0));
    }

    #[test]
    fn failed_stop_keeps_take() {
        let (mut s, mut f) = running(Kind::Gif);
        f.frames = -1;
        s.stop(&mut f);
        assert_eq!((f.toasts.clone(), f.deleted.len()), (vec![STOP_FAILED.to_string()], 0));
    }

    #[test]
    fn direct_export_settings() {
        let (mut s, mut f) = running(Kind::Gif);
        f.settings.push(("OpenEditor".into(), false));
        s.stop(&mut f);
        let j = &f.exports[0];
        assert!(j.gif && j.zooms.is_empty() && j.look.background == 0 && j.fps == 15 && j.max_width == 960);
        assert_eq!(j.out, PathBuf::from(r"C:\L\clips\Pounce x.gif"), "Copy on, AutoSave off: clips");
        let (mut s, mut f) = running(Kind::Video);
        f.settings.push(("AutoSave".into(), true));
        f.settings.push(("OpenEditor".into(), false));
        s.stop(&mut f);
        let j = &f.exports[0];
        assert!(!j.gif && j.zooms.len() == 1 && j.look.background == 2);
        assert_eq!(j.out, PathBuf::from(r"C:\P\Pounce\Pounce x.mp4"));
    }

    #[test]
    fn video_opens_the_editor_with_open_editor() {
        let (mut s, mut f) = running(Kind::Video);
        s.stop(&mut f);
        assert_eq!((f.video_windows, f.gif_windows, f.exports.len()), (1, 0, 0));
        assert!(f.deleted.is_empty(), "the editor owns the take now");
        let (mut s, mut f) = running(Kind::Video);
        f.video_window = false;
        s.stop(&mut f);
        assert_eq!(f.toasts, ["Couldn't open the editor; saved the recording as is."]);
        assert_eq!(f.exports.len(), 1, "then exported as is");
    }

    #[test]
    fn gif_opens_its_window_with_open_editor() {
        let (mut s, mut f) = running(Kind::Gif);
        s.stop(&mut f);
        assert_eq!((f.gif_windows, f.exports.len()), (1, 0));
        let (mut s, mut f) = running(Kind::Gif);
        f.gif_window = false;
        s.stop(&mut f);
        assert_eq!(f.toasts, ["Couldn't open the editor; saved the recording as is."]);
        assert_eq!(f.exports.len(), 1, "then exported as is");
    }

    #[test]
    fn delivery_toasts() {
        let mut f = Fake::default();
        Session::on_exported(&mut f, Some(Path::new(r"C:\P\Pounce\a.gif")), Kind::Gif, Path::new(r"C:\t"));
        Session::on_exported(&mut f, Some(Path::new(r"C:\L\clips\a.mp4")), Kind::Video, Path::new(r"C:\t"));
        Session::on_exported(&mut f, None, Kind::Gif, Path::new(r"C:\t"));
        assert_eq!(f.toasts, ["GIF copied and saved", "Video copied", STOP_FAILED]);
        assert_eq!(f.deleted.len(), 2, "a failed export keeps the take");
    }

    #[test]
    fn stop_for_exit_never_opens_editor() {
        let (mut s, mut f) = running(Kind::Gif);
        s.stop_for_exit(&mut f);
        assert_eq!((f.gif_windows, f.exports.len(), f.toasts.clone()), (0, 1, vec!["GIF copied".to_string()]));
    }

    #[test]
    fn discard_deletes() {
        let (mut s, mut f) = running(Kind::Video);
        s.discard(&mut f);
        assert_eq!((s.recording(), f.discards, f.deleted.len(), f.exports.len()), (None, 1, 1, 0));
    }

    #[test]
    fn pause_toggles() {
        let (mut s, mut f) = running(Kind::Gif);
        s.set_paused(&mut f, true);
        assert!(s.paused());
        assert_eq!(f.paused, [true]);
    }
}
