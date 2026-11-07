//! What the shell thread (tray, hotkeys, engine) and the egui thread say to each other. OS-neutral; the Windows
//! implementation is `platform::windows::shell`.
use crate::geom::RectI;
use crate::image::Image;
use std::path::PathBuf;
use pounce_core::hotkey::Action;

/// How a global shortcut stands right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    Ready,
    /// Another app holds it; Pounce keeps trying.
    Taken,
    /// Dev builds leave shortcuts alone unless POUNCE_HOTKEYS is set.
    Off,
}

#[derive(Debug)]
pub enum SnipResult { Image(Image), Color(u32), Cancel }

#[derive(Debug)]
pub enum ShellEvent {
    /// A record shortcut (the Screenshot shortcut snips on the shell thread at once and sends `Snipped`).
    Hotkey(Action),
    TrayLeft,
    /// Pounce was opened again while it runs: show where it is (Preferences).
    ShowPrefs,
    TrayRight { x: i32, y: i32 },
    Snipped(SnipResult),
    Grabbed(Option<Image>),
    HotkeyReady(Action),
    /// The area (and window, 0 for none) picked to record; None when cancelled.
    Picked(Option<(RectI, isize)>),
    /// The rect really recorded (one monitor, even size), or why it couldn't start.
    RecordStarted(Result<RectI, String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ShellCommand {
    /// Interactive snip after `ms` (menu items wait 250 ms so the menu has faded before the grab).
    SnipLater(u32),
    /// The monitor under the mouse after `ms`.
    GrabScreenUnderMouse(u32),
    Balloon { title: String, body: String },
    SetTooltip(String),
    Rebind(Action),
    /// The snip overlay in record mode after `ms` (the tray menu fades first): drag an area or click a window.
    Pick(u32),
    RecordStart { rect: RectI, hwnd: isize, mic: bool, dir: PathBuf },
    /// Shows the recording border around a rect (or a window, when the isize isn't 0), or hides it.
    Border(Option<(RectI, isize)>),
    Suspend,
    /// Answers by setting the shell's pong counter (`Shell::rebind_all` waits on it).
    Ping(u64),
    Quit,
}

/// Tray tooltip (Program.cs ShowHotkeyState), cut to the 63 characters a tray tooltip shows.
pub fn tooltip(shot: &str, state: KeyState) -> String {
    let t = match state {
        KeyState::Ready => format!("Pounce · {shot}"),
        KeyState::Taken => format!("Pounce · {shot} taken, click to capture"),
        KeyState::Off => "Pounce · shortcuts off in dev builds, click to capture".to_string(),
    };
    t.chars().take(63).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_text() {
        assert_eq!(tooltip("Ctrl+Shift+S", KeyState::Ready), "Pounce · Ctrl+Shift+S");
        assert_eq!(tooltip("Ctrl+Shift+S", KeyState::Taken), "Pounce · Ctrl+Shift+S taken, click to capture");
        assert_eq!(tooltip("Ctrl+Shift+S", KeyState::Off), "Pounce · shortcuts off in dev builds, click to capture", "nothing else holds it");
        assert_eq!(tooltip(&"X".repeat(70), KeyState::Ready).chars().count(), 63);
    }
}
