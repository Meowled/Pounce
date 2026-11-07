//! Pounce's look (Theme.cs): Raycast-style near-black surfaces, 1 px hairlines, a white primary pill, keycaps,
//! accents only for content. Fonts are the installed ones (Inter, Segoe UI Variable Text, Segoe UI), never shipped.
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Response, Sense, Stroke, Ui, Vec2, WidgetInfo};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const fn hex(v: u32) -> Color32 { Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8) }

pub const CANVAS: Color32 = hex(0x07080a);
pub const SURFACE: Color32 = hex(0x0d0d0d);
pub const CARD: Color32 = hex(0x121212);
pub const HAIRLINE: Color32 = hex(0x242728);
pub const PANEL_EDGE: Color32 = hex(0x33373b); // the capture panel's rounded border: a touch brighter than a hairline, so the box reads as a card
pub const INK: Color32 = hex(0xf4f4f6);
pub const BODY: Color32 = hex(0xcdcdcd);
pub const MUTE: Color32 = hex(0x9c9c9d);
pub const ASH: Color32 = hex(0x6a6b6c);
pub const STONE: Color32 = hex(0x434345);
pub const PRESSED: Color32 = hex(0xe8e8e8);
pub const RED: Color32 = hex(0xff6161);
pub const YELLOW: Color32 = hex(0xffc533);
pub const GREEN: Color32 = hex(0x59d499);
pub const BLUE: Color32 = hex(0x57c1ff);
pub const HAIR_STRONG: Color32 = Color32::from_rgba_premultiplied(41, 41, 41, 41); // white at alpha 41

pub const REGULAR: &[&str] = &["Inter-Regular.ttf", "Inter.ttf", "SegUIVar.ttf", "segoeui.ttf"];
pub const BOLD: &[&str] = &["Inter-Bold.ttf", "segoeuib.ttf"];

/// The first of `names` found in any of `dirs`, in `names` order (Theme.cs picks the first installed family).
pub fn pick_font(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    names.iter().find_map(|n| dirs.iter().map(|d| d.join(n)).find(|p| p.exists()))
}

pub fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts")];
    if let Some(l) = std::env::var_os("LOCALAPPDATA") { dirs.push(Path::new(&l).join(r"Microsoft\Windows\Fonts")); }
    dirs
}

/// Bold text family name (`egui::FontFamily::Name("bold")`).
pub fn bold() -> FontFamily { FontFamily::Name("bold".into()) }

/// Bold at `size` when `install` has run (else the regular font, e.g. in tests).
pub fn bold_font(ui: &Ui, size: f32) -> egui::FontId {
    let has = ui.fonts(|f| f.families().contains(&bold()));
    egui::FontId::new(size, if has { bold() } else { FontFamily::Proportional })
}

/// Fonts and dark visuals for every window.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dirs = font_dirs();
    let regular = pick_font(&dirs, REGULAR).and_then(|p| std::fs::read(p).ok());
    let bold_data = pick_font(&dirs, BOLD).and_then(|p| std::fs::read(p).ok());
    if let Some(r) = regular {
        fonts.font_data.insert("pounce".into(), Arc::new(FontData::from_owned(r)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "pounce".into());
    }
    let mut bold_list = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(b) = bold_data {
        fonts.font_data.insert("pounce-bold".into(), Arc::new(FontData::from_owned(b)));
        bold_list.insert(0, "pounce-bold".into());
    }
    fonts.families.insert(bold(), bold_list);
    ctx.set_fonts(fonts);
    let mut v = egui::Visuals::dark();
    v.panel_fill = SURFACE;
    v.window_fill = SURFACE;
    v.extreme_bg_color = CANVAS;
    v.override_text_color = Some(INK);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    ctx.set_visuals(v);
}

fn labelled(r: &Response, kind: egui::Role, text: &str) { let t = text.to_string(); r.widget_info(|| WidgetInfo::labeled(kind, true, t.clone())); }

pub fn keycap_width(ui: &Ui, text: &str) -> f32 {
    ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(11.0), BODY).size().x + 12.0
}

/// A keycap (Theme.Keycap): 20 px tall, text + 12 px wide, Card fill, hairline, 4 px radius, 11 px Body text.
pub fn keycap(ui: &mut Ui, text: &str) -> Response {
    let font = egui::FontId::proportional(11.0);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, BODY);
    let (rect, r) = ui.allocate_exact_size(Vec2::new(galley.size().x + 12.0, 20.0), Sense::hover());
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(4), hex(0x17181a), Stroke::new(1.0, HAIRLINE), egui::StrokeKind::Inside);
    p.galley(rect.center() - galley.size() / 2.0, galley, BODY);
    labelled(&r, egui::Role::Label, text);
    r
}

/// A clickable's fill. Primary: white, a shade darker on hover, darker still while held. Secondary: faint white,
/// stronger on hover, strongest while held. The press shows the moment the button goes down (user 2026-11-05: make
/// clicking feel responsive).
pub fn button_fill(primary: bool, hot: bool, down: bool) -> Color32 {
    if primary { if down { hex(0xcfcfd1) } else if hot { PRESSED } else { Color32::WHITE } }
    else { Color32::from_white_alpha(if down { 42 } else if hot { 26 } else { 12 }) }
}

/// An on/off switch in `r` (36x20: blue when on, white at alpha 40 when off, white knob). The knob slides and the
/// track colour blends over 180 ms (user 2026-11-05: the switches were instant). Returns how far on it is (0..1).
pub fn draw_switch(ui: &Ui, p: &egui::Painter, r: egui::Rect, id: impl std::hash::Hash + std::fmt::Debug, on: bool) -> f32 {
    let t = ui.ctx().animate_bool_with_time(ui.scope_id().with(("switch", id)), on, 0.18);
    let k = t * t * (3.0 - 2.0 * t); // smoothstep: eases in and out
    p.rect_filled(r, CornerRadius::same((r.height() / 2.0) as u8), Color32::from_white_alpha(40).lerp_to_gamma(BLUE, k));
    let d = r.height() - 4.0;
    let x = r.left() + 2.0 + d / 2.0 + (r.width() - 4.0 - d) * k;
    p.circle_filled(egui::pos2(x, r.center().y), d / 2.0, Color32::WHITE);
    t
}

/// A pill button (PaintedForm.Button): 30 px tall, 8 px radius; primary = white fill and black text, else a faint
/// white fill (stronger on hover) with a hairline.
pub fn pill_button(ui: &mut Ui, label: &str, primary: bool) -> Response {
    let font = egui::FontId::proportional(12.5);
    let ink = if primary { Color32::BLACK } else { INK };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, ink);
    let (rect, r) = ui.allocate_exact_size(Vec2::new(galley.size().x + 28.0, 30.0), Sense::click());
    let fill = button_fill(primary, r.hovered(), r.is_pointer_button_down_on());
    let stroke = if primary { Stroke::NONE } else { Stroke::new(1.0, HAIRLINE) };
    ui.painter().rect(rect, CornerRadius::same(8), fill, stroke, egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
    if r.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    labelled(&r, egui::Role::Button, label);
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn keycap_shows_text() {
        let h = Harness::new_ui(|ui| { keycap(ui, "Ctrl"); });
        h.get_by_label("Ctrl");
    }

    #[test]
    fn pressed_shows_more_than_hover() {
        let p = [button_fill(true, false, false), button_fill(true, true, false), button_fill(true, true, true)];
        assert!(p[0].r() > p[1].r() && p[1].r() > p[2].r(), "primary darkens: {p:?}");
        let s = [button_fill(false, false, false), button_fill(false, true, false), button_fill(false, true, true)];
        assert!(s[0].a() < s[1].a() && s[1].a() < s[2].a(), "secondary brightens: {s:?}");
        assert_eq!(button_fill(true, false, true), button_fill(true, true, true), "held counts even if the pointer slid off");
    }

    #[test]
    fn switches_slide() {
        let mut h = Harness::builder().with_size(Vec2::new(100.0, 40.0)).with_step_dt(1.0 / 60.0).build_ui_state(|ui, s: &mut (bool, f32)| {
            let r = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), Vec2::new(36.0, 20.0));
            s.1 = draw_switch(ui, &ui.painter().clone(), r, "t", s.0);
        }, (false, 0.0));
        h.run();
        assert_eq!(h.state().1, 0.0);
        h.state_mut().0 = true;
        h.step();
        h.step();
        let mid = h.state().1;
        assert!(mid > 0.0 && mid < 1.0, "part-way after a frame or two: {mid}");
        h.run_steps(20);
        assert_eq!(h.state().1, 1.0, "then all the way");
    }

    #[test]
    fn pill_button_clicks() {
        let mut h = Harness::new_ui_state(|ui, n: &mut u32| { if pill_button(ui, "Install", true).clicked() { *n += 1; } }, 0);
        h.get_by_label("Install").click();
        h.run();
        assert_eq!(*h.state(), 1);
    }

    #[test]
    fn fonts_fall_back() {
        assert_eq!(pick_font(&[], REGULAR), None);
        let dir = std::env::temp_dir().join("pounce-app-test-fonts");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("segoeui.ttf"), b"x").unwrap();
        assert_eq!(pick_font(std::slice::from_ref(&dir), REGULAR), Some(dir.join("segoeui.ttf")));
        std::fs::write(dir.join("SegUIVar.ttf"), b"x").unwrap();
        assert_eq!(pick_font(std::slice::from_ref(&dir), REGULAR), Some(dir.join("SegUIVar.ttf"))); // Theme.cs order wins
    }
}
