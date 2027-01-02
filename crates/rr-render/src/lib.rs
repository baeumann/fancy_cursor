//! `rr-render`: deterministic, OS independent simulation and CPU software renderer of the Rubber Ring overlay.
//!
//! See `API.md`.  The platform layer owns the window(s): it feeds [`Input`] and commands into an [`Engine`],
//! calls [`Engine::step`] and [`Engine::render`], and presents the returned [`Surface`]s.

// `!(x > 0.0)` is deliberate: it also rejects NaN.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

mod engine;
mod gfx;
mod obs;
mod orbit;
pub mod smoke;
mod viz;

pub use engine::Engine;

/// Embedded Liberation Mono Bold (SIL OFL 1.1, see `assets/OFL.txt`).
pub const EMBEDDED_FONT: &[u8] = include_bytes!("../assets/LiberationMono-Bold.ttf");

/// Builds the shared smoke noise fields now (about 60-90 ms in release builds).  Optional: they are built on
/// the first burst otherwise.  Safe to call from a background thread.
pub fn warm_smoke() {
    smoke::warm();
}

/// Engine construction parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineConfig {
    /// Overlay UI scale (clamped to 0.75..=2).
    pub ui_scale: f64,
    /// Seed of the smoke random generator (same seed and inputs give identical pixels).
    pub seed: u64,
    /// `true` for BGRA premultiplied pixels (Windows), `false` for RGBA.
    pub bgra: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            ui_scale: 1.0,
            seed: 0x00C0_FFEE,
            bgra: false,
        }
    }
}

/// Pressed mouse buttons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Buttons {
    /// Left button.
    pub left: bool,
    /// Right button.
    pub right: bool,
    /// Middle button.
    pub middle: bool,
}

/// Integer rectangle in physical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left.
    pub x: i32,
    /// Top.
    pub y: i32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// Per-frame input.  `cursor` is in absolute desktop coordinates (what `GetCursorPos` returns); `screen` is the
/// virtual screen rectangle in the same coordinates.  Surface positions use the same coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Input {
    /// Cursor position.
    pub cursor: (f32, f32),
    /// Mouse buttons.
    pub buttons: Buttons,
    /// Virtual screen.
    pub screen: Rect,
    /// Seconds since the previous step.
    pub dt: f32,
    /// Monotonic seconds (informational; the engine runs on the sum of `dt`).
    pub time: f64,
}

/// One rendered window content: premultiplied 8-bit pixels, RGBA or BGRA per [`EngineConfig::bgra`].
#[derive(Debug, Clone, Copy)]
pub struct Surface<'a> {
    /// 0 = cursor effects, 1 = toast card.
    pub id: u8,
    /// Left edge in desktop coordinates.
    pub x: i32,
    /// Top edge in desktop coordinates.
    pub y: i32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes, rows top to bottom, no padding.
    pub pixels: &'a [u8],
}

/// The surfaces of one frame (empty when nothing is visible).  Dereferences to `[Surface]`.
///
/// A plain `&[Surface]` cannot be returned without allocation or `unsafe` (the slice itself would have to be
/// stored next to the buffers it borrows), so the two surface descriptors live in this small value.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    items: [Surface<'a>; 2],
    len: usize,
}

impl<'a> Frame<'a> {
    pub(crate) fn new(items: [Surface<'a>; 2], len: usize) -> Frame<'a> {
        Frame { items, len }
    }
}

impl<'a> std::ops::Deref for Frame<'a> {
    type Target = [Surface<'a>];
    fn deref(&self) -> &[Surface<'a>] {
        &self.items[..self.len]
    }
}

impl<'a> IntoIterator for Frame<'a> {
    type Item = Surface<'a>;
    type IntoIter = std::iter::Take<std::array::IntoIter<Surface<'a>, 2>>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter().take(self.len)
    }
}

impl<'a, 'b> IntoIterator for &'b Frame<'a> {
    type Item = &'b Surface<'a>;
    type IntoIter = std::slice::Iter<'b, Surface<'a>>;
    fn into_iter(self) -> Self::IntoIter {
        self.items[..self.len].iter()
    }
}

/// Engine counters (for `GET /renderer`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    /// Ring glyphs + text glyphs + sprite pixels + visualizer cells + chat bubbles + toast.
    pub objects: usize,
    /// Live smoke puffs.
    pub particles: usize,
    /// Active click ripples.
    pub ripples: usize,
    /// Surfaces produced by the last render.
    pub surfaces: usize,
    /// Pixels of all surfaces of the last render.
    pub pixels: usize,
    /// Wall time of the last `render` call that drew something, in milliseconds.
    pub render_ms: f64,
    /// Part of `render_ms` spent on smoke (blit and upsample).
    pub smoke_ms: f64,
    /// Wall time of the last `step`, in milliseconds.
    pub step_ms: f64,
    /// Whether the last `render` produced new pixels (false: the previous frame is returned unchanged).
    pub frame_changed: bool,
    /// Resolution divisor of the smoke accumulation buffer in the last render (1, 2 or 4).
    pub smoke_divisor: u32,
}
