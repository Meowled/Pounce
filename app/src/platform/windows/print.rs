//! Printing a capture fitted to the page (landscape for wide captures), through the print dialog unless Preferences
//! says not to ask. Call off the UI thread: the dialog runs its own modal loop.
use crate::actions::{Printed, print_fit};
use crate::image::Image;
use crate::platform::windows::clipboard::to_dib;
use windows::Win32::Foundation::{GlobalFree, HWND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP};
use windows::core::w;

pub fn print(img: &Image, ask: bool) -> Printed {
    unsafe {
        // the dialog needs a real top-level owner window on this thread
        let inst = GetModuleHandleW(None).map(Into::into).ok();
        let owner = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("Pounce"), WS_POPUP, 0, 0, 0, 0, None, None, inst, None).unwrap_or_default();
        let r = print_with(img, ask, owner);
        let _ = DestroyWindow(owner);
        r
    }
}

unsafe fn print_with(img: &Image, ask: bool, owner: HWND) -> Printed {
    let mut flags = PD_RETURNDC | PD_NOPAGENUMS | PD_NOSELECTION | PD_NOCURRENTPAGE;
    if !ask { flags |= PD_RETURNDEFAULT; }
    let mut pd = PRINTDLGEXW { lStructSize: size_of::<PRINTDLGEXW>() as u32, hwndOwner: owner, Flags: flags, nStartPage: START_PAGE_GENERAL, nCopies: 1, ..Default::default() };
    if unsafe { PrintDlgExW(&mut pd) }.is_err() { crate::log::error("print dialog failed"); return Printed::Failed; }
    let free = |pd: &PRINTDLGEXW| unsafe {
        if !pd.hDevMode.is_invalid() { let _ = GlobalFree(Some(pd.hDevMode)); }
        if !pd.hDevNames.is_invalid() { let _ = GlobalFree(Some(pd.hDevNames)); }
    };
    if ask && pd.dwResultAction != PD_RESULT_PRINT { free(&pd); if !pd.hDC.is_invalid() { unsafe { let _ = DeleteDC(pd.hDC); } } return Printed::Cancelled; }
    let mut hdc = pd.hDC;
    if hdc.is_invalid() { free(&pd); crate::log::error("print: no printer"); return Printed::Failed; }
    // landscape when the capture is wider than tall
    if !pd.hDevMode.is_invalid() {
        let dm = unsafe { GlobalLock(pd.hDevMode) } as *mut DEVMODEW;
        if !dm.is_null() {
            unsafe {
                (*dm).Anonymous1.Anonymous1.dmOrientation = if img.width > img.height { DMORIENT_LANDSCAPE as i16 } else { DMORIENT_PORTRAIT as i16 };
                (*dm).dmFields |= DM_ORIENTATION;
                let reset = ResetDCW(hdc, dm);
                if !reset.is_invalid() { hdc = reset; }
                let _ = GlobalUnlock(pd.hDevMode);
            }
        }
    }
    let caps = |i| unsafe { GetDeviceCaps(Some(hdc), i) } as f32;
    let (x, y, w, h) = print_fit((img.width, img.height), (caps(LOGPIXELSX), caps(LOGPIXELSY)),
        (caps(PHYSICALWIDTH), caps(PHYSICALHEIGHT)), (caps(PHYSICALOFFSETX), caps(PHYSICALOFFSETY)));
    let dib = to_dib(img);
    let info = dib.as_ptr() as *const BITMAPINFO;
    let doc = DOCINFOW { cbSize: size_of::<DOCINFOW>() as i32, lpszDocName: w!("Pounce capture"), ..Default::default() };
    let ok = unsafe {
        StartDocW(hdc, &doc) > 0 && StartPage(hdc) > 0 && {
            SetStretchBltMode(hdc, HALFTONE);
            let _ = SetBrushOrgEx(hdc, 0, 0, None);
            StretchDIBits(hdc, x as i32, y as i32, w as i32, h as i32, 0, 0, img.width as i32, img.height as i32,
                Some(dib[40..].as_ptr().cast()), info, DIB_RGB_COLORS, SRCCOPY) != 0
        } && EndPage(hdc) > 0 && EndDoc(hdc) > 0
    };
    unsafe { let _ = DeleteDC(hdc); }
    free(&pd);
    if ok { Printed::Sent } else { crate::log::error("print: the printer refused the page"); Printed::Failed }
}
