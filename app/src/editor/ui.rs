//! Toolbar, status bar and canvas (Editor.cs PaintBar, PaintStatus, canvas paint and input). Sizes in points
//! (the C# ·S units).
use super::{BLUE, Editor, Env, Out, TOOLS, Tool};
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Event, FontId, Key, Pos2, Rect, Sense, Stroke, Ui, Vec2, WidgetInfo, pos2, vec2};
use pounce_core::annot::SWATCHES;
use pounce_core::edit::fit_scale;
use pounce_core::redact;

/// The canvas's scaled picture, rebuilt only when the picture or the scale changes.
#[derive(Default)]
pub struct ViewCache { tex: Option<egui::TextureHandle>, key: (u64, u32, u32), pub builds: u32 }

#[derive(Clone, Copy, PartialEq)]
enum Item { Tool(usize), Sep, Swatch(usize), Redact, CopyText, Pin, Save, Copy }

const ITEMS: [Item; 21] = [Item::Tool(0), Item::Tool(1), Item::Tool(2), Item::Tool(3), Item::Tool(4), Item::Tool(5), Item::Tool(6), Item::Tool(7),
    Item::Sep, Item::Swatch(0), Item::Swatch(1), Item::Swatch(2), Item::Swatch(3), Item::Swatch(4), Item::Sep,
    Item::Redact, Item::CopyText, Item::Pin, Item::Sep, Item::Save, Item::Copy];

fn label(it: Item) -> String {
    match it {
        Item::Tool(i) => TOOLS[i].1.into(),
        Item::Swatch(i) => format!("Annotation color {}", i + 1),
        Item::Redact => "Redact".into(), Item::CopyText => "Copy Text".into(), Item::Pin => "Pin".into(),
        Item::Save => "Save".into(), Item::Copy => "Copy".into(), Item::Sep => String::new(),
    }
}

/// (tip, key) shown in the status bar for an item.
fn tip(it: Item, folder: &str) -> (String, String) {
    match it {
        Item::Tool(i) => (TOOLS[i].3.into(), TOOLS[i].2.to_string()),
        Item::Swatch(i) => ("Annotation color".into(), (i + 1).to_string()),
        Item::Redact => ("Pick what to find, then black it out".into(), "Ctrl R".into()),
        Item::CopyText => ("Read the text in the image (Windows OCR) and copy it".into(), "Ctrl T".into()),
        Item::Pin => ("Float this image above every window".into(), "Ctrl P".into()),
        Item::Save => (format!("Save PNG to {folder}"), "Ctrl S".into()),
        Item::Copy => ("Copy to clipboard (already done after every edit)".into(), "Ctrl C".into()),
        Item::Sep => (String::new(), String::new()),
    }
}

fn text_w(ui: &Ui, s: &str, font: &FontId) -> f32 { ui.painter().layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x }

fn rgb(c: [u8; 3]) -> Color32 { Color32::from_rgb(c[0], c[1], c[2]) }

/// The whole editor in `ui`. Returns Close or a Pin when one was asked for.
pub fn editor_ui(ui: &mut Ui, e: &mut Editor, env: &mut impl Env, view: &mut ViewCache) -> Option<Out> {
    let full = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(full, CornerRadius::ZERO, theme::CANVAS);
    let bar = Rect::from_min_size(full.min, vec2(full.width(), 56.0));
    let status = Rect::from_min_max(pos2(full.left(), full.bottom() - 36.0), full.max);
    let canvas = Rect::from_min_max(pos2(full.left(), bar.bottom()), pos2(full.right(), status.top()));
    let mut out = None;
    if e.poll(env) || e.busy() { ui.ctx().request_repaint_after(std::time::Duration::from_millis(50)); }

    // ---------- toolbar ----------
    let font = FontId::proportional(13.5);
    let widths: Vec<f32> = ITEMS.iter().map(|&it| match it {
        Item::Sep => 17.0, Item::Swatch(_) => 24.0,
        Item::Tool(_) => text_w(ui, &label(it), &font) + 24.0,
        Item::Redact => text_w(ui, "Redact", &font) + 28.0 + 14.0,
        _ => text_w(ui, &label(it), &font) + 28.0,
    }).collect();
    let total: f32 = ITEMS.iter().zip(&widths).map(|(it, w)| w + if matches!(it, Item::Swatch(_)) { 0.0 } else { 4.0 }).sum();
    let mut x = bar.left() + ((bar.width() - total) / 2.0).max(12.0);
    let (h, y) = (30.0, bar.center().y - 15.0);
    let mut hovered: Option<Item> = None;
    let mut redact_rect = Rect::NOTHING;
    p.hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, theme::HAIRLINE));
    for (&it, &w) in ITEMS.iter().zip(&widths) {
        let r = Rect::from_min_size(pos2(x, y), vec2(w, h));
        x += w + if matches!(it, Item::Swatch(_)) { 0.0 } else { 4.0 };
        if it == Item::Sep { p.vline(r.center().x, r.top() + 4.0..=r.bottom() - 4.0, Stroke::new(1.0, theme::HAIRLINE)); continue; }
        let resp = ui.interact(r, ui.scope_id().with(("item", label(it))), Sense::click());
        let l = label(it);
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, l.clone()));
        let hot = resp.hovered();
        if hot { hovered = Some(it); ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
        match it {
            Item::Tool(i) => {
                let on = e.tool == TOOLS[i].0;
                if on { p.rect(r, CornerRadius::same(15), Color32::from_white_alpha(26), Stroke::new(1.0, theme::HAIR_STRONG), egui::StrokeKind::Inside); }
                else if resp.is_pointer_button_down_on() { p.rect_filled(r, CornerRadius::same(15), Color32::from_white_alpha(30)); }
                else if hot { p.rect_filled(r, CornerRadius::same(15), Color32::from_white_alpha(12)); }
                p.text(r.center(), egui::Align2::CENTER_CENTER, TOOLS[i].1, font.clone(), if on { Color32::WHITE } else if hot { theme::BODY } else { theme::MUTE });
                if resp.clicked() { e.use_tool(env, TOOLS[i].0); }
            }
            Item::Swatch(i) => {
                let on = e.color == SWATCHES[i];
                p.circle_filled(r.center(), 8.0, rgb(SWATCHES[i]));
                if on || hot { p.circle_stroke(r.center(), 11.5, Stroke::new(1.5, if on { Color32::WHITE } else { theme::ASH })); }
                if resp.clicked() { e.color = SWATCHES[i]; }
            }
            Item::Copy => {
                p.rect_filled(r, CornerRadius::same(8), theme::button_fill(true, hot, resp.is_pointer_button_down_on()));
                p.text(r.center(), egui::Align2::CENTER_CENTER, "Copy", font.clone(), Color32::BLACK);
                if resp.clicked() { e.copy(env); }
            }
            _ => {
                p.rect(r, CornerRadius::same(8), Color32::from_white_alpha(if hot { 26 } else { 12 }), Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Inside);
                if it == Item::Redact {
                    redact_rect = r;
                    p.text(pos2(r.center().x - 7.0, r.center().y), egui::Align2::CENTER_CENTER, "Redact", font.clone(), theme::INK);
                    let (cx, cy) = (r.right() - 16.0, r.center().y); // a small chevron signals the dropdown
                    p.add(egui::Shape::line(vec![pos2(cx - 3.5, cy - 1.5), pos2(cx, cy + 2.0), pos2(cx + 3.5, cy - 1.5)], Stroke::new(1.5, theme::MUTE)));
                } else {
                    p.text(r.center(), egui::Align2::CENTER_CENTER, label(it), font.clone(), theme::INK);
                }
                if resp.clicked() {
                    match it {
                        Item::Redact => e.redact_menu = !e.redact_menu,
                        Item::CopyText => e.copy_text(),
                        Item::Pin => out = Some(Out::Pin(e.img.clone())),
                        Item::Save => e.save(env),
                        _ => {}
                    }
                }
            }
        }
    }

    // ---------- canvas ----------
    let ppp = ui.ctx().pixels_per_point();
    let (iw, ih) = (e.img.w, e.img.h);
    let k = fit_scale((iw, ih), (canvas.width() * ppp, canvas.height() * ppp), 32.0 * ppp); // image px -> screen px
    let u = ppp / k; // annotations look the same size on screen at any zoom or DPI
    e.last_u = u;
    let (vw, vh) = (((iw as f32 * k).round() as u32).max(1), ((ih as f32 * k).round() as u32).max(1));
    let off = pos2(((canvas.width() * ppp - vw as f32) / 2.0).floor() / ppp + canvas.left(), ((canvas.height() * ppp - vh as f32) / 2.0).floor() / ppp + canvas.top());
    let img_rect = Rect::from_min_size(off, vec2(vw as f32 / ppp, vh as f32 / ppp));
    if view.key != (e.version, vw, vh) || view.tex.is_none() {
        view.key = (e.version, vw, vh);
        view.builds += 1;
        let full = crate::image::Image { bgra: e.img.px.clone(), width: iw, height: ih, stride: iw as usize * 4, x: 0, y: 0 };
        let shown = if vw < iw { full.thumbnail(vw) } else { full };
        view.tex = Some(ui.ctx().load_texture("editor-view", shown.to_color_image(), egui::TextureOptions::NEAREST));
    }
    if let Some(t) = &view.tex { p.image(t.id(), img_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE); }
    p.rect_stroke(img_rect.expand(0.5), CornerRadius::ZERO, Stroke::new(1.0, theme::HAIRLINE), egui::StrokeKind::Middle);
    let to_img = |q: Pos2| (((q.x - off.x) * ppp) / k, ((q.y - off.y) * ppp) / k);
    let to_scr = |q: (f32, f32)| pos2(off.x + q.0 * k / ppp, off.y + q.1 * k / ppp);
    let cresp = ui.interact(canvas, ui.scope_id().with("canvas"), Sense::click_and_drag());
    cresp.widget_info(|| WidgetInfo::labeled(egui::Role::Canvas, true, "canvas"));
    if cresp.hovered() { ui.ctx().set_cursor_icon(if e.tool == Tool::Text { egui::CursorIcon::Text } else { egui::CursorIcon::Crosshair }); }
    let primary_pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
    if primary_pressed && cresp.hovered() && !e.redact_menu
        && let Some(q) = ui.input(|i| i.pointer.interact_pos()) { e.press(env, to_img(q), u); }
    if e.drag.is_some() {
        if let Some(q) = ui.input(|i| i.pointer.interact_pos()) { e.drag_to(to_img(q)); }
        if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) { e.release(env, u); }
    }
    if let Some((a, b)) = e.drag { preview(&p, e.tool, to_scr(a), to_scr(b), rgb(e.color), img_rect); }

    // the callout being typed: a borderless box in the annotation colour, Enter places it, Esc cancels
    // Only Enter (place) and Esc (cancel) end it here; a canvas click and a tool switch end it in Editor::press /
    // use_tool. Not egui's focus loss: egui surrenders focus on any click outside the box, including the release of
    // the very click that opened it (stage 2 review).
    let was_typing = e.typing.is_some();
    let mut end: Option<bool> = None;
    if let Some(t) = e.typing.as_mut() {
        let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if enter { end = Some(true); } else if esc { end = Some(false); }
        let at = to_scr(t.at) + vec2(10.0, 6.0);
        let (fill, ink) = (rgb(e.color), rgb(pounce_core::annot::ink_on(e.color)));
        egui::Area::new(ui.scope_id().with("callout")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            egui::Frame::NONE.fill(fill).inner_margin(egui::Margin::symmetric(4, 2)).show(ui, |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut t.text).frame(egui::Frame::NONE).font(theme::bold_font(ui, 16.0)).text_color(ink).desired_width(360.0).hint_text("Callout text"));
                if end.is_none() { r.request_focus(); t.focused = true; } // keeps the keyboard while typing
            });
        });
    }
    if let Some(keep) = end { e.end_text(env, keep); }

    // ---------- keyboard (not while typing a callout, nor on the key that just ended one) ----------
    if !was_typing {
        let (events, mods) = ui.input(|i| (i.events.clone(), i.modifiers));
        for ev in events {
            match ev {
                Event::Copy => e.copy(env),
                Event::Key { key, pressed: true, modifiers, .. } => {
                    if modifiers.command {
                        match key {
                            Key::S => e.save(env),
                            Key::Z if modifiers.shift => e.redo(env),
                            Key::Z => e.undo(env),
                            Key::Y => e.redo(env),
                            Key::R => { e.redact_menu = false; e.smart_redact(env) }
                            Key::T => e.copy_text(),
                            Key::P => out = Some(Out::Pin(e.img.clone())),
                            _ => {}
                        }
                    } else if !modifiers.any() {
                        if key == Key::Escape {
                            if e.redact_menu { e.redact_menu = false; } else if e.drag.is_some() { e.drag = None; } else { out = Some(Out::Close); }
                        } else if let Some(i) = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5].iter().position(|k| *k == key) {
                            e.color = SWATCHES[i];
                        } else if let Some(t) = TOOLS.iter().find(|t| key.name().eq_ignore_ascii_case(&t.2.to_string())) {
                            e.use_tool(env, t.0);
                        }
                    }
                }
                _ => {}
            }
        }
        let _ = mods;
    }

    // ---------- the Redact dropdown ----------
    if e.redact_menu {
        let resp = egui::Area::new(ui.scope_id().with("redact-menu")).fixed_pos(pos2(redact_rect.left(), redact_rect.bottom() + 4.0)).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            egui::Frame::NONE.fill(theme::SURFACE).stroke(Stroke::new(1.0, theme::HAIRLINE)).inner_margin(egui::Margin::same(4)).show(ui, |ui| {
                ui.set_min_width(220.0);
                // rebuilt from the file on every frame, so ticks made in another editor window show
                let path = env.redact_file();
                let mut on = redact::load_enabled(&path);
                for k in redact::kinds() {
                    let mut ticked = on.iter().any(|n| n == k.name);
                    if ui.checkbox(&mut ticked, egui::RichText::new(k.name).color(theme::INK)).changed() {
                        if ticked { on.push(k.name.to_string()); } else { on.retain(|n| n != k.name); }
                        redact::save_enabled(&path, &on); // stays open while ticking
                    }
                }
                ui.separator();
                let go = ui.add(egui::Button::new(egui::RichText::new("Redact selected").font(theme::bold_font(ui, 13.0)).color(theme::INK)).frame(false).right_text("Ctrl+R"));
                if go.clicked() { e.redact_menu = false; e.smart_redact(env); }
            });
        }).response;
        if resp.clicked_elsewhere() && !ui.rect_contains_pointer(redact_rect) { e.redact_menu = false; }
    }

    // ---------- status bar ----------
    p.hline(status.x_range(), status.top() + 0.5, Stroke::new(1.0, theme::HAIRLINE));
    let sfont = FontId::proportional(12.5);
    let (tip_text, key) = match hovered {
        Some(it) => tip(it, &env.folder()),
        None => { let t = TOOLS.iter().find(|t| t.0 == e.tool).unwrap(); (t.3.to_string(), t.2.to_string()) }
    };
    let cy = status.center().y;
    let mut right = status.right() - 14.0;
    if !key.is_empty() {
        let kw = theme::keycap_width(ui, &key);
        right -= kw;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(right, cy - 10.0), vec2(kw, 20.0))));
        theme::keycap(&mut child, &key);
    }
    let tip_w = (text_w(ui, &tip_text, &sfont) + 4.0).min(status.width() * 0.45);
    let tip_rect = Rect::from_min_max(pos2(right - 10.0 - tip_w, status.top()), pos2(right - 10.0, status.bottom()));
    ui.put(tip_rect, egui::Label::new(egui::RichText::new(&tip_text).font(sfont.clone()).color(theme::MUTE)).truncate());
    let x0 = status.left() + 14.0;
    p.circle_filled(pos2(x0 + 3.5, cy), 3.5, e.note_color);
    let left = Rect::from_min_max(pos2(x0 + 15.0, status.top()), pos2((tip_rect.left() - 14.0).max(x0 + 15.0), status.bottom()));
    ui.put(left, egui::Label::new(egui::RichText::new(format!("{}    {} × {}", e.note, e.img.w, e.img.h)).font(sfont).color(theme::BODY)).truncate());
    let _ = BLUE;
    out
}

/// The live preview of a drag, in screen points (u x k = ppp, so annotation sizes are plain points here).
fn preview(p: &egui::Painter, tool: Tool, a: Pos2, b: Pos2, c: Color32, img: Rect) {
    let shadow = Color32::from_black_alpha(90);
    let r = Rect::from_two_pos(a, b);
    let marquee = |r: Rect| { for s in [[r.left_top(), r.right_top()], [r.right_top(), r.right_bottom()], [r.right_bottom(), r.left_bottom()], [r.left_bottom(), r.left_top()]] {
        p.extend(egui::Shape::dashed_line(&s, Stroke::new(1.5, Color32::WHITE), 4.5, 3.0)); } };
    match tool {
        Tool::Arrow => {
            let d = b - a;
            if d.length() < 4.0 { return; }
            let n = d.normalized();
            for (col, o) in [(shadow, vec2(2.0, 2.0)), (c, Vec2::ZERO)] {
                let base = b - n * 16.0 + o;
                p.line_segment([a + o, base], Stroke::new(5.0, col));
                let w = vec2(-n.y, n.x) * 8.0;
                p.add(egui::Shape::convex_polygon(vec![b + o, base + w, base - w], col, Stroke::NONE));
            }
        }
        Tool::Box => {
            p.rect_stroke(r.translate(vec2(2.0, 2.0)), CornerRadius::same(6), Stroke::new(4.0, shadow), egui::StrokeKind::Middle);
            p.rect_stroke(r, CornerRadius::same(6), Stroke::new(4.0, c), egui::StrokeKind::Middle);
        }
        Tool::Highlight => { p.rect_filled(r, CornerRadius::ZERO, c.gamma_multiply(90.0 / 255.0)); }
        Tool::Crop => {
            let dim = theme::CANVAS.gamma_multiply(160.0 / 255.0);
            let r = r.intersect(img);
            for d in [Rect::from_min_max(img.min, pos2(img.right(), r.top())), Rect::from_min_max(pos2(img.left(), r.bottom()), img.max),
                Rect::from_min_max(pos2(img.left(), r.top()), pos2(r.left(), r.bottom())), Rect::from_min_max(pos2(r.right(), r.top()), pos2(img.right(), r.bottom()))] {
                if d.is_positive() { p.rect_filled(d, CornerRadius::ZERO, dim); }
            }
            marquee(r);
        }
        Tool::Pixelate => marquee(r),
        Tool::CutOut => {
            let rows = (b.y - a.y).abs() >= (b.x - a.x).abs();
            let band = if rows { Rect::from_min_max(pos2(img.left(), r.top()), pos2(img.right(), r.bottom())) } else { Rect::from_min_max(pos2(r.left(), img.top()), pos2(r.right(), img.bottom())) };
            p.rect_filled(band, CornerRadius::ZERO, theme::RED.gamma_multiply(70.0 / 255.0));
            marquee(band);
        }
        Tool::Text | Tool::Step => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Opened;
    use crate::editor::tests::{Fake, fake, white};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    struct S { e: Editor, f: Fake, v: ViewCache, out: Option<Out> }

    fn harness(name: &str) -> Harness<'static, S> {
        Harness::builder().with_size(vec2(1180.0, 640.0)).build_ui_state(|ui, s: &mut S| {
            if let Some(o) = editor_ui(ui, &mut s.e, &mut s.f, &mut s.v) { s.out = Some(o); }
        }, S { e: Editor::new(white(640, 360), Opened::Ready), f: fake(name), v: ViewCache::default(), out: None })
    }

    #[test]
    #[ignore = "writes docs/images: cargo test --release -- --ignored readme_shot"]
    fn readme_shot_x_editor() {
        // Pounce annotating its own capture panel: real annotations, baked as the app bakes them
        let img = crate::testutil::docs_image("panel");
        let mut h = harness("shot");
        {
            let s = h.state_mut();
            s.e = Editor::new(pounce_core::edit::Bgra { px: img.packed(), w: img.width, h: img.height }, Opened::Ready);
            let (e, f) = (&mut s.e, &mut s.f);
            let mut drag = |e: &mut Editor, t: Tool, p: (f32, f32), q: (f32, f32)| { e.tool = t; e.press(f, p, 2.0); e.drag_to(q); e.release(f, 2.0); };
            drag(e, Tool::Box, (575.0, 100.0), (802.0, 316.0));
            drag(e, Tool::Arrow, (330.0, 330.0), (560.0, 230.0));
            e.tool = Tool::Step;
            e.press(f, (560.0, 60.0), 2.0);
            e.press(f, (430.0, 396.0), 2.0);
            e.tool = Tool::Arrow;
        }
        crate::testutil::shot(&mut h, "editor");
    }

    #[test]
    fn toolbar_order_and_tips() {
        let mut h = harness("toolbar");
        let labels: Vec<String> = h.root().children_recursive().filter(|n| n.accesskit_node().role() == egui::accesskit::Role::Button)
            .filter_map(|n| n.accesskit_node().label()).collect();
        assert_eq!(&labels[..8], ["Arrow", "Box", "Highlight", "Text", "Step", "Pixelate", "Cut Out", "Crop"]);
        assert_eq!(&labels[8..], ["Annotation color 1", "Annotation color 2", "Annotation color 3", "Annotation color 4", "Annotation color 5", "Redact", "Copy Text", "Pin", "Save", "Copy"]);
        h.get_by_label("Drag to draw an arrow"); // the current tool's tip
        h.get_by_label("Pin").hover();
        h.run();
        h.get_by_label("Float this image above every window");
    }

    #[test]
    fn keys_pick_tools_and_colours() {
        let mut h = harness("keys");
        h.key_press(Key::R);
        h.run();
        assert_eq!(h.state().e.tool, Tool::Box);
        h.key_press(Key::Num2);
        h.run();
        assert_eq!(h.state().e.color, SWATCHES[1]);
        h.key_press(Key::C);
        h.run();
        assert_eq!(h.state().e.tool, Tool::Crop);
        h.state_mut().e.tool = Tool::Text;
        h.state_mut().e.typing = Some(crate::editor::Typing { at: (5.0, 5.0), text: String::new(), focused: true });
        h.key_press(Key::A);
        h.run();
        assert_eq!(h.state().e.tool, Tool::Text, "ignored while typing");
    }

    #[test]
    fn undo_redo_shortcuts_and_view_cache() {
        let mut h = harness("undo");
        h.run();
        let builds = h.state().v.builds;
        h.run();
        assert_eq!(h.state().v.builds, builds, "no rebuild without an edit");
        {
            let s = h.state_mut();
            s.e.tool = Tool::Highlight;
            s.e.press(&mut s.f, (10.0, 10.0), 1.0);
            s.e.drag_to((100.0, 100.0));
            s.e.release(&mut s.f, 1.0);
        }
        h.run();
        assert_eq!(h.state().v.builds, builds + 1, "rebuilt after the edit");
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().e.img, white(640, 360));
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Y);
        h.run();
        assert_ne!(h.state().e.img, white(640, 360));
    }

    #[test]
    fn esc_cancels_drag_then_closes() {
        let mut h = harness("esc");
        { let s = h.state_mut(); s.e.drag = Some(((1.0, 1.0), (50.0, 50.0))); }
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().e.drag.is_none() && h.state().out.is_none());
        h.key_press(Key::Escape);
        h.run();
        assert_eq!(h.state().out, Some(Out::Close));
    }

    /// A real click on the canvas: press and release on separate frames, as a mouse does.
    fn click(h: &mut Harness<'static, S>, at: Pos2) {
        let m = egui::Modifiers::NONE;
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: m });
        h.step();
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: m });
        h.step();
        h.step();
    }

    #[test]
    fn callout_survives_the_click_that_starts_it_and_enter_places_it() {
        let mut h = harness("callout-click");
        h.state_mut().e.tool = Tool::Text;
        click(&mut h, pos2(590.0, 330.0));
        assert!(h.state().e.typing.is_some(), "the text box is still there after the button comes up");
        h.event(Event::Text("Hello".into()));
        h.step();
        h.key_press(Key::Enter);
        h.run();
        assert!(h.state().e.typing.is_none());
        assert_eq!(h.state().e.version, 1, "Enter placed it");
    }

    #[test]
    fn esc_on_a_callout_cancels_it_and_keeps_the_editor() {
        let mut h = harness("callout-esc");
        h.state_mut().e.tool = Tool::Text;
        click(&mut h, pos2(590.0, 330.0));
        h.event(Event::Text("Hi".into()));
        h.step();
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().e.typing.is_none());
        assert_eq!((h.state().e.version, &h.state().out), (0, &None), "cancelled, and the editor stays open");
    }

    #[test]
    fn status_shows_note_and_size() {
        let h = harness("status");
        h.get_by_label("Ready · Ctrl+C to copy    640 × 360");
    }
}
