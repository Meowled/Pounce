//! Install for one person, no admin (Install.cs): the rules for when the welcome window offers it.
use std::path::Path;

/// `exe` is the copy in `dir` (case-insensitive, as Windows paths are).
pub fn is_installed(exe: &Path, dir: &Path) -> bool {
    exe.parent().is_some_and(|p| p.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(dir.to_string_lossy().trim_end_matches('\\')))
}

/// This exact build of the exe: its path, size and time written. "Not now" is remembered for this, so a new exe saved
/// over the old one (an update, or the Rust app over the C# one) asks again (user 2026-11-05).
pub fn build_id(exe: &Path) -> String {
    let m = std::fs::metadata(exe).ok();
    let written = m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{}|{}|{}", exe.to_string_lossy(), m.map_or(0, |m| m.len()), written)
}

/// Not for the installed copy or a developer's build. "Not now" (`no_install`, a `build_id`) is remembered per build,
/// except while a copy is installed: then the window is also the way to Update or Uninstall.
pub fn should_offer(exe: &Path, dir: &Path, dev: bool, installed_exists: bool, no_install: &str) -> bool {
    !is_installed(exe, dir) && !dev && (installed_exists || !no_install.eq_ignore_ascii_case(&build_id(exe)))
}

pub const RUNNING: &str = "Pounce is running. Right-click its tray icon, Exit, then try again.";
pub const BLOCKED: &str = "Windows blocked the copy. Try Uninstall, then Install again.";
pub const UNINSTALLED: &str = "Pounce is uninstalled. Your captures and settings are still here.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offer_rules() {
        let dir = Path::new(r"C:\Users\a\AppData\Local\Programs\Pounce");
        let installed = Path::new(r"c:\users\A\appdata\local\programs\pounce\Pounce.exe");
        let download = Path::new(r"C:\Users\a\Downloads\Pounce.exe");
        assert!(is_installed(installed, dir) && !is_installed(download, dir));
        assert!(!should_offer(installed, dir, false, true, ""), "never for the installed copy");
        assert!(!should_offer(download, dir, true, false, ""), "never for a developer's build");
        assert!(should_offer(download, dir, false, false, ""), "first open");
        assert!(should_offer(download, dir, false, false, r"C:\Other\Pounce.exe"), "another file asks again");
        assert!(should_offer(download, dir, false, true, &build_id(download)), "with a copy installed it always shows");
    }

    #[test]
    fn not_now_is_for_this_build() {
        let dir = Path::new(r"C:\Users\a\AppData\Local\Programs\Pounce");
        let exe = std::env::temp_dir().join(format!("pounce-build-id-{}.exe", std::process::id()));
        std::fs::write(&exe, b"v1").unwrap();
        let not_now = build_id(&exe);
        assert!(!should_offer(&exe, dir, false, false, &not_now), "Not now for this build");
        assert!(should_offer(&exe, dir, false, false, &exe.to_string_lossy()), "an old path-only answer (the C# app) asks again");
        std::fs::write(&exe, b"version 2").unwrap();
        assert!(should_offer(&exe, dir, false, false, &not_now), "a new exe in the same place asks again");
        let _ = std::fs::remove_file(&exe);
    }
}
