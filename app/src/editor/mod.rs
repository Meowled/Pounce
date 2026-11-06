//! The screenshot editor (Editor.cs). Edits are baked into the pixels; one undo stack of full snapshots.
pub mod ui;
pub mod window;
pub mod pin;

use crate::platform::windows::{bake, ocr};
use eframe::egui::Color32;
use pounce_core::annot::{Annot, SWATCHES};
use pounce_core::edit::{self, Bgra, History};
use pounce_core::redact;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { Arrow, Box, Highlight, Text, Step, Pixelate, CutOut, Crop }

/// (tool, label, key, tip) in toolbar order.
pub const TOOLS: [(Tool, &str, char, &str); 8] = [
    (Tool::Arrow, "Arrow", 'A', "Drag to draw an arrow"),
    (Tool::Box, "Box", 'R', "Drag to outline an area"),
    (Tool::Highlight, "Highlight", 'H', "Drag to highlight"),
    (Tool::Text, "Text", 'T', "Click to type a callout, Enter to place it"),
    (Tool::Step, "Step", 'N', "Click to drop numbered steps 1, 2, 3…"),
    (Tool::Pixelate, "Pixelate", 'P', "Drag to pixelate. For sensitive data use Redact"),
    (Tool::CutOut, "Cut Out", 'X', "Drag across a strip to remove it and close the gap"),
    (Tool::Crop, "Crop", 'C', "Drag to crop"),
];

pub const GREEN: Color32 = crate::theme::GREEN;
pub const YELLOW: Color32 = crate::theme::YELLOW;
pub const BLUE: Color32 = crate::theme::BLUE;
pub const RED: Color32 = crate::theme::RED;

/// What the editor needs from outside, so tests use fakes (no real clipboard or disk).
pub trait Env {
    fn copy_image(&mut self, img: &Bgra) -> bool;
    fn copy_text(&mut self, s: &str) -> bool;
    /// Saves a PNG to the captures folder; the file name, or the error text.
    fn save(&mut self, img: &Bgra) -> Result<String, String>;
    /// The `Copy` setting: every edit lands on the clipboard.
    fn auto_copy(&self) -> bool;
    fn folder(&self) -> String;
    fn redact_file(&self) -> PathBuf;
}

/// How the editor opened: copying once it shows (Editor.cs `copied`), or not copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened { CopyWhenShown, Ready }

pub struct Typing { pub at: (f32, f32), pub text: String, pub focused: bool }

enum Job { Redact(Vec<&'static str>), Text }
type JobResult = (Job, Result<Vec<Vec<ocr::Word>>, ocr::OcrError>);

pub struct Editor {
    pub img: Bgra,
    hist: History,
    pub tool: Tool,
    pub color: [u8; 3],
    pub step: u32,
    pub note: String,
    pub note_color: Color32,
    /// A drag in image pixels: (start, current).
    pub drag: Option<((f32, f32), (f32, f32))>,
    pub typing: Option<Typing>,
    pub copy_when_shown: bool,
    /// Bumped on every change of the picture (the view cache rebuilds when it moves).
    pub version: u64,
    pub redact_menu: bool,
    /// The annotation unit of the last frame (S / view scale), for text placed outside a click.
    pub last_u: f32,
    job: Option<Receiver<JobResult>>,
}

#[derive(Debug, PartialEq)]
pub enum Out { Close, Pin(Bgra) }

impl Editor {
    pub fn new(img: Bgra, opened: Opened) -> Editor {
        let (note, c) = match opened {
            Opened::CopyWhenShown => ("Copying…", BLUE),
            Opened::Ready => ("Ready · Ctrl+C to copy", BLUE),
        };
        Editor { img, hist: History::default(), tool: Tool::Arrow, color: SWATCHES[0], step: 1, note: note.into(), note_color: c,
            drag: None, typing: None, copy_when_shown: opened == Opened::CopyWhenShown, version: 0, redact_menu: false, last_u: 1.0, job: None }
    }

    pub fn title(&self) -> String { format!("Pounce · {} × {}", self.img.w, self.img.h) }

    pub fn note(&mut self, text: impl Into<String>, c: Color32) { self.note = text.into(); self.note_color = c; }

    /// Called once the window is on screen (copies then when asked to).
    pub fn shown(&mut self, env: &mut impl Env) { if std::mem::take(&mut self.copy_when_shown) { self.copy(env); } }

    pub fn copy(&mut self, env: &mut impl Env) {
        if env.copy_image(&self.img) { self.note("Copied to clipboard", GREEN) } else { self.note("Clipboard busy, press Ctrl+C", YELLOW) }
    }

    // Every edit lands on the clipboard immediately, so there is never a "did it copy?" moment.
    fn changed(&mut self, env: &mut impl Env) {
        self.version += 1;
        if env.auto_copy() { self.copy(env) } else { self.note("Edited · Ctrl+C to copy", BLUE) }
    }

    /// Runs `op` on a copy of the picture; nothing happens when it returns None.
    pub fn apply(&mut self, env: &mut impl Env, op: impl FnOnce(&Bgra) -> Option<Bgra>) -> bool {
        let Some(after) = op(&self.img) else { return false };
        let before = std::mem::replace(&mut self.img, after);
        self.hist.push(before, self.step);
        self.changed(env);
        true
    }

    fn annotate(&mut self, env: &mut impl Env, a: Annot) -> bool {
        if !a.accepts() { return false; }
        let mut b = self.img.clone();
        if let Err(e) = bake::bake(&mut b, &a) { self.note(format!("Couldn't draw: {e}"), RED); return false; }
        self.apply(env, |_| Some(b))
    }

    /// Black bars over what Smart Redact found, as one undo step. Never says "Redacted" unless every bar is in.
    pub fn redact_bars(&mut self, env: &mut impl Env, bars: &[Annot], found: String) {
        let mut b = self.img.clone();
        for a in bars { if let Err(e) = bake::bake(&mut b, a) { self.note(format!("Couldn't redact: {e}"), RED); return; } }
        self.apply(env, |_| Some(b));
        self.note(format!("Redacted {found} and copied"), GREEN);
    }

    pub fn undo(&mut self, env: &mut impl Env) {
        if let Some((img, step)) = self.hist.undo(self.img.clone(), self.step) { self.img = img; self.step = step; self.changed(env); }
    }

    pub fn redo(&mut self, env: &mut impl Env) {
        if let Some((img, step)) = self.hist.redo(self.img.clone(), self.step) { self.img = img; self.step = step; self.changed(env); }
    }

    pub fn use_tool(&mut self, env: &mut impl Env, t: Tool) { self.end_text(env, true); self.tool = t; }

    /// A press on the canvas at image point `p` with the annotation unit `u`.
    pub fn press(&mut self, env: &mut impl Env, p: (f32, f32), u: f32) {
        if self.typing.is_some() { self.end_text(env, true); return; } // a click elsewhere places the text
        match self.tool {
            Tool::Step => {
                let n = self.step;
                if self.annotate(env, Annot::Step { c: p, n, color: self.color, u }) { self.step = n + 1; }
            }
            Tool::Text => {
                self.typing = Some(Typing { at: p, text: String::new(), focused: false });
                self.note("Type, Enter to place, Esc to cancel", BLUE);
            }
            _ => self.drag = Some((p, p)),
        }
    }

    pub fn drag_to(&mut self, q: (f32, f32)) { if let Some((p, _)) = self.drag { self.drag = Some((p, q)); } }

    /// The release that ends a drag.
    pub fn release(&mut self, env: &mut impl Env, u: f32) {
        let Some((p, q)) = self.drag.take() else { return };
        let r = [p.0.min(q.0), p.1.min(q.1), (p.0 - q.0).abs(), (p.1 - q.1).abs()];
        let big = r[2].round() > 2.0 && r[3].round() > 2.0;
        let c = self.color;
        match self.tool {
            Tool::Arrow => { self.annotate(env, Annot::Arrow { from: p, to: q, color: c, u }); }
            Tool::Box => { self.annotate(env, Annot::Box { r, color: c, u }); }
            Tool::Highlight => { self.annotate(env, Annot::Highlight { r, color: c }); }
            Tool::Pixelate if big => {
                let block = ((12.0 * u) as u32).max(8);
                self.apply(env, |img| { let mut b = img.clone(); edit::pixelate(&mut b, r[0].round() as i32, r[1].round() as i32, r[2].round() as i32, r[3].round() as i32, block); Some(b) });
            }
            Tool::Crop if big => { self.apply(env, |img| edit::crop(img, r[0].round() as i32, r[1].round() as i32, r[2].round() as i32, r[3].round() as i32)); }
            Tool::CutOut => { self.apply(env, |img| edit::cut_out(img, p, q)); }
            _ => {}
        }
    }

    /// Enter / losing focus / a click elsewhere / a tool switch place the text (`keep`); Esc cancels. Blank is dropped.
    pub fn end_text(&mut self, env: &mut impl Env, keep: bool) {
        let Some(t) = self.typing.take() else { return };
        let text = t.text.trim().to_string();
        if keep && !text.is_empty() {
            let u = self.last_u;
            self.annotate(env, Annot::Callout { at: t.at, text, color: self.color, u });
        }
    }

    pub fn save(&mut self, env: &mut impl Env) {
        match env.save(&self.img) { Ok(name) => self.note(format!("Saved {name}"), GREEN), Err(e) => self.note(format!("Save failed: {e}"), RED) }
    }

    fn start(&mut self, job: Job) {
        let (tx, rx) = channel();
        let img = self.img.clone();
        std::thread::spawn(move || { let r = ocr::read(&img); let _ = tx.send((job, r)); });
        self.job = Some(rx);
    }

    pub fn smart_redact(&mut self, env: &mut impl Env) {
        if self.busy() { self.note("Still reading text, try again in a moment", YELLOW); return; }
        let on = redact::load_enabled(&env.redact_file());
        let kinds: Vec<&'static str> = redact::kinds().iter().filter(|k| on.iter().any(|n| n == k.name)).map(|k| k.name).collect();
        if kinds.is_empty() { self.note("Nothing selected to redact. Tick something in the Redact menu", YELLOW); return; }
        self.note(format!("Scanning for {}…", kinds.iter().map(|k| k.to_lowercase()).collect::<Vec<_>>().join(", ")), BLUE);
        self.start(Job::Redact(kinds));
    }

    pub fn copy_text(&mut self) {
        if self.busy() { self.note("Still reading text, try again in a moment", YELLOW); return; } // one OCR job at a time
        self.note("Reading text…", BLUE);
        self.start(Job::Text);
    }

    /// Picks up a finished OCR job (call every frame). True when one finished.
    pub fn poll(&mut self, env: &mut impl Env) -> bool {
        let Some(rx) = &self.job else { return false };
        let Ok((job, result)) = rx.try_recv() else { return false };
        self.job = None;
        let lines = match result {
            Ok(l) => l,
            Err(ocr::OcrError::Unavailable) => { self.note("Windows OCR unavailable (no OCR language installed, or image too large)", YELLOW); return true; }
            Err(ocr::OcrError::Failed(m)) => { self.note(format!("OCR failed: {m}"), RED); return true; }
        };
        match job {
            Job::Text => {
                let text = lines.iter().map(|l| l.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\r\n");
                if text.trim().is_empty() { self.note("No text found", YELLOW) }
                else if env.copy_text(&text) { let n = lines.len(); self.note(format!("Copied {n} line{} of text (replaces the image on the clipboard)", if n == 1 { "" } else { "s" }), GREEN) }
                else { self.note("Clipboard busy, try again", YELLOW) }
            }
            Job::Redact(names) => {
                let kinds: Vec<&redact::Kind> = redact::kinds().iter().filter(|k| names.contains(&k.name)).collect();
                let mut bars = Vec::new();
                let mut counts: Vec<(&'static str, usize)> = Vec::new();
                for line in &lines {
                    let words: Vec<&str> = line.iter().map(|w| w.text.as_str()).collect();
                    for h in redact::find(&words, &kinds) {
                        let ws = &line[h.first..=h.last];
                        let (l, t) = (ws.iter().map(|w| w.rect[0]).fold(f32::MAX, f32::min), ws.iter().map(|w| w.rect[1]).fold(f32::MAX, f32::min));
                        let (r, b) = (ws.iter().map(|w| w.rect[0] + w.rect[2]).fold(f32::MIN, f32::max), ws.iter().map(|w| w.rect[1] + w.rect[3]).fold(f32::MIN, f32::max));
                        bars.push(Annot::RedactBar { r: [l - 3.0, t - 3.0, r - l + 6.0, b - t + 6.0] });
                        match counts.iter_mut().find(|c| c.0 == h.kind) { Some(c) => c.1 += 1, None => counts.push((h.kind, 1)) }
                    }
                }
                if bars.is_empty() { self.note("Nothing found to redact", GREEN); return true; }
                // solid bars, not blur: pixelated text can sometimes be reconstructed; one undo step for all of them
                let found = counts.iter().map(|(k, n)| format!("{n} {}", k.to_lowercase())).collect::<Vec<_>>().join(", ");
                self.redact_bars(env, &bars, found);
            }
        }
        true
    }

    pub fn busy(&self) -> bool { self.job.is_some() }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[derive(Default)]
    pub struct Fake { pub copied: u32, pub texts: Vec<String>, pub clip_ok: bool, pub auto: bool, pub saved: u32, pub redact: PathBuf }

    impl Env for Fake {
        fn copy_image(&mut self, _: &Bgra) -> bool { self.copied += 1; self.clip_ok }
        fn copy_text(&mut self, s: &str) -> bool { self.texts.push(s.into()); self.clip_ok }
        fn save(&mut self, _: &Bgra) -> Result<String, String> { self.saved += 1; Ok("Pounce 2026-11-04 09.05.07.042.png".into()) }
        fn auto_copy(&self) -> bool { self.auto }
        fn folder(&self) -> String { r"C:\Pictures\Pounce".into() }
        fn redact_file(&self) -> PathBuf { self.redact.clone() }
    }

    pub fn fake(name: &str) -> Fake {
        let dir = std::env::temp_dir().join(format!("pounce-app-test-editor-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        Fake { clip_ok: true, auto: true, redact: dir.join("redact.txt"), ..Default::default() }
    }

    pub fn white(w: u32, h: u32) -> Bgra { Bgra { px: vec![255; (w * h * 4) as usize], w, h } }

    #[test]
    fn initial_notes() {
        assert_eq!(Editor::new(white(4, 4), Opened::CopyWhenShown).note, "Copying…");
        assert_eq!(Editor::new(white(4, 4), Opened::Ready).note, "Ready · Ctrl+C to copy");
        let (mut e, mut f) = (Editor::new(white(4, 4), Opened::CopyWhenShown), fake("shown"));
        e.shown(&mut f);
        e.shown(&mut f);
        assert_eq!((f.copied, e.note.as_str()), (1, "Copied to clipboard"));
    }

    #[test]
    fn edit_auto_copies() {
        let (mut e, mut f) = (Editor::new(white(200, 120), Opened::Ready), fake("auto"));
        e.tool = Tool::Box;
        e.press(&mut f, (10.0, 10.0), 1.0);
        e.drag_to((80.0, 60.0));
        e.release(&mut f, 1.0);
        assert_eq!((f.copied, e.note.as_str(), e.version), (1, "Copied to clipboard", 1));
        f.auto = false;
        e.press(&mut f, (100.0, 10.0), 1.0);
        e.drag_to((160.0, 60.0));
        e.release(&mut f, 1.0);
        assert_eq!((f.copied, e.note.as_str()), (1, "Edited · Ctrl+C to copy"));
        f.clip_ok = false;
        e.copy(&mut f);
        assert_eq!(e.note, "Clipboard busy, press Ctrl+C");
    }

    #[test]
    fn step_counter_restored_by_undo() {
        let (mut e, mut f) = (Editor::new(white(200, 120), Opened::Ready), fake("step"));
        e.tool = Tool::Step;
        e.press(&mut f, (40.0, 40.0), 1.0);
        e.press(&mut f, (90.0, 40.0), 1.0);
        assert_eq!(e.step, 3);
        e.undo(&mut f);
        assert_eq!(e.step, 2);
        e.redo(&mut f);
        assert_eq!(e.step, 3);
        e.undo(&mut f);
        e.undo(&mut f);
        assert_eq!((e.step, e.img.clone()), (1, white(200, 120)));
    }

    #[test]
    fn crop_refused_when_tiny_and_applied_when_big() {
        let (mut e, mut f) = (Editor::new(white(200, 120), Opened::Ready), fake("crop"));
        e.tool = Tool::Crop;
        e.press(&mut f, (10.0, 10.0), 1.0);
        e.drag_to((11.0, 80.0));
        e.release(&mut f, 1.0);
        assert_eq!((e.img.w, e.version), (200, 0));
        e.press(&mut f, (10.0, 10.0), 1.0);
        e.drag_to((110.0, 60.0));
        e.release(&mut f, 1.0);
        assert_eq!((e.img.w, e.img.h, e.title()), (100, 50, "Pounce · 100 × 50".to_string()));
    }

    #[test]
    fn callout_lifecycle() {
        let (mut e, mut f) = (Editor::new(white(400, 120), Opened::Ready), fake("callout"));
        e.tool = Tool::Text;
        e.press(&mut f, (10.0, 10.0), 1.0);
        assert_eq!(e.note, "Type, Enter to place, Esc to cancel");
        e.typing.as_mut().unwrap().text = "Hello".into();
        e.end_text(&mut f, true);
        assert_eq!(e.version, 1, "Enter places it");
        e.press(&mut f, (10.0, 60.0), 1.0);
        e.typing.as_mut().unwrap().text = "Nope".into();
        e.end_text(&mut f, false);
        assert_eq!(e.version, 1, "Esc cancels");
        e.press(&mut f, (10.0, 60.0), 1.0);
        e.typing.as_mut().unwrap().text = "   ".into();
        e.end_text(&mut f, true);
        assert_eq!(e.version, 1, "blank is dropped");
        e.press(&mut f, (10.0, 60.0), 1.0);
        e.typing.as_mut().unwrap().text = "Switch".into();
        e.use_tool(&mut f, Tool::Box);
        assert_eq!((e.version, e.tool), (2, Tool::Box), "a tool switch places it");
        e.tool = Tool::Text;
        e.press(&mut f, (10.0, 90.0), 1.0);
        e.typing.as_mut().unwrap().text = "Click away".into();
        e.press(&mut f, (300.0, 90.0), 1.0);
        assert!(e.typing.is_none() && e.version == 3, "a click elsewhere places it and starts nothing new");
    }

    #[test]
    fn smart_redact_nothing_ticked() {
        let (mut e, mut f) = (Editor::new(white(10, 10), Opened::Ready), fake("redact"));
        redact::save_enabled(&f.redact, &[]);
        e.smart_redact(&mut f);
        assert_eq!(e.note, "Nothing selected to redact. Tick something in the Redact menu");
        assert!(!e.busy());
    }

    #[test]
    fn smart_redact_finds_and_bars() {
        let (mut e, mut f) = (Editor::new(white(900, 120), Opened::Ready), fake("redact2"));
        bake::bake(&mut e.img, &Annot::Callout { at: (10.0, 20.0), text: "Contact jane.doe@example.com today".into(), color: SWATCHES[4], u: 1.0 }).unwrap();
        redact::save_enabled(&f.redact, &["Emails".into()]);
        e.smart_redact(&mut f);
        assert_eq!(e.note, "Scanning for emails…");
        let t = std::time::Instant::now();
        while !e.poll(&mut f) { assert!(t.elapsed().as_secs() < 20, "OCR took too long"); std::thread::sleep(std::time::Duration::from_millis(20)); }
        if e.note.starts_with("Windows OCR unavailable") { return; }
        assert_eq!(e.note, "Redacted 1 emails and copied");
        assert_eq!(e.version, 1);
    }

    fn empty() -> Bgra { Bgra { px: vec![], w: 0, h: 0 } } // WIC refuses a 0x0 picture: every bake fails

    #[test]
    fn a_failed_draw_says_so() {
        let (mut e, mut f) = (Editor::new(empty(), Opened::Ready), fake("drawfail"));
        e.tool = Tool::Box;
        e.press(&mut f, (1.0, 1.0), 1.0);
        e.drag_to((50.0, 50.0));
        e.release(&mut f, 1.0);
        assert!(e.note.starts_with("Couldn't draw: ") && e.note_color == RED, "{}", e.note);
        assert_eq!(e.version, 0);
    }

    #[test]
    fn a_failed_redact_never_claims_success() {
        let (mut e, mut f) = (Editor::new(empty(), Opened::Ready), fake("redactfail"));
        e.redact_bars(&mut f, &[Annot::RedactBar { r: [0.0, 0.0, 20.0, 10.0] }], "1 emails".into());
        assert!(e.note.starts_with("Couldn't redact: ") && e.note_color == RED, "{}", e.note);
        assert_eq!(e.version, 0);
    }

    #[test]
    fn a_second_ocr_job_waits_for_the_first() {
        let (mut e, mut f) = (Editor::new(white(300, 60), Opened::Ready), fake("ocrbusy"));
        redact::save_enabled(&f.redact, &["Emails".into()]);
        e.copy_text();
        e.smart_redact(&mut f);
        assert_eq!(e.note, "Still reading text, try again in a moment");
        let t = std::time::Instant::now();
        while !e.poll(&mut f) { assert!(t.elapsed().as_secs() < 20); std::thread::sleep(std::time::Duration::from_millis(20)); }
        assert!(e.note == "No text found" || e.note.starts_with("Windows OCR unavailable"), "the first job (Copy Text) finished: {}", e.note);
    }

    #[test]
    fn save_note() {
        let (mut e, mut f) = (Editor::new(white(4, 4), Opened::Ready), fake("save"));
        e.save(&mut f);
        assert_eq!(e.note, "Saved Pounce 2026-11-04 09.05.07.042.png");
    }
}
