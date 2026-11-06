//! Draws one monitor's slice of the capture overlay with Direct2D (GPU). Everything is laid out in virtual-screen
//! coordinates and a per-monitor translation maps it onto that monitor, so selections and badges that straddle
//! monitors line up exactly.

use std::cell::RefCell;
use std::collections::HashMap;

use windows_numerics::{Matrix3x2, Vector2};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::{Result, w};

// Raycast DESIGN.md tokens, same as the C# app.
const CANVAS: u32 = 0x07080a;
const SURFACE: u32 = 0x0d0d0d;
const HAIRLINE: u32 = 0x242728;
const INK: u32 = 0xf4f4f6;
const BODY: u32 = 0xcdcdcd;
const MUTE: u32 = 0x9c9c9d;
const BLUE: u32 = 0x57c1ff;
const KEYCAP: u32 = 0x1a1b1d;

pub fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xff) as f32 / 255.0,
        g: ((rgb >> 8) & 0xff) as f32 / 255.0,
        b: (rgb & 0xff) as f32 / 255.0,
        a,
    }
}

fn rf(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F { D2D_RECT_F { left: l, top: t, right: r, bottom: b } }
fn rr(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT { D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius } }
fn v(x: f32, y: f32) -> Vector2 { Vector2 { X: x, Y: y } }
fn of(r: RECT) -> D2D_RECT_F { rf(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32) }

/// Device-independent resources, created once. Must come from the same factory as the device contexts that use them.
pub struct Res {
    dw: IDWriteFactory,
    dash: ID2D1StrokeStyle,
    fmts: RefCell<HashMap<(u32, bool, bool), IDWriteTextFormat>>,
}

impl Res {
    pub fn new(d2d: &ID2D1Factory1) -> Result<Self> {
        unsafe {
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let props = D2D1_STROKE_STYLE_PROPERTIES { dashStyle: D2D1_DASH_STYLE_CUSTOM, ..Default::default() };
            let base: &ID2D1Factory = d2d; // the v1 overload wants the newer struct
            let dash = base.CreateStrokeStyle(&props, Some(&[4.0, 4.0]))?;
            Ok(Self { dw, dash, fmts: RefCell::new(HashMap::new()) })
        }
    }

    fn fmt(&self, px: f32, bold: bool, center: bool) -> Result<IDWriteTextFormat> {
        let key = ((px * 10.0) as u32, bold, center);
        if let Some(f) = self.fmts.borrow().get(&key) { return Ok(f.clone()); }
        let f = unsafe {
            let f = self.dw.CreateTextFormat(
                w!("Segoe UI Variable Text"), None,
                if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL },
                DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px, w!("en-us"))?;
            f.SetTextAlignment(if center { DWRITE_TEXT_ALIGNMENT_CENTER } else { DWRITE_TEXT_ALIGNMENT_LEADING })?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?; // vertical centring is done by cap height in text()
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f
        };
        self.fmts.borrow_mut().insert(key, f.clone());
        Ok(f)
    }

    fn width(&self, s: &str, px: f32, bold: bool) -> Result<f32> {
        let text: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let layout = self.dw.CreateTextLayout(&text, &self.fmt(px, bold, false)?, 4096.0, 512.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            Ok(m.widthIncludingTrailingWhitespace)
        }
    }
}

/// Why the overlay is up: a screenshot, or picking the area to record (no colour pick, no image composed).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Purpose { #[default] Screenshot, Record }

/// What one monitor should show right now.
pub struct Scene {
    pub purpose: Purpose,
    pub monitor: RECT,         // this render target's monitor, virtual coords
    pub cursor_monitor: RECT,  // where the loupe and hint live
    pub cur: (i32, i32),       // virtual
    pub sel: Option<RECT>,     // virtual; a snapped window or the drag rectangle
    pub dragging: bool,
    pub s: f32,                // UI scale of the cursor's monitor
    pub pixel: Option<u32>,    // colour under the cursor, 0xRRGGBB (None until that monitor's pixels are read)
}

pub fn draw(rt: &ID2D1RenderTarget, res: &Res, bmp: &ID2D1Bitmap, sc: &Scene) -> Result<()> {
    unsafe {
        let m = sc.monitor;
        rt.SetTransform(&Matrix3x2::translation(-m.left as f32, -m.top as f32));
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        let b = rt.CreateSolidColorBrush(&color(0, 1.0), None)?;
        let mon = of(m);
        rt.DrawBitmap(bmp, Some(&mon), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);

        // dim everything except the selection
        b.SetColor(&color(CANVAS, 0.59));
        let lit = sc.sel.map(of).and_then(|s| {
            let x = rf(s.left.max(mon.left), s.top.max(mon.top), s.right.min(mon.right), s.bottom.min(mon.bottom));
            (x.right > x.left && x.bottom > x.top).then_some(x)
        });
        match lit {
            None => rt.FillRectangle(&mon, &b),
            Some(s) => {
                rt.FillRectangle(&rf(mon.left, mon.top, mon.right, s.top), &b);
                rt.FillRectangle(&rf(mon.left, s.bottom, mon.right, mon.bottom), &b);
                rt.FillRectangle(&rf(mon.left, s.top, s.left, s.bottom), &b);
                rt.FillRectangle(&rf(s.right, s.top, mon.right, s.bottom), &b);
            }
        }

        let here = sc.monitor == sc.cursor_monitor;
        let (cx, cy) = (sc.cur.0 as f32 + 0.5, sc.cur.1 as f32 + 0.5);
        if here {
            b.SetColor(&color(0xffffff, 0.24));
            rt.DrawLine(v(mon.left, cy), v(mon.right, cy), &b, 1.0, &res.dash);
            rt.DrawLine(v(cx, mon.top), v(cx, mon.bottom), &b, 1.0, &res.dash);
        }

        let s = sc.s;
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        if let Some(sel) = sc.sel {
            // white hairline while dragging; thicker blue while snapping to a window
            let (col, wdt) = if sc.dragging { (0xffffff, 1.0) } else { (BLUE, (2.0 * s).round()) };
            let r = of(sel);
            b.SetColor(&color(col, 1.0));
            rt.DrawRectangle(&rf(r.left + wdt / 2.0, r.top + wdt / 2.0, r.right - wdt / 2.0, r.bottom - wdt / 2.0), &b, wdt, None);
            badge(rt, res, &b, sel, sc)?;
        }
        if here {
            loupe(rt, res, &b, bmp, sc)?;
            if !sc.dragging { hint(rt, res, &b, sc)?; }
            // the cursor, drawn with the picture so it never runs ahead of the selection (the system one is hidden)
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            let arm = (10.0 * s).round();
            for (col, wdt) in [(0x000000, (3.0 * s).round().max(3.0)), (0xffffff, s.round().max(1.0))] {
                b.SetColor(&color(col, 1.0));
                rt.DrawLine(v(cx - arm, cy), v(cx + arm + 1.0, cy), &b, wdt, None);
                rt.DrawLine(v(cx, cy - arm), v(cx, cy + arm + 1.0), &b, wdt, None);
            }
        }
    }
    Ok(())
}

// Cap height as a fraction of the em (Segoe UI Variable ≈ 0.70): what the eye reads as "the text's height".
const CAP_HEIGHT: f32 = 0.70;

/// Text centred vertically by its cap height rather than the font's whole line box (which reserves room for accents
/// and descenders and so sits Latin UI text visibly low in pills and keycaps). Same rule as the C# Theme.Text.
fn text(rt: &ID2D1RenderTarget, res: &Res, b: &ID2D1SolidColorBrush, s: &str, r: D2D_RECT_F, px: f32, bold: bool, center: bool, rgb: u32) -> Result<()> {
    let wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let layout = res.dw.CreateTextLayout(&wide, &res.fmt(px, bold, center)?, (r.right - r.left).max(1.0), 10_000.0)?;
        let mut lines = [DWRITE_LINE_METRICS::default(); 1];
        let mut count = 0u32;
        let _ = layout.GetLineMetrics(Some(&mut lines), &mut count); // no wrapping, so exactly one line
        let y = (r.top + r.bottom) / 2.0 + px * CAP_HEIGHT / 2.0 - lines[0].baseline;
        b.SetColor(&color(rgb, 1.0));
        rt.DrawTextLayout(v(r.left, y), &layout, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
    }
    Ok(())
}

fn pill(rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, r: D2D_RECT_F, radius: f32, fill: u32, border: Option<u32>) {
    unsafe {
        b.SetColor(&color(fill, 1.0));
        rt.FillRoundedRectangle(&rr(r, radius), b);
        if let Some(c) = border {
            b.SetColor(&color(c, 1.0));
            rt.DrawRoundedRectangle(&rr(rf(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5), radius), b, 1.0, None);
        }
    }
}

fn badge(rt: &ID2D1RenderTarget, res: &Res, b: &ID2D1SolidColorBrush, sel: RECT, sc: &Scene) -> Result<()> {
    let s = sc.s;
    let label = format!("{} × {}", sel.right - sel.left, sel.bottom - sel.top);
    let w = res.width(&label, 12.0 * s, true)? + 18.0 * s;
    let h = 24.0 * s;
    let c = sc.cursor_monitor;
    let mut y = sel.bottom as f32 + 8.0 * s;
    if y + h > c.bottom as f32 { y = sel.top as f32 - h - 8.0 * s; }
    if y < c.top as f32 { y = sel.top as f32 + 8.0 * s; }
    let r = rf(sel.left as f32, y, sel.left as f32 + w, y + h);
    pill(rt, b, r, 6.0 * s, SURFACE, Some(HAIRLINE));
    text(rt, res, b, &label, r, 12.0 * s, true, true, INK)
}

const CELLS: i32 = 15;

fn loupe(rt: &ID2D1RenderTarget, res: &Res, b: &ID2D1SolidColorBrush, bmp: &ID2D1Bitmap, sc: &Scene) -> Result<()> {
    let (s, m, c) = (sc.s, sc.monitor, sc.cursor_monitor);
    let z = (8.0 * s).round();
    let size = CELLS as f32 * z;
    let (gap, info_h) = (24.0 * s, 32.0 * s);
    let (cx, cy) = sc.cur;
    let mut x = cx as f32 + gap;
    let mut y = cy as f32 + gap;
    if x + size > c.right as f32 { x = cx as f32 - gap - size; }
    if y + size + info_h > c.bottom as f32 { y = cy as f32 - gap - size - info_h; }
    // source cells in this bitmap's own pixel space
    let (bw, bh) = (m.right - m.left, m.bottom - m.top);
    let sx = (cx - m.left - CELLS / 2).clamp(0, (bw - CELLS).max(0));
    let sy = (cy - m.top - CELLS / 2).clamp(0, (bh - CELLS).max(0));
    let boxr = rf(x, y, x + size, y + size);
    unsafe {
        rt.DrawBitmap(bmp, Some(&boxr), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            Some(&rf(sx as f32, sy as f32, (sx + CELLS) as f32, (sy + CELLS) as f32)));
        let cell = rf(x + (cx - m.left - sx) as f32 * z, y + (cy - m.top - sy) as f32 * z, 0.0, 0.0);
        let cell = rf(cell.left, cell.top, cell.left + z, cell.top + z);
        b.SetColor(&color(CANVAS, 1.0));
        rt.DrawRectangle(&cell, b, 3.0 * s, None);
        b.SetColor(&color(0xffffff, 1.0));
        rt.DrawRectangle(&cell, b, 1.2 * s, None);
        // dark outer + light inner ring: readable over white and dark content alike
        b.SetColor(&color(CANVAS, 0.86));
        rt.DrawRoundedRectangle(&rr(boxr, 10.0 * s), b, 3.0 * s, None);
        b.SetColor(&color(0xffffff, 0.16));
        rt.DrawRoundedRectangle(&rr(boxr, 10.0 * s), b, 1.0, None);
    }
    let label = match sc.pixel { Some(p) => format!("#{p:06X}  {cx}, {cy}"), None => format!("{cx}, {cy}") };
    let info_w = size.max(26.0 * s + res.width(&label, 11.5 * s, false)? + 10.0 * s); // never clip the readout
    let info = rf(x, y + size + 6.0 * s, x + info_w, y + size + 32.0 * s);
    pill(rt, b, info, 6.0 * s, SURFACE, Some(HAIRLINE));
    unsafe {
        b.SetColor(&color(sc.pixel.unwrap_or(0), if sc.pixel.is_some() { 1.0 } else { 0.0 }));
        let d = 12.0 * s;
        rt.FillEllipse(&D2D1_ELLIPSE { point: v(info.left + 8.0 * s + d / 2.0, (info.top + info.bottom) / 2.0), radiusX: d / 2.0, radiusY: d / 2.0 }, b);
    }
    text(rt, res, b, &label, rf(info.left + 26.0 * s, info.top, info.right - 6.0 * s, info.bottom), 11.5 * s, false, false, BODY)
}

pub fn hints(p: Purpose) -> &'static [(&'static str, &'static str)] {
    match p {
        Purpose::Screenshot => &[("Drag", "region"), ("Click", "window"), ("Enter", "screen"), ("C", "copy color"), ("Esc", "cancel")],
        Purpose::Record => &[("Drag", "area"), ("Click", "window"), ("Enter", "screen"), ("Esc", "cancel")],
    }
}

fn keycap(rt: &ID2D1RenderTarget, res: &Res, b: &ID2D1SolidColorBrush, key: &str, x: f32, cy: f32, s: f32) -> Result<f32> {
    let w = res.width(key, 11.0 * s, false)? + 12.0 * s;
    let r = rf(x, cy - 10.0 * s, x + w, cy + 10.0 * s);
    pill(rt, b, r, 4.0 * s, KEYCAP, Some(HAIRLINE));
    text(rt, res, b, key, r, 11.0 * s, false, true, BODY)?;
    Ok(w)
}

// Command-palette style hint pill at the top of the cursor's monitor (flips to the bottom if the cursor is under it).
fn hint(rt: &ID2D1RenderTarget, res: &Res, b: &ID2D1SolidColorBrush, sc: &Scene) -> Result<()> {
    let (s, c) = (sc.s, sc.cursor_monitor);
    let px = 13.0 * s;
    let mut total = 32.0 * s - 16.0 * s; // 16 px padding each side; the loop below adds a gap after every item, one too many
    for &(k, l) in hints(sc.purpose) { total += res.width(k, 11.0 * s, false)? + 12.0 * s + 6.0 * s + res.width(l, px, false)? + 16.0 * s; }
    let h = 40.0 * s;
    let x0 = c.left as f32 + ((c.right - c.left) as f32 - total) / 2.0;
    let mut y0 = c.top as f32 + 28.0 * s;
    let (cx, cy) = (sc.cur.0 as f32, sc.cur.1 as f32);
    if cx >= x0 && cx <= x0 + total && cy >= y0 && cy <= y0 + h { y0 = c.bottom as f32 - 28.0 * s - h; }
    let r = rf(x0, y0, x0 + total, y0 + h);
    pill(rt, b, r, 10.0 * s, SURFACE, Some(HAIRLINE));
    let mid = y0 + h / 2.0;
    let mut x = x0 + 16.0 * s;
    for &(k, l) in hints(sc.purpose) {
        x += keycap(rt, res, b, k, x, mid, s)? + 6.0 * s;
        let lw = res.width(l, px, false)?;
        text(rt, res, b, l, rf(x, y0, x + lw + 4.0 * s, y0 + h), px, false, false, MUTE)?;
        x += lw + 16.0 * s;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::Interface;

    #[test]
    fn the_cursor_is_drawn_with_the_picture() {
        let (w, h) = (300u32, 200u32);
        let canvas = crate::compose::Canvas::new(w, h).unwrap();
        let src = canvas.upload(&vec![128u8; (w * h * 4) as usize], w, h).unwrap();
        let px = canvas.render(|dc| unsafe {
            let f: ID2D1Factory1 = dc.GetFactory()?.cast()?;
            let res = Res::new(&f)?;
            let m = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            let sc = Scene { purpose: Purpose::Screenshot, monitor: m, cursor_monitor: m, cur: (60, 40), sel: None, dragging: true, s: 1.0, pixel: None };
            draw(&dc.cast()?, &res, &src.cast()?, &sc)
        }).unwrap();
        let at = |x: u32, y: u32| { let i = ((y * w + x) * 4) as usize; [px[i], px[i + 1], px[i + 2]] };
        assert!(at(66, 40).iter().all(|&c| c > 240), "white arm of the cross: {:?}", at(66, 40));
        assert!(at(66, 41).iter().all(|&c| c < 30), "dark edge of the cross: {:?}", at(66, 41));
        assert!(at(60, 46).iter().all(|&c| c > 240), "white upright of the cross: {:?}", at(60, 46));
    }

    #[test]
    fn record_hint_has_no_color_item() {
        let items = hints(Purpose::Record);
        assert_eq!(items.len(), 4);
        assert!(items.iter().all(|(_, l)| *l != "copy color"));
        assert_eq!(items[0], ("Drag", "area"));
        assert!(hints(Purpose::Screenshot).iter().any(|(_, l)| *l == "copy color"));
    }
}
