//! Pounce capture engine: GPU screen grab (DXGI Desktop Duplication) + GPU-drawn per-monitor overlay (Direct2D),
//! recorder, exporter, preview player. The app calls it as a Rust library; the snip entry points catch panics so a
//! bug here can never take the app down. Call the overlay from one thread (the app's shell thread).

mod grab;
mod overlay;
mod camera;
pub mod compose;
mod cursor;
mod mic;
pub mod export;
pub mod record;
mod render;
pub mod player;
mod snap;
mod wgc;
pub mod preview;

pub use grab::{Shot, compose, gdi_grab, monitors};
pub use render::Purpose;
pub use overlay::{DragStats, Outcome, Timings, drag_probe, prepare_only, probe_disagreements, probe_selftest, shots, shutdown, window_rects};

use std::panic::{AssertUnwindSafe, catch_unwind};

pub use windows::Win32::Foundation::RECT;

/// What an interactive snip gave: nothing, a colour (0xRRGGBB), or a picture (BGRA, opaque, top-down) of `rect`.
pub enum Snip { Cancel, Color(u32), Image { rect: RECT, px: Vec<u8>, stride: usize } }

// Things worth knowing that aren't errors (e.g. a monitor grabbed black). The app drains them into its log.
static WARNINGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn warn(msg: String) {
    if grab::trace() { eprintln!("  warning: {msg}"); }
    if let Ok(mut w) = WARNINGS.lock() { w.push(msg); }
}

/// The warnings since the last call (and clears them).
pub fn take_warnings() -> Vec<String> { WARNINGS.lock().map(|mut w| std::mem::take(&mut *w)).unwrap_or_default() }

// an error or a panic becomes a message: a bug in the engine must never take the app down
fn guard<T>(f: impl FnOnce() -> windows::core::Result<T>) -> Result<T, String> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(p) => Err(format!("engine panic: {}", p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default())),
    }
}

/// Warm-up: factories, window class, one hidden overlay window per monitor. Optional but makes the first capture fast.
pub fn init() -> Result<(), String> { guard(overlay::init) }

/// Interactive capture (region / window / screen / colour). Blocks until the user finishes; pumps messages meanwhile.
pub fn capture() -> Result<Snip, String> {
    guard(|| {
        let c = overlay::capture(Purpose::Screenshot)?;
        Ok(match c.outcome {
            Outcome::Cancel => Snip::Cancel,
            Outcome::Color(rgb) => Snip::Color(rgb),
            Outcome::Image(rect, _) => Snip::Image { rect, px: c.px, stride: c.stride },
        })
    })
}

/// Interactive pick of an area to record (region / window / screen; no colour, nothing copied): the rect and the
/// window (0 for none), or None when cancelled.
pub fn pick() -> Result<Option<(RECT, isize)>, String> {
    guard(|| Ok(match overlay::capture(Purpose::Record)?.outcome { Outcome::Image(r, win) => Some((r, win.0 as isize)), _ => None }))
}

/// Releases the overlay's windows and GPU objects (before quitting, or before recording); `init` or the next capture
/// rebuilds them. Never panics.
pub fn release() { let _ = guard(|| { shutdown(); Ok(()) }); }

/// Non-interactive grab of a virtual-screen rectangle ("capture this screen"): BGRA pixels and their stride.
pub fn grab(r: RECT) -> Result<(Vec<u8>, usize), String> { guard(|| Ok(compose(&shots()?, r))) }
