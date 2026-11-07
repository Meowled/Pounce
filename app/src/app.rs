//! What Pounce does with each shortcut, tray click, menu pick and paw click (Program.cs TrayApp), separate from
//! the windows that show it so it can be tested with a fake `Port`.
use crate::image::Image;
use crate::menu::MenuPick;
use crate::panel::{Mode, PanelAction};
use crate::shell::{KeyState, ShellCommand, ShellEvent, SnipResult};
use crate::toast::{ToastAction, ToastSpec};
use pounce_core::hotkey::{Action, Hotkey};
use std::time::{Duration, Instant};


/// The hint a freshly installed copy shows above the paw: a title, then a second line.
pub const INSTALLED_HINT: &str = "Pounce is installed\nClick here or the paw below for Preferences";

/// A recording request for the session (record::session).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordReq {
    /// Hotkeys and the paw: start, or stop the same kind (the delay counts down after the pick).
    Toggle(crate::record::session::Kind, u32),
    /// The tray: stop whatever is running, else start (the pick waits this many ms for the menu to fade).
    StopOrStart(crate::record::session::Kind, u32),
    Stop,
}

/// Everything the logic reaches out to.
pub trait Port {
    fn send(&mut self, c: ShellCommand);
    fn copy_text(&mut self, s: &str) -> bool;
    /// `capture_safe`: keep it out of screenshots (the countdown stays up during the capture).
    fn toast(&mut self, spec: ToastSpec);
    fn toast_message(&mut self, text: &str);
    fn close_toast(&mut self);
    /// Copy / save / other app / print, then the summary toast (off the UI thread).
    fn after_capture(&mut self, img: Image);
    fn open_captures_folder(&mut self);
    fn set_panel(&mut self, on: bool);
    fn panel_on(&self) -> bool;
    fn delay(&self) -> bool;
    fn quit(&mut self);
    fn key_state(&self, a: Action) -> KeyState;
    fn hotkey(&self, a: Action) -> Hotkey;
    /// Opens a screenshot editor; `copy_when_shown` copies once it is on screen.
    fn open_editor(&mut self, img: Image, copy_when_shown: bool);
    /// The picture on the clipboard, for "Edit copied image".
    fn clipboard_image(&mut self) -> Option<Image>;
    /// The `Copy` setting.
    fn copy_on(&self) -> bool;
    /// Explorer with the file selected.
    fn reveal(&mut self, file: &std::path::Path);
    fn open_prefs(&mut self);
    fn record(&mut self, r: RecordReq);
    fn recording(&self) -> bool;
}

/// The startup balloon (Program.cs TrayApp).
pub fn startup_balloon(shot: &str, state: KeyState) -> (String, String) {
    ("Pounce is running".into(), match state {
        KeyState::Ready => format!("Press {shot} to capture. It goes straight to your clipboard."),
        KeyState::Taken => format!("{shot} is already taken by another app. Click the tray icon to capture."),
        KeyState::Off => "Shortcuts are off in dev builds. Click the tray icon to capture.".to_string(),
    })
}

pub fn hex(rgb: u32) -> String { format!("#{:06X}", rgb & 0xFF_FFFF) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Go { Region, Screen }

#[derive(Default)]
pub struct Core { capture_pending: bool, countdown: Option<(u32, Instant, Go)> }

impl Core {
    /// Startup: balloon and tooltip from whether the Screenshot shortcut registered.
    pub fn startup(&mut self, port: &mut impl Port) {
        let shot = port.hotkey(Action::Screenshot).to_string();
        let state = port.key_state(Action::Screenshot);
        let (title, body) = startup_balloon(&shot, state);
        port.send(ShellCommand::Balloon { title, body });
        port.send(ShellCommand::SetTooltip(crate::shell::tooltip(&shot, state)));
    }

    /// An interactive snip after `ms`; a second one while one is pending is ignored.
    pub fn capture(&mut self, port: &mut impl Port, ms: u32) {
        if std::mem::replace(&mut self.capture_pending, true) { return; }
        port.send(ShellCommand::SnipLater(ms));
    }

    fn go(&mut self, port: &mut impl Port, g: Go) {
        match g { Go::Region => self.capture(port, 1), Go::Screen => port.send(ShellCommand::GrabScreenUnderMouse(1)) }
    }


    /// The picture you copied (from a browser, chat, Explorer...) into the editor, without copying it back.
    fn edit_copied(port: &mut impl Port) {
        match port.clipboard_image() {
            Some(img) => port.open_editor(img, false),
            None => port.toast(ToastSpec::text("No copied image to edit. Copy a picture or an image file first.", 3500)),
        }
    }

    pub fn on_event(&mut self, e: ShellEvent, port: &mut impl Port) {
        match e {
            ShellEvent::Hotkey(a) => {
                use crate::record::session::Kind;
                match a { Action::RecordGif => port.record(RecordReq::Toggle(Kind::Gif, 0)), Action::RecordVideo => port.record(RecordReq::Toggle(Kind::Video, 0)), Action::Screenshot => {} }
            }
            ShellEvent::TrayLeft => self.capture(port, 1), // after the click finishes
            ShellEvent::ShowPrefs => port.open_prefs(),
            ShellEvent::TrayRight { .. } => {} // the window layer opens the menu
            ShellEvent::Snipped(r) => {
                self.capture_pending = false;
                match r {
                    SnipResult::Image(img) => port.after_capture(img),
                    SnipResult::Color(rgb) => {
                        let h = hex(rgb);
                        let text = if port.copy_text(&h) { format!("Copied {h}") } else { "Clipboard busy".into() };
                        port.toast(ToastSpec::text(text, 2500));
                    }
                    SnipResult::Cancel => {}
                }
            }
            ShellEvent::Grabbed(img) => if let Some(img) = img { port.after_capture(img) },
            ShellEvent::Picked(_) | ShellEvent::RecordStarted(_) => {} // the recording session (task 6)
            ShellEvent::HotkeyReady(a) => {
                port.send(ShellCommand::Balloon { title: format!("{} is ready", port.hotkey(a)), body: "The other app released it.".into() });
                let shot = port.hotkey(Action::Screenshot).to_string();
                port.send(ShellCommand::SetTooltip(crate::shell::tooltip(&shot, port.key_state(Action::Screenshot))));
            }
        }
    }

    pub fn on_menu(&mut self, pick: MenuPick, port: &mut impl Port) {
        match pick {
            // menu actions wait a beat so the menu itself has faded out before the screen is grabbed
            MenuPick::CaptureRegion => self.capture(port, 250),
            MenuPick::CaptureIn3 => self.capture(port, 3000),
            MenuPick::CaptureScreen => port.send(ShellCommand::GrabScreenUnderMouse(250)),
            MenuPick::TogglePanel => { let on = !port.panel_on(); port.set_panel(on); }
            MenuPick::OpenFolder => port.open_captures_folder(),
            MenuPick::Exit => port.quit(),
            MenuPick::EditCopied => Self::edit_copied(port),
            MenuPick::RecordGif => port.record(RecordReq::StopOrStart(crate::record::session::Kind::Gif, 250)),
            MenuPick::RecordVideo => port.record(RecordReq::StopOrStart(crate::record::session::Kind::Video, 250)),
            MenuPick::StopRecording => port.record(RecordReq::Stop),
            MenuPick::Preferences => port.open_prefs(),
        }
    }

    pub fn on_panel(&mut self, a: PanelAction, port: &mut impl Port, now: Instant) {
        // while recording the paw always stops
        if port.recording() && matches!(a, PanelAction::Paw(_)) { port.record(RecordReq::Stop); return; }
        match a {
            PanelAction::Paw(Mode::Gif) | PanelAction::Paw(Mode::Video) => {
                let kind = if a == PanelAction::Paw(Mode::Gif) { crate::record::session::Kind::Gif } else { crate::record::session::Kind::Video };
                // pick first; the 3 s delay counts down between the pick and the start
                port.record(RecordReq::Toggle(kind, if port.delay() { 3000 } else { 0 }));
            }
            PanelAction::Paw(Mode::Region) | PanelAction::Paw(Mode::Screen) => {
                let g = if a == PanelAction::Paw(Mode::Screen) { Go::Screen } else { Go::Region };
                if !port.delay() { self.go(port, g); return; }
                // the countdown toast is kept out of captures, so it can stay up
                port.toast(ToastSpec::text("Capturing in 3…", 0));
                self.countdown = Some((3, now + Duration::from_secs(1), g));
            }
            PanelAction::EditCopied => Self::edit_copied(port),
            PanelAction::Preferences => port.open_prefs(),
            PanelAction::Hide => {
                port.set_panel(false);
                port.toast(ToastSpec::text("Panel hidden. Bring it back from the tray icon.", 4000));
            }
        }
    }

    /// First start of a freshly installed copy: the capture panel is on, and a hint above it says where the settings
    /// are (user 2026-11-05: "give them a little popup instruction ... the little app control panel at bottom right").
    pub fn installed_hint(&mut self, port: &mut impl Port) {
        port.set_panel(true);
        port.toast(ToastSpec { text: INSTALLED_HINT.into(), ms: 10_000, thumb: None, action: Some(ToastAction::OpenPrefs) });
    }

    pub fn on_toast_click(&mut self, a: ToastAction, port: &mut impl Port) {
        match a {
            ToastAction::OpenPrefs => port.open_prefs(),
            ToastAction::OpenEditor(img) => { let c = port.copy_on(); port.open_editor(img, c) }
            ToastAction::Reveal(file) => port.reveal(&file),
        }
    }

    /// Advances the countdown; returns when to call again.
    pub fn tick(&mut self, port: &mut impl Port, now: Instant) -> Option<Duration> {
        let (n, next, g) = self.countdown?;
        if now < next { return Some(next - now); }
        if n > 1 {
            port.toast_message(&format!("Capturing in {}…", n - 1));
            self.countdown = Some((n - 1, next + Duration::from_secs(1), g));
            return Some(Duration::from_secs(1));
        }
        self.countdown = None;
        port.close_toast();
        self.go(port, g);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::test_image;

    #[derive(Default)]
    struct Fake { sent: Vec<ShellCommand>, toasts: Vec<String>, closed: u32, copied: Vec<String>, clip_ok: bool, captured: u32, panel: bool, delay: bool, quit: bool, folder: u32, ok: bool,
        editors: Vec<bool>, clipboard: Option<Image>, copy_on: bool, records: Vec<RecordReq>, recording: bool, prefs: u32 }

    impl Port for Fake {
        fn send(&mut self, c: ShellCommand) { self.sent.push(c); }
        fn copy_text(&mut self, s: &str) -> bool { self.copied.push(s.into()); self.clip_ok }
        fn toast(&mut self, spec: ToastSpec) { self.toasts.push(spec.text); }
        fn toast_message(&mut self, text: &str) { self.toasts.push(text.into()); }
        fn close_toast(&mut self) { self.closed += 1; }
        fn after_capture(&mut self, _: Image) { self.captured += 1; }
        fn open_captures_folder(&mut self) { self.folder += 1; }
        fn set_panel(&mut self, on: bool) { self.panel = on; }
        fn panel_on(&self) -> bool { self.panel }
        fn delay(&self) -> bool { self.delay }
        fn quit(&mut self) { self.quit = true; }
        fn key_state(&self, _: Action) -> KeyState { if self.ok { KeyState::Ready } else { KeyState::Taken } }
        fn hotkey(&self, a: Action) -> Hotkey { a.default_hotkey() }
        fn open_editor(&mut self, _: Image, copy_when_shown: bool) { self.editors.push(copy_when_shown); }
        fn clipboard_image(&mut self) -> Option<Image> { self.clipboard.take() }
        fn copy_on(&self) -> bool { self.copy_on }
        fn reveal(&mut self, _: &std::path::Path) {}
        fn open_prefs(&mut self) { self.prefs += 1; }
        fn record(&mut self, r: RecordReq) { self.records.push(r); }
        fn recording(&self) -> bool { self.recording }
    }

    fn fake() -> Fake { Fake { clip_ok: true, panel: true, ok: true, copy_on: true, ..Default::default() } }

    #[test]
    fn capture_reentry_ignored() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_menu(MenuPick::CaptureRegion, &mut p);
        c.on_event(ShellEvent::TrayLeft, &mut p);
        assert_eq!(p.sent, [ShellCommand::SnipLater(250)]);
        c.on_event(ShellEvent::Snipped(SnipResult::Cancel), &mut p);
        c.on_event(ShellEvent::TrayLeft, &mut p);
        assert_eq!(p.sent, [ShellCommand::SnipLater(250), ShellCommand::SnipLater(1)]);
    }

    #[test]
    fn color_copies_hex() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_event(ShellEvent::Snipped(SnipResult::Color(0x12AB34)), &mut p);
        assert_eq!((p.copied.clone(), p.toasts.clone()), (vec!["#12AB34".to_string()], vec!["Copied #12AB34".to_string()]));
        p.clip_ok = false;
        c.on_event(ShellEvent::Snipped(SnipResult::Color(0x00000A)), &mut p);
        assert_eq!(p.toasts.last().unwrap(), "Clipboard busy");
        assert_eq!(p.copied.last().unwrap(), "#00000A");
    }

    #[test]
    fn images_go_to_after_capture() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_event(ShellEvent::Snipped(SnipResult::Image(test_image(2, 2))), &mut p);
        c.on_event(ShellEvent::Grabbed(Some(test_image(2, 2))), &mut p);
        c.on_event(ShellEvent::Grabbed(None), &mut p);
        assert_eq!(p.captured, 2);
    }

    #[test]
    fn startup_balloon_texts() {
        assert_eq!(startup_balloon("Ctrl+Shift+S", KeyState::Ready), ("Pounce is running".into(), "Press Ctrl+Shift+S to capture. It goes straight to your clipboard.".into()));
        assert_eq!(startup_balloon("Ctrl+Shift+S", KeyState::Taken).1, "Ctrl+Shift+S is already taken by another app. Click the tray icon to capture.");
        assert_eq!(startup_balloon("Ctrl+Shift+S", KeyState::Off).1, "Shortcuts are off in dev builds. Click the tray icon to capture.", "no other app is blamed");
        let (mut c, mut p) = (Core::default(), fake());
        p.ok = false;
        c.startup(&mut p);
        assert_eq!(p.sent[1], ShellCommand::SetTooltip("Pounce · Ctrl+Shift+S taken, click to capture".into()));
    }

    #[test]
    fn preferences_open_from_tray_and_paw() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_menu(MenuPick::Preferences, &mut p);
        c.on_panel(PanelAction::Preferences, &mut p, Instant::now());
        assert_eq!(p.prefs, 2);
        assert!(p.toasts.is_empty());
    }

    #[test]
    fn paw_stops_a_recording_in_every_mode() {
        let (mut c, mut p) = (Core::default(), fake());
        p.recording = true;
        for m in [Mode::Region, Mode::Screen, Mode::Gif, Mode::Video] { c.on_panel(PanelAction::Paw(m), &mut p, Instant::now()); }
        assert_eq!(p.records, [RecordReq::Stop; 4]);
        assert!(p.sent.is_empty(), "no snip, no grab");
    }

    #[test]
    fn recording_routes() {
        use crate::record::session::Kind;
        let (mut c, mut p) = (Core::default(), fake());
        c.on_event(ShellEvent::Hotkey(Action::RecordGif), &mut p);
        c.on_event(ShellEvent::Hotkey(Action::RecordVideo), &mut p);
        c.on_menu(MenuPick::RecordGif, &mut p);
        c.on_menu(MenuPick::StopRecording, &mut p);
        c.on_panel(PanelAction::Paw(Mode::Video), &mut p, Instant::now());
        p.delay = true;
        c.on_panel(PanelAction::Paw(Mode::Gif), &mut p, Instant::now());
        p.recording = true;
        c.on_panel(PanelAction::Paw(Mode::Region), &mut p, Instant::now());
        assert_eq!(p.records, [RecordReq::Toggle(Kind::Gif, 0), RecordReq::Toggle(Kind::Video, 0), RecordReq::StopOrStart(Kind::Gif, 250),
            RecordReq::Stop, RecordReq::Toggle(Kind::Video, 0), RecordReq::Toggle(Kind::Gif, 3000), RecordReq::Stop],
            "hotkeys toggle; the tray waits 250 ms then stops or starts; the paw takes the 3 s delay; while recording the paw stops");
        assert!(p.sent.is_empty(), "no snip while the paw stops a recording");
    }

    #[test]
    fn edit_copied_without_image_toasts() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_menu(MenuPick::EditCopied, &mut p);
        c.on_panel(PanelAction::EditCopied, &mut p, Instant::now());
        assert_eq!(p.toasts, ["No copied image to edit. Copy a picture or an image file first."; 2]);
        assert!(p.editors.is_empty());
        p.clipboard = Some(test_image(3, 3));
        c.on_menu(MenuPick::EditCopied, &mut p);
        assert_eq!(p.editors, [false], "opens without copying (it came from the clipboard)");
    }

    #[test]
    fn a_fresh_install_points_at_the_panel() {
        let (mut c, mut p) = (Core::default(), fake());
        p.panel = false; // hidden while it ran from the download
        c.installed_hint(&mut p);
        assert!(p.panel, "the capture panel is on");
        assert_eq!(p.toasts, [INSTALLED_HINT]);
        c.on_toast_click(ToastAction::OpenPrefs, &mut p);
        assert_eq!(p.prefs, 1, "the hint opens Preferences");
    }

    #[test]
    fn opening_it_again_shows_preferences() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_event(ShellEvent::ShowPrefs, &mut p);
        assert_eq!(p.prefs, 1, "a second launch is never silent");
    }

    #[test]
    fn toast_click_opens_editor() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_toast_click(ToastAction::OpenEditor(test_image(2, 2)), &mut p);
        p.copy_on = false;
        c.on_toast_click(ToastAction::OpenEditor(test_image(2, 2)), &mut p);
        assert_eq!(p.editors, [true, false], "copy-on-show follows the Copy setting");
    }

    #[test]
    fn menu_routes() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_menu(MenuPick::CaptureScreen, &mut p);
        c.on_menu(MenuPick::TogglePanel, &mut p);
        c.on_menu(MenuPick::OpenFolder, &mut p);
        c.on_menu(MenuPick::Exit, &mut p);
        assert_eq!(p.sent, [ShellCommand::GrabScreenUnderMouse(250)]);
        assert!(!p.panel && p.folder == 1 && p.quit);
        let mut c = Core::default();
        c.on_menu(MenuPick::CaptureIn3, &mut p);
        assert_eq!(p.sent.last(), Some(&ShellCommand::SnipLater(3000)));
    }

    #[test]
    fn paw_countdown() {
        let (mut c, mut p) = (Core::default(), fake());
        p.delay = true;
        let t0 = Instant::now();
        c.on_panel(PanelAction::Paw(Mode::Screen), &mut p, t0);
        assert_eq!(p.toasts, ["Capturing in 3…"]);
        assert_eq!(c.tick(&mut p, t0 + Duration::from_millis(500)), Some(Duration::from_millis(500)));
        c.tick(&mut p, t0 + Duration::from_secs(1));
        c.tick(&mut p, t0 + Duration::from_secs(2));
        assert_eq!(p.toasts, ["Capturing in 3…", "Capturing in 2…", "Capturing in 1…"]);
        assert!(p.sent.is_empty());
        assert_eq!(c.tick(&mut p, t0 + Duration::from_secs(3)), None);
        assert_eq!((p.closed, p.sent.clone()), (1, vec![ShellCommand::GrabScreenUnderMouse(1)]));
    }

    #[test]
    fn paw_without_delay_and_hide() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_panel(PanelAction::Paw(Mode::Region), &mut p, Instant::now());
        assert_eq!(p.sent, [ShellCommand::SnipLater(1)]);
        c.on_panel(PanelAction::Hide, &mut p, Instant::now());
        assert!(!p.panel);
        assert_eq!(p.toasts.last().unwrap(), "Panel hidden. Bring it back from the tray icon.");
    }

    #[test]
    fn hotkey_ready_balloon() {
        let (mut c, mut p) = (Core::default(), fake());
        c.on_event(ShellEvent::HotkeyReady(Action::RecordGif), &mut p);
        assert_eq!(p.sent[0], ShellCommand::Balloon { title: "Ctrl+Shift+G is ready".into(), body: "The other app released it.".into() });
    }
}
