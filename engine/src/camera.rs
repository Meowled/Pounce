//! The camera: how far the picture is zoomed at any moment and where it looks. Zoom timing, easing and the follow
//! factors are OpenScreen's (crates/compositor/src/regions.rs, src/lib/zoomMath/constants.ts;
//! https://github.com/getopenscreen/openscreen), MIT License: Copyright (c) 2025 Siddharth Vaddem, Copyright (c)
//! 2025-2026 OpenScreen contributors. See THIRD-PARTY-NOTICES.md.
//!
//! Everything is a pure function of the take (zooms, cursor samples) and the source time, so the preview and every
//! export draw the same picture, whatever was played or seeked before.

/// A zoom over source ms [start, end) at `scale` (>= 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom { pub start_ms: f64, pub end_ms: f64, pub scale: f64 }

/// What the picture shows: zoom factor and the centre of the view, in 0..1 of the source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View { pub scale: f64, pub cx: f64, pub cy: f64 }

const SPRING_OMEGA_T: f64 = 7.0;
const CHAINED_GAP_MS: f64 = 1500.0;
const STEP_MS: f64 = 25.0; // follow paths are computed at 40 Hz, from t = 0
const FOLLOW_MIN: f64 = 0.1;
const FOLLOW_MAX: f64 = 0.25;
const FOLLOW_RAMP: f64 = 0.15;

/// How long a zoom to `scale` takes on screen: 600 + 550 ln(scale) ms (0.7 s at 1.25x, 0.9 s at 1.8x).
pub fn transition_ms(scale: f64) -> f64 { 600.0 + 550.0 * scale.max(1.0).ln() }

/// A critically damped spring's rise, normalised to land exactly on 1: no jolt at the start, a soft arrival.
fn ease_spring(t: f64) -> f64 {
    let x = SPRING_OMEGA_T * t.clamp(0.0, 1.0);
    let end = 1.0 - (1.0 + SPRING_OMEGA_T) * (-SPRING_OMEGA_T).exp();
    (1.0 - (1.0 + x) * (-x).exp()) / end
}

/// Scale between `a` and `b`, interpolated in log space: a zoom is perceived as a ratio.
fn scale_lerp(a: f64, b: f64, t: f64) -> f64 {
    let a = a.max(1e-3);
    a * (b.max(1e-3) / a).powf(t)
}

/// The zoom factor at source time `ms`: each zoom ramps in to arrive as it starts and ramps out from its end; zooms at
/// most 1.5 s apart are one shot (the scale moves between theirs instead of going out and back in).
pub fn scale_at(zooms: &[Zoom], ms: f64) -> f64 {
    let mut sorted: Vec<Zoom> = zooms.iter().copied().filter(|z| z.end_ms > z.start_ms && z.scale > 1.0).collect();
    sorted.sort_by(|a, b| a.start_ms.total_cmp(&b.start_ms));
    let mut best: f64 = 1.0;
    let mut i = 0;
    while i < sorted.len() {
        // one chain: zooms close enough to hold through their gaps
        let mut j = i;
        while j + 1 < sorted.len() && sorted[j + 1].start_ms - sorted[j].end_ms <= CHAINED_GAP_MS { j += 1; }
        let (first, last) = (sorted[i], sorted[j]);
        let (t_in, t_out) = (transition_ms(first.scale), transition_ms(last.scale));
        let s = if ms < first.start_ms - t_in || ms > last.end_ms + t_out {
            1.0
        } else if ms < first.start_ms {
            scale_lerp(1.0, first.scale, ease_spring((ms - (first.start_ms - t_in)) / t_in))
        } else if ms > last.end_ms {
            scale_lerp(last.scale, 1.0, ease_spring((ms - last.end_ms) / t_out))
        } else {
            let mut s = last.scale;
            for k in i..=j {
                let z = sorted[k];
                if ms <= z.end_ms { s = z.scale; break; }
                let next = sorted[k + 1];
                if ms < next.start_ms {
                    s = scale_lerp(z.scale, next.scale, ease_spring((ms - z.end_ms) / (next.start_ms - z.end_ms).max(1.0)));
                    break;
                }
            }
            s
        };
        best = best.max(s);
        i = j + 1;
    }
    best
}

/// A smoothed path through the cursor samples, stepped at 25 ms from t = 0 (so it never depends on what was seeked).
pub struct Path { points: Vec<(f64, f64)> }

impl Path {
    /// The camera's follow path (OpenScreen's auto-follow: eases harder the further the cursor is).
    pub fn follow(samples: &[(f64, f64, f64)]) -> Path { Path::build(samples, |d| FOLLOW_MIN + (FOLLOW_MAX - FOLLOW_MIN) * (d / FOLLOW_RAMP).min(1.0)) }

    /// A lightly smoothed cursor (the "Smooth" cursor look).
    pub fn smooth(samples: &[(f64, f64, f64)], factor: f64) -> Path { Path::build(samples, |_| factor) }

    fn build(samples: &[(f64, f64, f64)], factor: impl Fn(f64) -> f64) -> Path {
        let Some(&(_, x0, y0)) = samples.first() else { return Path { points: vec![(0.5, 0.5)] } };
        let end = samples.last().map_or(0.0, |s| s.0).max(0.0);
        let steps = (end / STEP_MS).ceil() as usize + 1;
        let (mut cur, mut k) = ((x0.clamp(0.0, 1.0), y0.clamp(0.0, 1.0)), 0usize);
        // point n is the position at n steps, eased toward where the cursor was at the step before: only samples
        // from before a moment move the path at that moment (interpolating never runs ahead of the cursor)
        let mut points = Vec::with_capacity(steps + 1);
        points.push(cur);
        for n in 0..steps {
            let t = n as f64 * STEP_MS;
            while k + 1 < samples.len() && samples[k + 1].0 <= t { k += 1; }
            let target = (samples[k].1.clamp(0.0, 1.0), samples[k].2.clamp(0.0, 1.0));
            let d = ((target.0 - cur.0).powi(2) + (target.1 - cur.1).powi(2)).sqrt();
            let f = factor(d);
            cur = (cur.0 + (target.0 - cur.0) * f, cur.1 + (target.1 - cur.1) * f);
            points.push(cur);
        }
        Path { points }
    }

    /// Position at source time `ms` (between steps: interpolated).
    pub fn at(&self, ms: f64) -> (f64, f64) {
        let p = (ms.max(0.0) / STEP_MS).min((self.points.len() - 1) as f64);
        let (i, f) = (p.floor() as usize, p.fract());
        let (a, b) = (self.points[i], self.points[(i + 1).min(self.points.len() - 1)]);
        (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f)
    }
}

/// The view at source time `ms`: the zoom factor, looking at the follow path, kept inside the picture.
pub fn view_at(zooms: &[Zoom], follow: &Path, ms: f64) -> View {
    let scale = scale_at(zooms, ms);
    let half = 0.5 / scale;
    let (fx, fy) = follow.at(ms);
    View { scale, cx: fx.clamp(half, 1.0 - half), cy: fy.clamp(half, 1.0 - half) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(start: f64, end: f64, scale: f64) -> Zoom { Zoom { start_ms: start, end_ms: end, scale } }

    #[test]
    fn transition_formula() {
        assert!((transition_ms(1.0) - 600.0).abs() < 1e-9);
        assert!((transition_ms(std::f64::consts::E) - 1150.0).abs() < 1e-6);
    }

    #[test]
    fn ramps_finish_at_the_edges() {
        let zs = [z(2000.0, 4000.0, 1.8)];
        let t = transition_ms(1.8);
        assert!((scale_at(&zs, 2000.0) - 1.8).abs() < 1e-9, "fully in when the zoom starts");
        assert_eq!(scale_at(&zs, 2000.0 - t - 1.0), 1.0);
        assert_eq!(scale_at(&zs, 4000.0 + t + 1.0), 1.0);
        let mut prev = 1.0;
        for i in 1..20 {
            let s = scale_at(&zs, 2000.0 - t + t * i as f64 / 20.0);
            assert!(s > prev, "ramp rises at step {i}");
            prev = s;
        }
    }

    #[test]
    fn close_zooms_hold_through_the_gap() {
        let near = [z(1000.0, 2000.0, 1.5), z(3000.0, 4000.0, 1.5)];
        assert!(scale_at(&near, 2500.0) > 1.4, "1 s apart: no zoom out and back in");
        let far = [z(1000.0, 2000.0, 1.5), z(7000.0, 8000.0, 1.5)];
        assert_eq!(scale_at(&far, 4500.0), 1.0, "5 s apart: a real wide shot");
    }

    #[test]
    fn view_stays_inside_the_frame() {
        let follow = Path::follow(&[(0.0, 0.98, 0.98), (10000.0, 0.98, 0.98)]);
        let v = view_at(&[z(0.0, 10000.0, 1.8)], &follow, 5000.0);
        assert!((v.scale - 1.8).abs() < 1e-9);
        assert!(v.cx <= 1.0 - 0.5 / 1.8 + 1e-9 && v.cy <= 1.0 - 0.5 / 1.8 + 1e-9, "view at {} {}", v.cx, v.cy);
        let wide = view_at(&[], &follow, 5000.0);
        assert_eq!((wide.scale, wide.cx, wide.cy), (1.0, 0.5, 0.5), "unzoomed, the view is the whole frame");
    }

    #[test]
    fn follow_is_smooth_and_seek_independent() {
        let p = Path::follow(&[(0.0, 0.2, 0.2), (999.0, 0.2, 0.2), (1000.0, 0.8, 0.8), (3000.0, 0.8, 0.8)]);
        let (before, _) = p.at(990.0);
        let (step, _) = p.at(1025.0);
        let (x1, _) = p.at(3000.0);
        assert!((before - 0.2).abs() < 1e-9, "still where it was before the jump: {before}");
        assert!(step > 0.2 && step < 0.5, "eases, never jumps: {step} one step after");
        assert!((x1 - 0.8).abs() < 0.01, "arrives: {x1}");
        let (a, _) = p.at(1500.0);
        assert!(a > 0.2 && a < 0.8);
        assert_eq!(p.at(1500.0), p.at(1500.0));
    }
}
