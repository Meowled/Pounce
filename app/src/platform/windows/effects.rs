//! The real after-capture effects on Windows.
use crate::actions::{Effects, Printed};
use crate::image::Image;
use crate::platform::windows::{clipboard, print, shellexec, time};
use pounce_core::files::Stamp;
use std::path::Path;

pub struct WinEffects;

impl Effects for WinEffects {
    fn copy(&mut self, img: &Image) -> bool { clipboard::copy_image(img) }
    fn now(&mut self) -> Stamp { time::now() }
    fn open_with(&mut self, app: &str, path: &Path) -> bool { shellexec::open_with(app, path) }
    fn print(&mut self, img: &Image, ask: bool) -> Printed { print::print(img, ask) }
    fn log(&mut self, text: &str) { crate::log::error(text) }
    fn app_name(&mut self, app: &str) -> String { shellexec::app_name(app) }
}
