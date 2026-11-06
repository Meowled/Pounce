//! The capture panel (Panel.cs): a friendly bottom-right paw for people who won't learn a hotkey. Idles as a small
//! tab, opens on hover, tucks itself away when the mouse leaves, never appears in screenshots (per HideUi).
//! Sizes are in points (the C# units at 96 dpi); egui scales them for the monitor.
use crate::geom::RectI;
use crate::icons::{self, Glyph};
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Mesh, Pos2, Rect, Response, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use pounce_core::hotkey::{Action, Hotkey};
use pounce_core::settings::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Region, Screen, Gif, Video }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction { Paw(Mode), Preferences, EditCopied, Hide }

const MODES: [(Mode, &str); 4] = [(Mode::Region, "Region"), (Mode::Screen, "Screen"), (Mode::Gif, "Record a GIF"), (Mode::Video, "Record a video")];

/// The panel box's corner radius in points. main.rs cuts the window region to the same radius (scaled to physical
/// pixels) so the rounded corners are clean against the desktop.
pub const BOX_RADIUS: f32 = 14.0;

/// The three switches change with the mode: a video can take the mic; everything else can save to the folder.
pub fn toggles_for(m: Mode) -> [(&'static str, &'static str, bool); 3] {
    [("Open editor after capture", "OpenEditor", true), ("3-second delay", "Delay", false),
        if m == Mode::Video { ("Record my mic", "Mic", true) } else { ("Save to folder", "AutoSave", false) }]
}

/// Anchored 16·S from the bottom-right of the primary work area; 52x52·S collapsed, 410x222·S expanded (grows up and
/// left). Truncates like the C# (int) casts.
pub fn panel_rect(work: RectI, scale: f32, expanded: bool) -> RectI {
    let px = |v: f32| (v * scale) as i32;
    let (w, h) = if expanded { (px(410.0), px(222.0)) } else { (px(52.0), px(52.0)) };
    let (r, b) = (work.r - px(16.0), work.b - px(16.0));
    RectI { l: r - w, t: b - h, r, b }
}

/// `shown`: the part of the (always full-size) window that is visible, in points; None = all of it. `reveal`: how far
/// the panel is through opening, 0..1 (its content fades in as it is uncovered).
/// The tucked paw without its box: the circle (physical px, in the same space as `tab`) the window is cut to, a
/// little inside the red disc so its edge is all red.
pub fn paw_circle(tab: RectI, d: i32) -> RectI {
    let (l, t) = ((tab.l + tab.r - d) / 2, (tab.t + tab.b - d) / 2);
    RectI { l, t, r: l + d, b: t + d }
}

pub struct Panel { pub mode: Mode, pub expanded: bool, pressed: bool, icon: Option<egui::TextureHandle>, pub shown: Option<Rect>, pub reveal: f32 }

impl Default for Panel { fn default() -> Panel { Panel { mode: Mode::Region, expanded: false, pressed: false, icon: None, shown: None, reveal: 1.0 } } }

fn labelled(r: &Response, kind: egui::Role, text: &str) { let t = text.to_string(); r.widget_info(|| WidgetInfo::labeled(kind, true, t.clone())); }

/// A disc with a vertical gradient (top colour to bottom colour), as a triangle fan.
fn gradient_disc(p: &egui::Painter, c: Pos2, r: f32, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    let lerp = |y: f32| { let t = ((y - (c.y - r)) / (2.0 * r)).clamp(0.0, 1.0); top.lerp_to_gamma(bottom, t) };
    m.colored_vertex(c, lerp(c.y));
    let n = 64u32;
    for i in 0..n { let a = i as f32 / n as f32 * std::f32::consts::TAU; let q = pos2(c.x + r * a.cos(), c.y + r * a.sin()); m.colored_vertex(q, lerp(q.y)); }
    for i in 0..n { m.add_triangle(0, 1 + i, 1 + (i + 1) % n); }
    p.add(m);
}

/// The red paw button: soft glow, gradient disc, rim, white optically centred paw; shrinks to 0.96 while pressed.
pub fn paw_button(p: &egui::Painter, c: Pos2, mut r: f32, hover: bool, down: bool) {
    if down { r *= 0.96; }
    for i in (1..=3).rev() { p.circle_filled(c, r + i as f32 * 3.0, Color32::from_rgba_unmultiplied(255, 87, 87, if hover { 22 } else { 12 })); }
    let (top, bottom) = if hover { (Color32::from_rgb(255, 120, 120), Color32::from_rgb(200, 32, 40)) } else { (Color32::from_rgb(255, 97, 97), Color32::from_rgb(176, 24, 32)) };
    gradient_disc(p, c, r, top, bottom);
    p.circle_stroke(c, r, Stroke::new((r / 40.0).max(1.0), Color32::from_white_alpha(70)));
    icons::paint_paw(p, c, r * 1.12, Color32::WHITE);
}

impl Panel {
    pub fn paw_tip(&self, recording: bool) -> &'static str {
        if recording { return "Stop recording"; }
        match self.mode {
            Mode::Screen => "Capture the whole screen",
            Mode::Gif => "Record a GIF: drag an area or click a window",
            Mode::Video => "Record a video: drag an area or click a window",
            Mode::Region => "Pounce! Drag a region or click a window",
        }
    }

    fn hint_action(&self) -> (Action, &'static str) {
        match self.mode { Mode::Gif => (Action::RecordGif, "records a GIF"), Mode::Video => (Action::RecordVideo, "records a video"), _ => (Action::Screenshot, "captures from anywhere") }
    }

    /// Draws the panel into the whole of `ui` and handles clicks. `hotkey` gives each action's current shortcut.
    pub fn ui(&mut self, ui: &mut Ui, settings: &mut Settings, hotkey: impl Fn(Action) -> Hotkey, recording: bool) -> Option<PanelAction> {
        let full = ui.max_rect();
        let vis = self.shown.unwrap_or(full);
        let p = ui.painter().clone();
        let tab = vis.width() < 60.0;
        // the box, unless the tucked paw goes without (the window is then cut to the disc: main.rs). A square fill
        // covers the whole window region (main.rs rounds it), a rounded border follows the cut corners, and a faint
        // top sheen lifts it off the desktop: a soft card, not a hard rectangle.
        if !tab || settings.get_bool("PawBox", true) {
            let radius = CornerRadius::same(BOX_RADIUS as u8);
            p.rect_filled(vis, CornerRadius::ZERO, theme::SURFACE);
            p.rect_stroke(vis, radius, Stroke::new(1.0, theme::PANEL_EDGE), egui::StrokeKind::Inside);
            p.line_segment([pos2(vis.left() + BOX_RADIUS, vis.top() + 1.0), pos2(vis.right() - BOX_RADIUS, vis.top() + 1.0)], Stroke::new(1.0, Color32::from_white_alpha(12)));
        }
        // the tab while only the tab corner shows; otherwise the full panel at its own size, held to the bottom-right
        // corner, so uncovering or covering it never reflows it (user 2026-11-05: the layout sliding about mid-motion
        // looked buggy)
        if tab {
            let r = ui.interact(vis, ui.scope_id().with("tab"), Sense::click());
            labelled(&r, egui::Role::Button, "paw tab");
            paw_button(&p, vis.center(), 19.0, r.hovered(), false);
            if r.clicked() { self.expanded = true; } // clicking the collapsed tab opens it at once
            return None;
        }
        let full = Rect::from_min_size(full.max - vec2(410.0, 222.0), vec2(410.0, 222.0));
        let mut p = p;
        p.multiply_opacity(0.35 + 0.65 * self.reveal.clamp(0.0, 1.0)); // the content fades in as it is uncovered
        let (o, w, h) = (full.min, full.width(), full.height());
        let at = |x: f32, y: f32, ww: f32, hh: f32| Rect::from_min_size(pos2(o.x + x, o.y + y), vec2(ww, hh));
        let mut action = None;
        let mut tip: Option<&str> = None;
        let mut hit = |ui: &mut Ui, rect: Rect, name: &str, t: &'static str| -> Response {
            let r = ui.interact(rect, ui.scope_id().with(name), Sense::click());
            labelled(&r, egui::Role::Button, name);
            if r.hovered() { tip = Some(t); ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
            r
        };

        // title row
        if self.icon.is_none()
            && let Some((iw, ih, rgba)) = ico_rgba(include_bytes!("../../pounce.ico"), 32) {
                self.icon = Some(ui.ctx().load_texture("pounce-icon", egui::ColorImage::from_rgba_unmultiplied([iw, ih], &rgba), egui::TextureOptions::LINEAR));
            }
        if let Some(t) = &self.icon { p.image(t.id(), at(12.0, 9.0, 16.0, 16.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE); }
        p.text(pos2(o.x + 34.0, o.y + 17.0), egui::Align2::LEFT_CENTER, "Pounce", theme::bold_font(ui, 12.5), theme::BODY);
        let close = at(w - 34.0, 5.0, 24.0, 24.0);
        let tuck = at(w - 34.0 - 26.0, 5.0, 24.0, 24.0);
        let rt = hit(ui, tuck, "Tuck away", "Tuck away (hover the paw to bring it back)");
        let rc = hit(ui, close, "Hide the panel", "Hide the panel (turn it back on from the tray icon)");
        for (r, resp, is_close) in [(tuck, &rt, false), (close, &rc, true)] {
            let hot = resp.hovered();
            if hot || resp.is_pointer_button_down_on() { p.rect_filled(r, CornerRadius::same(6), Color32::from_white_alpha(if resp.is_pointer_button_down_on() { 34 } else { 18 })); }
            let s = Stroke::new(1.4, if hot { Color32::WHITE } else { theme::MUTE });
            let (c, k) = (r.center(), 4.5);
            if is_close { p.line_segment([c + vec2(-k, -k), c + vec2(k, k)], s); p.line_segment([c + vec2(-k, k), c + vec2(k, -k)], s); }
            else { p.line_segment([c + vec2(-k, 0.0), c + vec2(k, 0.0)], s); }
        }
        if rt.clicked() { self.expanded = false; }
        if rc.clicked() { action = Some(PanelAction::Hide); }

        let (top, footer) = (36.0, h - 32.0);
        let hair = Stroke::new(1.0, theme::HAIRLINE);
        p.hline(o.x..=o.x + w, o.y + top - 2.0, hair);
        p.hline(o.x..=o.x + w, o.y + footer, hair);
        p.vline(o.x + 60.0, o.y + top - 2.0..=o.y + footer, hair);

        // mode rail
        for (i, (m, label)) in MODES.iter().enumerate() {
            let r = at(10.0, top + 4.0 + i as f32 * 37.0, 40.0, 33.0);
            let resp = hit(ui, r, label, match m { Mode::Region => "Region", Mode::Screen => "Screen", Mode::Gif => "Record a GIF", Mode::Video => "Record a video" });
            if resp.clicked() { self.mode = *m; }
            let on = self.mode == *m;
            if on { p.rect(r, CornerRadius::same(8), Color32::from_white_alpha(26), Stroke::new(1.0, theme::HAIR_STRONG), egui::StrokeKind::Inside); }
            else if resp.is_pointer_button_down_on() { p.rect_filled(r, CornerRadius::same(8), Color32::from_white_alpha(30)); }
            else if resp.hovered() { p.rect_filled(r, CornerRadius::same(8), Color32::from_white_alpha(12)); }
            let g = match m { Mode::Screen => Glyph::Screen, Mode::Gif => Glyph::Gif, Mode::Video => Glyph::Video, Mode::Region => Glyph::Region };
            icons::paint(&p, g, Rect::from_center_size(r.center(), vec2(20.0, 20.0)), if on { Color32::WHITE } else { theme::MUTE });
        }

        // switches: the whole row toggles
        for (i, (label, key, def)) in toggles_for(self.mode).iter().enumerate() {
            let row = at(72.0, top + 8.0 + i as f32 * 38.0, 222.0, 30.0);
            let resp = hit(ui, row, label, match *key { "OpenEditor" => "Open editor after capture", "Delay" => "3-second delay", "Mic" => "Record my mic", _ => "Save to folder" });
            if resp.clicked() { let v = settings.get_bool(key, *def); settings.set_bool(key, !v); }
            let on = settings.get_bool(key, *def);
            p.text(pos2(row.left(), row.center().y), egui::Align2::LEFT_CENTER, *label, egui::FontId::proportional(12.5), if resp.hovered() { theme::INK } else { theme::BODY });
            let sw = Rect::from_min_size(pos2(row.right() - 36.0, row.top() + (row.height() - 20.0) / 2.0), vec2(36.0, 20.0));
            theme::draw_switch(ui, &p, sw, key, on);
        }

        // the paw, midway between the two divider lines
        let c = pos2(o.x + w - 58.0, o.y + (top - 2.0 + footer) / 2.0);
        let paw_rect = Rect::from_center_size(c, vec2(88.0, 88.0));
        let paw_tip = self.paw_tip(recording);
        let rp = hit(ui, paw_rect, "paw", paw_tip);
        self.pressed = rp.is_pointer_button_down_on();
        paw_button(&p, c, 44.0, rp.hovered(), self.pressed && rp.hovered());
        if rp.clicked() { self.expanded = false; action = Some(PanelAction::Paw(self.mode)); }

        // footer: Preferences always on the right; the hint only ever uses the space to its left, so a description can
        // never cover something you can click
        let font = egui::FontId::proportional(11.5);
        let measure = |s: &str| ui.painter().layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x;
        let prefs_w = measure("Preferences") + 20.0;
        let prefs = at(w - 12.0 - prefs_w, footer + (h - footer - 22.0) / 2.0, prefs_w, 22.0);
        let edit_w = measure("Edit copied") + 20.0;
        let edit = Rect::from_min_size(pos2(prefs.left() - 6.0 - edit_w, prefs.top()), vec2(edit_w, 22.0));
        let rpref = hit(ui, prefs, "Preferences", "Choose what happens after every capture");
        let redit = hit(ui, edit, "Edit copied", "Open the image you copied in the Pounce editor");
        for (r, resp, text) in [(prefs, &rpref, "Preferences"), (edit, &redit, "Edit copied")] {
            p.rect(r, CornerRadius::same(6), theme::button_fill(false, resp.hovered(), resp.is_pointer_button_down_on()), hair, egui::StrokeKind::Inside);
            p.text(r.center(), egui::Align2::CENTER_CENTER, text, font.clone(), if resp.hovered() { Color32::WHITE } else { theme::BODY });
        }
        if rpref.clicked() { action = Some(PanelAction::Preferences); }
        if redit.clicked() { action = Some(PanelAction::EditCopied); }

        let hint = Rect::from_min_max(pos2(o.x + 12.0, o.y + footer), pos2(edit.left() - 10.0, o.y + h));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(hint).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if let Some(t) = tip {
            child.add(egui::Label::new(egui::RichText::new(t).font(font.clone()).color(theme::MUTE)).truncate());
        } else {
            let (a, what) = self.hint_action();
            theme::keycap(&mut child, &hotkey(a).to_string().replace('+', " "));
            child.add_space(8.0);
            child.add(egui::Label::new(egui::RichText::new(what).font(font).color(theme::MUTE)).truncate());
        }
        action
    }
}

/// The `want`-pixel 32-bit image of an .ico (BITMAPINFOHEADER entries, bottom-up BGRA) as RGBA.
pub fn ico_rgba(ico: &[u8], want: u8) -> Option<(usize, usize, Vec<u8>)> {
    let u16le = |o: usize| u16::from_le_bytes([ico[o], ico[o + 1]]) as usize;
    let u32le = |o: usize| u32::from_le_bytes(ico[o..o + 4].try_into().unwrap()) as usize;
    let count = u16le(4);
    let entry = (0..count).map(|i| 6 + 16 * i).find(|&e| ico[e] == want)?;
    let off = u32le(entry + 12);
    if u32le(off) != 40 || u16le(off + 14) != 32 { return None; } // a BITMAPINFOHEADER with 32 bits per pixel
    let (w, h) = (want as usize, want as usize);
    let px = off + 40;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let s = px + ((h - 1 - y) * w + x) * 4;
            let d = (y * w + x) * 4;
            rgba[d..d + 4].copy_from_slice(&[ico[s + 2], ico[s + 1], ico[s], ico[s + 3]]);
        }
    }
    Some((w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn temp_settings(name: &str) -> Settings {
        let p = std::env::temp_dir().join(format!("pounce-app-test-panel-{name}"));
        let _ = std::fs::remove_dir_all(&p);
        Settings::load(p.join("settings.txt"))
    }

    struct T { panel: Panel, s: Settings, last: Option<PanelAction> }

    fn harness(name: &str) -> Harness<'static, T> {
        let panel = Panel { expanded: true, ..Default::default() };
        Harness::builder().with_size(vec2(410.0, 222.0)).build_ui_state(|ui, t: &mut T| {
            if let Some(a) = t.panel.ui(ui, &mut t.s, |a| a.default_hotkey(), false) { t.last = Some(a); }
        }, T { panel, s: temp_settings(name), last: None })
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_panel() { crate::testutil::shot(&mut harness("shot"), "panel"); }

    #[test]
    fn hover_sweep_paints() {
        let mut h = harness("sweep");
        crate::testutil::hover_sweep(&mut h, (410.0, 222.0));
        h.state_mut().panel.mode = Mode::Video; // the video mode's extra row too
        crate::testutil::hover_sweep(&mut h, (410.0, 222.0));
    }

    #[test]
    fn the_visible_part_picks_tab_or_panel() {
        let mut h = harness("visible");
        h.state_mut().panel.shown = Some(Rect::from_min_size(pos2(358.0, 170.0), vec2(52.0, 52.0))); // the tab corner of the full window
        h.run();
        h.get_by_label("paw tab");
        h.state_mut().panel.shown = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(410.0, 222.0)));
        h.run();
        assert!(h.query_by_label("paw tab").is_none());
        h.get_by_label("Preferences");
    }

    #[test]
    fn panel_rect_math() {
        let work = RectI { l: 0, t: 0, r: 3840, b: 2080 };
        assert_eq!(panel_rect(work, 1.0, false), RectI { l: 3840 - 16 - 52, t: 2080 - 16 - 52, r: 3824, b: 2064 });
        assert_eq!(panel_rect(work, 1.25, true), RectI { l: 3840 - 20 - 512, t: 2080 - 20 - 277, r: 3820, b: 2060 }); // (int)(410*1.25)=512, (int)(222*1.25)=277
        assert_eq!(panel_rect(work, 1.5, false), RectI { l: 3840 - 24 - 78, t: 2080 - 24 - 78, r: 3816, b: 2056 });
    }

    #[test]
    fn the_bare_paw_is_a_circle_inside_the_disc() {
        let tab = panel_rect(RectI { l: 0, t: 0, r: 3840, b: 2080 }, 1.0, false); // 3772,2012 .. 3824,2064
        assert_eq!(paw_circle(tab, 36), RectI { l: 3780, t: 2020, r: 3816, b: 2056 }, "radius 18 round the centre");
        let tab = panel_rect(RectI { l: 0, t: 0, r: 3840, b: 2080 }, 1.75, false);
        let c = paw_circle(tab, (36.0 * 1.75) as i32);
        assert_eq!((c.w(), c.h()), (63, 63));
        assert_eq!((c.l + c.r, c.t + c.b), (tab.l + tab.r, tab.t + tab.b), "centred on the tab");
    }

    #[test]
    fn modes_switch_tips() {
        let mut h = harness("modes");
        h.get_by_label("Record a GIF").click();
        h.run();
        assert_eq!(h.state().panel.mode, Mode::Gif);
        assert_eq!(h.state().panel.paw_tip(false), "Record a GIF: drag an area or click a window");
        assert_eq!(h.state().panel.paw_tip(true), "Stop recording");
    }

    #[test]
    fn switches_save_settings() {
        let mut h = harness("switches");
        assert!(!h.state().s.get_bool("Delay", false));
        h.get_by_label("3-second delay").click();
        h.run();
        assert!(h.state().s.get_bool("Delay", false));
    }

    #[test]
    fn video_mode_shows_mic() {
        let mut h = harness("mic");
        h.get_by_label("Save to folder");
        assert!(h.query_by_label("Record my mic").is_none());
        h.get_by_label("Record a video").click();
        h.run();
        h.get_by_label("Record my mic");
        assert!(h.query_by_label("Save to folder").is_none());
    }

    #[test]
    fn paw_returns_mode_and_tucks() {
        let mut h = harness("paw");
        h.get_by_label("Screen").click();
        h.run();
        h.get_by_label("paw").click();
        h.run();
        assert_eq!(h.state().last, Some(PanelAction::Paw(Mode::Screen)));
        assert!(!h.state().panel.expanded);
    }

    #[test]
    fn close_hides() {
        let mut h = harness("close");
        h.get_by_label("Hide the panel").click();
        h.run();
        assert_eq!(h.state().last, Some(PanelAction::Hide));
    }

    #[test]
    fn footer_buttons_and_hint() {
        let mut h = harness("footer");
        h.get_by_label("Ctrl Shift S");
        h.get_by_label("captures from anywhere");
        h.get_by_label("Preferences").click();
        h.run();
        assert_eq!(h.state().last, Some(PanelAction::Preferences));
        h.get_by_label("Edit copied").click();
        h.run();
        assert_eq!(h.state().last, Some(PanelAction::EditCopied));
    }

    #[test]
    fn app_icon_reads() {
        let (w, h, rgba) = ico_rgba(include_bytes!("../../pounce.ico"), 32).unwrap();
        assert_eq!((w, h), (32, 32));
        assert!(rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255), "some opaque pixels");
        assert!(ico_rgba(include_bytes!("../../pounce.ico"), 99).is_none());
    }
}
