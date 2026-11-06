//! The recording bar (Recording.cs RecordingBar): a floating pill next to the recorded area: dot, timer, Pause,
//! Stop, mic (video), discard. Never in the recording (the window is excluded from capture). Sizes in points.
use crate::geom::RectI;
use crate::icons::{self, Glyph};
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, FontId, Rect, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarAction { Pause, Stop, Mic, Discard }

#[derive(Clone, Copy, Debug, Default)]
pub struct BarState { pub paused: bool, pub mic: bool, pub video: bool, pub elapsed_ms: i64, pub blink_off: bool }

const PAD: f32 = 16.0;
const DOT: f32 = 18.0;
const CLOCK: f32 = 52.0;
const GAP: f32 = 6.0;
const ICON_PILL: f32 = 28.0;
const LABEL_PAD: f32 = 40.0;

fn text_w(ui: &Ui, s: &str) -> f32 { ui.painter().layout_no_wrap(s.to_string(), FontId::proportional(12.0), Color32::WHITE).size().x }

/// The bar's width in points (sized to its content).
pub fn bar_width(ui: &Ui, st: &BarState) -> f32 {
    let label = |t: &str| text_w(ui, t) + LABEL_PAD;
    let mut w = PAD + DOT + CLOCK + label(if st.paused { "Resume" } else { "Pause" }) + GAP + label("Stop") + GAP + ICON_PILL;
    if st.video { w += GAP + ICON_PILL; }
    w + PAD
}

/// 8·S below the area, or above it when there's no room, or inside at the bottom (a full-screen area); centred on
/// the area and kept inside its monitor's work area. Physical pixels.
pub fn bar_rect(area: RectI, work: RectI, size: (i32, i32), s: f32) -> RectI {
    let gap = (8.0 * s) as i32;
    let y = if area.b + gap + size.1 <= work.b { area.b + gap }
        else if area.t - gap - size.1 >= work.t { area.t - gap - size.1 }
        else { area.b - gap - size.1 };
    let x = (area.l + (area.w() - size.0) / 2).clamp(work.l + gap, (work.r - gap - size.0).max(work.l + gap));
    let y = y.clamp(work.t, (work.b - size.1).max(work.t));
    RectI { l: x, t: y, r: x + size.0, b: y + size.1 }
}

/// The hover tip's window: above the button, centred on it; `text_w` in points. Physical pixels.
pub fn tip_rect(button: RectI, text_w: f32, s: f32) -> RectI {
    let (w, h) = (((text_w + 20.0) * s) as i32, (26.0 * s) as i32);
    let (x, y) = (button.l + (button.w() - w) / 2, button.t - h - (8.0 * s) as i32);
    RectI { l: x, t: y, r: x + w, b: y + h }
}

/// `mm:ss` of the recorded time.
pub fn clock(ms: i64) -> String { let s = ms.max(0) / 1000; format!("{:02}:{:02}", s / 60, s % 60) }

/// Draws the bar into the whole `ui`. Returns a click and the hovered button's (tip, rect) for the tip window.
pub fn bar_ui(ui: &mut Ui, st: &BarState) -> (Option<BarAction>, Option<(&'static str, Rect)>) {
    let full = ui.max_rect();
    let p = ui.painter().clone();
    let h = full.height();
    p.rect(full, CornerRadius::same((h / 2.0) as u8), theme::SURFACE, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    let (mut x, cy) = (full.left() + PAD, full.center().y);
    if !(st.paused && st.blink_off) { p.circle_filled(pos2(x + 5.0, cy), 5.0, if st.paused { theme::YELLOW } else { theme::RED }); }
    x += DOT;
    p.text(pos2(x, cy), egui::Align2::LEFT_CENTER, clock(st.elapsed_ms), theme::bold_font(ui, 13.0), theme::INK);
    x += CLOCK;
    let (mut action, mut tip) = (None, None);
    let pause_label = if st.paused { "Resume" } else { "Pause" };
    let mut pill = |ui: &mut Ui, x: &mut f32, label: Option<&'static str>, glyph: Glyph, fill: Color32, ink: Color32, tip_text: &'static str, act: BarAction| {
        let w = label.map_or(ICON_PILL, |l| text_w(ui, l) + LABEL_PAD);
        let r = Rect::from_min_size(pos2(*x, cy - 14.0), vec2(w, 28.0));
        let resp = ui.interact(r, ui.scope_id().with(tip_text), Sense::click());
        let name = label.unwrap_or(tip_text);
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, name));
        let hot = resp.hovered();
        if hot { tip = Some((tip_text, r)); ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
        // a hovered pill lightens 25%, a held one 40%
        let fill = if resp.is_pointer_button_down_on() { fill.lerp_to_gamma(Color32::WHITE, 0.4) } else if hot { fill.lerp_to_gamma(Color32::WHITE, 0.25) } else { fill };
        p.rect(r, CornerRadius::same(14), fill, if fill == theme::RED { Stroke::NONE } else { Stroke::new(1.0, theme::HAIRLINE) }, egui::StrokeKind::Inside);
        let icon = 14.0;
        let ix = if label.is_none() { r.left() + (w - icon) / 2.0 } else { r.left() + 12.0 };
        icons::paint(&p, glyph, Rect::from_min_size(pos2(ix, cy - icon / 2.0), vec2(icon, icon)), ink);
        if let Some(l) = label { p.text(pos2(ix + icon + 6.0, cy), egui::Align2::LEFT_CENTER, l, FontId::proportional(12.0), ink); }
        if resp.clicked() { action = Some(act); }
        *x += w + GAP;
    };
    pill(ui, &mut x, Some(pause_label), if st.paused { Glyph::Play } else { Glyph::Pause }, theme::CARD, theme::INK, if st.paused { "Resume" } else { "Pause" }, BarAction::Pause);
    pill(ui, &mut x, Some("Stop"), Glyph::Stop, theme::RED, Color32::BLACK, "Stop and save", BarAction::Stop);
    if st.video {
        pill(ui, &mut x, None, if st.mic { Glyph::Mic } else { Glyph::MicOff }, theme::CARD, if st.mic { theme::INK } else { theme::MUTE }, if st.mic { "Mute mic" } else { "Unmute mic" }, BarAction::Mic);
    }
    pill(ui, &mut x, None, Glyph::Discard, theme::CARD, theme::BODY, "Throw this recording away", BarAction::Discard);
    (action, tip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn tip_rect_sits_above_its_button() {
        // 26·S tall, 8·S above the button, centred on it, as wide as the text + 20·S (C# TipWindow.ShowAbove)
        let button = RectI { l: 500, t: 700, r: 560, b: 742 };
        assert_eq!(tip_rect(button, 80.0, 1.5), RectI { l: 455, t: 649, r: 605, b: 688 });
    }

    #[test]
    fn bar_rect_rules() {
        let work = RectI { l: 0, t: 0, r: 1920, b: 1040 };
        let area = RectI { l: 100, t: 100, r: 900, b: 600 };
        assert_eq!(bar_rect(area, work, (300, 44), 1.0), RectI { l: 350, t: 608, r: 650, b: 652 }, "below, centred");
        let low = RectI { l: 100, t: 400, r: 900, b: 1020 };
        assert_eq!(bar_rect(low, work, (300, 44), 1.0).t, 400 - 8 - 44, "above when there's no room below");
        let full = RectI { l: 0, t: 0, r: 1920, b: 1040 };
        assert_eq!(bar_rect(full, work, (300, 44), 1.0).b, 1040 - 8, "inside at the bottom for a full screen");
        assert_eq!(bar_rect(RectI { l: 0, t: 100, r: 200, b: 300 }, work, (300, 44), 1.0).l, 8, "kept on the screen");
    }

    #[test]
    fn clock_text() { assert_eq!(clock(0), "00:00"); assert_eq!(clock(83_900), "01:23"); }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_bar() {
        let st = BarState { video: true, mic: true, elapsed_ms: 83_000, ..Default::default() };
        crate::testutil::shot(&mut Harness::builder().with_size(vec2(400.0, 44.0)).build_ui(move |ui| { bar_ui(ui, &st); }), "recording-bar");
    }

    #[test]
    fn bar_contents_and_tips() {
        let video = BarState { video: true, mic: true, ..Default::default() };
        let mut h = Harness::builder().with_size(vec2(400.0, 44.0)).build_ui_state(|ui, s: &mut (BarState, Option<BarAction>)| {
            if let (Some(a), _) = bar_ui(ui, &s.0) { s.1 = Some(a); }
        }, (video, None));
        h.get_by_label("Pause");
        h.get_by_label("Stop");
        h.get_by_label("Mute mic");
        h.get_by_label("Throw this recording away");
        h.get_by_label("Stop").click();
        h.run();
        assert_eq!(h.state().1, Some(BarAction::Stop));
        let gif = Harness::builder().with_size(vec2(400.0, 44.0)).build_ui(|ui| { bar_ui(ui, &BarState { paused: true, ..Default::default() }); });
        gif.get_by_label("Resume");
        assert!(gif.query_by_label("Mute mic").is_none() && gif.query_by_label("Unmute mic").is_none(), "no mic on a GIF");
    }
}
