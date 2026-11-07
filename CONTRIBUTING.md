# Contributing to Pounce

Thanks for helping. Bug reports, ideas and pull requests are all welcome.

## Before you start

- **Bugs:** use the bug report form and include your Pounce version (bottom-left of Preferences) and your display setup.
  Most capture bugs depend on monitors, scaling and docks.
- **Bigger changes:** open an issue first, so we can agree on the shape before you spend the time.

## Building and testing

You need Windows 10 2004+ or 11, stable Rust and the Visual Studio C++ build tools. On a new PC, follow
[Set up a new PC](README.md#set-up-a-new-pc) first. Each folder is its own crate, with no workspace:

```powershell
cargo test --release --manifest-path core/Cargo.toml
cargo test --release --manifest-path app/Cargo.toml
cargo clippy --release --all-targets --manifest-path app/Cargo.toml -- -D warnings
cargo build --release --manifest-path app/Cargo.toml
app/target/release/pounce.exe --selftest   # on a real, unlocked desktop
```

A build run from `target/` is a dev build:
- it has its own settings and never offers to install
- global shortcuts stay off unless you set `POUNCE_HOTKEYS=1`

So it runs fine beside an installed copy.

The engine's tests record the screen and microphone, so run them yourself on an unlocked desktop:
`cargo test --release --manifest-path engine/Cargo.toml --lib -- --test-threads=1`.

## How the code is laid out

| Folder | What | Rule |
|---|---|---|
| `core/` | Logic: settings, shortcuts, files, redaction, edit and video models | **No OS calls.** It must keep building on Linux (CI checks this). |
| `engine/` | GPU capture, overlay, recorder, exporter, player | Microsoft's `windows` crates only |
| `app/` | egui windows, tray, setup | OS code lives in `app/src/platform/windows/` |

## What we look for in a PR

- **A test that fails before your change and passes after it.**
  - UI behaviour is tested with `egui_kittest`: find widgets by their accessibility label, so give new controls one.
  - Logic belongs in `core/` with a plain unit test.
- **Reliability over cleverness.** A capture tool has to work on the first try, on every display setup.
- **Dependencies:** only well-known, widely used crates, and say why in the PR. Each new crate is a supply-chain risk
  and something to keep updated. Versions are pinned with `=`.
- **UI text:** short and plain, sentence case, no emojis, no em dashes.
- **Motion:** new windows fade and rise in, and fade out, like the existing ones (`record::opening`).
- **Privacy:** Pounce makes no network calls. A change that adds one needs an issue and an off-by-default setting first.
- **Lint:** clippy is clean with `-D warnings`.
- **Screenshots:** if your change alters a window shown in the README, re-render its screenshot with
  `cargo test --release --manifest-path app/Cargo.toml -- --ignored readme_shot`.

## Releasing (maintainers)

1. Bump `version` in `app/Cargo.toml`, `core/Cargo.toml` and `engine/Cargo.toml`, `FILEVERSION` and `PRODUCTVERSION`
   in `app/pounce.rc`, and the README's download badge (`badge/download-vX.Y.Z`), then merge.
2. Tag `vX.Y.Z` on `main` and push the tag. The Release workflow tests, builds and publishes `Pounce.Setup.exe` with
   its SHA-256.
