//! Names and housekeeping shared with the C# app: capture file names, take folder names, error.log lines, the
//! 7-day cleanup of takes and clips.
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Local time, filled in by the platform layer (std has no local time zone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp { pub y: u16, pub mo: u8, pub d: u8, pub h: u8, pub mi: u8, pub s: u8, pub ms: u16 }

/// `Pounce yyyy-MM-dd HH.mm.ss.fff.png`
pub fn capture_name(t: &Stamp) -> String {
    format!("Pounce {:04}-{:02}-{:02} {:02}.{:02}.{:02}.{:03}.png", t.y, t.mo, t.d, t.h, t.mi, t.s, t.ms)
}

/// `yyyyMMdd-HHmmss-fff`
pub fn take_dir_name(t: &Stamp) -> String {
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}", t.y, t.mo, t.d, t.h, t.mi, t.s, t.ms)
}

/// `yyyy-MM-dd HH:mm:ss  {text}` and a blank line, as the C# app's error.log.
pub fn log_line(t: &Stamp, text: &str) -> String {
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}  {text}\n\n", t.y, t.mo, t.d, t.h, t.mi, t.s)
}

/// Appends to the log, creating its folder. A log that can't be written is not worth failing over.
pub fn append_log(path: &Path, line: &str) {
    use std::io::Write;
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) { let _ = f.write_all(line.as_bytes()); }
}

/// Deletes folders and files under `root` not modified for `max_age` (takes and clipboard-only clips stay a week).
pub fn cleanup(root: &Path, max_age: Duration, now: SystemTime) {
    let Some(cutoff) = now.checked_sub(max_age) else { return };
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        if meta.modified().is_ok_and(|m| m < cutoff) {
            let _ = if meta.is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Stamp = Stamp { y: 2026, mo: 11, d: 4, h: 9, mi: 5, s: 7, ms: 42 };

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pounce-core-test-files-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test] fn capture_name_format() { assert_eq!(capture_name(&T), "Pounce 2026-11-04 09.05.07.042.png"); }
    #[test] fn take_dir_format() { assert_eq!(take_dir_name(&T), "20261104-090507-042"); }
    #[test] fn log_line_format() { assert_eq!(log_line(&T, "boom"), "2026-11-04 09:05:07  boom\n\n"); }

    #[test]
    fn append_creates_folder() {
        let p = temp("log").join("sub").join("error.log");
        append_log(&p, "a\n");
        append_log(&p, "b\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\nb\n");
    }

    #[test]
    fn cleanup_removes_only_old() {
        let root = temp("cleanup");
        std::fs::create_dir_all(root.join("old-take")).unwrap();
        std::fs::write(root.join("old.gif"), b"x").unwrap();
        std::fs::write(root.join("new.gif"), b"x").unwrap();
        let eight_days_ago = SystemTime::now() - Duration::from_secs(8 * 86400);
        std::fs::File::options().write(true).open(root.join("old.gif")).unwrap().set_modified(eight_days_ago).unwrap();
        std::fs::File::open(root.join("old-take")).ok(); // directories: set through the std File API below
        set_dir_modified(&root.join("old-take"), eight_days_ago);
        cleanup(&root, Duration::from_secs(7 * 86400), SystemTime::now());
        let left: Vec<String> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["new.gif"]);
    }

    #[test]
    fn cleanup_of_missing_root_is_fine() { cleanup(&temp("none"), Duration::from_secs(1), SystemTime::now()); }

    // Directory mtimes can't be set through std on every platform; the test does it the portable way: create the
    // folder's contents, then touch nothing inside afterwards and backdate via a file handle where the OS allows it.
    fn set_dir_modified(dir: &Path, t: SystemTime) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            let f = std::fs::OpenOptions::new().write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir).unwrap();
            f.set_modified(t).unwrap();
        }
        #[cfg(not(windows))]
        { std::fs::File::open(dir).unwrap().set_modified(t).unwrap(); }
    }
}
