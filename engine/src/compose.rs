//! The one compositor: every exported frame and every preview frame is drawn here, so what you see is what you get.
//! Order: background and frame (with a soft shadow), the video through the camera (zoom, follow), click ripples, the
//! cursor (raw or smoothed). Everything is a function of the take, the project and the source time.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::core::{Interface, Result};

use crate::camera::{self, Path, Zoom};
use crate::export::Take;

/// A zoom as the host sends it (source ms; auto = made by the wand).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PZoom { pub start_ms: i64, pub end_ms: i64, pub scale: f32, pub auto: i32 }

/// The look as the host sends it. background: 0 none, 1 solid, 2 gradient. cursor/smooth/ripple: 0 or 1.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PLook { pub background: i32, pub cursor: i32, pub smooth: i32, pub ripple: i32 }

const SOLID: u32 = 0x1d1f22;
const GRADIENT: (u32, u32) = (0x3b2a7a, 0xc0507a);
const CURSOR_SMOOTHING: f64 = 0.35;
const RIPPLE_MS: f64 = 400.0;

/// Everything the compositor needs besides the frame: zooms, look, and the paths derived from the cursor samples.
pub struct Project {
    pub zooms: Vec<Zoom>,
    pub look: PLook,
    follow: Path,
    cursor_path: Option<Path>,
    clicks: Vec<(f64, f32, f32)>,
}

impl Project {
    pub fn new(take: &Take, zooms: &[PZoom], look: PLook) -> Project {
        let samples: Vec<(f64, f64, f64)> = take.samples.iter().map(|s| (s.t_ms as f64, s.cx as f64, s.cy as f64)).collect();
        Project {
            zooms: zooms.iter().map(|z| Zoom { start_ms: z.start_ms as f64, end_ms: z.end_ms as f64, scale: (z.scale as f64).max(1.0) }).collect(),
            look,
            follow: Path::follow(&samples),
            cursor_path: (look.smooth != 0).then(|| Path::smooth(&samples, CURSOR_SMOOTHING)),
            clicks: take.clicks.iter().map(|&(t, x, y)| (t as f64, x, y)).collect(),
        }
    }

    /// The recording as it was: no frame, no zoom, the cursor where it was.
    pub fn plain(take: &Take) -> Project { Project::new(take, &[], PLook { background: 0, cursor: 1, smooth: 0, ripple: 0 }) }
}

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: ((rgb >> 16) & 0xff) as f32 / 255.0, g: ((rgb >> 8) & 0xff) as f32 / 255.0, b: (rgb & 0xff) as f32 / 255.0, a }
}

/// `w` x `h` fitted (kept in proportion, centred) into `r`.
fn fit(w: f32, h: f32, r: D2D_RECT_F) -> D2D_RECT_F {
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    let k = (rw / w).min(rh / h);
    let (fw, fh) = (w * k, h * k);
    let (x, y) = (r.left + (rw - fw) / 2.0, r.top + (rh - fh) / 2.0);
    D2D_RECT_F { left: x, top: y, right: x + fw, bottom: y + fh }
}

fn grow(r: D2D_RECT_F, d: f32) -> D2D_RECT_F { D2D_RECT_F { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d } }

/// Cursor shapes of a take as premultiplied bitmaps on `dc` (index = shape id).
pub fn cursor_bitmaps(dc: &ID2D1DeviceContext, take: &Take) -> Result<Vec<Option<ID2D1Bitmap1>>> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, ..Default::default()
    };
    Ok(take.shapes.iter().map(|s| s.as_ref().and_then(|img| {
        let mut px = img.px.clone();
        for p in px.as_chunks_mut::<4>().0 { let a = p[3] as u32; for c in &mut p[..3] { *c = (*c as u32 * a / 255) as u8; } }
        unsafe { dc.CreateBitmap(D2D_SIZE_U { width: img.w, height: img.h }, Some(px.as_ptr() as _), img.w * 4, &props) }.ok()
    })).collect())
}

/// Draws source time `ms` of the take into `target` on `dc` (inside the caller's BeginDraw/EndDraw).
pub fn compose(dc: &ID2D1DeviceContext, source: &ID2D1Bitmap1, src: (u32, u32), target: D2D_RECT_F, ms: f64, take: &Take,
    cursors: &[Option<ID2D1Bitmap1>], p: &Project) -> Result<()> {
    let (sw, sh) = (src.0 as f32, src.1 as f32);
    let (tw, th) = (target.right - target.left, target.bottom - target.top);
    let framed = p.look.background != 0;
    unsafe {
        let brush = dc.CreateSolidColorBrush(&color(0, 1.0), None)?;
        // the video's rect: the whole target, or inset in the frame and kept in proportion
        let video = if framed { fit(sw, sh, grow(target, -0.06 * tw.min(th))) } else { target };
        let vwidth = video.right - video.left;
        let radius = if framed { 0.012 * vwidth } else { 0.0 };
        if framed {
            if p.look.background == 2 {
                let rt: ID2D1RenderTarget = dc.cast()?;
                let stops = [D2D1_GRADIENT_STOP { position: 0.0, color: color(GRADIENT.0, 1.0) }, D2D1_GRADIENT_STOP { position: 1.0, color: color(GRADIENT.1, 1.0) }];
                let collection = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
                let g = rt.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: windows_numerics::Vector2 { X: target.left, Y: target.top },
                    endPoint: windows_numerics::Vector2 { X: target.right, Y: target.bottom },
                }, None, &collection)?;
                dc.FillRectangle(&target, &g);
            } else {
                brush.SetColor(&color(SOLID, 1.0));
                dc.FillRectangle(&target, &brush);
            }
            // a soft shadow: stacked translucent rounded rects, a little below the video
            brush.SetColor(&color(0, 0.035));
            let drop = 0.02 * th;
            for i in 1..=8 {
                let r = grow(D2D_RECT_F { top: video.top + drop, bottom: video.bottom + drop, ..video }, i as f32 * 0.004 * tw);
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius + i as f32 * tw / 960.0, radiusY: radius + i as f32 * tw / 960.0 }, &brush);
            }
            let geometry = dc.GetFactory()?.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: video, radiusX: radius, radiusY: radius })?;
            push_mask(dc, &geometry.cast()?);
        } else {
            dc.PushAxisAlignedClip(&video, D2D1_ANTIALIAS_MODE_ALIASED);
        }

        // the video through the camera
        let v = camera::view_at(&p.zooms, &p.follow, ms);
        let (vw, vh) = (sw / v.scale as f32, sh / v.scale as f32);
        let sl = (v.cx as f32 * sw - vw / 2.0).clamp(0.0, sw - vw);
        let st = (v.cy as f32 * sh - vh / 2.0).clamp(0.0, sh - vh);
        let srect = D2D_RECT_F { left: sl, top: st, right: sl + vw, bottom: st + vh };
        let k = vwidth / vw; // source pixels -> output pixels
        let exact = v.scale == 1.0 && (vwidth - sw).abs() < 0.5 && (video.bottom - video.top - sh).abs() < 0.5;
        dc.DrawBitmap(source, Some(&video), 1.0, if exact { D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC }, Some(&srect), None);
        let out = |cx: f32, cy: f32| (video.left + (cx * sw - sl) * k, video.top + (cy * sh - st) * k);

        // click ripples: a ring growing out of each click for 0.4 s
        if p.look.ripple != 0 {
            // sized on the recording (a small one keeps a full ring), then scaled with it: the preview is the export made small
            let s = (vwidth / sw) * (sw / 1280.0).max(1.0);
            for &(t, x, y) in &p.clicks {
                let age = ms - t;
                if !(0.0..RIPPLE_MS).contains(&age) { continue; }
                let q = (age / RIPPLE_MS) as f32;
                let r = 22.0 * s * (1.0 - (1.0 - q).powi(3));
                brush.SetColor(&color(0xffffff, 0.55 * (1.0 - q)));
                let (px, py) = out(x, y);
                dc.DrawEllipse(&D2D1_ELLIPSE { point: windows_numerics::Vector2 { X: px, Y: py }, radiusX: r, radiusY: r }, &brush, (3.0 * s).max(1.0), None);
            }
        }

        // the cursor (raw or smoothed), scaled with the zoom
        if p.look.cursor != 0 {
            let i = take.samples.partition_point(|s| (s.t_ms as f64) <= ms);
            if i > 0 && take.samples[i - 1].visible {
                let shape = take.shape_at[i - 1];
                if let (Some(Some(bmp)), Some(Some(img))) = (cursors.get(shape), take.shapes.get(shape)) {
                    let (cx, cy) = match &p.cursor_path { Some(path) => { let (x, y) = path.at(ms); (x as f32, y as f32) } None => (take.samples[i - 1].cx, take.samples[i - 1].cy) };
                    let (x, y) = out(cx, cy);
                    let (x, y) = (x - img.hot_x as f32 * k, y - img.hot_y as f32 * k);
                    dc.DrawBitmap(bmp, Some(&D2D_RECT_F { left: x, top: y, right: x + img.w as f32 * k, bottom: y + img.h as f32 * k }), 1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                }
            }
        }

        if framed { dc.PopLayer(); } else { dc.PopAxisAlignedClip(); }
    }
    Ok(())
}

/// An offscreen GPU canvas the size of the output: upload a decoded frame, compose, read the pixels back (export).
pub struct Canvas {
    ctx: ID3D11DeviceContext,
    pub dc: ID2D1DeviceContext,
    target_tex: ID3D11Texture2D,
    target: ID2D1Bitmap1,
    staging: ID3D11Texture2D,
    w: u32,
    h: u32,
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Result<Canvas> {
        let (mut device, mut ctx) = (None, None);
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        unsafe {
            if D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx)).is_err() {
                D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
            }
        }
        let (device, ctx): (ID3D11Device, ID3D11DeviceContext) = (device.ok_or(E_FAIL)?, ctx.ok_or(E_FAIL)?);
        let factory: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dc = unsafe { factory.CreateDevice(&device.cast::<IDXGIDevice>()?)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        let desc = |usage, bind: u32, cpu: u32| D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage, BindFlags: bind, CPUAccessFlags: cpu, MiscFlags: 0,
        };
        let (mut target_tex, mut staging) = (None, None);
        unsafe {
            device.CreateTexture2D(&desc(D3D11_USAGE_DEFAULT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, 0), None, Some(&mut target_tex))?;
            device.CreateTexture2D(&desc(D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32), None, Some(&mut staging))?;
        }
        let (target_tex, staging) = (target_tex.ok_or(E_FAIL)?, staging.ok_or(E_FAIL)?);
        let target = unsafe {
            dc.CreateBitmapFromDxgiSurface(&target_tex.cast::<IDXGISurface>()?, Some(&D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, ..Default::default()
            }))?
        };
        Ok(Canvas { ctx, dc, target_tex, target, staging, w, h })
    }

    /// A bitmap of a decoded frame (BGRA, top-down, `w * 4` bytes a row).
    pub fn upload(&self, px: &[u8], w: u32, h: u32) -> Result<ID2D1Bitmap1> {
        unsafe {
            self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as _), w * 4, &D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, ..Default::default()
            })
        }
    }

    /// Replaces an uploaded frame's pixels.
    pub fn update(&self, bmp: &ID2D1Bitmap1, px: &[u8], w: u32) -> Result<()> { unsafe { bmp.CopyFromMemory(None, px.as_ptr() as _, w * 4) } }

    pub fn cursor_bitmaps(&self, take: &Take) -> Result<Vec<Option<ID2D1Bitmap1>>> { cursor_bitmaps(&self.dc, take) }

    /// Clears to black, lets `draw` paint, and returns the pixels (BGRA, top-down, w * 4 a row).
    pub fn render(&self, draw: impl FnOnce(&ID2D1DeviceContext) -> Result<()>) -> Result<Vec<u8>> {
        unsafe {
            self.dc.SetTarget(&self.target);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color(0, 1.0)));
            let drawn = draw(&self.dc);
            let ended = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None);
            drawn?;
            ended?;
            self.ctx.CopyResource(&self.staging, &self.target_tex);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let row = (self.w * 4) as usize;
            let mut out = vec![0u8; row * self.h as usize];
            for y in 0..self.h as usize {
                std::ptr::copy_nonoverlapping((map.pData as *const u8).add(y * map.RowPitch as usize), out.as_mut_ptr().add(y * row), row);
            }
            self.ctx.Unmap(&self.staging, 0);
            Ok(out)
        }
    }
}

/// Clip what follows to `mask` (pop with PopLayer).
unsafe fn push_mask(dc: &ID2D1DeviceContext, mask: &ID2D1Geometry) {
    let params = D2D1_LAYER_PARAMETERS1 {
        contentBounds: D2D_RECT_F { left: -1e7, top: -1e7, right: 1e7, bottom: 1e7 },
        geometricMask: std::mem::ManuallyDrop::new(Some(mask.clone())),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: windows_numerics::Matrix3x2::identity(),
        opacity: 1.0,
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
    };
    unsafe { dc.PushLayer(&params, None) };
    drop(std::mem::ManuallyDrop::into_inner(params.geometricMask)); // ManuallyDrop would keep its reference forever
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{CursorImage, CursorPoint, Take};

    const W: u32 = 320;
    const H: u32 = 240;

    /// A compositor bench: GPU device, D2D context, a source bitmap (left half red, right half blue), a target and a
    /// readback texture.
    struct Bench { canvas: Canvas, source: ID2D1Bitmap1 }

    impl Bench {
        fn new() -> Bench {
            let canvas = Canvas::new(W, H).expect("canvas");
            let mut px = vec![0u8; (W * H * 4) as usize];
            for y in 0..H as usize {
                for x in 0..W as usize {
                    let i = (y * W as usize + x) * 4;
                    if x < W as usize / 2 { px[i + 2] = 255; } else { px[i] = 255; } // BGRA: red | blue
                    px[i + 3] = 255;
                }
            }
            let source = canvas.upload(&px, W, H).expect("upload");
            Bench { canvas, source }
        }
        fn draw(&self, ms: f64, take: &Take, project: &Project) -> Vec<u8> {
            self.draw_with(|_| {}, ms, take, project)
        }
        fn draw_with(&self, also: impl Fn(&ID2D1DeviceContext), ms: f64, take: &Take, project: &Project) -> Vec<u8> {
            let cursors = self.canvas.cursor_bitmaps(take).expect("cursors");
            self.canvas.render(|dc| { also(dc); compose(dc, &self.source, (W, H), D2D_RECT_F { left: 0.0, top: 0.0, right: W as f32, bottom: H as f32 },
                ms, take, &cursors, project) }).expect("render")
        }
    }

    // a COM object's reference count (AddRef, then Release returns it)
    fn refs<I: Interface>(i: &I) -> u32 {
        unsafe {
            let raw = i.as_raw();
            let vt = &**(raw as *mut *const windows::core::IUnknown_Vtbl);
            (vt.AddRef)(raw);
            (vt.Release)(raw)
        }
    }

    #[test]
    fn rounded_mask_is_released() {
        let bench = Bench::new();
        let take = Take { width: W, height: H, duration_ms: 1000, samples: vec![], shape_at: vec![], shapes: vec![], clicks: vec![] };
        bench.draw_with(|dc| unsafe {
            let g: ID2D1Geometry = dc.GetFactory().unwrap().CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F { left: 0.0, top: 0.0, right: 10.0, bottom: 10.0 }, radiusX: 2.0, radiusY: 2.0 }).unwrap().cast().unwrap();
            let before = refs(&g);
            push_mask(dc, &g);
            dc.PopLayer();
            dc.Flush(None, None).unwrap(); // D2D holds batched resources until a flush
            assert_eq!(refs(&g), before, "the layer's mask reference leaks");
        }, 0.0, &take, &Project::plain(&take));
    }

    fn px(img: &[u8], x: u32, y: u32) -> [u8; 4] { let i = ((y * W + x) * 4) as usize; [img[i], img[i + 1], img[i + 2], img[i + 3]] }

    /// A take with a 4x4 white cursor (hotspot 1,1) parked at (cx, cy), visible or not, and optional clicks.
    fn take(cx: f32, cy: f32, visible: bool, clicks: Vec<(i64, f32, f32)>) -> Take {
        Take {
            width: W, height: H, duration_ms: 10_000,
            samples: vec![CursorPoint { t_ms: 0, cx, cy, visible }, CursorPoint { t_ms: 10_000, cx, cy, visible }],
            shape_at: vec![0, 0],
            shapes: vec![Some(CursorImage { w: 4, h: 4, hot_x: 1, hot_y: 1, px: vec![255; 64] })],
            clicks,
        }
    }

    fn close(a: [u8; 4], b: [u8; 3], tol: i32) -> bool { (0..3).all(|c| (a[c] as i32 - b[c] as i32).abs() <= tol) }

    #[test]
    fn no_zoom_matches_plain() {
        let b = Bench::new();
        let t = take(0.5, 0.5, true, vec![]);
        let img = b.draw(500.0, &t, &Project::plain(&t));
        assert!(close(px(&img, 10, 10), [0, 0, 255], 2), "left is red: {:?}", px(&img, 10, 10));
        assert!(close(px(&img, 300, 200), [255, 0, 0], 2), "right is blue: {:?}", px(&img, 300, 200));
        assert!(close(px(&img, 160, 120), [255, 255, 255], 2), "cursor at the centre: {:?}", px(&img, 160, 120));
    }

    #[test]
    fn zoom_crops_to_the_view() {
        let b = Bench::new();
        let t = take(0.25, 0.5, false, vec![]);
        let p = Project::new(&t, &[PZoom { start_ms: 0, end_ms: 10_000, scale: 2.0, auto: 1 }], PLook::default());
        let img = b.draw(5000.0, &t, &p);
        assert!(close(px(&img, 3, 120), [0, 0, 255], 4), "left edge red: {:?}", px(&img, 3, 120));
        assert!(close(px(&img, W - 4, 120), [0, 0, 255], 4), "right edge red too, the view is the left half: {:?}", px(&img, W - 4, 120));
    }

    #[test]
    fn gradient_frames_the_video() {
        let b = Bench::new();
        let t = take(0.5, 0.5, false, vec![]);
        let img = b.draw(500.0, &t, &Project::new(&t, &[], PLook { background: 2, cursor: 1, smooth: 0, ripple: 0 }));
        assert!(close(px(&img, 2, 2), [0x7a, 0x2a, 0x3b], 12), "corner is the gradient's start #3b2a7a: {:?}", px(&img, 2, 2));
        assert!(close(px(&img, 80, 120), [0, 0, 255], 4), "the video sits inside: {:?}", px(&img, 80, 120));
    }

    #[test]
    fn ripple_draws_at_a_click_the_same_at_any_size() {
        // a grey 1280x720 take, drawn full size (an export) and at half size (the editor's preview)
        let (w, h) = (1280u32, 720u32);
        let canvas = Canvas::new(w, h).unwrap();
        let source = canvas.upload(&[64, 64, 64, 255].repeat((w * h) as usize), w, h).unwrap();
        let t = Take { width: w, height: h, ..take(0.5, 0.5, false, vec![(1000, 0.5, 0.5)]) };
        let p = Project::new(&t, &[], PLook { background: 0, cursor: 1, smooth: 0, ripple: 1 });
        let radius = |tw: f32, ms: f64| -> Option<u32> {
            let cursors = canvas.cursor_bitmaps(&t).unwrap();
            let img = canvas.render(|dc| compose(dc, &source, (w, h), D2D_RECT_F { left: 0.0, top: 0.0, right: tw, bottom: tw * 9.0 / 16.0 }, ms, &t, &cursors, &p)).unwrap();
            let (cx, cy) = ((tw / 2.0) as u32, (tw * 9.0 / 32.0) as u32);
            let light = |x: u32| { let i = ((cy * w + cx + x) * 4) as usize; img[i] as u32 + img[i + 1] as u32 + img[i + 2] as u32 };
            (1..cx).max_by_key(|&x| light(x)).filter(|&x| light(x) > 64 * 3 + 30)
        };
        assert_eq!(radius(1280.0, 900.0), None, "no ring before the click");
        let (full, half) = (radius(1280.0, 1200.0).expect("a ring"), radius(640.0, 1200.0).expect("a ring at half size"));
        assert!((half as i32 * 2 - full as i32).abs() <= 2, "half size, half the ring: {half} vs {full}");
        // a small recording exported at its own size keeps a full-size ring (never smaller than the cursor)
        let small = Take { width: 640, height: 360, ..take(0.5, 0.5, false, vec![(1000, 0.5, 0.5)]) };
        let src = canvas.upload(&[64, 64, 64, 255].repeat(640 * 360), 640, 360).unwrap();
        let cursors = canvas.cursor_bitmaps(&small).unwrap();
        let img = canvas.render(|dc| compose(dc, &src, (640, 360), D2D_RECT_F { left: 0.0, top: 0.0, right: 640.0, bottom: 360.0 }, 1200.0, &small, &cursors, &p)).unwrap();
        let light = |x: u32| { let i = ((180 * w + 320 + x) * 4) as usize; img[i] as u32 + img[i + 1] as u32 + img[i + 2] as u32 };
        let ring = (1..300).max_by_key(|&x| light(x)).unwrap();
        assert!((ring as i32 - full as i32).abs() <= 2, "a 640 px export's ring is the 1280 px one's size: {ring} vs {full}");
    }
}
