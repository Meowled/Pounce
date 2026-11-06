//! Global shortcuts: the C# app's rules (Hotkeys.cs), names (WinForms `Keys`) and settings keys, so a teammate's
//! saved shortcuts read the same after the switch.
use crate::keynames::NAMES;
use crate::settings::Settings;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action { Screenshot, RecordGif, RecordVideo }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey { pub vk: u16, pub ctrl: bool, pub shift: bool, pub alt: bool, pub win: bool }

const VK_ESCAPE: u16 = 0x1B;
// Shift, Ctrl, Alt (Menu), left/right Win: a modifier on its own is never "the key".
const MODIFIER_KEYS: [u16; 5] = [0x10, 0x11, 0x12, 0x5B, 0x5C];

impl Action {
    pub fn all() -> [Action; 3] { [Action::Screenshot, Action::RecordGif, Action::RecordVideo] }

    pub fn label(self) -> &'static str {
        match self { Action::Screenshot => "Screenshot", Action::RecordGif => "Record GIF", Action::RecordVideo => "Record video" }
    }

    pub fn setting_key(self) -> &'static str {
        match self { Action::Screenshot => "Hotkey.Screenshot", Action::RecordGif => "Hotkey.RecordGif", Action::RecordVideo => "Hotkey.RecordVideo" }
    }

    pub fn default_hotkey(self) -> Hotkey {
        let k = |c: u8, alt| Hotkey { vk: c as u16, ctrl: true, shift: true, alt, win: false };
        match self { Action::Screenshot => k(b'S', false), Action::RecordGif => k(b'G', false), Action::RecordVideo => k(b'R', true) } // Ctrl+Shift+R is browser reload
    }
}

/// The saved shortcut for `a`, or its default when missing or unparsable.
pub fn get(s: &Settings, a: Action) -> Hotkey { Hotkey::parse(&s.get_str(a.setting_key(), "")).unwrap_or(a.default_hotkey()) }

fn key_name(vk: u16) -> String {
    match vk {
        0x30..=0x39 => ((b'0' + (vk - 0x30) as u8) as char).to_string(),
        VK_ESCAPE => "Esc".into(),
        _ => NAMES.iter().find(|n| n.0 == vk).map_or_else(|| vk.to_string(), |n| n.1.to_string()),
    }
}

fn parse_key(s: &str) -> Option<u16> {
    let b = s.as_bytes();
    if b.len() == 1 && b[0].is_ascii_alphanumeric() { return Some(b[0].to_ascii_uppercase() as u16); }
    if s.eq_ignore_ascii_case("Esc") { return Some(VK_ESCAPE); }
    NAMES.iter().find(|n| n.1.eq_ignore_ascii_case(s) || n.2.iter().any(|a| a.eq_ignore_ascii_case(s)))
        .map(|n| n.0).filter(|vk| !MODIFIER_KEYS.contains(vk))
}

// A global shortcut needs Ctrl, Alt or Win: Shift alone would swallow capital letters everywhere. Alt with F4, Tab,
// Space or Esc is how Windows closes and switches windows; never take those.
fn allowed(vk: u16, ctrl: bool, alt: bool, win: bool) -> bool {
    (ctrl || alt || win) && !(alt && !ctrl && !win && matches!(vk, 0x73 | 0x09 | 0x20 | VK_ESCAPE))
}

impl Hotkey {
    /// "ctrl+shift+s" etc., any order, any case. None without exactly one non-modifier key and an allowed modifier.
    pub fn parse(text: &str) -> Option<Hotkey> {
        let (mut ctrl, mut shift, mut alt, mut win, mut key) = (false, false, false, false, None);
        for raw in text.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            match raw.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "shift" => shift = true,
                "alt" => alt = true,
                "win" | "windows" => win = true,
                _ => {
                    if key.is_some() { return None; }
                    key = Some(parse_key(raw)?);
                }
            }
        }
        let vk = key?;
        allowed(vk, ctrl, alt, win).then_some(Hotkey { vk, ctrl, shift, alt, win })
    }

    /// From a key event (Win is never captured). None for a bare modifier or a combo that isn't allowed.
    pub fn from_key_event(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<Hotkey> {
        if vk == 0 || MODIFIER_KEYS.contains(&vk) { return None; }
        allowed(vk, ctrl, alt, false).then_some(Hotkey { vk, ctrl, shift, alt, win: false })
    }

    pub fn caps(&self) -> Vec<String> {
        let mut c: Vec<String> = [(self.ctrl, "Ctrl"), (self.shift, "Shift"), (self.alt, "Alt"), (self.win, "Win")]
            .iter().filter(|m| m.0).map(|m| m.1.to_string()).collect();
        c.push(key_name(self.vk));
        c
    }

    /// RegisterHotKey modifiers: ALT 1, CONTROL 2, SHIFT 4, WIN 8, always NOREPEAT.
    pub fn mods(&self) -> u32 {
        (self.alt as u32) | (self.ctrl as u32) << 1 | (self.shift as u32) << 2 | (self.win as u32) << 3 | 0x4000
    }

    /// Shortcuts other everyday apps already use: allowed, but worth a warning.
    pub fn clash_warning(&self) -> Option<&'static str> {
        Some(match self.to_string().as_str() {
            "Ctrl+Shift+R" => "Browsers use this to reload.",
            "Ctrl+Shift+T" => "Browsers use this to reopen a tab.",
            "Ctrl+Shift+N" => "Browsers use this for a private window.",
            "Ctrl+Shift+M" => "Teams uses this to mute.",
            "Ctrl+Shift+E" => "Teams uses this to share your screen.",
            "Ctrl+Shift+O" => "Teams uses this to turn your camera on or off.",
            "Ctrl+Shift+K" => "Teams uses this to raise your hand.",
            "Ctrl+Shift+Esc" => "Windows uses this for Task Manager.",
            _ => return None,
        })
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.caps().join("+")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_G: u16 = 0x47;
    const VK_F4: u16 = 0x73;
    const VK_TAB: u16 = 0x09;
    const VK_SPACE: u16 = 0x20;

    fn p(s: &str) -> Option<String> { Hotkey::parse(s).map(|h| h.to_string()) }

    // Ported one-to-one from Program.cs HotkeyChecks.
    #[test] fn parse_lower_case() { assert_eq!(p("ctrl+shift+s").as_deref(), Some("Ctrl+Shift+S")); }
    #[test] fn canonical_order() { assert_eq!(p("Shift+Alt+Ctrl+r").as_deref(), Some("Ctrl+Shift+Alt+R")); }
    #[test] fn needs_a_modifier() { assert_eq!(p("S"), None); }
    #[test] fn needs_a_key() { assert_eq!(p("Ctrl+Shift"), None); }
    #[test] fn default_round_trip() {
        for a in Action::all() { assert_eq!(Hotkey::parse(&a.default_hotkey().to_string()), Some(a.default_hotkey()), "{a:?}"); }
    }
    #[test] fn defaults() {
        assert_eq!(Action::Screenshot.default_hotkey().to_string(), "Ctrl+Shift+S");
        assert_eq!(Action::RecordGif.default_hotkey().to_string(), "Ctrl+Shift+G");
        assert_eq!(Action::RecordVideo.default_hotkey().to_string(), "Ctrl+Shift+Alt+R");
    }
    #[test] fn caps() { assert_eq!(Action::Screenshot.default_hotkey().caps(), ["Ctrl", "Shift", "S"]); }
    #[test] fn clash_reload() { assert_eq!(Hotkey::parse("Ctrl+Shift+R").unwrap().clash_warning(), Some("Browsers use this to reload.")); }
    #[test] fn no_clash_for_gif_default() { assert_eq!(Action::RecordGif.default_hotkey().clash_warning(), None); }
    #[test] fn shift_alone_would_eat_capital_letters() {
        assert_eq!(p("Shift+G"), None);
        assert_eq!(Hotkey::from_key_event(VK_G, false, true, false), None);
    }
    #[test] fn system_combos_refused() {
        assert_eq!(Hotkey::from_key_event(VK_F4, false, false, true), None);
        assert_eq!(Hotkey::from_key_event(VK_TAB, false, false, true), None);
        assert_eq!(Hotkey::from_key_event(VK_SPACE, false, false, true), None);
        assert_eq!(p("Alt+F4"), None);
    }
    #[test] fn ctrl_shift_still_fine() {
        assert_eq!(Hotkey::from_key_event(VK_G, true, true, false).map(|h| h.to_string()).as_deref(), Some("Ctrl+Shift+G"));
    }

    // More, from parity section 2.
    #[test] fn every_clash_text() {
        for (combo, text) in [
            ("Ctrl+Shift+R", "Browsers use this to reload."),
            ("Ctrl+Shift+T", "Browsers use this to reopen a tab."),
            ("Ctrl+Shift+N", "Browsers use this for a private window."),
            ("Ctrl+Shift+M", "Teams uses this to mute."),
            ("Ctrl+Shift+E", "Teams uses this to share your screen."),
            ("Ctrl+Shift+O", "Teams uses this to turn your camera on or off."),
            ("Ctrl+Shift+K", "Teams uses this to raise your hand."),
            ("Ctrl+Shift+Esc", "Windows uses this for Task Manager."),
        ] { assert_eq!(Hotkey::parse(combo).unwrap().clash_warning(), Some(text), "{combo}"); }
    }
    #[test] fn esc_digit_and_names() {
        assert_eq!(p("Ctrl+Shift+Esc").as_deref(), Some("Ctrl+Shift+Esc"));
        assert_eq!(p("Ctrl+Shift+Escape").as_deref(), Some("Ctrl+Shift+Esc"));
        assert_eq!(p("ctrl+5").as_deref(), Some("Ctrl+5"));
        assert_eq!(p("Control+Windows+F5").as_deref(), Some("Ctrl+Win+F5"));
        assert_eq!(p("Ctrl+Snapshot").as_deref(), Some("Ctrl+PrintScreen"));
        assert_eq!(p("Ctrl+oemminus").as_deref(), Some("Ctrl+OemMinus"));
        assert_eq!(p("Ctrl+ShiftKey"), None); // a modifier key is not "the key"
        assert_eq!(p("Ctrl+A+B"), None); // exactly one key
    }
    #[test] fn modifier_bits() {
        let h = Hotkey::parse("Ctrl+Shift+Alt+Win+R").unwrap();
        assert_eq!(h.mods(), 1 | 2 | 4 | 8 | 0x4000);
        assert_eq!(h.vk, 0x52);
    }
    #[test] fn settings_fallback() {
        let dir = std::env::temp_dir().join("pounce-core-test-hotkey");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.txt"), "Hotkey.Screenshot=nonsense\r\nHotkey.RecordGif=ctrl+alt+g\r\n").unwrap();
        let s = Settings::load(dir.join("settings.txt"));
        assert_eq!(get(&s, Action::Screenshot).to_string(), "Ctrl+Shift+S");
        assert_eq!(get(&s, Action::RecordGif).to_string(), "Ctrl+Alt+G");
        assert_eq!(get(&s, Action::RecordVideo).to_string(), "Ctrl+Shift+Alt+R");
        assert_eq!(Action::RecordGif.setting_key(), "Hotkey.RecordGif");
        assert_eq!(Action::RecordVideo.label(), "Record video");
    }
}
