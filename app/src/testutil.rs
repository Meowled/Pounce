//! Test helpers shared by the window tests.
use eframe::egui;
use egui_kittest::Harness;

/// Moves the mouse over a grid across the whole window, painting at every point (the C# self-test's hover sweeps:
/// a paint that panics under some hover shows up here). About 40 columns, whatever the size.
pub fn hover_sweep<S>(h: &mut Harness<'_, S>, size: (f32, f32)) {
    let step = (size.0 / 40.0).max(12.0);
    let mut y = 2.0;
    while y < size.1 {
        let mut x = 2.0;
        while x < size.0 { h.event(egui::Event::PointerMoved(egui::pos2(x, y))); h.step(); x += step; }
        y += step;
    }
    h.event(egui::Event::PointerGone);
    h.step();
}

/// Renders the harness at 2x on the GPU and writes `docs/images/<name>.png` (the README's screenshots, from the real
/// UI code). Only the ignored `readme_shot` tests call this: `cargo test --release -- --ignored readme_shot`.
pub fn shot<S>(h: &mut Harness<'_, S>, name: &str) {
    // as a 200% display: the same layout in points, twice the pixels
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(2.0);
    h.run_steps(30); // switches and fades settle
    let img = h.render().expect("render (needs a GPU)");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/images");
    std::fs::create_dir_all(&dir).unwrap();
    let (w, hgt) = (img.width(), img.height());
    let mut bgra = img.into_raw();
    for p in bgra.chunks_mut(4) { p.swap(0, 2); }
    std::fs::write(dir.join(format!("{name}.png")), pounce_core::png::encode_png(&bgra, w, hgt, w as usize * 4)).unwrap();
}

/// A README screenshot made earlier (`docs/images/<name>.png`), as an image: the editors show Pounce's own windows.
pub fn docs_image(name: &str) -> crate::image::Image {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../docs/images/{name}.png"));
    crate::platform::windows::wic::decode_file(&p).expect("run the other readme_shot tests first")
}

/// `img` as a texture of `ctx`, for a preview frame.
pub fn texture(ctx: &egui::Context, img: &crate::image::Image) -> (egui::TextureId, egui::Vec2) {
    let rgba: Vec<u8> = img.packed().chunks(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
    let c = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &rgba);
    let t = ctx.load_texture("readme-frame", c, egui::TextureOptions::LINEAR);
    let id = t.id();
    std::mem::forget(t); // lives for the test
    (id, egui::vec2(img.width as f32, img.height as f32))
}
