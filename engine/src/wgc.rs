//! One window through Windows.Graphics.Capture: whatever covers it (other apps, notifications) never gets in, and it
//! is followed when it moves. Its own popups (menus, dropdowns, dialogs it owns, like Chrome's profile menu) are
//! captured too and drawn where they are on screen. Each frame is scaled with Direct2D to fit the size the recording
//! started with (centred, black bars when the shape changed), so a resize never changes the video's size.

use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, Result};

/// The window's visible frame on screen (no invisible resize border), in physical pixels.
pub fn frame_bounds(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32) }.ok()?;
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// A screenshot of the window (and its open popups), as it is now (other windows on top of it stay out): its frame
/// on screen and its pixels (BGRA, top-down, width * 4 bytes a row).
pub fn snapshot(hwnd: HWND) -> Result<(RECT, Vec<u8>)> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    let b = frame_bounds(hwnd).ok_or_else(|| windows::core::Error::new(E_FAIL, "the window has no frame"))?;
    let (w, h) = ((b.right - b.left) as u32, (b.bottom - b.top) as u32);
    let (mut device, mut ctx) = (None, None);
    unsafe {
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None,
            D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
    }
    let (device, ctx): (ID3D11Device, ID3D11DeviceContext) = (device.ok_or(E_FAIL)?, ctx.ok_or(E_FAIL)?);
    let mut source = WindowSource::open(hwnd, &device, (w, h))?;
    // the first frames come within a frame or two (the popups' a little after the window's); a window that never
    // draws (minimised, hung) gives up
    let start = std::time::Instant::now();
    let mut frame = None;
    loop {
        if let Some(f) = source.poll()? { frame = Some(f); }
        if frame.is_some() && source.popups_ready() { break; }
        if start.elapsed() > std::time::Duration::from_millis(1000) {
            if frame.is_some() { break; } // a popup that never drew: the window without it
            return Err(windows::core::Error::new(E_FAIL, "the window sent no frame"));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let frame = frame.ok_or(E_FAIL)?;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
    };
    let mut staging = None;
    let row = w as usize * 4;
    let mut px = vec![0u8; row * h as usize];
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or(E_FAIL)?;
        ctx.CopyResource(&staging, &frame);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        for y in 0..h as usize {
            std::ptr::copy_nonoverlapping((map.pData as *const u8).add(y * map.RowPitch as usize), px.as_mut_ptr().add(y * row), row);
        }
        ctx.Unmap(&staging, 0);
    }
    Ok((b, px))
}

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

/// One captured window: its capture session and a copy of its latest frame (kept, since a frame must be handed back
/// at once and the picture is redrawn whenever any of the windows changes).
struct Feed {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    kept: Option<(ID2D1Bitmap1, (u32, u32))>,
    alpha: D2D1_ALPHA_MODE,
}

fn bitmap_props(options: D2D1_BITMAP_OPTIONS, alpha: D2D1_ALPHA_MODE) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha },
        dpiX: 96.0, dpiY: 96.0, bitmapOptions: options, ..Default::default()
    }
}

impl Feed {
    /// `alpha`: IGNORE for the window itself, PREMULTIPLIED for a popup (menus have soft, transparent edges).
    fn open(hwnd: HWND, rt_device: &IDirect3DDevice, alpha: D2D1_ALPHA_MODE) -> Result<Feed> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
        let pool_size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(rt_device, FORMAT, 2, pool_size)?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(false); // the cursor is drawn at export, from telemetry
        let _ = session.SetIsBorderRequired(false);       // Windows 11; Windows 10 shows its yellow border
        session.StartCapture()?;
        Ok(Feed { pool, session, pool_size, kept: None, alpha })
    }

    /// Keeps the newest frame, if one came; true when it did. The copy goes through Direct2D, like the drawing, so
    /// it stays in order with it on a device the encoder shares.
    fn pull(&mut self, dc: &ID2D1DeviceContext, rt_device: &IDirect3DDevice) -> Result<bool> {
        let Ok(frame) = self.pool.TryGetNextFrame() else { return Ok(false) };
        let content = frame.ContentSize()?;
        let src: ID3D11Texture2D = unsafe { frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
        // content can be smaller than the pool's buffers for a frame or two after a resize
        let mut sd = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut sd) };
        let size = ((content.Width.max(1) as u32).min(sd.Width), (content.Height.max(1) as u32).min(sd.Height));
        unsafe {
            if self.kept.as_ref().map(|k| k.1) != Some(size) {
                let bmp = dc.CreateBitmap(D2D_SIZE_U { width: size.0, height: size.1 }, None, 0, &bitmap_props(D2D1_BITMAP_OPTIONS_NONE, self.alpha))?;
                self.kept = Some((bmp, size));
            }
            let from = dc.CreateBitmapFromDxgiSurface(&src.cast::<IDXGISurface>()?, Some(&bitmap_props(D2D1_BITMAP_OPTIONS_NONE, self.alpha)))?;
            if let Some((kept, _)) = &self.kept {
                kept.CopyFromBitmap(Some(&D2D_POINT_2U { x: 0, y: 0 }), &from, Some(&D2D_RECT_U { left: 0, top: 0, right: size.0, bottom: size.1 }))?;
            }
        }
        let _ = frame.Close();
        if content != self.pool_size && content.Width > 0 && content.Height > 0 {
            // the window was resized: buffers of the new size from now on
            self.pool.Recreate(rt_device, FORMAT, 2, content)?;
            self.pool_size = content;
        }
        Ok(true)
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// A window on screen, as much as telling a window's popups apart needs (kept, since a menu can close before a
/// screenshot is taken: the overlay lists them when the snip starts).
/// `see_through`: click-through, or kept out of screenshots (overlays that cover nothing you can see).
pub struct Shown { hwnd: HWND, pub bounds: Option<RECT>, owners: Vec<HWND>, pid: u32, menu: bool, see_through: bool, scale: f32 }

/// The windows showing, top to bottom, down to `stop_at` (not included) or all of them.
pub fn shown(stop_at: Option<HWND>) -> Vec<Shown> {
    struct Find { stop: Option<HWND>, out: Vec<Shown> }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let f = unsafe { &mut *(lp.0 as *mut Find) };
        if Some(h) == f.stop { return BOOL(0); }
        if unsafe { !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() } { return BOOL(1); }
        let mut cloaked = 0u32;
        if unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4) }.is_ok() && cloaked != 0 { return BOOL(1); }
        let mut owners = Vec::new();
        let mut o = h;
        for _ in 0..8 {
            match unsafe { GetWindow(o, GW_OWNER) } { Ok(next) if !next.is_invalid() => { o = next; owners.push(o) } _ => break }
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        let mut name = [0u16; 16];
        let n = unsafe { GetClassNameW(h, &mut name) } as usize;
        let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
        let mut affinity = 0u32;
        let hidden = unsafe { GetWindowDisplayAffinity(h, &mut affinity) }.is_ok() && affinity != 0;
        let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) } as f32 / 96.0;
        f.out.push(Shown { hwnd: h, bounds: frame_bounds(h), owners, pid, menu: String::from_utf16_lossy(&name[..n]) == "#32768",
            see_through: ex & WS_EX_TRANSPARENT.0 != 0 || hidden, scale: if scale > 0.0 { scale } else { 1.0 } });
        BOOL(1)
    }
    let mut find = Find { stop: stop_at, out: Vec::new() };
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut find as *mut Find as isize)) };
    find.out
}

/// The recorded window's own popups showing over it now, bottom to top: windows it owns (menus, dropdowns, bubbles,
/// dialogs; through owned submenus too) and classic menus of its app. Other windows, even the app's other windows, stay out.
fn popups_of(main: HWND) -> Vec<HWND> { above(main, &shown(Some(main))).into_iter().filter(|w| w.1).map(|w| w.0.hwnd).collect() }

/// The windows in `list` over `main`, bottom to top, each with whether it's one of `main`'s own popups.
fn above(main: HWND, list: &[Shown]) -> Vec<(&Shown, bool)> {
    let Some(m) = frame_bounds(main) else { return Vec::new() };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(main, Some(&mut pid)) };
    let mut found: Vec<(&Shown, bool)> = list.iter().take_while(|s| s.hwnd != main) // below the window: nothing there shows over it
        .filter(|s| s.bounds.is_some_and(|b| b.left < m.right && m.left < b.right && b.top < m.bottom && m.top < b.bottom))
        .map(|s| (s, s.owners.contains(&main) || (s.menu && s.pid == pid)))
        .collect();
    found.reverse();
    found
}

/// A window screenshot as the window showed when the snip started (`shots`, the frozen screen; `shown`, the windows
/// then): hover states, tooltips and menus that the click ends stay in. `live` (from `snapshot`) fills only what
/// other windows covered, and the screen shows behind its rounded corners.
pub fn as_shown(main: HWND, b: RECT, mut live: Vec<u8>, shown: &[Shown], shots: &[crate::grab::Shot]) -> Vec<u8> {
    use crate::grab::{blit, compose, under};
    let frozen = compose(shots, b).0;
    under(&mut live, &frozen);
    let mut out = live.clone(); // off every monitor: only the live picture has it
    for s in shots { blit(&mut out, &frozen, b, s.rect); }
    // up the windows over it: its own popups as they showed, anything else hidden (with its shadow) by the live picture
    for (w, popup) in above(main, shown) {
        let Some(r) = w.bounds else { continue };
        if popup { blit(&mut out, &frozen, b, r); }
        else if !w.see_through {
            // ponytail: a fixed shadow margin (Windows 11's is about 24 px at 100%); a wider shadow leaves a faint edge
            let d = (24.0 * w.scale).round() as i32;
            blit(&mut out, &live, b, RECT { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d });
        }
    }
    out
}

pub struct WindowSource {
    hwnd: HWND,
    device: ID3D11Device,
    rt_device: IDirect3DDevice,
    main: Feed,
    popups: Vec<(HWND, Option<Feed>)>, // None: that popup can't be captured
    layout: Vec<Option<RECT>>,         // where the window and its popups were last drawn
    size: (u32, u32),
    dc: ID2D1DeviceContext,
}

impl WindowSource {
    /// Starts capturing `hwnd` with `device`; frames come out `size` big.
    pub fn open(hwnd: HWND, device: &ID3D11Device, size: (u32, u32)) -> Result<WindowSource> {
        let dxgi: IDXGIDevice = device.cast()?;
        let rt_device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let main = Feed::open(hwnd, &rt_device, D2D1_ALPHA_MODE_IGNORE)?;
        let factory: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)? };
        let dc = unsafe { factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        Ok(WindowSource { hwnd, device: device.clone(), rt_device, main, popups: Vec::new(), layout: Vec::new(), size, dc })
    }

    /// Every open popup has sent its first frame.
    pub fn popups_ready(&self) -> bool { self.popups.iter().all(|(_, f)| f.as_ref().is_none_or(|f| f.kept.is_some())) }

    /// The latest picture scaled to the recording size, None when nothing changed (or the window is minimised).
    /// Err once the window is gone.
    pub fn poll(&mut self) -> Result<Option<ID3D11Texture2D>> {
        if !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() { return Err(windows::core::Error::new(E_FAIL, "the recorded window was closed")); }
        let mut changed = self.main.pull(&self.dc, &self.rt_device)?;
        // popups that opened or closed since the last frame
        let now = popups_of(self.hwnd);
        if now.len() != self.popups.len() || now.iter().zip(&self.popups).any(|(a, b)| *a != b.0) {
            let mut old = std::mem::take(&mut self.popups);
            self.popups = now.into_iter().map(|h| match old.iter().position(|p| p.0 == h) {
                Some(i) => old.swap_remove(i),
                None => (h, Feed::open(h, &self.rt_device, D2D1_ALPHA_MODE_PREMULTIPLIED).ok()),
            }).collect();
            changed = true;
        }
        for (_, feed) in &mut self.popups {
            if let Some(f) = feed { changed |= f.pull(&self.dc, &self.rt_device).unwrap_or(false); } // a popup closing mid-frame
        }
        let layout: Vec<Option<RECT>> = std::iter::once(self.hwnd).chain(self.popups.iter().map(|p| p.0)).map(frame_bounds).collect();
        if layout != self.layout { self.layout = layout; changed = true; }
        if !changed || self.main.kept.is_none() { return Ok(None) }
        self.draw().map(Some)
    }

    // the window scaled into the recording size, its popups over it at their places
    fn draw(&self) -> Result<ID3D11Texture2D> {
        let (w, h) = self.size;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, CPUAccessFlags: 0, MiscFlags: 0,
        };
        let mut out = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut out))? };
        let out = out.ok_or(E_FAIL)?;
        let Some((main, (cw, ch))) = &self.main.kept else { return Err(E_FAIL.into()) };
        let (cw, ch) = (*cw as f32, *ch as f32);
        let k = (w as f32 / cw).min(h as f32 / ch);
        let (dx, dy) = ((w as f32 - cw * k) / 2.0, (h as f32 - ch * k) / 2.0);
        let origin = self.layout.first().copied().flatten();
        unsafe {
            let target = self.dc.CreateBitmapFromDxgiSurface(&out.cast::<IDXGISurface>()?, Some(&bitmap_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_ALPHA_MODE_IGNORE)))?;
            self.dc.SetTarget(&target);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }));
            let put = |bmp: &ID2D1Bitmap1, x: f32, y: f32, tw: f32, th: f32| self.dc.DrawBitmap(bmp,
                Some(&D2D_RECT_F { left: x, top: y, right: x + tw * k, bottom: y + th * k }), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            put(main, dx, dy, cw, ch);
            // popups at their offset from the window
            if let Some(o) = origin {
                for ((_, feed), at) in self.popups.iter().zip(self.layout.iter().skip(1)) {
                    let (Some(Some((bmp, (pw, ph)))), Some(b)) = (feed.as_ref().map(|f| &f.kept), at) else { continue };
                    put(bmp, dx + (b.left - o.left) as f32 * k, dy + (b.top - o.top) as f32 * k, *pw as f32, *ph as f32);
                }
            }
            let ended = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None);
            ended?;
        }
        Ok(out)
    }
}
