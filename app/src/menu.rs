//! The tray menu, drawn in egui in the C# DarkRenderer style: Surface background, hairline border and separators,
//! Card for the hovered item (text turns white), a white tick on a soft green chip for checked items.
use crate::geom::RectI;
use crate::shell::KeyState;
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Rect, Sense, Stroke, Ui, Vec2, WidgetInfo, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuPick { StopRecording, TogglePanel, CaptureRegion, CaptureIn3, CaptureScreen, EditCopied, RecordGif, RecordVideo, Preferences, OpenFolder, Exit }

/// What the menu shows right now.
#[derive(Clone, Debug, Default)]
pub struct MenuModel {
    /// One per shortcut: (label, combo, working).
    pub status: Vec<(String, String, KeyState)>,
    pub panel_on: bool,
    pub recording: bool,
    /// Shortcut text shown right of Capture region, Record GIF, Record video.
    pub keys: [String; 3],
}

enum Row { Item(&'static str, Option<MenuPick>, Option<usize>), Status(usize), Check, Sep }

fn rows(m: &MenuModel) -> Vec<Row> {
    let mut r = Vec::new();
    if m.recording { r.push(Row::Item("Stop recording", Some(MenuPick::StopRecording), None)); }
    for i in 0..m.status.len() { r.push(Row::Status(i)); }
    r.push(Row::Check);
    r.push(Row::Sep);
    r.push(Row::Item("Capture region", Some(MenuPick::CaptureRegion), Some(0)));
    r.push(Row::Item("Capture in 3 seconds", Some(MenuPick::CaptureIn3), None));
    r.push(Row::Item("Capture this screen", Some(MenuPick::CaptureScreen), None));
    r.push(Row::Item("Edit copied image", Some(MenuPick::EditCopied), None));
    r.push(Row::Sep);
    r.push(Row::Item("Record GIF", Some(MenuPick::RecordGif), Some(1)));
    r.push(Row::Item("Record video", Some(MenuPick::RecordVideo), Some(2)));
    r.push(Row::Sep);
    r.push(Row::Item("Preferences…", Some(MenuPick::Preferences), None));
    r.push(Row::Item("Open captures folder", Some(MenuPick::OpenFolder), None));
    r.push(Row::Item("Exit", Some(MenuPick::Exit), None));
    r
}

const ROW: f32 = 24.0;
const SEP: f32 = 9.0;
const WIDTH: f32 = 330.0;
const PAD: f32 = 3.0;

/// The menu's size in points.
pub fn menu_size(m: &MenuModel) -> Vec2 {
    let h: f32 = rows(m).iter().map(|r| if matches!(r, Row::Sep) { SEP } else { ROW }).sum();
    vec2(WIDTH, h + 2.0 * PAD)
}

/// The status line text (Program.cs ShowHotkeyState).
pub fn status_text(label: &str, combo: &str, state: KeyState) -> String {
    format!("● {label}  {combo}") + match state { KeyState::Ready => "", KeyState::Taken => "  taken by another app (retrying)", KeyState::Off => "  off in dev builds" }
}

/// Where the menu opens: bottom-right corner at the cursor, kept inside that monitor's work area.
pub fn menu_rect(cursor: (i32, i32), size: (i32, i32), work: RectI) -> RectI {
    let l = (cursor.0 - size.0).clamp(work.l, (work.r - size.0).max(work.l));
    let t = (cursor.1 - size.1).clamp(work.t, (work.b - size.1).max(work.t));
    RectI { l, t, r: l + size.0, b: t + size.1 }
}

fn tick_chip(p: &egui::Painter, r: Rect) {
    let r = r.shrink(1.0);
    p.rect(r, CornerRadius::same(4), theme::GREEN.gamma_multiply(60.0 / 255.0), Stroke::new(1.0, theme::GREEN.gamma_multiply(140.0 / 255.0)), egui::StrokeKind::Inside);
    let pt = |fx: f32, fy: f32| pos2(r.left() + r.width() * fx, r.top() + r.height() * fy);
    p.add(egui::Shape::line(vec![pt(0.25, 0.52), pt(0.43, 0.7), pt(0.76, 0.32)], Stroke::new((r.width() / 9.0).max(1.5), Color32::WHITE)));
}

/// Draws the menu into the whole `ui`; returns the clicked item.
pub fn menu_ui(ui: &mut Ui, m: &MenuModel) -> Option<MenuPick> {
    let full = ui.max_rect();
    let p = ui.painter().clone();
    p.rect(full, CornerRadius::ZERO, theme::SURFACE, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    let font = egui::FontId::proportional(12.0);
    let mut y = full.top() + PAD;
    let mut pick = None;
    for (i, row) in rows(m).into_iter().enumerate() {
        if let Row::Sep = row {
            p.hline(full.left() + 28.0..=full.right() - 4.0, y + SEP / 2.0, Stroke::new(1.0, theme::HAIRLINE));
            y += SEP;
            continue;
        }
        let rect = Rect::from_min_size(pos2(full.left() + PAD, y), vec2(full.width() - 2.0 * PAD, ROW));
        y += ROW;
        let (text, color, action, key, checked) = match &row {
            Row::Item(t, a, k) => (t.to_string(), if *a == Some(MenuPick::StopRecording) { theme::RED } else { theme::INK }, *a, k.map(|k| m.keys[k].clone()), false),
            Row::Status(s) => { let (l, c, state) = &m.status[*s]; (status_text(l, c, *state), if *state == KeyState::Ready { theme::GREEN } else { theme::YELLOW }, None, None, false) }
            Row::Check => ("Show capture panel".to_string(), theme::INK, Some(MenuPick::TogglePanel), None, m.panel_on),
            Row::Sep => unreachable!(),
        };
        let r = ui.interact(rect, ui.scope_id().with(("menu-row", i)), Sense::click());
        let t = text.clone();
        r.widget_info(|| WidgetInfo::labeled(egui::Role::MenuItem, true, t.clone()));
        if r.hovered() || r.is_pointer_button_down_on() { p.rect(rect, CornerRadius::ZERO, if r.is_pointer_button_down_on() { Color32::from_rgb(0x1e, 0x1f, 0x22) } else { theme::CARD }, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside); }
        if checked { tick_chip(&p, Rect::from_center_size(pos2(rect.left() + 12.0, rect.center().y), vec2(16.0, 16.0))); }
        let ink = if r.hovered() { Color32::WHITE } else { color };
        // the status dot is drawn, not typed: no font has to carry U+25CF
        let shown = match text.strip_prefix("● ") {
            Some(rest) => { p.circle_filled(pos2(rect.left() + 31.0, rect.center().y), 3.5, ink); (rest.to_string(), 40.0) }
            None => (text.clone(), 28.0),
        };
        p.text(pos2(rect.left() + shown.1, rect.center().y), egui::Align2::LEFT_CENTER, &shown.0, font.clone(), ink);
        if let Some(k) = key.filter(|k| !k.is_empty()) {
            p.text(pos2(rect.right() - 10.0, rect.center().y), egui::Align2::RIGHT_CENTER, k, font.clone(), if r.hovered() { Color32::WHITE } else { theme::MUTE });
        }
        if r.clicked() { pick = action; }
    }
    pick
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    fn model(ok: bool) -> MenuModel {
        MenuModel {
            status: vec![("Screenshot".into(), "Ctrl+Shift+S".into(), if ok { KeyState::Ready } else { KeyState::Taken }), ("Record GIF".into(), "Ctrl+Shift+G".into(), KeyState::Ready), ("Record video".into(), "Ctrl+Shift+Alt+R".into(), KeyState::Ready)],
            panel_on: true, recording: false, keys: ["Ctrl+Shift+S".into(), "Ctrl+Shift+G".into(), "Ctrl+Shift+Alt+R".into()],
        }
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_menu() { let m = model(true); crate::testutil::shot(&mut Harness::builder().with_size(menu_size(&m)).build_ui(move |ui| { menu_ui(ui, &m); }), "tray-menu"); }

    #[test]
    fn menu_items_in_order() {
        let m = model(true);
        let h = Harness::builder().with_size(menu_size(&m)).build_ui(|ui| { menu_ui(ui, &m); });
        let labels: Vec<String> = h.root().children_recursive().filter_map(|n| n.accesskit_node().label()).collect();
        assert_eq!(labels, [
            "● Screenshot  Ctrl+Shift+S", "● Record GIF  Ctrl+Shift+G", "● Record video  Ctrl+Shift+Alt+R", "Show capture panel",
            "Capture region", "Capture in 3 seconds", "Capture this screen", "Edit copied image",
            "Record GIF", "Record video", "Preferences…", "Open captures folder", "Exit",
        ]);
    }

    #[test]
    fn status_line_texts() {
        assert_eq!(status_text("Screenshot", "Ctrl+Shift+S", KeyState::Ready), "● Screenshot  Ctrl+Shift+S");
        assert_eq!(status_text("Screenshot", "Ctrl+Shift+S", KeyState::Taken), "● Screenshot  Ctrl+Shift+S  taken by another app (retrying)");
        assert_eq!(status_text("Screenshot", "Ctrl+Shift+S", KeyState::Off), "● Screenshot  Ctrl+Shift+S  off in dev builds");
        let m = model(false);
        let h = Harness::builder().with_size(menu_size(&m)).build_ui(|ui| { menu_ui(ui, &m); });
        h.get_by_label("● Screenshot  Ctrl+Shift+S  taken by another app (retrying)");
    }

    #[test]
    fn clicks_pick() {
        let m = model(true);
        let mut h = Harness::builder().with_size(menu_size(&m)).build_ui_state(|ui, p: &mut Option<MenuPick>| { if let Some(x) = menu_ui(ui, &m) { *p = Some(x); } }, None);
        h.get_by_label("Capture this screen").click();
        h.run();
        assert_eq!(*h.state(), Some(MenuPick::CaptureScreen));
        h.get_by_label("● Record GIF  Ctrl+Shift+G").click();
        h.run();
        assert_eq!(*h.state(), Some(MenuPick::CaptureScreen), "status lines do nothing");
    }

    #[test]
    fn stop_recording_only_while_recording() {
        let mut m = model(true);
        m.recording = true;
        let h = Harness::builder().with_size(menu_size(&m)).build_ui(|ui| { menu_ui(ui, &m); });
        h.get_by_label("Stop recording");
    }

    #[test]
    fn menu_rect_stays_on_screen() {
        let work = RectI { l: 0, t: 0, r: 3840, b: 2080 };
        assert_eq!(menu_rect((3700, 2100), (300, 400), work), RectI { l: 3400, t: 1680, r: 3700, b: 2080 });
        assert_eq!(menu_rect((100, 100), (300, 400), work), RectI { l: 0, t: 0, r: 300, b: 400 });
    }
}
