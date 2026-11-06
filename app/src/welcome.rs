//! The first-open guide (Install.cs Welcome): the three shortcuts, where the paw is, and Install / Not now. With a
//! copy installed: Update / Uninstall / Not now (uninstalling here works even where IT locks the Settings app's
//! uninstall). It runs as its own short process (`pounce.exe --welcome`) before the tray starts, as the C# dialog
//! did: one window event loop per process. Its exit code says what happened.
use crate::icons::{self, Glyph};
use crate::theme;
use eframe::egui::{self, CornerRadius, FontId, Key, Rect, Ui, pos2, vec2};
use pounce_core::hotkey::{Action, Hotkey};
use pounce_core::install::UNINSTALLED;

pub const INSTALLED: i32 = 10;
pub const REMOVED: i32 = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WelcomeOut { Install, Uninstall, ChangeShortcuts, Close }

/// `menu` / `desktop` / `startup`: the shortcuts this install adds (Start Menu on by default; Start with Windows off
/// by default). `progress`: Some(0..1) while installing (the bar shows instead of the buttons).
pub struct WelcomeState { pub update: bool, pub note: Option<String>, pub uninstalled: bool, pub menu: bool, pub desktop: bool, pub startup: bool, pub progress: Option<f32> }

impl Default for WelcomeState {
    fn default() -> WelcomeState { WelcomeState { update: false, note: None, uninstalled: false, menu: true, desktop: false, startup: false, progress: None } }
}

/// How far the install bar is `ms` after Install: it fills over 900 ms (eased) even though the copy is quicker, so you
/// see it happen (user 2026-11-05), and waits at 90% until the copy is really `done`.
pub fn install_progress(ms: u64, done: bool) -> f32 { pounce_core::motion::ease_out(ms as f32 / 900.0).min(if done { 1.0 } else { 0.9 }) }

/// The setup window's size in points (tall enough for the three shortcut switches).
pub const SIZE: (f32, f32) = (440.0, 456.0);

impl WelcomeState {
    /// After Install/Update: true = close (it worked); else the note says why.
    pub fn installed(&mut self, r: Result<(), String>) -> bool { match r { Ok(()) => true, Err(e) => { self.note = Some(e); false } } }

    /// After Uninstall: it says so (green) and stays open with only Close.
    pub fn removed(&mut self, r: Result<(), String>) {
        match r { Ok(()) => { self.uninstalled = true; self.note = Some(UNINSTALLED.into()); } Err(e) => self.note = Some(e) }
    }
}

/// Draws the setup window into the whole `ui` (SIZE).
pub fn welcome_ui(ui: &mut Ui, st: &mut WelcomeState, keys: [Hotkey; 3]) -> Option<WelcomeOut> {
    let full = ui.max_rect();
    let pa = ui.painter().clone();
    pa.rect_filled(full, CornerRadius::ZERO, theme::CANVAS);
    let (pad, l) = (24.0, full.left() + 24.0);
    let mut out = None;
    icons::paint_paw(&pa, pos2(l + 14.0, full.top() + 38.0), 28.0, theme::RED);
    // the installer, not the app (user 2026-11-05: "differentiate the installer vs the actual app")
    let title = if st.update { "Update Pounce" } else { "Install Pounce" };
    ui.put(Rect::from_min_size(pos2(l + 40.0, full.top() + 24.0), vec2(300.0, 28.0)), egui::Label::new(egui::RichText::new(title).font(theme::bold_font(ui, 18.0)).color(theme::INK)));
    pa.text(pos2(l, full.top() + 76.0), egui::Align2::LEFT_CENTER, "Screenshots, GIFs and videos, straight to your clipboard.", FontId::proportional(12.5), theme::MUTE);

    let mut y = full.top() + 104.0;
    for (a, k) in Action::all().into_iter().zip(keys) {
        pa.text(pos2(l, y + 13.0), egui::Align2::LEFT_CENTER, a.label(), FontId::proportional(13.0), theme::BODY);
        let caps = k.caps();
        let total: f32 = caps.iter().map(|c| theme::keycap_width(ui, c) + 4.0).sum::<f32>() - 4.0;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(full.right() - pad - total, y + 3.0), pos2(full.right() - pad, y + 23.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        child.spacing_mut().item_spacing.x = 4.0;
        for c in &caps { theme::keycap(&mut child, c); }
        y += 32.0;
    }
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(l, y - 1.0), pos2(full.right() - pad, y + 29.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if theme::pill_button(&mut row, "Change shortcuts", false).clicked() { out = Some(WelcomeOut::ChangeShortcuts); }
    y += 36.0;
    pa.text(pos2(l, y + 16.0), egui::Align2::LEFT_CENTER, "Or click the paw in the bottom-right corner, or the tray icon.", FontId::proportional(12.0), theme::MUTE);
    // the shortcuts this install adds
    if !st.uninstalled {
        for (label, on) in [("Add to Start Menu", &mut st.menu), ("Add a desktop shortcut", &mut st.desktop), ("Start with Windows", &mut st.startup)] {
            y += 32.0;
            let row = Rect::from_min_max(pos2(l, y + 4.0), pos2(full.right() - pad, y + 30.0));
            let resp = ui.interact(row, ui.scope_id().with(("shortcut", label)), egui::Sense::click());
            let now_on = *on;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, now_on, label));
            if resp.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
            pa.text(pos2(l, row.center().y), egui::Align2::LEFT_CENTER, label, FontId::proportional(13.0), theme::BODY);
            theme::draw_switch(ui, &pa, Rect::from_min_size(pos2(row.right() - 36.0, row.center().y - 10.0), vec2(36.0, 20.0)), label, now_on);
            if resp.clicked() { *on = !*on; }
        }
    }
    // when Start with Windows is on, say what it does and that an unsigned app may be flagged (user asked for the heads-up)
    let sub = st.note.clone().unwrap_or_else(|| (if st.startup { "Adds a Startup shortcut. Antivirus may flag unsigned apps." }
        else if st.update { "Update replaces your installed copy with this one." } else { "Install puts Pounce on this PC for you. No admin needed." }).into());
    let color = if st.uninstalled { theme::GREEN } else if st.note.is_some() { theme::RED } else if st.startup { theme::YELLOW } else { theme::ASH };
    ui.put(Rect::from_min_size(pos2(l, y + 34.0), vec2(full.width() - 2.0 * pad, 20.0)), egui::Label::new(egui::RichText::new(sub).font(FontId::proportional(12.0)).color(color)).truncate());

    // buttons
    let bar = Rect::from_min_max(pos2(l, full.bottom() - 49.0), pos2(full.right() - pad, full.bottom() - 19.0));
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if let Some(k) = st.progress {
        // installing: what it does, and a bar filling (nothing to press twice)
        let label = if st.update { "Updating…" } else { "Installing…" };
        ui.put(Rect::from_min_max(bar.min, pos2(bar.left() + 120.0, bar.bottom())), egui::Label::new(egui::RichText::new(label).font(FontId::proportional(12.5)).color(theme::BODY)));
        let track = Rect::from_min_max(pos2(bar.left() + 120.0, bar.center().y - 3.0), pos2(bar.right(), bar.center().y + 3.0));
        pa.rect_filled(track, CornerRadius::same(3), egui::Color32::from_white_alpha(26));
        pa.rect_filled(Rect::from_min_max(track.min, pos2(track.left() + track.width() * k.clamp(0.0, 1.0), track.bottom())), CornerRadius::same(3), theme::BLUE);
        return None;
    }
    if st.uninstalled {
        if theme::pill_button(&mut right, "Close", true).clicked() { out = Some(WelcomeOut::Close); }
    } else {
        if theme::pill_button(&mut right, if st.update { "Update" } else { "Install" }, true).clicked() { out = Some(WelcomeOut::Install); }
        right.add_space(8.0);
        if theme::pill_button(&mut right, "Not now", false).clicked() { out = Some(WelcomeOut::Close); }
        if st.update {
            let mut left = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)));
            let r = theme::pill_button(&mut left, "    Uninstall", false); // room for the Delete glyph
            icons::paint(&pa, Glyph::Delete, Rect::from_min_size(pos2(r.rect.left() + 14.0, r.rect.center().y - 7.0), vec2(14.0, 14.0)), theme::INK);
            if r.clicked() { out = Some(WelcomeOut::Uninstall); }
        }
    }
    let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
    if esc { out = Some(WelcomeOut::Close); }
    if enter && !st.uninstalled { out = Some(WelcomeOut::Install); }
    out
}

/// The welcome process: shows the window until it closes; returns INSTALLED, REMOVED or 0 (Not now).
pub fn run(paths: &crate::paths::Paths) -> i32 {
    use crate::platform::windows::install;
    use std::sync::{Arc, Mutex};
    let code = Arc::new(Mutex::new(0));
    let settings = paths.settings();
    let exe = std::env::current_exe().unwrap_or_default();
    let (dir, menu, desktop, startup) = (install::dir(), install::start_menu(), install::desktop(), install::startup());
    let update = install::exists(&dir);
    // updating keeps the shortcuts it has; a first install: Start Menu yes, desktop and Start with Windows no
    let st = WelcomeState { update, menu: !update || install::has_shortcut(&menu), desktop: update && install::has_shortcut(&desktop),
        startup: update && install::has_shortcut(&startup), ..Default::default() };
    let opts = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_title("Pounce Setup").with_inner_size([SIZE.0, SIZE.1])
        .with_resizable(false).with_maximize_button(false).with_minimize_button(false).with_position([-32000.0, -32000.0]), wgpu_options: crate::gpu(), ..Default::default() };
    let c2 = code.clone();
    let _ = eframe::run_native("Pounce welcome", opts, Box::new(move |cc| {
        theme::install(&cc.egui_ctx);
        Ok(Box::new(App { st, code: c2, prefs: crate::prefs_window::PrefsWindow::new(None, settings.clone()),
            settings, exe, dir, menu, desktop, startup, opening: Default::default(), leaving: false, job: None }))
    }));
    *code.lock().unwrap()
}

struct App {
    st: WelcomeState, code: std::sync::Arc<std::sync::Mutex<i32>>, prefs: crate::prefs_window::PrefsWindow,
    settings: std::path::PathBuf, exe: std::path::PathBuf, dir: std::path::PathBuf, menu: std::path::PathBuf, desktop: std::path::PathBuf, startup: std::path::PathBuf,
    opening: crate::record::opening::Opening, leaving: bool,
    /// a running install: when it started, and its result once the copy is done
    job: Option<(u64, std::sync::Arc<std::sync::Mutex<Option<Result<std::path::PathBuf, String>>>>)>,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        use crate::platform::windows::install;
        let ctx = ui.ctx().clone();
        let now = crate::record::opening::now_ms();
        self.opening.step(&ctx, "Pounce Setup", "Pounce Setup", SIZE, now);
        // it fades out before it closes: hold the close until then
        if ctx.input(|i| i.viewport().close_requested()) && !self.leaving {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.job.is_none() { self.opening.close(now); } // never mid-copy: it closes itself when the install is done
        }
        if self.opening.gone(now) && !self.leaving { self.leaving = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
        let s = pounce_core::settings::Settings::load(self.settings.clone());
        let keys = Action::all().map(|a| pounce_core::hotkey::get(&s, a));
        let out = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| welcome_ui(ui, &mut self.st, keys)).inner;
        match out {
            Some(WelcomeOut::Install) => {
                let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
                let (s2, c2, exe, dir) = (slot.clone(), ctx.clone(), self.exe.clone(), self.dir.clone());
                // Start with Windows is a plain .lnk in the Startup folder (install.rs), not a registry Run key: the
                // gentlest, standard autostart, and it is only written here on an explicit install/update, off by
                // default. An update honours the switch, so turning it off removes an old shortcut.
                let places = [(self.menu.clone(), self.st.menu), (self.desktop.clone(), self.st.desktop),
                    (self.startup.clone(), self.st.startup)];
                std::thread::spawn(move || {
                    let r = install::install(&exe, &dir, &places.iter().map(|(p, w)| (p.as_path(), *w)).collect::<Vec<_>>());
                    *s2.lock().unwrap() = Some(r);
                    c2.request_repaint();
                });
                self.st.note = None;
                self.st.progress = Some(0.0);
                self.job = Some((now, slot));
            }
            Some(WelcomeOut::Uninstall) => self.st.removed(install::uninstall(&self.dir, &[&self.menu, &self.desktop, &self.startup])),
            Some(WelcomeOut::ChangeShortcuts) => self.prefs.open(&ctx),
            Some(WelcomeOut::Close) => { if self.st.uninstalled { *self.code.lock().unwrap() = REMOVED; } self.opening.close(now); ctx.request_repaint(); }
            None => {}
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.st.uninstalled { *self.code.lock().unwrap() = REMOVED; }
        // the install bar: fills while the copy runs; done = the installed copy starts (with its hint) and this closes
        if let Some((start, slot)) = &self.job {
            let result = slot.lock().unwrap().clone();
            let k = install_progress(now.saturating_sub(*start), result.is_some());
            self.st.progress = Some(k);
            match result {
                Some(Err(e)) => { self.st.progress = None; self.st.installed(Err(e)); self.job = None; }
                Some(Ok(exe)) if k >= 1.0 => {
                    let _ = std::process::Command::new(&exe).arg("--installed").spawn(); // it shows where the settings are
                    self.st.installed(Ok(()));
                    *self.code.lock().unwrap() = INSTALLED;
                    self.opening.close(now);
                    self.job = None;
                }
                _ => {}
            }
            ctx.request_repaint();
        }
        self.prefs.ui(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn harness(st: WelcomeState) -> Harness<'static, (WelcomeState, Option<WelcomeOut>)> {
        Harness::builder().with_size(vec2(SIZE.0, SIZE.1)).build_ui_state(|ui, s: &mut (WelcomeState, Option<WelcomeOut>)| {
            if let Some(o) = welcome_ui(ui, &mut s.0, Action::all().map(|a| a.default_hotkey())) { s.1 = Some(o); }
        }, (st, None))
    }

    #[test]
    fn hover_sweep_paints() {
        let mut h = harness(WelcomeState { update: true, ..Default::default() });
        crate::testutil::hover_sweep(&mut h, SIZE);
    }

    #[test]
    fn install_bar_fills_then_waits_for_the_copy() {
        assert_eq!(install_progress(0, false), 0.0);
        assert!(install_progress(450, true) > 0.5 && install_progress(450, true) < 1.0, "eased, part-way at half time");
        assert_eq!(install_progress(900, true), 1.0);
        assert_eq!(install_progress(5000, false), 0.9, "a slow copy holds the bar short of full");
    }

    #[test]
    fn installing_shows_the_bar_not_the_buttons() {
        let mut h = harness(WelcomeState { progress: Some(0.5), ..Default::default() });
        h.get_by_label("Installing…");
        assert!(h.query_by_label("Install").is_none() && h.query_by_label("Not now").is_none(), "nothing to press twice");
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().1, None, "Enter does nothing while it installs");
        let h = harness(WelcomeState { update: true, progress: Some(0.2), ..Default::default() });
        h.get_by_label("Updating…");
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_setup() { crate::testutil::shot(&mut harness(WelcomeState::default()), "setup"); }

    #[test]
    fn shortcut_switches() {
        let mut h = harness(WelcomeState::default());
        assert!(h.state().0.menu && !h.state().0.desktop && !h.state().0.startup, "Start Menu on, desktop and Start with Windows off by default");
        h.get_by_label("Add a desktop shortcut").click();
        h.run();
        assert!(h.state().0.desktop);
        // Start with Windows is opt-in; it uses a Startup-folder shortcut (install.rs), not a registry Run key
        h.get_by_label("Start with Windows").click();
        h.run();
        assert!(h.state().0.startup);
        h.get_by_label("Adds a Startup shortcut. Antivirus may flag unsigned apps.");
        h.get_by_label("Add to Start Menu").click();
        h.run();
        assert!(!h.state().0.menu);
        h.get_by_label("Install Pounce");
        let h = harness(WelcomeState { update: true, ..Default::default() });
        h.get_by_label("Update Pounce");
    }

    #[test]
    fn first_open() {
        let mut h = harness(WelcomeState::default());
        h.get_by_label("Install puts Pounce on this PC for you. No admin needed.");
        assert!(h.query_by_label("    Uninstall").is_none(), "nothing installed: no Uninstall");
        h.get_by_label("Change shortcuts").click();
        h.run();
        assert_eq!(h.state().1, Some(WelcomeOut::ChangeShortcuts));
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().1, Some(WelcomeOut::Install), "Enter installs");
        h.get_by_label("Not now").click();
        h.run();
        assert_eq!(h.state().1, Some(WelcomeOut::Close));
    }

    #[test]
    fn update_and_uninstall() {
        let mut st = WelcomeState { update: true, ..Default::default() };
        assert!(!st.installed(Err(pounce_core::install::RUNNING.into())));
        assert_eq!(st.note.as_deref(), Some(pounce_core::install::RUNNING), "a failed install stays open and says why");
        let mut h = harness(st);
        h.get_by_label("Pounce is running. Right-click its tray icon, Exit, then try again.");
        h.get_by_label("Update");
        h.get_by_label("    Uninstall").click();
        h.run();
        assert_eq!(h.state().1, Some(WelcomeOut::Uninstall));
        let mut st = WelcomeState { update: true, ..Default::default() };
        st.removed(Ok(()));
        let mut h = harness(st);
        h.get_by_label(UNINSTALLED);
        assert!(h.query_by_label("Update").is_none() && h.query_by_label("Not now").is_none(), "only Close");
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().1, None, "Enter does nothing after uninstall");
        h.get_by_label("Close").click();
        h.run();
        assert_eq!(h.state().1, Some(WelcomeOut::Close));
    }
}
