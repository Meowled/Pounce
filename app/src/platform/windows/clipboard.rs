//! Clipboard: an image goes on as a DIB plus a "PNG" stream so Office, Teams and browsers all paste it; text as
//! Unicode. Every copy is flagged so Windows never syncs it to the cloud clipboard. Another app often holds the
//! clipboard for a moment, so opening it is retried 10 times, 50 ms apart.
use crate::image::Image;
use std::cell::Cell;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::core::w;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

/// Calls `open` up to 10 times, 50 ms apart, until it succeeds.
pub fn with_retry(mut open: impl FnMut() -> bool) -> bool {
    for i in 0..10 {
        if open() { return true; }
        if i < 9 { std::thread::sleep(std::time::Duration::from_millis(50)); }
    }
    false
}

/// CF_DIB bytes: a BITMAPINFOHEADER (32-bit, BI_RGB, positive height = bottom-up rows) then the pixels.
pub fn to_dib(img: &Image) -> Vec<u8> {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut d = Vec::with_capacity(40 + w * h * 4);
    d.extend_from_slice(&40u32.to_le_bytes());
    d.extend_from_slice(&(w as i32).to_le_bytes());
    d.extend_from_slice(&(h as i32).to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes()); // planes
    d.extend_from_slice(&32u16.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    d.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    d.extend_from_slice(&[0u8; 16]); // resolution, colours used/important
    for y in (0..h).rev() { d.extend_from_slice(&img.bgra[y * img.stride..y * img.stride + w * 4]); }
    d
}

thread_local! { static OWNER: Cell<isize> = const { Cell::new(0) }; }

/// The clipboard needs an owner window (with none, EmptyClipboard leaves no owner and SetClipboardData fails).
fn owner() -> HWND {
    OWNER.with(|o| {
        if o.get() == 0 { o.set(crate::platform::windows::shell::message_window("PounceClipboardOwner").0 as isize); }
        HWND(o.get() as _)
    })
}

fn global(bytes: &[u8]) -> Option<HGLOBAL> {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
        let p = GlobalLock(g) as *mut u8;
        if p.is_null() { let _ = GlobalFree(Some(g)); return None; }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(g);
        Some(g)
    }
}

/// Windows' "don't sync this" flag: a DWORD 0 in the registered `CanUploadToCloudClipboard` format. With "Sync across
/// your devices" on, Windows would otherwise upload every capture and every Copy Text to the person's other devices,
/// which breaks "stays on your PC". Pasting, Win+V history and "Edit copied" are unaffected. None if Windows won't
/// register the format.
fn no_cloud_upload() -> Option<(u32, Vec<u8>)> {
    let format = unsafe { RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")) };
    (format != 0).then(|| (format, 0u32.to_le_bytes().to_vec()))
}

/// Opens (with retry), empties, puts every (format, bytes) on, closes. The system owns memory it accepted. Every copy
/// also carries the no-cloud-upload flag.
fn put(items: &[(u32, Vec<u8>)]) -> bool {
    let h = owner();
    if !with_retry(|| unsafe { OpenClipboard(Some(h)) }.is_ok()) { return false; }
    let mut ok = unsafe { EmptyClipboard() }.is_ok();
    for (format, bytes) in items {
        let Some(g) = global(bytes) else { ok = false; continue };
        if unsafe { SetClipboardData(*format, Some(HANDLE(g.0))) }.is_err() { unsafe { let _ = GlobalFree(Some(g)); } ok = false; }
    }
    // best effort: a copy that can't carry the flag still copies
    if let Some((format, bytes)) = no_cloud_upload() && let Some(g) = global(&bytes)
        && unsafe { SetClipboardData(format, Some(HANDLE(g.0))) }.is_err() { unsafe { let _ = GlobalFree(Some(g)); } }
    unsafe { let _ = CloseClipboard(); }
    ok
}

pub fn copy_image(img: &Image) -> bool {
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let png = pounce_core::png::encode_png(&img.bgra, img.width, img.height, img.stride);
    put(&[(CF_DIB, to_dib(img)), (png_format, png)])
}

/// CF_DIB bytes as a .bmp file (adds the 14-byte file header), so WIC can decode every DIB variant.
pub fn dib_as_bmp(dib: &[u8]) -> Vec<u8> {
    let u32at = |o: usize| dib.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let header = u32at(0);
    let bits = dib.get(14..16).map_or(32, |b| u16::from_le_bytes([b[0], b[1]])) as u32;
    let masks = if header == 40 && u32at(16) == 3 { 12 } else { 0 }; // BI_BITFIELDS colour masks follow a v1 header
    let used = u32at(32);
    let palette = if used > 0 { used * 4 } else if bits <= 8 { (1 << bits) * 4 } else { 0 };
    let off = 14 + header + masks + palette;
    let mut f = Vec::with_capacity(14 + dib.len());
    f.extend_from_slice(b"BM");
    f.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&off.to_le_bytes());
    f.extend_from_slice(dib);
    f
}

/// The clipboard's picture for "Edit copied image": a "PNG" stream (keeps transparency), else a bitmap, else the
/// first copied file that is a picture. None when there is nothing usable; errors are swallowed.
pub fn read_image() -> Option<Image> {
    use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable};
    use windows::Win32::System::Memory::GlobalSize;
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    const CF_HDROP: u32 = 15;
    enum Got { Png(Vec<u8>), Dib(Vec<u8>), File(std::path::PathBuf) }
    let h = owner();
    if !with_retry(|| unsafe { OpenClipboard(Some(h)) }.is_ok()) { return None; }
    let bytes = |format: u32| -> Option<Vec<u8>> {
        unsafe {
            let g = HGLOBAL(GetClipboardData(format).ok()?.0);
            let p = GlobalLock(g) as *const u8;
            if p.is_null() { return None; }
            let v = std::slice::from_raw_parts(p, GlobalSize(g)).to_vec();
            let _ = GlobalUnlock(g);
            Some(v)
        }
    };
    let got = unsafe {
        let png = RegisterClipboardFormatW(w!("PNG"));
        if IsClipboardFormatAvailable(png).is_ok() { bytes(png).map(Got::Png) }
        else if IsClipboardFormatAvailable(CF_DIB).is_ok() { bytes(CF_DIB).map(Got::Dib) }
        else if IsClipboardFormatAvailable(CF_HDROP).is_ok() {
            GetClipboardData(CF_HDROP).ok().and_then(|d| {
                let drop = HDROP(d.0);
                (0..DragQueryFileW(drop, u32::MAX, None)).find_map(|i| {
                    let mut buf = vec![0u16; 1024];
                    let n = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                    let p = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n]));
                    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                    ["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff"].contains(&ext.as_str()).then_some(Got::File(p))
                })
            })
        } else { None }
    };
    unsafe { let _ = CloseClipboard(); }
    use crate::platform::windows::wic::{decode_bytes, decode_file};
    match got? { Got::Png(b) => decode_bytes(&b), Got::Dib(d) => decode_bytes(&dib_as_bmp(&d)), Got::File(p) => decode_file(&p) }
}

/// A file on the clipboard (CF_HDROP): pastes as an attachment in Teams and Outlook.
pub fn copy_files(paths: &[std::path::PathBuf]) -> bool { put(&[(15, crate::platform::windows::record::dropfiles(paths))]) }

pub fn copy_text(s: &str) -> bool {
    let bytes: Vec<u8> = s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect();
    put(&[(CF_UNICODETEXT, bytes)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::test_image;

    #[test]
    fn retry_gives_up_after_ten() {
        let mut n = 0;
        assert!(!with_retry(|| { n += 1; false }));
        assert_eq!(n, 10);
    }

    #[test]
    fn retry_succeeds_on_third() {
        let mut n = 0;
        assert!(with_retry(|| { n += 1; n == 3 }));
        assert_eq!(n, 3);
    }

    #[test]
    fn copies_say_no_cloud_upload() {
        let (format, bytes) = no_cloud_upload().expect("Windows registers the format");
        assert!(format >= 0xC000, "a registered format, not a standard one: {format:#x}");
        assert_eq!(bytes, [0, 0, 0, 0], "a DWORD 0 means don't sync to other devices");
    }

    #[test]
    fn dib_is_bottom_up() {
        let img = test_image(2, 2); // pixel (x, y) = [x, y, 200, 255]
        let d = to_dib(&img);
        assert_eq!(u32::from_le_bytes(d[0..4].try_into().unwrap()), 40); // header size
        assert_eq!(i32::from_le_bytes(d[8..12].try_into().unwrap()), 2); // positive height: bottom-up
        assert_eq!(u16::from_le_bytes(d[14..16].try_into().unwrap()), 32);
        assert_eq!(d.len(), 40 + 2 * 2 * 4);
        assert_eq!(&d[40..44], &[0, 1, 200, 255]); // first stored row is the image's bottom row (y = 1)
        assert_eq!(&d[48..52], &[0, 0, 200, 255]);
    }

    #[test]
    fn dib_reads_back_through_a_bmp_wrapper() {
        let img = test_image(3, 2);
        let back = crate::platform::windows::wic::decode_bytes(&dib_as_bmp(&to_dib(&img))).unwrap();
        assert_eq!((back.width, back.height), (3, 2));
        assert_eq!(back.packed().chunks(4).map(|p| &p[..3]).collect::<Vec<_>>(), img.packed().chunks(4).map(|p| &p[..3]).collect::<Vec<_>>());
    }

    /// Writes the real clipboard: run only on purpose (`cargo test -- --ignored clipboard_image_read_back`).
    #[test]
    #[ignore]
    fn clipboard_image_read_back() {
        assert!(copy_image(&test_image(4, 4)));
        let back = read_image().unwrap();
        assert_eq!((back.width, back.height), (4, 4));
    }

    /// Writes the real clipboard: run only on purpose (`cargo test -- --ignored clipboard_round_trip`).
    #[test]
    #[ignore]
    fn clipboard_round_trip() {
        use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable};
        assert!(copy_image(&test_image(4, 4)));
        unsafe {
            let png = RegisterClipboardFormatW(w!("PNG"));
            assert!(IsClipboardFormatAvailable(CF_DIB).is_ok() && IsClipboardFormatAvailable(png).is_ok());
            assert!(IsClipboardFormatAvailable(no_cloud_upload().unwrap().0).is_ok(), "flagged: never synced to the cloud clipboard");
            assert!(OpenClipboard(None).is_ok());
            assert!(GetClipboardData(CF_DIB).is_ok());
            let _ = CloseClipboard();
        }
        assert!(copy_text("#12AB34"));
    }
}
