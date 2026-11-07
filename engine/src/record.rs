//! Screen recorder. A background thread owns its own D3D11 device and Desktop Duplication session for the monitor
//! the area is on, crops each new desktop frame on the GPU and hands it to a Media Foundation SinkWriter (H.264,
//! hardware encoder when there is one). Rotated monitors and displays duplication can't see (RDP, HDR, ...) are read
//! with GDI instead. 30 fps constant frame rate: when nothing changed, the last frame is written again, and a late
//! tick catches up with repeats, so the video's clock always matches the wall clock (pauses excluded).
//!
//! A take is a folder: screen.mp4, take.json, cursor.json, cursors/<id>.png (see cursor.rs).

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result};

use crate::cursor::Tracker;
use crate::wgc::{self, WindowSource};
use crate::mic::{self, Mic};
use crate::grab;

pub const FPS: i64 = 30;
pub const FLAG_MIC: u32 = 1;

/// What a finished take came to.
#[derive(Debug, Clone, Copy, Default)]
pub struct Summary {
    pub frames: u32,
    pub dropped: u32,   // ticks that came late and were caught up with repeated frames
    pub duration_ms: i64,
    pub gpu: bool,      // Desktop Duplication path (false: GDI)
}

struct Ctl { stop: AtomicBool, paused: AtomicBool, mic: AtomicBool, frames: AtomicI64 }

struct Running { ctl: Arc<Ctl>, thread: std::thread::JoinHandle<std::result::Result<Summary, String>>, dir: String }

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// The recorder is one global: tests (here and in export.rs) that record must not overlap.
#[cfg(test)]
pub(crate) static TEST_SERIAL: Mutex<()> = Mutex::new(());
static FORCE_LOST: AtomicBool = AtomicBool::new(false);
static LOST_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
static FORCE_ERROR: AtomicBool = AtomicBool::new(false);
/// Test hook: the window path can't start (no GPU encoder, as on VDI), so start_window falls back to the area.
pub(crate) static FORCE_WINDOW_FAIL: AtomicBool = AtomicBool::new(false);

/// The rect a window's picture fills in a `size` video, in screen pixels: the window letterboxed (centred, kept in
/// proportion) the way WindowSource scales it. Cursor positions relative to this land on the picture.
pub fn letterbox(bounds: RECT, size: (u32, u32)) -> RECT {
    let (bw, bh) = ((bounds.right - bounds.left).max(1) as f64, (bounds.bottom - bounds.top).max(1) as f64);
    let k = (size.0 as f64 / bw).min(size.1 as f64 / bh);
    let (ow, oh) = (size.0 as f64 / k, size.1 as f64 / k);
    let (cx, cy) = ((bounds.left + bounds.right) as f64 / 2.0, (bounds.top + bounds.bottom) as f64 / 2.0);
    RECT { left: (cx - ow / 2.0).round() as i32, top: (cy - oh / 2.0).round() as i32, right: (cx + ow / 2.0).round() as i32, bottom: (cy + oh / 2.0).round() as i32 }
}

/// Test hook: the next tick behaves as if the display reported ACCESS_LOST (lock screen, UAC, mode change).
pub fn force_access_lost() { FORCE_LOST.store(true, SeqCst); }

/// Test hook: the display stays lost (no duplication possible) for `d`, like a lock screen or a UAC prompt.
pub fn force_access_lost_for(d: Duration) {
    if let Ok(mut u) = LOST_UNTIL.lock() { *u = Some(Instant::now() + d); }
    FORCE_LOST.store(true, SeqCst);
}

/// Test hook: the next frame write fails, as a full disk or a removed GPU would.
pub fn force_write_error() { FORCE_ERROR.store(true, SeqCst); }

fn forced_lost() -> bool { LOST_UNTIL.lock().ok().and_then(|u| *u).is_some_and(|t| Instant::now() < t) }

/// The duplicated desktop still shows the whole area, upright (after a resolution, layout or rotation change it
/// may not: copying from outside the new texture would record black).
pub fn area_fits(area: RECT, desktop: RECT, rotation: DXGI_MODE_ROTATION) -> bool {
    matches!(rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED)
        && area.left >= desktop.left && area.top >= desktop.top && area.right <= desktop.right && area.bottom <= desktop.bottom
}

/// The area actually recorded: clipped to the monitor its centre is on, width and height even (H.264 needs it) and
/// at least 64 px, grown back inside the monitor when it sits against an edge.
pub fn even_rect(r: RECT, mons: &[RECT]) -> RECT {
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let m = mons.iter().find(|m| cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom).or(mons.first()).copied().unwrap_or(r);
    let mut c = RECT { left: r.left.max(m.left), top: r.top.max(m.top), right: r.right.min(m.right), bottom: r.bottom.min(m.bottom) };
    let fit = |lo: &mut i32, hi: &mut i32, min: i32, max: i32| {
        let want = (((*hi - *lo).max(64)) / 2 * 2).min((max - min) / 2 * 2);
        *hi = *lo + want;
        if *hi > max { *lo -= *hi - max; *hi = max; }
        if *lo < min { *hi += min - *lo; *lo = min; }
    };
    fit(&mut c.left, &mut c.right, m.left, m.right);
    fit(&mut c.top, &mut c.bottom, m.top, m.bottom);
    c
}

/// Starts recording `area` (virtual-screen pixels) into the folder `dir` (created). Returns once the first frame is
/// written, so a failure (no encoder, no access) is reported here and not later. The rect returned is what is really
/// recorded (one monitor, even size): the host draws its border around that.
pub fn start(area: RECT, flags: u32, dir: &str) -> std::result::Result<RECT, String> {
    launch(Target::Area(even_rect(area, &grab::monitors())), flags, dir)
}

/// Records one window on its own (Windows.Graphics.Capture): nothing covering it gets in, and it is followed when it
/// moves. The video keeps the window's starting size (even, at least 64 px); returns that rect.
pub fn start_window(hwnd: HWND, flags: u32, dir: &str) -> std::result::Result<RECT, String> {
    let b = wgc::frame_bounds(hwnd).ok_or("that window can't be recorded")?;
    let (w, h) = (((b.right - b.left) / 2 * 2).max(64), ((b.bottom - b.top) / 2 * 2).max(64));
    let rect = RECT { left: b.left, top: b.top, right: b.left + w, bottom: b.top + h };
    launch(Target::Window(hwnd, rect), flags, dir).or_else(|e| {
        // no window capture here (e.g. no GPU encoder on a VDI desktop): record the window's area instead
        crate::warn(format!("window recording unavailable ({e}); recording its area"));
        start(rect, flags, dir)
    })
}

#[derive(Clone, Copy)]
enum Target { Area(RECT), Window(HWND, RECT) }

impl Target {
    fn rect(&self) -> RECT { match *self { Target::Area(r) | Target::Window(_, r) => r } }
}

// HWND isn't Send; the recorder thread only uses it as a handle value
struct SendTarget(Target);
unsafe impl Send for SendTarget {}

fn launch(target: Target, flags: u32, dir: &str) -> std::result::Result<RECT, String> {
    let mut running = RUNNING.lock().map_err(|_| "recorder lock poisoned".to_string())?;
    if running.is_some() { return Err("already recording".into()); }
    let area = target.rect();
    let target = SendTarget(target);
    let ctl = Arc::new(Ctl { stop: AtomicBool::new(false), paused: AtomicBool::new(false), mic: AtomicBool::new(flags & FLAG_MIC != 0), frames: AtomicI64::new(0) });
    let (tx, rx) = mpsc::channel();
    let (c, d) = (ctl.clone(), dir.to_string());
    let thread = std::thread::Builder::new().name("pounce-recorder".into()).spawn(move || { let t = target; run(t.0, flags, d, c, tx) }).map_err(|e| e.to_string())?;
    match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(())) => { *running = Some(Running { ctl, thread, dir: dir.to_string() }); Ok(area) }
        Ok(Err(e)) => { let _ = thread.join(); Err(e) }
        Err(_) => { ctl.stop.store(true, SeqCst); let _ = thread.join(); Err("recorder did not start in time".into()) }
    }
}

pub fn pause(paused: bool) { if let Ok(r) = RUNNING.lock() && let Some(r) = r.as_ref() { r.ctl.paused.store(paused, SeqCst); } }

pub fn set_mic(on: bool) { if let Ok(r) = RUNNING.lock() && let Some(r) = r.as_ref() { r.ctl.mic.store(on, SeqCst); } }

/// Recorded time so far (pauses excluded); -1 when not recording; -2 when the recorder ended on its own (an error
/// mid-take): the host should call stop() to collect what was written.
pub fn elapsed_ms() -> i64 {
    RUNNING.lock().ok().and_then(|r| r.as_ref().map(|r| if r.thread.is_finished() { -2 } else { r.ctl.frames.load(SeqCst) * 1000 / FPS })).unwrap_or(-1)
}

/// Stops and finalizes the files. Blocks until they're complete.
pub fn stop() -> std::result::Result<Summary, String> {
    let r = RUNNING.lock().map_err(|_| "recorder lock poisoned".to_string())?.take().ok_or("not recording")?;
    r.ctl.stop.store(true, SeqCst);
    r.thread.join().map_err(|_| "recorder thread panicked".to_string())?
}

/// Stops and deletes the take.
pub fn discard() -> std::result::Result<(), String> {
    let dir = RUNNING.lock().ok().and_then(|r| r.as_ref().map(|r| r.dir.clone()));
    let _ = stop();
    if let Some(d) = dir { let _ = std::fs::remove_dir_all(d); }
    Ok(())
}

pub(crate) enum Frame { Gpu(ID3D11Texture2D), Cpu(Vec<u8>) }

/// Desktop Duplication of one upright monitor, on a device of its own (multithread-protected for the encoder).
struct Dd {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    output: IDXGIOutput1,
    dup: Option<IDXGIOutputDuplication>,
    desktop: RECT,
    area: RECT,
    lost_since: Option<Instant>,
    retry_at: Instant, // while lost, try a new duplication at most every 250 ms
}

impl Dd {
    fn open(area: RECT) -> Result<(Dd, Frame)> {
        let (cx, cy) = ((area.left + area.right) / 2, (area.top + area.bottom) / 2);
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        let mut ai = 0;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(ai) } {
            ai += 1;
            let mut oi = 0;
            while let Ok(o) = unsafe { adapter.EnumOutputs(oi) } {
                oi += 1;
                let d = unsafe { o.GetDesc()? };
                let r = d.DesktopCoordinates;
                if !(cx >= r.left && cx < r.right && cy >= r.top && cy < r.bottom) { continue; }
                if !matches!(d.Rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED) { return Err(E_NOTIMPL.into()); }
                let (mut device, mut ctx) = (None, None);
                unsafe {
                    D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION,
                        Some(&mut device), None, Some(&mut ctx))?;
                }
                let (device, ctx) = (device.ok_or(E_FAIL)?, ctx.ok_or(E_FAIL)?);
                let _ = unsafe { device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true) };
                let mut dd = Dd { device, ctx, output: o.cast()?, dup: None, desktop: r, area, lost_since: None, retry_at: Instant::now() };
                // a new session hands over the current desktop at once; nothing within half a second means this
                // display isn't really duplicable (or is asleep): GDI instead
                let until = Instant::now() + Duration::from_millis(500);
                while Instant::now() < until {
                    if let Some(f) = dd.poll()? { return Ok((dd, f)); }
                }
                return Err(DXGI_ERROR_WAIT_TIMEOUT.into());
            }
        }
        Err(E_FAIL.into())
    }

    /// A new frame when the desktop changed (cropped copy on the GPU), None when nothing did or the session is lost.
    fn poll(&mut self) -> Result<Option<Frame>> {
        if FORCE_LOST.swap(false, SeqCst) { self.dup = None; self.lost_since.get_or_insert_with(Instant::now); }
        if self.dup.is_none() {
            if Instant::now() < self.retry_at { return Ok(None); }
            self.retry_at = Instant::now() + Duration::from_millis(250);
            // the display may have come back changed: only trust it again if the area still fits, upright
            let d = unsafe { self.output.GetDesc() }.ok();
            let fits = !forced_lost() && d.is_some_and(|d| area_fits(self.area, d.DesktopCoordinates, d.Rotation));
            match fits.then(|| unsafe { self.output.DuplicateOutput(&self.device) }) {
                Some(Ok(dup)) => { self.dup = Some(dup); self.desktop = d.unwrap().DesktopCoordinates; }
                _ => { self.lost_since.get_or_insert_with(Instant::now); return Ok(None); }
            }
        }
        let dup = self.dup.clone().unwrap();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        match unsafe { dup.AcquireNextFrame(if self.lost_since.is_some() { 50 } else { 0 }, &mut info, &mut res) } {
            Ok(()) => {
                // pointer-only updates carry no desktop image (grab.rs should_copy)
                let out = if info.LastPresentTime != 0 { res.map(|r| self.crop(&r)).transpose()? } else { None };
                unsafe { let _ = dup.ReleaseFrame(); }
                if out.is_some() { self.lost_since = None; }
                Ok(out.map(Frame::Gpu))
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(None),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => { self.dup = None; self.lost_since.get_or_insert_with(Instant::now); Ok(None) }
            Err(e) => Err(e),
        }
    }

    fn crop(&self, res: &IDXGIResource) -> Result<ID3D11Texture2D> {
        let src: ID3D11Texture2D = res.cast()?;
        let (w, h) = ((self.area.right - self.area.left) as u32, (self.area.bottom - self.area.top) as u32);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, CPUAccessFlags: 0, MiscFlags: 0,
        };
        // ponytail: a new texture per changed frame (the encoder may still hold the last one); pool if it shows in the bench
        let mut tex = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut tex))? };
        let tex = tex.ok_or(E_FAIL)?;
        let (l, t) = ((self.area.left - self.desktop.left) as u32, (self.area.top - self.desktop.top) as u32);
        let b = D3D11_BOX { left: l, top: t, front: 0, right: l + w, bottom: t + h, back: 1 };
        unsafe { self.ctx.CopySubresourceRegion(&tex, 0, 0, 0, 0, &src, 0, Some(&b)) };
        Ok(tex)
    }
}

/// Below this on either side, stay off the hardware H.264 encoder: AMD's driver dies on a divide by zero (0xc0000094 in
/// amdxc64.dll) and takes the whole app with it.
// ponytail: measured on one GPU (RX 7700 XT, driver 31.0.22030.2: 96 px crashes, 128 px works). Software encoding is fine
// at these sizes on any GPU, so the limit can stay until a driver is known to fix this.
const HARDWARE_MIN_SIDE: u32 = 128;

pub(crate) struct Encoder { writer: IMFSinkWriter, video: u32, w: u32, h: u32, fps: i64, audio: Option<(u32, u32, u32)>, _mgr: Option<IMFDXGIDeviceManager> }

fn video_type(subtype: &windows::core::GUID, w: u32, h: u32, fps: i64) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1u64 << 32 | 1)?;
        Ok(t)
    }
}

impl Encoder {
    /// `audio`: (sample rate, channels) of 16-bit PCM to encode as a second, AAC stream.
    pub(crate) fn open(path: &str, w: u32, h: u32, fps: i64, device: Option<&ID3D11Device>, audio: Option<(u32, u32)>) -> Result<Encoder> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.ok_or(E_FAIL)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, (w.min(h) >= HARDWARE_MIN_SIDE) as u32)?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?; // whatever the file is called (exports write .part first)
            let mgr = match device {
                Some(d) => {
                    let (mut token, mut m) = (0u32, None);
                    MFCreateDXGIDeviceManager(&mut token, &mut m)?;
                    let m = m.ok_or(E_FAIL)?;
                    m.ResetDevice(d, token)?;
                    attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &m)?;
                    Some(m)
                }
                None => None,
            };
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &attrs)?;
            let out = video_type(&MFVideoFormat_H264, w, h, fps)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, ((w * h) as f64 * fps as f64 * 0.15) as u32)?;
            let video = writer.AddStream(&out)?;
            let inp = video_type(&MFVideoFormat_RGB32, w, h, fps)?;
            inp.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?; // top-down rows
            writer.SetInputMediaType(video, &inp, None)?;
            let audio = match audio {
                Some((rate, ch)) => {
                    let out = MFCreateMediaType()?;
                    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, ch)?;
                    out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 20_000)?; // 160 kbps
                    let s = writer.AddStream(&out)?;
                    writer.SetInputMediaType(s, &mic::pcm(rate, ch)?, None)?;
                    Some((s, rate, ch))
                }
                None => None,
            };
            Ok(Encoder { writer, video, w, h, fps, audio, _mgr: mgr })
        }
    }

    pub(crate) fn begin(&self) -> Result<()> { unsafe { self.writer.BeginWriting() } }

    pub(crate) fn finish(&self) -> Result<()> { unsafe { self.writer.Finalize() } }

    /// 16-bit PCM placed at sample frame `at` of the audio track (time from sample counts, so it can't drift from
    /// the frame count's clock by more than the device's own drift).
    pub(crate) fn write_audio(&self, pcm: &[u8], at: i64) -> Result<i64> {
        let Some((stream, rate, ch)) = self.audio else { return Ok(0) };
        let frames = (pcm.len() / (2 * ch as usize)) as i64;
        if frames == 0 { return Ok(0); }
        unsafe {
            let b = MFCreateMemoryBuffer(pcm.len() as u32)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), p, pcm.len());
            b.Unlock()?;
            b.SetCurrentLength(pcm.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(at * 10_000_000 / rate as i64)?;
            s.SetSampleDuration(frames * 10_000_000 / rate as i64)?;
            self.writer.WriteSample(stream, &s)?;
        }
        Ok(frames)
    }

    pub(crate) fn write(&self, f: &Frame, index: i64) -> Result<()> {
        unsafe {
            let buf = match f {
                Frame::Gpu(t) => {
                    let b = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, t, 0, false)?;
                    let len = b.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
                    b.SetCurrentLength(len)?;
                    b
                }
                Frame::Cpu(px) => {
                    let len = self.w * self.h * 4;
                    let b = MFCreateMemoryBuffer(len)?;
                    let mut p = std::ptr::null_mut();
                    b.Lock(&mut p, None, None)?;
                    std::ptr::copy_nonoverlapping(px.as_ptr(), p, (len as usize).min(px.len()));
                    b.Unlock()?;
                    b.SetCurrentLength(len)?;
                    b
                }
            };
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            s.SetSampleTime(index * 10_000_000 / self.fps)?;
            s.SetSampleDuration(10_000_000 / self.fps)?;
            self.writer.WriteSample(self.video, &s)
        }
    }
}

fn run(target: Target, flags: u32, dir: String, ctl: Arc<Ctl>, ready: mpsc::Sender<std::result::Result<(), String>>) -> std::result::Result<Summary, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); // physical pixels, like the host
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) { let _ = ready.send(Err(format!("Media Foundation: {e}"))); return Err(e.to_string()); }
    }
    let mut ready = Some(ready);
    let r = record(target, flags, &dir, &ctl, &mut ready);
    if let (Some(tx), Err(e)) = (ready.take(), &r) { let _ = tx.send(Err(e.to_string())); }
    unsafe { let _ = MFShutdown(); CoUninitialize(); }
    r.map_err(|e| e.to_string())
}

/// Where frames come from.
enum Source { Dd(Dd), Gdi, Window(WindowSource, HWND) }

/// A device for the video path on the default adapter (window recordings), multithread-protected for the encoder.
fn video_device() -> Result<ID3D11Device> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(None, windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
    }
    let device = device.ok_or(E_FAIL)?;
    let _ = unsafe { device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true) };
    Ok(device)
}

fn record(target: Target, flags: u32, dir: &str, ctl: &Ctl, ready: &mut Option<mpsc::Sender<std::result::Result<(), String>>>) -> Result<Summary> {
    std::fs::create_dir_all(dir).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?;
    let area = target.rect();
    let (w, h) = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
    let mp4 = format!("{dir}\\screen.mp4");
    // the mic opens first: its format decides the audio stream (no mic: a silent-free video, take.json says so)
    let mic = if flags & FLAG_MIC != 0 { Mic::open().ok() } else { None };
    let fmt = mic.as_ref().map(|m| (m.rate, m.channels));
    let (mut source, mut last, enc) = match target {
        Target::Window(hwnd, _) => {
            if FORCE_WINDOW_FAIL.load(SeqCst) { return Err(windows::core::Error::new(E_FAIL, "forced: no window capture")); }
            let device = video_device()?;
            let mut ws = WindowSource::open(hwnd, &device, (w, h))?;
            // the encoder first: opening it resets the device manager, and a frame drawn before that comes out black
            let enc = Encoder::open(&mp4, w, h, FPS, Some(&device), fmt)?;
            // the first frame arrives shortly after capture starts; a minimised window may send none: black until it does
            let until = Instant::now() + Duration::from_secs(1);
            let mut first = None;
            while first.is_none() && Instant::now() < until {
                first = ws.poll()?;
                if first.is_none() { std::thread::sleep(Duration::from_millis(10)); }
            }
            let first = first.map(Frame::Gpu).unwrap_or_else(|| Frame::Cpu(vec![0; (w * h * 4) as usize]));
            (Source::Window(ws, hwnd), first, enc)
        }
        // GPU path when the monitor is upright and duplicable; GDI otherwise
        Target::Area(_) => match Dd::open(area) {
            Ok((dd, first)) => match Encoder::open(&mp4, w, h, FPS, Some(&dd.device), fmt) {
                Ok(enc) => (Source::Dd(dd), first, enc),
                Err(_) => (Source::Gdi, Frame::Cpu(grab::gdi_grab(area)?.px), Encoder::open(&mp4, w, h, FPS, None, fmt)?),
            },
            Err(_) => (Source::Gdi, Frame::Cpu(grab::gdi_grab(area)?.px), Encoder::open(&mp4, w, h, FPS, None, fmt)?),
        },
    };
    // where the recorded rect is right now (a recorded window can move)
    let origin = |s: &Source| match s { Source::Window(_, win) => wgc::frame_bounds(*win).map_or(area, |b| letterbox(b, (w, h))), _ => area };
    let mut audio_at = 0i64; // sample frames written to the audio track
    enc.begin()?;
    let mut tracker = Tracker::start();
    let timer = unsafe { CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)? };
    let t0 = Instant::now();
    let (mut paused_total, mut pause_at) = (Duration::ZERO, None::<Instant>);
    let (mut written, mut dropped) = (0i64, 0u32);
    let tick = Duration::from_nanos(1_000_000_000 / FPS as u64);
    let mut out = Ok(());
    if let Some(m) = &mic { let _ = m.drain(); } // sound from before the first frame is not part of the take
    enc.write(&last, 0)?;
    written += 1;
    tracker.tick(0, origin(&source));
    ctl.frames.store(written, SeqCst);
    if let Some(tx) = ready.take() { let _ = tx.send(Ok(())); }

    loop {
        // sleep until the next frame is due; paused (or the display away) there is nothing due, so check back calmly
        let active = |now: Instant, pt: Duration, pa: Option<Instant>| now - t0 - pt - pa.map_or(Duration::ZERO, |p| now - p);
        let due = tick * written as u32;
        let wait = if pause_at.is_some() { Duration::from_millis(50) }
            else { due.saturating_sub(active(Instant::now(), paused_total, pause_at)).max(Duration::from_millis(1)) };
        let rel = -((wait.as_nanos() / 100) as i64);
        unsafe {
            let _ = SetWaitableTimer(timer, &rel, 0, None, None, false);
            let _ = MsgWaitForMultipleObjectsEx(Some(&[timer]), 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() { let _ = TranslateMessage(&msg); DispatchMessageW(&msg); }
        }
        let now = Instant::now();
        tracker.take_clicks(|t| {
            if pause_at.is_some_and(|p| t >= p) || t < t0 { return None; }
            Some((t - t0).saturating_sub(paused_total).as_millis() as i64)
        }, origin(&source));
        // sound: dropped while paused, silence while muted, so it lines up with the frames. Each chunk belongs where
        // the recording clock says it was captured (arrival minus its own length): a mic that starts late (a
        // Bluetooth headset can take ~0.5 s) or drops out leaves a gap instead of pulling the sound ahead of the picture.
        if let Some(m) = &mic {
            for (t, mut pcm) in m.drain() {
                if pause_at.is_some_and(|p| t >= p) { continue; }
                if !ctl.mic.load(SeqCst) { pcm.iter_mut().for_each(|b| *b = 0); }
                let (rate, len) = (m.rate as i64, (pcm.len() / (2 * m.channels as usize)) as i64);
                let heard = t.saturating_duration_since(t0).saturating_sub(paused_total);
                let at = (heard.as_micros() as i64 * rate / 1_000_000 - len).max(0);
                if at > audio_at + rate / 10 { audio_at = at; } // more than 100 ms behind the clock: skip ahead
                match enc.write_audio(&pcm, audio_at) { Ok(n) => audio_at += n, Err(e) => { out = Err(e); break; } }
            }
        }
        if out.is_err() || ctl.stop.load(SeqCst) { break; }
        let user_paused = ctl.paused.load(SeqCst);
        if !user_paused {
            match &mut source {
                Source::Dd(d) => match d.poll() {
                    Ok(Some(f)) => last = f,
                    Ok(None) => {}
                    Err(e) => { out = Err(e); break; }
                },
                // the window was closed: the take ends here, with what was recorded
                Source::Window(ws, _) => match ws.poll() {
                    Ok(Some(t)) => last = Frame::Gpu(t),
                    Ok(None) => {}
                    Err(e) => { out = Err(e); break; }
                },
                // ponytail: GDI reads a 1080x1920 portrait monitor at ~26 fresh fps (bench --record); duplication +
                // CPU rotation (as grab.rs does for screenshots) would be faster if that matters
                Source::Gdi => if let Ok(s) = grab::gdi_grab(area) { last = Frame::Cpu(s.px); },
            }
        }
        // display away (lock screen, UAC prompt, mode change): record nothing until it's back, like a pause, instead
        // of filling the video with the last frame or ending the take
        let away = matches!(&source, Source::Dd(d) if d.lost_since.is_some());
        match (user_paused || away, pause_at) {
            (true, None) => pause_at = Some(now),
            (false, Some(p)) => { paused_total += now - p; pause_at = None; }
            _ => {}
        }
        if pause_at.is_some() { continue; }
        let t = active(now, paused_total, None);
        let target = (t.as_nanos() / tick.as_nanos()) as i64 + 1; // frame k shows time k/FPS
        if target - written > 1 { dropped += 1; }
        while written < target {
            let w = if FORCE_ERROR.swap(false, SeqCst) { Err(E_FAIL.into()) } else { enc.write(&last, written) };
            if let Err(e) = w { out = Err(e); break; }
            written += 1;
        }
        if out.is_err() { break; }
        tracker.tick(t.as_millis() as i64, origin(&source));
        ctl.frames.store(written, SeqCst);
    }
    unsafe { let _ = CloseHandle(timer); }
    tracker.stop_hook(); // stop the mouse hook before the (possibly long) finalize
    let finalized = enc.finish();
    // an error mid-take (disk full, GPU removed) still keeps what was written, as long as the file closed properly
    if let Err(e) = &out { crate::warn(format!("recording ended early after {written} frames: {e}")); }
    if out.is_err() && (finalized.is_err() || written == 0) { out?; }
    finalized?;

    let duration_ms = written * 1000 / FPS;
    let io = |e: std::io::Error| windows::core::Error::new(E_FAIL, e.to_string());
    std::fs::create_dir_all(format!("{dir}\\cursors")).map_err(io)?;
    for (i, s) in tracker.shapes.iter().enumerate() {
        let _ = crate::preview::save_png(&format!("{dir}\\cursors\\{i}.png"), &s.px, s.w, s.h, s.w * 4);
    }
    std::fs::write(format!("{dir}\\cursor.json"), tracker.json()).map_err(io)?;
    let window = matches!(source, Source::Window(..));
    let take = format!("{{\"x\":{},\"y\":{},\"width\":{w},\"height\":{h},\"fps\":{FPS},\"durationMs\":{duration_ms},\"frames\":{written},\"mic\":{},\"window\":{window}}}\n", area.left, area.top, mic.is_some());
    std::fs::write(format!("{dir}\\take.json"), take).map_err(io)?;
    Ok(Summary { frames: written as u32, dropped, duration_ms, gpu: !matches!(source, Source::Gdi) })
}

/// Length of an MP4's audio track in ms (end of its last sample), None when it has none.
pub fn probe_audio_ms(path: &str) -> Result<Option<i64>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let r = (|| {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
            let stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
            if reader.GetCurrentMediaType(stream).is_err() { return Ok(None); }
            let mut end = 0i64;
            loop {
                let (mut flags, mut ts, mut sample) = (0u32, 0i64, None);
                reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
                if let Some(s) = sample { end = end.max(ts + s.GetSampleDuration().unwrap_or(0)); }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 { break; }
            }
            Ok(Some(end / 10_000))
        })();
        let _ = MFShutdown();
        r
    }
}

/// Width, height and duration (ms) of an MP4, read back through Media Foundation (tests, bench, export checks).
pub fn probe_mp4(path: &str) -> Result<(i64, i64, i64)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let r = (|| {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
            let t = reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)?;
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let pv = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
            let dur = u64::try_from(&pv)?;
            Ok(((size >> 32) as i64, (size & 0xffff_ffff) as i64, (dur / 10_000) as i64))
        })();
        let _ = MFShutdown();
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::Foundation::RECT;

    use super::TEST_SERIAL as SERIAL;

    fn temp_take(name: &str) -> String {
        let d = std::env::temp_dir().join(format!("pounce-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.to_string_lossy().into_owned()
    }

    fn primary_area(w: i32, h: i32) -> RECT {
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        RECT { left: m.left + 100, top: m.top + 100, right: m.left + 100 + w, bottom: m.top + 100 + h }
    }

    fn num(json: &str, key: &str) -> i64 {
        let at = json.find(&format!("\"{key}\":")).unwrap_or_else(|| panic!("{key} missing in {json}")) + key.len() + 3;
        json[at..].chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect::<String>().parse().unwrap()
    }

    #[test]
    fn even_rect_rounds_and_clips() {
        let mons = [RECT { left: 0, top: 0, right: 1920, bottom: 1080 }];
        let r = even_rect(RECT { left: 11, top: 11, right: 101, bottom: 51 }, &mons);
        assert_eq!((r.left, r.top, r.right - r.left, r.bottom - r.top), (11, 11, 90, 64));
        // clipped to the monitor the centre is on, then even
        let r = even_rect(RECT { left: 1800, top: -20, right: 2005, bottom: 300 }, &mons);
        assert_eq!((r.left, r.top, r.right, r.bottom), (1800, 0, 1920, 300));
        // too small near the right edge grows left
        let r = even_rect(RECT { left: 1900, top: 500, right: 1910, bottom: 520 }, &mons);
        assert_eq!((r.right - r.left, r.bottom - r.top, r.right <= 1920), (64, 64, true));
    }

    // ---------- window-only recording ----------

    /// A solid-colour topmost popup on a thread of its own (so tests can move, resize and close it).
    struct TestWindow { hwnd: isize, thread: Option<std::thread::JoinHandle<()>> }

    impl TestWindow {
        fn new(rgb: u32, x: i32, y: i32, w: i32, h: i32) -> TestWindow { TestWindow::owned(rgb, x, y, w, h, 0) }

        /// One owned by `owner` (a menu or dropdown of that window, as apps make them).
        fn owned(rgb: u32, x: i32, y: i32, w: i32, h: i32, owner: isize) -> TestWindow {
            use windows::Win32::Graphics::Gdi::CreateSolidBrush;
            use windows::Win32::System::LibraryLoader::GetModuleHandleW;
            use windows::Win32::UI::WindowsAndMessaging::*;
            unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                if m == WM_DESTROY { unsafe { PostQuitMessage(0) }; return LRESULT(0); }
                unsafe { DefWindowProcW(h, m, wp, lp) }
            }
            let (tx, rx) = mpsc::channel();
            let thread = std::thread::spawn(move || unsafe {
                let name = HSTRING::from(format!("PounceTestWindow{rgb:06x}"));
                let bgr = (rgb & 0xff) << 16 | (rgb & 0xff00) | (rgb >> 16 & 0xff);
                let wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(proc),
                    hInstance: GetModuleHandleW(None).unwrap().into(), lpszClassName: PCWSTR(name.as_ptr()),
                    hbrBackground: CreateSolidBrush(COLORREF(bgr)), ..Default::default() };
                RegisterClassExW(&wc);
                let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, PCWSTR(name.as_ptr()), PCWSTR(name.as_ptr()),
                    WS_POPUP | WS_VISIBLE, x, y, w, h, (owner != 0).then_some(HWND(owner as _)), None, None, None).unwrap();
                let _ = tx.send(hwnd.0 as isize);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 { let _ = TranslateMessage(&msg); DispatchMessageW(&msg); }
            });
            let hwnd = rx.recv().unwrap();
            std::thread::sleep(Duration::from_millis(150)); // painted and composed
            TestWindow { hwnd, thread: Some(thread) }
        }
        fn hwnd(&self) -> HWND { HWND(self.hwnd as _) }
        fn place(&self, x: i32, y: i32, w: i32, h: i32) {
            use windows::Win32::UI::WindowsAndMessaging::*;
            unsafe { let _ = SetWindowPos(self.hwnd(), Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE); }
        }
        fn close(&mut self) {
            use windows::Win32::UI::WindowsAndMessaging::*;
            unsafe { let _ = PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0)); }
            if let Some(t) = self.thread.take() { let _ = t.join(); }
        }
    }

    impl Drop for TestWindow { fn drop(&mut self) { self.close(); } }

    /// BGRA of the centre pixel of frame `n` (or the last one) of an MP4.
    fn centre_of_frame(path: &str, n: usize) -> [u8; 4] {
        let (w, h, _) = probe_mp4(path).unwrap();
        crate::export::with_mf(|| {
            let v = crate::export::Stream::video(path)?;
            let mut last = None;
            for _ in 0..=n { match v.next(w as u32, h as u32)? { Some(f) => last = Some(f.1), None => break } }
            let px = last.unwrap();
            let i = ((h as usize / 2) * w as usize + w as usize / 2) * 4;
            Ok([px[i], px[i + 1], px[i + 2], px[i + 3]])
        }).unwrap()
    }

    fn is_green(p: [u8; 4]) -> bool { p[0] < 60 && p[1] > 190 && p[2] < 60 }

    fn is_red(p: [u8; 4]) -> bool { p[0] < 60 && p[1] < 60 && p[2] > 190 }

    #[test]
    fn window_capture_includes_its_own_popups() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        // a dropdown of the green window over its centre (like Chrome's profile menu): it belongs in the capture
        let _menu = TestWindow::owned(0xff0000, m.left + 300, m.top + 300, 200, 100, green.hwnd);
        let (r, px) = wgc::snapshot(green.hwnd()).expect("snapshot");
        let w = (r.right - r.left) as usize;
        let at = |x: usize, y: usize| { let i = (y * w + x) * 4; [px[i], px[i + 1], px[i + 2], px[i + 3]] };
        let h = (r.bottom - r.top) as usize;
        assert!(is_red(at(w / 2, h / 2)), "the window's dropdown is missing: centre {:?}", at(w / 2, h / 2));
        assert!(is_green(at(2, 2)), "the window itself: {:?}", at(2, 2));
    }

    #[test]
    fn window_screenshot_is_the_window_alone() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let _red = TestWindow::new(0xff0000, m.left + 300, m.top + 300, 200, 100); // over the green window's centre
        let b = wgc::frame_bounds(green.hwnd()).unwrap();
        let (r, px) = wgc::snapshot(green.hwnd()).expect("snapshot");
        let (w, h) = ((r.right - r.left) as usize, (r.bottom - r.top) as usize);
        assert_eq!((r.left, r.top, r.right, r.bottom), (b.left, b.top, b.right, b.bottom));
        assert_eq!(px.len(), w * h * 4);
        let at = |x: usize, y: usize| { let i = (y * w + x) * 4; [px[i], px[i + 1], px[i + 2], px[i + 3]] };
        for (x, y) in [(2, 2), (w / 2, h / 2), (w - 3, h - 3)] {
            assert!(is_green(at(x, y)) && at(x, y)[3] == 255, "not the window alone (opaque) at ({x}, {y}): {:?}", at(x, y));
        }
    }

    #[test]
    fn window_screenshot_is_the_window_as_it_showed_when_the_snip_started() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let red = TestWindow::new(0xff0000, m.left + 450, m.top + 250, 300, 100); // covers the green window's right side
        let open = wgc::shown(None);
        let rb = wgc::frame_bounds(red.hwnd()).unwrap();
        // the screen when the snip started: the window blue (hovered; the click ends that), the red window over it
        // with its shadow (grey) on the green window
        let shadow = RECT { left: rb.left - 12, top: rb.top - 12, right: rb.right + 12, bottom: rb.bottom + 12 };
        let frozen = screen(m, &[(shadow, GREY), (rb, RED)]);
        let at = shot_of(green.hwnd(), &open, &frozen);
        let b = wgc::frame_bounds(green.hwnd()).unwrap();
        assert_eq!(at(b.left + 20, b.top + 20), BLUE, "the visible part as it showed (hovered)");
        let hidden = at((rb.left + b.right) / 2, (rb.top + rb.bottom) / 2);
        assert!(is_green(hidden), "the covered part is the window itself, not the window on top: {hidden:?}");
        let near = at(rb.left - 6, (rb.top + rb.bottom) / 2);
        assert!(is_green(near), "the covering window's shadow stays out: {near:?}");
    }

    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const RED: [u8; 4] = [0, 0, 255, 255];
    const GREY: [u8; 4] = [60, 60, 60, 255];

    /// A made-up frozen screen of monitor `m`: blue (the window "hovered"), with `paints` on it in order.
    fn screen(m: RECT, paints: &[(RECT, [u8; 4])]) -> crate::grab::Shot {
        let (w, h) = ((m.right - m.left) as usize, (m.bottom - m.top) as usize);
        let mut px = BLUE.repeat(w * h);
        for (r, c) in paints {
            for y in r.top.max(m.top)..r.bottom.min(m.bottom) {
                for x in r.left.max(m.left)..r.right.min(m.right) { let i = ((y - m.top) as usize * w + (x - m.left) as usize) * 4; px[i..i + 4].copy_from_slice(c); }
            }
        }
        crate::grab::Shot { rect: m, stride: w * 4, px, gpu: false }
    }

    /// The window screenshot of `main` against a frozen screen, as a pixel lookup in screen coordinates.
    fn shot_of(main: HWND, open: &[wgc::Shown], frozen: &crate::grab::Shot) -> impl Fn(i32, i32) -> [u8; 4] {
        let (b, live) = wgc::snapshot(main).expect("snapshot");
        let out = wgc::as_shown(main, b, live, open, std::slice::from_ref(frozen));
        let bw = (b.right - b.left) as usize;
        move |x, y| { let i = ((y - b.top) as usize * bw + (x - b.left) as usize) * 4; [out[i], out[i + 1], out[i + 2], out[i + 3]] }
    }

    #[test]
    fn window_screenshot_keeps_out_what_covered_its_menu() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let menu = TestWindow::owned(0x0000ff, m.left + 260, m.top + 260, 150, 120, green.hwnd);
        let red = TestWindow::new(0xff0000, m.left + 330, m.top + 300, 300, 60); // another app, over the menu
        let open = wgc::shown(None);
        let (mb, rb) = (wgc::frame_bounds(menu.hwnd()).unwrap(), wgc::frame_bounds(red.hwnd()).unwrap());
        let frozen = screen(m, &[(mb, [0, 255, 255, 255]), (rb, RED)]);
        let at = shot_of(green.hwnd(), &open, &frozen);
        let p = at((rb.left + mb.right) / 2, (rb.top + rb.bottom) / 2); // the menu, under the red window
        assert!(p[2] < 60, "the window on top of the menu got in: {p:?}");
    }

    #[test]
    fn window_screenshot_ignores_click_through_overlays() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let veil = TestWindow::new(0x808080, m.left + 100, m.top + 100, 700, 500); // an invisible, click-through overlay
        unsafe {
            let ex = GetWindowLongW(veil.hwnd(), GWL_EXSTYLE);
            SetWindowLongW(veil.hwnd(), GWL_EXSTYLE, ex | (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) as i32);
        }
        let open = wgc::shown(None);
        let frozen = screen(m, &[]);
        let at = shot_of(green.hwnd(), &open, &frozen);
        let b = wgc::frame_bounds(green.hwnd()).unwrap();
        assert_eq!(at((b.left + b.right) / 2, (b.top + b.bottom) / 2), BLUE, "the overlay made it fall back to live");
    }

    #[test]
    fn window_screenshot_keeps_a_menu_that_closed_on_the_click() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let mut menu = TestWindow::owned(0x0000ff, m.left + 260, m.top + 260, 100, 80, green.hwnd);
        // the snip starts: the windows and the screen as they are (the menu open)
        let open = wgc::shown(None);
        let screen = crate::grab::gdi_grab(m).unwrap();
        let mb = wgc::frame_bounds(menu.hwnd()).unwrap();
        menu.close(); // the click closes it
        std::thread::sleep(Duration::from_millis(150));
        let (b, live) = wgc::snapshot(green.hwnd()).expect("snapshot");
        let px = wgc::as_shown(green.hwnd(), b, live, &open, std::slice::from_ref(&screen));
        let w = (b.right - b.left) as usize;
        let at = |x: i32, y: i32| { let i = ((y - b.top) as usize * w + (x - b.left) as usize) * 4; [px[i], px[i + 1], px[i + 2], px[i + 3]] };
        let c = at((mb.left + mb.right) / 2, (mb.top + mb.bottom) / 2);
        assert!(c[0] > 200 && c[1] < 60 && c[2] < 60, "the menu as it was when the snip started: {c:?}");
        assert!(is_green(at(b.left + 5, b.bottom - 5)), "the rest is the window: {:?}", at(b.left + 5, b.bottom - 5));
    }

    #[test]
    fn window_screenshot_corners_show_what_was_behind() {
        use windows::Win32::Graphics::Dwm::*;
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let _red = TestWindow::new(0xff0000, m.left + 150, m.top + 150, 500, 400);
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        unsafe { DwmSetWindowAttribute(green.hwnd(), DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND as *const _ as _, 4).unwrap() };
        std::thread::sleep(Duration::from_millis(200));
        let (r, mut px) = wgc::snapshot(green.hwnd()).expect("snapshot");
        let (screen, _) = crate::grab::compose(&[crate::grab::gdi_grab(r).unwrap()], r);
        crate::grab::under(&mut px, &screen);
        let w = (r.right - r.left) as usize;
        let at = |x: usize, y: usize| { let i = (y * w + x) * 4; [px[i], px[i + 1], px[i + 2], px[i + 3]] };
        assert!(at(0, 0)[2] > 200 && at(0, 0)[1] < 60, "the rounded corner shows the red window behind: {:?}", at(0, 0));
        assert!(is_green(at(w / 2, 150)), "the window itself stays green (opaque): {:?}", at(w / 2, 150));
    }

    #[test]
    fn window_recording_ignores_windows_on_top() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let _red = TestWindow::new(0xff0000, m.left + 300, m.top + 300, 200, 100); // over the green window's centre
        let dir = temp_take("window");
        let b = wgc::frame_bounds(green.hwnd()).unwrap(); // physical pixels (the monitor may be scaled)
        let r = start_window(green.hwnd(), 0, &dir).expect("start");
        assert_eq!((r.right - r.left, r.bottom - r.top), ((b.right - b.left) / 2 * 2, (b.bottom - b.top) / 2 * 2));
        std::thread::sleep(Duration::from_millis(1000));
        stop().expect("stop");
        let p = centre_of_frame(&format!("{dir}/screen.mp4"), 15);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(is_green(p), "the window on top got into the recording: centre {p:?}");
    }

    #[test]
    fn window_follows_move_and_resize() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let dir = temp_take("follow");
        let r = start_window(green.hwnd(), 0, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(400));
        green.place(m.left + 400, m.top + 300, 400, 300);
        std::thread::sleep(Duration::from_millis(400));
        green.place(m.left + 400, m.top + 300, 600, 200);
        std::thread::sleep(Duration::from_millis(400));
        stop().expect("stop");
        let path = format!("{dir}/screen.mp4");
        let (w, h, _) = probe_mp4(&path).unwrap();
        let take = std::fs::read_to_string(format!("{dir}/take.json")).unwrap();
        let p = centre_of_frame(&path, 1000);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((w, h), ((r.right - r.left) as i64, (r.bottom - r.top) as i64), "video size stays as started");
        assert!(take.contains("\"window\":true"));
        assert!(is_green(p), "after moving and resizing: centre {p:?}");
    }

    #[test]
    fn window_closed_ends_take() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let mut green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let dir = temp_take("closed");
        start_window(green.hwnd(), 0, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(500));
        green.close();
        let until = Instant::now() + Duration::from_secs(2);
        while elapsed_ms() != -2 && Instant::now() < until { std::thread::sleep(Duration::from_millis(20)); }
        let ended = elapsed_ms() == -2;
        let s = stop();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ended, "closing the window ends the take on its own");
        assert!(s.expect("what was recorded is kept").frames >= 10);
    }

    #[test]
    fn cursor_origin_matches_the_letterbox() {
        // a 400x300 take of a window that became 600x200 at (400, 300): its picture is letterboxed to 400x133 at
        // y = 83..217, so a cursor on the window's top edge must land at y = 83, not 0
        let o = letterbox(RECT { left: 400, top: 300, right: 1000, bottom: 500 }, (400, 300));
        assert_eq!((o.left, o.top, o.right, o.bottom), (400, 175, 1000, 625));
        let cy = (300 - o.top) as f64 / (o.bottom - o.top) as f64 * 300.0;
        assert!((cy - 83.3).abs() < 1.0, "top edge at {cy}");
        // unchanged shape: the origin is the window itself
        assert_eq!(letterbox(RECT { left: 0, top: 0, right: 400, bottom: 300 }, (400, 300)), RECT { left: 0, top: 0, right: 400, bottom: 300 });
    }

    #[test]
    fn window_recording_falls_back_to_the_area() {
        // no GPU encoder (VDI, RDP): the window can't be captured on its own, so its area is recorded instead
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let green = TestWindow::new(0x00ff00, m.left + 200, m.top + 200, 400, 300);
        let dir = temp_take("fallback");
        FORCE_WINDOW_FAIL.store(true, SeqCst);
        let r = start_window(green.hwnd(), 0, &dir);
        FORCE_WINDOW_FAIL.store(false, SeqCst);
        let ok = r.is_ok();
        let _ = stop();
        let take = std::fs::read_to_string(format!("{dir}/take.json")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ok, "window recording should fall back, got {r:?}");
        assert!(take.contains("\"window\":false"));
    }

    #[test]
    fn start_returns_recorded_rect() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("rect");
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        let r = start(RECT { left: m.left + 11, top: m.top + 11, right: m.left + 101, bottom: m.top + 51 }, 0, &dir).expect("start");
        let _ = stop();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((r.right - r.left, r.bottom - r.top), (90, 64), "the host draws its border around what is really recorded");
    }

    #[test]
    fn record_two_seconds() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("two");
        start(primary_area(320, 240), 0, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(2000));
        let s = stop().expect("stop");
        assert!((55..=65).contains(&s.frames), "frames {}", s.frames);
        let take = std::fs::read_to_string(format!("{dir}/take.json")).unwrap();
        let dur = num(&take, "durationMs");
        assert!((1900..=2100).contains(&dur), "durationMs {dur}");
        assert_eq!((num(&take, "width"), num(&take, "height")), (320, 240));
        let (w, h, ms) = probe_mp4(&format!("{dir}/screen.mp4")).expect("mp4 opens");
        assert_eq!((w, h), (320, 240));
        assert!((ms - dur).abs() <= 100, "mp4 {ms} ms vs take {dur} ms");
        let cursor = std::fs::read_to_string(format!("{dir}/cursor.json")).unwrap();
        assert!(cursor.matches("\"timeMs\"").count() >= 55);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_stop_immediately_writes_one_frame() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("quick");
        start(primary_area(200, 120), 0, &dir).expect("start");
        let s = stop().expect("stop");
        assert!(s.frames >= 1);
        assert!(probe_mp4(&format!("{dir}/screen.mp4")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recorder_survives_access_lost() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("lost");
        start(primary_area(320, 240), 0, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(600));
        force_access_lost();
        std::thread::sleep(Duration::from_millis(900));
        let s = stop().expect("stop");
        let take = std::fs::read_to_string(format!("{dir}/take.json")).unwrap();
        let dur = num(&take, "durationMs");
        assert!((s.frames as i64 - dur * 30 / 1000).abs() <= 5, "frames {} for {dur} ms", s.frames);
        assert!(probe_mp4(&format!("{dir}/screen.mp4")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_with_mic_has_audio_stream() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("mic");
        start(primary_area(160, 120), FLAG_MIC, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(2000));
        let _ = stop().expect("stop");
        let take = std::fs::read_to_string(format!("{dir}/take.json")).unwrap();
        if take.contains("\"mic\":false") { println!("skipped: no mic"); return; }
        let dur = num(&take, "durationMs");
        let audio = probe_audio_ms(&format!("{dir}/screen.mp4")).expect("read").expect("audio stream");
        println!("audio {audio} ms vs video {dur} ms");
        assert!((audio - dur).abs() <= 150, "audio {audio} ms vs video {dur} ms");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn error_mid_take_keeps_what_was_recorded() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("error");
        start(primary_area(160, 120), 0, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(600));
        force_write_error();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(elapsed_ms(), -2, "the host must be able to see the recorder ended on its own");
        let s = stop().expect("a take that failed mid-way still returns what it wrote");
        assert!(s.frames >= 10, "frames {}", s.frames);
        assert!(std::path::Path::new(&format!("{dir}/take.json")).exists());
        assert!(probe_mp4(&format!("{dir}/screen.mp4")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_lost_pauses_instead_of_stopping() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("away");
        start(primary_area(160, 120), 0, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(600));
        force_access_lost_for(Duration::from_millis(2600)); // longer than the old 2 s give-up
        std::thread::sleep(Duration::from_millis(2900));
        std::thread::sleep(Duration::from_millis(600));
        assert!(elapsed_ms() > 0, "still recording after the display came back");
        let _ = stop().expect("stop");
        let take = std::fs::read_to_string(format!("{dir}/take.json")).unwrap();
        let dur = num(&take, "durationMs");
        assert!((900..=1600).contains(&dur), "lost time must not be recorded: durationMs {dur}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn area_must_still_fit_after_a_mode_change() {
        let up = DXGI_MODE_ROTATION_IDENTITY;
        let area = RECT { left: 100, top: 100, right: 420, bottom: 340 };
        assert!(area_fits(area, RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, up));
        assert!(!area_fits(area, RECT { left: 0, top: 0, right: 400, bottom: 300 }, up), "resolution shrank under the area");
        assert!(!area_fits(area, RECT { left: 1920, top: 0, right: 3840, bottom: 1080 }, up), "monitor moved");
        assert!(!area_fits(area, RECT { left: 0, top: 0, right: 1080, bottom: 1920 }, DXGI_MODE_ROTATION_ROTATE90), "rotated");
    }

    #[test]
    fn pause_excludes_time() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_take("pause");
        start(primary_area(160, 120), 0, &dir).expect("start");
        std::thread::sleep(Duration::from_millis(1000));
        pause(true);
        std::thread::sleep(Duration::from_millis(1000));
        pause(false);
        std::thread::sleep(Duration::from_millis(1000));
        let _ = stop().expect("stop");
        let take = std::fs::read_to_string(format!("{dir}/take.json")).unwrap();
        let dur = num(&take, "durationMs");
        assert!((1850..=2150).contains(&dur), "durationMs {dur}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
