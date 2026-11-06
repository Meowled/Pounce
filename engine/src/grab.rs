//! Screen grab. Fast path: DXGI Desktop Duplication into a GPU texture per monitor that the overlay draws straight
//! from (no CPU round trip before showing); the CPU copy for the final image is read back after the overlay is up.
//! Devices and duplication sessions live for the whole process. Fallback per monitor: GDI BitBlt, which covers
//! RDP/Citrix sessions, HDR outputs and USB (DisplayLink) monitors that DXGI doesn't expose.

use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HMODULE, LPARAM, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::{BOOL, Interface, Result};

/// One monitor's pixels: BGRA, top-down, desktop orientation, `stride` bytes per row. Alpha is undefined.
pub struct Shot {
    pub rect: RECT,
    pub stride: usize,
    pub px: Vec<u8>,
    pub gpu: bool,
}

impl Shot {
    pub fn width(&self) -> i32 { self.rect.right - self.rect.left }
    pub fn height(&self) -> i32 { self.rect.bottom - self.rect.top }

    /// Colour at a virtual-screen point as 0xRRGGBB, if it's on this monitor.
    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < self.rect.left || y < self.rect.top || x >= self.rect.right || y >= self.rect.bottom { return None; }
        let i = (y - self.rect.top) as usize * self.stride + (x - self.rect.left) as usize * 4;
        let p = &self.px[i..i + 4];
        Some((p[2] as u32) << 16 | (p[1] as u32) << 8 | p[0] as u32)
    }
}

/// Monitor rectangles in virtual-screen (physical pixel) coordinates.
pub fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<RECT>) };
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() { out.push(mi.rcMonitor); }
        BOOL(1)
    }
    let mut out: Vec<RECT> = Vec::new();
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize)); }
    out
}

pub fn trace() -> bool { std::env::var_os("POUNCE_TRACE").is_some() }

fn unsupported() -> windows::core::Error { windows::core::Error::from_hresult(DXGI_ERROR_UNSUPPORTED) }

pub struct Output {
    pub monitor: usize,
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
    rotation: DXGI_MODE_ROTATION,
    frame: Option<ID3D11Texture2D>,   // latest desktop image, panel orientation, stays on the GPU
    pub bitmap: Option<ID2D1Bitmap1>, // the same texture, drawable by this adapter's Direct2D context
    pub ready: bool,                  // frame holds the current desktop
    seen_frame: bool,                 // this duplication session has delivered a real desktop image
    pointer_only: u32,                // pointer-only frames skipped in this session (diagnostics)
}

impl Output {
    /// Upright outputs are drawn straight from the GPU texture; rotated ones go through the CPU copy.
    pub fn drawable(&self) -> bool {
        self.ready && self.bitmap.is_some() && matches!(self.rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED)
    }
}

pub struct Adapter {
    pub device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    pub dc: ID2D1DeviceContext,
    pub outputs: Vec<Output>,
}

pub struct Grabber {
    pub mons: Vec<RECT>,
    pub d2d: ID2D1Factory1,
    pub adapters: Vec<Adapter>, // never empty: a render-only device is added if no output is duplicable
}

fn device_on(adapter: Option<&IDXGIAdapter1>, d2d: &ID2D1Factory1) -> Result<(ID3D11Device, ID3D11DeviceContext, ID2D1DeviceContext)> {
    let (mut device, mut ctx) = (None, None);
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT; // required for Direct2D interop
    unsafe {
        match adapter {
            Some(a) => D3D11CreateDevice(a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?,
            None => {
                if D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx)).is_err() {
                    D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
                }
            }
        }
        let (device, ctx) = (device.ok_or_else(unsupported)?, ctx.ok_or_else(unsupported)?);
        let d2d_device = d2d.CreateDevice(&device.cast::<IDXGIDevice>()?)?;
        let dc = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        Ok((device, ctx, dc))
    }
}

impl Grabber {
    pub fn new(mons: &[RECT]) -> Result<Self> {
        let d2d: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let mut adapters = Vec::new();
        if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
            let mut ai = 0;
            // A laptop with Intel + NVIDIA has outputs on both adapters; each needs a device on its own adapter.
            while let Ok(adapter) = unsafe { factory.EnumAdapters1(ai) } {
                ai += 1;
                let mut outputs = Vec::new();
                let mut oi = 0;
                while let Ok(o) = unsafe { adapter.EnumOutputs(oi) } {
                    oi += 1;
                    let Ok(d) = (unsafe { o.GetDesc() }) else { continue };
                    if !d.AttachedToDesktop.as_bool() { continue; }
                    let Some(k) = mons.iter().position(|m| *m == d.DesktopCoordinates) else { continue };
                    if let Ok(output) = o.cast::<IDXGIOutput1>() {
                        outputs.push(Output { monitor: k, output, dup: None, rotation: d.Rotation, frame: None, bitmap: None, ready: false, seen_frame: false, pointer_only: 0 });
                    }
                }
                if outputs.is_empty() { continue; }
                if let Ok((device, ctx, dc)) = device_on(Some(&adapter), &d2d) {
                    let mut a = Adapter { device, ctx, dc, outputs };
                    for o in &mut a.outputs { o.dup = unsafe { o.output.DuplicateOutput(&a.device) }.ok(); }
                    adapters.push(a);
                }
            }
        }
        if adapters.is_empty() {
            let (device, ctx, dc) = device_on(None, &d2d)?; // RDP / nothing duplicable: still render on the GPU (or WARP)
            adapters.push(Adapter { device, ctx, dc, outputs: Vec::new() });
        }
        Ok(Self { mons: mons.to_vec(), d2d, adapters })
    }

    /// GPU-side only: bring every output's texture up to date. No pixels cross to the CPU.
    pub fn acquire(&mut self) {
        for a in &mut self.adapters {
            for o in &mut a.outputs { o.ready = acquire(&a.device, &a.ctx, &a.dc, o).is_ok(); }
        }
    }

    /// Adapter whose device should render a monitor: the one driving it, else the first.
    pub fn adapter_for(&self, monitor: usize) -> usize {
        self.adapters.iter().position(|a| a.outputs.iter().any(|o| o.monitor == monitor)).unwrap_or(0)
    }

    pub fn output(&self, monitor: usize) -> Option<&Output> {
        self.adapters.iter().flat_map(|a| &a.outputs).find(|o| o.monitor == monitor)
    }

    /// CPU copies of every monitor (DXGI where possible, GDI for the rest), desktop orientation, in monitor order.
    pub fn readback(&self) -> Vec<Shot> {
        let mut shots: Vec<Option<Shot>> = self.mons.iter().map(|_| None).collect();
        // queue every GPU→staging copy first so they run in parallel, then map them
        let mut pending = Vec::new();
        for (ai, a) in self.adapters.iter().enumerate() {
            for o in a.outputs.iter().filter(|o| o.ready) {
                if let Ok(s) = stage(&a.device, &a.ctx, o) { pending.push((ai, o, s)); }
            }
        }
        for (ai, o, staging) in pending {
            if let Ok(s) = map_out(&self.adapters[ai].ctx, &staging, o.rotation, self.mons[o.monitor]) { shots[o.monitor] = Some(s); }
        }
        for (i, s) in shots.iter_mut().enumerate() {
            if s.is_none() { *s = gdi_grab(self.mons[i]).ok(); }
        }
        for (i, s) in shots.iter().enumerate() { if let Some(s) = s { self.note_black(i, s); } }
        shots.into_iter().flatten().collect()
    }

    /// One monitor's pixels on the CPU (the overlay reads them one at a time, between mouse moves): its output's
    /// frame, else GDI.
    pub fn readback_one(&self, monitor: usize) -> Option<Shot> {
        let gpu = self.adapters.iter()
            .find_map(|a| a.outputs.iter().find(|o| o.ready && o.monitor == monitor).map(|o| (a, o)))
            .and_then(|(a, o)| stage(&a.device, &a.ctx, o).and_then(|st| map_out(&a.ctx, &st, o.rotation, self.mons[monitor])).ok());
        let s = gpu.or_else(|| gdi_grab(self.mons[monitor]).ok())?;
        self.note_black(monitor, &s);
        Some(s)
    }

    // a black monitor is the symptom users report; leave evidence of how it happened
    fn note_black(&self, i: usize, s: &Shot) {
        if is_all_black(&s.px, s.stride, s.width() as usize, s.height() as usize) {
            let o = self.output(i);
            crate::warn(format!("monitor {i} {}x{} came back black via {}; session had a real frame={}; pointer-only frames={}",
                s.width(), s.height(), if s.gpu { "gpu" } else { "gdi" }, o.is_some_and(|o| o.seen_frame), o.map_or(0, |o| o.pointer_only)));
        }
    }
}

/// Only a frame that presented a new desktop image carries one. A pointer-only update (LastPresentTime == 0) leaves
/// the image untouched, and on a fresh session its surface can be black: copying it was the "random black
/// screenshot".
fn should_copy(info: &DXGI_OUTDUPL_FRAME_INFO) -> bool { info.LastPresentTime != 0 }

/// Bring one output's texture up to date. A kept-alive session returns at once when anything changed since its last
/// frame; a timeout means nothing did, so the texture we already hold is still current. A fresh session (first use,
/// or after a mode change, UAC prompt or lock screen) must deliver a real desktop frame within 250 ms, else this
/// monitor falls back to GDI this time rather than show an old or black image.
fn acquire(device: &ID3D11Device, ctx: &ID3D11DeviceContext, dc: &ID2D1DeviceContext, o: &mut Output) -> Result<()> {
    for attempt in 0..2 {
        if o.dup.is_none() {
            o.dup = Some(unsafe { o.output.DuplicateOutput(device)? });
            o.seen_frame = false;
            o.pointer_only = 0;
        }
        let dup = o.dup.clone().unwrap();
        o.rotation = unsafe { dup.GetDesc() }.Rotation;
        let current = o.seen_frame && o.frame.is_some(); // the texture we hold is this session's latest image
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
            let timeout = if current && attempt == 0 { 0 } else { left.max(1) };
            let got = unsafe { dup.AcquireNextFrame(timeout, &mut info, &mut resource) };
            if trace() {
                eprintln!("  acquire monitor {} seen_frame={} attempt={attempt}: {:?} present={} accumulated={}",
                    o.monitor, o.seen_frame, got.as_ref().map_err(|e| e.code()), info.LastPresentTime, info.AccumulatedFrames);
            }
            match got {
                Ok(()) => {
                    let real = should_copy(&info);
                    let r = if real { keep_frame(device, ctx, dc, o, resource.as_ref()) } else { o.pointer_only += 1; Ok(()) };
                    unsafe { let _ = dup.ReleaseFrame(); }
                    if real && r.is_ok() { o.seen_frame = true; }
                    if real || current { return r; }
                    if Instant::now() >= deadline { return Err(unsupported()); } // only pointer moves so far: GDI this time
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT && current && attempt == 0 => return Ok(()),
                Err(e) if attempt == 0 && (e.code() == DXGI_ERROR_ACCESS_LOST || e.code() == DXGI_ERROR_WAIT_TIMEOUT) => {
                    o.dup = None; // mode change, UAC, lock screen...: start a fresh session
                    break;
                }
                Err(e) => { o.dup = None; return Err(e); }
            }
        }
    }
    Err(unsupported())
}

/// Every sampled pixel (every 7th row and column) has B, G and R all zero.
pub fn is_all_black(px: &[u8], stride: usize, w: usize, h: usize) -> bool {
    (0..h).step_by(7).all(|y| (0..w).step_by(7).all(|x| {
        let i = y * stride + x * 4;
        px.get(i..i + 3).is_none_or(|p| p == [0, 0, 0])
    }))
}

fn keep_frame(device: &ID3D11Device, ctx: &ID3D11DeviceContext, dc: &ID2D1DeviceContext, o: &mut Output, resource: Option<&IDXGIResource>) -> Result<()> {
    let tex: ID3D11Texture2D = resource.ok_or_else(unsupported)?.cast()?;
    let mut td = D3D11_TEXTURE2D_DESC::default();
    unsafe { tex.GetDesc(&mut td) };
    if td.Format != DXGI_FORMAT_B8G8R8A8_UNORM { return Err(unsupported()); } // HDR desktop → GDI path
    let size_ok = o.frame.as_ref().is_some_and(|f| {
        let mut fd = D3D11_TEXTURE2D_DESC::default();
        unsafe { f.GetDesc(&mut fd) };
        fd.Width == td.Width && fd.Height == td.Height
    });
    if !size_ok {
        let fd = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, CPUAccessFlags: 0, MiscFlags: 0,
            MipLevels: 1, ArraySize: 1, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, ..td
        };
        let mut frame = None;
        unsafe { device.CreateTexture2D(&fd, None, Some(&mut frame))? };
        let frame = frame.ok_or_else(unsupported)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_NONE, ..Default::default()
        };
        o.bitmap = Some(unsafe { dc.CreateBitmapFromDxgiSurface(&frame.cast::<IDXGISurface>()?, Some(&props))? });
        o.frame = Some(frame);
    }
    unsafe { ctx.CopyResource(o.frame.as_ref().unwrap(), &tex) };
    Ok(())
}

fn stage(device: &ID3D11Device, ctx: &ID3D11DeviceContext, o: &Output) -> Result<ID3D11Texture2D> {
    let frame = o.frame.as_ref().ok_or_else(unsupported)?;
    let mut td = D3D11_TEXTURE2D_DESC::default();
    unsafe { frame.GetDesc(&mut td) };
    let sd = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..td };
    let mut staging = None;
    unsafe { device.CreateTexture2D(&sd, None, Some(&mut staging))? };
    let staging = staging.ok_or_else(unsupported)?;
    unsafe { ctx.CopyResource(&staging, frame) };
    Ok(staging)
}

fn map_out(ctx: &ID3D11DeviceContext, staging: &ID3D11Texture2D, rotation: DXGI_MODE_ROTATION, rect: RECT) -> Result<Shot> {
    let mut td = D3D11_TEXTURE2D_DESC::default();
    unsafe { staging.GetDesc(&mut td) };
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))? };
    let src = unsafe { std::slice::from_raw_parts(map.pData as *const u8, map.RowPitch as usize * td.Height as usize) };
    let (px, stride) = rotate(src, map.RowPitch as usize, td.Width as usize, td.Height as usize, rotation);
    unsafe { ctx.Unmap(staging, 0) };
    Ok(Shot { rect, stride, px, gpu: true })
}

/// Panel-orientation pixels → desktop orientation. Returns (pixels, stride).
pub fn rotate(src: &[u8], pitch: usize, w: usize, h: usize, rotation: DXGI_MODE_ROTATION) -> (Vec<u8>, usize) {
    let quarter = matches!(rotation, DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270);
    let (dw, dh) = if quarter { (h, w) } else { (w, h) };
    let stride = dw * 4;
    let mut out = vec![0u8; stride * dh];
    if matches!(rotation, DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE180 | DXGI_MODE_ROTATION_ROTATE270) {
        for y in 0..dh {
            for x in 0..dw {
                let (sx, sy) = match rotation {
                    DXGI_MODE_ROTATION_ROTATE90 => (y, h - 1 - x),
                    DXGI_MODE_ROTATION_ROTATE270 => (w - 1 - y, x),
                    _ => (w - 1 - x, h - 1 - y),
                };
                let s = sy * pitch + sx * 4;
                out[y * stride + x * 4..y * stride + x * 4 + 4].copy_from_slice(&src[s..s + 4]);
            }
        }
    } else {
        for y in 0..h { out[y * stride..y * stride + stride].copy_from_slice(&src[y * pitch..y * pitch + stride]); }
    }
    (out, stride)
}

pub fn gdi_grab(r: RECT) -> Result<Shot> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32,
                biCompression: BI_RGB.0, ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let result = match dib {
            Ok(dib) => {
                let old = SelectObject(mem, dib.into());
                let blt = BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY);
                let stride = w as usize * 4;
                let px = std::slice::from_raw_parts(bits as *const u8, stride * h as usize).to_vec();
                SelectObject(mem, old);
                let _ = DeleteObject(dib.into());
                blt.map(|_| Shot { rect: r, stride, px, gpu: false })
            }
            Err(e) => Err(e),
        };
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        result
    }
}

/// Copy a virtual-screen rectangle out of the shots into one opaque BGRA buffer (gaps between monitors are black).
pub fn compose(shots: &[Shot], r: RECT) -> (Vec<u8>, usize) {
    let (w, h) = ((r.right - r.left) as usize, (r.bottom - r.top) as usize);
    let stride = w * 4;
    let mut out = vec![0u8; stride * h];
    for s in shots {
        let ix = RECT {
            left: r.left.max(s.rect.left), top: r.top.max(s.rect.top),
            right: r.right.min(s.rect.right), bottom: r.bottom.min(s.rect.bottom),
        };
        if ix.right <= ix.left || ix.bottom <= ix.top { continue; }
        let n = (ix.right - ix.left) as usize * 4;
        for y in ix.top..ix.bottom {
            let src = (y - s.rect.top) as usize * s.stride + (ix.left - s.rect.left) as usize * 4;
            let dst = (y - r.top) as usize * stride + (ix.left - r.left) as usize * 4;
            out[dst..dst + n].copy_from_slice(&s.px[src..src + n]);
        }
    }
    for p in out.as_chunks_mut::<4>().0 { p[3] = 255; } // desktop alpha is undefined; the result must be opaque
    (out, stride)
}

/// Copies `r` (screen coords, clipped to `frame`) from `src` to `dst`, two pictures of `frame` (BGRA, tight rows).
pub fn blit(dst: &mut [u8], src: &[u8], frame: RECT, r: RECT) {
    let r = RECT { left: r.left.max(frame.left), top: r.top.max(frame.top), right: r.right.min(frame.right), bottom: r.bottom.min(frame.bottom) };
    if r.right <= r.left || r.bottom <= r.top { return; }
    let (stride, n) = ((frame.right - frame.left) as usize * 4, (r.right - r.left) as usize * 4);
    for y in (r.top - frame.top) as usize..(r.bottom - frame.top) as usize {
        let i = y * stride + (r.left - frame.left) as usize * 4;
        dst[i..i + n].copy_from_slice(&src[i..i + n]);
    }
}

/// Shows `under` (the screen, opaque) through the see-through parts of `top` (a window's picture, premultiplied BGRA,
/// the same size): Windows 11's rounded corners show what was behind them, not black. The result is opaque.
pub fn under(top: &mut [u8], under: &[u8]) {
    for (t, u) in top.as_chunks_mut::<4>().0.iter_mut().zip(under.as_chunks::<4>().0) {
        let k = 255 - t[3] as u32;
        for c in 0..3 { t[c] = (t[c] as u32 + u[c] as u32 * k / 255).min(255) as u8; }
        t[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_only_frame_keeps_previous_texture() {
        let info = |t: i64| DXGI_OUTDUPL_FRAME_INFO { LastPresentTime: t, ..Default::default() };
        assert!(!should_copy(&info(0)), "pointer-only update must not replace the desktop image (it can be black)");
        assert!(should_copy(&info(12345)));
    }

    #[test]
    fn the_screen_shows_through_a_see_through_window() {
        let mut top = vec![0, 0, 0, 0, /**/ 0, 200, 0, 255, /**/ 0, 100, 0, 128]; // clear, opaque green, half green
        let screen = [0, 0, 255, 255].repeat(3); // red
        under(&mut top, &screen);
        assert_eq!(top, vec![0, 0, 255, 255, /**/ 0, 200, 0, 255, /**/ 0, 100, 127, 255]);
    }

    #[test]
    fn all_black_detection() {
        let (w, h) = (64usize, 40usize);
        let mut px = vec![0u8; w * h * 4];
        for i in (3..px.len()).step_by(4) { px[i] = 255; } // alpha doesn't count
        assert!(is_all_black(&px, w * 4, w, h));
        px[7 * w * 4 + 7 * 4 + 1] = 9; // one sampled pixel (row 7, col 7) is not black
        assert!(!is_all_black(&px, w * 4, w, h));
    }

    fn shot(l: i32, t: i32, w: i32, h: i32, v: u8) -> Shot {
        Shot { rect: RECT { left: l, top: t, right: l + w, bottom: t + h }, stride: w as usize * 4, px: vec![v; (w * h * 4) as usize], gpu: false }
    }

    #[test]
    fn compose_spans_monitors_and_fills_gaps() {
        // two 4x2 monitors side by side, a 2px gap row below the right one
        let shots = [shot(0, 0, 4, 2, 10), shot(4, 0, 4, 1, 20)];
        let (px, stride) = compose(&shots, RECT { left: 2, top: 0, right: 6, bottom: 2 });
        assert_eq!(stride, 16);
        let at = |x: usize, y: usize| px[y * stride + x * 4];
        assert_eq!((at(0, 0), at(1, 0), at(2, 0), at(3, 0)), (10, 10, 20, 20));
        assert_eq!((at(2, 1), at(3, 1)), (0, 0)); // gap → black
        assert!(px.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn pixel_lookup_is_rgb() {
        let mut s = shot(100, 50, 2, 1, 0);
        s.px[4..8].copy_from_slice(&[0x33, 0x22, 0x11, 0]); // BGRA at (101,50)
        assert_eq!(s.pixel(101, 50), Some(0x112233));
        assert_eq!(s.pixel(99, 50), None);
    }
}
