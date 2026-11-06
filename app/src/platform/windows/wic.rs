//! Decoding pictures with WIC (any format Windows reads: png, jpg, bmp, gif, tif). Files are read into memory first
//! so they are never left locked.
use crate::image::Image;

pub fn decode_bytes(bytes: &[u8]) -> Option<Image> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    if bytes.is_empty() { return None; }
    crate::platform::windows::bake::keep_mta();
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h).ok()?;
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut bgra).ok()?;
        Some(Image { bgra, width: w, height: h, stride: w as usize * 4, x: 0, y: 0 })
    }
}

pub fn decode_file(path: &std::path::Path) -> Option<Image> { decode_bytes(&std::fs::read(path).ok()?) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::test_image;

    #[test]
    fn decode_png_file() {
        let dir = std::env::temp_dir().join("pounce-app-test-wic");
        let _ = std::fs::remove_dir_all(&dir);
        let t = pounce_core::files::Stamp { y: 2026, mo: 1, d: 1, h: 0, mi: 0, s: 0, ms: 0 };
        let img = test_image(5, 3);
        let p = crate::actions::save_png(&img, &dir, &t).unwrap();
        let back = decode_file(&p).unwrap();
        assert_eq!((back.width, back.height), (5, 3));
        assert_eq!(back.packed(), img.packed());
        std::fs::remove_file(&p).unwrap(); // not left locked
    }

    #[test]
    fn decode_rejects_text() {
        assert!(decode_bytes(b"just some text, not a picture").is_none());
        assert!(decode_bytes(&[]).is_none());
    }
}
