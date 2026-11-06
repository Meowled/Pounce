<div align="center">

<img src="docs/images/logo.png" width="112" alt="Pounce logo: a cat leaping into a capture frame">

# Pounce

**Screenshots, GIFs and videos for Windows, straight to your clipboard.**

Press a shortcut, drag a region or click a window, and it's on your clipboard, ready to paste.
Mark it up, blur what's private, or record it, all from one small, fast native app.

[![CI](https://github.com/Meowled/Pounce/actions/workflows/ci.yml/badge.svg)](https://github.com/Meowled/Pounce/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Meowled/Pounce?label=download&color=e5484d)](https://github.com/Meowled/Pounce/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Windows 10 2004+ and 11](https://img.shields.io/badge/Windows-10%202004%2B%20%7C%2011-0078d4)
![Written in Rust](https://img.shields.io/badge/written%20in-Rust-b7410e)

[**Download**](https://github.com/Meowled/Pounce/releases/latest) ·
[Features](#features) ·
[Shortcuts](#shortcuts) ·
[Privacy](#privacy) ·
[Building](#building-from-source) ·
[Contributing](CONTRIBUTING.md)

<br>

<img src="docs/images/editor.png" width="860" alt="The Pounce editor: a capture with a box, an arrow and numbered steps on it">

</div>

## Why Pounce

- **Fast.** The capture overlay is up in a few milliseconds. It's GPU-drawn and kept warm, so the shortcut never makes you wait.
- **One small file.** A single 13 MB executable with no runtime to install and no admin rights needed.
- **Private by default.** No account, no cloud and no telemetry. Pounce never connects to the internet. Your captures stay on your PC.
- **Out of your way.** It lives in the tray and a small paw in the corner. It hides itself from your own screenshots and screen shares.

## Features

### Capture

- **Region, window or screen.** Drag an area, click a window to capture just that window (even when something covers it), or capture a whole monitor.
- **Works across monitors.** Mixed DPI, rotated screens and USB docks are handled.
- **3-second delay** for capturing open menus and tooltips.
- **Color picker:** press <kbd>C</kbd> during a capture to copy the color under the cursor as hex (<code>#12AB34</code>).
- **After every capture,** choose any mix of:
  - copy it
  - open it in the editor
  - save it to a folder
  - open it in another app
  - print it

### Edit

- **Annotate:** arrows, boxes, highlights, text callouts and numbered steps, in five colors.
- **Fix:** pixelate, crop, and **Cut Out** (remove a strip and join the two sides).
- **Smart Redact.** Pounce reads the text in your capture (Windows' own on-device OCR) and blacks out what you pick:
  - emails
  - phone numbers
  - addresses
  - postal codes
  - SSNs
  - card numbers
  - IP addresses
  - keys and tokens
  - every number
- **Copy Text** turns the words in an image into text you can paste.
- **Pin** floats a capture above every window, for reference while you work.

### Record

<table>
  <tr>
    <td width="50%"><img src="docs/images/gif.png" alt="The GIF window: preview, trim bar, frame rate, width and size estimate"></td>
    <td width="50%"><img src="docs/images/video.png" alt="The video editor: preview, Look and Cursor options, timeline with zoom and audio tracks"></td>
  </tr>
  <tr>
    <td><b>GIFs</b>: trim, then choose the frame rate and width. The estimated file size updates as you go.</td>
    <td><b>Videos</b>: H.264 MP4 with your mic. Split, speed up, delete parts, and add zooms by hand or with <b>Auto-zoom</b>, which follows your clicks.</td>
  </tr>
</table>

- **Record an area or one window.** Window recording follows the window as it moves.
- **Background and cursor:** a gradient or solid backdrop, a smoothed cursor and click ripples.
- **Export or copy:** save an MP4 or GIF, or copy the file straight to the clipboard to paste into chat.

### Stay out of the way

<table>
  <tr>
    <td width="50%"><img src="docs/images/panel.png" alt="The capture panel: modes on the left, switches, the red paw button"></td>
    <td width="50%"><img src="docs/images/preferences.png" alt="Preferences: shortcuts, after every capture, capture options"></td>
  </tr>
  <tr>
    <td><b>The capture panel</b> tucks into the bottom-right corner and opens when you hover it. Turn it off, or turn off its box so only the red button shows.</td>
    <td><b>Preferences</b>: every shortcut can be changed, and every option is one click.</td>
  </tr>
</table>

## Install

1. Download **`Pounce Setup.exe`** from the [latest release](https://github.com/Meowled/Pounce/releases/latest).
2. Run it and press **Install**. No admin rights are needed. Pounce installs for you alone, in `%LOCALAPPDATA%\Programs\Pounce`.
3. Pick your shortcuts:
   - **Start Menu:** on by default
   - **Desktop shortcut:** off by default

To update, run a newer `Pounce Setup.exe` and press **Update**. To uninstall, run it again and press **Uninstall**. Your captures and settings stay.

> [!NOTE]
> Releases may not be code-signed yet. If Windows SmartScreen says "Windows protected your PC", choose **More info → Run anyway**. Every release lists its SHA-256 so you can check the download.

<p align="center"><img src="docs/images/setup.png" width="420" alt="Pounce Setup: shortcuts, Start Menu and desktop switches, Install"></p>

## Shortcuts

| Action | Default | |
|---|---|---|
| Screenshot | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>S</kbd> | Drag a region or click a window. <kbd>Enter</kbd> takes the whole screen, <kbd>C</kbd> copies the color under the cursor, arrow keys nudge, <kbd>Esc</kbd> cancels |
| Record a GIF | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>G</kbd> | Press again, or click the paw, to stop |
| Record a video | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>Alt</kbd> <kbd>R</kbd> | With your mic, if you turn it on |

In the editor:

| Key | Does |
|---|---|
| <kbd>A</kbd> <kbd>R</kbd> <kbd>H</kbd> <kbd>T</kbd> <kbd>N</kbd> | Arrow, Box, Highlight, Text, Step |
| <kbd>Ctrl</kbd> <kbd>C</kbd> · <kbd>Ctrl</kbd> <kbd>S</kbd> | Copy · Save |
| <kbd>Ctrl</kbd> <kbd>Z</kbd> · <kbd>Ctrl</kbd> <kbd>Y</kbd> | Undo · Redo |
| <kbd>Ctrl</kbd> <kbd>R</kbd> · <kbd>Ctrl</kbd> <kbd>T</kbd> · <kbd>Ctrl</kbd> <kbd>P</kbd> | Smart Redact · Copy Text · Pin |

The tray icon does the same things: left-click to capture, right-click for everything else.

## Privacy

Pounce has no network code. It never uploads, phones home or checks for updates by itself.

| What | Where | Kept |
|---|---|---|
| Settings | `%LOCALAPPDATA%\Pounce\settings.txt` | Until you uninstall and delete it |
| Recordings in progress | `%LOCALAPPDATA%\Pounce\takes` | 7 days |
| Clipboard-only clips | `%LOCALAPPDATA%\Pounce\clips` | 7 days |
| Saved captures | Your folder (default: `Pictures\Pounce`) | Yours |
| Error log | `%LOCALAPPDATA%\Pounce\error.log` | Local only, never sent |

Text recognition for Smart Redact and Copy Text uses Windows' built-in OCR, which runs entirely on your PC.

## Building from source

You need Windows 10 2004+ or Windows 11 (x64).

### Set up a new PC

Do this once per PC. Rust on Windows also needs Microsoft's C++ build tools and the Windows SDK to link the exe.

1. **Install Rust.** Download and run `rustup-init.exe` from [rustup.rs](https://rustup.rs).
   - If it says Visual Studio is missing, choose **1) Quick install via the Visual Studio Community installer**.
     Let the Visual Studio Installer finish, then return to the Rust window.
   - Accept the default Rust install (option **1**).
2. **Install Git:** `winget install --id Git.Git -e`. Or skip Git: on GitHub, choose **Code > Download ZIP** and unzip
   it.
3. **Close PowerShell and open a new window.** Windows only gives new windows the updated `PATH`, so the window you
   installed from can't find `cargo` yet. Then check that both commands print a version:

```powershell
cargo --version   # 1.95 or newer (egui needs it)
git --version
```

Already have Visual Studio? Open the Visual Studio Installer, choose **Modify** and make sure **Desktop development
with C++** is ticked. It includes the MSVC build tools and the Windows SDK.

### Build

```powershell
git clone https://github.com/Meowled/Pounce
cd Pounce
cargo build --release --manifest-path app/Cargo.toml   # -> app/target/release/pounce.exe
./publish.ps1                                           # release build + self-test -> publish/Pounce Setup.exe
```

The first build downloads the dependencies and takes a few minutes. Later builds are much faster.

### If the build fails

| You see | Fix |
|---|---|
| `cargo : The term 'cargo' is not recognized` | Rust isn't installed, or this PowerShell window was open before you installed it. Do step 1 above, then open a new window. |
| ``linker `link.exe` not found`` | The C++ build tools are missing. In the Visual Studio Installer, add **Desktop development with C++**. |
| `rc.exe not found: building without the icon` | The Windows SDK is missing. It comes with **Desktop development with C++**. The app still builds, just without its icon. |
| `rustc 1.xx is not supported by the following packages`, or an error about `edition2024` | Your Rust is older than 1.95. Run `rustup update`. |
| `running scripts is disabled on this system` | PowerShell blocks local scripts by default. Allow them for your account once: `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned`. |

A build run from its `target` folder is a **dev build**:
- it uses separate settings
- it never offers to install
- global shortcuts are off unless you set `POUNCE_HOTKEYS=1`

So it can run beside an installed copy.

### Tests

```powershell
cargo test --release --manifest-path core/Cargo.toml   # logic, no OS code
cargo test --release --manifest-path app/Cargo.toml    # UI tests (egui_kittest), no GPU needed
app/target/release/pounce.exe --selftest               # end to end on a real desktop; exit code = failures
```

The engine's tests record your screen and microphone for a moment. Run them on an unlocked desktop:
`cargo test --release --manifest-path engine/Cargo.toml --lib -- --test-threads=1`.

The screenshots in this README come from the real UI code. To regenerate them:
`cargo test --release --manifest-path app/Cargo.toml -- --ignored readme_shot`
(run the `readme_shot_x` and `readme_shot_y` tests last).

### How it's built

| Crate | What it does |
|---|---|
| [`core/`](core) | Settings, shortcuts, files, redaction rules, edit and video models. No OS code; it builds on Linux too. |
| [`engine/`](engine) | GPU screen capture and overlay (DXGI, Direct2D), recording (Media Foundation H.264/AAC), export, preview player |
| [`app/`](app) | The tray app: [egui](https://github.com/emilk/egui) windows on [wgpu](https://wgpu.rs) (DirectX 12). Windows-specific parts live in `app/src/platform/windows`. |

Dependencies are deliberately few and well known: egui and eframe, wgpu, Microsoft's [`windows`](https://github.com/microsoft/windows-rs) crates, `regex`, `serde_json` and `png`.

## Roadmap

- [ ] Code-signed releases
- [ ] Opt-in update check (off by default, so Pounce stays offline)
- [ ] Linux (Arch first): `core` is ready; the platform layer is next

Ideas and bug reports are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). Third-party notices are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
