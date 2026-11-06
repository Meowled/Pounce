//! The video editor's edit (Edit.cs): the kept parts of the source, in source order, each with a speed, and the
//! zooms. Trim moves the outer ends, split cuts a part in two, delete removes a part (a cut). Every change can be
//! undone.
use crate::wand::Zoom;

/// A kept part: source ms [start, end), played at `speed`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment { pub start: i64, pub end: i64, pub speed: f64 }

impl Segment {
    /// Timeline ms.
    pub fn length(&self) -> f64 { (self.end - self.start) as f64 / self.speed }
}

/// What an export draws around the video: background 0 none, 1 solid, 2 gradient; a smoothed cursor; click ripples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look { pub background: i32, pub smooth: bool, pub ripple: bool }

impl Look {
    /// The video editor's default.
    pub const DEFAULT: Look = Look { background: 2, smooth: true, ripple: true };
    /// The GIF window's Frame switch (a direct video export is framed too).
    pub fn framed(on: bool) -> Look { Look { background: if on { 2 } else { 0 }, smooth: true, ripple: true } }
}

pub const SPEEDS: [f64; 4] = [1.0, 1.5, 2.0, 4.0];
pub const ZOOM_SCALES: [f64; 3] = [1.25, 1.5, 1.8];
const MIN_PART: i64 = 100; // nothing shorter is kept, so an export always has something in it
const MIN_ZOOM: i64 = 600; // a shorter zoom is only its ramps

type Snapshot = (Vec<Segment>, Vec<Zoom>);

pub struct Edit { segments: Vec<Segment>, zooms: Vec<Zoom>, undo: Vec<Snapshot>, redo: Vec<Snapshot>, source_end: i64 }

impl Edit {
    pub fn new(source_ms: i64) -> Edit {
        let source_end = source_ms.max(MIN_PART);
        Edit { segments: vec![Segment { start: 0, end: source_end, speed: 1.0 }], zooms: vec![], undo: vec![], redo: vec![], source_end }
    }

    pub fn segments(&self) -> &[Segment] { &self.segments }
    pub fn zooms(&self) -> &[Zoom] { &self.zooms }
    pub fn source_end(&self) -> i64 { self.source_end }

    /// The zooms that touch a kept part: one wholly inside a cut would only zoom out of nothing after it.
    pub fn shown_zooms(&self) -> Vec<Zoom> {
        self.zooms.iter().copied().filter(|z| self.segments.iter().any(|s| z.start < s.end && s.start < z.end)).collect()
    }

    pub fn duration(&self) -> f64 { self.segments.iter().map(Segment::length).sum() }

    /// Which part, and where in the source, a timeline time falls (clamped to the edit).
    pub fn to_source(&self, timeline_ms: f64) -> (usize, i64) {
        let mut t = timeline_ms.clamp(0.0, self.duration());
        let n = self.segments.len();
        for (i, s) in self.segments.iter().enumerate() {
            if t <= s.length() || i == n - 1 { return (i, s.end.min(s.start + (t.min(s.length()) * s.speed).round() as i64)); }
            t -= s.length();
        }
        (0, self.segments[0].start)
    }

    /// Where a source time lands on the timeline; inside a cut it lands where the next kept part starts.
    pub fn to_timeline(&self, source_ms: i64) -> f64 {
        let mut t = 0.0;
        for s in &self.segments {
            if source_ms < s.start { return t; }
            if source_ms < s.end { return t + (source_ms - s.start) as f64 / s.speed; }
            t += s.length();
        }
        t
    }

    pub fn split(&mut self, timeline_ms: f64) -> bool {
        let (i, at) = self.to_source(timeline_ms);
        let s = self.segments[i];
        if at - s.start < MIN_PART || s.end - at < MIN_PART { return false; }
        self.change(|segs, _| { segs[i].end = at; segs.insert(i + 1, Segment { start: at, ..s }); });
        true
    }

    pub fn delete(&mut self, index: usize) -> bool {
        if self.segments.len() <= 1 || index >= self.segments.len() { return false; }
        self.change(|segs, _| { segs.remove(index); });
        true
    }

    pub fn set_speed(&mut self, index: usize, speed: f64) {
        if index >= self.segments.len() || !SPEEDS.contains(&speed) || self.segments[index].speed == speed { return; }
        self.change(|segs, _| segs[index].speed = speed);
    }

    /// Moves the start of the first part (source ms); false if that would leave under 100 ms or pass its end.
    pub fn trim_start(&mut self, source_ms: i64) -> bool {
        if source_ms < 0 || self.segments[0].end - source_ms < MIN_PART { return false; }
        self.change(|segs, _| segs[0].start = source_ms);
        true
    }

    /// Moves the end of the last part (source ms).
    pub fn trim_end(&mut self, source_ms: i64) -> bool {
        let last = self.segments.len() - 1;
        if source_ms - self.segments[last].start < MIN_PART { return false; }
        self.change(|segs, _| segs[last].end = source_ms);
        true
    }

    // ---------- zooms ----------

    /// The gap around `at`: from the end of the zoom it's in (or the last one before it) to the next one's start.
    fn gap_at(&self, at: i64) -> (i64, i64) {
        let lo = self.zooms.iter().filter(|z| z.start <= at).map(|z| z.end).max().unwrap_or(0);
        let hi = self.zooms.iter().filter(|z| z.start > at).map(|z| z.start).min().unwrap_or(i64::MAX);
        (lo, hi)
    }

    /// Adds your zoom over [start, end), squeezed into the gap it lands in. Its index, or None when there's no room.
    pub fn add_zoom(&mut self, start: i64, end: i64, scale: f64) -> Option<usize> {
        let (lo, hi) = self.gap_at(start);
        let (s, e) = (start.max(lo), end.min(hi));
        if e - s < MIN_ZOOM { return None; }
        let z = Zoom { start: s, end: e, scale, auto: false };
        self.change(|_, zooms| { zooms.push(z); zooms.sort_by_key(|z| z.start); });
        self.zooms.iter().position(|x| *x == z)
    }

    /// Moves or resizes a zoom; it stops at its neighbours. False when that leaves under 600 ms or changes nothing.
    pub fn move_zoom(&mut self, i: usize, start: i64, end: i64) -> bool {
        if i >= self.zooms.len() { return false; }
        let lo = if i > 0 { self.zooms[i - 1].end } else { 0 };
        let hi = if i + 1 < self.zooms.len() { self.zooms[i + 1].start } else { i64::MAX };
        let (s, e) = (start.max(lo), end.min(hi));
        if e - s < MIN_ZOOM || (s == self.zooms[i].start && e == self.zooms[i].end) { return false; }
        self.change(|_, zooms| { zooms[i].start = s; zooms[i].end = e; });
        true
    }

    /// Drags a zoom to start at `start`, keeping its length: it comes to rest against a neighbour (or the ends of the
    /// recording) instead of shrinking. False when it doesn't move.
    pub fn shift_zoom(&mut self, i: usize, start: i64) -> bool {
        if i >= self.zooms.len() { return false; }
        let len = self.zooms[i].end - self.zooms[i].start;
        let lo = if i > 0 { self.zooms[i - 1].end } else { 0 };
        let hi = if i + 1 < self.zooms.len() { self.zooms[i + 1].start } else { self.source_end };
        let s = start.clamp(lo, lo.max(hi - len));
        if s == self.zooms[i].start { return false; }
        self.change(|_, zooms| { zooms[i].start = s; zooms[i].end = s + len; });
        true
    }

    pub fn set_zoom_scale(&mut self, i: usize, scale: f64) {
        if i >= self.zooms.len() || self.zooms[i].scale == scale { return; }
        self.change(|_, zooms| zooms[i].scale = scale);
    }

    pub fn delete_zoom(&mut self, i: usize) {
        if i >= self.zooms.len() { return; }
        self.change(|_, zooms| { zooms.remove(i); });
    }

    /// The wand: its previous zooms go, the new plan comes in wherever it doesn't overlap one of yours.
    pub fn replace_auto_zooms(&mut self, planned: &[Zoom]) {
        self.change(|_, zooms| {
            zooms.retain(|z| !z.auto);
            for p in planned {
                if p.end - p.start >= MIN_ZOOM && !zooms.iter().any(|z| z.start < p.end && p.start < z.end) { zooms.push(Zoom { auto: true, ..*p }); }
            }
            zooms.sort_by_key(|z| z.start);
        });
    }

    /// Forget the undo history (the wand's first plan on open is where the edit starts, not a step to undo).
    pub fn clear_history(&mut self) { self.undo.clear(); self.redo.clear(); }

    pub fn undo(&mut self) -> bool { Self::swap(&mut self.undo, &mut self.redo, &mut self.segments, &mut self.zooms) }
    pub fn redo(&mut self) -> bool { Self::swap(&mut self.redo, &mut self.undo, &mut self.segments, &mut self.zooms) }

    fn change(&mut self, f: impl FnOnce(&mut Vec<Segment>, &mut Vec<Zoom>)) {
        self.undo.push((self.segments.clone(), self.zooms.clone()));
        self.redo.clear();
        f(&mut self.segments, &mut self.zooms);
    }

    fn swap(from: &mut Vec<Snapshot>, to: &mut Vec<Snapshot>, segs: &mut Vec<Segment>, zooms: &mut Vec<Zoom>) -> bool {
        let Some((s, z)) = from.pop() else { return false };
        to.push((std::mem::replace(segs, s), std::mem::replace(zooms, z)));
        true
    }
}

/// "2x" or "1.5x".
pub fn speed_label(speed: f64) -> String { if speed.fract() == 0.0 { format!("{speed:.0}x") } else { format!("{}x", trim(format!("{speed:.1}"))) } }

/// "1.25x", "1.5x" (format 0.##).
pub fn zoom_label(scale: f64) -> String { format!("{}x", trim(format!("{scale:.2}"))) }

fn trim(s: String) -> String { if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s } }

/// `mm:ss`.
pub fn clock(ms: f64) -> String { let ms = ms.max(0.0) as i64; format!("{:02}:{:02}", ms / 60000, ms / 1000 % 60) }

#[cfg(test)]
mod tests {
    use super::*;
    fn zoom(start: i64, end: i64, scale: f64, auto: bool) -> Zoom { Zoom { start, end, scale, auto } }

    #[test]
    fn segments_split_delete_undo() {
        let mut e = Edit::new(3000);
        assert!(e.segments().len() == 1 && e.duration() == 3000.0, "starts as the whole take");
        assert!(e.split(1000.0) && e.segments().len() == 2 && e.segments()[0].end == 1000 && e.segments()[1].start == 1000);
        assert!(!e.split(1050.0) && !e.split(30.0), "no split near an edge");
        assert!(e.delete(0) && e.segments().len() == 1 && e.duration() == 2000.0);
        assert!(!e.delete(0), "keeps the last segment");
        assert!(e.undo() && e.segments().len() == 2 && e.duration() == 3000.0, "undo restores");
        assert!(e.redo() && e.segments().len() == 1, "redo re-applies");
        assert!(e.undo() && e.split(2000.0) && !e.redo(), "a change clears redo");
        assert_eq!(Edit::new(20).duration(), 100.0, "at least 100 ms");
    }

    #[test]
    fn speed_and_mapping() {
        let mut f = Edit::new(2000);
        f.set_speed(0, 2.0);
        assert_eq!(f.duration(), 1000.0, "speed halves the duration");
        assert_eq!(f.to_source(500.0), (0, 1000), "timeline to source through speed");
        f.set_speed(0, 3.0);
        assert_eq!(f.segments()[0].speed, 2.0, "only listed speeds");

        let mut g = Edit::new(3000);
        g.split(1000.0); g.split(2000.0); g.delete(1); // keep [0,1000] and [2000,3000]
        assert_eq!(g.to_timeline(1500), 1000.0, "source in a deleted part maps to the next kept one");
        assert_eq!(g.to_timeline(2500), 1500.0, "source to timeline after a cut");
        assert!(!g.trim_end(2050) && g.trim_end(2500) && g.duration() == 1500.0, "trim end keeps 100 ms");
        assert!(g.trim_start(400) && g.segments()[0].start == 400 && g.duration() == 1100.0, "trim start");
        assert_eq!(SPEEDS, [1.0, 1.5, 2.0, 4.0]);
        assert_eq!(g.to_source(99999.0), (1, 2500), "clamped");
    }

    #[test]
    fn zooms() {
        let mut z = Edit::new(10000);
        assert_eq!(z.add_zoom(1000, 2000, 1.5), Some(0));
        assert_eq!(z.zooms()[0], zoom(1000, 2000, 1.5, false));
        assert_eq!(z.add_zoom(1500, 3000, 1.5), Some(1), "lands in the gap");
        assert_eq!((z.zooms()[1].start, z.zooms()[1].end), (2000, 3000));
        assert_eq!(z.add_zoom(2200, 2600, 1.5), None, "no room is refused");
        assert_eq!(z.add_zoom(1000, 1700, 1.5), None, "starting exactly on a zoom counts as inside it");
        assert_eq!(z.zooms().len(), 2);
        assert!(!z.move_zoom(1, 1500, 2500) && z.zooms()[1].start == 2000, "a move stops at the neighbour");
        assert!(z.move_zoom(1, 2000, 3200) && z.zooms()[1].end == 3200);
        assert!(z.shift_zoom(1, 5000) && z.shift_zoom(1, 1500) && z.zooms()[1] == zoom(2000, 3200, 1.5, false) && !z.shift_zoom(1, 1000), "rests against the neighbour");
        assert!(z.shift_zoom(1, 9500) && z.zooms()[1] == zoom(8800, 10000, 1.5, false) && z.shift_zoom(1, 2000), "and against the end");
        z.set_zoom_scale(0, 1.8);
        assert_eq!(z.zooms()[0].scale, 1.8);
        z.replace_auto_zooms(&[zoom(500, 1800, 1.5, true), zoom(5000, 7000, 1.25, true)]);
        assert!(z.zooms().len() == 3 && z.zooms().iter().filter(|x| x.auto).count() == 1 && z.zooms()[2] == zoom(5000, 7000, 1.25, true),
            "the wand keeps your zooms, drops a planned one over them");
        z.replace_auto_zooms(&[zoom(8000, 9500, 1.8, true)]);
        assert!(z.zooms().len() == 3 && z.zooms()[2].start == 8000, "running the wand again replaces its zooms");
        assert!(z.undo() && z.zooms()[2].start == 5000, "undo covers zooms");
        z.delete_zoom(0);
        assert!(z.zooms().len() == 2 && z.zooms()[0].start == 2000);
        assert_eq!(ZOOM_SCALES, [1.25, 1.5, 1.8]);
        z.clear_history();
        assert!(!z.undo(), "history cleared");
    }

    #[test]
    fn shown_zooms_skip_cuts() {
        let mut e = Edit::new(6000);
        e.add_zoom(2200, 2900, 1.5);
        e.add_zoom(4000, 5000, 1.5);
        e.split(2000.0); e.split(3000.0); e.delete(1); // cut [2000,3000): the first zoom is wholly inside it
        assert_eq!(e.shown_zooms(), vec![zoom(4000, 5000, 1.5, false)]);
    }

    #[test]
    fn labels() {
        assert_eq!([speed_label(1.0), speed_label(1.5), speed_label(4.0)], ["1x", "1.5x", "4x"]);
        assert_eq!([zoom_label(1.25), zoom_label(1.5), zoom_label(1.8), zoom_label(2.0)], ["1.25x", "1.5x", "1.8x", "2x"]);
        assert_eq!([clock(0.0), clock(61500.0), clock(-5.0)], ["00:00", "01:01", "00:00"]);
    }
}
