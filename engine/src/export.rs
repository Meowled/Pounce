//! Export a take as MP4 or GIF: decode screen.mp4 (Media Foundation source reader, RGB32), draw each frame through
//! the compositor (compose.rs: zoom, frame, ripples, the cursor from cursor.json), then
//! encode (SinkWriter H.264 + the mic track re-encoded, or WIC GIF with a palette per frame). Output is written to
//! "<out>.part" and renamed when complete, so a failed export never leaves a half file under the real name.

use windows::Win32::Foundation::{E_FAIL, GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{HSTRING, Interface, Result};

use crate::compose::{Canvas, Look, Project, Zoom, compose};
use crate::record::{Encoder, FPS, Frame};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format { Mp4 = 1, Gif = 2 }

pub struct CursorPoint { pub t_ms: i64, pub cx: f32, pub cy: f32, pub visible: bool }
pub struct CursorImage { pub w: u32, pub h: u32, pub hot_x: i32, pub hot_y: i32, pub px: Vec<u8> }

/// What export needs from a take folder.
pub struct Take {
    pub width: u32,
    pub height: u32,
    pub duration_ms: i64,
    pub samples: Vec<CursorPoint>, // time order
    pub shape_at: Vec<usize>,      // shape id of each sample
    pub shapes: Vec<Option<CursorImage>>,
    pub clicks: Vec<(i64, f32, f32)>, // time and position of every click (for ripples)
}

fn bad(msg: impl Into<String>) -> windows::core::Error { windows::core::Error::new(E_FAIL, msg.into()) }

/// The value after `"key":` in our own one-object-per-line JSON (written by record.rs / cursor.rs).
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let at = line.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = &line[at..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..end].trim().trim_matches('"'))
}

impl Take {
    pub fn load(dir: &str) -> Result<Take> {
        let read = |name: &str| std::fs::read_to_string(format!("{dir}\\{name}")).map_err(|e| bad(format!("{name}: {e}")));
        let take = read("take.json")?;
        let n = |k: &str| field(&take, k).and_then(|v| v.parse::<i64>().ok()).ok_or_else(|| bad(format!("take.json: no {k}")));
        let (width, height, duration_ms) = (n("width")? as u32, n("height")? as u32, n("durationMs")?);
        let (mut samples, mut shape_at, mut shapes, mut clicks) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let cursor = read("cursor.json").unwrap_or_default();
        for line in cursor.lines() {
            if line.starts_with("{\"timeMs\"") {
                let f = |k| field(line, k).unwrap_or("0");
                samples.push(CursorPoint { t_ms: f("timeMs").parse().unwrap_or(0), cx: f("cx").parse().unwrap_or(0.0),
                    cy: f("cy").parse().unwrap_or(0.0), visible: f("visible") == "true" });
                shape_at.push(f("shape").parse().unwrap_or(0));
                if matches!(f("interactionType"), "click" | "double-click" | "right-click" | "middle-click") {
                    clicks.push((f("timeMs").parse().unwrap_or(0), f("cx").parse().unwrap_or(0.0), f("cy").parse().unwrap_or(0.0)));
                }
            } else if line.starts_with("{\"id\"") {
                let file = field(line, "file").unwrap_or("");
                let hot = |k| field(line, k).and_then(|v| v.parse().ok()).unwrap_or(0);
                shapes.push(load_png(&format!("{dir}\\{}", file.replace('/', "\\"))).ok().map(|(w, h, px)| CursorImage { w, h, hot_x: hot("hotX"), hot_y: hot("hotY"), px }));
            }
        }
        Ok(Take { width, height, duration_ms, samples, shape_at, shapes, clicks })
    }
}

/// A source reader over one stream of the take's MP4: video as RGB32, or audio as 16-bit PCM.
pub(crate) struct Stream { reader: IMFSourceReader, index: u32, w: u32, h: u32, stride: i32, rate: u32, channels: u32 }

impl Stream {
    pub(crate) fn video(path: &str) -> Result<Stream> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or(E_FAIL)?;
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?; // NV12 -> RGB32 for us
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs)?;
            let index = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(index, true)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(index, None, &t)?;
            let cur = reader.GetCurrentMediaType(index)?;
            let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = ((size >> 32) as u32, size as u32);
            let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or((w * 4) as i32);
            Ok(Stream { reader, index, w, h, stride, rate: 0, channels: 0 })
        }
    }

    /// None when the file has no audio track.
    pub(crate) fn audio(path: &str) -> Result<Option<Stream>> {
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
            let index = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
            let Ok(native) = reader.GetNativeMediaType(index, 0) else { return Ok(None) };
            let (rate, channels) = (native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?, native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?);
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(index, true)?;
            reader.SetCurrentMediaType(index, None, &crate::mic::pcm(rate, channels)?)?;
            Ok(Some(Stream { reader, index, w: 0, h: 0, stride: 0, rate, channels }))
        }
    }

    /// Next sample: (time in 100 ns, bytes). For video the bytes are `out_w` x `out_h` BGRA, top-down.
    pub(crate) fn next(&self, out_w: u32, out_h: u32) -> Result<Option<(i64, Vec<u8>)>> {
        unsafe {
            loop {
                let (mut flags, mut ts, mut sample) = (0u32, 0i64, None);
                self.reader.ReadSample(self.index, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
                if let Some(s) = sample {
                    let b = s.ConvertToContiguousBuffer()?;
                    let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
                    b.Lock(&mut p, None, Some(&mut len))?;
                    let raw = std::slice::from_raw_parts(p, len as usize);
                    let bytes = if self.w == 0 { raw.to_vec() } else {
                        // the decoder may pad (1080 -> 1088 rows) and may store rows bottom-up (negative stride)
                        let pitch = self.stride.unsigned_abs() as usize;
                        let (w, h) = (out_w.min(self.w) as usize, out_h.min(self.h) as usize);
                        let mut out = vec![0u8; out_w as usize * out_h as usize * 4];
                        for y in 0..h {
                            let row = if self.stride < 0 { self.h as usize - 1 - y } else { y };
                            if let Some(src) = raw.get(row * pitch..row * pitch + w * 4) {
                                out[y * out_w as usize * 4..][..w * 4].copy_from_slice(src);
                            }
                        }
                        for px in out.as_chunks_mut::<4>().0 { px[3] = 255; }
                        out
                    };
                    b.Unlock()?;
                    return Ok(Some((ts, bytes)));
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 { return Ok(None); }
            }
        }
    }
}

/// Runs `f` with COM and Media Foundation started on this thread (tests, peaks).
pub(crate) fn with_mf<R>(f: impl FnOnce() -> Result<R>) -> Result<R> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    let r = f();
    unsafe { let _ = MFShutdown(); }
    r
}

/// One kept part of the source (ms) and how fast it plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg { pub start_ms: i64, pub end_ms: i64, pub speed: f64 }

/// Source time <-> output time through the kept parts: the output is the parts back to back, each at its speed.
struct Cuts { segs: Vec<Seg> }

impl Cuts {
    /// No parts means the whole take at 1x. Parts must be in order, not overlap, and be non-empty.
    fn new(segs: &[Seg], duration_ms: i64) -> Result<Cuts> {
        if segs.is_empty() { return Ok(Cuts { segs: vec![Seg { start_ms: 0, end_ms: duration_ms, speed: 1.0 }] }); }
        let mut out = Vec::with_capacity(segs.len());
        let mut prev_end = 0;
        for s in segs {
            if s.start_ms < prev_end || s.start_ms >= s.end_ms || !(0.1..=16.0).contains(&s.speed) {
                return Err(bad(format!("bad edit: part {}..{} at {}x", s.start_ms, s.end_ms, s.speed)));
            }
            prev_end = s.end_ms;
            // the editor's duration can run a few ms past the video (a longer sound track): drop what's beyond it
            let end = s.end_ms.min(duration_ms);
            if s.start_ms < end { out.push(Seg { end_ms: end, ..*s }); }
        }
        if out.is_empty() { return Err(bad("nothing to export in that range")); }
        Ok(Cuts { segs: out })
    }

    fn total(&self) -> f64 { self.segs.iter().map(|s| (s.end_ms - s.start_ms) as f64 / s.speed).sum() }

    /// Output time (and speed) of a source time inside a kept part; None inside a cut.
    fn out(&self, src: f64) -> Option<(f64, f64)> {
        let mut base = 0.0;
        for s in &self.segs {
            if src < s.start_ms as f64 { return None; }
            if src < s.end_ms as f64 { return Some((base + (src - s.start_ms as f64) / s.speed, s.speed)); }
            base += (s.end_ms - s.start_ms) as f64 / s.speed;
        }
        None
    }

    /// Source time shown at an output time.
    fn src(&self, out: f64) -> f64 {
        let mut t = out;
        for s in &self.segs {
            let len = (s.end_ms - s.start_ms) as f64 / s.speed;
            if t < len { return s.start_ms as f64 + t * s.speed; }
            t -= len;
        }
        self.segs.last().map_or(0.0, |s| s.end_ms as f64)
    }
}

/// An export with zooms runs at this rate over the 30 fps recording: the camera's move is what the eye follows.
const ZOOM_FPS: i64 = 60;

/// Export `dir`'s take as it was recorded (cursor drawn in, no zoom or frame), playing `segs` (empty: the whole take).
/// `fps` and `max_width` apply to GIF.
pub fn export(dir: &str, out: &str, format: Format, fps: i32, max_width: i32, segs: &[Seg]) -> Result<()> {
    export_project(dir, out, format, fps, max_width, segs, &[], None)
}

/// Export with zooms and a look, drawn through the compositor (the same picture as the editor's preview).
/// `look` None = as recorded.
#[allow(clippy::too_many_arguments)]
pub fn export_project(dir: &str, out: &str, format: Format, fps: i32, max_width: i32, segs: &[Seg], zooms: &[Zoom], look: Option<Look>) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // already initialised (any model) is fine
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    let part = format!("{out}.part");
    let r = (|| {
        let take = Take::load(dir)?;
        let cuts = Cuts::new(segs, take.duration_ms)?;
        let project = match look { Some(l) => Project::new(&take, zooms, l), None => Project::plain(&take) };
        let draw = Drawer::new(&take, &project)?;
        match format {
            Format::Mp4 => mp4(dir, &part, &take, &cuts, &draw, if project.camera.still() { FPS } else { ZOOM_FPS }),
            Format::Gif => gif(dir, &part, &take, fps.clamp(1, 50), max_width.max(16) as u32, &cuts, &draw),
        }?;
        std::fs::rename(&part, out).map_err(|e| bad(format!("rename: {e}")))
    })();
    if r.is_err() { let _ = std::fs::remove_file(&part); }
    unsafe { let _ = MFShutdown(); }
    r
}

/// Draws decoded frames through the compositor on the GPU and reads them back for the encoders.
struct Drawer<'a> { canvas: Canvas, cursors: Vec<Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>>, source: std::cell::RefCell<Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>>, take: &'a Take, project: &'a Project }

impl<'a> Drawer<'a> {
    fn new(take: &'a Take, project: &'a Project) -> Result<Drawer<'a>> {
        let canvas = Canvas::new(take.width, take.height)?;
        let cursors = canvas.cursor_bitmaps(take)?;
        Ok(Drawer { canvas, cursors, source: std::cell::RefCell::new(None), take, project })
    }

    /// One output frame: the decoded source frame `px` at source time `ms`, composed.
    fn frame(&self, px: &[u8], ms: f64) -> Result<Vec<u8>> {
        let (w, h) = (self.take.width, self.take.height);
        {
            let mut src = self.source.borrow_mut();
            match src.as_ref() { Some(b) => self.canvas.update(b, px, w)?, None => *src = Some(self.canvas.upload(px, w, h)?) }
        }
        self.again(ms)
    }

    /// One output frame from the last source frame: the same picture, with the camera at source time `ms`.
    fn again(&self, ms: f64) -> Result<Vec<u8>> {
        let (w, h) = (self.take.width, self.take.height);
        let src = self.source.borrow();
        let bmp = src.as_ref().ok_or(E_FAIL)?;
        let full = D2D_RECT_F { left: 0.0, top: 0.0, right: w as f32, bottom: h as f32 };
        self.canvas.render(|dc| compose(dc, bmp, (w, h), full, ms, self.take, &self.cursors, self.project))
    }
}

fn mp4(dir: &str, part: &str, take: &Take, cuts: &Cuts, draw: &Drawer, fps: i64) -> Result<()> {
    let src = format!("{dir}\\screen.mp4");
    let (w, h) = (take.width, take.height);
    let video = Stream::video(&src)?;
    let audio = Stream::audio(&src)?;
    let enc = Encoder::open(part, w, h, fps, None, audio.as_ref().map(|a| (a.rate, a.channels)))?;
    enc.begin()?;
    let frame_ms = 1000.0 / fps as f64;
    let (mut v, mut a) = (video.next(w, h)?, match &audio { Some(s) => s.next(0, 0)?, None => None });
    let (mut next_index, mut audio_at) = (0i64, 0i64);
    // interleave by time so the muxer never has to hold a whole stream in memory
    while v.is_some() || a.is_some() {
        let take_video = match (&v, &a) { (Some((tv, _)), Some((ta, _))) => tv <= ta, (Some(_), None) => true, _ => false };
        if take_video {
            let (ts, px) = v.take().unwrap();
            let src_ms = ts as f64 / 10_000.0;
            if let Some((o, _)) = cuts.out(src_ms) {
                // a sped-up part maps several source frames onto one output frame: the first wins
                // the first frame lands on 0: the video never starts on a gap
                let index = if next_index == 0 { 0 } else { (o / frame_ms).round() as i64 };
                if index >= next_index {
                    // output frames between two source frames: the camera moves on over the last picture
                    for i in next_index..index { enc.write(&Frame::Cpu(draw.again(cuts.src(i as f64 * frame_ms))?), i)?; }
                    enc.write(&Frame::Cpu(draw.frame(&px, src_ms)?), index)?;
                    next_index = index + 1;
                }
            }
            v = video.next(w, h)?;
        } else {
            let (ts, pcm) = a.take().unwrap();
            let s = audio.as_ref().unwrap();
            if let Some((o, speed)) = cuts.out(ts as f64 / 10_000.0) {
                let rate = s.rate as i64;
                let at = (o * rate as f64 / 1000.0) as i64;
                if at > audio_at + rate / 10 { audio_at = at; } // after a cut the sound continues where the picture does
                // sped-up sound is silence (no pitch-kept time stretch), but it keeps its length so the rest stays in sync
                let block = 2 * s.channels as usize;
                let data = if speed == 1.0 { pcm } else { vec![0u8; ((pcm.len() / block) as f64 / speed) as usize * block] };
                audio_at += enc.write_audio(&data, audio_at)?;
            }
            a = s.next(0, 0)?;
        }
    }
    if next_index == 0 { return Err(bad("nothing to export in that range")); }
    for i in next_index..(cuts.total() / frame_ms).round() as i64 { enc.write(&Frame::Cpu(draw.again(cuts.src(i as f64 * frame_ms))?), i)?; }
    enc.finish()
}

fn gif(dir: &str, part: &str, take: &Take, fps: i32, max_width: u32, cuts: &Cuts, draw: &Drawer) -> Result<()> {
    let (w, h) = (take.width, take.height);
    let (gw, gh) = if w > max_width { (max_width, ((h as u64 * max_width as u64 + w as u64 / 2) / w as u64).max(1) as u32) } else { (w, h) };
    let video = Stream::video(&format!("{dir}\\screen.mp4"))?;
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(part), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatGif, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut k = 0i64; // output frame number
        let emit = |px: &[u8], t_ms: i64, k: i64| -> Result<()> {
            let px = draw.frame(px, t_ms as f64)?;
            let bmp = wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, &px)?;
            let src: IWICBitmapSource = if (gw, gh) != (w, h) {
                let s = wic.CreateBitmapScaler()?;
                s.Initialize(&bmp, gw, gh, WICBitmapInterpolationModeFant)?;
                s.cast()?
            } else { bmp.cast()? };
            let palette = wic.CreatePalette()?;
            palette.InitializeFromBitmap(&src, 256, false)?;
            let indexed = wic.CreateFormatConverter()?;
            indexed.Initialize(&src, &GUID_WICPixelFormat8bppIndexed, WICBitmapDitherTypeErrorDiffusion, &palette, 0.0, WICBitmapPaletteTypeCustom)?;
            let (mut frame, mut bag) = (None, None);
            encoder.CreateNewFrame(&mut frame, &mut bag)?;
            let frame = frame.ok_or(E_FAIL)?;
            frame.Initialize(None)?;
            frame.SetSize(gw, gh)?;
            let mut fmt = GUID_WICPixelFormat8bppIndexed;
            frame.SetPixelFormat(&mut fmt)?;
            frame.SetPalette(&palette)?;
            // GIF delays are in hundredths: alternate (e.g. 7,7,6 at 15 fps) so the average is exact
            let cs = |n: i64| (n * 100 + fps as i64 / 2) / fps as i64;
            let delay = (cs(k + 1) - cs(k)).max(2) as u16;
            frame.GetMetadataQueryWriter()?.SetMetadataByName(&HSTRING::from("/grctlext/Delay"), &PROPVARIANT::from(delay))?;
            frame.WriteSource(&indexed, std::ptr::null())?;
            frame.Commit()?;
            Ok(())
        };
        let total = cuts.total();
        let step = |n: i64| n as f64 * 1000.0 / fps as f64; // output frame n shows this output time
        let mut prev: Option<Vec<u8>> = None;
        while let Some((ts, px)) = video.next(w, h)? {
            let Some((o, _)) = cuts.out(ts as f64 / 10_000.0) else { continue }; // inside a cut
            if let Some(p) = &prev {
                while step(k) < o.min(total) { emit(p, cuts.src(step(k)) as i64, k)?; k += 1; }
            }
            prev = Some(px);
        }
        if let Some(p) = &prev { while step(k) < total { emit(p, cuts.src(step(k)) as i64, k)?; k += 1; } }
        if k == 0 { return Err(bad("nothing to export in that range")); }
        encoder.Commit()?;
        drop(stream);
    }
    loop_forever(part)
}

/// WIC writes no loop extension, so a GIF would play once: add NETSCAPE2.0 (loop count 0 = forever) after the
/// logical screen descriptor and global colour table.
fn loop_forever(path: &str) -> Result<()> {
    let mut b = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
    if b.len() < 13 || &b[..3] != b"GIF" { return Err(bad("not a GIF")); }
    if b.windows(11).any(|w| w == b"NETSCAPE2.0") { return Ok(()); }
    let packed = b[10];
    let at = 13 + if packed & 0x80 != 0 { 3usize << ((packed & 7) + 1) } else { 0 };
    let mut ext = vec![0x21, 0xFF, 0x0B];
    ext.extend_from_slice(b"NETSCAPE2.0");
    ext.extend_from_slice(&[0x03, 0x01, 0x00, 0x00, 0x00]);
    b.splice(at..at, ext);
    std::fs::write(path, b).map_err(|e| bad(e.to_string()))
}

/// (frames, width, height) of a GIF.
pub fn probe_gif(path: &str) -> Result<(u32, u32, u32)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let d = wic.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let frames = d.GetFrameCount()?;
        let b = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
        Ok((frames, u16::from_le_bytes([b[6], b[7]]) as u32, u16::from_le_bytes([b[8], b[9]]) as u32))
    }
}

/// BGRA (straight alpha) pixels of a PNG.
fn load_png(path: &str) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let d = wic.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let f = d.GetFrame(0)?;
        let c = wic.CreateFormatConverter()?;
        c.Initialize(&f, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        c.GetSize(&mut w, &mut h)?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        c.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        Ok((w, h, px))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::Foundation::RECT;

    /// One 2 s take shared by the export tests (recording is slow); the recorder lock keeps tests from overlapping.
    fn take_dir() -> String {
        static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let _g = crate::record::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            let d = std::env::temp_dir().join(format!("pounce-export-{}", std::process::id())).to_string_lossy().into_owned();
            let _ = std::fs::remove_dir_all(&d);
            let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
            let area = RECT { left: m.left + 100, top: m.top + 100, right: m.left + 420, bottom: m.top + 340 };
            crate::record::start(area, crate::record::FLAG_MIC, &d).expect("record");
            std::thread::sleep(Duration::from_millis(2000));
            crate::record::stop().expect("stop");
            d
        }).clone()
    }

    fn out(name: &str) -> String { format!("{}\\{name}", take_dir()) }

    #[test]
    fn export_mp4_matches_take() {
        let dir = take_dir();
        export(&dir, &out("plain.mp4"), Format::Mp4, 15, 960, &[]).expect("export");
        let (w, h, ms) = crate::record::probe_mp4(&out("plain.mp4")).unwrap();
        let (_, _, src) = crate::record::probe_mp4(&format!("{dir}\\screen.mp4")).unwrap();
        assert_eq!((w, h), (320, 240));
        assert!((ms - src).abs() <= 100, "export {ms} ms vs take {src} ms");
    }

    #[test]
    fn export_gif_frames_and_size() {
        export(&take_dir(), &out("plain.gif"), Format::Gif, 15, 960, &[]).expect("export");
        let (frames, w, _) = probe_gif(&out("plain.gif")).unwrap();
        assert!((28..=32).contains(&frames), "{frames} frames");
        assert_eq!(w, 320, "max width never upscales");
    }

    #[test]
    fn export_gif_scales_down() {
        export(&take_dir(), &out("small.gif"), Format::Gif, 15, 160, &[]).expect("export");
        let (_, w, h) = probe_gif(&out("small.gif")).unwrap();
        assert_eq!((w, h), (160, 120));
    }

    #[test]
    fn export_trim() {
        export(&take_dir(), &out("trim.mp4"), Format::Mp4, 15, 960, &[Seg { start_ms: 500, end_ms: 1500, speed: 1.0 }]).expect("export");
        let (_, _, ms) = crate::record::probe_mp4(&out("trim.mp4")).unwrap();
        assert!((ms - 1000).abs() <= 100, "trimmed to {ms} ms");
    }

    #[test]
    fn export_segments_cut_the_middle() {
        let segs = [Seg { start_ms: 0, end_ms: 500, speed: 1.0 }, Seg { start_ms: 1000, end_ms: 1500, speed: 1.0 }];
        export(&take_dir(), &out("cut.mp4"), Format::Mp4, 15, 960, &segs).expect("export");
        let (_, _, ms) = crate::record::probe_mp4(&out("cut.mp4")).unwrap();
        assert!((ms - 1000).abs() <= 100, "two 500 ms parts: {ms} ms");
    }

    #[test]
    fn export_speed_halves_time() {
        export(&take_dir(), &out("fast.mp4"), Format::Mp4, 15, 960, &[Seg { start_ms: 0, end_ms: 2000, speed: 2.0 }]).expect("export");
        let (_, _, ms) = crate::record::probe_mp4(&out("fast.mp4")).unwrap();
        assert!((ms - 1000).abs() <= 100, "2 s at 2x: {ms} ms");
        if let Some(audio) = crate::record::probe_audio_ms(&out("fast.mp4")).unwrap() {
            assert!((audio - 1000).abs() <= 150, "sped-up sound is silence, but it lasts: {audio} ms");
        }
    }

    #[test]
    fn export_rejects_overlapping_segments() {
        let segs = [Seg { start_ms: 0, end_ms: 800, speed: 1.0 }, Seg { start_ms: 600, end_ms: 1200, speed: 1.0 }];
        assert!(export(&take_dir(), &out("bad.mp4"), Format::Mp4, 15, 960, &segs).is_err());
        assert!(export(&take_dir(), &out("bad2.mp4"), Format::Mp4, 15, 960, &[Seg { start_ms: 500, end_ms: 500, speed: 1.0 }]).is_err());
    }

    #[test]
    fn export_ignores_parts_past_the_end() {
        // the editor builds its edit from the player's duration, which can run a few ms past the video
        let d = Take::load(&take_dir()).unwrap().duration_ms;
        let segs = [Seg { start_ms: 0, end_ms: 500, speed: 1.0 }, Seg { start_ms: d + 20, end_ms: d + 150, speed: 1.0 }];
        export(&take_dir(), &out("past.mp4"), Format::Mp4, 15, 960, &segs).expect("a part past the end is dropped, not an error");
        let (_, _, ms) = crate::record::probe_mp4(&out("past.mp4")).unwrap();
        assert!((ms - 500).abs() <= 100, "{ms} ms");
    }

    #[test]
    fn missing_cursor_json() {
        // a take from before telemetry (or with a damaged cursor.json) still exports, framed, with no cursor
        let old = format!("{}-old", take_dir());
        let _ = std::fs::remove_dir_all(&old);
        std::fs::create_dir_all(&old).unwrap();
        for f in ["screen.mp4", "take.json"] { std::fs::copy(format!("{}/{f}", take_dir()), format!("{old}/{f}")).unwrap(); }
        let look = crate::compose::Look { background: 2, cursor: true, smooth: true, ripple: true };
        let r = export_project(&old, &format!("{old}/framed.mp4"), Format::Mp4, 15, 960, &[], &[], Some(look));
        let _ = std::fs::remove_dir_all(&old);
        r.expect("exports without cursor.json");
    }

    #[test]
    fn zoom_across_a_cut_exports() {
        let segs = [Seg { start_ms: 0, end_ms: 600, speed: 1.0 }, Seg { start_ms: 1400, end_ms: 2000, speed: 1.0 }];
        let zooms = [Zoom { start_ms: 300.0, end_ms: 1700.0, scale: 1.5 }];
        export_project(&take_dir(), &out("zoomcut.mp4"), Format::Mp4, 15, 960, &segs, &zooms, Some(crate::compose::Look::default())).expect("export");
        let (_, _, ms) = crate::record::probe_mp4(&out("zoomcut.mp4")).unwrap();
        assert!((ms - 1200).abs() <= 100, "{ms} ms");
        let (w, h, _) = crate::record::probe_mp4(&out("zoomcut.mp4")).unwrap();
        let frames = with_mf(|| {
            let video = Stream::video(&out("zoomcut.mp4"))?;
            let mut frames = 0i32;
            while video.next(w as u32, h as u32)?.is_some() { frames += 1; }
            Ok(frames)
        }).unwrap();
        assert!((frames - 72).abs() <= 3, "a zoomed export runs at 60 fps over the 30 fps take: {frames} frames in 1.2 s");
    }

    #[test]
    fn a_tiny_area_records_and_exports() {
        // some AMD drivers die inside the hardware H.264 encoder below 128 px a side: without the guard this run crashes
        let m = crate::grab::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap();
        for (w, h) in [(64, 64), (640, 64), (64, 480)] {
            let d = std::env::temp_dir().join(format!("pounce-tiny-{}-{w}x{h}", std::process::id())).to_string_lossy().into_owned();
            {
                let _g = crate::record::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
                crate::record::start(RECT { left: m.left + 8, top: m.top + 8, right: m.left + 8 + w, bottom: m.top + 8 + h }, 0, &d).expect("record");
                std::thread::sleep(Duration::from_millis(500));
                crate::record::stop().expect("stop");
            }
            let mp4 = format!("{d}/a.mp4");
            export(&d, &mp4, Format::Mp4, 15, 960, &[]).expect("export");
            let (ow, oh, _) = crate::record::probe_mp4(&mp4).unwrap();
            let _ = std::fs::remove_dir_all(&d);
            assert_eq!((ow, oh), (w as i64, h as i64));
        }
    }

    #[test]
    fn export_to_unwritable_path_fails_cleanly() {
        let bad = "Z:\\pounce-missing-drive\\nowhere\\clip.gif";
        assert!(export(&take_dir(), bad, Format::Gif, 15, 960, &[]).is_err());
        assert!(!std::path::Path::new(&format!("{bad}.part")).exists());
        let bad_dir = format!("{}\\no-such-folder\\clip.mp4", take_dir());
        assert!(export(&take_dir(), &bad_dir, Format::Mp4, 15, 960, &[]).is_err());
        assert!(!std::path::Path::new(&format!("{bad_dir}.part")).exists());
    }


}
