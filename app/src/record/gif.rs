//! The GIF window (GifWindow.cs): a looping preview, a trim strip with two handles, frame rate and width, a size
//! estimate, Auto-zoom (off) and Frame (off), then Copy/Save (labelled from Preferences), "Save as…" and "Open in
//! video editor". Closing without exporting asks "Discard this recording?" (an overlay here). Sizes in points.
use crate::icons::{self, Glyph};
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, FontId, Key, Pos2, Rect, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use pounce_core::rec;
use pounce_core::vedit::Look;
use pounce_core::wand::{self, CursorPoint, Zoom};

/// What the window needs from the engine's player (a fake in tests).
pub trait Preview {
    fn duration_ms(&self) -> f64;
    fn time_ms(&self) -> f64;
    fn playing(&self) -> bool;
    fn play(&mut self, on: bool);
    fn seek(&mut self, ms: f64);
    fn tick(&mut self) -> bool;
    fn set_project(&mut self, zooms: &[Zoom], look: Look);
    /// Playback speed (the video editor's sped-up parts).
    fn set_rate(&mut self, rate: f64);
    fn set_muted(&mut self, muted: bool);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grab { None, Start, End }

#[derive(Clone, Debug, PartialEq)]
pub enum GifOut { Export { save_as: bool }, OpenEditor, Close }

pub struct GifState {
    pub trim: (i64, i64),
    pub fps: u32,
    pub width: Option<u32>,
    pub auto_zoom: bool,
    pub frame: bool,
    pub exporting: bool,
    pub exported: bool,
    pub leaving: bool,
    pub user_paused: bool,
    pub confirm: bool,
    grab: Grab,
    pub video: (u32, u32),
    pub telemetry: Vec<CursorPoint>,
    pub copy: bool,
    pub auto_save: bool,
}

impl GifState {
    pub fn new(video: (u32, u32), duration_ms: f64, telemetry: Vec<CursorPoint>, copy: bool, auto_save: bool) -> GifState {
        GifState { trim: (0, duration_ms as i64), fps: rec::DEFAULT_FPS, width: rec::DEFAULT_WIDTH, auto_zoom: false, frame: false,
            exporting: false, exported: false, leaving: false, user_paused: false, confirm: false, grab: Grab::None, video, telemetry, copy, auto_save }
    }

    /// The wand planned for the trim (so the GIF opens and ends on the whole picture), only with Auto-zoom on.
    pub fn zooms(&self) -> Vec<Zoom> {
        if self.auto_zoom { wand::auto_zooms(&self.telemetry, self.trim.1, &[], self.trim.0) } else { vec![] }
    }

    /// What Export / Save as runs (its `out` is set by the caller): the trimmed part, the chosen fps and width, the
    /// wand's zooms when Auto-zoom is on, the gradient when Frame is on.
    pub fn export_job(&self, dir: std::path::PathBuf) -> crate::platform::windows::record::ExportJob {
        crate::platform::windows::record::ExportJob { dir, out: std::path::PathBuf::new(), gif: true, fps: self.fps as i32, max_width: self.export_width(),
            segs: vec![(self.trim.0, self.trim.1, 1.0)], zooms: self.zooms(), look: Look::framed(self.frame) }
    }

    pub fn project(&self, p: &mut dyn Preview) { p.set_project(&self.zooms(), Look::framed(self.frame)); }

    pub fn out_size(&self) -> (u32, u32) { rec::gif_out_size(self.video, self.width) }

    pub fn estimate(&self) -> String { format!("about {:.1} MB", rec::size_estimate_mb(self.trim.1 - self.trim.0, self.fps, self.out_size())) }

    /// The width sent to the exporter: the video's when "original".
    pub fn export_width(&self) -> i32 { self.width.unwrap_or(self.video.0) as i32 }

    /// Loop inside the trim, every 15 ms; replays unless the user paused (the player stops itself at the very end).
    pub fn tick(&self, p: &mut dyn Preview) {
        p.tick();
        let t = p.time_ms();
        if t >= self.trim.1 as f64 - 1.0 || t < self.trim.0 as f64 - 40.0 {
            p.seek(self.trim.0 as f64);
            if !self.user_paused && !p.playing() { p.play(true); }
        }
    }

    /// Esc or the window's X: blocked while exporting; asks first unless exported or handed over.
    pub fn close_request(&mut self) -> bool {
        if self.exporting { return false; }
        if self.exported || self.leaving { return true; }
        self.confirm = true;
        false
    }
}

fn clock(ms: i64) -> String { format!("{:02}:{:02}.{}", ms / 60000, ms / 1000 % 60, ms / 100 % 10) }

pub(super) fn text_w(ui: &Ui, s: &str, px: f32) -> f32 { ui.painter().layout_no_wrap(s.to_string(), FontId::proportional(px), Color32::WHITE).size().x }

/// The preview area inside the window (16 in, 56 from the top, 116 above the bottom).
pub fn preview_rect(full: Rect) -> Rect { Rect::from_min_max(pos2(full.left() + 16.0, full.top() + 56.0), pos2(full.right() - 16.0, full.bottom() - 116.0)) }

/// Draws the window; `frame_tex` is the current preview frame. Returns what the user asked for.
pub fn gif_ui(ui: &mut Ui, st: &mut GifState, p: &mut dyn Preview, frame_tex: Option<(egui::TextureId, egui::Vec2)>) -> Option<GifOut> {
    let full = ui.max_rect();
    let pa = ui.painter().clone();
    pa.rect_filled(full, CornerRadius::ZERO, theme::CANVAS);
    let pad = 16.0;
    let mut out = None;

    // top bar
    pa.text(pos2(full.left() + pad, full.top() + 28.0), egui::Align2::LEFT_CENTER, "Pounce GIF", theme::bold_font(ui, 14.0), theme::INK);
    let primary = if st.exporting { "Exporting…" } else { rec::primary_label(st.copy, st.auto_save) };
    let mut right = full.right() - pad;
    for (label, glyph, is_primary, act) in [(primary, Glyph::Copy, true, GifOut::Export { save_as: false }), ("Save as…", Glyph::Export, false, GifOut::Export { save_as: true }),
        ("Open in video editor", Glyph::Video, false, GifOut::OpenEditor)] {
        let r = button(ui, &pa, right, full.top() + 28.0, label, Some(glyph), is_primary, !st.exporting, true);
        right = r.0.left() - 8.0;
        if r.1 { out = Some(act); }
    }

    // preview
    let pr = preview_rect(full);
    pa.rect_filled(pr, CornerRadius::ZERO, theme::CANVAS);
    if let Some((tex, size)) = frame_tex {
        let k = (pr.width() / size.x).min(pr.height() / size.y).min(1.0 / ui.ctx().pixels_per_point() * ui.ctx().pixels_per_point());
        let r = Rect::from_center_size(pr.center(), size * k);
        pa.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }

    // trim strip
    let strip = Rect::from_min_size(pos2(full.left() + pad, pr.bottom() + 16.0), vec2(full.width() - 2.0 * pad, 32.0));
    let dur = p.duration_ms().max(1.0);
    let x_of = |ms: f64| strip.left() + (ms / dur) as f32 * strip.width();
    let ms_of = |x: f32| (((x - strip.left()) / strip.width().max(1.0)) as f64 * dur).clamp(0.0, dur) as i64;
    let sresp = ui.interact(strip.expand2(vec2(8.0, 10.0)), ui.scope_id().with("strip"), Sense::click_and_drag());
    sresp.widget_info(|| WidgetInfo::labeled(egui::Role::Slider, true, "trim"));
    if (sresp.drag_started() || sresp.clicked())
        && let Some(q) = sresp.interact_pointer_pos() {
            st.grab = if (q.x - x_of(st.trim.0 as f64)).abs() <= 10.0 { Grab::Start } else if (q.x - x_of(st.trim.1 as f64)).abs() <= 10.0 { Grab::End } else { Grab::None };
            if st.grab == Grab::None { p.seek((ms_of(q.x)).clamp(st.trim.0, st.trim.1) as f64); }
        }
    if st.grab != Grab::None && sresp.dragged()
        && let Some(q) = sresp.interact_pointer_pos() { drag_trim(st, p, ms_of(q.x), dur as i64); }
    if sresp.drag_stopped() && st.grab != Grab::None { st.grab = Grab::None; st.project(p); } // the trim cuts the zooms
    pa.rect(strip, CornerRadius::same(6), theme::CARD, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    let (x0, x1) = (x_of(st.trim.0 as f64), x_of(st.trim.1 as f64));
    pa.rect(Rect::from_min_max(pos2(x0, strip.top()), pos2(x1, strip.bottom())), CornerRadius::same(6), Color32::from_white_alpha(28), Stroke::new(1.0, theme::INK), egui::StrokeKind::Inside);
    for x in [x0, x1] { pa.rect_filled(Rect::from_min_size(pos2(x - 3.0, strip.top() - 4.0), vec2(6.0, strip.height() + 8.0)), CornerRadius::same(3), Color32::WHITE); }
    let px = x_of(p.time_ms());
    pa.line_segment([pos2(px, strip.top() + 3.0), pos2(px, strip.bottom() - 3.0)], Stroke::new(2.0, theme::BLUE));
    pa.text(pos2(strip.left(), strip.bottom() + 14.0), egui::Align2::LEFT_CENTER, format!("{}  to  {}", clock(st.trim.0), clock(st.trim.1)), FontId::proportional(11.5), theme::MUTE);

    // output choices and size
    let cy = full.bottom() - 30.0;
    let mut x = full.left() + pad;
    let fps_label = format!("{} fps", st.fps);
    if choice(ui, &pa, &mut x, cy, &fps_label) { st.fps = rec::cycle(&rec::FPS, st.fps); }
    x += 8.0;
    let width_label = st.width.map_or("Width: original".to_string(), |w| format!("Width: {w}"));
    if choice(ui, &pa, &mut x, cy, &width_label) { st.width = rec::cycle(&rec::WIDTHS, st.width); }
    x += 16.0;
    if toggle(ui, &pa, &mut x, cy, "Auto-zoom", Some(Glyph::Wand), st.auto_zoom) { st.auto_zoom = !st.auto_zoom; st.project(p); }
    x += 8.0;
    if toggle(ui, &pa, &mut x, cy, "Frame", None, st.frame) { st.frame = !st.frame; st.project(p); }
    let est = st.estimate();
    ui.put(Rect::from_min_max(pos2(full.right() - pad - text_w(ui, &est, 12.0) - 4.0, cy - 12.0), pos2(full.right() - pad, cy + 12.0)),
        egui::Label::new(egui::RichText::new(&est).font(FontId::proportional(12.0)).color(theme::MUTE)));

    // keys
    let confirm_before = st.confirm; // the Esc that opens the question must not also answer it
    if !st.confirm {
        if ui.input(|i| i.key_pressed(Key::Space)) { st.user_paused = p.playing(); p.play(!st.user_paused); }
        if ui.input(|i| i.key_pressed(Key::Escape)) && st.close_request() { out = Some(GifOut::Close); }
    }

    // "Discard this recording?"
    if st.confirm {
        match discard_question(ui, &pa, full, confirm_before) {
            Some(true) => { st.confirm = false; out = Some(GifOut::Close); }
            Some(false) => st.confirm = false,
            None => {}
        }
    }
    out
}

/// A PaintedForm button whose right edge is at `right`, centred on `cy`: 30 tall, radius 8, 14 icon, 12.5 text.
/// `to_left` false puts its left edge at `right` instead. Returns its rect and whether it was clicked.
#[allow(clippy::too_many_arguments)]
pub(super) fn button(ui: &mut Ui, pa: &egui::Painter, right: f32, cy: f32, label: &str, glyph: Option<Glyph>, primary: bool, enabled: bool, to_left: bool) -> (Rect, bool) {
    let w = text_w(ui, label, 12.5) + if glyph.is_some() { 20.0 } else { 0.0 } + 28.0;
    let r = Rect::from_min_size(pos2(if to_left { right - w } else { right }, cy - 15.0), vec2(w, 30.0));
    let resp = ui.interact(r, ui.scope_id().with(("button", label)), if enabled { Sense::click() } else { Sense::hover() });
    let l = label.to_string();
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, enabled, l.clone()));
    let hot = resp.hovered() && enabled;
    if hot { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    let (fill, ink) = (theme::button_fill(primary, hot, enabled && resp.is_pointer_button_down_on()), if primary { Color32::BLACK } else { theme::INK });
    let ink = if enabled { ink } else { theme::ASH };
    pa.rect(r, CornerRadius::same(8), fill, if primary { Stroke::NONE } else { Stroke::new(1.0, theme::HAIRLINE) }, egui::StrokeKind::Inside);
    let mut tx = r.left() + 14.0;
    if let Some(g) = glyph { icons::paint(pa, g, Rect::from_min_size(pos2(tx, r.center().y - 7.0), vec2(14.0, 14.0)), ink); tx += 20.0; }
    pa.text(pos2(tx, r.center().y), egui::Align2::LEFT_CENTER, label, FontId::proportional(12.5), ink);
    (r, resp.clicked())
}

/// "Discard this recording?" over the whole window. Some(true) = Discard, Some(false) = Keep editing (or Esc).
pub(super) fn discard_question(ui: &mut Ui, pa: &egui::Painter, full: Rect, confirm_before: bool) -> Option<bool> {
    {
        let veil = Color32::from_black_alpha(150);
        pa.rect_filled(full, CornerRadius::ZERO, veil);
        let card = Rect::from_center_size(full.center(), vec2(380.0, 132.0));
        pa.rect(card, CornerRadius::same(10), theme::SURFACE, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
        let title = egui::Label::new(egui::RichText::new("Discard this recording?").font(theme::bold_font(ui, 14.0)).color(theme::INK));
        ui.put(Rect::from_min_size(pos2(card.left() + 20.0, card.top() + 16.0), vec2(340.0, 26.0)), title);
        let sub = egui::Label::new(egui::RichText::new("Nothing has been saved or copied yet.").font(FontId::proportional(12.0)).color(theme::MUTE));
        ui.put(Rect::from_min_size(pos2(card.left() + 20.0, card.top() + 44.0), vec2(340.0, 20.0)), sub);
        let mut keep = confirm_before && ui.input(|i| i.key_pressed(Key::Escape)); // Esc keeps editing
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(card.left() + 20.0, card.bottom() - 49.0), pos2(card.right() - 20.0, card.bottom() - 19.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)));
        if theme::pill_button(&mut child, "Keep editing", true).clicked() { keep = true; }
        child.add_space(8.0);
        if theme::pill_button(&mut child, "Discard", false).clicked() { return Some(true); }
        keep.then_some(false)
    }
}

/// Dragging a trim handle: the start stays 200 ms before the end, the end 200 ms after the start; the preview shows
/// the start, or the last second before the end.
fn drag_trim(st: &mut GifState, p: &mut dyn Preview, ms: i64, dur: i64) {
    st.trim = rec::clamp_trim(st.trim.0, st.trim.1, dur, st.grab == Grab::Start, ms);
    p.seek(if st.grab == Grab::Start { st.trim.0 } else { (st.trim.1 - 1000).max(st.trim.0) } as f64);
}

fn choice(ui: &mut Ui, pa: &egui::Painter, x: &mut f32, cy: f32, label: &str) -> bool {
    let w = text_w(ui, label, 12.0) + 26.0;
    let r = Rect::from_min_size(pos2(*x, cy - 14.0), vec2(w, 28.0));
    *x += w;
    let resp = ui.interact(r, ui.scope_id().with(("choice", label)), Sense::click());
    let l = label.to_string();
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, l.clone()));
    pa.rect(r, CornerRadius::same(14), theme::button_fill(false, resp.hovered(), resp.is_pointer_button_down_on()), Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    pa.text(r.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(12.0), theme::BODY);
    resp.clicked()
}

/// An on/off pill: lit with a blue dot when on.
fn toggle(ui: &mut Ui, pa: &egui::Painter, x: &mut f32, cy: f32, label: &str, glyph: Option<Glyph>, on: bool) -> bool {
    let icon = 13.0;
    let w = text_w(ui, label, 12.0) + if glyph.is_some() { icon + 6.0 } else { 0.0 } + 40.0;
    let r = Rect::from_min_size(pos2(*x, cy - 14.0), vec2(w, 28.0));
    *x += w;
    let resp = ui.interact(r, ui.scope_id().with(("toggle", label)), Sense::click());
    let l = label.to_string();
    resp.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, true, on, l.clone()));
    pa.rect(r, CornerRadius::same(14), if resp.is_pointer_button_down_on() { Color32::from_white_alpha(46) } else { Color32::from_white_alpha(if on { 34 } else if resp.hovered() { 26 } else { 12 }) }, Stroke::new(1.0, if on { theme::HAIR_STRONG } else { theme::HAIRLINE }), egui::StrokeKind::Inside);
    let ink = if on { theme::INK } else { theme::BODY };
    let mut tx = r.left() + 12.0;
    if let Some(g) = glyph { icons::paint(pa, g, Rect::from_min_size(pos2(tx, cy - icon / 2.0), vec2(icon, icon)), ink); tx += icon + 6.0; }
    pa.text(pos2(tx, cy), egui::Align2::LEFT_CENTER, label, FontId::proportional(12.0), ink);
    pa.circle_filled(Pos2::new(r.right() - 13.0, cy), 3.0, if on { theme::BLUE } else { theme::STONE });
    resp.clicked()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[derive(Default)]
    pub struct FakePreview { pub t: f64, pub playing: bool, pub seeks: Vec<f64>, pub projects: u32, pub look: Option<Look>, pub zooms: usize, pub rate: f64, pub muted: bool }

    impl Preview for FakePreview {
        fn duration_ms(&self) -> f64 { 10_000.0 }
        fn time_ms(&self) -> f64 { self.t }
        fn playing(&self) -> bool { self.playing }
        fn play(&mut self, on: bool) { self.playing = on; }
        fn seek(&mut self, ms: f64) { self.seeks.push(ms); self.t = ms; }
        fn tick(&mut self) -> bool { false }
        fn set_project(&mut self, z: &[Zoom], look: Look) { self.projects += 1; self.zooms = z.len(); self.look = Some(look); }
        fn set_rate(&mut self, r: f64) { self.rate = r; }
        fn set_muted(&mut self, m: bool) { self.muted = m; }
    }

    struct S { st: GifState, p: FakePreview, out: Option<GifOut> }

    fn harness() -> Harness<'static, S> {
        Harness::builder().with_size(vec2(760.0, 560.0)).build_ui_state(|ui, s: &mut S| {
            if let Some(o) = gif_ui(ui, &mut s.st, &mut s.p, None) { s.out = Some(o); }
        }, S { st: GifState::new((1920, 1080), 10_000.0, vec![], true, false), p: FakePreview::default(), out: None })
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_x_gif() {
        let img = crate::testutil::docs_image("setup");
        let mut tex = None;
        let st = GifState::new((img.width, img.height), 6_400.0, vec![], true, false);
        let mut h = Harness::builder().with_size(vec2(760.0, 560.0)).build_ui_state(move |ui, s: &mut S| {
            let t = *tex.get_or_insert_with(|| crate::testutil::texture(ui.ctx(), &img));
            if let Some(o) = gif_ui(ui, &mut s.st, &mut s.p, Some(t)) { s.out = Some(o); }
        }, S { st, p: FakePreview::default(), out: None });
        crate::testutil::shot(&mut h, "gif");
    }

    #[test]
    fn hover_sweep_paints() {
        let mut h = harness();
        crate::testutil::hover_sweep(&mut h, (760.0, 560.0));
    }

    #[test]
    fn export_runs_the_trimmed_part_as_set() {
        let mut st = GifState::new((1920, 1080), 20_000.0, vec![], true, false);
        st.trim = (3000, 9000);
        st.fps = 20;
        st.width = Some(640);
        st.frame = true;
        let j = st.export_job(std::path::PathBuf::from(r"C:\t"));
        assert!(j.gif && j.fps == 20 && j.max_width == 640 && j.segs == [(3000, 9000, 1.0)], "the trim, fps and width");
        assert_eq!(j.look.background, 2, "Frame: the gradient");
        assert!(j.zooms.is_empty(), "no zooms until Auto-zoom");
    }

    #[test]
    fn frame_and_zooms_reach_the_preview() {
        let mut h = harness();
        h.get_by_label("Frame").click();
        h.run();
        assert_eq!(h.state().p.look.map(|l| l.background), Some(2), "the preview shows the gradient");
    }

    #[test]
    fn auto_zoom_plans_for_the_trim() {
        let click = |t: i64, k: &str| CursorPoint { time_ms: t, cx: 0.3, cy: 0.3, visible: true, kind: k.into() };
        let tele = vec![click(5000, "click"), click(8000, "click"), click(15000, "click"), click(20000, "move")]; // 5 s: inside the trim's wide opening
        let mut st = GifState::new((1920, 1080), 20_000.0, tele, true, false);
        assert!(st.zooms().is_empty(), "no zooms until you turn on Auto-zoom");
        st.auto_zoom = true;
        st.trim = (4000, 12000);
        let z = st.zooms();
        assert!(!z.is_empty() && z.iter().all(|z| z.start >= 4000 && z.end <= 12000), "inside the trim: {z:?}");
        assert!(z[0].start >= 4000 + 2000 && z.last().unwrap().end <= 12000 - 1000, "it opens and ends wide: {z:?}");
    }

    #[test]
    fn trim_drag_clamps() {
        let mut st = GifState::new((1920, 1080), 10_000.0, vec![], true, false);
        let mut p = FakePreview::default();
        st.grab = Grab::Start;
        drag_trim(&mut st, &mut p, 9_950, 10_000);
        assert_eq!(st.trim, (9_800, 10_000));
        assert_eq!(p.seeks.last(), Some(&9_800.0), "the preview shows the start");
        st.grab = Grab::End;
        drag_trim(&mut st, &mut p, 0, 10_000);
        assert_eq!(st.trim, (9_800, 10_000), "the end stays 200 ms after the start");
        st.trim = (1000, 8000);
        drag_trim(&mut st, &mut p, 6000, 10_000);
        assert_eq!(p.seeks.last(), Some(&5_000.0), "the last second before the end");
    }

    #[test]
    fn pills_cycle_and_estimate() {
        let mut h = harness();
        h.get_by_label("15 fps").click();
        h.run();
        assert_eq!(h.state().st.fps, 20);
        h.get_by_label("Width: 960").click();
        h.run();
        assert_eq!(h.state().st.width, None);
        h.get_by_label("Width: original");
        assert_eq!(h.state().st.estimate(), format!("about {:.1} MB", 10.0 * 20.0 * 1920.0 * 1080.0 * 0.12 / 1_048_576.0));
        h.get_by_label("Auto-zoom").click();
        h.run();
        assert!(h.state().st.auto_zoom && h.state().p.projects == 1, "Auto-zoom re-projects the preview");
    }

    #[test]
    fn primary_label_follows_settings() {
        let h = harness();
        h.get_by_label("Copy");
        let st = GifState::new((10, 10), 1000.0, vec![], false, false);
        assert_eq!(rec::primary_label(st.copy, st.auto_save), "Save");
    }

    #[test]
    fn close_asks_unless_exported() {
        let mut h = harness();
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().st.confirm && h.state().out.is_none(), "asks first");
        h.get_by_label("Discard this recording?");
        h.get_by_label("Keep editing").click();
        h.run();
        assert!(!h.state().st.confirm && h.state().out.is_none());
        h.key_press(Key::Escape);
        h.run();
        h.get_by_label("Discard").click();
        h.run();
        assert_eq!(h.state().out, Some(GifOut::Close));
        let mut st = GifState::new((10, 10), 1000.0, vec![], true, false);
        st.exported = true;
        assert!(st.close_request(), "after an export it just closes");
        st.exporting = true;
        assert!(!st.close_request(), "never while exporting");
    }

    #[test]
    fn space_toggles_play() {
        let mut h = harness();
        h.state_mut().p.playing = true;
        h.key_press(Key::Space);
        h.run();
        assert!(h.state().st.user_paused && !h.state().p.playing);
    }

    #[test]
    fn loops_inside_the_trim() {
        let mut st = GifState::new((10, 10), 10_000.0, vec![], true, false);
        st.trim = (1000, 5000);
        let mut p = FakePreview { t: 5000.0, ..Default::default() };
        st.tick(&mut p);
        assert_eq!((p.seeks.clone(), p.playing), (vec![1000.0], true), "back to the start, and playing again");
        st.user_paused = true;
        p.playing = false;
        p.t = 5200.0;
        st.tick(&mut p);
        assert!(!p.playing, "stays paused when the user paused");
    }
}
