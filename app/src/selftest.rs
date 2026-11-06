//! `pounce.exe --selftest`: the checks that need the real desktop (the rest are `cargo test`). Exit code = failures.
//! Nothing is shown or saved: the grab is 64x48 px held in memory.
use pounce_core::hotkey::{Action, Hotkey};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole};

pub fn run() -> i32 {
    // a windows-subsystem exe has no console: borrow the caller's, or open one
    unsafe { if AttachConsole(ATTACH_PARENT_PROCESS).is_err() { let _ = AllocConsole(); } }
    let mut fails = 0;
    let mut check = |name: &str, ok: bool| { println!("{name}: {}", if ok { "ok" } else { "FAIL" }); if !ok { fails += 1; } };

    check("hotkeys", Action::all().iter().all(|a| Hotkey::parse(&a.default_hotkey().to_string()) == Some(a.default_hotkey())));

    let init = pounce_engine::init();
    if let Err(e) = &init { println!("engine: {e}"); }
    check("engine", init.is_ok());

    let (work, _) = crate::platform::windows::window::primary_work_area();
    let r = pounce_engine::RECT { left: work.l + 8, top: work.t + 8, right: work.l + 72, bottom: work.t + 56 };
    let ok = pounce_engine::grab(r).is_ok_and(|(px, stride)| {
        let a = |x: usize, y: usize| px[y * stride + x * 4 + 3];
        stride >= 64 * 4 && px.len() >= stride * 48 && a(10, 10) == 255 && a(63, 47) == 255
    });
    check("engine grab", ok);
    pounce_engine::release();

    // the editor's drawing and Windows OCR, on a picture made here (nothing on screen)
    use pounce_core::annot::{Annot, SWATCHES};
    let mut b = pounce_core::edit::Bgra { px: vec![255; 900 * 120 * 4], w: 900, h: 120 };
    let baked = crate::platform::windows::bake::bake(&mut b, &Annot::Callout { at: (10.0, 20.0), text: "Contact jane.doe@example.com today".into(), color: SWATCHES[4], u: 1.0 });
    check("bake", baked.is_ok() && b.px.chunks(4).any(|p| p[0] < 100));
    match crate::platform::windows::ocr::read(&b) {
        Ok(lines) => check("ocr", lines.iter().flatten().any(|w| w.text.contains("jane.doe@example.com"))),
        Err(crate::platform::windows::ocr::OcrError::Unavailable) => println!("ocr: unavailable (no OCR language installed)"),
        Err(e) => { println!("ocr: {e:?}"); check("ocr", false); }
    }

    // OCR then redaction, end to end (C# "ocr missed"): every planted kind is found on a picture made here
    let planted = [("Emails", "Mail jane.doe@example.com today"), ("Phone numbers", "Call (206) 555-0134 now"), ("IP addresses", "Server 10.20.30.40 is down"),
        ("Addresses", "Ship to 1200 Harbor St, Suite 100 today"), ("Postal codes", "Zip 62701-2024 office")];
    let mut sheet = pounce_core::edit::Bgra { px: vec![255; 900 * 320 * 4], w: 900, h: 320 };
    for (i, (_, line)) in planted.iter().enumerate() {
        let _ = crate::platform::windows::bake::bake(&mut sheet, &Annot::Callout { at: (10.0, 20.0 + 60.0 * i as f32), text: (*line).into(), color: SWATCHES[4], u: 1.0 });
    }
    if let Ok(lines) = crate::platform::windows::ocr::read(&sheet) {
        let kinds: Vec<&pounce_core::redact::Kind> = pounce_core::redact::kinds().iter().collect();
        let found: Vec<&str> = lines.iter().flat_map(|l| {
            let words: Vec<&str> = l.iter().map(|w| w.text.as_str()).collect();
            pounce_core::redact::find(&words, &kinds).into_iter().map(|h| h.kind)
        }).collect();
        let missed: Vec<&str> = planted.iter().map(|p| p.0).filter(|k| !found.contains(k)).collect();
        if !missed.is_empty() { println!("ocr missed: {}", missed.join(", ")); }
        check("ocr redact", missed.is_empty());
    }
    // a 1 s take of a 64x64 area (no border, no bar, no mic), exported to a GIF; all of it deleted
    let dir = std::env::temp_dir().join(format!("pounce-selftest-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let area = windows::Win32::Foundation::RECT { left: work.l + 8, top: work.t + 8, right: work.l + 72, bottom: work.t + 72 };
    let took = pounce_engine::record::start(area, 0, &dir.to_string_lossy()).and_then(|_| {
        std::thread::sleep(std::time::Duration::from_secs(1));
        pounce_engine::record::stop()
    });
    let gif = dir.join("selftest.gif");
    let ok = match took {
        Ok(s) if s.frames > 0 => {
            let job = crate::platform::windows::record::ExportJob { dir: dir.clone(), out: gif.clone(), gif: true, fps: 15, max_width: 64,
                segs: vec![(0, 1000, 1.0)], zooms: vec![], look: pounce_core::vedit::Look::framed(false) };
            match crate::platform::windows::record::export(&job) { Ok(()) => std::fs::metadata(&gif).is_ok_and(|m| m.len() > 0), Err(e) => { println!("record: {e}"); false } }
        }
        Ok(_) => { println!("record: no frames"); false }
        Err(e) => { println!("record: {e}"); false }
    };
    // the video editor's preview and waveform on that take
    let editor = ok && pounce_engine::player::Player::open_image(&dir.to_string_lossy(), (64, 64)).is_ok_and(|p| p.duration_ms() > 0.0)
        && pounce_engine::player::audio_peaks(&dir.to_string_lossy(), 100).is_ok();
    let _ = std::fs::remove_dir_all(&dir);
    check("record", ok);
    check("video editor", editor);
    println!("selftest: {fails} failed");
    fails
}
