//! The default microphone through Media Foundation. A reader thread of its own (capture reads block) delivers
//! 16-bit PCM chunks; the recorder writes them into the take's AAC track.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::core::{PCWSTR, Result};

// Test hook: the reader acts as if the device stopped answering.
static STALL: AtomicBool = AtomicBool::new(false);

pub struct Mic {
    pub rate: u32,
    pub channels: u32,
    rx: mpsc::Receiver<(Instant, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Mic {
    /// The default capture device, delivering 16-bit PCM at 48 kHz stereo (or its own rate and channel count when it
    /// can't be converted). Err when there is no microphone.
    pub fn open() -> std::result::Result<Mic, String> {
        let (fmt_tx, fmt_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let halt = stop.clone();
        let thread = std::thread::Builder::new().name("pounce-mic".into()).spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() {
                match open_reader() {
                    Err(e) => { let _ = fmt_tx.send(Err(e.to_string())); }
                    Ok((source, reader, rate, channels)) => {
                        let _ = fmt_tx.send(Ok((rate, channels)));
                        while !halt.load(SeqCst) {
                            // test hook: the device stops answering (ReadSample blocks), as a stalled headset does
                            while STALL.load(SeqCst) { std::thread::sleep(Duration::from_millis(20)); }
                            let (mut flags, mut sample) = (0u32, None);
                            let stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
                            if reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample)).is_err() { break; }
                            if let Some(bytes) = sample.and_then(|s| bytes_of(&s).ok()) { let _ = tx.send((Instant::now(), bytes)); }
                            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 { break; }
                        }
                        drop(reader);
                        let _ = source.Shutdown();
                    }
                }
                let _ = MFShutdown();
            } else {
                let _ = fmt_tx.send(Err("Media Foundation unavailable".into()));
            }
            CoUninitialize();
        }).map_err(|e| e.to_string())?;
        match fmt_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok((rate, channels))) => Ok(Mic { rate, channels, rx, stop, thread: Some(thread) }),
            Ok(Err(e)) => { let _ = thread.join(); Err(e) }
            Err(_) => { stop.store(true, SeqCst); Err("microphone did not open in time".into()) }
        }
    }

    /// Every chunk captured since the last call, with the moment it arrived.
    pub fn drain(&self) -> Vec<(Instant, Vec<u8>)> { self.rx.try_iter().collect() }
}

impl Drop for Mic {
    /// Gives the reader a second to notice; a device that stopped answering keeps it blocked in ReadSample, and a
    /// recording must never hang on that, so the thread is then left to finish on its own (it only owns its reader).
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        let Some(t) = self.thread.take() else { return };
        let until = Instant::now() + Duration::from_secs(1);
        while !t.is_finished() && Instant::now() < until { std::thread::sleep(Duration::from_millis(5)); }
        if t.is_finished() { let _ = t.join(); }
    }
}

unsafe fn open_reader() -> Result<(IMFMediaSource, IMFSourceReader, u32, u32)> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let id = devices.GetDefaultAudioEndpoint(eCapture, eConsole)?.GetId()?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.ok_or(E_FAIL)?;
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_AUDCAP_GUID)?;
        let set = attrs.SetString(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_AUDCAP_ENDPOINT_ID, PCWSTR(id.0));
        CoTaskMemFree(Some(id.0 as _));
        set?;
        let source = MFCreateDeviceSource(&attrs)?;
        let reader = MFCreateSourceReaderFromMediaSource(&source, None)?;
        let stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        // AAC takes 16-bit PCM at 44.1 or 48 kHz, mono or stereo: ask for 48 kHz stereo, else keep the device's own
        let native = reader.GetNativeMediaType(stream, 0)?;
        let (nrate, nch) = (native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?, native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?);
        for (rate, ch) in [(48_000, 2), (nrate, nch.min(2))] {
            if reader.SetCurrentMediaType(stream, None, &pcm(rate, ch)?).is_ok() { return Ok((source, reader, rate, ch)); }
        }
        let _ = source.Shutdown();
        Err(E_FAIL.into())
    }
}

/// 16-bit PCM type at `rate` Hz, `channels` channels.
pub fn pcm(rate: u32, channels: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * channels * 2)?;
        Ok(t)
    }
}

fn bytes_of(s: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        b.Lock(&mut p, None, Some(&mut len))?;
        let v = std::slice::from_raw_parts(p, len as usize).to_vec();
        b.Unlock()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mic_close_does_not_wait_on_a_stalled_device() {
        let Ok(mic) = Mic::open() else { println!("skipped: no mic"); return };
        std::thread::sleep(Duration::from_millis(300));
        println!("reader finished before stall: {}, chunks so far: {}", mic.thread.as_ref().unwrap().is_finished(), mic.drain().len());
        STALL.store(true, SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || { drop(mic); let _ = tx.send(()); });
        let closed = rx.recv_timeout(Duration::from_secs(3)).is_ok();
        STALL.store(false, SeqCst); // let the stalled reader finish
        assert!(closed, "stopping a recording must not hang on a mic that stopped answering");
    }
}
