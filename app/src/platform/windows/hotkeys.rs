//! Global shortcuts on one window: ids are action index + 1, always MOD_NOREPEAT. Another app may own a combo; the
//! shell's 5 s timer calls `retry` so it starts working the moment that app lets go.
use pounce_core::hotkey::{Action, Hotkey};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey};

pub struct Hotkeys { hwnd: HWND, registered: [bool; 3], pub suspended: bool }

fn index(a: Action) -> usize { Action::all().iter().position(|x| *x == a).unwrap() }

pub fn id(a: Action) -> i32 { index(a) as i32 + 1 }

pub fn action_of(id: i32) -> Option<Action> { Action::all().get((id - 1) as usize).copied() }

impl Hotkeys {
    pub fn new(hwnd: HWND) -> Hotkeys { Hotkeys { hwnd, registered: [false; 3], suspended: false } }

    pub fn is_registered(&self, a: Action) -> bool { self.registered[index(a)] }

    /// (Re)registers `a` as `hk`. False while another app owns it. Safe to call repeatedly; clears `suspended`.
    pub fn register(&mut self, a: Action, hk: Hotkey) -> bool {
        self.suspended = false;
        let i = index(a);
        if std::mem::take(&mut self.registered[i]) { unsafe { let _ = UnregisterHotKey(Some(self.hwnd), id(a)); } }
        self.registered[i] = unsafe { RegisterHotKey(Some(self.hwnd), id(a), HOT_KEY_MODIFIERS(hk.mods()), hk.vk as u32) }.is_ok();
        self.registered[i]
    }

    /// Lets go of every shortcut (Preferences is listening for a new one; RegisterHotKey would swallow the keys).
    pub fn suspend(&mut self) {
        for a in Action::all() { if std::mem::take(&mut self.registered[index(a)]) { unsafe { let _ = UnregisterHotKey(Some(self.hwnd), id(a)); } } }
        self.suspended = true;
    }

    /// Tries every unregistered action again (unless suspended); returns the ones that just started working.
    pub fn retry(&mut self, current: impl Fn(Action) -> Hotkey) -> Vec<Action> {
        if self.suspended { return vec![]; }
        Action::all().into_iter().filter(|&a| !self.is_registered(a) && self.register(a, current(a))).collect()
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) { for a in Action::all() { if self.is_registered(a) { unsafe { let _ = UnregisterHotKey(Some(self.hwnd), id(a)); } } } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::shell::message_window;

    #[test]
    fn hotkey_taken_is_reported() {
        let hk = Hotkey::parse("Ctrl+Alt+Shift+F11").unwrap();
        let other = message_window("PounceTestOther");
        unsafe { RegisterHotKey(Some(other), 99, HOT_KEY_MODIFIERS(hk.mods()), hk.vk as u32).unwrap(); }
        let mut keys = Hotkeys::new(message_window("PounceTestMine"));
        assert!(!keys.register(Action::RecordGif, hk), "another app owns it");
        assert!(!keys.is_registered(Action::RecordGif));
        assert_eq!(keys.retry(|_| hk), Vec::<Action>::new());
        unsafe { UnregisterHotKey(Some(other), 99).unwrap(); }
        let combo = |a| match a {
            Action::RecordGif => hk,
            Action::Screenshot => Hotkey::parse("Ctrl+Alt+Shift+F10").unwrap(),
            Action::RecordVideo => Hotkey::parse("Ctrl+Alt+Shift+F8").unwrap(),
        };
        assert_eq!(keys.retry(combo),
            vec![Action::Screenshot, Action::RecordGif, Action::RecordVideo]);
        assert!(keys.is_registered(Action::RecordGif));
        keys.suspend();
        assert!(keys.suspended && !keys.is_registered(Action::RecordGif));
        assert_eq!(keys.retry(|_| hk), Vec::<Action>::new(), "no retry while suspended");
    }

    #[test]
    fn ids_round_trip() {
        for a in Action::all() { assert_eq!(action_of(id(a)), Some(a)); }
        assert_eq!(action_of(0), None);
        assert_eq!(action_of(4), None);
    }
}
