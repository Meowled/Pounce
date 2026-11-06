//! The video editor's timeline (Timeline.cs): a Video lane (one block per kept part, its speed when not 1x, trim
//! handles at the outer ends, the selected part outlined), a Zoom lane (yellow with the wand = auto, blue = yours)
//! and an Audio lane (the waveform of what is kept; sped-up parts are silent).
//! Click to select and seek, drag to scrub, drag an outer handle to trim; drag a zoom to move it, its ends to resize
//! (applied on release: one undo step). The mouse rules are plain methods so they test without a window.
use crate::icons::{self, Glyph};
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use pounce_core::vedit::{Edit, Segment, speed_label, zoom_label};
use pounce_core::wand::Zoom;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Drag { #[default] None, Scrub, Start, End, ZoomMove, ZoomStart, ZoomEnd }

/// What the editor hears from the timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TlOut { Seek(f64), Changed }

#[derive(Clone, Copy)]
pub struct Lanes { pub track: Rect, pub video: Rect, pub zoom: Rect, pub audio: Rect }

/// Lane layout inside the timeline's rect (points): a 56 pt label column, the zoom lane 26 pt tall between the others.
pub fn lanes(r: Rect) -> Lanes {
    let label = 56.0;
    let track = Rect::from_min_size(pos2(r.left() + label + 8.0, r.top() + 6.0), vec2(r.width() - label - 22.0, r.height() - 12.0));
    let zh = 26.0;
    let lane = (track.height() - 16.0 - zh) / 2.0;
    let video = Rect::from_min_size(track.min, vec2(track.width(), lane));
    let zoom = Rect::from_min_size(pos2(track.left(), video.bottom() + 8.0), vec2(track.width(), zh));
    let audio = Rect::from_min_size(pos2(track.left(), zoom.bottom() + 8.0), vec2(track.width(), lane));
    Lanes { track, video, zoom, audio }
}

#[derive(Default)]
pub struct Timeline {
    pub playhead: f64,             // timeline ms
    pub selected: usize,           // the selected part
    pub selected_zoom: Option<usize>,
    pub peaks: Vec<f32>,
    pub source_ms: f64,
    drag: Drag,
    drag_x: f32,
    down_x: f32,
}

fn x_of(l: &Lanes, e: &Edit, tl: f64) -> f32 { l.track.left() + (tl / e.duration().max(1.0)) as f32 * l.track.width() }
fn tl_of(l: &Lanes, e: &Edit, x: f32) -> f64 { (((x - l.track.left()) / l.track.width().max(1.0)) as f64).clamp(0.0, 1.0) * e.duration() }
fn zoom_span(l: &Lanes, e: &Edit, z: &Zoom) -> (f32, f32) { (x_of(l, e, e.to_timeline(z.start)), x_of(l, e, e.to_timeline(z.end))) }

fn zoom_at(l: &Lanes, e: &Edit, x: f32) -> Option<usize> {
    // one inside a cut isn't drawn: not clickable either
    e.zooms().iter().position(|z| { let (a, b) = zoom_span(l, e, z); b - a >= 1.0 && x >= a - 4.0 && x <= b + 4.0 })
}

fn part_at(e: &Edit, tl: f64) -> usize {
    let mut t = 0.0;
    for (i, s) in e.segments().iter().enumerate() { t += s.length(); if tl < t { return i; } }
    e.segments().len() - 1
}

impl Timeline {
    pub fn new(source_ms: f64) -> Timeline { Timeline { source_ms, ..Default::default() } }

    pub fn down(&mut self, l: &Lanes, e: &Edit, p: Pos2) -> Option<TlOut> {
        self.drag_x = p.x;
        self.down_x = p.x;
        if l.zoom.contains(p) {
            self.selected_zoom = zoom_at(l, e, p.x);
            self.drag = Drag::None;
            if let Some(i) = self.selected_zoom {
                let (a, b) = zoom_span(l, e, &e.zooms()[i]);
                self.drag = if (p.x - a).abs() <= 6.0 { Drag::ZoomStart } else if (p.x - b).abs() <= 6.0 { Drag::ZoomEnd } else { Drag::ZoomMove };
            }
            return Some(TlOut::Seek(tl_of(l, e, p.x)));
        }
        self.selected_zoom = None;
        let on_video = l.video.expand2(vec2(0.0, 6.0)).contains(p);
        self.drag = if on_video && (p.x - x_of(l, e, 0.0)).abs() <= 8.0 { Drag::Start }
            else if on_video && (p.x - x_of(l, e, e.duration())).abs() <= 8.0 { Drag::End } else { Drag::Scrub };
        if self.drag != Drag::Scrub { return None; }
        self.selected = part_at(e, tl_of(l, e, p.x));
        Some(TlOut::Seek(tl_of(l, e, p.x)))
    }

    pub fn moved(&mut self, l: &Lanes, e: &Edit, p: Pos2) -> Option<TlOut> {
        if self.drag == Drag::None { return None; }
        self.drag_x = p.x;
        (self.drag == Drag::Scrub).then(|| TlOut::Seek(tl_of(l, e, p.x)))
    }

    pub fn up(&mut self, l: &Lanes, e: &mut Edit) -> Option<TlOut> {
        let drag = std::mem::take(&mut self.drag);
        let changed = match drag {
            Drag::Start | Drag::End => {
                // the timeline distance dragged, converted to source time at that part's speed
                let start = drag == Drag::Start;
                let delta = tl_of(l, e, self.drag_x) - if start { 0.0 } else { e.duration() };
                let part = if start { e.segments()[0] } else { *e.segments().last().unwrap() };
                let src = if start { part.start } else { part.end } + (delta * part.speed).round() as i64;
                if start { e.trim_start(src) } else { e.trim_end(src) }
            }
            Drag::ZoomMove | Drag::ZoomStart | Drag::ZoomEnd if self.drag_x != self.down_x => {
                let i = self.selected_zoom.filter(|&i| i < e.zooms().len())?;
                // the timeline distance dragged, back to source ms; a move keeps the zoom's length
                let z = e.zooms()[i];
                let d = tl_of(l, e, self.drag_x) - tl_of(l, e, self.down_x);
                let src = |at: i64| e.to_source(e.to_timeline(at) + d).1;
                let (s, en) = (src(z.start), src(z.end));
                match drag {
                    Drag::ZoomStart => e.move_zoom(i, s, z.end),
                    Drag::ZoomEnd => e.move_zoom(i, z.start, en),
                    _ => e.shift_zoom(i, s), // rests against a neighbour, same length
                }
            }
            _ => false,
        };
        changed.then_some(TlOut::Changed)
    }

    /// The cursor for a hover at `p`.
    fn cursor(&self, l: &Lanes, e: &Edit, p: Pos2) -> egui::CursorIcon {
        let over = if l.zoom.contains(p) { zoom_at(l, e, p.x) } else { None };
        let edge = over.is_some_and(|i| { let (a, b) = zoom_span(l, e, &e.zooms()[i]); (p.x - a).abs() <= 6.0 || (p.x - b).abs() <= 6.0 });
        let handle = !l.zoom.contains(p) && ((p.x - x_of(l, e, 0.0)).abs() <= 8.0 || (p.x - x_of(l, e, e.duration())).abs() <= 8.0);
        if matches!(self.drag, Drag::Start | Drag::End | Drag::ZoomStart | Drag::ZoomEnd) || edge || handle { egui::CursorIcon::ResizeHorizontal }
        else if self.drag == Drag::ZoomMove || over.is_some() { egui::CursorIcon::AllScroll } else { egui::CursorIcon::PointingHand }
    }
}

/// Draws the timeline into `rect` and feeds it the mouse.
pub fn timeline_ui(ui: &mut Ui, rect: Rect, tl: &mut Timeline, e: &mut Edit) -> Option<TlOut> {
    let l = lanes(rect);
    let resp = ui.interact(rect, ui.scope_id().with("timeline"), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "timeline"));
    let mut out = None;
    if let Some(p) = resp.hover_pos() { ui.ctx().set_cursor_icon(tl.cursor(&l, e, p)); }
    // a drag starts only after the pointer has moved a few points: grab where the button went down
    let down_at = if resp.drag_started() { ui.input(|i| i.pointer.press_origin()) } else if resp.clicked() { resp.interact_pointer_pos() } else { None };
    if let Some(p) = down_at { out = tl.down(&l, e, p); }
    if resp.dragged() && let Some(p) = resp.interact_pointer_pos() { out = tl.moved(&l, e, p).or(out); }
    if resp.drag_stopped() || resp.clicked() { out = tl.up(&l, e).or(out); }

    let pa = ui.painter_at(rect);
    tl.selected = tl.selected.min(e.segments().len() - 1);
    for (name, lane) in [("Video", l.video), ("Zoom", l.zoom), ("Audio", l.audio)] {
        pa.text(pos2(rect.left() + 8.0, lane.center().y), egui::Align2::LEFT_CENTER, name, FontId::proportional(11.0), theme::ASH);
        pa.rect(lane, CornerRadius::same(5), theme::CARD, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    }
    // video lane: one block per kept part; the audio lane under it
    let n = e.segments().len();
    let mut t = 0.0;
    for (i, seg) in e.segments().iter().enumerate() {
        let x0 = x_of(&l, e, t) + if i > 0 { 1.5 } else { 0.0 };
        let x1 = x_of(&l, e, t + seg.length()) - if i + 1 < n { 1.5 } else { 0.0 };
        let block = Rect::from_min_size(pos2(x0, l.video.top() + 2.0), vec2((x1 - x0).max(1.0), l.video.height() - 4.0));
        let sel = i == tl.selected && tl.selected_zoom.is_none();
        pa.rect(block, CornerRadius::same(4), Color32::from_rgb(58, 60, 64), if sel { Stroke::new(1.0, theme::INK) } else { Stroke::NONE }, egui::StrokeKind::Inside);
        if seg.speed != 1.0 && block.width() > 30.0 {
            icons::paint(&pa, Glyph::Speed, Rect::from_min_size(pos2(block.left() + 6.0, block.center().y - 5.5), vec2(11.0, 11.0)), theme::BODY);
            pa.text(pos2(block.left() + 20.0, block.center().y), egui::Align2::LEFT_CENTER, speed_label(seg.speed), FontId::proportional(11.0), theme::BODY);
        }
        wave(&pa, &l, tl, e, seg, i == 0, x0, x1);
        t += seg.length();
    }
    zooms(ui, &pa, &l, tl, e);
    // trim handles at the outer ends (a ghost follows the mouse while dragging)
    let hs = if tl.drag == Drag::Start { tl.drag_x } else { x_of(&l, e, 0.0) };
    let he = if tl.drag == Drag::End { tl.drag_x } else { x_of(&l, e, e.duration()) };
    for x in [hs, he] { pa.rect_filled(Rect::from_min_size(pos2(x - 3.0, l.video.top() - 3.0), vec2(6.0, l.video.height() + 6.0)), CornerRadius::same(3), Color32::WHITE); }
    let px = x_of(&l, e, tl.playhead);
    pa.line_segment([pos2(px, l.track.top()), pos2(px, l.track.bottom())], Stroke::new(2.0, theme::BLUE));
    out
}

/// Readable ink on an accent: luma > 150 gives black.
fn ink_on(c: Color32) -> Color32 { if 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32 > 150.0 { Color32::BLACK } else { Color32::WHITE } }

// zoom lane: auto zooms yellow with the wand, yours blue; the one being dragged follows the mouse
fn zooms(ui: &Ui, pa: &egui::Painter, l: &Lanes, tl: &Timeline, e: &Edit) {
    let dx = tl.drag_x - tl.down_x;
    for (i, z) in e.zooms().iter().enumerate() {
        let (mut x0, mut x1) = zoom_span(l, e, z);
        let sel = tl.selected_zoom == Some(i);
        if sel && matches!(tl.drag, Drag::ZoomMove | Drag::ZoomStart) { x0 += dx; }
        if sel && matches!(tl.drag, Drag::ZoomMove | Drag::ZoomEnd) { x1 += dx; }
        if x1 - x0 < 1.0 { continue; } // inside a cut
        let block = Rect::from_min_max(pos2(x0, l.zoom.top() + 3.0), pos2(x1, l.zoom.bottom() - 3.0));
        let fill = if z.auto { theme::YELLOW } else { theme::BLUE };
        let ink = ink_on(fill);
        let shown = if sel { fill } else { Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 200) };
        pa.rect(block, CornerRadius::same(4), shown, if sel { Stroke::new(1.0, Color32::WHITE) } else { Stroke::NONE }, egui::StrokeKind::Inside);
        let mut tx = block.left() + 6.0;
        if z.auto && block.width() > 34.0 { icons::paint(pa, Glyph::Wand, Rect::from_min_size(pos2(tx, block.center().y - 5.5), vec2(11.0, 11.0)), ink); tx += 14.0; }
        if block.right() - tx > 26.0 {
            pa.text(pos2(tx, block.center().y), egui::Align2::LEFT_CENTER, zoom_label(z.scale), theme::bold_font(ui, 10.5), ink);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn wave(pa: &egui::Painter, l: &Lanes, tl: &Timeline, e: &Edit, seg: &Segment, first: bool, x0: f32, x1: f32) {
    let (mid, half) = (l.audio.center().y, l.audio.height() / 2.0 - 4.0);
    if tl.peaks.is_empty() {
        if first { pa.text(pos2(l.audio.left() + 10.0, mid), egui::Align2::LEFT_CENTER, "No sound in this recording", FontId::proportional(11.0), theme::ASH); }
        return;
    }
    if seg.speed != 1.0 { pa.line_segment([pos2(x0 + 2.0, mid), pos2(x1 - 2.0, mid)], Stroke::new(1.5, theme::STONE)); return; }
    let stroke = Stroke::new(1.5, Color32::from_rgba_unmultiplied(theme::GREEN.r(), theme::GREEN.g(), theme::GREEN.b(), 200));
    let n = tl.peaks.len();
    let mut x = x0 + 1.0;
    while x < x1 {
        let src = seg.start as f64 + ((x - x0) / (x1 - x0).max(1.0)) as f64 * (seg.end - seg.start) as f64;
        let b = ((src / tl.source_ms.max(1.0)) * n as f64).clamp(0.0, (n - 1) as f64) as usize;
        let a = (tl.peaks[b] * half).max(1.0);
        pa.line_segment([pos2(x, mid - a), pos2(x, mid + a)], stroke);
        x += 3.0;
    }
    let _ = e;
}

#[cfg(test)]
mod tests {
    use super::*;

    // 1000 pt wide: the track runs x 64..986 (922 pt) for 10 s
    #[test]
    fn a_real_drag_grabs_where_the_button_went_down() {
        use egui_kittest::Harness;
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 128.0));
        let mut h = Harness::builder().with_size(vec2(1000.0, 128.0)).build_ui_state(|ui, s: &mut (Timeline, Edit)| {
            let (tl, e) = s;
            timeline_ui(ui, r, tl, e);
        }, (Timeline::new(10_000.0), Edit::new(10_000)));
        let l = lanes(r);
        let start = pos2(l.track.left() + 1.0, l.video.center().y); // on the start handle
        let mods = egui::Modifiers::NONE;
        h.event(egui::Event::PointerMoved(start));
        h.run();
        h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: mods });
        h.run();
        let one_s = l.track.width() * 0.1 - 1.0; // the handle lands 1 s in (it was grabbed 1 pt right of it)
        for dx in [10.0, 40.0, one_s] { h.event(egui::Event::PointerMoved(start + vec2(dx, 0.0))); h.run(); }
        h.event(egui::Event::PointerButton { pos: start + vec2(one_s, 0.0), button: egui::PointerButton::Primary, pressed: false, modifiers: mods });
        h.run();
        let trimmed = h.state().1.segments()[0].start;
        assert!((990..=1010).contains(&trimmed), "dragging the handle ~1 s trims ~1 s, got {trimmed}");
    }

    fn setup() -> (Lanes, Edit, Timeline) {
        (lanes(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 128.0))), Edit::new(10_000), Timeline::new(10_000.0))
    }
    fn ms(o: Option<TlOut>) -> Option<i64> { match o { Some(TlOut::Seek(t)) => Some(t.round() as i64), _ => None } }
    fn at(l: &Lanes, lane: Rect, ms: f64) -> Pos2 { pos2(l.track.left() + (ms / 10_000.0) as f32 * l.track.width(), lane.center().y) }

    #[test]
    fn layout() {
        let l = lanes(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 128.0)));
        assert_eq!(l.zoom.height(), 26.0);
        assert_eq!((l.video.height(), l.audio.height()), (37.0, 37.0));
        assert_eq!(l.track.left(), 64.0);
    }

    #[test]
    fn click_selects_the_part_and_seeks() {
        let (l, mut e, mut tl) = setup();
        e.split(4000.0);
        assert_eq!(ms(tl.down(&l, &e, at(&l, l.video, 6000.0))), Some(6000));
        assert_eq!(tl.selected, 1);
        assert_eq!(tl.up(&l, &mut e), None, "a click changes nothing");
        assert_eq!(ms(tl.down(&l, &e, at(&l, l.audio, 2000.0))), Some(2000), "scrubbing works on any lane");
        assert_eq!(ms(tl.moved(&l, &e, at(&l, l.audio, 3000.0))), Some(3000), "dragging keeps seeking");
        assert_eq!(tl.selected, 0);
    }

    #[test]
    fn dragging_the_start_trims_at_the_parts_speed() {
        let (l, mut e, mut tl) = setup();
        e.set_speed(0, 2.0); // 10 s of source in 5 s of timeline
        assert_eq!(tl.down(&l, &e, at(&l, l.video, 0.0)), None, "the handle grabs, no seek");
        tl.moved(&l, &e, pos2(l.track.left() + l.track.width() * 0.2, l.video.center().y)); // 1 s of timeline
        assert_eq!(tl.up(&l, &mut e), Some(TlOut::Changed));
        assert_eq!(e.segments()[0].start, 2000, "1 s of timeline at 2x is 2 s of source");
    }

    #[test]
    fn zooms_select_move_resize() {
        let (l, mut e, mut tl) = setup();
        e.add_zoom(2000, 4000, 1.5);
        assert_eq!(ms(tl.down(&l, &e, at(&l, l.zoom, 3000.0))), Some(3000));
        assert_eq!(tl.selected_zoom, Some(0));
        tl.moved(&l, &e, at(&l, l.zoom, 4000.0));
        assert_eq!(tl.up(&l, &mut e), Some(TlOut::Changed));
        assert_eq!((e.zooms()[0].start, e.zooms()[0].end), (3000, 5000), "a move keeps the length");
        tl.down(&l, &e, at(&l, l.zoom, 5000.0)); // the end edge
        tl.moved(&l, &e, at(&l, l.zoom, 6000.0));
        assert_eq!(tl.up(&l, &mut e), Some(TlOut::Changed));
        assert_eq!((e.zooms()[0].start, e.zooms()[0].end), (3000, 6000), "the edge resizes");
        tl.down(&l, &e, at(&l, l.zoom, 4500.0));
        assert_eq!(tl.up(&l, &mut e), None, "released without moving: nothing");
        tl.down(&l, &e, at(&l, l.video, 4500.0));
        assert_eq!(tl.selected_zoom, None, "elsewhere clears the zoom selection");
    }

    #[test]
    fn a_zoom_inside_a_cut_is_not_clickable() {
        let (l, mut e, mut tl) = setup();
        e.add_zoom(4200, 4900, 1.5);
        e.split(4000.0); e.split(5000.0); e.delete(1);
        tl.down(&l, &e, pos2(x_of(&l, &e, 4000.0), l.zoom.center().y));
        assert_eq!(tl.selected_zoom, None);
    }
}
