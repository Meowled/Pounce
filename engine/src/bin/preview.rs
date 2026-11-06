//! `cargo run --release --bin preview -- <dir>` — offscreen PNGs of the overlay over a synthetic desktop.
fn main() {
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    match pounce_engine::preview::write(&dir) {
        Ok(()) => println!("wrote {dir}/hover.png, drag.png and record.png"),
        Err(e) => { eprintln!("preview failed: {e}"); std::process::exit(1); }
    }
}
