//! Copies the exe into the person's own app folder and adds a Start Menu shortcut; removes both. No admin.
use pounce_core::install::{BLOCKED, RUNNING};
use std::path::{Path, PathBuf};

/// `%LOCALAPPDATA%\Programs\Pounce`.
pub fn dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Programs").join("Pounce")
}

fn known(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

/// The Start Menu's Programs folder.
pub fn start_menu() -> PathBuf {
    known(&windows::Win32::UI::Shell::FOLDERID_Programs)
        .unwrap_or_else(|| std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Microsoft\Windows\Start Menu\Programs"))
}

/// The person's desktop (OneDrive's, when it is redirected there).
pub fn desktop() -> PathBuf {
    known(&windows::Win32::UI::Shell::FOLDERID_Desktop).unwrap_or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Desktop"))
}

/// The folder whose shortcuts start with Windows (for this person).
pub fn startup() -> PathBuf {
    known(&windows::Win32::UI::Shell::FOLDERID_Startup)
        .unwrap_or_else(|| std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
}

/// A Pounce shortcut already in `folder` (the setup keeps the choice when updating).
pub fn has_shortcut(folder: &Path) -> bool { folder.join("Pounce.lnk").exists() }

pub fn exists(dir: &Path) -> bool { dir.join("Pounce.exe").exists() }

// what to tell them: a locked file means that copy is running; access denied means IT blocked it
fn why(e: &std::io::Error, deleting: bool) -> String {
    match e.raw_os_error() { Some(5) if !deleting => BLOCKED.into(), _ => RUNNING.into() }
}

/// Copies (or updates) the app as Pounce.exe, whatever the installer is called, and points its shortcuts at the copy;
/// returns the installed exe.
/// `places`: each folder that can hold a Pounce.lnk (Start Menu, desktop) and whether this install wants one there (no
/// = an old one there goes).
pub fn install(exe: &Path, dir: &Path, places: &[(&Path, bool)]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| why(&e, false))?;
    let installed = dir.join("Pounce.exe");
    if let Err(e) = std::fs::copy(exe, &installed) {
        // Windows won't copy over the old copy (read-only, odd permissions): move it aside and copy fresh, as Uninstall
        // then Install would (user 2026-11-05); put it back if the copy still fails
        if e.raw_os_error() != Some(5) || !installed.exists() { return Err(why(&e, false)); }
        let old = dir.join("Pounce.exe.old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&installed, &old).map_err(|_| why(&e, false))?;
        if let Err(e) = std::fs::copy(exe, &installed) { let _ = std::fs::rename(&old, &installed); return Err(why(&e, false)); }
        let _ = std::fs::remove_file(&old);
    }
    for &(folder, wanted) in places {
        let lnk = folder.join("Pounce.lnk");
        if !wanted { let _ = std::fs::remove_file(&lnk); continue; }
        std::fs::create_dir_all(folder).map_err(|e| why(&e, false))?;
        shortcut(&lnk, &installed, dir).map_err(|e| { crate::log::error(&format!("shortcut: {e}")); BLOCKED.to_string() })?;
    }
    Ok(installed)
}

/// Removes the installed app, its shortcuts and its folder (when empty). Captures and settings stay. Fails while that
/// copy runs, before touching anything else.
pub fn uninstall(dir: &Path, places: &[&Path]) -> Result<(), String> {
    let exe = dir.join("Pounce.exe");
    if exe.exists() { std::fs::remove_file(&exe).map_err(|e| why(&e, true))?; }
    let _ = std::fs::remove_file(dir.join("Pounce.exe.old")); // left by an update that couldn't delete it
    for folder in places { let _ = std::fs::remove_file(folder.join("Pounce.lnk")); }
    if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none()) { let _ = std::fs::remove_dir(dir); }
    Ok(())
}

/// A .lnk through IShellLinkW (the COM objects are released at once on drop, so the file is never left open).
fn shortcut(lnk: &Path, target: &Path, workdir: &Path) -> windows::core::Result<()> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};
    crate::platform::windows::com::sta(|| unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        link.SetWorkingDirectory(&HSTRING::from(workdir.as_os_str()))?;
        link.SetDescription(&HSTRING::from("Screenshots, GIFs and videos"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("pounce-install-{name}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); d }

    #[test]
    fn update_replaces_a_copy_windows_wont_overwrite() {
        // a friend's update failed where Uninstall then Install worked (user 2026-11-05): an old copy Windows won't
        // copy over (read-only here) is moved aside and replaced, as a reinstall would
        let (root, dir, menu) = (temp("ro-src"), temp("ro-dir"), temp("ro-menu"));
        std::fs::create_dir_all(&root).unwrap();
        let exe = root.join("Pounce Setup.exe");
        std::fs::write(&exe, b"v1").unwrap();
        let installed = install(&exe, &dir, &[(&menu, true)]).unwrap();
        let mut p = std::fs::metadata(&installed).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&installed, p).unwrap();
        std::fs::write(&exe, b"v2").unwrap();
        assert_eq!(install(&exe, &dir, &[(&menu, true)]), Ok(installed.clone()));
        assert_eq!(std::fs::read(&installed).unwrap(), b"v2");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing left over");
        uninstall(&dir, &[&menu]).unwrap();
        assert!(!dir.exists());
        for d in [root, menu] { let _ = std::fs::remove_dir_all(d); }
    }

    #[test]
    fn install_update_uninstall() {
        let (root, dir, menu, desk) = (temp("src"), temp("dir"), temp("menu"), temp("desk"));
        std::fs::create_dir_all(&root).unwrap();
        let exe = root.join("Pounce Setup.exe"); // the installer the team gets
        std::fs::write(&exe, b"v1").unwrap();
        let installed = install(&exe, &dir, &[(&menu, true), (&desk, true)]).unwrap();
        assert!(installed.ends_with("Pounce.exe"), "installed as the app, not the installer");
        assert_eq!(std::fs::read(&installed).unwrap(), b"v1");
        assert!(menu.join("Pounce.lnk").exists() && desk.join("Pounce.lnk").exists() && exists(&dir), "both shortcuts");
        std::fs::write(&exe, b"v2").unwrap();
        install(&exe, &dir, &[(&menu, true), (&desk, false)]).unwrap();
        assert_eq!(std::fs::read(&installed).unwrap(), b"v2", "update overwrites");
        assert!(!desk.join("Pounce.lnk").exists(), "a shortcut switched off goes");

        // the installed copy running: its file is locked
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&installed).unwrap();
        assert_eq!(install(&exe, &dir, &[(&menu, true), (&desk, false)]).unwrap_err(), RUNNING);
        assert_eq!(uninstall(&dir, &[&menu, &desk]).unwrap_err(), RUNNING);
        assert!(menu.join("Pounce.lnk").exists(), "nothing else touched");
        drop(lock);

        install(&exe, &dir, &[(&menu, true), (&desk, true)]).unwrap();
        uninstall(&dir, &[&menu, &desk]).unwrap();
        assert!(!dir.exists() && !menu.join("Pounce.lnk").exists() && !desk.join("Pounce.lnk").exists(), "everything it added goes");
        for d in [root, menu, desk] { let _ = std::fs::remove_dir_all(d); }
    }
}
