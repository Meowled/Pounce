//! Every OS call the app makes goes through here; a Linux port adds `platform/linux/` with the same functions.
#[cfg(windows)]
pub mod windows;
