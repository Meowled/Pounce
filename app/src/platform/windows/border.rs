//! The recording border (Recording.cs RecordingBorder): red corner brackets joined by a faint line, a layered
//! per-pixel-alpha window that is click-through and never in a capture. An area or screen: inside its edges. A window:
//! 7·S outside its frame, following it, hidden while it is minimised, cloaked or gone. Lives on the shell thread.
use super::record::{around_rect, border_geometry, border_visible};
use crate::geom::RectI;
use crate::platform::windows::window as win;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;
use windows_numerics::Vector2;

const RED: (f32, f32, f32) = (1.0, 0x61 as f32 / 255.0, 0x61 as f32 / 255.0);

pub struct Border { hwnd: HWND, window: isize, frame: Option<RectI>, drawn: (i32, i32), shown: bool }

/// The window's frame (DWM extended bounds), or None while it is minimised, cloaked or gone.
fn frame_of(h: HWND) -> Option<RectI> {
    unsafe {
        let gone = !IsWindow(Some(h)).as_bool();
        let mut cloaked = 0u32;
        if !gone { let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as _, 4); }
        if !border_visible(!gone && IsIconic(h).as_bool(), cloaked != 0, gone) { return None; }
        let mut r = RECT::default();
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as _, size_of::<RECT>() as u32).ok()?;
        Some(RectI { l: r.left, t: r.top, r: r.right, b: r.bottom })
    }
}

/// The border picture (premultiplied BGRA, w x h) drawn with Direct2D.
fn draw(w: i32, h: i32, s: f32, around_window: bool) -> Option<Vec<u8>> {
    let (w, h) = (w.max(1) as u32, h.max(1) as u32);
    crate::platform::windows::bake::keep_mta();
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let bmp = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad).ok()?;
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
        let props = D2D1_RENDER_TARGET_PROPERTIES { r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, ..Default::default() };
        let rt = d2d.CreateWicBitmapRenderTarget(&bmp, &props).ok()?;
        let (t, leg, r) = border_geometry(w as f32, h as f32, s, around_window);
        rt.BeginDraw();
        rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        if leg >= 2.0 {
            let (x, y, rr, b) = (t / 2.0, t / 2.0, w as f32 - t / 2.0, h as f32 - t / 2.0);
            let faint = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: RED.0, g: RED.1, b: RED.2, a: 110.0 / 255.0 }, None).ok()?;
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x, top: y, right: rr, bottom: b }, radiusX: r, radiusY: r }, &faint, (1.5 * s).max(1.0), None);
            let pen = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: RED.0, g: RED.1, b: RED.2, a: 1.0 }, None).ok()?;
            let style = d2d.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() }, None).ok()?;
            let v = |a: f32, b: f32| Vector2 { X: a, Y: b };
            // each corner: a leg, the rounded corner, the other leg
            for (from, bend_in, bend_out, to) in [
                (v(x, y + leg), v(x, y + r), v(x + r, y), v(x + leg, y)),
                (v(rr - leg, y), v(rr - r, y), v(rr, y + r), v(rr, y + leg)),
                (v(rr, b - leg), v(rr, b - r), v(rr - r, b), v(rr - leg, b)),
                (v(x + leg, b), v(x + r, b), v(x, b - r), v(x, b - leg)),
            ] {
                let g = d2d.CreatePathGeometry().ok()?;
                let sink = g.Open().ok()?;
                sink.BeginFigure(from, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(bend_in);
                if r > 0.0 { sink.AddArc(&D2D1_ARC_SEGMENT { point: bend_out, size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0, sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: D2D1_ARC_SIZE_SMALL }); }
                sink.AddLine(to);
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close().ok()?;
                rt.DrawGeometry(&g, &pen, t, &style);
            }
        }
        rt.EndDraw(None, None).ok()?;
        drop(rt);
        let mut px = vec![0u8; (w * h * 4) as usize];
        bmp.CopyPixels(std::ptr::null(), w * 4, &mut px).ok()?;
        Some(px)
    }
}

/// Puts the premultiplied picture on the layered window at `r`.
pub fn show_layered(hwnd: HWND, r: RectI, px: &[u8]) {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: r.w(), biHeight: -r.h(), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len().min((r.w() * r.h() * 4) as usize));
            let old = SelectObject(mem, dib.into());
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(hwnd, Some(screen), Some(&POINT { x: r.l, y: r.t }), Some(&SIZE { cx: r.w(), cy: r.h() }), Some(mem), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
            SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}

/// A hidden, click-through, topmost window with per-pixel alpha (fill it with `show_layered`): the border, and the
/// tucked paw without its box.
pub fn layered_window(title: windows::core::PCWSTR, at: RectI) -> Option<HWND> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let wc = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW_), hInstance: inst, lpszClassName: w!("PounceBorder"), ..Default::default() };
        RegisterClassW(&wc); // 0 once registered: fine
        let ex = WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        CreateWindowExW(ex, w!("PounceBorder"), title, WS_POPUP, at.l, at.t, at.w(), at.h(), None, None, Some(inst), None).ok()
    }
}

impl Border {
    /// Shows the border for `area` (or, with `window`, around that window). On the shell thread.
    pub fn show(area: RectI, window: isize) -> Option<Border> {
        let hwnd = layered_window(w!("Pounce border"), area)?;
        win::exclude_from_capture(hwnd, true); // always: the border must never be in the recording
        let mut b = Border { hwnd, window, frame: None, drawn: (0, 0), shown: false };
        if window == 0 { b.render(area, false); b.show_window(); } else { b.follow(); }
        Some(b)
    }

    fn render(&mut self, r: RectI, around: bool) {
        let (_, _, s) = win::monitor_at(r.l + r.w() / 2, r.t + r.h() / 2);
        if let Some(px) = draw(r.w(), r.h(), s, around) { show_layered(self.hwnd, r, &px); self.drawn = (r.w(), r.h()); }
    }

    fn show_window(&mut self) { unsafe { let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE); } self.shown = true; }

    /// Keeps up with a recorded window (16 ms timer): move cheaply, redraw only when its size changes.
    pub fn follow(&mut self) {
        if self.window == 0 { return; }
        let Some(f) = frame_of(HWND(self.window as _)) else {
            if self.shown { unsafe { let _ = ShowWindow(self.hwnd, SW_HIDE); } self.shown = false; }
            return;
        };
        if Some(f) != self.frame || !self.shown {
            self.frame = Some(f);
            let (mon, _, s) = win::monitor_at(f.l + f.w() / 2, f.t + f.h() / 2);
            let b = around_rect(f, mon, s);
            if (b.w(), b.h()) != self.drawn { self.render(b, true); }
            else { unsafe { let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), b.l, b.t, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE); } }
        }
        if !self.shown { self.show_window(); }
    }
}

impl Drop for Border { fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.hwnd); } } }

#[allow(non_snake_case)]
unsafe extern "system" fn DefWindowProcW_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_GETMINMAXINFO { // allow a tiny area (Windows' minimum window size would grow it)
        let mmi = lp.0 as *mut MINMAXINFO;
        if !mmi.is_null() { unsafe { (*mmi).ptMinTrackSize = POINT { x: 1, y: 1 }; } }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_picture_has_red_corners_and_a_clear_middle() {
        let px = draw(400, 300, 1.0, false).unwrap();
        let at = |x: usize, y: usize| { let o = (y * 400 + x) * 4; [px[o], px[o + 1], px[o + 2], px[o + 3]] };
        let corner = at(2, 20); // on the left leg near the top-left corner
        assert!(corner[3] > 200 && corner[2] > 200, "a solid red bracket: {corner:?}");
        assert_eq!(at(200, 150)[3], 0, "transparent inside");
        let mid_edge = at(200, 2); // between the brackets: only the faint line
        assert!(mid_edge[3] > 0 && mid_edge[3] < 200, "a faint line: {mid_edge:?}");
    }
}
