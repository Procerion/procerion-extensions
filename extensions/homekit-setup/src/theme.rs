//! Status colours that stay readable in light and dark mode.
use eframe::egui::Color32;
use std::sync::atomic::{AtomicBool, Ordering};
static LIGHT: AtomicBool = AtomicBool::new(false);
/// Follows the window's light or dark mode; called once per frame.
pub fn follow(ctx: &eframe::egui::Context) {
    LIGHT.store(!ctx.style().visuals.dark_mode, Ordering::Relaxed);
}
fn light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}
pub fn error() -> Color32 {
    if light() {
        Color32::from_rgb(177, 25, 40)
    } else {
        Color32::LIGHT_RED
    }
}
pub fn warning() -> Color32 {
    if light() {
        Color32::from_rgb(136, 82, 0)
    } else {
        Color32::from_rgb(255, 165, 36)
    }
}
