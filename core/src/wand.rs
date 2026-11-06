// Auto-zoom planner: a port of OpenScreen's src/lib/ai-edition/timeline/zoom-suggestions.ts
// (https://github.com/getopenscreen/openscreen), MIT License:
//   Copyright (c) 2025 Siddharth Vaddem
//   Copyright (c) 2025-2026 OpenScreen contributors
// See THIRD-PARTY-NOTICES.md. Pounce plans one recording at a time (OpenScreen also plans across clips).
// Ported from Pounce's C# Wand.cs; the checks below are Program.cs WandChecks, one for one.
//
//! Not an AI feature: a deterministic pass over the clicks recorded with a take, which thinks in shots the way an
//! editor would. The video opens on the whole screen. Clicks close in time and space share one zoom, which holds
//! while the camera follows the cursor. A zoom never comes straight back after leaving. The video ends on the whole
//! screen. A still pointer is no reason to zoom; a take without clicks gets no zoom.

/// One telemetry sample from cursor.json: time (ms), position (0..1 of the recorded area), visibility, and what the
/// mouse did (move, click, double-click, right-click, middle-click, mouseup).
#[derive(Clone, Debug, PartialEq)]
pub struct CursorPoint { pub time_ms: i64, pub cx: f64, pub cy: f64, pub visible: bool, pub kind: String }

/// A planned zoom: source span, where its clicks are, and its depth (1 = 1.25x, 2 = 1.5x, 3 = 1.8x).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Suggestion { pub start: i64, pub end: i64, pub cx: f64, pub cy: f64, pub depth: usize }

/// A zoom on the timeline (source ms), as the compositor draws it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom { pub start: i64, pub end: i64, pub scale: f64, pub auto: bool }

pub const OPENING_WIDE_MS: i64 = 2500;
pub const CLOSING_WIDE_MS: i64 = 1000;
pub const STOP_CLICK_GUARD_MS: i64 = 1000;
const SHOT_MERGE_GAP_MS: i64 = 3000;
const SHOT_LEAD_MS: f64 = 500.0;
const SHOT_TAIL_MS: f64 = 1500.0;
const MIN_SHOT_HOLD_MS: f64 = 1800.0;
const MIN_WIDE_BETWEEN_MS: f64 = 1500.0;
const SHOT_FIT_MARGIN: f64 = 0.12;
const SHOT_DEPTHS: [usize; 3] = [1, 2, 3];

/// Scale of each depth (index = depth): 1.25, 1.5, 1.8, 2.2, 3.5, 5.
pub const DEPTH_SCALES: [f64; 7] = [0.0, 1.25, 1.5, 1.8, 2.2, 3.5, 5.0];

/// How long a zoom to `scale` takes on screen: 600 + 550 ln(scale) ms.
pub fn transition_ms(scale: f64) -> f64 { 600.0 + 550.0 * scale.max(1.0).ln() }

fn is_click(kind: &str) -> bool { matches!(kind, "click" | "double-click" | "right-click" | "middle-click") }

#[derive(Clone, Copy, Debug, PartialEq)]
struct Box2 { min_x: f64, max_x: f64, min_y: f64, max_y: f64 }

impl Box2 {
    fn around(x: f64, y: f64) -> Box2 { Box2 { min_x: x, max_x: x, min_y: y, max_y: y } }
    fn union(self, b: Box2) -> Box2 { Box2 { min_x: self.min_x.min(b.min_x), max_x: self.max_x.max(b.max_x), min_y: self.min_y.min(b.min_y), max_y: self.max_y.max(b.max_y) } }
}

#[derive(Clone, Copy, Debug)]
struct Shot { id: usize, start: i64, end: i64, depth: usize, b: Box2, clicks: usize }

fn js_round(x: f64) -> f64 { (x + 0.5).floor() } // Math.round: halves go up

/// The clicks a viewer sees: a press the cursor hides during is a drag an app took over (a slider), not a click.
fn detect_clicks(samples: &[CursorPoint]) -> Vec<(i64, f64, f64)> {
    const UNRELEASED_PRESS_GRACE_MS: i64 = 150;
    let mut clicks = Vec::new();
    let mut pending: Option<&CursorPoint> = None;
    let mut hidden_at: Option<i64> = None;
    let finish = |pending: &mut Option<&CursorPoint>, hidden_at: &mut Option<i64>, released: bool, clicks: &mut Vec<(i64, f64, f64)>| {
        if let Some(p) = pending.take() {
            let hidden_during = hidden_at.is_some_and(|h| released || h - p.time_ms <= UNRELEASED_PRESS_GRACE_MS);
            if !hidden_during { clicks.push((p.time_ms, p.cx, p.cy)); }
        }
        *hidden_at = None;
    };
    for s in samples {
        if is_click(&s.kind) { finish(&mut pending, &mut hidden_at, false, &mut clicks); pending = s.visible.then_some(s); }
        else if s.kind == "mouseup" { finish(&mut pending, &mut hidden_at, true, &mut clicks); } // sampled after the release: says nothing about the press
        else if pending.is_some() && !s.visible && hidden_at.is_none() { hidden_at = Some(s.time_ms); }
    }
    finish(&mut pending, &mut hidden_at, false, &mut clicks);
    clicks
}

fn fit_depth(b: Box2) -> Option<usize> {
    let size = (b.max_x - b.min_x).max(b.max_y - b.min_y) + 2.0 * SHOT_FIT_MARGIN;
    SHOT_DEPTHS.iter().copied().rfind(|&d| DEPTH_SCALES[d] * size <= 1.0)
}

fn plan_shots(clicks: &[(i64, f64, f64)], total_ms: i64, wide_until: f64, wide_from: f64) -> Vec<Shot> {
    let mut groups: Vec<(Vec<i64>, Box2)> = Vec::new();
    for &(t, x, y) in clicks {
        if let Some(g) = groups.last_mut()
            && t - *g.0.last().unwrap() <= SHOT_MERGE_GAP_MS {
                let b = g.1.union(Box2::around(x, y));
                if fit_depth(b).is_some() { g.0.push(t); g.1 = b; continue; }
            }
        groups.push((vec![t], Box2::around(x, y)));
    }
    let mut shots = Vec::new();
    for (times, b) in groups {
        let depth = fit_depth(b).unwrap_or(SHOT_DEPTHS[0]); // a group only grows while it fits
        let ramp = transition_ms(DEPTH_SCALES[depth]);
        let earliest = (wide_until + ramp).ceil().max(0.0);
        let latest = (total_ms as f64).min((wide_from - ramp).floor());
        let (first, last) = (times[0] as f64, *times.last().unwrap() as f64);
        // near the end of the axis, the zoom arrives earlier rather than holding too briefly
        let start = js_round(first - SHOT_LEAD_MS).min(latest - MIN_SHOT_HOLD_MS).max(earliest);
        let end = js_round(last + SHOT_TAIL_MS).max(start + MIN_SHOT_HOLD_MS).min(latest);
        if end - start < MIN_SHOT_HOLD_MS { continue; }
        if !times.iter().any(|&t| t as f64 >= start && t as f64 <= end) { continue; } // a zoom arriving after the fact shows nothing
        shots.push(Shot { id: shots.len(), start: start as i64, end: end as i64, depth, b, clicks: times.len() });
    }
    shots
}

#[derive(Clone, Copy)]
struct Span { start: f64, end: f64, scale: f64, shot: Option<usize> }

fn out_of(s: &Span) -> f64 { s.end + transition_ms(s.scale) }

/// No yo-yo: between two zooms, a real wide shot or none at all. Close ones merge when they fit together, else the
/// one with fewer clicks goes (the later on a tie). A zoom already on the timeline never moves.
fn resolve_shots(mut plan: Vec<Shot>, reserved: &[(i64, i64, f64)]) -> Vec<Shot> {
    let mut next_id = plan.len();
    let fixed: Vec<Span> = reserved.iter().map(|r| Span { start: r.0 as f64, end: r.1 as f64, scale: r.2, shot: None }).collect();
    loop {
        let mut spans: Vec<Span> = plan.iter().map(|s| Span { start: s.start as f64, end: s.end as f64, scale: DEPTH_SCALES[s.depth], shot: Some(s.id) })
            .chain(fixed.iter().copied()).collect();
        spans.sort_by(|a, b| a.start.total_cmp(&b.start)); // stable, like the original
        let mut reach: Option<Span> = None;
        let mut clash: Option<(Span, Span)> = None;
        for span in &spans {
            if let Some(r) = reach
                && (r.shot.is_some() || span.shot.is_some()) {
                    let wide = span.start - out_of(&r) - transition_ms(span.scale);
                    if wide < MIN_WIDE_BETWEEN_MS { clash = Some((r, *span)); break; }
                }
            if reach.is_none_or(|r| out_of(span) > out_of(&r)) { reach = Some(*span); }
        }
        let Some((a, b)) = clash else { return plan };
        let idx = |plan: &Vec<Shot>, id: usize| plan.iter().position(|s| s.id == id).unwrap();
        match (a.shot, b.shot) {
            (Some(ai), Some(bi)) => {
                let (sa, sb) = (plan[idx(&plan, ai)], plan[idx(&plan, bi)]);
                let b2 = sa.b.union(sb.b);
                if let Some(depth) = fit_depth(b2) {
                    let i = idx(&plan, ai);
                    plan[i] = Shot { id: next_id, start: sa.start, end: sa.end.max(sb.end), depth, b: b2, clicks: sa.clicks + sb.clicks };
                    next_id += 1;
                    let j = idx(&plan, bi);
                    plan.remove(j);
                } else {
                    let gone = if sa.clicks >= sb.clicks { bi } else { ai };
                    let j = idx(&plan, gone);
                    plan.remove(j);
                }
            }
            (Some(id), None) | (None, Some(id)) => { let j = idx(&plan, id); plan.remove(j); }
            (None, None) => return plan, // unreachable: a clash always involves a shot
        }
    }
}

/// Plan zooms over one recording laid from 0 (source ms). `reserved` are zooms already on the timeline: the plan
/// keeps clear of them and never moves them. The bounds keep the opening/ending wide and drop the stop click.
pub fn plan(telemetry: &[CursorPoint], total_ms: i64, reserved: &[(i64, i64, f64)], wide_until: Option<i64>, wide_from: Option<i64>, ignore_clicks_from: Option<i64>) -> Vec<Suggestion> {
    if total_ms <= 0 || telemetry.is_empty() { return vec![]; }
    let mut samples: Vec<CursorPoint> = telemetry.iter().filter(|s| s.cx.is_finite() && s.cy.is_finite()).cloned().collect();
    samples.sort_by_key(|s| s.time_ms);
    for s in &mut samples { s.time_ms = s.time_ms.clamp(0, total_ms); s.cx = s.cx.clamp(0.0, 1.0); s.cy = s.cy.clamp(0.0, 1.0); }
    let clicks: Vec<_> = detect_clicks(&samples).into_iter().filter(|c| ignore_clicks_from.is_none_or(|g| c.0 < g)).collect();
    let shots = plan_shots(&clicks, total_ms, wide_until.map_or(f64::NEG_INFINITY, |v| v as f64), wide_from.map_or(f64::INFINITY, |v| v as f64));
    let mut out = resolve_shots(shots, reserved);
    out.sort_by_key(|s| s.start);
    out.iter().map(|s| Suggestion { start: s.start, end: s.end, cx: (s.b.min_x + s.b.max_x) / 2.0, cy: (s.b.min_y + s.b.max_y) / 2.0, depth: s.depth }).collect()
}

/// The wand on a whole take: the first 2.5 s and the last 1 s stay wide, and the click that stopped the recording
/// (its last second) doesn't count. `from_ms` is where the part being made starts (a GIF's trim).
pub fn for_take(telemetry: &[CursorPoint], total_ms: i64, reserved: &[(i64, i64, f64)], from_ms: i64) -> Vec<Suggestion> {
    let last = telemetry.iter().map(|s| s.time_ms).max().unwrap_or(0);
    plan(telemetry, total_ms, reserved, Some(from_ms + OPENING_WIDE_MS), Some(total_ms - CLOSING_WIDE_MS), Some(last - STOP_CLICK_GUARD_MS))
}

/// The wand's plan as auto zooms (depth to scale), keeping clear of `keep` (your zooms).
pub fn auto_zooms(telemetry: &[CursorPoint], total_ms: i64, keep: &[Zoom], from_ms: i64) -> Vec<Zoom> {
    let reserved: Vec<(i64, i64, f64)> = keep.iter().map(|z| (z.start, z.end, z.scale)).collect();
    for_take(telemetry, total_ms, &reserved, from_ms).iter().map(|p| Zoom { start: p.start, end: p.end, scale: DEPTH_SCALES[p.depth], auto: true }).collect()
}

/// cursor.json's samples, or nothing when it's missing or unreadable (takes from before telemetry, damaged files).
pub fn load_telemetry(take_dir: &std::path::Path) -> Vec<CursorPoint> {
    let Ok(text) = std::fs::read_to_string(take_dir.join("cursor.json")) else { return vec![] };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return vec![] };
    let Some(samples) = v.get("samples").and_then(|s| s.as_array()) else { return vec![] };
    let mut out = Vec::with_capacity(samples.len());
    for s in samples {
        let (Some(t), Some(cx), Some(cy)) = (s.get("timeMs").and_then(|x| x.as_i64()), s.get("cx").and_then(|x| x.as_f64()), s.get("cy").and_then(|x| x.as_f64())) else { return vec![] };
        let visible = match s.get("visible") { None => true, Some(b) => match b.as_bool() { Some(b) => b, None => return vec![] } };
        let kind = s.get("interactionType").and_then(|k| k.as_str()).unwrap_or("move").to_string();
        out.push(CursorPoint { time_ms: t, cx, cy, visible, kind });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_k(t: i64, x: f64, y: f64, kind: &str, visible: bool) -> CursorPoint { CursorPoint { time_ms: t, cx: x, cy: y, visible, kind: kind.into() } }
    fn click(t: i64, x: f64, y: f64) -> CursorPoint { click_k(t, x, y, "click", true) }
    fn mv(t: i64, x: f64, y: f64, visible: bool, kind: &str) -> CursorPoint { CursorPoint { time_ms: t, cx: x, cy: y, visible, kind: kind.into() } }
    fn m(t: i64, x: f64, y: f64) -> CursorPoint { mv(t, x, y, true, "move") }
    fn p(t: &[CursorPoint], total: i64) -> Vec<Suggestion> { plan(t, total, &[], None, None, None) }
    fn p5(t: &[CursorPoint]) -> Vec<Suggestion> { p(t, 5000) }
    fn near(a: f64, b: f64) -> bool { (a - b).abs() < 1e-5 }
    fn spans(s: &[Suggestion]) -> String { s.iter().map(|z| format!("{}-{}", z.start, z.end)).collect::<Vec<_>>().join(" ") }

    // which clicks count
    #[test] fn hidden_click_ignored() { assert!(p5(&[click_k(2000, 0.5, 0.5, "click", false)]).is_empty()); }
    #[test] fn press_hidden_during_its_drag_ignored() { assert!(p5(&[click(1000, 0.5, 0.5), mv(1016, 0.5, 0.5, false, "move"), mv(1600, 0.7, 0.5, false, "mouseup")]).is_empty()); }
    #[test] fn click_released_before_a_later_hide_kept() {
        let r = p5(&[click(1000, 0.5, 0.5), mv(1050, 0.5, 0.5, true, "mouseup"), mv(1400, 0.5, 0.5, false, "move")]);
        assert!(r.len() == 1 && near(r[0].cx, 0.5) && near(r[0].cy, 0.5));
    }
    #[test] fn later_visible_click_after_a_hidden_drag_kept() {
        let r = p(&[click(1000, 0.5, 0.5), mv(1100, 0.6, 0.5, false, "move"), mv(1600, 0.7, 0.5, true, "mouseup"), click(4000, 0.2, 0.8)], 6000);
        assert!(r.len() == 1 && near(r[0].cx, 0.2) && near(r[0].cy, 0.8));
    }
    #[test] fn legacy_click_kept_when_hidden_much_later() {
        let r = p(&[click(1000, 0.2, 0.8), m(1050, 0.3, 0.7), mv(2000, 0.7, 0.3, false, "move")], 4000);
        assert!(r.len() == 1 && near(r[0].cx, 0.2));
    }
    #[test] fn legacy_click_rejected_when_hidden_next_tick() { assert!(p(&[click(1000, 0.2, 0.8), mv(1033, 0.25, 0.75, false, "move")], 4000).is_empty()); }
    #[test] fn tap_with_shared_release_kept() {
        let r = p(&[click(500, 0.8, 0.2), mv(600, 0.8, 0.2, true, "mouseup"), click(9000, 0.2, 0.8), mv(9500, 0.2, 0.8, false, "move")], 12000);
        assert!(r.len() == 2 && near(r[0].cx, 0.8) && near(r[1].cx, 0.2));
    }
    #[test] fn click_with_hidden_mouse_up_kept() { assert_eq!(p(&[click(1000, 0.5, 0.5), mv(1033, 0.5, 0.5, false, "mouseup")], 4000).len(), 1); }
    #[test] fn click_kinds() {
        for kind in ["click", "double-click", "right-click", "middle-click"] {
            let k = p5(&[click_k(2000, 0.3, 0.7, kind, true), m(4000, 0.4, 0.6)]);
            assert!(k.len() == 1 && near(k[0].cx, 0.3) && near(k[0].cy, 0.7), "{kind}");
        }
    }
    #[test] fn move_and_mouseup_are_not_clicks() {
        let t: Vec<_> = (0..10).map(|i| mv(i * 500, i as f64 / 10.0, i as f64 / 10.0, true, if i == 4 { "mouseup" } else { "move" })).collect();
        assert!(p5(&t).is_empty());
    }
    #[test] fn still_pointer_no_zoom() { assert!(p5(&(0..6).map(|i| m(1550 + i * 180, 0.5, 0.5)).collect::<Vec<_>>()).is_empty()); }
    #[test] fn nothing_without_telemetry() { assert!(p5(&[]).is_empty() && p5(&[m(2000, 0.3, 0.7)]).is_empty()); }

    // shots
    #[test] fn in_before_and_holds_after() {
        let t: Vec<_> = (0..10).map(|i| mv(i * 500, i as f64 / 10.0, i as f64 / 10.0, true, if i == 4 { "click" } else { "move" })).collect();
        let s = p5(&t);
        assert!(spans(&s) == "1500-3500" && near(s[0].cx, 0.4) && s[0].depth == 3, "{}", spans(&s));
    }
    #[test] fn focus_on_the_click() {
        let s = p5(&[m(1000, 0.1, 0.9), click(1200, 0.8, 0.2), m(1400, 0.12, 0.88)]);
        assert!(spans(&s) == "700-2700" && near(s[0].cx, 0.8) && near(s[0].cy, 0.2));
    }
    #[test] fn burst_framed_by_one_zoom() {
        let s = p(&[click(2000, 0.3, 0.3), click(3500, 0.36, 0.33), click(5000, 0.4, 0.35)], 9000);
        assert!(spans(&s) == "1500-6500" && s[0].depth == 3 && near(s[0].cx, 0.35) && near(s[0].cy, 0.325));
    }
    #[test] fn zooms_in_less_when_spread_wider() {
        let wider = p(&[click(2000, 0.2, 0.5), click(3000, 0.55, 0.5)], 9000);
        let widest = p(&[click(2000, 0.2, 0.5), click(3000, 0.7, 0.5)], 9000);
        assert!(spans(&wider) == "1500-4500" && wider[0].depth == 2 && widest.len() == 1 && widest[0].depth == 1);
    }
    #[test] fn never_zooms_straight_back() { assert_eq!(spans(&p(&[click(2000, 0.1, 0.1), click(2600, 0.12, 0.12), click(3200, 0.9, 0.9)], 9000)), "1500-4100"); }
    #[test] fn holds_through_a_short_gap() {
        let s = p(&[click(2000, 0.3, 0.3), click(6000, 0.34, 0.3)], 9000);
        assert!(spans(&s) == "1500-7500" && s[0].depth == 3);
    }
    #[test] fn leaves_a_real_wide_shot() { assert_eq!(spans(&p(&[click(2000, 0.1, 0.1), click(9000, 0.9, 0.9)], 12000)), "1500-3500 8500-10500"); }
    #[test] fn keeps_clear_of_a_placed_zoom() {
        let placed = [(3000, 5000, 1.8)];
        assert!(plan(&[click(7000, 0.5, 0.5)], 12000, &placed, None, None, None).is_empty());
        assert_eq!(spans(&plan(&[click(9000, 0.5, 0.5)], 12000, &placed, None, None, None)), "8500-10500");
    }
    #[test] fn keeps_clear_of_a_long_placed_zoom() { assert!(plan(&[click(12000, 0.5, 0.5)], 30000, &[(0, 20000, 1.8), (5000, 8000, 1.8)], None, None, None).is_empty()); }
    #[test] fn placed_zoom_ramps_at_its_own_depth() { assert!(plan(&[click(9000, 0.5, 0.5)], 12000, &[(3000, 5000, 5.0)], None, None, None).is_empty()); }
    #[test] fn click_at_either_end() {
        assert_eq!(spans(&p5(&[click(100, 0.1, 0.1)])), "0-1800");
        assert_eq!(spans(&p5(&[click(4800, 0.9, 0.9)])), "3200-5000");
    }

    // wide opening and ending, one recording
    #[test] fn early_click_gets_no_zoom() { assert!(for_take(&[click(1000, 0.3, 0.3), m(30000, 0.5, 0.5)], 10000, &[], 0).is_empty()); }
    #[test] fn held_back_until_the_opening_is_over() { assert_eq!(spans(&for_take(&[click(3600, 0.3, 0.3), m(30000, 0.5, 0.5)], 10000, &[], 0)), "3424-5224"); }
    #[test] fn out_a_second_before_the_end() {
        assert_eq!(spans(&for_take(&[click(7500, 0.3, 0.3), m(30000, 0.5, 0.5)], 10000, &[], 0)), "6276-8076");
        assert!(for_take(&[click(8500, 0.3, 0.3), m(30000, 0.5, 0.5)], 10000, &[], 0).is_empty());
    }
    #[test] fn ignores_the_click_that_stopped_the_recording() {
        let s = for_take(&[click(6000, 0.3, 0.3), click(19800, 0.5, 0.92), m(19900, 0.5, 0.92)], 20000, &[], 0);
        assert!(s.len() == 1 && near(s[0].cx, 0.3));
    }
    #[test] fn transition_formula() { assert!((transition_ms(1.0) - 600.0).abs() < 1e-9 && (transition_ms(std::f64::consts::E) - 1150.0).abs() < 1e-6); }
    #[test] fn no_cursor_json_no_telemetry() { assert!(load_telemetry(&std::env::temp_dir()).is_empty()); }

    // more
    #[test] fn reads_cursor_json() {
        let dir = std::env::temp_dir().join("pounce-core-test-wand");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cursor.json"), r#"{"samples":[{"timeMs":5,"cx":0.25,"cy":0.5},{"timeMs":9,"cx":0.3,"cy":0.6,"visible":false,"interactionType":"click"}]}"#).unwrap();
        let t = load_telemetry(&dir);
        assert_eq!(t, [CursorPoint { time_ms: 5, cx: 0.25, cy: 0.5, visible: true, kind: "move".into() }, CursorPoint { time_ms: 9, cx: 0.3, cy: 0.6, visible: false, kind: "click".into() }]);
        std::fs::write(dir.join("cursor.json"), "{damaged").unwrap();
        assert!(load_telemetry(&dir).is_empty());
    }
    #[test] fn auto_zooms_scale_from_depth() {
        let z = auto_zooms(&[click(3600, 0.3, 0.3), m(30000, 0.5, 0.5)], 10000, &[], 0);
        assert_eq!(z, [Zoom { start: 3424, end: 5224, scale: 1.8, auto: true }]);
    }
}
