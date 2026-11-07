//! Preferences (Prefs.cs): the three shortcut rows (Change, listen, clash notes), what happens after every capture,
//! and capture behaviour. Saves as you click. Sizes in points; the window is 560 wide, its height from the rows.
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Event, FontId, Key, Rect, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use pounce_core::hotkey::{self, Action, Hotkey};
use pounce_core::settings::Settings;
use std::path::PathBuf;

/// What Preferences needs from the app (a fake in tests).
pub trait PrefsPort {
    /// Let go of every global shortcut (while a row listens for keys).
    fn suspend(&mut self);
    /// Register every shortcut again; which ones registered.
    /// None: no answer in time (the shell thread is busy); nothing is known to be taken.
    fn rebind_all(&mut self) -> Option<[bool; 3]>;
    /// Ask for a folder / a program; the answer comes back through `folder_picked` / `app_picked`.
    fn pick_folder(&mut self, current: PathBuf);
    fn pick_app(&mut self);
    fn app_name(&self, app: &str) -> String;
    /// After every click: re-apply the panel visibility and capture exclusion, the tray tooltip.
    fn changed(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefsOut { Close }

#[derive(Default)]
pub struct PrefsState { pub listening: Option<Action>, pub notes: [Option<String>; 3], pub default_folder: PathBuf, app_name: Option<(String, String)> }

fn ix(a: Action) -> usize { Action::all().iter().position(|x| *x == a).unwrap() }

fn detail(a: Action) -> &'static str {
    match a { Action::Screenshot => "Capture a region, window or screen", Action::RecordGif => "Record an area as a GIF", Action::RecordVideo => "Record an area as a video with sound" }
}

struct Row { label: &'static str, key: &'static str, default: bool }

const AFTER: [Row; 5] = [
    Row { label: "Copy to clipboard", key: "Copy", default: true },
    Row { label: "Open in Pounce editor", key: "OpenEditor", default: true },
    Row { label: "Save to folder", key: "AutoSave", default: false },
    Row { label: "Open in another app", key: "External", default: false },
    Row { label: "Send to printer", key: "Print", default: false },
];
const CAPTURE: [Row; 4] = [
    Row { label: "Hide Pounce from screenshots", key: "HideUi", default: true },
    Row { label: "3-second delay on the paw", key: "Delay", default: false },
    Row { label: "Show the capture panel", key: "Panel", default: true },
    Row { label: "Box behind the tucked paw", key: "PawBox", default: true },
];

impl PrefsState {
    pub fn new(default_folder: PathBuf) -> PrefsState { PrefsState { default_folder, ..Default::default() } }

    fn row_h(&self, a: Action) -> f32 { if self.notes[ix(a)].is_some() { 72.0 } else { 52.0 } }

    /// The window's client height in points.
    pub fn height(&self) -> f32 {
        12.0 + 36.0 + Action::all().iter().map(|&a| self.row_h(a) + 6.0).sum::<f32>() + 2.0 * 36.0 + (AFTER.len() + CAPTURE.len()) as f32 * 58.0 + 8.0 + 36.0 + 16.0
    }

    pub fn start_listening(&mut self, a: Action, port: &mut impl PrefsPort) {
        if self.listening.is_none() { port.suspend(); }
        self.listening = Some(a);
        self.notes[ix(a)] = None;
    }

    /// Stop listening and register every shortcut again.
    pub fn stop_listening(&mut self, port: &mut impl PrefsPort) -> Option<[bool; 3]> { self.listening = None; port.rebind_all() }

    /// A key while listening: Esc stops; a bare modifier or a key with no modifier keeps listening; a combo Pounce uses
    /// elsewhere is refused; one another app owns is reverted; otherwise saved (with its clash warning, if any).
    pub fn listen_key(&mut self, k: Option<Hotkey>, esc: bool, s: &mut Settings, port: &mut impl PrefsPort) {
        let Some(a) = self.listening else { return };
        if esc { self.stop_listening(port); return; }
        let Some(k) = k else { return };
        if let Some(other) = Action::all().into_iter().find(|&x| x != a && hotkey::get(s, x) == k) {
            self.stop_listening(port);
            self.notes[ix(a)] = Some(format!("Pounce already uses this for {}. Pick another?", other.label()));
            return;
        }
        let old = hotkey::get(s, a);
        s.set_str(a.setting_key(), &k.to_string());
        // no answer in time (the shell thread is busy) is not "another app": keep it
        if self.stop_listening(port).is_some_and(|ok| !ok[ix(a)]) {
            s.set_str(a.setting_key(), &old.to_string());
            port.rebind_all();
            self.notes[ix(a)] = Some("Another app already uses this. Pick another?".into());
        } else {
            self.notes[ix(a)] = k.clash_warning().map(|w| format!("{w} Pick another?"));
        }
        port.changed();
    }

    /// Picking a folder means you want saving on.
    pub fn folder_picked(&mut self, p: Option<PathBuf>, s: &mut Settings) {
        if let Some(p) = p { s.set_str("SaveFolder", &p.to_string_lossy()); s.set_bool("AutoSave", true); }
    }

    pub fn app_picked(&mut self, p: Option<PathBuf>, s: &mut Settings) {
        if let Some(p) = p { s.set_str("ExternalApp", &p.to_string_lossy()); s.set_bool("External", true); }
    }
}

/// egui's key as a Windows virtual-key code (what the hotkeys store).
pub fn vk(k: Key) -> u16 {
    use Key::*;
    let name = k.name();
    if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() { return name.as_bytes()[0].to_ascii_uppercase() as u16; } // A-Z, 0-9
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) && (1..=24).contains(&n) { return 0x6F + n; }
    match k {
        Space => 0x20, Enter => 0x0D, Tab => 0x09, Backspace => 0x08, Delete => 0x2E, Insert => 0x2D, Home => 0x24, End => 0x23,
        PageUp => 0x21, PageDown => 0x22, ArrowLeft => 0x25, ArrowUp => 0x26, ArrowRight => 0x27, ArrowDown => 0x28,
        Minus => 0xBD, Plus | Equals => 0xBB, Comma => 0xBC, Period => 0xBE, Semicolon => 0xBA, Slash => 0xBF, Backtick => 0xC0,
        OpenBracket => 0xDB, Backslash => 0xDC, CloseBracket => 0xDD, Quote => 0xDE,
        _ => 0,
    }
}

fn text_w(ui: &Ui, s: &str, px: f32) -> f32 { ui.painter().layout_no_wrap(s.to_string(), FontId::proportional(px), Color32::WHITE).size().x }

fn small_button(ui: &mut Ui, pa: &egui::Painter, r: Rect, label: &str) -> bool {
    let resp = ui.interact(r, ui.scope_id().with(("btn", label, r.top() as i32)), Sense::click());
    let l = label.to_string();
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, l.clone()));
    if resp.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    pa.rect(r, CornerRadius::same(6), theme::button_fill(false, resp.hovered(), resp.is_pointer_button_down_on()), Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    pa.text(r.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(12.0), theme::INK);
    resp.clicked()
}

fn clip(pa: &egui::Painter, r: Rect, text: &str, px: f32, color: Color32) {
    pa.with_clip_rect(r).text(pos2(r.left(), r.center().y), egui::Align2::LEFT_CENTER, text, FontId::proportional(px), color);
}

/// Draws Preferences into the whole `ui`.
pub fn prefs_ui(ui: &mut Ui, st: &mut PrefsState, s: &mut Settings, port: &mut impl PrefsPort) -> Option<PrefsOut> {
    let full = ui.max_rect();
    let pa = ui.painter().clone();
    pa.rect_filled(full, CornerRadius::ZERO, theme::CANVAS);
    let (pad, w) = (20.0, full.width());
    let mut y = full.top() + 12.0;
    let mut out = None;
    let head = theme::bold_font(ui, 11.0);
    let section = |pa: &egui::Painter, y: &mut f32, t: &str| { pa.text(pos2(full.left() + pad, *y + 22.0), egui::Align2::LEFT_CENTER, t, head.clone(), theme::ASH); *y += 36.0; };

    // keys first: while a row listens, every key belongs to it
    if st.listening.is_some() {
        // by the physical key: Ctrl+Shift+1 arrives as '!'
        let keys: Vec<(Key, egui::Modifiers)> = ui.input(|i| i.events.iter().filter_map(|e| match e { Event::Key { key, physical_key, pressed: true, modifiers, .. } => Some((physical_key.unwrap_or(*key), *modifiers)) , _ => None }).collect());
        for (key, m) in keys {
            let k = Hotkey::from_key_event(vk(key), m.ctrl, m.shift, m.alt);
            st.listen_key(k, key == Key::Escape, s, port);
        }
    } else if ui.input(|i| i.key_pressed(Key::Escape)) { out = Some(PrefsOut::Close); }

    section(&pa, &mut y, "SHORTCUTS");
    for a in Action::all() {
        let card = Rect::from_min_size(pos2(full.left() + pad, y), vec2(w - 2.0 * pad, st.row_h(a)));
        let top = Rect::from_min_size(card.min, vec2(card.width(), 52.0));
        let listen = st.listening == Some(a);
        pa.rect(card, CornerRadius::same(8), theme::SURFACE, Stroke::new(1.0, if listen { theme::BLUE } else { theme::HAIRLINE }), egui::StrokeKind::Inside);
        let label = if listen { "Cancel" } else { "Change" };
        let bw = text_w(ui, label, 12.0) + 20.0;
        let btn = Rect::from_min_size(pos2(card.right() - 14.0 - bw, top.center().y - 13.0), vec2(bw, 26.0));
        let clicked = small_button(ui, &pa, btn, label);
        let (right, cy) = (btn.left() - 12.0, top.center().y);
        let left = if listen {
            let ask = "Press new shortcut…";
            let aw = text_w(ui, ask, 12.0) + 24.0;
            let pill = Rect::from_min_size(pos2(right - aw, cy - 13.0), vec2(aw, 26.0));
            pa.rect(pill, CornerRadius::same(13), theme::CARD, Stroke::new(1.0, theme::BLUE), egui::StrokeKind::Inside);
            pa.text(pill.center(), egui::Align2::CENTER_CENTER, ask, FontId::proportional(12.0), theme::BLUE);
            pill.left()
        } else {
            let caps = hotkey::get(s, a).caps();
            let total: f32 = caps.iter().map(|c| theme::keycap_width(ui, c)).sum::<f32>() + (caps.len() as f32 - 1.0) * 4.0;
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(right - total, cy - 10.0), pos2(right, cy + 10.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
            child.spacing_mut().item_spacing.x = 4.0;
            for c in &caps { theme::keycap(&mut child, c); }
            right - total
        };
        let tw = Rect::from_min_max(pos2(card.left() + 14.0, card.top()), pos2(left - 12.0, card.top() + 52.0));
        clip(&pa, Rect::from_min_size(pos2(tw.left(), card.top() + 6.0), vec2(tw.width(), 22.0)), a.label(), 13.5, theme::INK);
        clip(&pa, Rect::from_min_size(pos2(tw.left(), card.top() + 26.0), vec2(tw.width(), 20.0)), detail(a), 11.5, theme::MUTE);
        if let Some(n) = &st.notes[ix(a)] {
            let r = Rect::from_min_size(pos2(card.left() + 14.0, card.top() + 48.0), vec2(card.width() - 28.0, 20.0));
            ui.put(r, egui::Label::new(egui::RichText::new(n).font(FontId::proportional(11.5)).color(theme::YELLOW)).truncate());
        }
        if clicked { if listen { st.stop_listening(port); } else { st.start_listening(a, port); } port.changed(); }
        y += st.row_h(a) + 6.0;
    }

    let folder = s.get_str("SaveFolder", &st.default_folder.to_string_lossy());
    let ext = s.get_str("ExternalApp", "mspaint.exe");
    if st.app_name.as_ref().is_none_or(|(p, _)| *p != ext) { st.app_name = Some((ext.clone(), port.app_name(&ext))); }
    let app = st.app_name.as_ref().unwrap().1.clone();
    let print_ask = s.get_bool("PrintAsk", true);
    for (name, rows) in [("AFTER EVERY CAPTURE", &AFTER[..]), ("CAPTURE", &CAPTURE[..])] {
        section(&pa, &mut y, name);
        for r in rows {
            let card = Rect::from_min_size(pos2(full.left() + pad, y), vec2(w - 2.0 * pad, 52.0));
            let on = s.get_bool(r.key, r.default);
            let (detail, action): (String, Option<&str>) = match r.key {
                "Copy" => ("Paste anywhere right away".into(), None),
                "OpenEditor" => ("Annotate, redact, then copy or save".into(), None),
                "AutoSave" => (folder.clone(), Some("Change…")),
                "External" => (app.clone(), Some("Choose…")),
                "Print" => ((if print_ask { "Asks which printer each time" } else { "Prints straight to your default printer" }).into(), Some(if print_ask { "Don't ask" } else { "Ask each time" })),
                "HideUi" => ("The panel and pop-ups stay out of captures and screen shares".into(), None),
                "Delay" => ("Time to open a menu before it captures".into(), None),
                "PawBox" => ("Off: just the red button in the corner".into(), None),
                _ => ("The paw in the bottom-right corner".into(), None),
            };
            let sw = Rect::from_min_size(pos2(card.right() - 52.0, card.center().y - 10.0), vec2(36.0, 20.0));
            let aw = action.map_or(0.0, |t| text_w(ui, t, 12.0) + 20.0);
            let ar = Rect::from_min_size(pos2(sw.left() - 12.0 - aw, card.center().y - 13.0), vec2(aw, 26.0));
            // the row and the switch both toggle; the action button sits on top, so it wins
            let row = ui.interact(card, ui.scope_id().with(("row", r.key)), Sense::click());
            row.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, true, on, r.label));
            if row.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
            pa.rect(card, CornerRadius::same(8), if row.is_pointer_button_down_on() { Color32::from_white_alpha(20) } else if row.hovered() { Color32::from_white_alpha(10) } else { theme::SURFACE }, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
            let text_r = action.map_or(card.right() - 60.0, |_| ar.left() - 6.0);
            clip(&pa, Rect::from_min_max(pos2(card.left() + 14.0, card.top() + 6.0), pos2(text_r, card.top() + 28.0)), r.label, 13.5, theme::INK);
            clip(&pa, Rect::from_min_max(pos2(card.left() + 14.0, card.top() + 26.0), pos2(text_r, card.top() + 46.0)), &detail, 11.5, theme::MUTE);
            let acted = action.is_some_and(|t| small_button(ui, &pa, ar, t));
            theme::draw_switch(ui, &pa, sw, r.key, on);
            if acted {
                match r.key {
                    "AutoSave" => port.pick_folder(PathBuf::from(&folder)),
                    "External" => port.pick_app(),
                    _ => s.set_bool("PrintAsk", !print_ask),
                }
                port.changed();
            } else if row.clicked() { s.set_bool(r.key, !on); port.changed(); }
            y += 58.0;
        }
    }

    // footer
    y += 8.0;
    let foot = concat!("Pounce ", env!("CARGO_PKG_VERSION"), " · Changes save as you click");
    ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(full.left() + pad, y + 8.0), vec2(300.0, 20.0))).layout(egui::Layout::left_to_right(egui::Align::Center)))
        .label(egui::RichText::new(foot).font(FontId::proportional(11.5)).color(theme::ASH));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(full.right() - pad - 84.0, y + 2.0), pos2(full.right() - pad, y + 34.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if theme::pill_button(&mut child, "Done", true).clicked() { out = Some(PrefsOut::Close); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[derive(Default)]
    struct Fake { suspends: u32, rebinds: u32, taken: Option<Action>, folders: u32, apps: u32, changed: u32, busy: bool }

    impl PrefsPort for Fake {
        fn suspend(&mut self) { self.suspends += 1; }
        fn rebind_all(&mut self) -> Option<[bool; 3]> { self.rebinds += 1; (!self.busy).then(|| Action::all().map(|a| Some(a) != self.taken)) }
        fn pick_folder(&mut self, _: PathBuf) { self.folders += 1; }
        fn pick_app(&mut self) { self.apps += 1; }
        fn app_name(&self, _: &str) -> String { "Paint".into() }
        fn changed(&mut self) { self.changed += 1; }
    }

    fn settings() -> Settings {
        let p = std::env::temp_dir().join(format!("pounce-prefs-{}-{:?}.txt", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_file(&p);
        Settings::load(p)
    }
    fn hk(s: &str) -> Option<Hotkey> { Hotkey::parse(s) }

    #[test]
    fn listening_rules() {
        let (mut st, mut s, mut p) = (PrefsState::default(), settings(), Fake::default());
        st.start_listening(Action::RecordGif, &mut p);
        st.start_listening(Action::RecordGif, &mut p);
        assert_eq!(p.suspends, 1, "the first listen suspends");
        st.listen_key(None, false, &mut s, &mut p);
        assert_eq!(st.listening, Some(Action::RecordGif), "a bare modifier keeps listening");
        st.listen_key(None, true, &mut s, &mut p);
        assert!(st.listening.is_none() && p.rebinds == 1 && hotkey::get(&s, Action::RecordGif) == Action::RecordGif.default_hotkey(), "Esc: nothing changes");

        st.start_listening(Action::RecordGif, &mut p);
        st.listen_key(hk("Ctrl+Shift+S"), false, &mut s, &mut p);
        assert_eq!(st.notes[1].as_deref(), Some("Pounce already uses this for Screenshot. Pick another?"));
        assert!(st.listening.is_none());

        p.taken = Some(Action::RecordGif);
        st.start_listening(Action::RecordGif, &mut p);
        assert!(st.notes[1].is_none(), "listening clears the note");
        st.listen_key(hk("Ctrl+Alt+K"), false, &mut s, &mut p);
        assert_eq!(st.notes[1].as_deref(), Some("Another app already uses this. Pick another?"));
        assert_eq!(hotkey::get(&s, Action::RecordGif), Action::RecordGif.default_hotkey(), "reverted");

        p.taken = None;
        st.start_listening(Action::RecordGif, &mut p);
        st.listen_key(hk("Ctrl+Shift+R"), false, &mut s, &mut p);
        assert_eq!(hotkey::get(&s, Action::RecordGif), hk("Ctrl+Shift+R").unwrap(), "saved");
        assert_eq!(st.notes[1].as_deref(), Some("Browsers use this to reload. Pick another?"), "with its clash warning");
        p.busy = true;
        st.start_listening(Action::RecordVideo, &mut p);
        st.listen_key(hk("Ctrl+Alt+V"), false, &mut s, &mut p);
        assert_eq!(hotkey::get(&s, Action::RecordVideo), hk("Ctrl+Alt+V").unwrap(), "no answer in time: kept, not reverted");
        assert!(st.notes[2].is_none());
        let before = st.height();
        st.notes[1] = None;
        assert_eq!(before - st.height(), 20.0, "a note grows the card from 52 to 72");
    }

    #[test]
    fn pickers_turn_their_rows_on() {
        let (mut st, mut s) = (PrefsState::default(), settings());
        st.folder_picked(Some(PathBuf::from(r"D:\Shots")), &mut s);
        assert!(s.get_str("SaveFolder", "") == r"D:\Shots" && s.get_bool("AutoSave", false));
        st.folder_picked(None, &mut s);
        assert_eq!(s.get_str("SaveFolder", ""), r"D:\Shots", "cancel changes nothing");
        st.app_picked(Some(PathBuf::from(r"C:\x\tool.exe")), &mut s);
        assert!(s.get_bool("External", false) && s.get_str("ExternalApp", "") == r"C:\x\tool.exe");
    }

    #[test]
    fn shifted_keys_bind_by_their_physical_key() {
        let mut h = harness();
        h.get_all_by_label("Change").nth(1).unwrap().click(); // Record GIF
        h.run();
        let m = egui::Modifiers { ctrl: true, shift: true, ..Default::default() };
        h.event(Event::Key { key: Key::Exclamationmark, physical_key: Some(Key::Num1), pressed: true, repeat: false, modifiers: m });
        h.run();
        assert_eq!(hotkey::get(&h.state().s, Action::RecordGif), Hotkey::parse("Ctrl+Shift+1").unwrap(), "Ctrl+Shift+1 arrives as '!'");
    }

    #[test]
    fn keys_map_to_virtual_keys() {
        assert_eq!([vk(Key::A), vk(Key::Num7), vk(Key::F12), vk(Key::Space), vk(Key::Minus)], [0x41, 0x37, 0x7B, 0x20, 0xBD]);
    }

    struct S { st: PrefsState, s: Settings, p: Fake, out: Option<PrefsOut> }

    fn harness() -> Harness<'static, S> {
        Harness::builder().with_size(vec2(560.0, 876.0)).build_ui_state(|ui, x: &mut S| {
            let S { st, s, p, out } = x;
            if let Some(o) = prefs_ui(ui, st, s, p) { *out = Some(o); }
        }, S { st: PrefsState::new(PathBuf::from(r"C:\P\Pounce")), s: settings(), p: Fake::default(), out: None })
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_prefs() { crate::testutil::shot(&mut harness(), "preferences"); }

    #[test]
    fn hover_sweep_paints() {
        let mut h = harness();
        crate::testutil::hover_sweep(&mut h, (560.0, 876.0));
    }

    #[test]
    fn the_tucked_paw_can_lose_its_box() {
        let mut h = harness();
        h.get_by_label("Box behind the tucked paw").click();
        h.run();
        assert!(!h.state().s.get_bool("PawBox", true), "off: just the red button (user 2026-11-05)");
    }

    #[test]
    fn rows_and_buttons() {
        let mut h = harness();
        assert_eq!(PrefsState::default().height(), 876.0);
        h.get_by_label("Copy to clipboard").click();
        h.run();
        assert!(!h.state().s.get_bool("Copy", true), "the row toggles");
        h.get_by_label("Change…").click();
        h.run();
        assert!(h.state().p.folders == 1 && !h.state().s.get_bool("AutoSave", false), "the action button wins over the row");
        h.get_by_label("Don't ask").click();
        h.run();
        assert!(!h.state().s.get_bool("PrintAsk", true));
        h.get_by_label("Ask each time");
        h.get_all_by_label("Change").next().unwrap().click();
        h.run();
        assert_eq!(h.state().st.listening, Some(Action::Screenshot));
        h.get_by_label("Cancel");
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().st.listening.is_none() && h.state().out.is_none(), "Esc while listening only stops listening");
        h.key_press(Key::Escape);
        h.run();
        assert_eq!(h.state().out, Some(PrefsOut::Close));
    }

    #[test]
    fn the_footer_names_the_version() {
        let h = harness();
        h.get_by_label(concat!("Pounce ", env!("CARGO_PKG_VERSION"), " · Changes save as you click")); // bug reports can say which build
    }
}
