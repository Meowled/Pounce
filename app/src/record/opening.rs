//! What Pounce's windows share: the open and close motion and placement, and the preview frame upload.
use crate::geom::RectI;
use crate::platform::windows::window as win;
use eframe::egui;
use pounce_core::motion::{CLOSE_MS, OPEN_MS, closing, opening};
use pounce_engine::player::Player;

/// Milliseconds on one app-wide clock (the motion reads it every frame, in any window).
pub fn now_ms() -> u64 {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    START.elapsed().as_millis() as u64
}

/// A window's fade in and out, without moving it (the editor: its placement is its own).
#[derive(Default)]
pub struct Fade { shown_at: Option<u64>, closing_at: Option<u64>, layered: bool }

impl Fade {
    /// Call just before the window first comes on screen: it starts invisible.
    pub fn show(&mut self, h: windows::Win32::Foundation::HWND, now: u64) {
        win::set_opacity(h, 0.0);
        self.layered = true;
        self.shown_at = Some(now);
    }

    /// Start fading out (`gone` says when it has).
    pub fn close(&mut self, now: u64) { if self.closing_at.is_none() { self.closing_at = Some(now); } }

    pub fn gone(&self, now: u64) -> bool {
        self.closing_at.is_some_and(|c| self.shown_at.is_none() || now >= c + CLOSE_MS)
    }

    /// Every frame: sets the opacity; Some(how far from its place, 0..1) while it moves (in: 1 to 0, out: 0 to 1),
    /// None once it rests.
    pub fn tick(&mut self, h: windows::Win32::Foundation::HWND, now: u64) -> Option<f32> {
        let shown = self.shown_at?;
        let (o, off) = match self.closing_at { Some(c) => closing(now.saturating_sub(c)), None if now < shown + OPEN_MS => opening(now - shown), None => {
            // landed: a plain window again (a layered one costs a little on every frame)
            if std::mem::take(&mut self.layered) { win::set_opacity(h, 1.0); win::clear_layered(h); }
            return None;
        } };
        win::set_opacity(h, o);
        Some(off)
    }
}

/// A window's way onto the screen. Pass 1 paints off-screen; pass 2 finds it (by its temporary title, cached: it is
/// renamed then), puts it at its final size centred on the monitor under the mouse, invisible and 12 px low, and it
/// fades in as it rises into place (240 ms, eased; resizing every frame made the content jitter: user 2026-11-05).
/// Closing fades it out as it sinks. A few passes after landing put it back if winit rescaled it for another DPI.
#[derive(Default)]
pub struct Opening { pass: u32, want: Option<RectI>, hwnd: Option<isize>, fade: Fade, rise: i32, landed: Option<u32> }

impl Opening {
    /// `size` = client size in points; `title` = the real title it takes once placed.
    pub fn step(&mut self, ctx: &egui::Context, temp_title: &str, title: &str, size: (f32, f32), now: u64) {
        self.pass += 1;
        let Some(h) = win::find_cached(&mut self.hwnd, temp_title) else { return };
        if self.want.is_none() && self.pass >= 2 {
            let (cx, cy) = win::cursor();
            let (_, work, scale) = win::monitor_at(cx, cy);
            let (ww, wh) = (((size.0 * scale) as i32).min(work.w()), ((size.1 * scale + 31.0 * scale) as i32).min(work.h()));
            let (l, t) = (work.l + (work.w() - ww) / 2, work.t + (work.h() - wh) / 2);
            let want = RectI { l, t, r: l + ww, b: t + wh };
            self.rise = (12.0 * scale) as i32;
            win::dark_chrome(h);
            win::set_app_icon(h);
            self.fade.show(h, now);
            win::place_normal(h, RectI { t: want.t + self.rise, b: want.b + self.rise, ..want });
            self.want = Some(want);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.into()));
        }
        let Some(want) = self.want else { return };
        match self.fade.tick(h, now) {
            Some(off) => { win::move_to(h, want.l, want.t + (off * self.rise as f32).round() as i32); ctx.request_repaint(); }
            None => {
                let landed = *self.landed.get_or_insert(self.pass);
                if self.pass < landed + 10 { win::ensure_placed(h, want); }
            }
        }
    }

    /// Start closing: it fades out over the next frames; `gone` says when it can really go.
    pub fn close(&mut self, now: u64) { self.fade.close(now); }
    pub fn gone(&self, now: u64) -> bool { self.fade.gone(now) }
}

/// Runs `f` when dropped, also while a panic unwinds: an export thread always reports back, so its window never
/// stays "Exporting…" for good.
pub struct Finally<F: FnOnce()>(pub Option<F>);

impl<F: FnOnce()> Drop for Finally<F> { fn drop(&mut self) { if let Some(f) = self.0.take() { f(); } } }

/// Sizes the player's output to `view` (points) and uploads its latest frame into `tex`. Returns the texture and its
/// size in points.
pub fn frame(ctx: &egui::Context, player: &Player, view: egui::Vec2, tex: &mut Option<egui::TextureHandle>, name: &str) -> Option<(egui::TextureId, egui::Vec2)> {
    let ppp = ctx.pixels_per_point();
    let _ = player.set_view(((view.x * ppp) as u32, (view.y * ppp) as u32));
    if let Some((w, h, px)) = player.image() {
        let rgba: Vec<u8> = px.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        match tex { Some(t) => t.set(img, egui::TextureOptions::LINEAR), None => *tex = Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR)) }
    }
    tex.as_ref().map(|t| (t.id(), t.size_vec2() / ppp))
}

#[cfg(test)]
mod tests {
    #[test]
    fn finally_runs_on_panic() {
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d = done.clone();
        let _ = std::panic::catch_unwind(move || { let _g = super::Finally(Some(move || d.store(true, std::sync::atomic::Ordering::SeqCst))); panic!("export failed"); });
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    }
}
