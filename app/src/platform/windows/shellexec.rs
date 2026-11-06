//! Opening things through the shell, and an app's display name (Prefs.AppName).
use std::path::Path;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

/// Starts `app` with `"path"` as its argument (Process.Start with UseShellExecute). False on failure.
pub fn open_with(app: &str, path: &Path) -> bool {
    let args = HSTRING::from(format!("\"{}\"", path.display()));
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(app), &args, None, SW_SHOWNORMAL) }.0 as isize > 32
}

/// Opens a folder (or file) with its default handler.
pub fn open(path: &Path) -> bool {
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(path.as_os_str()), None, None, SW_SHOWNORMAL) }.0 as isize > 32
}

/// "Paint" for mspaint.exe, else the file's description (its version info), else the file name without extension.
pub fn app_name(app: &str) -> String {
    let p = Path::new(app);
    if p.file_name().is_some_and(|f| f.eq_ignore_ascii_case("mspaint.exe")) { return "Paint".into(); }
    if p.exists() && let Some(d) = file_description(p) { return d; }
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| app.to_string())
}

fn file_description(p: &Path) -> Option<String> {
    let name = HSTRING::from(p.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&name, None);
        if size == 0 { return None; }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&name, None, size, data.as_mut_ptr().cast()).ok()?;
        // the first language/code page listed in the file's translation table
        let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
        if !VerQueryValueW(data.as_ptr().cast(), w!(r"\VarFileInfo\Translation"), &mut ptr, &mut len).as_bool() || len < 4 { return None; }
        let t = std::slice::from_raw_parts(ptr as *const u16, 2);
        let key = HSTRING::from(format!(r"\StringFileInfo\{:04x}{:04x}\FileDescription", t[0], t[1]));
        if !VerQueryValueW(data.as_ptr().cast(), &key, &mut ptr, &mut len).as_bool() || len == 0 { return None; }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize));
        let s = s.trim_end_matches('\0').trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_name_rules() {
        assert_eq!(app_name("mspaint.exe"), "Paint");
        assert_eq!(app_name(r"C:\Windows\System32\MSPAINT.EXE"), "Paint");
        assert_eq!(app_name(r"C:\Windows\explorer.exe"), "Windows Explorer"); // from its version info
        assert_eq!(app_name(r"C:\nowhere\Some Tool.exe"), "Some Tool");
        // our own exe carries its version info (pounce.rc): the stage 1 "strings read empty" check
        let ours = Path::new(env!("CARGO_MANIFEST_DIR")).join(r"target\release\pounce.exe");
        if ours.exists() { assert_eq!(app_name(&ours.to_string_lossy()), "Pounce"); }
    }
}
