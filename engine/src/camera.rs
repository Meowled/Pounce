//! The camera: how far the picture is zoomed at any moment and where it looks. The ramp timing, easing, chained pan,
//! dead zone, follow spring and lookahead are OpenScreen's (crates/compositor/src/regions.rs, cursor.rs, camera.rs,
//! src/lib/zoomMath/constants.ts; https://github.com/getopenscreen/openscreen), MIT License: Copyright (c) 2025
//! Siddharth Vaddem, Copyright (c) 2025-2026 OpenScreen contributors. See THIRD-PARTY-NOTICES.md.
//!
//! Zooms close enough to hold through their gaps form a shot. A shot's follow path is worked out once, when the
//! project is built, so the view is a pure function of the source time: the preview and every export draw the same
//! picture, whatever was played or seeked before.

/// A zoom over source ms [start, end) at `scale` (>= 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom { pub start_ms: f64, pub end_ms: f64, pub scale: f64 }

/// What the picture shows: zoom factor and the centre of the view, in 0..1 of the source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View { pub scale: f64, pub cx: f64, pub cy: f64 }

const WIDE: View = View { scale: 1.0, cx: 0.5, cy: 0.5 };
const SPRING_OMEGA_T: f64 = 7.0;
const CHAINED_GAP_MS: f64 = 1500.0;
const CHAINED_PAN_MS: f64 = 1000.0;
const FOLLOW_STEP_MS: f64 = 1000.0 / 120.0;
const FOLLOW_OMEGA: f64 = 5.0; // how eagerly the view follows, rad/s: 95% of a jump takes 4.74 / omega s. Lower is lazier
const FOLLOW_LOOKAHEAD_MS: f64 = 250.0; // a recording is edited after the fact: the view sets off before the cursor does
const FOLLOW_DEAD_ZONE: f64 = 0.5; // the view stays put while the cursor is in this part of it, around its centre

/// How long a zoom to `scale` takes on screen: 600 + 550 ln(scale) ms (0.7 s at 1.25x, 0.9 s at 1.8x).
fn transition_ms(scale: f64) -> f64 { 600.0 + 550.0 * scale.max(1.0).ln() }

/// A critically damped spring's rise, normalised to land exactly on 1: no jolt at the start, a soft arrival.
fn ease_spring(t: f64) -> f64 {
    let x = SPRING_OMEGA_T * t.clamp(0.0, 1.0);
    let end = 1.0 - (1.0 + SPRING_OMEGA_T) * (-SPRING_OMEGA_T).exp();
    (1.0 - (1.0 + x) * (-x).exp()) / end
}

/// cubic-bezier(0.1, 0, 0.2, 1), for moving between two zooms of a shot.
fn ease_pan(t: f64) -> f64 {
    if t <= 0.0 { return 0.0; }
    if t >= 1.0 { return 1.0; }
    let curve = |a: f64, b: f64, u: f64| 3.0 * (1.0 - u) * (1.0 - u) * u * a + 3.0 * (1.0 - u) * u * u * b + u * u * u;
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let u = (lo + hi) / 2.0;
        if curve(0.1, 0.2, u) < t { lo = u; } else { hi = u; }
    }
    curve(0.0, 1.0, (lo + hi) / 2.0)
}

/// Scale between `a` and `b`, interpolated in log space: a zoom is perceived as a ratio.
fn scale_lerp(a: f64, b: f64, t: f64) -> f64 { a * (b / a).powf(t) }

/// The cursor at source time `ms`, between its samples (time, x, y); the middle of the picture without any.
fn cursor_at(samples: &[(f64, f64, f64)], ms: f64) -> (f64, f64) {
    let i = samples.partition_point(|s| s.0 <= ms);
    match (i.checked_sub(1).map(|p| samples[p]), samples.get(i)) {
        (Some(a), Some(b)) => { let f = (ms - a.0) / (b.0 - a.0); (a.1 + (b.1 - a.1) * f, a.2 + (b.2 - a.2) * f) }
        (Some(s), None) | (None, Some(&s)) => (s.1, s.2),
        (None, None) => (0.5, 0.5),
    }
}

/// One unbroken shot: its zooms in order, its time on screen with both ramps, and the view's path, one point per step.
struct Shot { zooms: Vec<Zoom>, from: f64, to: f64, path: Vec<(f64, f64)> }

impl Shot {
    fn new(zooms: Vec<Zoom>, samples: &[(f64, f64, f64)]) -> Shot {
        let (first, last) = (zooms[0], zooms[zooms.len() - 1]);
        let mut shot = Shot { zooms, from: first.start_ms - transition_ms(first.scale), to: last.end_ms + transition_ms(last.scale), path: vec![] };
        shot.path = shot.follow(samples);
        shot
    }

    /// The scale the shot is at or moving to at `ms`, ramps to the whole picture aside. Each move between zooms runs
    /// from wherever the last one had got to, so a short zoom can't make the scale jump.
    fn held(&self, ms: f64) -> f64 {
        let mut s = self.zooms[0].scale;
        for w in self.zooms.windows(2) {
            if ms <= w[0].end_ms { break; }
            s = scale_lerp(s, w[1].scale, ease_pan((ms - w[0].end_ms) / CHAINED_PAN_MS));
        }
        s
    }

    /// The view's path: starts on the cursor, then moves only as far as it takes to keep the cursor in the dead zone,
    /// on a critically damped spring. How fast the cursor went doesn't change how hard the view pulls, so a fast mouse
    /// gets a glide and a flick out and back hardly moves the picture.
    fn follow(&self, samples: &[(f64, f64, f64)]) -> Vec<(f64, f64)> {
        let reach = |v: f64, half: f64| v.clamp(half, 1.0 - half);
        let steps = ((self.to - self.from) / FOLLOW_STEP_MS).ceil() as usize;
        let dt = FOLLOW_STEP_MS / 1000.0;
        let decay = (-FOLLOW_OMEGA * dt).exp();
        let cursor = |t: f64| { let (x, y) = cursor_at(samples, t + FOLLOW_LOOKAHEAD_MS); [x, y] };
        let half = 0.5 / self.held(self.from);
        let mut view = cursor(self.from).map(|v| reach(v, half));
        let mut speed = [0.0; 2];
        let mut path = Vec::with_capacity(steps + 1);
        path.push((view[0], view[1]));
        for n in 1..=steps {
            let t = self.from + n as f64 * FOLLOW_STEP_MS;
            let c = cursor(t);
            let half = 0.5 / self.held(t);
            let dead = half * FOLLOW_DEAD_ZONE;
            for i in 0..2 {
                let target = reach(c[i] - (c[i] - view[i]).clamp(-dead, dead), half);
                let off = view[i] - target;
                let j = (speed[i] + FOLLOW_OMEGA * off) * dt;
                view[i] = target + (off + j) * decay;
                speed[i] = (speed[i] - FOLLOW_OMEGA * j) * decay;
            }
            path.push((view[0], view[1]));
        }
        path
    }

    fn path_at(&self, ms: f64) -> (f64, f64) {
        let p = ((ms - self.from) / FOLLOW_STEP_MS).clamp(0.0, (self.path.len() - 1) as f64);
        let (i, f) = (p.floor() as usize, p.fract());
        let (a, b) = (self.path[i], self.path[(i + 1).min(self.path.len() - 1)]);
        (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f)
    }

    fn view_at(&self, ms: f64) -> View {
        let (start, end) = (self.zooms[0].start_ms, self.zooms[self.zooms.len() - 1].end_ms);
        let strength = if ms < start { ease_spring((ms - self.from) / (start - self.from)) }
            else if ms > end { 1.0 - ease_spring((ms - end) / (self.to - end)) }
            else { 1.0 };
        let held = self.held(ms);
        let scale = scale_lerp(1.0, held, strength);
        // the view's reach grows with the zoom, and the focus keeps its place within that reach: the camera glides from
        // the middle to the focus as it closes in, and never has to stop at the edge of the picture on the way
        let k = (1.0 - 1.0 / scale) / (1.0 - 1.0 / held);
        let (fx, fy) = self.path_at(ms);
        let half = 0.5 / scale;
        View { scale, cx: (0.5 + (fx - 0.5) * k).clamp(half, 1.0 - half), cy: (0.5 + (fy - 0.5) * k).clamp(half, 1.0 - half) }
    }
}

/// The take's shots, in order and never overlapping.
pub struct Camera { shots: Vec<Shot> }

impl Camera {
    /// `samples` are the cursor's (time ms, x, y), in time order, x and y in 0..1 of the source.
    pub fn new(zooms: &[Zoom], samples: &[(f64, f64, f64)]) -> Camera {
        let mut sorted: Vec<Zoom> = zooms.iter().copied().filter(|z| z.end_ms > z.start_ms && z.scale > 1.0).collect();
        sorted.sort_by(|a, b| a.start_ms.total_cmp(&b.start_ms));
        let mut shots = vec![];
        let mut chain: Vec<Zoom> = vec![];
        for z in sorted {
            // too close for a real wide shot between them, or for one's way out to finish before the other's way in
            if let Some(last) = chain.last() && z.start_ms - last.end_ms > CHAINED_GAP_MS.max(transition_ms(last.scale) + transition_ms(z.scale)) {
                shots.push(Shot::new(std::mem::take(&mut chain), samples));
            }
            chain.push(z);
        }
        if !chain.is_empty() { shots.push(Shot::new(chain, samples)); }
        Camera { shots }
    }

    /// No zoom in the take: the picture never moves.
    pub fn still(&self) -> bool { self.shots.is_empty() }

    pub fn view_at(&self, ms: f64) -> View {
        let i = self.shots.partition_point(|s| s.to < ms);
        match self.shots.get(i) { Some(s) if ms >= s.from => s.view_at(ms), _ => WIDE }
    }
}

const CURSOR_STEP_MS: f64 = 25.0;

/// A smoothed cursor, stepped from t = 0 (so it never depends on what was seeked).
pub struct Path { points: Vec<(f64, f64)> }

impl Path {
    pub fn smooth(samples: &[(f64, f64, f64)], factor: f64) -> Path {
        let Some(&(_, x0, y0)) = samples.first() else { return Path { points: vec![(0.5, 0.5)] } };
        let end = samples.last().map_or(0.0, |s| s.0).max(0.0);
        let steps = (end / CURSOR_STEP_MS).ceil() as usize + 1;
        let (mut cur, mut k) = ((x0.clamp(0.0, 1.0), y0.clamp(0.0, 1.0)), 0usize);
        // point n is the position at n steps, eased toward where the cursor was at the step before: only samples
        // from before a moment move the path at that moment (interpolating never runs ahead of the cursor)
        let mut points = Vec::with_capacity(steps + 1);
        points.push(cur);
        for n in 0..steps {
            let t = n as f64 * CURSOR_STEP_MS;
            while k + 1 < samples.len() && samples[k + 1].0 <= t { k += 1; }
            let target = (samples[k].1.clamp(0.0, 1.0), samples[k].2.clamp(0.0, 1.0));
            cur = (cur.0 + (target.0 - cur.0) * factor, cur.1 + (target.1 - cur.1) * factor);
            points.push(cur);
        }
        Path { points }
    }

    /// Position at source time `ms` (between steps: interpolated).
    pub fn at(&self, ms: f64) -> (f64, f64) {
        let p = (ms.max(0.0) / CURSOR_STEP_MS).min((self.points.len() - 1) as f64);
        let (i, f) = (p.floor() as usize, p.fract());
        let (a, b) = (self.points[i], self.points[(i + 1).min(self.points.len() - 1)]);
        (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(start: f64, end: f64, scale: f64) -> Zoom { Zoom { start_ms: start, end_ms: end, scale } }

    fn cam(zooms: &[Zoom], samples: &[(f64, f64, f64)]) -> Camera { Camera::new(zooms, samples) }

    /// The biggest change between neighbouring frames at 60 fps in how fast the view pans (in fractions of the source)
    /// and how fast it zooms (in doublings). A hitch in the motion is a big change from one frame to the next.
    fn jolt(c: &Camera, from: f64, to: f64) -> (f64, f64) {
        let at = |ms: f64| { let v = c.view_at(ms); (v.cx, v.cy, v.scale.log2()) };
        let d = 1000.0 / 60.0;
        let (mut pan, mut zoom, mut t) = (0f64, 0f64, from);
        while t + 2.0 * d <= to {
            let (a, b, c) = (at(t), at(t + d), at(t + 2.0 * d));
            pan = pan.max((c.0 - 2.0 * b.0 + a.0).abs()).max((c.1 - 2.0 * b.1 + a.1).abs());
            zoom = zoom.max((c.2 - 2.0 * b.2 + a.2).abs());
            t += d;
        }
        (pan, zoom)
    }

    // the spring's own start at 1.8x, the deepest scale the editor offers: anything above it is a hitch
    const SPRING_JOLT: f64 = 0.011;

    #[test]
    fn transition_formula() {
        assert!((transition_ms(1.0) - 600.0).abs() < 1e-9);
        assert!((transition_ms(std::f64::consts::E) - 1150.0).abs() < 1e-6);
    }

    #[test]
    fn ramps_finish_at_the_edges() {
        let c = cam(&[z(2000.0, 4000.0, 1.8)], &[]);
        let t = transition_ms(1.8);
        assert!((c.view_at(2000.0).scale - 1.8).abs() < 1e-9, "fully in when the zoom starts");
        assert_eq!(c.view_at(2000.0 - t - 1.0), WIDE);
        assert_eq!(c.view_at(4000.0 + t + 1.0), WIDE);
        assert!((c.view_at(4000.0 + t).scale - 1.0).abs() < 1e-9, "fully out when the ramp ends");
        let mut prev = 1.0;
        for i in 1..20 {
            let s = c.view_at(2000.0 - t + t * i as f64 / 20.0).scale;
            assert!(s > prev, "ramp rises at step {i}");
            prev = s;
        }
    }

    #[test]
    fn close_zooms_hold_through_the_gap() {
        let near = cam(&[z(1000.0, 2000.0, 1.5), z(3000.0, 4000.0, 1.5)], &[]);
        assert!(near.view_at(2500.0).scale > 1.4, "1 s apart: no zoom out and back in");
        let far = cam(&[z(1000.0, 2000.0, 1.5), z(7000.0, 8000.0, 1.5)], &[]);
        assert_eq!(far.view_at(4500.0).scale, 1.0, "5 s apart: a real wide shot");
    }

    #[test]
    fn zooms_whose_ramps_would_cross_are_one_shot() {
        let t = transition_ms(1.8);
        let c = cam(&[z(0.0, 1000.0, 1.8), z(1000.0 + 2.0 * t - 10.0, 5000.0, 1.8)], &[(0.0, 0.1, 0.1), (9000.0, 0.9, 0.9)]);
        assert_eq!(c.shots.len(), 1);
        let (pan, zoom) = jolt(&c, -1000.0, 7000.0);
        assert!(pan < 0.005 && zoom < SPRING_JOLT, "{pan} {zoom}");
    }

    #[test]
    fn scale_moves_gently_even_across_a_tiny_gap() {
        let c = cam(&[z(1000.0, 3000.0, 1.25), z(3050.0, 5000.0, 1.8)], &[]);
        assert!((c.view_at(3060.0).scale - 1.8).abs() > 0.3, "the move outlasts the 50 ms gap, it doesn't snap");
        assert!((c.view_at(4000.0).scale - 1.8).abs() < 1e-9, "and it's done after a second");
        let zoom = jolt(&c, 0.0, 7000.0).1;
        assert!(zoom < SPRING_JOLT, "{zoom}");
    }

    #[test]
    fn a_very_short_zoom_in_a_chain_never_jumps() {
        let c = cam(&[z(1000.0, 2000.0, 1.25), z(2100.0, 2700.0, 1.8), z(2800.0, 5000.0, 1.25)], &[]);
        let (a, b) = (c.view_at(2699.0).scale, c.view_at(2701.0).scale);
        assert!((a - b).abs() < 0.01, "{a} to {b}");
    }

    #[test]
    fn view_stays_inside_the_frame() {
        let corner = [(0.0, 0.98, 0.02), (20000.0, 0.02, 0.98)];
        let c = cam(&[z(2000.0, 8000.0, 1.8), z(8500.0, 15000.0, 1.25)], &corner);
        for i in 0..2000 {
            let v = c.view_at(i as f64 * 10.0);
            let half = 0.5 / v.scale;
            assert!(v.cx >= half - 1e-9 && v.cx <= 1.0 - half + 1e-9 && v.cy >= half - 1e-9 && v.cy <= 1.0 - half + 1e-9, "{v:?} at {i}");
        }
        assert_eq!(cam(&[], &corner).view_at(5000.0), WIDE, "unzoomed, the view is the whole frame");
    }

    #[test]
    fn the_ramp_has_no_hitch_where_the_focus_is_reached() {
        // the focus comes within the view's reach partway through the ramp: the pan must not stop dead at that moment
        let c = cam(&[z(2000.0, 6000.0, 1.8)], &[(0.0, 0.6, 0.6), (9000.0, 0.6, 0.6)]);
        let pan = jolt(&c, 0.0, 8000.0).0;
        assert!(pan < 0.002, "pan jolt {pan}");
    }

    #[test]
    fn the_view_holds_still_while_the_cursor_stays_in_the_dead_zone() {
        // wiggling around the middle of a 1.5x view, far less than a quarter of the picture
        let wiggle: Vec<_> = (0..200).map(|i| (i as f64 * 50.0, 0.5 + 0.08 * (i as f64 * 0.7).sin(), 0.5 + 0.08 * (i as f64 * 1.1).cos())).collect();
        let c = cam(&[z(2000.0, 8000.0, 1.5)], &wiggle);
        let (a, b) = (c.view_at(3000.0), c.view_at(7500.0));
        assert!((a.cx - b.cx).abs() < 1e-6 && (a.cy - b.cy).abs() < 1e-6, "{a:?} {b:?}");
    }

    #[test]
    fn the_view_catches_up_gently_when_the_cursor_leaves_the_zone() {
        let jump = [(0.0, 0.3, 0.5), (3999.0, 0.3, 0.5), (4000.0, 0.8, 0.5), (12000.0, 0.8, 0.5)];
        let c = cam(&[z(2000.0, 10000.0, 1.8)], &jump);
        let before = c.view_at(3990.0).cx;
        assert!((c.view_at(4020.0).cx - before).abs() < 0.05, "eases, never jumps");
        let settled = c.view_at(9000.0).cx;
        let half = 0.5 / 1.8;
        assert!((0.8 - settled - half * FOLLOW_DEAD_ZONE).abs() < 0.01, "brings the cursor back to the edge of the zone: {settled}");
        let pan = jolt(&c, 0.0, 12000.0).0;
        assert!(pan < 0.004, "a 0.5 jump of the cursor still sets the view off gently: pan jolt {pan}");
    }

    /// The fastest the view pans at 60 fps between two times, in fractions of the source per second.
    fn peak_speed(c: &Camera, from: f64, to: f64) -> f64 {
        let d = 1000.0 / 60.0;
        (0..((to - from) / d) as usize).map(|i| { let t = from + i as f64 * d; (c.view_at(t + d).cx - c.view_at(t).cx).abs() / d * 1000.0 }).fold(0.0, f64::max)
    }

    #[test]
    fn a_fast_mouse_gets_a_glide() {
        let c = cam(&[z(2000.0, 10000.0, 1.8)], &[(0.0, 0.3, 0.5), (4000.0, 0.3, 0.5), (4100.0, 0.9, 0.5), (12000.0, 0.9, 0.5)]);
        let speed = peak_speed(&c, 3000.0, 8000.0);
        assert!(speed < 0.85, "across the picture in 100 ms, the view peaks at {speed} of the source per second");
        assert!(c.view_at(5500.0).cx - c.view_at(3000.0).cx > 0.25, "and it still gets there");
    }

    #[test]
    fn a_flick_out_and_back_hardly_moves_the_view() {
        let c = cam(&[z(2000.0, 10000.0, 1.8)], &[(0.0, 0.3, 0.5), (4000.0, 0.3, 0.5), (4100.0, 0.9, 0.5), (4250.0, 0.3, 0.5), (12000.0, 0.3, 0.5)]);
        let rest = c.view_at(3000.0).cx;
        let furthest = (0..300).map(|i| (c.view_at(3000.0 + i as f64 * 10.0).cx - rest).abs()).fold(0.0, f64::max);
        assert!(furthest < 0.12, "the view strayed {furthest}");
    }

    #[test]
    fn smoothed_cursor_eases_and_arrives() {
        let p = Path::smooth(&[(0.0, 0.2, 0.2), (999.0, 0.2, 0.2), (1000.0, 0.8, 0.8), (3000.0, 0.8, 0.8)], 0.1);
        assert!((p.at(990.0).0 - 0.2).abs() < 1e-9, "still where it was before the jump");
        let step = p.at(1025.0).0;
        assert!(step > 0.2 && step < 0.5, "eases, never jumps: {step} one step after");
        assert!((p.at(3000.0).0 - 0.8).abs() < 0.01, "arrives");
    }
}
