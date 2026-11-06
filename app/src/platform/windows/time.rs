//! Local time for names and log lines.
use pounce_core::files::Stamp;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub fn now() -> Stamp {
    let t = unsafe { GetLocalTime() };
    Stamp { y: t.wYear, mo: t.wMonth as u8, d: t.wDay as u8, h: t.wHour as u8, mi: t.wMinute as u8, s: t.wSecond as u8, ms: t.wMilliseconds }
}
