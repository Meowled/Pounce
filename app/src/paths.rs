//! Where Pounce keeps its data. Dev builds (debug, or an exe under a `\target\` folder) use `Pounce-dev` so testing
//! never touches the real settings, log or recordings.
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Paths { pub data: PathBuf, pub dev: bool }

impl Paths {
    pub fn detect() -> Paths {
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        Paths::for_exe(&exe, cfg!(debug_assertions))
    }

    pub fn for_exe(exe: &str, debug: bool) -> Paths {
        let dev = debug || exe.to_ascii_lowercase().contains(r"\target\");
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        Paths { data: base.join(if dev { "Pounce-dev" } else { "Pounce" }), dev }
    }

    pub fn log(&self) -> PathBuf { self.data.join("error.log") }
    pub fn settings(&self) -> PathBuf { self.data.join("settings.txt") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_detection() {
        let p = Paths::for_exe(r"C:\x\target\release\pounce.exe", false);
        assert!(p.dev && p.data.ends_with("Pounce-dev"));
        let p = Paths::for_exe(r"C:\Users\a\AppData\Local\Programs\Pounce\Pounce.exe", false);
        assert!(!p.dev && p.data.ends_with("Pounce"));
        assert!(Paths::for_exe(r"C:\Users\a\AppData\Local\Programs\Pounce\Pounce.exe", true).dev);
    }
}
