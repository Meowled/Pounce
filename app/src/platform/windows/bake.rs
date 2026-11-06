//! Bakes annotations into the pixels with Direct2D + DirectWrite (the C# app used GDI+): a WIC bitmap over the
//! picture, a render target on it, the shape drawn per Editor.cs (Draw, DrawStep, DrawCallout), pixels copied back.
use pounce_core::annot::{Annot, ink_on};
use pounce_core::edit::Bgra;
use windows::core::BOOL;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage};
use windows::core::{HSTRING, Result};
use windows_numerics::Vector2;

const SHADOW: (u32, f32) = (0x000000, 90.0 / 255.0);
const ASH: u32 = 0x6a6b6c;
const SURFACE: u32 = 0x0d0d0d;

fn rgb(c: [u8; 3]) -> u32 { (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32 }
fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: ((rgb >> 16) & 255) as f32 / 255.0, g: ((rgb >> 8) & 255) as f32 / 255.0, b: (rgb & 255) as f32 / 255.0, a }
}
fn v(x: f32, y: f32) -> Vector2 { Vector2 { X: x, Y: y } }
/// [x, y, w, h] (w or h may be negative after a reverse drag) as a rect.
fn rect(r: &[f32; 4], off: f32) -> D2D_RECT_F {
    let (l, t) = (r[0].min(r[0] + r[2]) + off, r[1].min(r[1] + r[3]) + off);
    D2D_RECT_F { left: l, top: t, right: l + r[2].abs(), bottom: t + r[3].abs() }
}
fn rr(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT { D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius } }

/// The first installed of the theme's families (Theme.cs order).
fn family(dw: &IDWriteFactory) -> &'static str {
    unsafe {
        let mut fonts = None;
        if dw.GetSystemFontCollection(&mut fonts, false).is_ok()
            && let Some(fonts) = fonts {
                for f in ["Inter", "Segoe UI Variable Text", "Segoe UI"] {
                    let (mut i, mut found) = (0u32, BOOL(0));
                    if fonts.FindFamilyName(&HSTRING::from(f), &mut i, &mut found).is_ok() && found.as_bool() { return f; }
                }
            }
    }
    "Segoe UI"
}

/// Bold text centred in `r`.
unsafe fn text(rt: &ID2D1RenderTarget, dw: &IDWriteFactory, s: &str, px: f32, r: D2D_RECT_F, ink: u32) -> Result<()> {
    unsafe {
        let f = dw.CreateTextFormat(&HSTRING::from(family(dw)), None, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px, &HSTRING::from("en-us"))?;
        f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let wide: Vec<u16> = s.encode_utf16().collect();
        let layout = dw.CreateTextLayout(&wide, &f, (r.right - r.left).max(1.0), (r.bottom - r.top).max(1.0))?;
        let b = rt.CreateSolidColorBrush(&color(ink, 1.0), None)?;
        rt.DrawTextLayout(v(r.left, r.top), &layout, &b, D2D1_DRAW_TEXT_OPTIONS_NONE);
        Ok(())
    }
}

/// The size of `s` in bold at `px` (Theme.Measure).
unsafe fn measure(dw: &IDWriteFactory, s: &str, px: f32) -> Result<(f32, f32)> {
    unsafe {
        let f = dw.CreateTextFormat(&HSTRING::from(family(dw)), None, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px, &HSTRING::from("en-us"))?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let wide: Vec<u16> = s.encode_utf16().collect();
        let layout = dw.CreateTextLayout(&wide, &f, 100_000.0, 100_000.0)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut m)?;
        Ok((m.widthIncludingTrailingWhitespace, m.height))
    }
}

unsafe fn draw(rt: &ID2D1RenderTarget, d2d: &ID2D1Factory, dw: &IDWriteFactory, a: &Annot) -> Result<()> {
    unsafe {
        let shadow = rt.CreateSolidColorBrush(&color(SHADOW.0, SHADOW.1), None)?;
        match a {
            Annot::Arrow { from, to, color: c, u } => {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let len = (dx * dx + dy * dy).sqrt();
                if len < 4.0 * u { return Ok(()); }
                let (ux, uy) = (dx / len, dy / len);
                let pen = 5.0 * u;
                let (head, half) = (3.2 * pen, 3.2 * pen / 2.0); // AdjustableArrowCap(3.2, 3.2, filled) on a 5u pen
                let props = D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_FLAT, ..Default::default() };
                let style = d2d.CreateStrokeStyle(&props, None)?;
                let col = rt.CreateSolidColorBrush(&color(rgb(*c), 1.0), None)?;
                for (brush, off) in [(&shadow, 2.0 * u), (&col, 0.0)] {
                    let base = (to.0 - ux * head + off, to.1 - uy * head + off);
                    rt.DrawLine(v(from.0 + off, from.1 + off), v(base.0, base.1), brush, pen, &style);
                    let g = d2d.CreatePathGeometry()?;
                    let sink = g.Open()?;
                    sink.BeginFigure(v(to.0 + off, to.1 + off), D2D1_FIGURE_BEGIN_FILLED);
                    sink.AddLine(v(base.0 - uy * half, base.1 + ux * half));
                    sink.AddLine(v(base.0 + uy * half, base.1 - ux * half));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    sink.Close()?;
                    rt.FillGeometry(&g, brush, None);
                }
            }
            Annot::Box { r, color: c, u } => {
                let col = rt.CreateSolidColorBrush(&color(rgb(*c), 1.0), None)?;
                rt.DrawRoundedRectangle(&rr(rect(r, 2.0 * u), 6.0 * u), &shadow, 4.0 * u, None);
                rt.DrawRoundedRectangle(&rr(rect(r, 0.0), 6.0 * u), &col, 4.0 * u, None);
            }
            Annot::Highlight { r, color: c } => {
                let col = rt.CreateSolidColorBrush(&color(rgb(*c), 90.0 / 255.0), None)?;
                rt.FillRectangle(&rect(r, 0.0), &col);
            }
            Annot::Step { c, n, color: col, u } => {
                let rad = 15.0 * u;
                let e = |off: f32| D2D1_ELLIPSE { point: v(c.0 + off, c.1 + off), radiusX: rad, radiusY: rad };
                rt.FillEllipse(&e(2.0 * u), &shadow);
                rt.FillEllipse(&e(0.0), &rt.CreateSolidColorBrush(&color(rgb(*col), 1.0), None)?);
                let ring = if *col == [255, 255, 255] { ASH } else { 0xffffff };
                rt.DrawEllipse(&e(0.0), &rt.CreateSolidColorBrush(&color(ring, 1.0), None)?, 2.5 * u, None);
                let bx = D2D_RECT_F { left: c.0 - rad, top: c.1 - rad, right: c.0 + rad, bottom: c.1 + rad };
                text(rt, dw, &n.to_string(), 15.0 * u, bx, rgb(ink_on(*col)))?;
            }
            Annot::Callout { at, text: s, color: col, u } => {
                let (w, h) = measure(dw, s, 16.0 * u)?;
                let r = D2D_RECT_F { left: at.0, top: at.1, right: at.0 + w + 20.0 * u, bottom: at.1 + h + 12.0 * u };
                let sh = D2D_RECT_F { left: r.left + 2.0 * u, top: r.top + 2.0 * u, right: r.right + 2.0 * u, bottom: r.bottom + 2.0 * u };
                rt.FillRoundedRectangle(&rr(sh, 8.0 * u), &shadow);
                rt.FillRoundedRectangle(&rr(r, 8.0 * u), &rt.CreateSolidColorBrush(&color(rgb(*col), 1.0), None)?);
                text(rt, dw, s, 16.0 * u, r, rgb(ink_on(*col)))?;
            }
            Annot::RedactBar { r } => {
                // a solid bar, never blur: pixelated text can be reconstructed
                rt.FillRoundedRectangle(&rr(rect(r, 0.0), 3.0), &rt.CreateSolidColorBrush(&color(SURFACE, 1.0), None)?);
            }
        }
        Ok(())
    }
}

fn bake_com(img: &mut Bgra, a: &Annot) -> Result<()> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bmp = wic.CreateBitmapFromMemory(img.w, img.h, &GUID_WICPixelFormat32bppPBGRA, img.w * 4, &img.px)?;
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0, dpiY: 96.0, ..Default::default()
        };
        let rt = d2d.CreateWicBitmapRenderTarget(&bmp, &props)?;
        rt.BeginDraw();
        let drawn = draw(&rt, &d2d, &dw, a);
        rt.EndDraw(None, None)?;
        drawn?;
        drop(rt);
        let lock = bmp.Lock(&WICRect { X: 0, Y: 0, Width: img.w as i32, Height: img.h as i32 }, WICBitmapLockRead.0 as u32)?;
        let stride = lock.GetStride()? as usize;
        let (mut size, mut ptr) = (0u32, std::ptr::null_mut());
        lock.GetDataPointer(&mut size, &mut ptr)?;
        let src = std::slice::from_raw_parts(ptr, size as usize);
        let row = img.w as usize * 4;
        for y in 0..img.h as usize { img.px[y * row..y * row + row].copy_from_slice(&src[y * stride..y * stride + row]); }
        Ok(())
    }
}

pub fn bake(img: &mut Bgra, a: &Annot) -> std::result::Result<(), String> {
    keep_mta();
    bake_com(img, a).map_err(|e| e.to_string())
}

/// WIC needs COM. Threads without an apartment use the process-wide MTA, kept alive for the life of the process.
/// Entering and leaving it per call crashed (0xc0000005) when two threads baked at once: one thread's
/// CoUninitialize tore down objects the other was still using.
pub fn keep_mta() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| unsafe { let _ = CoIncrementMTAUsage(); });
}

#[cfg(test)]
mod tests {
    use super::*;
    use pounce_core::annot::SWATCHES;

    fn white(w: u32, h: u32) -> Bgra { Bgra { px: vec![255; (w * h * 4) as usize], w, h } }
    fn at(b: &Bgra, x: u32, y: u32) -> [u8; 4] { let o = ((y * b.w + x) * 4) as usize; b.px[o..o + 4].try_into().unwrap() }

    #[test]
    fn highlight_blends() {
        let mut b = white(200, 120);
        bake(&mut b, &Annot::Highlight { r: [20.0, 20.0, 100.0, 60.0], color: SWATCHES[3] }).unwrap();
        // blue 57c1ff at alpha 90 over white: 255 + (c - 255) * 90/255
        let want = |c: u8| (255.0 + (c as f32 - 255.0) * 90.0 / 255.0).round() as i32;
        let p = at(&b, 60, 50);
        for (got, want) in [(p[2], want(0x57)), (p[1], want(0xc1)), (p[0], want(0xff))] { assert!((got as i32 - want).abs() <= 2, "{p:?}"); }
        assert_eq!(at(&b, 150, 100), [255, 255, 255, 255], "outside untouched");
    }

    #[test]
    fn redact_bar_is_solid_surface() {
        let mut b = white(200, 120);
        bake(&mut b, &Annot::RedactBar { r: [10.0, 10.0, 120.0, 30.0] }).unwrap();
        assert_eq!(at(&b, 70, 25), [0x0d, 0x0d, 0x0d, 255]);
    }

    #[test]
    fn arrow_marks_its_line() {
        let mut b = white(200, 120);
        bake(&mut b, &Annot::Arrow { from: (20.0, 60.0), to: (180.0, 60.0), color: SWATCHES[0], u: 1.0 }).unwrap();
        let mid = at(&b, 100, 60);
        assert!(mid[2] > 200 && mid[1] < 140, "red at the middle of the line: {mid:?}");
        assert_eq!(at(&b, 5, 5), [255, 255, 255, 255]);
        let head = at(&b, 172, 65); // inside the arrowhead (wider than the 5 px shaft)
        assert!(head[1] < 200, "arrowhead drawn: {head:?}");
    }

    #[test]
    fn box_has_shadow() {
        let mut b = white(200, 120);
        bake(&mut b, &Annot::Box { r: [40.0, 30.0, 100.0, 60.0], color: SWATCHES[1], u: 1.0 }).unwrap();
        let edge = at(&b, 90, 30); // on the top stroke
        assert!(edge[0] < 120, "yellow stroke: {edge:?}");
        let shadow = at(&b, 90, 33); // the stroke covers y 28-32; its shadow (2u down) 30-34: row 33 is shadow only
        assert!(shadow[0] < 250 && shadow[0] == shadow[1] && shadow[1] == shadow[2], "a grey shadow under the stroke: {shadow:?}");
    }

    #[test]
    fn callout_and_step_draw_text() {
        let mut b = white(300, 120);
        bake(&mut b, &Annot::Callout { at: (10.0, 10.0), text: "Then click Save".into(), color: SWATCHES[3], u: 1.0 }).unwrap();
        let fill = at(&b, 14, 14);
        assert!(fill[2] == 0x57 && fill[0] == 0xff, "blue fill: {fill:?}");
        let inked = (10..150).flat_map(|x| (12..34).map(move |y| (x, y))).filter(|&(x, y)| at(&b, x, y)[0] < 100).count();
        assert!(inked > 20, "black glyphs on the blue fill: {inked}");
        let mut s = white(100, 100);
        bake(&mut s, &Annot::Step { c: (50.0, 50.0), n: 7, color: SWATCHES[0], u: 1.0 }).unwrap();
        assert!(at(&s, 50, 38)[2] > 200, "red disc");
        assert!(at(&s, 62, 62)[0] < 250, "shadow beyond the ring (17 px from the centre), down-right");
    }
}
