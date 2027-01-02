//! Operating-system backends.  [`Active`] is the one compiled into this build.

use rr_core::Shared;
use rr_render::{Buttons, Rect, Surface};

pub mod job;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{
    create_backend, local_hhmm, play_wav, show_error, sound_available, Active,
};

#[cfg(not(windows))]
mod headless;
#[cfg(not(windows))]
pub use self::headless::{
    create_backend, local_hhmm, play_wav, show_error, sound_available, Active,
};

/// What the render loop needs from the operating system.
pub trait Backend {
    /// Short name for `GET /renderer`.
    fn name(&self) -> &'static str;
    /// One line describing the backend.
    fn info(&self) -> String;
    /// DPI mode that was applied.
    fn dpi_awareness(&self) -> String;
    /// `true` when surfaces are shown on a screen (rendering is skipped otherwise).
    fn draws(&self) -> bool;
    /// `true` for BGRA pixel order.
    fn wants_bgra(&self) -> bool;
    /// `true` when this backend reads the real mouse, so its position may be published.
    fn owns_cursor(&self) -> bool;
    /// A system font to use instead of the embedded one.
    fn font(&self) -> Option<Vec<u8>>;
    /// Automatic UI scale and the text describing where it came from.
    fn auto_ui_scale(&self) -> (f64, String);
    /// Virtual desktop in physical pixels.
    fn screen(&mut self) -> Rect;
    /// Number of monitors.
    fn monitor_count(&self) -> u32;
    /// Cursor position in desktop pixels.
    fn cursor(&mut self, shared: &Shared) -> (f32, f32);
    /// Mouse buttons currently held.
    fn buttons(&mut self) -> Buttons;
    /// Waits until the next frame is due.  `deadline` is the fallback for a steady 60 Hz; a backend that can
    /// follow the screen's refresh does that instead.
    fn wait_for_frame(&mut self, deadline: std::time::Instant) {
        if let Some(wait) = deadline.checked_duration_since(std::time::Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    /// Shows exactly these surfaces and hides every other one.
    fn present(&mut self, surfaces: &[Surface<'_>]);
    /// Re-asserts the always-on-top order.
    fn keep_on_top(&mut self);
    /// Handles system events.  Returns `true` when the user asked to quit.
    fn pump(&mut self) -> bool;
}

/// The automatic scale rule of the Python version.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn scale_from_display(dpi: u32, primary_height: u32) -> (f64, String) {
    let dpi_scale = f64::from(dpi.max(1)) / 96.0;
    let resolution_scale = (f64::from(primary_height.max(1)) / 1080.0).sqrt();
    let scale = 1.12f64.max(dpi_scale).max(resolution_scale).min(1.5);
    (
        (scale * 1000.0).round() / 1000.0,
        format!("automatic (system DPI {dpi}, primary height {primary_height}px)"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_scale_is_clamped() {
        assert_eq!(scale_from_display(96, 1080).0, 1.12);
        assert_eq!(scale_from_display(120, 1080).0, 1.25);
        assert_eq!(scale_from_display(96, 2160).0, 1.414);
        assert_eq!(scale_from_display(192, 2160).0, 1.5);
    }
}
