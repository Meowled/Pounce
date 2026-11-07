//! `cargo run --release --bin bench` — times the hotkey→overlay path on this machine's real monitors and checks the
//! GPU images against GDI. Grabs stay in memory; nothing is saved, and the overlay windows are never shown.
//! `--drag` is the exception: it SHOWS the overlay on every monitor and moves the real mouse for about a second to
//! time a fake drag (see `drag_probe`), then cancels and puts the cursor back.

use std::time::Instant;

use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

fn main() {
    // The host app is per-monitor-v2 aware; match it so coordinates are physical pixels.
    unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
    if std::env::args().any(|a| a == "--export") {
        // 10 s of a 1920x1080 area, then an MP4 export with a zoom and the gradient frame: how long the export takes
        unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
        let m = pounce_engine::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap_or_default();
        let area = windows::Win32::Foundation::RECT { left: m.left, top: m.top, right: m.left + 1920, bottom: m.top + 1080 };
        let dir = std::env::temp_dir().join(format!("pounce-bench-export-{}", std::process::id()));
        let d = dir.to_string_lossy().into_owned();
        if pounce_engine::record::start(area, 0, &d).is_ok() {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let _ = pounce_engine::record::stop();
            let zoom = [pounce_engine::compose::Zoom { start_ms: 3000.0, end_ms: 7000.0, scale: 1.8 }];
            let look = pounce_engine::compose::Look { background: 2, cursor: true, smooth: true, ripple: true };
            let t = Instant::now();
            let r = pounce_engine::export::export_project(&d, &format!("{d}/out.mp4"), pounce_engine::export::Format::Mp4, 15, 960, &[], &zoom, Some(look));
            println!("export 10 s 1920x1080 with zoom + frame: {:?} in {:.1} s", r.map(|_| "ok"), t.elapsed().as_secs_f64());
        }
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    if std::env::args().any(|a| a == "--record") {
        // 10 s of the primary monitor, as recorded; reports CPU (all cores, % of the whole machine) and late ticks
        unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
        let m = pounce_engine::monitors().into_iter().find(|m| m.left <= 0 && m.top <= 0 && m.right > 0 && m.bottom > 0).unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("pounce-bench-{}", std::process::id()));
        let cpu = || {
            use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
            let (mut a, mut b, mut k, mut u) = Default::default();
            unsafe { let _ = GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u); }
            let t = |f: windows::Win32::Foundation::FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
            t(k) + t(u)
        };
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let hd = windows::Win32::Foundation::RECT { left: m.left, top: m.top, right: m.left + 1920, bottom: m.top + 1080 };
        let tall = pounce_engine::monitors().into_iter().find(|r| r.bottom - r.top > r.right - r.left);
        for m in [Some(hd), Some(m), tall].into_iter().flatten() {
        let (c0, t0) = (cpu(), Instant::now());
        match pounce_engine::record::start(m, 0, &dir.to_string_lossy()) {
            Ok(_) => {
                std::thread::sleep(std::time::Duration::from_secs(10));
                match pounce_engine::record::stop() {
                    Ok(s) => {
                        let wall = t0.elapsed().as_secs_f64() * 1000.0;
                        println!("record {}x{} via {}: {} frames, {} late ticks ({:.2}%), CPU {:.1}% of machine ({:.0}% of one core)",
                            m.right - m.left, m.bottom - m.top, if s.gpu { "gpu" } else { "gdi" }, s.frames, s.dropped,
                            100.0 * s.dropped as f64 / s.frames.max(1) as f64, 100.0 * (cpu() - c0) / wall / cores, 100.0 * (cpu() - c0) / wall);
                        if let Ok((w, h, ms)) = pounce_engine::record::probe_mp4(&dir.join("screen.mp4").to_string_lossy()) { println!("  mp4 {w}x{h}, {ms} ms"); }
                    }
                    Err(e) => println!("record stop failed: {e}"),
                }
            }
            Err(e) => println!("record start failed: {e}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
        }
        return;
    }
    // `--displays`: which GPU drives each monitor, and its refresh rate (a slow or cross-GPU monitor feels laggy)
    if std::env::args().any(|a| a == "--displays") {
        use windows::Win32::Graphics::Dxgi::*;
        use windows::Win32::Graphics::Gdi::*;
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().expect("dxgi");
            let mut ai = 0;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                let ad = adapter.GetDesc1().unwrap_or_default();
                let name = String::from_utf16_lossy(&ad.Description).trim_end_matches('\0').to_string();
                let mut oi = 0;
                while let Ok(output) = adapter.EnumOutputs(oi) {
                    let od = output.GetDesc().unwrap_or_default();
                    let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
                    let _ = EnumDisplaySettingsW(windows::core::PCWSTR(od.DeviceName.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm);
                    let r = od.DesktopCoordinates;
                    println!("adapter {ai} '{name}': monitor {}x{} at {},{} rotation {} refresh {} Hz", r.right - r.left, r.bottom - r.top, r.left, r.top, od.Rotation.0, dm.dmDisplayFrequency);
                    oi += 1;
                }
                ai += 1;
            }
        }
        return;
    }
    if std::env::args().any(|a| a == "--drag") {
        if pounce_engine::init().is_err() { println!("init failed"); return; }
        // `--drag N`: N captures in a row, with the process's handles and GDI/USER objects after each (what builds up)
        let runs: u32 = std::env::args().skip_while(|a| a != "--drag").nth(1).and_then(|n| n.parse().ok()).unwrap_or(3);
        let counts = || unsafe {
            use windows::Win32::System::Threading::*;
            let me = GetCurrentProcess();
            let mut handles = 0u32;
            let _ = GetProcessHandleCount(me, &mut handles);
            (handles, GetGuiResources(me, GR_GDIOBJECTS), GetGuiResources(me, GR_USEROBJECTS))
        };
        for run in 1..=runs {
            match pounce_engine::drag_probe(120) {
                Ok(d) => { let (h, gdi, user) = counts(); println!("drag run {run}: {} moves, {} renders, {} monitor draws, avg {:.1} ms, max {:.1} ms, frame latency cap {}, trail {:.1} px, {:.0} fps, first {:?} | handles {h} gdi {gdi} user {user}",
                    d.moves, d.renders, d.monitors_drawn, d.avg_ms, d.max_ms, d.latency_cap, d.trail_px, d.fps, d.first_ms.map(|x| (x * 10.0).round() / 10.0)) },
                Err(e) => println!("drag run {run}: error {e}"),
            }
        }
        pounce_engine::shutdown();
        return;
    }
    let mons = pounce_engine::monitors();
    println!("{} monitor(s): {:?}", mons.len(), mons.iter().map(|r| format!("{}x{}@{},{}", r.right - r.left, r.bottom - r.top, r.left, r.top)).collect::<Vec<_>>());

    let t = Instant::now();
    if pounce_engine::init().is_err() { println!("init failed"); return; }
    println!("init (once, at app start): {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);

    // Correctness: every GPU monitor image should match a GDI copy of the same monitor (orientation included).
    match pounce_engine::shots() {
        Ok(shots) => {
            for s in &shots {
                let Ok(g) = pounce_engine::gdi_grab(s.rect) else { continue };
                let n = s.px.len().min(g.px.len());
                let (mut same, mut total) = (0usize, 0usize);
                for i in (0..n).step_by(4 * 61) {
                    total += 1;
                    if s.px[i..i + 3] == g.px[i..i + 3] { same += 1; }
                }
                println!("  {}x{} via {}: {:.1}% of sampled pixels match GDI", s.width(), s.height(), if s.gpu { "gpu" } else { "gdi" }, 100.0 * same as f64 / total.max(1) as f64);
            }
        }
        Err(e) => println!("shots failed: {e}"),
    }

    match pounce_engine::probe_selftest() { Ok(s) => println!("hover targeting: {s}"), Err(e) => println!("hover targeting: FAIL {e}") }
    println!("{}", pounce_engine::probe_disagreements());
    for r in pounce_engine::window_rects() { println!("overlay window {r}"); }

    for run in 1..=5 {
        match pounce_engine::prepare_only() {
            Ok(t) => println!("capture run {run}: GPU grab {:5.1} ms | overlay on screen {:5.1} ms | all ready {:5.1} ms", t.acquire_ms, t.shown_ms, t.ready_ms),
            Err(e) => println!("capture run {run}: error {e}"),
        }
    }
    pounce_engine::shutdown();
}
