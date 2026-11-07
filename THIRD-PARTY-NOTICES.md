# Third-party notices

Pounce contains code ported from the following project.

## OpenScreen

- Source: https://github.com/getopenscreen/openscreen
- Used in: `core/src/wand.rs` (auto-zoom planner, ported from the C# `Wand.cs`, from `src/lib/ai-edition/timeline/zoom-suggestions.ts`) and
  `engine/src/camera.rs` (zoom timing, easing, chained pan, dead zone, follow spring and lookahead, from
  `crates/compositor/src/regions.rs`, `crates/compositor/src/cursor.rs`, `crates/compositor/src/camera.rs` and
  `src/lib/zoomMath/constants.ts`).
- License: MIT

```
MIT License

Copyright (c) 2025 Siddharth Vaddem
Copyright (c) 2025-2026 OpenScreen contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Fonts embedded by egui

`Pounce Setup.exe` embeds egui's default fonts (crate `epaint_default_fonts`):

- Ubuntu Light: Ubuntu Font Licence 1.0
- Noto Emoji and emoji-icon-font: SIL Open Font License 1.1

The full texts ship with that crate: https://github.com/emilk/egui/tree/main/crates/epaint_default_fonts

## Rust crates

All other dependencies are Rust crates under permissive licenses:
- MIT
- Apache-2.0
- BSD-2-Clause and BSD-3-Clause
- ISC
- Zlib
- BSL-1.0
- Unicode-3.0
- Unlicense

`deny.toml` lists the allowed set, and CI checks it. For each crate's name, version and license, run
`cargo deny list` in `core/`, `engine/` or `app/`.
