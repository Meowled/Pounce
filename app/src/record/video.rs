//! The video editor (VideoEditor.cs): preview with sound, a toolbar (play, split, speed, delete, auto-zoom, add zoom,
//! undo, redo), the timeline (video, zoom and audio lanes) and a side panel for the look (background, cursor, zoom
//! depth). Playback follows the edit: cut parts are skipped, each part plays at its speed (sped-up parts are muted).
//! Copy / Save GIF / Export MP4 export the edit; closing without any export asks first, and waits for a running one.
use super::gif::{Preview, button, discard_question, text_w};
use super::timeline::{TlOut, Timeline, timeline_ui};
use crate::icons::Glyph;
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, FontId, Key, Rect, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use pounce_core::vedit::{Edit, Look, Segment, ZOOM_SCALES, SPEEDS, clock, speed_label, zoom_label};
use pounce_core::wand::{self, CursorPoint, Zoom};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind { CopyMp4, SaveGif, ExportMp4 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoOut { Export(ExportKind), Close }

/// What an editor export draws: the kept parts, the zooms that show, the look.
pub struct EditorExport { pub segments: Vec<Segment>, pub zooms: Vec<Zoom>, pub look: Look }

pub struct VideoState {
    pub edit: Edit,
    pub tl: Timeline,
    pub look: Look,
    pub running: Option<ExportKind>,
    pub exported_any: bool,
    pub confirm: bool,
    close_when_done: bool,
    applied: Option<usize>, // the part whose speed the player is set to
    telemetry: Vec<CursorPoint>,
    duration_ms: i64,
    started: bool,
}

impl VideoState {
    /// With no zooms yet, the wand plans them; that first plan is where the edit starts, not a step to undo.
    pub fn new(duration_ms: f64, telemetry: Vec<CursorPoint>) -> VideoState {
        let mut st = VideoState { edit: Edit::new(duration_ms as i64), tl: Timeline::new(duration_ms), look: Look::DEFAULT, running: None,
            exported_any: false, confirm: false, close_when_done: false, applied: None, telemetry, duration_ms: duration_ms as i64, started: false };
        if st.edit.zooms().is_empty() { st.run_wand(); st.edit.clear_history(); }
        st
    }

    pub fn export(&self) -> EditorExport { EditorExport { segments: self.edit.segments().to_vec(), zooms: self.edit.shown_zooms(), look: self.look } }

    /// On show: the first part's start, its speed, the projection.
    pub fn start(&mut self, p: &mut dyn Preview) {
        if self.started { return; }
        self.started = true;
        p.seek(self.edit.segments()[0].start as f64);
        self.apply(p, 0);
        self.project(p);
    }

    // the preview draws what export will: the zooms and the look
    fn project(&self, p: &mut dyn Preview) { p.set_project(&self.edit.shown_zooms(), self.look); }

    fn changed(&mut self, p: &mut dyn Preview) {
        self.applied = None;
        self.tl.selected_zoom = self.tl.selected_zoom.filter(|&z| z < self.edit.zooms().len());
        self.project(p);
    }

    fn run_wand(&mut self) {
        let yours: Vec<Zoom> = self.edit.zooms().iter().copied().filter(|z| !z.auto).collect();
        self.edit.replace_auto_zooms(&wand::auto_zooms(&self.telemetry, self.duration_ms, &yours, 0));
    }

    /// Every 15 ms (skipped by the caller while a snip is open).
    pub fn tick(&mut self, p: &mut dyn Preview) {
        p.tick();
        self.follow(p);
        self.tl.playhead = self.edit.to_timeline(p.time_ms() as i64);
    }

    // keep playback inside the edit: skip cut parts, play each part at its speed, stop at the end
    fn follow(&mut self, p: &mut dyn Preview) {
        if !p.playing() { return; }
        let src = p.time_ms();
        for (i, s) in self.edit.segments().iter().enumerate() {
            if src >= s.start as f64 && src < s.end as f64 { self.apply(p, i); return; }
            if src < s.start as f64 { p.seek(s.start as f64); self.apply(p, i); return; }
        }
        p.play(false); // past the last kept part
    }

    fn apply(&mut self, p: &mut dyn Preview, i: usize) {
        if self.applied == Some(i) || i >= self.edit.segments().len() { return; }
        self.applied = Some(i);
        let speed = self.edit.segments()[i].speed;
        p.set_rate(speed);
        p.set_muted(speed != 1.0); // no pitch-kept time stretch: sped-up parts are silent
    }

    pub fn seek(&mut self, p: &mut dyn Preview, tl: f64) {
        let (i, src) = self.edit.to_source(tl);
        p.seek(src as f64);
        self.apply(p, i);
        self.tl.playhead = tl;
    }

    pub fn play_pause(&mut self, p: &mut dyn Preview) {
        if p.playing() { p.play(false); return; }
        if self.tl.playhead >= self.edit.duration() - 30.0 { p.seek(self.edit.segments()[0].start as f64); self.applied = None; }
        p.play(true);
    }

    pub fn split(&mut self, p: &mut dyn Preview) { if self.edit.split(self.tl.playhead) { self.changed(p); } }

    /// The selected zoom, else the selected part.
    pub fn delete(&mut self, p: &mut dyn Preview) {
        if let Some(z) = self.tl.selected_zoom.take() { self.edit.delete_zoom(z); self.changed(p); return; }
        if !self.edit.delete(self.tl.selected) { return; }
        self.tl.selected = self.tl.selected.min(self.edit.segments().len() - 1);
        self.changed(p);
    }

    pub fn cycle_speed(&mut self, p: &mut dyn Preview) {
        let i = self.tl.selected.min(self.edit.segments().len() - 1);
        let k = SPEEDS.iter().position(|&s| s == self.edit.segments()[i].speed).unwrap_or(0);
        self.edit.set_speed(i, SPEEDS[(k + 1) % SPEEDS.len()]);
        self.changed(p);
    }

    pub fn auto_zoom(&mut self, p: &mut dyn Preview) { self.run_wand(); self.tl.selected_zoom = None; self.changed(p); }

    /// Your zoom: 1.5x for 2 s at the playhead, squeezed into the gap there.
    pub fn add_zoom(&mut self, p: &mut dyn Preview) {
        let at = self.edit.to_source(self.tl.playhead).1;
        if let Some(i) = self.edit.add_zoom(at, (at + 2000).min(self.duration_ms), 1.5) { self.tl.selected_zoom = Some(i); }
        self.changed(p);
    }

    // a zoom's place in the list can change, so the selection goes with an undo
    pub fn undo(&mut self, p: &mut dyn Preview) { if self.edit.undo() { self.tl.selected_zoom = None; self.changed(p); } }
    pub fn redo(&mut self, p: &mut dyn Preview) { if self.edit.redo() { self.tl.selected_zoom = None; self.changed(p); } }

    pub fn set_look(&mut self, p: &mut dyn Preview, look: Look) { self.look = look; self.project(p); }

    /// One export at a time.
    pub fn begin_export(&mut self, kind: ExportKind) -> bool { if self.running.is_some() { return false; } self.running = Some(kind); true }

    /// An export finished; true = close the window now (a close was asked for while it ran). A failed export after a
    /// deferred close asks first; a later success must not close the editor.
    pub fn export_done(&mut self, ok: bool) -> bool {
        self.running = None;
        if ok { self.exported_any = true; }
        if !std::mem::take(&mut self.close_when_done) { return false; }
        self.close_request()
    }

    /// Esc or the window's X: deferred while exporting; asks first unless something was exported.
    pub fn close_request(&mut self) -> bool {
        if self.running.is_some() { self.close_when_done = true; return false; }
        if self.exported_any { return true; }
        self.confirm = true;
        false
    }
}

/// The job an export button runs (its `out` is set by the caller): Save GIF at 15 fps, 960 wide; MP4s full size; the
/// kept parts at their speeds, the zooms that show, the look.
pub fn export_job(kind: ExportKind, e: &EditorExport, dir: std::path::PathBuf) -> crate::platform::windows::record::ExportJob {
    let gif = kind == ExportKind::SaveGif;
    crate::platform::windows::record::ExportJob { dir, out: std::path::PathBuf::new(), gif, fps: 15, max_width: if gif { 960 } else { 0 },
        segs: e.segments.iter().map(|s| (s.start, s.end, s.speed)).collect(), zooms: e.zooms.clone(), look: e.look }
}

const SIDE: f32 = 200.0; // the look panel's width

/// Preview rect: top-left, above the toolbar; the timeline is 8 in, 128 tall, 136 from the bottom.
pub fn layout(full: Rect) -> (Rect, Rect) {
    let tl = Rect::from_min_size(pos2(full.left() + 8.0, full.bottom() - 136.0), vec2(full.width() - 16.0, 128.0));
    let pr = Rect::from_min_max(pos2(full.left() + 16.0, full.top() + 56.0), pos2(full.right() - 32.0 - SIDE, tl.top() - 52.0));
    (pr, tl)
}

/// Draws the editor; `frame_tex` is the current preview frame.
pub fn video_ui(ui: &mut Ui, st: &mut VideoState, p: &mut dyn Preview, frame_tex: Option<(egui::TextureId, egui::Vec2)>) -> Option<VideoOut> {
    let full = ui.max_rect();
    let pa = ui.painter().clone();
    pa.rect_filled(full, CornerRadius::ZERO, theme::CANVAS);
    let pad = 16.0;
    let mut out = None;
    let (pr, tlr) = layout(full);
    // while "Discard this recording?" is up, nothing behind it can be clicked (no export may start on a take about to go)
    let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(full));
    if st.confirm { body_ui.disable(); }
    let body = &mut body_ui;

    // top bar
    pa.text(pos2(full.left() + pad, full.top() + 28.0), egui::Align2::LEFT_CENTER, "Pounce Video", theme::bold_font(ui, 14.0), theme::INK);
    let busy = st.running.is_some();
    let running = st.running;
    let label = |k: ExportKind, idle: &'static str| if running == Some(k) { "Exporting…" } else { idle };
    let mut right = full.right() - pad;
    for (k, idle, glyph, primary) in [(ExportKind::ExportMp4, "Export MP4…", Glyph::Export, true), (ExportKind::SaveGif, "Save GIF…", Glyph::Gif, false), (ExportKind::CopyMp4, "Copy", Glyph::Copy, false)] {
        let (r, clicked) = button(body, &pa, right, full.top() + 28.0, label(k, idle), Some(glyph), primary, !busy, true);
        right = r.left() - 8.0;
        if clicked && st.begin_export(k) { out = Some(VideoOut::Export(k)); }
    }

    // preview
    pa.rect_filled(pr, CornerRadius::ZERO, theme::CANVAS);
    if let Some((tex, size)) = frame_tex {
        let k = (pr.width() / size.x).min(pr.height() / size.y);
        pa.image(tex, Rect::from_center_size(pr.center(), size * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }

    // toolbar under the preview
    let cy = pr.bottom() + 26.0;
    let mut x = full.left() + pad;
    let tool = |ui: &mut Ui, x: &mut f32, label: &str, glyph: Option<Glyph>| { let (r, c) = button(ui, &pa, *x, cy, label, glyph, false, true, false); *x = r.right() + 6.0; c };
    let playing = p.playing();
    if tool(body, &mut x, if playing { "Pause" } else { "Play" }, Some(if playing { Glyph::Pause } else { Glyph::Play })) { st.play_pause(p); }
    if tool(body, &mut x, "Split", Some(Glyph::Split)) { st.split(p); }
    let sel = st.tl.selected.min(st.edit.segments().len() - 1);
    if tool(body, &mut x, &speed_label(st.edit.segments()[sel].speed), Some(Glyph::Speed)) { st.cycle_speed(p); }
    if tool(body, &mut x, "Delete", Some(Glyph::Delete)) { st.delete(p); }
    x += 6.0;
    if tool(body, &mut x, "Auto-zoom", Some(Glyph::Wand)) { st.auto_zoom(p); }
    if tool(body, &mut x, "Add zoom", Some(Glyph::AddZoom)) { st.add_zoom(p); }
    x += 6.0;
    if tool(body, &mut x, "Undo", None) { st.undo(p); }
    if tool(body, &mut x, "Redo", None) { st.redo(p); }
    let time = format!("{} / {}", clock(st.tl.playhead), clock(st.edit.duration()));
    let tw = text_w(ui, &time, 12.5) + 4.0;
    if x + 8.0 < full.right() - pad - tw { pa.text(pos2(full.right() - pad - tw, cy), egui::Align2::LEFT_CENTER, time, FontId::proportional(12.5), theme::MUTE); }

    side(body, &pa, st, p, pr);

    // the timeline
    match timeline_ui(body, tlr, &mut st.tl, &mut st.edit) {
        Some(TlOut::Seek(t)) => st.seek(p, t),
        Some(TlOut::Changed) => st.changed(p),
        None => {}
    }

    // keys
    let confirm_before = st.confirm;
    if !st.confirm {
        let (space, s, del, undo, redo, left, right, esc) = ui.input(|i| (i.key_pressed(Key::Space), i.key_pressed(Key::S) && !i.modifiers.ctrl, i.key_pressed(Key::Delete),
            i.modifiers.ctrl && i.key_pressed(Key::Z), i.modifiers.ctrl && i.key_pressed(Key::Y), i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight), i.key_pressed(Key::Escape)));
        if space { st.play_pause(p); }
        if s { st.split(p); }
        if del { st.delete(p); }
        if undo { st.undo(p); }
        if redo { st.redo(p); }
        if (left || right) && !p.playing() { p.seek(p.time_ms() + if left { -33.0 } else { 33.0 }); } // one frame
        if esc && st.close_request() { out = Some(VideoOut::Close); }
    }
    if st.confirm {
        match discard_question(ui, &pa, full, confirm_before) {
            Some(true) if st.running.is_none() => { st.confirm = false; out = Some(VideoOut::Close); }
            Some(true) => {}
            Some(false) => st.confirm = false,
            None => {}
        }
    }
    out
}

// the look panel, right of the preview: background, cursor, and the selected zoom's depth
fn side(ui: &mut Ui, pa: &egui::Painter, st: &mut VideoState, p: &mut dyn Preview, pr: Rect) {
    let x0 = pr.right() + 16.0;
    pa.rect(Rect::from_min_size(pos2(x0, pr.top()), vec2(SIDE, pr.height())), CornerRadius::same(8), theme::CARD, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
    let (ix, iw) = (x0 + 12.0, SIDE - 24.0);
    let mut y = pr.top() + 12.0;
    let head_font = theme::bold_font(ui, 10.5);
    let heading = |pa: &egui::Painter, y: &mut f32, t: &str| { pa.text(pos2(ix, *y + 8.0), egui::Align2::LEFT_CENTER, t, head_font.clone(), theme::ASH); *y += 20.0; };
    let chip = |ui: &mut Ui, r: Rect, label: &str, on: bool, dot: bool| {
        let resp = ui.interact(r, ui.scope_id().with(("chip", label)), Sense::click());
        let l = label.to_string();
        resp.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, true, on, l.clone()));
        if resp.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
        let fill = Color32::from_white_alpha(if resp.is_pointer_button_down_on() { 42 } else if on { 30 } else if resp.hovered() { 18 } else { 0 });
        pa.rect(r, CornerRadius::same(6), fill, if on { Stroke::new(1.0, theme::HAIR_STRONG) } else { Stroke::NONE }, egui::StrokeKind::Inside);
        let ink = if on { theme::INK } else { theme::BODY };
        if dot {
            pa.text(pos2(r.left() + 10.0, r.center().y), egui::Align2::LEFT_CENTER, label, FontId::proportional(12.0), ink);
            if on { pa.circle_filled(pos2(r.right() - 15.0, r.center().y), 3.0, theme::BLUE); }
        } else { pa.text(r.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(12.0), ink); }
        resp.clicked()
    };
    let row = |ui: &mut Ui, y: &mut f32, label: &str, on: bool| { let c = chip(ui, Rect::from_min_size(pos2(ix, *y), vec2(iw, 26.0)), label, on, true); *y += 30.0; c };

    heading(pa, &mut y, "LOOK");
    for (b, name) in [(2, "Gradient"), (1, "Solid"), (0, "None")] {
        if row(ui, &mut y, name, st.look.background == b) { st.set_look(p, Look { background: b, ..st.look }); }
    }
    y += 6.0;
    heading(pa, &mut y, "CURSOR");
    if row(ui, &mut y, "Smooth", st.look.smooth) { st.set_look(p, Look { smooth: !st.look.smooth, ..st.look }); }
    if row(ui, &mut y, "Click ripple", st.look.ripple) { st.set_look(p, Look { ripple: !st.look.ripple, ..st.look }); }
    let Some(z) = st.tl.selected_zoom.filter(|&z| z < st.edit.zooms().len()) else { return };
    y += 6.0;
    heading(pa, &mut y, "ZOOM");
    let cw = (iw - 8.0) / ZOOM_SCALES.len() as f32; // the depths side by side
    for (i, &scale) in ZOOM_SCALES.iter().enumerate() {
        let r = Rect::from_min_size(pos2(ix + i as f32 * (cw + 4.0), y), vec2(cw, 26.0));
        if chip(ui, r, &zoom_label(scale), st.edit.zooms()[z].scale == scale, false) { st.edit.set_zoom_scale(z, scale); st.changed(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::gif::tests::FakePreview;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use pounce_core::wand::CursorPoint;

    fn click_at(t: i64, x: f64, y: f64, kind: &str) -> CursorPoint { CursorPoint { time_ms: t, cx: x, cy: y, visible: true, kind: kind.into() } }

    #[test]
    fn hover_sweep_paints() {
        let mut st = VideoState::new(10_000.0, vec![]);
        st.edit.add_zoom(2000, 4000, 1.5);
        st.tl.selected_zoom = Some(0); // the depth chips too
        let mut h = harness(st);
        crate::testutil::hover_sweep(&mut h, (1240.0, 740.0));
    }

    #[test]
    fn the_wand_plans_on_open_without_an_undo_step() {
        let tele = vec![click_at(4000, 0.3, 0.3, "click"), click_at(9000, 0.5, 0.5, "move")];
        let mut st = VideoState::new(10_000.0, tele);
        assert!(!st.edit.zooms().is_empty() && st.edit.zooms()[0].auto, "planned from the click");
        assert!(!st.edit.undo(), "not a step to undo");
        assert!(VideoState::new(10_000.0, vec![]).edit.zooms().is_empty());
    }

    #[test]
    fn playback_follows_the_edit() {
        let mut st = VideoState::new(10_000.0, vec![]);
        let mut p = FakePreview { rate: 1.0, ..Default::default() };
        st.edit.split(2000.0); st.edit.split(4000.0); st.edit.delete(1); // keep [0,2000) [4000,10000)
        st.edit.set_speed(1, 2.0);
        p.playing = true;
        p.t = 3000.0; // inside the cut
        st.tick(&mut p);
        assert_eq!(p.seeks.last(), Some(&4000.0), "a cut part is skipped");
        assert!(p.rate == 2.0 && p.muted, "the part's speed, muted when sped up");
        p.t = 1000.0;
        st.tick(&mut p);
        assert!(p.rate == 1.0 && !p.muted);
        st.edit.trim_end(9000);
        p.t = 9500.0;
        st.tick(&mut p);
        assert!(!p.playing, "past the last kept part it pauses");
        st.tl.playhead = st.edit.duration();
        st.play_pause(&mut p);
        assert!(p.playing && p.seeks.last() == Some(&0.0), "play from the end restarts");
    }

    #[test]
    fn exports_carry_parts_zooms_and_look() {
        let mut st = VideoState::new(10_000.0, vec![]);
        st.edit.add_zoom(6000, 8000, 1.8);
        st.edit.add_zoom(2200, 2900, 1.5);
        st.edit.split(2000.0); st.edit.split(3000.0); st.edit.delete(1); // the second zoom is now inside a cut
        st.edit.set_speed(1, 2.0);
        st.look = Look { background: 1, smooth: false, ripple: true };
        let j = export_job(ExportKind::ExportMp4, &st.export(), std::path::PathBuf::from(r"C:\t"));
        assert_eq!(j.segs, [(0, 2000, 1.0), (3000, 10_000, 2.0)], "the kept parts at their speeds");
        assert_eq!(j.zooms.len(), 1, "a zoom in a cut is dropped");
        assert!(j.zooms[0].start == 6000 && j.look == st.look && !j.gif && j.max_width == 0);
        let g = export_job(ExportKind::SaveGif, &st.export(), std::path::PathBuf::from(r"C:\t"));
        assert!(g.gif && g.fps == 15 && g.max_width == 960);
    }

    #[test]
    fn exports_one_at_a_time_and_deferred_close() {
        let mut st = VideoState::new(10_000.0, vec![]);
        assert!(st.begin_export(ExportKind::CopyMp4) && !st.begin_export(ExportKind::SaveGif), "one at a time");
        assert!(!st.close_request() && !st.confirm, "a close during an export waits");
        assert!(st.export_done(true), "then happens without asking");

        let mut st = VideoState::new(10_000.0, vec![]);
        st.begin_export(ExportKind::ExportMp4);
        st.close_request();
        assert!(!st.export_done(false) && st.confirm, "failed after a deferred close: asks");
        st.confirm = false; // Keep editing
        st.begin_export(ExportKind::CopyMp4);
        assert!(!st.export_done(true), "a later success must not close the editor");
        assert!(st.close_request(), "exported: closes without asking");
    }

    struct S { st: VideoState, p: FakePreview, out: Option<VideoOut> }

    fn harness(st: VideoState) -> Harness<'static, S> {
        Harness::builder().with_size(vec2(1240.0, 740.0)).build_ui_state(|ui, s: &mut S| {
            if let Some(o) = video_ui(ui, &mut s.st, &mut s.p, None) { s.out = Some(o); }
        }, S { st, p: FakePreview { rate: 1.0, ..Default::default() }, out: None })
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_y_video() {
        let img = crate::testutil::docs_image("editor");
        let mut tex = None;
        let mut st = VideoState::new(12_000.0, vec![click_at(3000, 0.6, 0.4, "click"), click_at(8000, 0.3, 0.7, "click")]);
        st.edit.add_zoom(2500, 6000, 1.5);
        st.tl.playhead = 3600.0;
        let mut h = Harness::builder().with_size(vec2(1240.0, 740.0)).build_ui_state(move |ui, s: &mut S| {
            let t = *tex.get_or_insert_with(|| crate::testutil::texture(ui.ctx(), &img));
            if let Some(o) = video_ui(ui, &mut s.st, &mut s.p, Some(t)) { s.out = Some(o); }
        }, S { st, p: FakePreview { rate: 1.0, t: 3600.0, ..Default::default() }, out: None });
        crate::testutil::shot(&mut h, "video");
    }

    #[test]
    fn toolbar_and_keys() {
        let mut h = harness(VideoState::new(10_000.0, vec![]));
        h.get_by_label("Play").click();
        h.run();
        assert!(h.state().p.playing);
        h.state_mut().p.playing = false;
        h.state_mut().st.tl.playhead = 5000.0;
        h.key_press(egui::Key::S);
        h.run();
        assert_eq!(h.state().st.edit.segments().len(), 2, "S splits at the playhead");
        h.get_by_label("1x").click();
        h.run();
        for (now, next) in [("1.5x", "2x"), ("2x", "4x"), ("4x", "1x"), ("1x", "1.5x")] { h.get_by_label(now).click(); h.run(); h.get_by_label(next); } // speed cycles 1.5, 2, 4, 1
        h.get_by_label("Add zoom").click();
        h.run();
        assert!(h.state().st.tl.selected_zoom.is_some(), "the new zoom is selected");
        h.get_by_label("1.8x").click();
        h.run();
        assert_eq!(h.state().st.edit.zooms()[0].scale, 1.8, "depth chip");
        h.key_press(egui::Key::Delete);
        h.run();
        assert!(h.state().st.edit.zooms().is_empty() && h.state().st.edit.segments().len() == 2, "Delete takes the zoom first");
        h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Z);
        h.run();
        assert!(h.state().st.edit.zooms().len() == 1 && h.state().st.tl.selected_zoom.is_none(), "undo clears the zoom selection");
        assert!(h.query_by_label("1.25x").is_none(), "depths only with a zoom selected");
    }

    #[test]
    fn the_question_blocks_the_window_behind_it() {
        let mut h = harness(VideoState::new(10_000.0, vec![]));
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().st.confirm);
        h.get_by_label("Copy").click();
        h.run();
        assert!(h.state().out.is_none() && h.state().st.running.is_none(), "no export starts under the question");
        h.get_by_label("Split").click();
        h.run();
        assert_eq!(h.state().st.edit.segments().len(), 1, "no edits either");
    }

    #[test]
    fn look_panel_and_close() {
        let mut h = harness(VideoState::new(10_000.0, vec![]));
        h.get_by_label("Solid").click();
        h.run();
        assert_eq!(h.state().p.look.map(|l| l.background), Some(1), "the preview shows the look");
        h.get_by_label("Click ripple").click();
        h.run();
        assert!(!h.state().st.look.ripple);
        h.key_press(egui::Key::Escape);
        h.run();
        h.get_by_label("Discard this recording?");
        h.get_by_label("Discard").click();
        h.run();
        assert_eq!(h.state().out, Some(VideoOut::Close));
        let mut h = harness(VideoState::new(10_000.0, vec![]));
        h.get_by_label("Copy").click();
        h.run();
        assert_eq!(h.state().out, Some(VideoOut::Export(ExportKind::CopyMp4)));
        h.get_by_label("Exporting…");
    }
}
