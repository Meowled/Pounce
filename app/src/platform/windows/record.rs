//! Recording glue: export on a worker thread, a file on the clipboard (pastes as an attachment in Teams and
//! Outlook), Explorer reveal, the Save as dialog, and the recording border's shape rules.
use crate::geom::RectI;
use pounce_core::wand::Zoom;
use std::path::{Path, PathBuf};

/// The border's pen, bracket leg and corner radius for a box of `w` x `h` px at scale `s` (Recording.cs Draw):
/// pen max(3, 4s); legs min(44s, a third of the shorter side); radius 14s around a window (in step with Windows 11's
/// corners), else 6s, never more than the leg.
pub fn border_geometry(w: f32, h: f32, s: f32, around_window: bool) -> (f32, f32, f32) {
    let t = (4.0 * s).max(3.0);
    let (bw, bh) = (w - t, h - t);
    let leg = (44.0 * s).min(bw.min(bh) / 3.0);
    let r = (if around_window { 14.0 * s } else { 6.0 * s }).min(leg - 1.0).max(0.0);
    (t, leg, r)
}

/// A window's border: 7·S outside its frame, kept on its monitor.
pub fn around_rect(frame: RectI, monitor: RectI, s: f32) -> RectI {
    let pad = (7.0 * s).round() as i32;
    RectI { l: (frame.l - pad).max(monitor.l), t: (frame.t - pad).max(monitor.t), r: (frame.r + pad).min(monitor.r), b: (frame.b + pad).min(monitor.b) }
}

/// The border hides while its window is minimised, cloaked (another desktop) or gone.
pub fn border_visible(minimized: bool, cloaked: bool, gone: bool) -> bool { !(minimized || cloaked || gone) }

/// CF_HDROP bytes: a DROPFILES header (wide paths) then each path NUL-terminated, then a final NUL.
pub fn dropfiles(paths: &[PathBuf]) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&20u32.to_le_bytes()); // pFiles: the list starts right after this 20-byte header
    d.extend_from_slice(&[0u8; 8]); // pt
    d.extend_from_slice(&0u32.to_le_bytes()); // fNC
    d.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for p in paths { for c in p.as_os_str().to_string_lossy().encode_utf16().chain([0]) { d.extend_from_slice(&c.to_le_bytes()); } }
    d.extend_from_slice(&0u16.to_le_bytes());
    d
}

/// Opens Explorer with `file` selected.
pub fn reveal(file: &Path) -> bool {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};
    let args = HSTRING::from(format!("/select,\"{}\"", file.display()));
    unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &args, None, SW_SHOWNORMAL) }.0 as isize > 32
}

/// What a recording's export draws: zooms and the look (core::vedit::Look).
#[derive(Clone, Debug, PartialEq)]
pub struct ExportJob { pub dir: PathBuf, pub out: PathBuf, pub gif: bool, pub fps: i32, pub max_width: i32, pub segs: Vec<(i64, i64, f64)>, pub zooms: Vec<Zoom>, pub look: pounce_core::vedit::Look }

/// The edit's zooms as the engine takes them.
pub fn engine_zooms(zooms: &[Zoom]) -> Vec<pounce_engine::compose::Zoom> {
    zooms.iter().map(|z| pounce_engine::compose::Zoom { start_ms: z.start as f64, end_ms: z.end as f64, scale: z.scale }).collect()
}

/// The edit's look as the engine takes it.
pub fn engine_look(look: pounce_core::vedit::Look) -> pounce_engine::compose::Look {
    pounce_engine::compose::Look { background: look.background, cursor: true, smooth: look.smooth, ripple: look.ripple }
}

/// Runs an export (slow: call off the UI thread). Writes `out`.part then renames it.
pub fn export(job: &ExportJob) -> Result<(), String> {
    use pounce_engine::export::{Format, Seg, export_project};
    let segs: Vec<Seg> = job.segs.iter().map(|s| Seg { start_ms: s.0, end_ms: s.1, speed: s.2 }).collect();
    if let Some(d) = job.out.parent() { std::fs::create_dir_all(d).map_err(|e| e.to_string())?; }
    export_project(&job.dir.to_string_lossy(), &job.out.to_string_lossy(), if job.gif { Format::Gif } else { Format::Mp4 },
        job.fps, job.max_width, &segs, &engine_zooms(&job.zooms), Some(engine_look(job.look))).map_err(|e| e.message().to_string())
}

/// The Save as dialog (Recording.cs SaveAs): GIF or MP4 filter, overwrite prompt, `default_name`, starting in
/// `folder`. None when cancelled. Call on a thread in a COM apartment (com::sta).
pub fn save_as(gif: bool, default_name: &str, folder: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH};
    use windows::core::{HSTRING, PCWSTR};
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let (name, spec, ext) = if gif { (HSTRING::from("GIF (*.gif)"), HSTRING::from("*.gif"), HSTRING::from("gif")) } else { (HSTRING::from("MP4 video (*.mp4)"), HSTRING::from("*.mp4"), HSTRING::from("mp4")) };
        let filters = [COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }];
        d.SetFileTypes(&filters).ok()?;
        d.SetDefaultExtension(&ext).ok()?;
        d.SetFileName(&HSTRING::from(default_name)).ok()?;
        let _ = d.SetOptions(d.GetOptions().ok()? | FOS_OVERWRITEPROMPT);
        let _ = std::fs::create_dir_all(folder);
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(folder.as_os_str()), None) { let _ = d.SetFolder(&item); }
        d.Show(None).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_geometry_rules() {
        let (t, leg, r) = border_geometry(800.0, 600.0, 1.25, false);
        assert_eq!((t, leg, r), (5.0, 55.0, 7.5));
        let (_, leg, r) = border_geometry(60.0, 45.0, 1.0, true); // a small window: the 14 px radius would pass the leg
        assert!((leg - 41.0 / 3.0).abs() < 1e-4, "a third of the shorter side: {leg}");
        assert!((r - (leg - 1.0)).abs() < 1e-4, "radius never more than the leg");
        assert_eq!(border_geometry(800.0, 600.0, 0.5, true).0, 3.0, "pen at least 3 px");
    }

    #[test]
    fn around_rect_stays_on_its_monitor() {
        let mon = RectI { l: 0, t: 0, r: 1920, b: 1080 };
        assert_eq!(around_rect(RectI { l: 100, t: 100, r: 500, b: 400 }, mon, 1.0), RectI { l: 93, t: 93, r: 507, b: 407 });
        assert_eq!(around_rect(RectI { l: 0, t: 0, r: 1920, b: 1040 }, mon, 1.5), RectI { l: 0, t: 0, r: 1920, b: 1051 }, "a maximised window keeps it on screen");
    }

    #[test]
    fn border_visible_rules() {
        assert!(border_visible(false, false, false));
        assert!(!border_visible(true, false, false) && !border_visible(false, true, false) && !border_visible(false, false, true));
    }

    #[test]
    fn dropfiles_layout() {
        let d = dropfiles(&[PathBuf::from(r"C:\a.gif")]);
        assert_eq!(u32::from_le_bytes(d[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(d[16..20].try_into().unwrap()), 1, "wide paths");
        let tail: Vec<u16> = d[20..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(String::from_utf16_lossy(&tail[..8]), r"C:\a.gif");
        assert_eq!(&tail[8..], &[0, 0], "path NUL then the list's NUL");
    }
}
