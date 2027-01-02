//! The messages the HTTP side sends to the render thread (the Python `update_queue` items).

use crate::toast::Toast;
use crate::visual::{HorizontalState, IconsState, PixelMapState, RingUpdate};

/// One request for the renderer, in arrival order.  The renderer drains them once per frame.
/// (Audio-visualizer frames and sounds do not travel here: see [`crate::Shared::take_visualizer_frame`]
/// and [`crate::Receivers::sounds`].)
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Ring text/colour/visibility change (`POST /update`, `GET /update?...`, `GET /<text>`).
    Update(RingUpdate),
    /// Overlay UI scale change; `source` is shown in `GET /scale` (`saved browser setting`, ...).
    Scale {
        /// New scale (0.75..=2.0).
        scale: f64,
        /// Where the value came from.
        source: String,
    },
    /// Close the application (`POST /shutdown`).
    Shutdown,
    /// A chat message was added; rebuild the bubbles from the chat store.
    ChatRefresh,
    /// The chat store was cleared.
    ChatClear,
    /// Combined timed alert (`POST /overlay`).
    OverlayAlert {
        /// Generation token; an expiry only counts when it matches the newest alert.
        generation: u64,
        /// Ring change.
        ring: RingUpdate,
        /// New horizontal-text state (already stored in [`crate::Shared`]).
        horizontal: HorizontalState,
        /// New pixel-map state (already stored in [`crate::Shared`]).
        pixel_map: PixelMapState,
    },
    /// The alert of this generation expired: hide ring, horizontal text and pixel map unless a newer alert
    /// is active (call [`crate::Shared::clear_overlay_layers`] to also reset the shared states).
    OverlayClear {
        /// Generation of the alert that expired.
        generation: u64,
    },
    /// Show a notification card (`POST /v1/toast`).
    Alert(Toast),
    /// Horizontal text layer changed (`POST /horizontal`).
    Horizontal(HorizontalState),
    /// Pixel-map layer changed (`POST /pixel-map`).
    PixelMap(PixelMapState),
    /// The badges of the running add-ons (`POST /addon-icons`).
    Icons(IconsState),
}
