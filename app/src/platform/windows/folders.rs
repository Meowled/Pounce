//! Known folders (C# Environment.SpecialFolder): Pictures follows OneDrive / folder redirection.
use std::path::PathBuf;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_Pictures, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};

/// The user's Pictures folder as Explorer shows it (OneDrive-redirected on many work PCs).
pub fn pictures() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Pictures, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_save_folder_is_the_real_pictures_folder() {
        let pics = pictures().expect("a Pictures folder");
        assert!(pics.is_dir(), "{pics:?}");
        assert_eq!(crate::actions::default_folder(), pics.join("Pounce"));
    }
}
