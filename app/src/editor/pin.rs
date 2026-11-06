//! The Pin window (Editor.cs Pin): a screenshot floating above everything. Drag to move, wheel for opacity,
//! double-click or Esc to close, Ctrl+C copies it.
use crate::geom::RectI;
use crate::platform::windows::{clipboard, window as win};
use eframe::egui;
use pounce_core::edit::Bgra;
use std::sync::{Arc, Mutex};

/// Fits 60% of the work area (never enlarged, at least 40 px), bottom-right 24 px in.
pub fn pin_rect(img: (u32, u32), work: RectI) -> RectI {
    let fit = (work.w() as f32 * 0.6 / img.0 as f32).min(work.h() as f32 * 0.6 / img.1 as f32).min(1.0);
    let (w, h) = (((img.0 as f32 * fit) as i32).max(40), ((img.1 as f32 * fit) as i32).max(40));
    RectI { l: work.r - w - 24, t: work.b - h - 24, r: work.r - 24, b: work.b - 24 }
}

/// The wheel changes opacity by 0.1 a notch, within 0.2-1.0.
pub fn opacity_step(o: f32, wheel: f32) -> f32 { (o + wheel.signum() * 0.1).clamp(0.2, 1.0) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_rect_math() {
        let work = RectI { l: 0, t: 0, r: 1920, b: 1040 };
        assert_eq!(pin_rect((400, 300), work), RectI { l: 1920 - 24 - 400, t: 1040 - 24 - 300, r: 1896, b: 1016 }, "never enlarged");
        let big = pin_rect((3840, 2160), work);
        let fit = 1040.0f32 * 0.6 / 2160.0; // float, as the C# app
        assert_eq!((big.w(), big.h()), ((3840.0 * fit) as i32, (2160.0 * fit) as i32));
        let tiny = pin_rect((10, 5), work);
        assert_eq!((tiny.w(), tiny.h()), (40, 40));
    }

    #[test]
    fn pin_texture_follows_the_window_width() {
        let ctx = egui::Context::default();
        let img = Bgra { px: vec![200; 400 * 300 * 4], w: 400, h: 300 };
        let mut v = PinView::default();
        v.texture(&ctx, &img, 40);
        v.texture(&ctx, &img, 40);
        assert_eq!(v.builds, 1);
        let size = v.texture(&ctx, &img, 400).size();
        assert_eq!((v.builds, size), (2, [400, 300]), "rebuilt at the real size once the window is placed");
    }

    #[test]
    fn opacity_steps_clamp() {
        assert!((opacity_step(1.0, -120.0) - 0.9).abs() < 1e-6);
        assert_eq!(opacity_step(1.0, 120.0), 1.0);
        assert_eq!(opacity_step(0.25, -120.0), 0.2);
    }
}

/// The pin's picture as a texture at the window's width (box-filtered), rebuilt when that width changes.
#[derive(Default)]
pub struct PinView { tex: Option<(u32, egui::TextureHandle)>, pub builds: u32 }

impl PinView {
    pub fn texture(&mut self, ctx: &egui::Context, img: &Bgra, width_px: u32) -> &egui::TextureHandle {
        let w = width_px.max(1);
        if self.tex.as_ref().is_none_or(|t| t.0 != w) {
            self.builds += 1;
            let full = crate::image::Image { bgra: img.px.clone(), width: img.w, height: img.h, stride: img.w as usize * 4, x: 0, y: 0 };
            self.tex = Some((w, ctx.load_texture("pin", full.thumbnail(w).to_color_image(), egui::TextureOptions::LINEAR)));
        }
        &self.tex.as_ref().unwrap().1
    }
}

struct PinWin { id: egui::ViewportId, title: String, img: Bgra, view: PinView, place: crate::geom::Placement, opacity: f32, closed: bool }

#[derive(Default)]
pub struct Pins { wins: Vec<Arc<Mutex<PinWin>>>, next: u64 }

impl Pins {
    pub fn open(&mut self, ctx: &egui::Context, img: Bgra) {
        self.next += 1;
        self.wins.push(Arc::new(Mutex::new(PinWin { id: egui::ViewportId::from_hash_of(("pounce-pin", self.next)), title: format!("Pounce pin {}", self.next),
            img, view: PinView::default(), place: Default::default(), opacity: 1.0, closed: false })));
        ctx.request_repaint();
    }

    pub fn any(&self) -> bool { !self.wins.is_empty() }

    pub fn ui(&mut self, ctx: &egui::Context) {
        self.wins.retain(|w| !w.lock().unwrap().closed);
        for w in &self.wins {
            let (id, title) = { let p = w.lock().unwrap(); (p.id, p.title.clone()) };
            let builder = egui::ViewportBuilder::default().with_title(&title).with_decorations(false).with_always_on_top()
                .with_taskbar(false).with_inner_size([40.0, 40.0]).with_position([-32000.0, -32000.0]);
            let (shared, root) = (w.clone(), ctx.clone());
            ctx.show_viewport_deferred(id, builder, move |ui, _| {
                let ctx = ui.ctx().clone();
                let mut p = shared.lock().unwrap();
                let h = win::find(&p.title);
                if let Some(h) = h {
                    let size = (p.img.w, p.img.h);
                    let first = !p.place.placed();
                    if let Some(r) = p.place.step(win::rect(h), || { let (cx, cy) = win::cursor(); pin_rect(size, win::monitor_at(cx, cy).1) }) {
                        if first { win::dark_chrome(h); }
                        win::place(h, r);
                    }
                    if !p.place.settled() { ctx.request_repaint(); }
                }
                let rect = ui.max_rect();
                let ppp = ctx.pixels_per_point();
                let PinWin { view, img, .. } = &mut *p;
                let tex = view.texture(&ctx, img, (rect.width() * ppp).round() as u32).id();
                ui.painter().image(tex, rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                ui.painter().rect_stroke(rect, egui::CornerRadius::ZERO, egui::Stroke::new(1.0, crate::theme::HAIR_STRONG), egui::StrokeKind::Inside);
                let r = ui.interact(rect, ui.scope_id().with("pin"), egui::Sense::click_and_drag());
                if r.hovered() { ctx.set_cursor_icon(egui::CursorIcon::Move); }
                let (esc, copy, wheel) = ctx.input(|i| (i.key_pressed(egui::Key::Escape), i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                    i.events.iter().map(|e| if let egui::Event::MouseWheel { delta, .. } = e { delta.y } else { 0.0 }).sum::<f32>()));
                if r.double_clicked() || esc || ctx.input(|i| i.viewport().close_requested()) { p.closed = true; root.request_repaint(); return; }
                if r.drag_started() { ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag); } // native window drag
                if wheel != 0.0 && r.hovered() {
                    p.opacity = opacity_step(p.opacity, wheel);
                    if let Some(h) = h { win::set_opacity(h, p.opacity); }
                }
                if copy {
                    let img = crate::image::Image { bgra: p.img.px.clone(), width: p.img.w, height: p.img.h, stride: p.img.w as usize * 4, x: 0, y: 0 };
                    clipboard::copy_image(&img);
                }
            });
        }
    }
}
