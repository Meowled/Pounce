//! Worker threads that touch shell UI (the print dialog, ShellExecute) need a single-threaded COM apartment.
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};

/// Runs `f` with this thread in a single-threaded COM apartment (left again afterwards if this call entered it).
pub fn sta<R>(f: impl FnOnce() -> R) -> R {
    let entered = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
    let r = f();
    if entered { unsafe { CoUninitialize() }; }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::S_FALSE;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    #[test]
    fn worker_threads_are_in_a_com_apartment() {
        let hr = std::thread::spawn(|| sta(|| unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // already initialised: S_FALSE
            CoUninitialize();
            hr
        })).join().unwrap();
        assert_eq!(hr, S_FALSE);
    }
}
