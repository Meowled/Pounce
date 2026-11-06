//! The editor's preview: Media Foundation's media engine plays the take (sound, seeking, playback rate) in
//! frame-server mode; each new frame is copied into a texture, drawn letterboxed with Direct2D with the cursor on top
//! (from cursor.json, like export), and presented into the host's window. Plan 3 adds zoom, frame and ripples here.
//! All calls on the host's UI thread.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{BSTR, Interface, Result, implement};

use crate::compose::{self, PLook, PZoom, Project};
use crate::export::Take;

const CANVAS: D2D1_COLOR_F = D2D1_COLOR_F { r: 7.0 / 255.0, g: 8.0 / 255.0, b: 10.0 / 255.0, a: 1.0 }; // Theme.Canvas

#[implement(IMFMediaEngineNotify)]
struct Notify { failed: Arc<AtomicBool> }

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 { self.failed.store(true, SeqCst); }
        Ok(())
    }
}

pub struct Player {
    hwnd: HWND,
    engine: IMFMediaEngine,
    frame: ID3D11Texture2D,  // the current video frame, video-sized
    frame_bmp: ID2D1Bitmap1,
    out: Out,
    dc: ID2D1DeviceContext,
    image_px: RefCell<Vec<u8>>, // image mode: what the last present drew (BGRA, view-sized)
    target: RefCell<Option<ID2D1Bitmap1>>,
    take: Take,
    cursors: Vec<Option<ID2D1Bitmap1>>,
    project: RefCell<Project>,
    #[cfg(test)]
    last: RefCell<Vec<u8>>, // what the last present drew (tests: a flip swap chain's buffer is undefined after Present)
    size: (u32, u32),        // video
    view: Cell<(u32, u32)>,  // window client
    last_pts: Cell<i64>,
    seeking: Cell<Option<f64>>,
    failed: Arc<AtomicBool>,
    _mgr: IMFDXGIDeviceManager,
}

fn bitmap_props(opts: D2D1_BITMAP_OPTIONS, alpha: D2D1_ALPHA_MODE) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha },
        dpiX: 96.0, dpiY: 96.0, bitmapOptions: opts, ..Default::default()
    }
}

/// Where the player presents: a window's swap chain (the C# app), or an offscreen texture the host reads back and
/// draws itself (the Rust app's egui windows: a child window in a hidden-root egui app stalled; stage 0 results).
enum Out { Swap(IDXGISwapChain1), Image(RefCell<ID3D11Texture2D>) }

enum Target { Window(HWND), Image((u32, u32)) }

fn render_texture(device: &ID3D11Device, view: (u32, u32)) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: view.0.max(1), Height: view.1.max(1), MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, CPUAccessFlags: 0, MiscFlags: 0,
    };
    let mut t = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.ok_or_else(|| E_FAIL.into())
}

/// A texture's pixels (BGRA, rows packed), through a staging copy.
fn read_texture(tex: &ID3D11Texture2D, (vw, vh): (u32, u32)) -> Result<Vec<u8>> {
    let device: ID3D11Device = unsafe { tex.GetDevice()? };
    let ctx = unsafe { device.GetImmediateContext()? };
    let desc = D3D11_TEXTURE2D_DESC { Width: vw, Height: vh, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0 };
    let mut staging = None;
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or(E_FAIL)?;
        ctx.CopyResource(&staging, tex);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let row = vw as usize * 4;
        let mut out = vec![0u8; row * vh as usize];
        for y in 0..vh as usize { std::ptr::copy_nonoverlapping((map.pData as *const u8).add(y * map.RowPitch as usize), out.as_mut_ptr().add(y * row), row); }
        ctx.Unmap(&staging, 0);
        Ok(out)
    }
}

impl Player {
    /// Opens a take folder's screen.mp4 for preview into `hwnd` (paused at 0).
    pub fn open(dir: &str, hwnd: HWND) -> Result<Player> { Player::open_on(dir, Target::Window(hwnd)) }

    /// Opens a take for preview into an offscreen image of `view` pixels; read it with `image` after a tick.
    pub fn open_image(dir: &str, view: (u32, u32)) -> Result<Player> { Player::open_on(dir, Target::Image(view)) }

    fn open_on(dir: &str, target: Target) -> Result<Player> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // the host's UI thread is already initialised: fine
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        let take = Take::load(dir)?;
        let (mut device, mut ctx) = (None, None);
        unsafe {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION,
                Some(&mut device), None, Some(&mut ctx))?;
        }
        let device: ID3D11Device = device.ok_or(E_FAIL)?;
        unsafe { let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true); }
        let (mut token, mut mgr) = (0u32, None);
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut mgr)? };
        let mgr = mgr.ok_or(E_FAIL)?;
        unsafe { mgr.ResetDevice(&device, token)? };

        let failed = Arc::new(AtomicBool::new(false));
        let notify: IMFMediaEngineNotify = Notify { failed: failed.clone() }.into();
        let engine: IMFMediaEngine = unsafe {
            let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.ok_or(E_FAIL)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &mgr)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
            factory.CreateInstance(0, &attrs)?
        };
        unsafe {
            engine.SetAutoPlay(false)?;
            engine.SetSource(&BSTR::from(format!("{dir}\\screen.mp4")))?;
        }
        // loading is asynchronous: wait (briefly) for the size and duration
        let until = Instant::now() + Duration::from_secs(5);
        while unsafe { engine.GetReadyState() } < MF_MEDIA_ENGINE_READY_HAVE_METADATA.0 as u16 {
            if failed.load(SeqCst) || Instant::now() > until { return Err(windows::core::Error::new(E_FAIL, "the recording couldn't be opened for preview")); }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (mut w, mut h) = (0u32, 0u32);
        unsafe { engine.GetNativeVideoSize(Some(&mut w), Some(&mut h))? };
        if w == 0 || h == 0 { (w, h) = (take.width, take.height); }

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, CPUAccessFlags: 0, MiscFlags: 0,
        };
        let mut frame = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut frame))? };
        let frame = frame.ok_or(E_FAIL)?;

        let dxgi: IDXGIDevice = device.cast()?;
        let factory: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dc = unsafe { factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        let frame_bmp = unsafe { dc.CreateBitmapFromDxgiSurface(&frame.cast::<IDXGISurface>()?, Some(&bitmap_props(D2D1_BITMAP_OPTIONS_NONE, D2D1_ALPHA_MODE_IGNORE)))? };

        let (hwnd, out, view) = match target {
            Target::Image(v) => (HWND::default(), Out::Image(RefCell::new(render_texture(&device, v)?)), (v.0.max(1), v.1.max(1))),
            Target::Window(hwnd) => {
        let view = client(hwnd);
        let dxgi_factory: IDXGIFactory2 = unsafe { dxgi.GetAdapter()?.GetParent()? };
        let swap = unsafe {
            dxgi_factory.CreateSwapChainForHwnd(&device, hwnd, &DXGI_SWAP_CHAIN_DESC1 {
                Width: view.0, Height: view.1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2, Scaling: DXGI_SCALING_NONE, SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE, ..Default::default()
            }, None, None)?
        };
        (hwnd, Out::Swap(swap), view)
            }
        };
        let cursors = compose::cursor_bitmaps(&dc, &take)?;
        let project = RefCell::new(Project::plain(&take));
        let p = Player { hwnd, engine, frame, frame_bmp, out, dc, image_px: RefCell::new(Vec::new()), target: RefCell::new(None), take, cursors, project,
            #[cfg(test)]
            last: RefCell::new(Vec::new()),
            size: (w, h), view: Cell::new(view), last_pts: Cell::new(-1), seeking: Cell::new(None), failed, _mgr: mgr };
        p.present()?; // the canvas until the first frame arrives
        Ok(p)
    }

    pub fn duration_ms(&self) -> f64 {
        let d = unsafe { self.engine.GetDuration() };
        if d.is_finite() && d > 0.0 { d * 1000.0 } else { self.take.duration_ms as f64 }
    }

    /// While a seek is still landing (they are asynchronous) this is where it is going, so a playhead never jumps back.
    pub fn time_ms(&self) -> f64 {
        if let Some(t) = self.seeking.get() {
            if unsafe { self.engine.IsSeeking() }.as_bool() { return t; }
            self.seeking.set(None);
        }
        (unsafe { self.engine.GetCurrentTime() }) * 1000.0
    }

    pub fn playing(&self) -> bool { !unsafe { self.engine.IsPaused() }.as_bool() }

    pub fn play(&self, on: bool) { unsafe { let _ = if on { self.engine.Play() } else { self.engine.Pause() }; } }

    /// Clamped to the recording.
    pub fn seek(&self, ms: f64) {
        let ms = ms.clamp(0.0, self.duration_ms());
        self.seeking.set(Some(ms));
        unsafe { let _ = self.engine.SetCurrentTime(ms / 1000.0); }
    }

    pub fn set_rate(&self, rate: f64) { unsafe { let _ = self.engine.SetPlaybackRate(rate); } }

    pub fn set_muted(&self, muted: bool) { unsafe { let _ = self.engine.SetMuted(muted); } }

    /// Zooms and look to preview with (the same project export will draw); redraws the current frame.
    pub fn set_project(&self, zooms: &[PZoom], look: PLook) -> Result<()> {
        self.project.replace(Project::new(&self.take, zooms, look));
        self.present()
    }

    /// The host's preview area changed size (window mode).
    pub fn resize(&self) -> Result<()> {
        let Out::Swap(swap) = &self.out else { return Ok(()) };
        let view = client(self.hwnd);
        if view == self.view.get() { return Ok(()); }
        self.target.replace(None);
        unsafe { swap.ResizeBuffers(0, view.0, view.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))? };
        self.view.set(view);
        self.present()
    }

    /// Image mode: the size to draw at (the host's preview area in pixels). Redraws at once.
    pub fn set_view(&self, view: (u32, u32)) -> Result<()> {
        let Out::Image(tex) = &self.out else { return Ok(()) };
        let view = (view.0.max(1), view.1.max(1));
        if view == self.view.get() { return Ok(()); }
        let device: ID3D11Device = unsafe { tex.borrow().GetDevice()? };
        tex.replace(render_texture(&device, view)?);
        self.target.replace(None);
        self.view.set(view);
        self.present()
    }

    /// Image mode: what the last present drew, (width, height, BGRA). None in window mode or before a present.
    pub fn image(&self) -> Option<(u32, u32, Vec<u8>)> {
        let px = self.image_px.borrow();
        (matches!(self.out, Out::Image(_)) && !px.is_empty()).then(|| (self.view.get().0, self.view.get().1, px.clone()))
    }

    /// Shows a new frame when the engine has one. True when something was presented.
    pub fn tick(&self) -> Result<bool> {
        if self.failed.load(SeqCst) { return Err(windows::core::Error::new(E_FAIL, "playback failed")); }
        // a new frame is one with a new presentation time
        let Ok(pts) = (unsafe { self.engine.OnVideoStreamTick() }) else { return Ok(false) };
        if pts == self.last_pts.get() { return Ok(false); }
        self.last_pts.set(pts);
        let (w, h) = self.size;
        unsafe { self.engine.TransferVideoFrame(&self.frame, None, &RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }, None)? };
        self.present()?;
        Ok(true)
    }

    fn present(&self) -> Result<()> {
        let (vw, vh) = self.view.get();
        if self.target.borrow().is_none() {
            let surface: IDXGISurface = match &self.out { Out::Swap(s) => unsafe { s.GetBuffer(0)? }, Out::Image(t) => t.borrow().cast()? };
            let t = unsafe { self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&bitmap_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_ALPHA_MODE_IGNORE)))? };
            self.target.replace(Some(t));
        }
        // the video's place in the view (letterboxed), drawn by the same compositor as export
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let k = (vw as f32 / w).min(vh as f32 / h);
        let (dw, dh) = (w * k, h * k);
        let (dx, dy) = ((vw as f32 - dw) / 2.0, (vh as f32 - dh) / 2.0);
        let rect = D2D_RECT_F { left: dx, top: dy, right: dx + dw, bottom: dy + dh };
        unsafe {
            if let Some(t) = self.target.borrow().as_ref() { self.dc.SetTarget(t); }
            self.dc.BeginDraw();
            self.dc.Clear(Some(&CANVAS));
            let drawn = compose::compose(&self.dc, &self.frame_bmp, self.size, rect, self.time_ms(), &self.take, &self.cursors, &self.project.borrow());
            let ended = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None);
            drawn?;
            ended?;
            match &self.out {
                Out::Swap(swap) => {
                    #[cfg(test)]
                    self.capture()?;
                    swap.Present(1, DXGI_PRESENT(0)).ok()?;
                }
                Out::Image(tex) => { self.image_px.replace(read_texture(&tex.borrow(), self.view.get())?); }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn capture(&self) -> Result<()> {
        let Out::Swap(swap) = &self.out else { return Ok(()) };
        let back: ID3D11Texture2D = unsafe { swap.GetBuffer(0)? };
        let device: ID3D11Device = unsafe { back.GetDevice()? };
        let ctx = unsafe { device.GetImmediateContext()? };
        let (vw, vh) = self.view.get();
        let desc = D3D11_TEXTURE2D_DESC { Width: vw, Height: vh, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0 };
        let mut staging = None;
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.ok_or(E_FAIL)?;
            ctx.CopyResource(&staging, &back);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let row = vw as usize * 4;
            let mut out = vec![0u8; row * vh as usize];
            for y in 0..vh as usize { std::ptr::copy_nonoverlapping((map.pData as *const u8).add(y * map.RowPitch as usize), out.as_mut_ptr().add(y * row), row); }
            ctx.Unmap(&staging, 0);
            self.last.replace(out);
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn last_frame_for_test(&self) -> Vec<u8> { self.last.borrow().clone() }
    #[cfg(test)]
    pub fn view_for_test(&self) -> (u32, u32) { self.view.get() }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
            let _ = MFShutdown();
        }
    }
}

fn client(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe { let _ = GetClientRect(hwnd, &mut r); }
    (((r.right - r.left).max(1)) as u32, ((r.bottom - r.top).max(1)) as u32)
}

/// Loudest sample of each of `buckets` equal slices of the take's sound, 0..1 (empty when there's no sound).
pub fn audio_peaks(dir: &str, buckets: usize) -> Result<Vec<f32>> {
    let duration = Take::load(dir)?.duration_ms.max(1) as f64;
    crate::export::with_mf(|| {
        let Some(a) = crate::export::Stream::audio(&format!("{dir}\\screen.mp4"))? else { return Ok(Vec::new()) };
        let mut peaks = vec![0f32; buckets];
        while let Some((ts, pcm)) = a.next(0, 0)? {
            let b = ((ts as f64 / 10_000.0 / duration * buckets as f64) as usize).min(buckets - 1);
            for s in pcm.as_chunks::<2>().0 {
                let v = (i16::from_le_bytes([s[0], s[1]]) as f32).abs() / 32768.0;
                if v > peaks[b] { peaks[b] = v.min(1.0); }
            }
        }
        Ok(peaks)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HWND, RECT};

    /// A 2 s take with sound when there's a mic, recorded once for these tests.
    fn take_dir() -> String {
        static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let _g = crate::record::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            let d = std::env::temp_dir().join(format!("pounce-test-player-{}", std::process::id())).to_string_lossy().into_owned();
            let _ = std::fs::remove_dir_all(&d);
            let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
            crate::record::start(RECT { left: m.left + 100, top: m.top + 100, right: m.left + 420, bottom: m.top + 340 }, crate::record::FLAG_MIC, &d).expect("record");
            std::thread::sleep(Duration::from_millis(2000));
            crate::record::stop().expect("stop");
            d
        }).clone()
    }

    /// An invisible window to present into.
    fn target() -> HWND {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), windows::core::w!("pounce player test"), WS_POPUP, 0, 0, 320, 240, None, None, None, None).unwrap() }
    }

    #[test]
    fn player_plays_and_seeks() {
        let p = Player::open(&take_dir(), target()).expect("open");
        p.set_muted(true);
        assert!((1900.0..=2200.0).contains(&p.duration_ms()), "duration {}", p.duration_ms());
        p.play(true);
        let (until, mut shown) = (Instant::now() + Duration::from_millis(500), 0);
        while Instant::now() < until { if p.tick().expect("tick") { shown += 1; } std::thread::sleep(Duration::from_millis(15)); }
        let t = p.time_ms();
        assert!((300.0..=800.0).contains(&t), "played to {t} ms in 500 ms");
        assert!(shown >= 5, "only {shown} frames presented");
        p.play(false);
        p.seek(1200.0);
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until && (p.time_ms() - 1200.0).abs() > 60.0 { let _ = p.tick(); std::thread::sleep(Duration::from_millis(15)); }
        assert!((1150.0..=1300.0).contains(&p.time_ms()), "seek landed at {}", p.time_ms());
    }

    #[test]
    fn image_output_shows_frames() {
        // no window: the host draws the frames itself (the Rust app's egui windows; stage 0 results)
        let p = Player::open_image(&take_dir(), (320, 200)).expect("open_image");
        p.set_muted(true);
        p.play(true);
        let until = Instant::now() + Duration::from_millis(800);
        while Instant::now() < until { let _ = p.tick(); std::thread::sleep(Duration::from_millis(15)); }
        let (w, h, px) = p.image().expect("an image after playing");
        assert_eq!((w, h, px.len()), (320, 200, 320 * 200 * 4));
        let canvas = |o: usize| px[o] == px[0] && px[o + 1] == px[1] && px[o + 2] == px[2];
        assert!((0..px.len()).step_by(4).any(|o| !canvas(o)), "the video is drawn, not just the canvas colour");
        p.set_view((160, 100)).expect("set_view");
        let (w, h, _) = p.image().unwrap();
        assert_eq!((w, h), (160, 100), "a new size redraws at once");
    }

    #[test]
    fn player_clamps_seek() {
        let p = Player::open(&take_dir(), target()).expect("open");
        p.seek(p.duration_ms() + 5000.0);
        assert!(p.time_ms() <= p.duration_ms() + 1.0);
        p.seek(-100.0);
        assert!(p.time_ms() <= 1.0, "negative seek lands at 0, got {}", p.time_ms());
    }

    #[test]
    fn player_preview_uses_the_project() {
        let p = Player::open(&take_dir(), target()).expect("open");
        p.set_project(&[], crate::compose::PLook { background: 2, cursor: 1, smooth: 0, ripple: 0 }).expect("project");
        let px = p.last_frame_for_test();
        let (w, _) = p.view_for_test();
        let corner = &px[(2 * w as usize + 2) * 4..][..3];
        assert!((corner[2] as i32 - 0x3b).abs() <= 12 && (corner[1] as i32 - 0x2a).abs() <= 12 && (corner[0] as i32 - 0x7a).abs() <= 12,
            "the preview shows the gradient frame: {corner:?}");
    }

    #[test]
    fn peaks_shape() {
        let dir = take_dir();
        let has_mic = std::fs::read_to_string(format!("{dir}/take.json")).unwrap().contains("\"mic\":true");
        let peaks = audio_peaks(&dir, 100).expect("peaks");
        if has_mic {
            assert_eq!(peaks.len(), 100);
            assert!(peaks.iter().all(|p| (0.0..=1.0).contains(p)));
        } else {
            assert!(peaks.is_empty());
        }
    }
}
