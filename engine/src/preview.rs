//! Offscreen render of the overlay over a synthetic desktop, saved as PNG, so the GPU drawing can be checked by eye
//! (and diffed) without ever touching the real screen.

use windows::Win32::Foundation::{GENERIC_WRITE, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, Result, w};

use crate::grab::{Grabber, monitors};
use crate::render::{self, Purpose, Res, Scene, color};

const W: u32 = 1600;
const H: u32 = 900;

fn bitmap(dc: &ID2D1DeviceContext, options: D2D1_BITMAP_OPTIONS) -> Result<ID2D1Bitmap1> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0, dpiY: 96.0, bitmapOptions: options, ..Default::default()
    };
    unsafe { dc.CreateBitmap(D2D_SIZE_U { width: W, height: H }, None, 0, &props) }
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F { D2D_RECT_F { left: l, top: t, right: r, bottom: b } }

/// A fake app window on a fake desktop.
fn desktop(dc: &ID2D1DeviceContext) -> Result<ID2D1Bitmap1> {
    let bmp = bitmap(dc, D2D1_BITMAP_OPTIONS_TARGET)?;
    unsafe {
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let font = dw.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 22.0, w!("en-us"))?;
        dc.SetTarget(&bmp);
        dc.BeginDraw();
        dc.Clear(Some(&color(0x1f2937, 1.0)));
        let b = dc.CreateSolidColorBrush(&color(0xffffff, 1.0), None)?;
        dc.FillRectangle(&rect(120.0, 100.0, 1000.0, 640.0), &b);
        b.SetColor(&color(0xf3f4f6, 1.0));
        dc.FillRectangle(&rect(120.0, 100.0, 330.0, 640.0), &b);
        b.SetColor(&color(0x2563eb, 1.0));
        dc.FillRectangle(&rect(380.0, 540.0, 520.0, 588.0), &b);
        b.SetColor(&color(0x111827, 1.0));
        for (i, line) in ["Vendor profile", "Contact: jane.doe@example.com", "Phone: (206) 555-0134", "Status: Active"].iter().enumerate() {
            let t: Vec<u16> = line.encode_utf16().collect();
            dc.DrawText(&t, &font, &rect(380.0, 130.0 + i as f32 * 60.0, 990.0, 170.0 + i as f32 * 60.0), &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        b.SetColor(&color(0xe5e7eb, 1.0));
        dc.FillRectangle(&rect(1080.0, 100.0, 1480.0, 800.0), &b);
        dc.EndDraw(None, None)?;
        dc.SetTarget(None);
    }
    Ok(bmp)
}

/// Writes `hover.png` (snapping to a window) and `drag.png` (dragging a region) into `dir`.
pub fn write(dir: &str) -> Result<()> {
    let grabber = Grabber::new(&monitors())?;
    let res = Res::new(&grabber.d2d)?;
    let dc = &grabber.adapters[0].dc;
    let src = desktop(dc)?;
    let screen = RECT { left: 0, top: 0, right: W as i32, bottom: H as i32 };
    let scenes = [
        ("hover.png", Scene { purpose: Purpose::Screenshot, monitor: screen, cursor_monitor: screen, cur: (700, 360), sel: Some(RECT { left: 120, top: 100, right: 1000, bottom: 640 }), dragging: false, s: 1.25, pixel: Some(0xffffff) }),
        ("drag.png", Scene { purpose: Purpose::Screenshot, monitor: screen, cursor_monitor: screen, cur: (1010, 600), sel: Some(RECT { left: 360, top: 515, right: 1011, bottom: 601 }), dragging: true, s: 1.25, pixel: Some(0x2563eb) }),
        ("record.png", Scene { purpose: Purpose::Record, monitor: screen, cursor_monitor: screen, cur: (700, 360), sel: Some(RECT { left: 120, top: 100, right: 1000, bottom: 640 }), dragging: false, s: 1.25, pixel: Some(0xffffff) }),
    ];
    for (name, scene) in scenes {
        let target = bitmap(dc, D2D1_BITMAP_OPTIONS_TARGET)?;
        let readable = bitmap(dc, D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)?;
        unsafe {
            dc.SetTarget(&target);
            dc.BeginDraw();
            render::draw(dc, &res, &src, &scene)?;
            dc.EndDraw(None, None)?;
            dc.SetTarget(None);
            readable.CopyFromBitmap(None, &target, None)?;
            let map = readable.Map(D2D1_MAP_OPTIONS_READ)?;
            let bytes = std::slice::from_raw_parts(map.bits, map.pitch as usize * H as usize);
            let saved = save_png(&format!("{dir}/{name}"), bytes, W, H, map.pitch);
            readable.Unmap()?;
            saved?;
        }
    }
    Ok(())
}

/// BGRA (straight alpha), top-down. WIC must be usable on this thread (COM initialised).
pub(crate) fn save_png(path: &str, bytes: &[u8], width: u32, height: u32, pitch: u32) -> Result<()> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        let mut bag = None;
        encoder.CreateNewFrame(&mut frame, &mut bag)?;
        let frame = frame.unwrap();
        frame.Initialize(None)?;
        frame.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat32bppBGRA; // PNG has no 32bpp BGR; the encoder would silently switch to 24bpp
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat32bppBGRA { return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL)); }
        frame.WritePixels(height, pitch, bytes)?;
        frame.Commit()?;
        encoder.Commit()
    }
}
