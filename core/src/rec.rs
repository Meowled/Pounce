//! Recording rules (Recording.cs, GifWindow.cs): where outputs go and what they're called, the GIF window's
//! trim, output size, estimate and labels, and the delivery message.
use crate::files::Stamp;
use std::path::{Path, PathBuf};

pub const FPS: [u32; 3] = [10, 15, 20];
pub const DEFAULT_FPS: u32 = 15;
/// GIF widths; None = the original width.
pub const WIDTHS: [Option<u32>; 4] = [Some(480), Some(640), Some(960), None];
pub const DEFAULT_WIDTH: Option<u32> = Some(960);
/// The shortest trim the GIF window allows.
pub const MIN_TRIM_MS: i64 = 200;

/// `Pounce yyyy-MM-dd HH.mm.ss.gif|mp4` (no milliseconds, as the C# app).
pub fn output_name(t: &Stamp, gif: bool) -> String {
    format!("Pounce {:04}-{:02}-{:02} {:02}.{:02}.{:02}.{}", t.y, t.mo, t.d, t.h, t.mi, t.s, if gif { "gif" } else { "mp4" })
}

/// Copy and Save follow Preferences; with both off a recording is saved anyway (it must land somewhere).
pub fn output_dir(auto_save: bool, copy: bool, save_folder: &Path, clips: &Path) -> PathBuf {
    if auto_save || !copy { save_folder.to_path_buf() } else { clips.to_path_buf() }
}

fn norm(p: &Path) -> String { p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase() }

/// The file sits in the save folder (case-insensitive).
pub fn is_saved(file: &Path, save_folder: &Path) -> bool { file.parent().is_some_and(|d| norm(d) == norm(save_folder)) }

/// Moves the start (or the end) of the GIF window's trim to `to`: start in [0, end - 200], end in [start + 200, dur].
pub fn clamp_trim(start: i64, end: i64, dur: i64, moving_start: bool, to: i64) -> (i64, i64) {
    // the end stays 200 ms after the start, except in a take under 200 ms: it never passes the take
    if moving_start { (to.clamp(0, (end - MIN_TRIM_MS).max(0)), end) } else { (start, to.clamp((start + MIN_TRIM_MS).min(dur), dur.max(start))) }
}

/// The GIF's size: the video's when the width is "original" or the video is narrower; else scaled by aspect.
pub fn gif_out_size(video: (u32, u32), width: Option<u32>) -> (u32, u32) {
    match width {
        Some(w) if video.0 > w => (w, ((video.1 as f64 * w as f64 / video.0 as f64).round_ties_even() as u32).max(1)),
        _ => video,
    }
}

/// Rough GIF size in MB: about 0.12 bytes per pixel per frame for screen content.
pub fn size_estimate_mb(trim_ms: i64, fps: u32, out: (u32, u32)) -> f64 {
    (trim_ms as f64 / 1000.0 * fps as f64 * out.0 as f64 * out.1 as f64 * 0.12).floor() / 1_048_576.0
}

/// The GIF window's main button, from Preferences.
pub fn primary_label(copy: bool, auto_save: bool) -> &'static str {
    match (copy, auto_save) { (true, true) => "Copy and save", (true, false) => "Copy", _ => "Save" }
}

/// After a recording is delivered.
pub fn delivery_toast(gif: bool, copied: bool, saved: bool, folder_name: &str) -> String {
    let noun = if gif { "GIF" } else { "Video" };
    if copied && saved { format!("{noun} copied and saved") } else if copied { format!("{noun} copied") }
    else if saved { format!("{noun} saved to {folder_name}") } else { "Clipboard busy".into() }
}

/// The next value in `list` after `now` (wrapping); the first when `now` isn't in it.
pub fn cycle<T: PartialEq + Copy>(list: &[T], now: T) -> T {
    list.iter().position(|x| *x == now).map_or(list[0], |i| list[(i + 1) % list.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Stamp = Stamp { y: 2026, mo: 11, d: 4, h: 9, mi: 5, s: 7, ms: 42 };

    #[test] fn output_names() {
        assert_eq!(output_name(&T, true), "Pounce 2026-11-04 09.05.07.gif");
        assert_eq!(output_name(&T, false), "Pounce 2026-11-04 09.05.07.mp4");
    }

    #[test] fn output_dir_rules() {
        let (save, clips) = (Path::new(r"C:\P"), Path::new(r"C:\L\clips"));
        assert_eq!(output_dir(true, true, save, clips), save);
        assert_eq!(output_dir(false, true, save, clips), clips);
        assert_eq!(output_dir(false, false, save, clips), save, "a recording must land somewhere");
    }

    #[test] fn saved_means_in_the_save_folder() {
        assert!(is_saved(Path::new(r"C:\Users\A\Pictures\Pounce\x.gif"), Path::new(r"c:\users\a\pictures\pounce")));
        assert!(!is_saved(Path::new(r"C:\L\clips\x.gif"), Path::new(r"C:\Users\A\Pictures\Pounce")));
    }

    #[test] fn trim_clamps() {
        assert_eq!(clamp_trim(0, 5000, 8000, true, 4900), (4800, 5000), "start stops 200 ms before the end");
        assert_eq!(clamp_trim(0, 5000, 8000, true, -50), (0, 5000));
        assert_eq!(clamp_trim(1000, 5000, 8000, false, 1100), (1000, 1200), "end stays 200 ms after the start");
        assert_eq!(clamp_trim(1000, 5000, 8000, false, 9000), (1000, 8000));
        assert_eq!(clamp_trim(0, 150, 150, false, 0), (0, 150), "a take under 200 ms: the end never passes it");
    }

    #[test] fn gif_output_size() {
        assert_eq!(gif_out_size((1920, 1080), Some(960)), (960, 540));
        assert_eq!(gif_out_size((800, 600), Some(960)), (800, 600), "never enlarged");
        assert_eq!(gif_out_size((1920, 1080), None), (1920, 1080));
        assert_eq!(gif_out_size((1001, 3), Some(480)), (480, 1), "at least 1 px; .NET rounds half to even (1.4386 -> 1)");
    }

    #[test] fn estimate() {
        let mb = size_estimate_mb(10_000, 15, (960, 540));
        assert!((mb - 10.0 * 15.0 * 960.0 * 540.0 * 0.12 / 1_048_576.0).abs() < 1e-9);
    }

    #[test] fn labels_and_toasts() {
        assert_eq!(primary_label(true, true), "Copy and save");
        assert_eq!(primary_label(true, false), "Copy");
        assert_eq!(primary_label(false, false), "Save");
        assert_eq!(delivery_toast(true, true, true, "Pounce"), "GIF copied and saved");
        assert_eq!(delivery_toast(false, true, false, "Pounce"), "Video copied");
        assert_eq!(delivery_toast(true, false, true, "Pounce"), "GIF saved to Pounce");
        assert_eq!(delivery_toast(false, false, false, "Pounce"), "Clipboard busy");
    }

    #[test] fn cycles() {
        assert_eq!(cycle(&FPS, 15), 20);
        assert_eq!(cycle(&FPS, 20), 10);
        assert_eq!(cycle(&WIDTHS, None), Some(480));
        assert_eq!(cycle(&WIDTHS, Some(960)), None);
    }
}
