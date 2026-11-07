//! The editor's preview: Media Foundation's media engine plays the take (sound, seeking, playback rate) in
//! frame-server mode; each new frame is copied into a texture, drawn letterboxed with Direct2D with the cursor on top
//! (from cursor.json, like export), and read back for the host to draw. A moving camera redraws on every tick, so a
//! zoom runs at the display's rate over the video's 30 fps.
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
use windows::core::{BSTR, Interface, Result, implement};

use crate::camera::View;
use crate::compose::{self, Look, Project, Zoom};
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
    engine: IMFMediaEngine,
    frame: ID3D11Texture2D,  // the current video frame, video-sized
    frame_bmp: ID2D1Bitmap1,
    out: RefCell<ID3D11Texture2D>, // what the host reads back, view-sized
    staging: RefCell<Option<ID3D11Texture2D>>, // the read-back's copy, kept between presents
    dc: ID2D1DeviceContext,
    image_px: RefCell<Vec<u8>>, // what the last present drew (BGRA, view-sized), until the host takes it
    shown_view: Cell<View>,
    target: RefCell<Option<ID2D1Bitmap1>>,
    take: Take,
    cursors: Vec<Option<ID2D1Bitmap1>>,
    project: RefCell<Project>,
    size: (u32, u32),        // video
    view: Cell<(u32, u32)>,  // the host's preview area, in pixels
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

/// A texture's pixels (BGRA, rows packed), through a staging copy made on the first read after a resize.
fn read_texture(tex: &ID3D11Texture2D, (vw, vh): (u32, u32), staging: &RefCell<Option<ID3D11Texture2D>>) -> Result<Vec<u8>> {
    let device: ID3D11Device = unsafe { tex.GetDevice()? };
    let ctx = unsafe { device.GetImmediateContext()? };
    let mut slot = staging.borrow_mut();
    if slot.is_none() {
        let desc = D3D11_TEXTURE2D_DESC { Width: vw, Height: vh, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0 };
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut *slot))? };
    }
    let staging = slot.as_ref().ok_or(E_FAIL)?;
    unsafe {
        ctx.CopyResource(staging, tex);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let row = vw as usize * 4;
        let mut out = vec![0u8; row * vh as usize];
        for y in 0..vh as usize { std::ptr::copy_nonoverlapping((map.pData as *const u8).add(y * map.RowPitch as usize), out.as_mut_ptr().add(y * row), row); }
        ctx.Unmap(staging, 0);
        Ok(out)
    }
}

impl Player {
    /// Opens a take for preview into an offscreen image of `view` pixels; read it with `image` after a tick.
    pub fn open_image(dir: &str, view: (u32, u32)) -> Result<Player> {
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

        let view = (view.0.max(1), view.1.max(1));
        let out = RefCell::new(render_texture(&device, view)?);
        let cursors = compose::cursor_bitmaps(&dc, &take)?;
        let project = RefCell::new(Project::plain(&take));
        let p = Player { engine, frame, frame_bmp, out, staging: RefCell::new(None), dc, image_px: RefCell::new(Vec::new()), shown_view: Cell::new(View { scale: 1.0, cx: 0.5, cy: 0.5 }), target: RefCell::new(None), take, cursors, project,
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
    pub fn set_project(&self, zooms: &[Zoom], look: Look) -> Result<()> {
        self.project.replace(Project::new(&self.take, zooms, look));
        self.present()
    }

    /// The size to draw at (the host's preview area in pixels). Redraws at once.
    pub fn set_view(&self, view: (u32, u32)) -> Result<()> {
        let view = (view.0.max(1), view.1.max(1));
        if view == self.view.get() { return Ok(()); }
        let device: ID3D11Device = unsafe { self.out.borrow().GetDevice()? };
        self.out.replace(render_texture(&device, view)?);
        self.staging.replace(None);
        self.image_px.take(); // the old size's picture: if this redraw fails, the host must not read it as the new size
        self.target.replace(None);
        self.view.set(view);
        self.present()
    }

    /// What the last present drew, (width, height, BGRA), once: None until the next present.
    pub fn image(&self) -> Option<(u32, u32, Vec<u8>)> {
        let px = self.image_px.take();
        (!px.is_empty()).then(|| (self.view.get().0, self.view.get().1, px))
    }

    /// Redraws when the engine has a new frame, or the camera has moved since the last one. True when it redrew.
    pub fn tick(&self) -> Result<bool> {
        if self.failed.load(SeqCst) { return Err(windows::core::Error::new(E_FAIL, "playback failed")); }
        // a new frame is one with a new presentation time
        let pts = unsafe { self.engine.OnVideoStreamTick() }.ok().filter(|&pts| pts != self.last_pts.get());
        if let Some(pts) = pts {
            self.last_pts.set(pts);
            let (w, h) = self.size;
            unsafe { self.engine.TransferVideoFrame(&self.frame, None, &RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }, None)? };
        }
        let view = self.project.borrow().camera.view_at(self.time_ms());
        if pts.is_none() && view == self.shown_view.get() { return Ok(false); }
        self.shown_view.set(view);
        self.present()?;
        Ok(true)
    }

    fn present(&self) -> Result<()> {
        let (vw, vh) = self.view.get();
        if self.target.borrow().is_none() {
            let surface: IDXGISurface = self.out.borrow().cast()?;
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
            self.image_px.replace(read_texture(&self.out.borrow(), self.view.get(), &self.staging)?);
        }
        Ok(())
    }

}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
            let _ = MFShutdown();
        }
    }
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
    use windows::Win32::Foundation::RECT;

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

    #[test]
    fn player_plays_and_seeks() {
        let p = Player::open_image(&take_dir(), (320, 240)).expect("open");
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
        assert!(p.image().is_none(), "nothing new until the next redraw");
    }

    #[test]
    fn a_moving_camera_redraws_between_video_frames() {
        let p = Player::open_image(&take_dir(), (320, 240)).expect("open_image");
        p.set_muted(true);
        p.set_project(&[Zoom { start_ms: 1000.0, end_ms: 1800.0, scale: 1.8 }], Look::default()).expect("project");
        p.play(true);
        let (until, mut shown, mut ticks) = (Instant::now() + Duration::from_millis(500), 0, 0);
        while Instant::now() < until { ticks += 1; if p.tick().expect("tick") { shown += 1; } std::thread::sleep(Duration::from_millis(5)); }
        assert!(shown > 20, "only {shown} redraws in {ticks} ticks: 500 ms of video is about 15 frames, and the camera moves throughout");
    }

    #[test]
    fn player_clamps_seek() {
        let p = Player::open_image(&take_dir(), (320, 240)).expect("open");
        p.seek(p.duration_ms() + 5000.0);
        assert!(p.time_ms() <= p.duration_ms() + 1.0);
        p.seek(-100.0);
        assert!(p.time_ms() <= 1.0, "negative seek lands at 0, got {}", p.time_ms());
    }

    #[test]
    fn player_preview_uses_the_project() {
        let p = Player::open_image(&take_dir(), (320, 240)).expect("open");
        p.set_project(&[], crate::compose::Look { background: 2, cursor: true, smooth: false, ripple: false }).expect("project");
        let (w, _, px) = p.image().expect("drawn");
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
