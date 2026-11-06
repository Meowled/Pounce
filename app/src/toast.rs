//! The small no-focus pop-up in the bottom-right (Panel.cs Toast): "Copied" with a thumbnail (click to edit), the
//! delay countdown, short notes. One at a time; a new one replaces it.
use crate::geom::RectI;
use crate::image::Image;
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, FontId, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

#[derive(Clone, Debug, PartialEq)]
pub enum ToastAction { OpenEditor(Image), Reveal(std::path::PathBuf), OpenPrefs }

#[derive(Clone, Debug)]
pub struct ToastSpec { pub text: String, pub ms: u32, pub thumb: Option<Image>, pub action: Option<ToastAction> }

impl ToastSpec {
    pub fn text(text: impl Into<String>, ms: u32) -> ToastSpec { ToastSpec { text: text.into(), ms, thumb: None, action: None } }
}

/// Where a toast goes: bottom-right of the primary work area, 16·S from the right, 80·S above the bottom;
/// 230x56·S, or 330x84·S with a thumbnail.
/// Where a toast sits: bottom-right, 80 above the work area's bottom, and always above `above` (the capture panel's
/// top, physical px) so it never covers the paw (user 2026-11-05).
pub fn toast_rect_above(work: RectI, scale: f32, wide: bool, above: Option<i32>) -> RectI {
    let r = toast_rect(work, scale, wide);
    match above.map(|a| a - (8.0 * scale) as i32) {
        Some(limit) if limit < r.b => { let dy = r.b - limit; RectI { t: r.t - dy, b: r.b - dy, ..r } }
        _ => r,
    }
}

pub fn toast_rect(work: RectI, scale: f32, thumb: bool) -> RectI {
    let px = |v: f32| (v * scale) as i32; // truncates, as the C# (int) casts do
    let (w, h) = if thumb { (px(330.0), px(84.0)) } else { (px(230.0), px(56.0)) };
    let (r, b) = (work.r - px(16.0), work.b - px(80.0));
    RectI { l: r - w, t: b - h, r, b }
}

/// Opacity `elapsed_ms` after showing: 1 for `life_ms` (0 = until closed), then -0.12 every 25 ms; None once it is
/// at or under 0.05 (closed).
pub fn opacity(elapsed_ms: u64, life_ms: u32) -> Option<f32> {
    if life_ms == 0 || elapsed_ms < life_ms as u64 { return Some(1.0); }
    let steps = ((elapsed_ms - life_ms as u64) / 25) as f32;
    let o = 1.0 - 0.12 * steps;
    (o > 0.05 + 1e-6).then_some(o)
}

/// What a click on the toast hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastHit { Body, Close }

/// What the toast window draws. Returns true when clicked (and it has an action).
/// `edit`: the second line "Click to edit" (only on capture toasts: fixes the C# quirk of it on every clickable toast).
pub fn draw(ui: &mut Ui, text: &str, clickable: bool, edit: bool, thumb: Option<(egui::TextureId, Vec2)>) -> bool {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect(rect, CornerRadius::ZERO, theme::SURFACE, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    let mut x = rect.left() + 14.0;
    if let Some((tex, size)) = thumb {
        let h = rect.height() - 20.0;
        let w = (h * size.x / size.y.max(1.0)).min(120.0);
        let r = Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 10.0), vec2(w, h));
        p.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
        x = r.right() + 14.0;
    } else {
        let d = 30.0;
        let c = pos2(x + d / 2.0, rect.center().y);
        p.circle_filled(c, d / 2.0, theme::RED);
        crate::icons::paint_paw(&p, c, d * 0.58, Color32::WHITE);
        x += d + 12.0;
    }
    let text_rect = Rect::from_min_max(pos2(x, rect.top()), pos2(rect.right() - 28.0, rect.bottom())); // clear of the cross
    // a line break gives a second, quieter line (like "Click to edit" on a capture)
    let (title, second) = match text.split_once('\n') { Some((t, s)) => (t, Some(s)), None => (text, edit.then_some("Click to edit")) };
    let message = egui::Label::new(egui::RichText::new(title).font(theme::bold_font(ui, 14.0)).color(theme::INK)).truncate();
    if let Some(second) = second {
        let half = rect.height() / 2.0;
        ui.put(Rect::from_min_max(text_rect.min, pos2(text_rect.right(), rect.top() + half + 2.0)), message);
        let line = egui::Label::new(egui::RichText::new(second).font(FontId::proportional(12.0)).color(theme::MUTE)).truncate();
        ui.put(Rect::from_min_max(pos2(x, rect.top() + half - 2.0), pos2(text_rect.right(), rect.bottom() - 6.0)), line);
    } else {
        ui.put(text_rect, message);
    }
    let r = ui.interact(rect, ui.scope_id().with("toast"), if clickable { Sense::click() } else { Sense::hover() });
    if clickable && r.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    clickable && r.clicked()
}

/// `draw` with its close cross: what was clicked, if anything.
pub fn draw_hit(ui: &mut Ui, text: &str, clickable: bool, edit: bool, thumb: Option<(egui::TextureId, Vec2)>) -> Option<ToastHit> {
    let rect = ui.max_rect();
    let body = draw(ui, text, clickable, edit, thumb);
    // the cross, on top of the body: every toast can be put away (user 2026-11-05)
    let x = Rect::from_min_size(pos2(rect.right() - 24.0, rect.top() + 4.0), vec2(20.0, 20.0));
    let r = ui.interact(x, ui.scope_id().with("toast-close"), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close"));
    if r.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    let p = ui.painter();
    if r.hovered() || r.is_pointer_button_down_on() { p.rect_filled(x, CornerRadius::same(5), Color32::from_white_alpha(if r.is_pointer_button_down_on() { 34 } else { 18 })); }
    let (c, k, ink) = (x.center(), 3.5, if r.hovered() { Color32::WHITE } else { theme::ASH });
    p.line_segment([c + vec2(-k, -k), c + vec2(k, k)], Stroke::new(1.3, ink));
    p.line_segment([c + vec2(-k, k), c + vec2(k, -k)], Stroke::new(1.3, ink));
    if r.clicked() { Some(ToastHit::Close) } else if body { Some(ToastHit::Body) } else { None }
}

const TITLE: &str = "Pounce toast";

struct Shared { above: Option<i32>, spec: Option<ToastSpec>, shown: std::time::Instant, serial: u64, placed: u64, tex: Option<egui::TextureHandle>, clicked: Option<ToastAction>, hide_ui: bool }

/// The one toast window (a deferred viewport, so it works while the root window is hidden).
#[derive(Clone)]
pub struct Toasts { s: std::sync::Arc<std::sync::Mutex<Shared>> }

fn id() -> egui::ViewportId { egui::ViewportId::from_hash_of("pounce-toast") }

impl Toasts {
    pub fn new() -> Toasts {
        Toasts { s: std::sync::Arc::new(std::sync::Mutex::new(Shared { above: None, spec: None, shown: std::time::Instant::now(), serial: 0, placed: 0, tex: None, clicked: None, hide_ui: true })) }
    }

    /// Shows `spec`, replacing any toast. `hide_ui`: keep it out of screenshots (read now, so a change applies to
    /// the next toast; fixes the C# quirk of toasts ignoring later changes).
    pub fn show(&self, ctx: &egui::Context, spec: ToastSpec, hide_ui: bool) {
        let mut s = self.s.lock().unwrap();
        s.spec = Some(spec); s.shown = std::time::Instant::now(); s.serial += 1; s.tex = None; s.hide_ui = hide_ui;
        drop(s);
        ctx.request_repaint();
        ctx.request_repaint_of(id());
    }

    /// Updates the text (the countdowns).
    pub fn set_message(&self, ctx: &egui::Context, text: &str) {
        if let Some(spec) = self.s.lock().unwrap().spec.as_mut() { spec.text = text.to_string(); }
        ctx.request_repaint_of(id());
    }

    pub fn close(&self, ctx: &egui::Context) { self.s.lock().unwrap().spec = None; ctx.request_repaint(); }

    /// The capture panel's top (physical px) while it shows: toasts sit above it, and follow it as it opens and tucks.
    pub fn set_above(&self, ctx: &egui::Context, top: Option<i32>) {
        let mut s = self.s.lock().unwrap();
        if s.above == top { return; }
        s.above = top;
        if s.spec.is_some() { ctx.request_repaint_of(id()); }
    }

    pub fn active(&self) -> bool { self.s.lock().unwrap().spec.is_some() }

    /// A click on a toast that has an action (taken once).
    pub fn take_click(&self) -> Option<ToastAction> { self.s.lock().unwrap().clicked.take() }

    /// Call every root pass: keeps the toast window alive while there is a toast.
    pub fn ui(&self, ctx: &egui::Context) {
        let Some(thumb) = self.s.lock().unwrap().spec.as_ref().map(|s| s.thumb.is_some() || s.text.contains('\n')) else { return }; // two lines: the wide toast
        let (work, scale) = crate::platform::windows::window::primary_work_area();
        let r = toast_rect(work, scale, thumb);
        let builder = egui::ViewportBuilder::default().with_title(TITLE).with_decorations(false).with_always_on_top()
            .with_taskbar(false).with_resizable(false).with_active(false)
            .with_inner_size([r.w() as f32 / scale, r.h() as f32 / scale]).with_position([-32000.0, -32000.0]);
        let shared = self.s.clone();
        let root = ctx.clone();
        ctx.show_viewport_deferred(id(), builder, move |ui, _| {
            use crate::platform::windows::window as win;
            let ctx = ui.ctx().clone();
            let mut s = shared.lock().unwrap();
            let Some(spec) = s.spec.clone() else { return };
            let elapsed = s.shown.elapsed().as_millis() as u64;
            let Some(o) = opacity(elapsed, spec.ms) else { s.spec = None; root.request_repaint(); return };
            if let Some(h) = win::find(TITLE) {
                if s.placed != s.serial {
                    s.placed = s.serial;
                    win::make_tool_noactivate(h);
                    win::exclude_from_capture(h, s.hide_ui);
                    win::set_opacity(h, 1.0);
                }
                // every pass: winit resizes it when it lands on a monitor of another scale
                let (work, scale) = win::primary_work_area();
                win::ensure_placed(h, toast_rect_above(work, scale, spec.thumb.is_some() || spec.text.contains('\n'), s.above));
                if o < 1.0 { win::set_opacity(h, o); }
            }
            if s.tex.is_none()
                && let Some(t) = &spec.thumb { s.tex = Some(ctx.load_texture("toast-thumb", t.thumbnail(240).to_color_image(), egui::TextureOptions::LINEAR)); }
            let thumb = s.tex.as_ref().map(|t| (t.id(), t.size_vec2()));
            let clickable = spec.action.is_some();
            let edit = matches!(spec.action, Some(ToastAction::OpenEditor(_)));
            drop(s);
            let hit = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| draw_hit(ui, &spec.text, clickable, edit, thumb)).inner;
            let mut s = shared.lock().unwrap();
            if hit == Some(ToastHit::Close) { s.spec = None; root.request_repaint(); return; }
            if hit == Some(ToastHit::Body) { s.clicked = spec.action.clone(); s.spec = None; root.request_repaint(); return; }
            // wake for the fade steps, or when the life runs out
            let wait = if spec.ms == 0 { 1000 } else if elapsed < spec.ms as u64 { spec.ms as u64 - elapsed } else { 25 };
            ctx.request_repaint_after(std::time::Duration::from_millis(wait.max(1)));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn a_second_line_after_a_line_break() {
        let h = Harness::builder().with_size(vec2(330.0, 84.0)).build_ui(|ui| { draw(ui, "Pounce is installed\nClick here for Preferences", true, false, None); });
        h.get_by_label("Pounce is installed");
        h.get_by_label("Click here for Preferences");
    }

    #[test]
    fn toasts_stay_above_the_panel() {
        let work = RectI { l: 0, t: 0, r: 1920, b: 1040 };
        assert_eq!(toast_rect_above(work, 1.0, false, None), toast_rect(work, 1.0, false), "no panel: where it was");
        assert_eq!(toast_rect_above(work, 1.0, false, Some(1000)), toast_rect(work, 1.0, false), "a tucked tab is below it already");
        let r = toast_rect_above(work, 1.0, true, Some(802)); // the open panel's top
        assert_eq!((r.b, r.r, r.h()), (794, 1904, 84), "8 above the open panel, same size and right edge");
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_toast() { crate::testutil::shot(&mut Harness::builder().with_size(vec2(330.0, 84.0)).build_ui(|ui| { draw_hit(ui, "Copied to clipboard
Click to annotate", true, true, None); }), "toast"); }

    #[test]
    fn the_cross_closes() {
        let mut h = Harness::builder().with_size(vec2(330.0, 84.0)).build_ui_state(|ui, hit: &mut Option<ToastHit>| {
            if let Some(x) = draw_hit(ui, "Pounce is installed\nClick here", true, false, None) { *hit = Some(x); }
        }, None);
        h.get_by_label("Close").click();
        h.run();
        assert_eq!(*h.state(), Some(ToastHit::Close));
        h.get_by_label("Pounce is installed").click();
        h.run();
        assert_eq!(*h.state(), Some(ToastHit::Body));
    }

    #[test]
    fn toast_rect_math() {
        let work = RectI { l: 0, t: 0, r: 3840, b: 2080 };
        assert_eq!(toast_rect(work, 1.25, false), RectI { l: 3840 - 20 - 287, t: 2080 - 100 - 70, r: 3820, b: 1980 });
        let t = toast_rect(work, 1.25, true);
        assert_eq!((t.w(), t.h(), t.r, t.b), (412, 105, 3820, 1980)); // C# truncates: (int)(330 * 1.25)
        let off = RectI { l: -1920, t: 936, r: 0, b: 1976 }; // a work area left of the main one
        assert_eq!(toast_rect(off, 1.0, false), RectI { l: -16 - 230, t: 1976 - 80 - 56, r: -16, b: 1976 - 80 });
    }

    #[test]
    fn fade_steps() {
        assert_eq!(opacity(0, 3500), Some(1.0));
        assert_eq!(opacity(3499, 3500), Some(1.0));
        assert!((opacity(3500 + 25, 3500).unwrap() - 0.88).abs() < 1e-4);
        assert!((opacity(3500 + 7 * 25, 3500).unwrap() - 0.16).abs() < 1e-4);
        assert_eq!(opacity(3500 + 8 * 25, 3500), None); // 0.04 <= 0.05: closed
        assert_eq!(opacity(10_000_000, 0), Some(1.0)); // 0 = stays until closed in code
    }

    #[test]
    fn toast_shows_text_and_click_line() {
        let h = Harness::new_ui(|ui| { draw(ui, "Copied", true, true, None); });
        h.get_by_label("Copied");
        h.get_by_label("Click to edit");
        let h = Harness::new_ui(|ui| { draw(ui, "Saved", false, false, None); });
        h.get_by_label("Saved");
        let h = Harness::new_ui(|ui| { draw(ui, "GIF saved to Pounce", true, false, None); });
        assert!(h.query_by_label("Click to edit").is_none(), "a reveal toast is clickable but not 'to edit'");
        let h = Harness::new_ui(|ui| { draw(ui, "Saved", false, false, None); });
        h.get_by_label("Saved");
        assert!(h.query_by_label("Click to edit").is_none());
    }
}
