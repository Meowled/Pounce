//! Screenshot editing (Imaging.cs, Editor.cs): crop, cut out, pixelate, undo history, window and view sizing.
//! Edits are baked into the pixels (Greenshot-style).
// ponytail: annotations can't be re-selected after placing; switch to a shape list if moving them matters.

/// A packed top-down BGRA picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Bgra { pub px: Vec<u8>, pub w: u32, pub h: u32 }

impl Bgra {
    fn row(&self, y: u32) -> &[u8] { let s = (y * self.w * 4) as usize; &self.px[s..s + self.w as usize * 4] }
}

/// The part of `src` inside (x, y, w, h), clipped to the image. None when under 2 px either way.
pub fn crop(src: &Bgra, x: i32, y: i32, w: i32, h: i32) -> Option<Bgra> {
    let (l, t) = (x.max(0), y.max(0));
    let (r, b) = ((x + w).min(src.w as i32), (y + h).min(src.h as i32));
    if r - l < 2 || b - t < 2 { return None; }
    let mut px = Vec::with_capacity(((r - l) * (b - t) * 4) as usize);
    for yy in t..b { px.extend_from_slice(&src.row(yy as u32)[(l * 4) as usize..(r * 4) as usize]); }
    Some(Bgra { px, w: (r - l) as u32, h: (b - t) as u32 })
}

/// Removes the strip between p and q (rows if the drag is mostly vertical, else columns) and closes the gap.
/// None when the strip is under 2 px or the whole image.
pub fn cut_out(src: &Bgra, p: (f32, f32), q: (f32, f32)) -> Option<Bgra> {
    let rows = (q.1 - p.1).abs() >= (q.0 - p.0).abs();
    let len = if rows { src.h } else { src.w } as i32;
    let (a, b) = if rows { (p.1, q.1) } else { (p.0, q.0) };
    let lo = (a.min(b).round() as i32).clamp(0, len);
    let hi = (a.max(b).round() as i32).clamp(0, len);
    let cut = hi - lo;
    if cut < 2 || cut >= len { return None; }
    let (lo, hi) = (lo as usize, hi as usize);
    if rows {
        let w4 = src.w as usize * 4;
        let mut px = src.px[..lo * w4].to_vec();
        px.extend_from_slice(&src.px[hi * w4..]);
        Some(Bgra { px, w: src.w, h: src.h - cut as u32 })
    } else {
        let mut px = Vec::with_capacity(src.px.len() - src.h as usize * cut as usize * 4);
        for y in 0..src.h { let r = src.row(y); px.extend_from_slice(&r[..lo * 4]); px.extend_from_slice(&r[hi * 4..]); }
        Some(Bgra { px, w: src.w - cut as u32, h: src.h })
    }
}

/// Blocks of about `block` px inside (x, y, w, h), each the average of its pixels (cosmetic only: pixelated text can
/// sometimes be recovered, so Smart Redact uses solid bars). Clipped to the image; under 2 px does nothing.
pub fn pixelate(b: &mut Bgra, x: i32, y: i32, w: i32, h: i32, block: u32) {
    let (l, t) = (x.max(0), y.max(0));
    let (r, bot) = ((x + w).min(b.w as i32), (y + h).min(b.h as i32));
    let (rw, rh) = ((r - l).max(0) as u32, (bot - t).max(0) as u32);
    if rw < 2 || rh < 2 { return; }
    let (sw, sh) = ((rw / block.max(1)).max(1), (rh / block.max(1)).max(1));
    // the small picture: each cell averages the pixels it covers (all edges inside the rect: no fringe)
    let mut small = vec![[0u8; 4]; (sw * sh) as usize];
    for cy in 0..sh {
        for cx in 0..sw {
            let (x0, x1) = (cx * rw / sw, ((cx + 1) * rw / sw).max(cx * rw / sw + 1));
            let (y0, y1) = (cy * rh / sh, ((cy + 1) * rh / sh).max(cy * rh / sh + 1));
            let mut sum = [0u32; 4];
            for yy in y0..y1 { for xx in x0..x1 {
                let o = (((t as u32 + yy) * b.w + l as u32 + xx) * 4) as usize;
                for c in 0..4 { sum[c] += b.px[o + c] as u32; }
            } }
            let n = (x1 - x0) * (y1 - y0);
            small[(cy * sw + cx) as usize] = sum.map(|s| ((s + n / 2) / n) as u8);
        }
    }
    // nearest-neighbour back up into the rect
    for yy in 0..rh { for xx in 0..rw {
        let c = small[((yy * sh / rh) * sw + xx * sw / rw) as usize];
        let o = (((t as u32 + yy) * b.w + l as u32 + xx) * 4) as usize;
        b.px[o..o + 4].copy_from_slice(&c);
    } }
}

/// One undo stack for every operation: full snapshots plus the step counter, at most 30; a new edit clears redo.
// ponytail: full-bitmap snapshots, ~8 MB each at 1080p
#[derive(Default)]
pub struct History { undo: Vec<(Bgra, u32)>, redo: Vec<(Bgra, u32)> }

impl History {
    /// Records the picture as it was before an edit.
    pub fn push(&mut self, before: Bgra, step: u32) {
        self.undo.push((before, step));
        if self.undo.len() > 30 { self.undo.remove(0); }
        self.redo.clear();
    }
    pub fn undo(&mut self, current: Bgra, step: u32) -> Option<(Bgra, u32)> {
        let back = self.undo.pop()?;
        self.redo.push((current, step));
        Some(back)
    }
    pub fn redo(&mut self, current: Bgra, step: u32) -> Option<(Bgra, u32)> {
        let fwd = self.redo.pop()?;
        self.undo.push((current, step));
        Some(fwd)
    }
}

/// Bilinear resize to `w` x `h` (pixel centres aligned, edges clamped).
pub fn resize(src: &Bgra, w: u32, h: u32) -> Bgra {
    let (w, h) = (w.max(1), h.max(1));
    let mut px = vec![0u8; (w * h * 4) as usize];
    let fx = src.w as f32 / w as f32;
    let fy = src.h as f32 / h as f32;
    for y in 0..h {
        let sy = ((y as f32 + 0.5) * fy - 0.5).clamp(0.0, (src.h - 1) as f32);
        let (y0, ty) = (sy.floor() as u32, sy.fract());
        let y1 = (y0 + 1).min(src.h - 1);
        for x in 0..w {
            let sx = ((x as f32 + 0.5) * fx - 0.5).clamp(0.0, (src.w - 1) as f32);
            let (x0, tx) = (sx.floor() as u32, sx.fract());
            let x1 = (x0 + 1).min(src.w - 1);
            let p = |xx: u32, yy: u32, c: usize| src.px[((yy * src.w + xx) * 4) as usize + c] as f32;
            let o = ((y * w + x) * 4) as usize;
            for c in 0..4 {
                let top = p(x0, y0, c) * (1.0 - tx) + p(x1, y0, c) * tx;
                let bot = p(x0, y1, c) * (1.0 - tx) + p(x1, y1, c) * tx;
                px[o + c] = (top * (1.0 - ty) + bot * ty).round() as u8;
            }
        }
    }
    Bgra { px, w, h }
}

/// The canvas view scale: fit inside `area` less `pad` on each side, never upscaled, at least 0.01.
pub fn fit_scale(img: (u32, u32), area: (f32, f32), pad: f32) -> f32 {
    let k = ((area.0 - 2.0 * pad) / img.0 as f32).min((area.1 - 2.0 * pad) / img.1 as f32).min(1.0);
    if k <= 0.01 { 0.01 } else { k }
}

/// The editor window in physical pixels (Editor.OnLoad): the image plus 80·S, the 56·S toolbar, 36·S status bar and
/// the title bar; at least 1180x640·S; at most 92% of the work area. Truncates like the C# casts.
pub fn editor_size(img: (u32, u32), work: (i32, i32), scale: f32, title: i32) -> (i32, i32) {
    let s = |v: f32| (v * scale) as i32;
    let w = (img.0 as i32 + s(80.0)).max(s(1180.0)).min((work.0 as f32 * 0.92) as i32);
    let h = (img.1 as i32 + s(80.0) + s(56.0) + s(36.0) + title).max(s(640.0)).min((work.1 as f32 * 0.92) as i32);
    (w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// pixel (x, y) = [x, y, 7, 255]
    fn img(w: u32, h: u32) -> Bgra {
        let mut px = Vec::new();
        for y in 0..h { for x in 0..w { px.extend_from_slice(&[x as u8, y as u8, 7, 255]); } }
        Bgra { px, w, h }
    }
    fn at(b: &Bgra, x: u32, y: u32) -> [u8; 4] { let o = ((y * b.w + x) * 4) as usize; b.px[o..o + 4].try_into().unwrap() }

    #[test]
    fn crop_basic() {
        let c = crop(&img(10, 8), 2, 3, 4, 5).unwrap();
        assert_eq!((c.w, c.h), (4, 5));
        assert_eq!(at(&c, 0, 0), [2, 3, 7, 255]);
        assert_eq!((crop(&img(10, 8), 8, 6, 10, 10).unwrap().w, crop(&img(10, 8), 8, 6, 10, 10).unwrap().h), (2, 2), "clipped to the image");
    }

    #[test]
    fn crop_refuses_tiny() {
        assert!(crop(&img(10, 8), 2, 3, 1, 5).is_none());
        assert!(crop(&img(10, 8), 9, 3, 5, 5).is_none(), "1 px left after clipping");
    }

    #[test]
    fn cut_rows() {
        let c = cut_out(&img(10, 10), (2.0, 3.0), (3.0, 7.0)).unwrap();
        assert_eq!((c.w, c.h), (10, 6));
        assert_eq!(at(&c, 0, 2), [0, 2, 7, 255]);
        assert_eq!(at(&c, 0, 3), [0, 7, 7, 255], "the gap is closed");
    }

    #[test]
    fn cut_cols() {
        let c = cut_out(&img(10, 10), (2.0, 5.0), (6.0, 6.0)).unwrap();
        assert_eq!((c.w, c.h), (6, 10));
        assert_eq!(at(&c, 2, 0), [6, 0, 7, 255]);
    }

    #[test]
    fn cut_refuses_whole_and_tiny() {
        assert!(cut_out(&img(10, 10), (0.0, 0.0), (1.0, 10.0)).is_none(), "the whole image");
        assert!(cut_out(&img(10, 10), (0.0, 4.0), (0.0, 5.0)).is_none(), "under 2 px");
    }

    #[test]
    fn pixelate_blocks_are_flat() {
        let mut b = img(16, 16);
        pixelate(&mut b, 0, 0, 8, 8, 4);
        assert_eq!(at(&b, 0, 0), at(&b, 3, 3));
        assert_eq!(at(&b, 4, 4), at(&b, 7, 7));
        assert_ne!(at(&b, 0, 0), at(&b, 4, 4));
        assert_eq!(at(&b, 1, 1)[0], 2, "a block is its rounded average: (0+1+2+3)/4 = 1.5");
        assert_eq!(at(&b, 12, 12), [12, 12, 7, 255], "outside the rect untouched");
    }

    #[test]
    fn history_undo_redo_and_step() {
        let mut h = History::default();
        let (a, b) = (img(2, 2), img(3, 3));
        h.push(a.clone(), 1);
        let (back, step) = h.undo(b.clone(), 2).unwrap();
        assert_eq!((back, step), (a.clone(), 1));
        let (fwd, step) = h.redo(a, 1).unwrap();
        assert_eq!((fwd, step), (b, 2));
        assert!(h.redo(img(1, 1), 0).is_none());
    }

    #[test]
    fn history_caps_at_30() {
        let mut h = History::default();
        for i in 0..35 { h.push(img(1, 1), i); }
        let mut n = 0;
        while h.undo(img(1, 1), 0).is_some() { n += 1; }
        assert_eq!(n, 30);
    }

    #[test]
    fn new_edit_clears_redo() {
        let mut h = History::default();
        h.push(img(1, 1), 1);
        h.undo(img(2, 2), 2);
        h.push(img(3, 3), 3);
        assert!(h.redo(img(4, 4), 4).is_none());
    }

    #[test]
    fn fit_scale_never_upscales() {
        assert_eq!(fit_scale((100, 100), (1000.0, 800.0), 32.0), 1.0);
        assert_eq!(fit_scale((4000, 2000), (1000.0, 800.0), 32.0), (1000.0 - 64.0) / 4000.0);
        assert_eq!(fit_scale((100_000, 10), (100.0, 100.0), 32.0), 0.01);
    }

    #[test]
    fn resize_doubles_and_interpolates() {
        let b = Bgra { px: vec![0, 0, 0, 255, 200, 200, 200, 255], w: 2, h: 1 };
        let r = resize(&b, 4, 2);
        assert_eq!((r.w, r.h), (4, 2));
        assert_eq!(&r.px[0..4], &[0, 0, 0, 255]);
        assert_eq!(&r.px[12..16], &[200, 200, 200, 255]);
        let mid = r.px[4];
        assert!(mid > 0 && mid < 200, "in between: {mid}");
    }

    #[test]
    fn editor_size_rules() {
        // physical pixels at scale 1.25, 31 px of title bar
        assert_eq!(editor_size((400, 300), (3840, 2080), 1.25, 31), (1475, 800)); // the 1180x640 minimum
        assert_eq!(editor_size((3840, 2160), (3840, 2080), 1.25, 31), ((3840.0 * 0.92) as i32, (2080.0 * 0.92) as i32));
        assert_eq!(editor_size((1400, 500), (3840, 2080), 1.0, 31), (1480, 703)); // 500 + 80 pad + 56 bar + 36 status + 31 title
    }
}
