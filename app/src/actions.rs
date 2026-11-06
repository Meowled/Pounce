//! After every capture, in the C# app's order (Program.cs Open): clipboard (unless the editor is on: it copies after
//! fading in), save, another app, print; then the editor or a summary toast. Runs off the UI thread: the print
//! dialog has its own modal loop.
use crate::image::Image;
use pounce_core::files::Stamp;
use pounce_core::settings::Settings;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Printed { Sent, Cancelled, Failed }

/// The side effects, so the order and the notes can be tested without touching the clipboard or a printer.
pub trait Effects {
    fn copy(&mut self, img: &Image) -> bool;
    fn now(&mut self) -> Stamp;
    /// ShellExecute `app` with `"path"`; false on failure.
    fn open_with(&mut self, app: &str, path: &Path) -> bool;
    fn print(&mut self, img: &Image, ask: bool) -> Printed;
    fn log(&mut self, text: &str);
    fn app_name(&mut self, app: &str) -> String;
}

/// `Pounce yyyy-MM-dd HH.mm.ss.fff.png` in `folder` (created).
pub fn save_png(img: &Image, folder: &Path, t: &Stamp) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let path = folder.join(pounce_core::files::capture_name(t));
    std::fs::write(&path, pounce_core::png::encode_png(&img.bgra, img.width, img.height, img.stride))?;
    Ok(path)
}

/// The default save folder: Pictures\Pounce, where Pictures is the real known folder (OneDrive-redirected on many
/// PCs), as the C# app's SpecialFolder.MyPictures.
pub fn default_folder() -> PathBuf {
    let pics = crate::platform::windows::folders::pictures()
        .unwrap_or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Pictures"));
    pics.join("Pounce")
}

/// "Saved · Opened in Paint", or "Captured" when nothing was done.
pub fn summary(notes: &[String]) -> String { if notes.is_empty() { "Captured".into() } else { notes.join(" · ") } }

/// Runs the after-capture actions; returns the notes in order and the saved file, if any. The editor is not built
/// on (`OpenEditor`), it copies once it is on screen, so the copy happens here only with the editor off.
pub fn after_capture(img: &Image, s: &Settings, fx: &mut impl Effects) -> (Vec<String>, Option<PathBuf>) {
    let mut notes = Vec::new();
    // with the editor on, it copies right after it appears, so the PNG encode never delays the window
    if s.get_bool("Copy", true) && !s.get_bool("OpenEditor", true) { notes.push(if fx.copy(img) { "Copied" } else { "Clipboard busy" }.to_string()); }

    let mut saved = None;
    if s.get_bool("AutoSave", false) {
        let folder = PathBuf::from(s.get_str("SaveFolder", &default_folder().to_string_lossy()));
        let t = fx.now();
        match save_png(img, &folder, &t) {
            Ok(p) => { saved = Some(p); notes.push("Saved".into()); }
            Err(e) => { fx.log(&format!("save to {}: {e}", folder.display())); notes.push("Couldn't save".into()); }
        }
    }

    if s.get_bool("External", false) {
        let app = s.get_str("ExternalApp", "mspaint.exe");
        let name = fx.app_name(&app);
        let path = match &saved {
            Some(p) => Ok(p.clone()),
            // ponytail: temp copies are left for Windows' temp cleanup (as the C# app)
            None => { let t = fx.now(); save_png(img, &std::env::temp_dir().join("Pounce"), &t) }
        };
        let ok = match path {
            Ok(p) => fx.open_with(&app, &p),
            Err(e) => { fx.log(&format!("temp copy for {app}: {e}")); false }
        };
        if !ok { fx.log(&format!("couldn't open {app}")); }
        notes.push(if ok { format!("Opened in {name}") } else { format!("Couldn't open {name}") });
    }

    if s.get_bool("Print", false) {
        notes.push(match fx.print(img, s.get_bool("PrintAsk", true)) {
            Printed::Sent => "Sent to printer", Printed::Cancelled => "Print cancelled", Printed::Failed => "Couldn't print",
        }.into());
    }
    (notes, saved)
}

/// Where a print goes on the page, in printer device pixels: inside 1-inch margins (PrintDocument's default), at the
/// top-left of that area, 1 px = 1/96 in, never enlarged (blurry), shrunk to fit. `offset` is the printer's
/// unprintable margin (the DC's origin).
pub fn print_fit(img: (u32, u32), dpi: (f32, f32), page: (f32, f32), offset: (f32, f32)) -> (f32, f32, f32, f32) {
    let (area_w, area_h) = (page.0 - 2.0 * dpi.0, page.1 - 2.0 * dpi.1);
    let (nat_w, nat_h) = (img.0 as f32 * dpi.0 / 96.0, img.1 as f32 * dpi.1 / 96.0);
    let k = (area_w / nat_w).min(area_h / nat_h).min(1.0);
    (dpi.0 - offset.0, dpi.1 - offset.1, nat_w * k, nat_h * k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::test_image;

    struct Fake { copied: u32, opened: Vec<(String, PathBuf)>, printed: u32, logs: Vec<String>, open_ok: bool, print: Printed }

    impl Effects for Fake {
        fn copy(&mut self, _: &Image) -> bool { self.copied += 1; true }
        fn now(&mut self) -> Stamp { Stamp { y: 2026, mo: 11, d: 4, h: 9, mi: 5, s: 7, ms: 42 } }
        fn open_with(&mut self, app: &str, path: &Path) -> bool { self.opened.push((app.into(), path.into())); self.open_ok }
        fn print(&mut self, _: &Image, _: bool) -> Printed { self.printed += 1; self.print }
        fn log(&mut self, text: &str) { self.logs.push(text.into()); }
        fn app_name(&mut self, app: &str) -> String { if app.ends_with("mspaint.exe") { "Paint".into() } else { app.into() } }
    }

    fn fake() -> Fake { Fake { copied: 0, opened: vec![], printed: 0, logs: vec![], open_ok: true, print: Printed::Sent } }

    fn settings(name: &str, lines: &str) -> (Settings, PathBuf) {
        let dir = std::env::temp_dir().join(format!("pounce-app-test-actions-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let folder = dir.join("captures");
        // these tests are about the editor-off path unless they say otherwise (Settings: the last line wins)
        std::fs::write(dir.join("settings.txt"), format!("SaveFolder={}\r\nOpenEditor=False\r\n{lines}", folder.display())).unwrap();
        (Settings::load(dir.join("settings.txt")), folder)
    }

    #[test]
    fn notes_in_order() {
        let (s, folder) = settings("order", "AutoSave=True\r\nExternal=True\r\nPrint=True\r\n");
        let mut fx = fake();
        fx.open_ok = false;
        let (notes, saved) = after_capture(&test_image(4, 3), &s, &mut fx);
        assert_eq!(notes, ["Copied", "Saved", "Couldn't open Paint", "Sent to printer"]);
        let saved = saved.unwrap();
        assert_eq!(saved, folder.join("Pounce 2026-11-04 09.05.07.042.png"));
        assert_eq!(fx.opened, [("mspaint.exe".to_string(), saved.clone())], "the saved file, not a temp copy");
        assert_eq!(fx.logs.len(), 1, "a failed external app is logged");
    }

    #[test]
    fn open_editor_skips_the_copy_here() {
        let (s, _) = settings("editor", "OpenEditor=True
");
        let mut fx = fake();
        let (notes, _) = after_capture(&test_image(2, 2), &s, &mut fx);
        assert_eq!((notes, fx.copied), (Vec::<String>::new(), 0), "the editor copies once it is on screen");
    }

    #[test]
    fn nothing_on_means_copied_only() {
        let (s, _) = settings("default", "");
        let mut fx = fake();
        let (notes, saved) = after_capture(&test_image(2, 2), &s, &mut fx);
        assert_eq!((notes, saved, fx.copied), (vec!["Copied".to_string()], None, 1));
        let (s, _) = settings("nocopy", "Copy=False\r\n");
        assert_eq!(after_capture(&test_image(2, 2), &s, &mut fake()).0, Vec::<String>::new());
    }

    #[test]
    fn external_without_save_uses_a_temp_copy() {
        let (s, _) = settings("temp", "External=True\r\nCopy=False\r\n");
        let mut fx = fake();
        let (notes, _) = after_capture(&test_image(2, 2), &s, &mut fx);
        assert_eq!(notes, ["Opened in Paint"]);
        let (_, path) = &fx.opened[0];
        assert!(path.starts_with(std::env::temp_dir().join("Pounce")) && path.exists(), "{path:?}");
    }

    #[test]
    fn print_notes() {
        let (s, _) = settings("print", "Print=True\r\nCopy=False\r\n");
        let mut fx = fake();
        fx.print = Printed::Cancelled;
        assert_eq!(after_capture(&test_image(2, 2), &s, &mut fx).0, ["Print cancelled"]);
        fx.print = Printed::Failed;
        assert_eq!(after_capture(&test_image(2, 2), &s, &mut fx).0, ["Couldn't print"]);
    }

    #[test]
    fn save_creates_folder() {
        let dir = std::env::temp_dir().join("pounce-app-test-save").join("deeper");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        let t = Stamp { y: 2026, mo: 1, d: 2, h: 3, mi: 4, s: 5, ms: 6 };
        let p = save_png(&test_image(3, 2), &dir, &t).unwrap();
        assert_eq!(p, dir.join("Pounce 2026-01-02 03.04.05.006.png"));
        assert!(std::fs::read(&p).unwrap().starts_with(b"\x89PNG"));
    }

    #[test]
    fn save_failure_note() {
        let (s, folder) = settings("savefail", "AutoSave=True\r\nCopy=False\r\n");
        std::fs::write(&folder, b"a file where the folder should be").unwrap();
        let mut fx = fake();
        let (notes, saved) = after_capture(&test_image(2, 2), &s, &mut fx);
        assert_eq!((notes, saved), (vec!["Couldn't save".to_string()], None));
        assert_eq!(fx.logs.len(), 1);
    }

    #[test]
    fn summary_text() {
        assert_eq!(summary(&[]), "Captured");
        assert_eq!(summary(&["Copied".into(), "Saved".into()]), "Copied · Saved");
    }

    #[test]
    fn print_fit_math() {
        // 600 dpi letter page (5100 x 6600 device px), printer offset 0.25 in (150 px)
        let (x, y, w, h) = print_fit((960, 480), (600.0, 600.0), (5100.0, 6600.0), (150.0, 150.0));
        assert_eq!((x, y), (450.0, 450.0)); // 1 in margin, measured from the printable area's origin
        assert_eq!((w, h), (6000.0, 3000.0 ).min_fit(5100.0 - 1200.0, 6600.0 - 1200.0));
        let (_, _, w, h) = print_fit((96, 48), (600.0, 600.0), (5100.0, 6600.0), (0.0, 0.0));
        assert_eq!((w, h), (600.0, 300.0), "never enlarged past 1 px = 1/96 in");
    }

    trait MinFit { fn min_fit(self, aw: f32, ah: f32) -> (f32, f32); }
    impl MinFit for (f32, f32) {
        fn min_fit(self, aw: f32, ah: f32) -> (f32, f32) { let k = (aw / self.0).min(ah / self.1).min(1.0); (self.0 * k, self.1 * k) }
    }
}
