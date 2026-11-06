//! A captured picture: top-down BGRA rows `stride` bytes apart, and where it was on the virtual screen.

#[derive(Clone, Debug, PartialEq)]
pub struct Image { pub bgra: Vec<u8>, pub width: u32, pub height: u32, pub stride: usize, pub x: i32, pub y: i32 }

impl Image {
    /// Tightly packed rows (`stride` = width * 4).
    pub fn packed(&self) -> Vec<u8> {
        let row = self.width as usize * 4;
        if self.stride == row { return self.bgra.clone(); }
        (0..self.height as usize).flat_map(|y| self.bgra[y * self.stride..y * self.stride + row].iter().copied()).collect()
    }

    /// For egui textures: RGBA, opaque.
    pub fn to_color_image(&self) -> eframe::egui::ColorImage {
        let rgba: Vec<u8> = self.packed().as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        eframe::egui::ColorImage::from_rgba_unmultiplied([self.width as usize, self.height as usize], &rgba)
    }
}

#[cfg(test)]
pub fn test_image(w: u32, h: u32) -> Image {
    let stride = w as usize * 4 + 8; // padded rows, like a real grab
    let mut bgra = vec![0u8; stride * h as usize];
    for y in 0..h as usize { for x in 0..w as usize { let o = y * stride + x * 4; bgra[o..o + 4].copy_from_slice(&[x as u8, y as u8, 200, 255]); } }
    Image { bgra, width: w, height: h, stride, x: 0, y: 0 }
}

impl Image {
    /// A box-filtered copy no wider than `max_w` (never enlarged): thumbnails stay small textures.
    pub fn thumbnail(&self, max_w: u32) -> Image {
        if self.width <= max_w || self.width == 0 { return Image { bgra: self.packed(), stride: self.width as usize * 4, ..self.clone() }; }
        let (w, h) = (max_w.max(1), ((self.height as u64 * max_w as u64) / self.width as u64).max(1) as u32);
        let mut out = vec![0u8; (w * h * 4) as usize];
        for ty in 0..h {
            let (y0, y1) = ((ty * self.height / h) as usize, (((ty + 1) * self.height).div_ceil(h)).min(self.height) as usize);
            for tx in 0..w {
                let (x0, x1) = ((tx * self.width / w) as usize, (((tx + 1) * self.width).div_ceil(w)).min(self.width) as usize);
                let mut sum = [0u32; 4];
                for y in y0..y1 { for x in x0..x1 { let o = y * self.stride + x * 4; for c in 0..4 { sum[c] += self.bgra[o + c] as u32; } } }
                let n = ((y1 - y0) * (x1 - x0)).max(1) as u32;
                let o = ((ty * w + tx) * 4) as usize;
                for c in 0..4 { out[o + c] = (sum[c] / n) as u8; }
            }
        }
        Image { bgra: out, width: w, height: h, stride: w as usize * 4, x: self.x, y: self.y }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_averages_and_keeps_aspect() {
        let mut img = test_image(4, 2);
        // make the left half black and the right half white
        for y in 0..2 { for x in 0..4 { let o = y * img.stride + x * 4; let v = if x < 2 { 0 } else { 255 }; img.bgra[o..o + 4].copy_from_slice(&[v, v, v, 255]); } }
        let t = img.thumbnail(2);
        assert_eq!((t.width, t.height, t.stride), (2, 1, 8));
        assert_eq!(&t.bgra, &[0, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(test_image(3, 3).thumbnail(10).width, 3, "never enlarged");
        // alternating black/white columns average to grey (a nearest-pixel shrink would give black or white)
        let mut stripes = test_image(4, 1);
        for x in 0..4 { let v = if x % 2 == 0 { 0 } else { 254 }; stripes.bgra[x * 4..x * 4 + 4].copy_from_slice(&[v, v, v, 255]); }
        assert_eq!(&stripes.thumbnail(2).bgra[0..3], &[127, 127, 127]);
    }

    #[test]
    fn packed_drops_row_padding() {
        let i = test_image(3, 2);
        let p = i.packed();
        assert_eq!(p.len(), 3 * 2 * 4);
        assert_eq!(&p[12..16], &[0, 1, 200, 255]); // second row, first pixel
    }
}
