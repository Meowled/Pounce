//! One Pounce at a time: a named mutex (`Local\Pounce.SingleInstance`, or `.dev` for dev builds).
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::HSTRING;

/// Holds the mutex until dropped.
pub struct Instance(HANDLE);

impl Drop for Instance { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } } }

pub fn name(dev: bool) -> &'static str { if dev { r"Local\Pounce.SingleInstance.dev" } else { r"Local\Pounce.SingleInstance" } }

/// None when another instance already holds `name`.
pub fn claim(name: &str) -> Option<Instance> {
    let h = unsafe { CreateMutexW(None, true, &HSTRING::from(name)) }.ok()?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS { unsafe { let _ = CloseHandle(h); } return None; }
    Some(Instance(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_instance_is_refused() {
        let first = claim(r"Local\Pounce.SingleInstance.test");
        assert!(first.is_some());
        assert!(claim(r"Local\Pounce.SingleInstance.test").is_none());
        drop(first);
        assert!(claim(r"Local\Pounce.SingleInstance.test").is_some(), "free again once the first exits");
    }

    #[test]
    fn dev_builds_use_their_own_name() { assert_ne!(name(true), name(false)); }
}
