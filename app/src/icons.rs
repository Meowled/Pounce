//! Pounce's icon set (Icons.cs): white line icons with rounded ends on a 16-unit grid, built from the same corner
//! brackets as the logo. The paw is the one solid mark. No emojis anywhere in the UI.
use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};
use eframe::egui::epaint::{CubicBezierShape, PathStroke};
use std::f32::consts::PI;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph { Region, Screen, Gif, Video, Play, Pause, Stop, Mic, MicOff, Discard, Wand, Split, Speed, AddZoom, Delete, Copy, Export, Paw }

impl Glyph {
    #[cfg(test)]
    pub const ALL: [Glyph; 18] = [Glyph::Region, Glyph::Screen, Glyph::Gif, Glyph::Video, Glyph::Play, Glyph::Pause, Glyph::Stop,
        Glyph::Mic, Glyph::MicOff, Glyph::Discard, Glyph::Wand, Glyph::Split, Glyph::Speed, Glyph::AddZoom,
        Glyph::Delete, Glyph::Copy, Glyph::Export, Glyph::Paw];
}

/// Grid-to-screen mapping for one draw: 16 units fit the box's shorter side, centred.
struct Grid { o: Pos2, k: f32, stroke: Stroke, color: Color32 }

impl Grid {
    fn p(&self, x: f32, y: f32) -> Pos2 { pos2(self.o.x + x * self.k, self.o.y + y * self.k) }
    fn lines(&self, out: &mut Vec<Shape>, xy: &[f32]) {
        out.push(Shape::line(xy.chunks(2).map(|c| self.p(c[0], c[1])).collect(), self.stroke));
    }
    fn closed(&self, out: &mut Vec<Shape>, xy: &[f32]) {
        out.push(Shape::closed_line(xy.chunks(2).map(|c| self.p(c[0], c[1])).collect(), self.stroke));
    }
    fn rbox(&self, out: &mut Vec<Shape>, x: f32, y: f32, w: f32, h: f32, r: f32, solid: bool) {
        let rect = Rect::from_min_max(self.p(x, y), self.p(x + w, y + h));
        let cr = (r * self.k).round().clamp(0.0, 255.0) as u8;
        out.push(if solid { Shape::rect_filled(rect, cr, self.color) }
            else { Shape::rect_stroke(rect, cr, self.stroke, eframe::egui::StrokeKind::Middle) });
    }
    fn ellipse(&self, out: &mut Vec<Shape>, cx: f32, cy: f32, rx: f32, ry: f32) {
        out.push(Shape::ellipse_stroke(self.p(cx, cy), vec2(rx * self.k, ry * self.k), self.stroke));
    }
    /// GDI-style arc: angles in degrees, clockwise from +x on a y-down grid.
    fn arc(&self, cx: f32, cy: f32, r: f32, from: f32, sweep: f32) -> Vec<Pos2> {
        (0..=16).map(|i| { let a = (from + sweep * i as f32 / 16.0) * PI / 180.0; self.p(cx + r * a.cos(), cy + r * a.sin()) }).collect()
    }
    fn brackets(&self, out: &mut Vec<Shape>) {
        self.lines(out, &[2., 5., 2., 2., 5., 2.]);
        self.lines(out, &[11., 2., 14., 2., 14., 5.]);
        self.lines(out, &[14., 11., 14., 14., 11., 14.]);
        self.lines(out, &[5., 14., 2., 14., 2., 11.]);
    }
    /// A filled shape that is star-shaped around `c` (paw pad, toes, sparkles): a triangle fan from `c`, plus a thin
    /// outline in the same colour so the edge is anti-aliased like the GDI+ original.
    fn fan(&self, out: &mut Vec<Shape>, c: (f32, f32), ring: &[(f32, f32)]) {
        let mut m = Mesh::default();
        m.colored_vertex(self.p(c.0, c.1), self.color);
        for &(x, y) in ring { m.colored_vertex(self.p(x, y), self.color); }
        let n = ring.len() as u32;
        for i in 0..n { m.add_triangle(0, 1 + i, 1 + (i + 1) % n); }
        out.push(Shape::mesh(m));
        out.push(Shape::closed_line(ring.iter().map(|&(x, y)| self.p(x, y)).collect(), PathStroke::new(0.6, self.color)));
    }
}

fn bezier(p: [(f32, f32); 4]) -> Vec<(f32, f32)> {
    let s = CubicBezierShape::from_points_stroke(p.map(|(x, y)| pos2(x, y)), false, Color32::TRANSPARENT, Stroke::NONE);
    s.flatten(Some(0.02)).into_iter().map(|q| (q.x, q.y)).collect()
}

/// The paw's main pad (Icons.PawPad): a soft rounded triangle, wider at the base, with a slight dip in the bottom.
fn pad_ring() -> Vec<(f32, f32)> {
    let segs = [
        [(8.0, 7.9), (5.6, 7.9), (3.4, 10.6), (3.4, 12.4)],
        [(3.4, 12.4), (3.4, 13.7), (4.5, 14.4), (5.7, 14.4)],
        [(5.7, 14.4), (6.7, 14.4), (7.2, 13.9), (8.0, 13.9)],
        [(8.0, 13.9), (8.8, 13.9), (9.3, 14.4), (10.3, 14.4)],
        [(10.3, 14.4), (11.5, 14.4), (12.6, 13.7), (12.6, 12.4)],
        [(12.6, 12.4), (12.6, 10.6), (10.4, 7.9), (8.0, 7.9)],
    ];
    let mut ring: Vec<(f32, f32)> = segs.iter().flat_map(|s| { let mut v = bezier(*s); v.pop(); v }).collect();
    ring.dedup();
    ring
}

const TOES: [(f32, f32, f32, f32, f32); 4] = [(2.6, 7.0, 1.35, 1.75, -28.0), (5.75, 3.7, 1.45, 1.95, -10.0), (10.25, 3.7, 1.45, 1.95, 10.0), (13.4, 7.0, 1.35, 1.75, 28.0)];

fn toe_ring(x: f32, y: f32, rx: f32, ry: f32, deg: f32) -> Vec<(f32, f32)> {
    let (s, c) = (deg * PI / 180.0).sin_cos();
    (0..32).map(|i| { let a = i as f32 * 2.0 * PI / 32.0; let (ex, ey) = (rx * a.cos(), ry * a.sin()); (x + ex * c - ey * s, y + ex * s + ey * c) }).collect()
}

fn sparkle_ring(cx: f32, cy: f32, r: f32) -> Vec<(f32, f32)> {
    let q = r * 0.18;
    let mut v = Vec::new();
    for seg in [[(cx, cy - r), (cx + q, cy - q), (cx + q, cy - q), (cx + r, cy)], [(cx + r, cy), (cx + q, cy + q), (cx + q, cy + q), (cx, cy + r)],
        [(cx, cy + r), (cx - q, cy + q), (cx - q, cy + q), (cx - r, cy)], [(cx - r, cy), (cx - q, cy - q), (cx - q, cy - q), (cx, cy - r)]] {
        let mut b = bezier(seg); b.pop(); v.extend(b);
    }
    v
}

/// Shapes for `glyph` scaled to fit `rect`. Strokes are 8% of the box (at least 1.25 px).
pub fn shapes(glyph: Glyph, rect: Rect, color: Color32) -> Vec<Shape> {
    let k = rect.width().min(rect.height()) / 16.0;
    let mut out = Vec::new();
    if k <= 0.0 { return out; }
    let o = pos2(rect.min.x + (rect.width() - 16.0 * k) / 2.0, rect.min.y + (rect.height() - 16.0 * k) / 2.0);
    let g = Grid { o, k, stroke: Stroke::new((16.0 * k * 0.08).max(1.25), color), color };
    let mic = |out: &mut Vec<Shape>| {
        g.rbox(out, 6., 1.5, 4., 8., 2., false);
        out.push(Shape::line(g.arc(8., 7.5, 4.5, 0., 180.), g.stroke));
        g.lines(out, &[8., 12., 8., 14.5]);
    };
    match glyph {
        Glyph::Region => g.brackets(&mut out),
        Glyph::Screen => { g.rbox(&mut out, 2., 3., 12., 8.5, 1.5, false); g.lines(&mut out, &[6., 14., 10., 14.]); g.lines(&mut out, &[8., 11.5, 8., 14.]); }
        Glyph::Gif => { g.brackets(&mut out); g.closed(&mut out, &[6.5, 5.5, 6.5, 10.5, 10.5, 8.]); }
        Glyph::Video => { g.rbox(&mut out, 1.5, 4., 9., 8., 1.5, false); g.lines(&mut out, &[10.5, 7., 14.5, 4.5, 14.5, 11.5, 10.5, 9.]); }
        Glyph::Play => g.closed(&mut out, &[5., 3.5, 5., 12.5, 12.5, 8.]),
        Glyph::Pause => { g.lines(&mut out, &[5.5, 3.5, 5.5, 12.5]); g.lines(&mut out, &[10.5, 3.5, 10.5, 12.5]); }
        Glyph::Stop => g.rbox(&mut out, 4., 4., 8., 8., 1.5, true),
        Glyph::Mic => mic(&mut out),
        Glyph::MicOff => { mic(&mut out); g.lines(&mut out, &[3., 2., 13., 14.]); }
        Glyph::Discard => { g.lines(&mut out, &[4., 4., 12., 12.]); g.lines(&mut out, &[12., 4., 4., 12.]); }
        Glyph::Wand => {
            // a 2.2 x 12 stick turned 45 degrees about (6.4, 9.6), with a band near its tip, and two sparkles
            let (s, c) = (PI / 4.0).sin_cos();
            let rot = |x: f32, y: f32| [6.4 + x * c - y * s, 9.6 + x * s + y * c];
            let corners: Vec<f32> = [(-1.1, -6.0), (1.1, -6.0), (1.1, 6.0), (-1.1, 6.0)].iter().flat_map(|&(x, y)| rot(x, y)).collect();
            g.closed(&mut out, &corners);
            let band: Vec<f32> = [(-1.1, -3.2), (1.1, -3.2)].iter().flat_map(|&(x, y)| rot(x, y)).collect();
            g.lines(&mut out, &band);
            g.fan(&mut out, (12.6, 3.4), &sparkle_ring(12.6, 3.4, 2.6));
            g.fan(&mut out, (4.3, 3.0), &sparkle_ring(4.3, 3.0, 1.5));
        }
        Glyph::Split => { g.lines(&mut out, &[8., 1.5, 8., 14.5]); g.lines(&mut out, &[5., 5., 2., 8., 5., 11.]); g.lines(&mut out, &[11., 5., 14., 8., 11., 11.]); }
        Glyph::Speed => { g.closed(&mut out, &[2., 4., 7., 8., 2., 12.]); g.closed(&mut out, &[8.5, 4., 13.5, 8., 8.5, 12.]); }
        Glyph::AddZoom => { g.ellipse(&mut out, 7., 7., 4.5, 4.5); g.lines(&mut out, &[10.5, 10.5, 14., 14.]); g.lines(&mut out, &[7., 5., 7., 9.]); g.lines(&mut out, &[5., 7., 9., 7.]); }
        Glyph::Delete => { g.lines(&mut out, &[2.5, 4.5, 13.5, 4.5]); g.lines(&mut out, &[6., 4.5, 6., 2.5, 10., 2.5, 10., 4.5]); g.lines(&mut out, &[4., 4.5, 4.7, 13.5, 11.3, 13.5, 12., 4.5]); }
        Glyph::Copy => {
            g.rbox(&mut out, 5., 5., 9., 9., 1.5, false);
            // the sheet behind: its top-left corner only (Icons.cs path), corners of radius 1.5
            let mut pts = vec![g.p(11., 5.)];
            pts.extend(g.arc(9.5, 3.5, 1.5, 0., -90.));
            pts.extend(g.arc(3.5, 3.5, 1.5, 270., -90.));
            pts.extend(g.arc(3.5, 9.5, 1.5, 180., -90.));
            pts.push(g.p(5., 11.));
            out.push(Shape::line(pts, g.stroke));
        }
        Glyph::Export => {
            g.lines(&mut out, &[8., 10., 8., 2.]);
            g.lines(&mut out, &[5., 5., 8., 2., 11., 5.]);
            let mut pts = vec![g.p(2.5, 9.5)];
            pts.extend(g.arc(4., 12.5, 1.5, 180., -90.));
            pts.extend(g.arc(12., 12.5, 1.5, 90., -90.));
            pts.push(g.p(13.5, 9.5));
            out.push(Shape::line(pts, g.stroke));
        }
        Glyph::Paw => {
            g.fan(&mut out, (8.0, 11.6), &pad_ring());
            for (x, y, rx, ry, d) in TOES { g.fan(&mut out, (x, y), &toe_ring(x, y, rx, ry, d)); }
        }
    }
    out
}

pub fn paint(p: &Painter, glyph: Glyph, rect: Rect, color: Color32) { p.extend(shapes(glyph, rect, color)); }

/// The square the paw is drawn in so its outline (toes to pad) is centred on `c` (user 2026-11-05: centred on the
/// buttons, not by its mass).
pub fn paw_rect(c: Pos2, size: f32) -> Rect {
    static OFF: OnceLock<(f32, f32)> = OnceLock::new();
    let (dx, dy) = *OFF.get_or_init(|| {
        let pts: Vec<(f32, f32)> = paw_rings().into_iter().flatten().collect();
        let (x0, x1) = pts.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let (y0, y1) = pts.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        ((x0 + x1) / 32.0 - 0.5, (y0 + y1) / 32.0 - 0.5)
    });
    Rect::from_min_size(pos2(c.x - size / 2.0 - dx * size, c.y - size / 2.0 - dy * size), vec2(size, size))
}

/// The paw's outlines on its 16-unit grid: the pad, then the four toes.
fn paw_rings() -> Vec<Vec<(f32, f32)>> {
    let mut v = vec![pad_ring()];
    v.extend(TOES.iter().map(|&(x, y, rx, ry, d)| toe_ring(x, y, rx, ry, d)));
    v
}

fn inside(ring: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut odd = false;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        if (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0) { odd = !odd; }
    }
    odd
}

/// The tucked paw button as a `d`x`d` bitmap with soft edges (premultiplied BGRA, top-down): what `panel::paw_button`
/// draws at rest, for a window with per-pixel transparency (a window region can only cut hard, pixelated edges).
pub fn paw_button_bitmap(d: usize) -> Vec<u8> {
    const N: usize = 4; // 4x4 samples a pixel
    let half = d as f32 / 2.0;
    let w = (half / 40.0).max(1.0); // the rim, as paw_button
    let r = half - w / 2.0;
    let (top, bottom) = (Color32::from_rgb(255, 97, 97), Color32::from_rgb(176, 24, 32));
    let paw = paw_rect(pos2(half, half), r * 1.12);
    let (rings, u) = (paw_rings(), paw.width() / 16.0);
    let mut out = vec![0u8; d * d * 4];
    for py in 0..d {
        for px in 0..d {
            let mut acc = [0f32; 4]; // premultiplied r g b a
            for s in 0..N * N {
                let (x, y) = (px as f32 + (s % N) as f32 / N as f32 + 0.5 / N as f32, py as f32 + (s / N) as f32 / N as f32 + 0.5 / N as f32);
                let dist = ((x - half).powi(2) + (y - half).powi(2)).sqrt();
                let mut c = [0f32; 4];
                if dist <= r {
                    let g = top.lerp_to_gamma(bottom, ((y - (half - r)) / (2.0 * r)).clamp(0.0, 1.0));
                    c = [g.r() as f32 / 255.0, g.g() as f32 / 255.0, g.b() as f32 / 255.0, 1.0];
                    let (ux, uy) = ((x - paw.min.x) / u, (y - paw.min.y) / u);
                    if paw.contains(pos2(x, y)) && rings.iter().any(|ring| inside(ring, ux, uy)) { c = [1.0; 4]; }
                }
                if (dist - r).abs() <= w / 2.0 { let k = 70.0 / 255.0; for ch in &mut c { *ch = *ch * (1.0 - k) + k; } }
                for i in 0..4 { acc[i] += c[i]; }
            }
            let o = (py * d + px) * 4;
            let q = |v: f32| (v / (N * N) as f32 * 255.0).round() as u8;
            out[o..o + 4].copy_from_slice(&[q(acc[2]), q(acc[1]), q(acc[0]), q(acc[3])]);
        }
    }
    out
}

/// The paw centred on `c` by its outline, fitting a square of side `size`.
pub fn paint_paw(p: &Painter, c: Pos2, size: f32, color: Color32) { paint(p, Glyph::Paw, paw_rect(c, size), color); }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_draws() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(20.0, 20.0));
        for g in Glyph::ALL { assert!(!shapes(g, r, Color32::WHITE).is_empty(), "{g:?}"); }
        assert!(shapes(Glyph::Paw, Rect::NOTHING, Color32::WHITE).is_empty());
    }

    #[test]
    fn glyphs_stay_in_their_box() {
        let r = Rect::from_min_size(pos2(100.0, 50.0), vec2(32.0, 20.0)); // wider than tall: 16 units fit the height
        for g in Glyph::ALL {
            let b = shapes(g, r, Color32::WHITE).iter().fold(Rect::NOTHING, |a, s| a.union(s.visual_bounding_rect()));
            assert!(r.expand(2.0).contains_rect(b), "{g:?} {b:?}");
        }
    }

    #[test]
    fn the_paw_outline_is_centred() {
        for (c, size) in [(pos2(50.0, 50.0), 40.0), (pos2(14.0, 38.0), 28.0), (pos2(100.5, 7.25), 21.28)] {
            let b = shapes(Glyph::Paw, paw_rect(c, size), Color32::WHITE).iter().fold(Rect::NOTHING, |a, s| a.union(s.visual_bounding_rect()));
            assert!((b.center() - c).length() < 0.02 * size, "{c:?} {size}: outline centre {:?}", b.center());
        }
    }

    #[test]
    fn the_paw_button_bitmap_has_soft_edges() {
        let d = 64;
        let px = paw_button_bitmap(d);
        assert_eq!(px.len(), d * d * 4);
        let at = |x: usize, y: usize| { let i = (y * d + x) * 4; (px[i], px[i + 1], px[i + 2], px[i + 3]) }; // b g r a
        assert_eq!(at(0, 0).3, 0, "outside the disc: clear");
        let edge = at(0, 32).3;
        assert!(edge > 0 && edge < 255, "the rim is partly covered, not cut: {edge}");
        let (b, g, r, a) = at(32, 60);
        assert!(a == 255 && r > 150 && g < 80 && b < 80, "red below the pad: {:?}", (b, g, r, a));
        let (b, g, r, a) = at(32, 40);
        assert!(a == 255 && r > 240 && g > 240 && b > 240, "white on the pad: {:?}", (b, g, r, a));
        assert!(px.chunks(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]), "premultiplied");
    }
}
