//! Limits and defaults shared by the whole product (ported from the constants block of the Python app).

/// Default ring text.
pub const DEFAULT_TEXT: &str = "SYSTEM ONLINE • ";
/// Default ring colour.
pub const DEFAULT_COLOR: &str = "#00FFAA";
/// Ring radius in pixels at UI scale 1.
pub const RING_RADIUS: u32 = 44;
/// Maximum ring text length (characters).
pub const MAX_TEXT_LENGTH: usize = 200;
/// Maximum toast title length shown by the renderer.
pub const MAX_ALERT_TITLE_LENGTH: usize = 80;
/// Maximum horizontal text length (characters).
pub const MAX_HORIZONTAL_TEXT_LENGTH: usize = 200;
/// Maximum pixel-map rows.
pub const MAX_PIXEL_ROWS: usize = 32;
/// Maximum pixel-map columns.
pub const MAX_PIXEL_COLUMNS: usize = 32;
/// Maximum number of filled pixel-map cells.
pub const MAX_PIXEL_COUNT: usize = 512;
/// Maximum steps of a sound matrix.
pub const MAX_SOUND_STEPS: usize = 24;
/// Sample rate of the synthesised notification sounds.
pub const SOUND_SAMPLE_RATE: u32 = 22050;

/// Spring stiffness of the ring nodes.
pub const STIFFNESS: f64 = 0.42;
/// Spring damping of the ring nodes.
pub const DAMPING: f64 = 0.55;
/// Ring spin speed (radians per frame at 60 fps).
pub const SPIN_SPEED: f64 = 0.015;
/// Colour of the text outline.
pub const OUTLINE_COLOR: &str = "#000000";
/// Offsets of the eight dark copies drawn behind each glyph.
pub const OUTLINE_OFFSETS: [(f64, f64); 8] = [
    (-1.35, 0.0),
    (1.35, 0.0),
    (0.0, -1.35),
    (0.0, 1.35),
    (-0.95, -0.95),
    (0.95, -0.95),
    (-0.95, 0.95),
    (0.95, 0.95),
];

/// Loopback address of the one HTTP server.
pub const API_HOST: &str = "127.0.0.1";
/// Port of the one HTTP server.
pub const API_PORT: u16 = 8765;
/// UDP port of the optional native OBS source bridge.
pub const NATIVE_BRIDGE_PORT: u16 = 8767;

/// Name of the overlay-scale settings file inside the settings directory.
pub const UI_SETTINGS_FILE: &str = "ui_settings.json";
/// Smallest overlay UI scale.
pub const MIN_UI_SCALE: f64 = 0.75;
/// Largest overlay UI scale.
pub const MAX_UI_SCALE: f64 = 2.0;

/// Maximum simultaneously visible chat bubbles.
pub const CHAT_MAX_MESSAGES: usize = 7;
/// Maximum chat user name length.
pub const CHAT_MAX_USERNAME_LENGTH: usize = 32;
/// Maximum chat message length.
pub const CHAT_MAX_MESSAGE_LENGTH: usize = 500;
/// Chat bubble width in pixels.
pub const CHAT_BUBBLE_WIDTH: u32 = 340;
/// Default chat bubble lifetime in seconds.
pub const CHAT_DEFAULT_DURATION: f64 = 15.0;
/// Gap between chat bubbles in pixels.
pub const CHAT_BUBBLE_GAP: u32 = 8;

/// Largest request body the HTTP layer should accept (the Python `_read_json` limit).
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// Largest overlay-layer snapshot published for the OBS Browser Source.
pub const MAX_OVERLAY_LAYERS_BYTES: usize = 512 * 1024;
