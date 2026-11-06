//! error.log: "a glitch should leave a trace, not silently break". Same file and line format as the C# app.
use std::path::PathBuf;
use std::sync::OnceLock;

static LOG: OnceLock<PathBuf> = OnceLock::new();

/// Where `error` writes; set once at startup.
pub fn init(path: PathBuf) { let _ = LOG.set(path); }

pub fn error(text: &str) {
    let Some(path) = LOG.get() else { return };
    pounce_core::files::append_log(path, &pounce_core::files::log_line(&crate::platform::windows::time::now(), text));
}

/// Panics anywhere are logged with their place; the tray app keeps running where it can.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        let msg = info.payload().downcast_ref::<&str>().map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
        error(&format!("panic: {msg}{place}"));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_appends() {
        let p = std::env::temp_dir().join("pounce-app-test-log").join("error.log");
        let _ = std::fs::remove_file(&p);
        init(p.clone());
        error("first");
        error("second");
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("  first\n\n") && text.contains("  second\n\n"), "{text}");
        assert!(text.starts_with("20"), "starts with the date: {text}");
    }
}
