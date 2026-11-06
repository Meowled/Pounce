//! settings.txt, byte-compatible with the C# app (Panel.cs `Settings`): one `key=value` per line, split on the first
//! `=`, key trimmed; booleans "True"/"False" (read case-insensitively); an empty value means "use the default";
//! values lose CR/LF; the whole file is rewritten on every set; IO errors are ignored.
use std::path::PathBuf;

pub struct Settings { path: PathBuf, values: Vec<(String, String)> }

impl Settings {
    pub fn load(path: PathBuf) -> Settings {
        let mut values: Vec<(String, String)> = Vec::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let k = k.trim().to_string();
                match values.iter_mut().find(|(key, _)| *key == k) { Some(e) => e.1 = v.to_string(), None => values.push((k, v.to_string())) }
            }
        }
        Settings { path, values }
    }

    fn raw(&self, key: &str) -> Option<&str> { self.values.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()) }

    pub fn get_bool(&self, key: &str, fallback: bool) -> bool {
        match self.raw(key).map(|v| v.trim().to_ascii_lowercase()) {
            Some(v) if v == "true" => true,
            Some(v) if v == "false" => false,
            _ => fallback,
        }
    }

    pub fn get_str(&self, key: &str, fallback: &str) -> String {
        self.raw(key).filter(|v| !v.is_empty()).unwrap_or(fallback).to_string()
    }

    pub fn set_bool(&mut self, key: &str, value: bool) { self.set_str(key, if value { "True" } else { "False" }); }

    pub fn set_str(&mut self, key: &str, value: &str) {
        let value: String = value.chars().filter(|c| *c != '\r' && *c != '\n').collect(); // one line per key
        match self.values.iter_mut().find(|(k, _)| k == key) { Some(e) => e.1 = value, None => self.values.push((key.to_string(), value)) }
        let text: String = self.values.iter().map(|(k, v)| format!("{k}={v}\r\n")).collect();
        if let Some(dir) = self.path.parent() { let _ = std::fs::create_dir_all(dir); }
        let _ = std::fs::write(&self.path, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, content: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pounce-core-test-settings-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.txt");
        if let Some(c) = content { std::fs::write(&p, c).unwrap(); }
        p
    }

    #[test]
    fn reads_dotnet_file() {
        let s = Settings::load(temp("dotnet", Some(concat!("Copy=True\r\nAutoSave=false\r\n", r"SaveFolder=C:\a=b", "\r\nWeird line\r\n Panel =False\r\n"))));
        assert!(s.get_bool("Copy", false));
        assert!(!s.get_bool("AutoSave", true));
        assert_eq!(s.get_str("SaveFolder", ""), r"C:\a=b");
        assert!(!s.get_bool("Panel", true));
    }

    #[test]
    fn empty_string_means_default() {
        let s = Settings::load(temp("empty", Some("ExternalApp=\r\n")));
        assert_eq!(s.get_str("ExternalApp", "mspaint.exe"), "mspaint.exe");
    }

    #[test]
    fn unparsable_bool_means_default() {
        let s = Settings::load(temp("badbool", Some("Copy=yes\r\n")));
        assert!(s.get_bool("Copy", true));
        assert!(!s.get_bool("Copy", false));
    }

    #[test]
    fn set_rewrites_and_keeps_unknown_keys() {
        let p = temp("rewrite", Some("Zzz=1\r\n"));
        let mut s = Settings::load(p.clone());
        s.set_bool("Copy", false);
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.lines().collect::<Vec<_>>(), ["Zzz=1", "Copy=False"]);
        s.set_bool("Zzz", true);
        assert_eq!(std::fs::read_to_string(&p).unwrap().lines().next(), Some("Zzz=True"));
    }

    #[test]
    fn newlines_stripped() {
        let p = temp("newlines", None);
        let mut s = Settings::load(p.clone());
        s.set_str("A", "x\r\ny");
        assert_eq!(std::fs::read_to_string(&p).unwrap().lines().next(), Some("A=xy"));
        assert_eq!(s.get_str("A", ""), "xy");
    }

    #[test]
    fn missing_file_is_empty() {
        let s = Settings::load(temp("missing", None));
        assert!(s.get_bool("Copy", true));
        assert_eq!(s.get_str("SaveFolder", "d"), "d");
    }
}
