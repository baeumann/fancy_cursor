//! The ring text update and the three independent visual layers (horizontal text, pixel map, audio
//! visualizer): state structs with the Python defaults and the payload normalisers.
//!
//! All structs serialise to exactly the JSON the panel and add-ons read (key names and key order).

use crate::color::normalize_color;
use crate::consts::*;
use crate::pyval;
use crate::{Error, Result};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

// ---------------------------------------------------------------------------------------------------------------------
// shared parsing helpers
// ---------------------------------------------------------------------------------------------------------------------

/// Python `_parse_bool`: booleans, or the strings 1/true/yes/on and 0/false/no/off.
pub fn parse_bool(value: &Value, field: &str) -> Result<bool> {
    match value {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(Error::new(format!("{field} must be true or false."))),
        },
        _ => Err(Error::new(format!("{field} must be true or false."))),
    }
}

/// Python `_parse_offset`: a whole number (numeric strings and floats are truncated) in -1000..=1000.
pub fn parse_offset(value: &Value, field: &str) -> Result<i64> {
    let text = format!("{field} must be a whole number between -1000 and 1000.");
    if matches!(value, Value::Bool(_)) {
        return Err(Error::new(text));
    }
    let number = pyval::to_int(value).map_err(|_| Error::new(text))?;
    if !(-1000..=1000).contains(&number) {
        return Err(Error::new(format!(
            "{field} must be between -1000 and 1000."
        )));
    }
    Ok(number)
}

fn object(payload: &Value) -> Result<&Map<String, Value>> {
    payload
        .as_object()
        .ok_or_else(|| Error::new("The request body must be a JSON object."))
}

// ---------------------------------------------------------------------------------------------------------------------
// ring update (POST /update, GET /update?..., ring part of /overlay)
// ---------------------------------------------------------------------------------------------------------------------

/// A validated ring update; only the supplied fields are set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RingUpdate {
    /// New ring text (at most 200 characters).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// New colour, `#RRGGBB`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// New visibility.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
}

/// Validates a ring update body (Python `normalize_update_payload`).
pub fn normalize_update_payload(payload: &Value) -> Result<RingUpdate> {
    let payload = object(payload)?;
    let mut update = RingUpdate::default();
    if let Some(raw) = payload.get("text") {
        let text = pyval::to_str(raw);
        if text.chars().count() > MAX_TEXT_LENGTH {
            return Err(Error::new(format!(
                "Ring text cannot exceed {MAX_TEXT_LENGTH} characters."
            )));
        }
        update.text = Some(text);
    }
    if let Some(raw) = payload.get("color") {
        update.color = Some(normalize_color(raw)?);
    }
    if let Some(raw) = payload.get("visible") {
        update.visible = Some(match raw {
            Value::Bool(b) => *b,
            Value::String(_) => parse_bool(raw, "Visibility")?,
            _ => return Err(Error::new("Visibility must be true or false.")),
        });
    }
    if update == RingUpdate::default() {
        return Err(Error::new("No valid update values were supplied."));
    }
    Ok(update)
}

// ---------------------------------------------------------------------------------------------------------------------
// horizontal text
// ---------------------------------------------------------------------------------------------------------------------

/// State of the horizontal text layer (`GET/POST /horizontal`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HorizontalState {
    /// The text.
    pub text: String,
    /// `#RRGGBB`.
    pub color: String,
    /// Whether it is drawn.
    pub visible: bool,
    /// Offset from the cursor in pixels (-1000..=1000).
    pub offset_x: i64,
    /// Offset from the cursor in pixels (-1000..=1000).
    pub offset_y: i64,
}

impl Default for HorizontalState {
    fn default() -> Self {
        HorizontalState {
            text: String::new(),
            color: "#FFFFFF".into(),
            visible: false,
            offset_x: 0,
            offset_y: 70,
        }
    }
}

/// Validates a horizontal-text body against the current state (Python `normalize_horizontal_payload`).
pub fn normalize_horizontal_payload(
    payload: &Value,
    current: &HorizontalState,
) -> Result<HorizontalState> {
    let payload = object(payload)?;
    let mut result = current.clone();
    if let Some(raw) = payload.get("text") {
        let text = pyval::to_str(raw);
        if text.chars().count() > MAX_HORIZONTAL_TEXT_LENGTH {
            return Err(Error::new(format!(
                "Horizontal text cannot exceed {MAX_HORIZONTAL_TEXT_LENGTH} characters."
            )));
        }
        result.text = text;
    }
    if let Some(raw) = payload.get("color") {
        result.color = normalize_color(raw)?;
    }
    if let Some(raw) = payload.get("visible") {
        result.visible = parse_bool(raw, "visible")?;
    }
    if let Some(raw) = payload.get("offset_x") {
        result.offset_x = parse_offset(raw, "offset_x")?;
    }
    if let Some(raw) = payload.get("offset_y") {
        result.offset_y = parse_offset(raw, "offset_y")?;
    }
    if !["text", "color", "visible", "offset_x", "offset_y"]
        .iter()
        .any(|k| payload.contains_key(*k))
    {
        return Err(Error::new("Provide at least one horizontal text setting."));
    }
    Ok(result)
}

// ---------------------------------------------------------------------------------------------------------------------
// pixel map
// ---------------------------------------------------------------------------------------------------------------------

/// Symbol → `#RRGGBB`, in the order the client sent it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Palette(pub Vec<(char, String)>);

impl Palette {
    /// Colour of a symbol.
    pub fn get(&self, symbol: char) -> Option<&str> {
        self.0
            .iter()
            .find(|(c, _)| *c == symbol)
            .map(|(_, color)| color.as_str())
    }

    /// Whether the symbol has a colour.
    pub fn contains(&self, symbol: char) -> bool {
        self.get(symbol).is_some()
    }

    /// Iterates `(symbol, colour)` in order.
    pub fn iter(&self) -> impl Iterator<Item = (char, &str)> {
        self.0.iter().map(|(c, s)| (*c, s.as_str()))
    }
}

impl Serialize for Palette {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (symbol, color) in &self.0 {
            map.serialize_entry(&symbol.to_string(), color)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Palette {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let raw: Map<String, Value> = Map::deserialize(deserializer)?;
        let mut entries = Vec::new();
        for (key, value) in raw {
            let mut chars = key.chars();
            if let (Some(symbol), None, Some(color)) = (chars.next(), chars.next(), value.as_str())
            {
                entries.push((symbol, color.to_string()));
            }
        }
        Ok(Palette(entries))
    }
}

/// State of the pixel-map layer (`GET/POST /pixel-map`).  `.` and space are transparent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PixelMapState {
    /// Equal-width rows of symbols.
    pub rows: Vec<String>,
    /// Colour per symbol.
    pub palette: Palette,
    /// Size of one cell in pixels (2..=32).
    pub pixel_size: i64,
    /// Whether it is drawn.
    pub visible: bool,
    /// Offset from the cursor in pixels.
    pub offset_x: i64,
    /// Offset from the cursor in pixels.
    pub offset_y: i64,
    /// Whether the sprite wobbles with the cursor speed.
    pub wobble: bool,
}

impl Default for PixelMapState {
    fn default() -> Self {
        PixelMapState {
            rows: [
                ".####...", "######..", "##..##..", "########", ".######.", "..####..", "..#..#..",
                ".##..##.",
            ]
            .iter()
            .map(|r| (*r).to_string())
            .collect(),
            palette: Palette(vec![('#', "#00FFAA".into())]),
            pixel_size: 7,
            visible: false,
            offset_x: 76,
            offset_y: -18,
            wobble: true,
        }
    }
}

fn is_transparent(c: char) -> bool {
    c == '.' || c == ' '
}

/// Validates a pixel-map body against the current state (Python `normalize_pixel_map_payload`).
pub fn normalize_pixel_map_payload(
    payload: &Value,
    current: &PixelMapState,
) -> Result<PixelMapState> {
    let payload = object(payload)?;
    if payload.get("clear") == Some(&Value::Bool(true)) {
        let mut cleared = current.clone();
        cleared.rows.clear();
        cleared.visible = false;
        return Ok(cleared);
    }

    let mut result = current.clone();
    if let Some(raw) = payload.get("rows") {
        let rows: Option<Vec<String>> = raw.as_array().and_then(|items| {
            items
                .iter()
                .map(|i| i.as_str().map(str::to_string))
                .collect()
        });
        let Some(rows) = rows else {
            return Err(Error::new("rows must be an array of strings."));
        };
        if rows.len() > MAX_PIXEL_ROWS {
            return Err(Error::new(format!(
                "Pixel maps can have at most {MAX_PIXEL_ROWS} rows."
            )));
        }
        if let Some(first) = rows.first() {
            let width = first.chars().count();
            if !(1..=MAX_PIXEL_COLUMNS).contains(&width) {
                return Err(Error::new(format!(
                    "Pixel map rows must be between 1 and {MAX_PIXEL_COLUMNS} characters wide."
                )));
            }
            if rows.iter().any(|row| row.chars().count() != width) {
                return Err(Error::new(
                    "Every pixel map row must have exactly the same width.",
                ));
            }
            if rows
                .iter()
                .any(|row| row.chars().any(|c| !pyval::is_printable(c)))
            {
                return Err(Error::new(
                    "Pixel map rows may only contain printable characters.",
                ));
            }
        }
        result.rows = rows;
    }

    if let Some(raw) = payload.get("palette") {
        let Some(map) = raw.as_object() else {
            return Err(Error::new(
                "palette must be an object mapping one-character symbols to colors.",
            ));
        };
        let mut entries: Vec<(char, String)> = Vec::new();
        for (symbol, color) in map {
            let mut chars = symbol.chars();
            let single = match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            };
            let Some(symbol) = single.filter(|c| !is_transparent(*c) && pyval::is_printable(*c))
            else {
                return Err(Error::new(
                    "Palette keys must be single printable characters other than dot or space.",
                ));
            };
            entries.push((symbol, normalize_color(color)?));
        }
        result.palette = Palette(entries);
    }

    if let Some(raw) = payload.get("pixel_size") {
        let size = parse_offset(raw, "pixel_size")?;
        if !(2..=32).contains(&size) {
            return Err(Error::new("pixel_size must be between 2 and 32."));
        }
        result.pixel_size = size;
    }
    if let Some(raw) = payload.get("visible") {
        result.visible = parse_bool(raw, "visible")?;
    }
    if let Some(raw) = payload.get("offset_x") {
        result.offset_x = parse_offset(raw, "offset_x")?;
    }
    if let Some(raw) = payload.get("offset_y") {
        result.offset_y = parse_offset(raw, "offset_y")?;
    }
    if let Some(raw) = payload.get("wobble") {
        result.wobble = parse_bool(raw, "wobble")?;
    }

    if !result.rows.is_empty() {
        let mut missing: Vec<char> = result
            .rows
            .iter()
            .flat_map(|row| row.chars())
            .filter(|c| !is_transparent(*c) && !result.palette.contains(*c))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        if !missing.is_empty() {
            let list: Vec<String> = missing.iter().map(char::to_string).collect();
            return Err(Error::new(format!(
                "Missing palette color for symbol(s): {}",
                list.join(", ")
            )));
        }
        let filled = result
            .rows
            .iter()
            .flat_map(|row| row.chars())
            .filter(|c| !is_transparent(*c))
            .count();
        if filled > MAX_PIXEL_COUNT {
            return Err(Error::new(format!(
                "Pixel maps may contain at most {MAX_PIXEL_COUNT} visible cells."
            )));
        }
    }

    if ![
        "rows",
        "palette",
        "pixel_size",
        "visible",
        "offset_x",
        "offset_y",
        "wobble",
    ]
    .iter()
    .any(|k| payload.contains_key(*k))
    {
        return Err(Error::new(
            "Provide at least one pixel map setting, or set clear to true.",
        ));
    }
    Ok(result)
}

// ---------------------------------------------------------------------------------------------------------------------
// audio visualizer
// ---------------------------------------------------------------------------------------------------------------------

/// State / frame of the audio visualizer (`GET /visualizer`, `POST /visualizer/frame`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualizerState {
    /// One level per column, 0..=1 (1..=32 columns; empty when hidden).
    pub levels: Vec<f64>,
    /// Number of rows (4..=16).
    pub rows: i64,
    /// Cell size in pixels (2..=12).
    pub pixel_size: i64,
    /// Base colour.
    pub color: String,
    /// Accent colour (middle rows).
    pub accent_color: String,
    /// Peak colour (top rows).
    pub peak_color: String,
    /// `"rainbow"` (moving colours) or `"custom"` (the three colours above).
    pub color_mode: String,
    /// `"bars"` (spectrum grid), `"rings"` (concentric circles around the cursor) or `"both"`.
    pub style: String,
    /// Whether it is drawn.
    pub visible: bool,
    /// Offset from the cursor in pixels.
    pub offset_x: i64,
    /// Offset from the cursor in pixels.
    pub offset_y: i64,
    /// Whether the grid wobbles with the cursor speed.
    pub wobble: bool,
}

impl Default for VisualizerState {
    fn default() -> Self {
        VisualizerState {
            levels: Vec::new(),
            rows: 12,
            pixel_size: 5,
            color: "#00FFAA".into(),
            accent_color: "#37BFFF".into(),
            peak_color: "#FF4BC8".into(),
            color_mode: "rainbow".into(),
            style: "bars".into(),
            visible: false,
            offset_x: 150,
            offset_y: 90,
            wobble: true,
        }
    }
}

/// Validates one visualizer frame/configuration (Python `normalize_visualizer_payload`).
pub fn normalize_visualizer_payload(
    payload: &Value,
    current: Option<&VisualizerState>,
) -> Result<VisualizerState> {
    let Some(payload) = payload.as_object() else {
        return Err(Error::new(
            "The visualizer request body must be a JSON object.",
        ));
    };
    let mut result = current.cloned().unwrap_or_default();
    if payload.get("clear") == Some(&Value::Bool(true)) {
        result.levels.clear();
        result.visible = false;
        return Ok(result);
    }

    if let Some(raw) = payload.get("levels") {
        match raw.as_array() {
            Some(items) if (1..=32).contains(&items.len()) => {
                let mut levels = Vec::with_capacity(items.len());
                for (index, value) in items.iter().enumerate() {
                    let Value::Number(n) = value else {
                        return Err(Error::new(format!(
                            "levels[{index}] must be a number between 0 and 1."
                        )));
                    };
                    let level = n.as_f64().unwrap_or(f64::NAN);
                    if !level.is_finite() || !(0.0..=1.0).contains(&level) {
                        return Err(Error::new(format!(
                            "levels[{index}] must be between 0 and 1."
                        )));
                    }
                    levels.push(level);
                }
                result.levels = levels;
            }
            Some(items)
                if items.is_empty() && payload.get("visible") == Some(&Value::Bool(false)) =>
            {
                result.levels.clear();
            }
            _ => {
                return Err(Error::new(
                    "levels must contain between 1 and 32 numeric values.",
                ))
            }
        }
    }

    if let Some(raw) = payload.get("rows") {
        let rows = parse_offset(raw, "rows")?;
        if !(4..=16).contains(&rows) {
            return Err(Error::new("rows must be between 4 and 16."));
        }
        result.rows = rows;
    }
    if let Some(raw) = payload.get("pixel_size") {
        let size = parse_offset(raw, "pixel_size")?;
        if !(2..=12).contains(&size) {
            return Err(Error::new("pixel_size must be between 2 and 12."));
        }
        result.pixel_size = size;
    }
    if let Some(raw) = payload.get("color") {
        result.color = normalize_color(raw)?;
    }
    if let Some(raw) = payload.get("accent_color") {
        result.accent_color = normalize_color(raw)?;
    }
    if let Some(raw) = payload.get("peak_color") {
        result.peak_color = normalize_color(raw)?;
    }
    if let Some(raw) = payload.get("color_mode") {
        result.color_mode = match raw.as_str() {
            Some(mode @ ("rainbow" | "custom")) => mode.to_string(),
            _ => return Err(Error::new("color_mode must be rainbow or custom.")),
        };
    } else {
        // A caller that picks its own colours (and says nothing else) gets them.
        let defaults = VisualizerState::default();
        let chosen = [
            ("color", &result.color, &defaults.color),
            ("accent_color", &result.accent_color, &defaults.accent_color),
            ("peak_color", &result.peak_color, &defaults.peak_color),
        ]
        .iter()
        .any(|(key, value, default)| payload.contains_key(*key) && value != default);
        if chosen {
            result.color_mode = "custom".into();
        }
    }
    if let Some(raw) = payload.get("style") {
        result.style = match raw.as_str() {
            Some(style @ ("bars" | "rings" | "both")) => style.to_string(),
            _ => return Err(Error::new("style must be bars, rings or both.")),
        };
    }
    if let Some(raw) = payload.get("offset_x") {
        result.offset_x = parse_offset(raw, "offset_x")?;
    }
    if let Some(raw) = payload.get("offset_y") {
        result.offset_y = parse_offset(raw, "offset_y")?;
    }
    if let Some(raw) = payload.get("wobble") {
        result.wobble = parse_bool(raw, "wobble")?;
    }
    if let Some(raw) = payload.get("visible") {
        result.visible = parse_bool(raw, "visible")?;
    } else if payload.contains_key("levels") {
        result.visible = true;
    }

    if ![
        "levels",
        "rows",
        "pixel_size",
        "color",
        "accent_color",
        "peak_color",
        "color_mode",
        "offset_x",
        "offset_y",
        "wobble",
        "style",
        "visible",
        "clear",
    ]
    .iter()
    .any(|k| payload.contains_key(*k))
    {
        return Err(Error::new("Provide levels or visualizer display settings."));
    }
    Ok(result)
}

/// A one-slot mailbox where the newest visualizer frame replaces any older unread one.
#[derive(Debug, Default)]
pub struct FrameMailbox {
    slot: std::sync::Mutex<Option<VisualizerState>>,
}

impl FrameMailbox {
    /// An empty mailbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores a frame, dropping the previous unread one (newest wins).
    pub fn put(&self, frame: VisualizerState) {
        *self.slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(frame);
    }

    /// Takes the pending frame, if any.
    pub fn take(&self) -> Option<VisualizerState> {
        self.slot.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// add-on badges orbiting the cursor (POST /addon-icons)
// ---------------------------------------------------------------------------------------------------------------------

/// Most badges that are drawn; further add-ons only count.
pub const MAX_ADDON_ICONS: usize = 20;

/// One running add-on.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AddonIcon {
    /// Add-on id.
    pub id: String,
    /// Shown for a moment when the add-on appears.
    pub name: String,
    /// `equalizer`, `monitor`, `clock`, `bell`, `chat`; anything else is drawn as the first letter of the name.
    pub kind: String,
    /// `#RRGGBB`.
    pub color: String,
}

/// The badges around the cursor.  The renderer drops them a few seconds after the last update.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IconsState {
    /// Whether they are drawn.
    pub visible: bool,
    /// The badges, in drawing order.
    pub items: Vec<AddonIcon>,
    /// Running add-ons, including those without a badge.
    pub total_count: i64,
    /// Whether the number is shown.
    pub show_count: bool,
    /// Keep the names next to the badges instead of only showing them when an add-on appears.
    pub show_names: bool,
    /// Badge radius in pixels (7..=18).
    pub icon_size: i64,
    /// Distance from the cursor in pixels (48..=160).
    pub orbit_radius: i64,
}

impl Default for IconsState {
    fn default() -> Self {
        IconsState {
            visible: false,
            items: Vec::new(),
            total_count: 0,
            show_count: true,
            show_names: false,
            icon_size: 11,
            orbit_radius: 78,
        }
    }
}

/// Validates a `POST /addon-icons` body.  Unlike the other layers it always replaces the whole state.
pub fn normalize_icons_payload(payload: &Value) -> Result<IconsState> {
    let payload = object(payload)?;
    let mut result = IconsState::default();
    let flag = |key: &str, default: bool| match payload.get(key) {
        Some(value) => parse_bool(value, key),
        None => Ok(default),
    };
    result.visible = flag("visible", true)?;
    result.show_count = flag("show_count", true)?;
    result.show_names = flag("show_names", false)?;
    let number = |key: &str, default: i64, low: i64, high: i64| match payload.get(key) {
        Some(value) => parse_offset(value, key).map(|n| n.clamp(low, high)),
        None => Ok(default),
    };
    result.icon_size = number("icon_size", result.icon_size, 7, 18)?;
    result.orbit_radius = number("orbit_radius", result.orbit_radius, 48, 160)?;
    if let Some(raw) = payload.get("items") {
        let items = raw
            .as_array()
            .ok_or_else(|| Error::new("items must be a list."))?;
        for item in items.iter().take(MAX_ADDON_ICONS) {
            let text = |key: &str| {
                item.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(48)
                    .collect::<String>()
                    .trim()
                    .to_string()
            };
            let id = text("id");
            if id.is_empty() {
                return Err(Error::new("Every item needs an id."));
            }
            let name = Some(text("name")).filter(|n| !n.is_empty());
            let color = match item.get("color") {
                Some(value) => normalize_color(value)?,
                None => "#A78BFA".into(),
            };
            result.items.push(AddonIcon {
                name: name.unwrap_or_else(|| id.clone()),
                id,
                kind: text("kind"),
                color,
            });
        }
    }
    let shown = result.items.len() as i64;
    result.total_count = number("total_count", shown, 0, 999)?.max(shown);
    result.visible &= !result.items.is_empty();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn horizontal(v: Value) -> Result<HorizontalState> {
        normalize_horizontal_payload(&v, &HorizontalState::default())
    }
    fn pixel(v: Value) -> Result<PixelMapState> {
        normalize_pixel_map_payload(&v, &PixelMapState::default())
    }
    fn viz(v: Value) -> Result<VisualizerState> {
        normalize_visualizer_payload(&v, None)
    }
    fn msg<T: std::fmt::Debug>(r: Result<T>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn default_states_serialise_like_python() {
        assert_eq!(
            serde_json::to_string(&HorizontalState::default()).unwrap(),
            r##"{"text":"","color":"#FFFFFF","visible":false,"offset_x":0,"offset_y":70}"##
        );
        assert_eq!(
            serde_json::to_string(&PixelMapState::default()).unwrap(),
            "{\"rows\":[\".####...\",\"######..\",\"##..##..\",\"########\",\".######.\",\"..####..\",\"..#..#..\",\".##..##.\"],\"palette\":{\"#\":\"#00FFAA\"},\"pixel_size\":7,\"visible\":false,\"offset_x\":76,\"offset_y\":-18,\"wobble\":true}",
        );
        assert_eq!(
            serde_json::to_string(&VisualizerState::default()).unwrap(),
            r##"{"levels":[],"rows":12,"pixel_size":5,"color":"#00FFAA","accent_color":"#37BFFF","peak_color":"#FF4BC8","color_mode":"rainbow","style":"bars","visible":false,"offset_x":150,"offset_y":90,"wobble":true}"##
        );
        let back: PixelMapState =
            serde_json::from_str(&serde_json::to_string(&PixelMapState::default()).unwrap())
                .unwrap();
        assert_eq!(back, PixelMapState::default());
    }

    #[test]
    fn update_payload() {
        let u =
            normalize_update_payload(&json!({"text": "hi", "color": "00ff00", "visible": "On"}))
                .unwrap();
        assert_eq!(
            serde_json::to_string(&u).unwrap(),
            r##"{"text":"hi","color":"#00FF00","visible":true}"##
        );
        assert_eq!(
            normalize_update_payload(&json!({"text": 5}))
                .unwrap()
                .text
                .as_deref(),
            Some("5")
        );
        assert_eq!(
            msg(normalize_update_payload(&json!({}))),
            "No valid update values were supplied."
        );
        assert_eq!(
            msg(normalize_update_payload(&json!({"other": 1}))),
            "No valid update values were supplied."
        );
        assert_eq!(
            msg(normalize_update_payload(&json!([]))),
            "The request body must be a JSON object."
        );
        assert_eq!(
            msg(normalize_update_payload(&json!(null))),
            "The request body must be a JSON object."
        );
        assert_eq!(
            msg(normalize_update_payload(&json!({"visible": 1}))),
            "Visibility must be true or false."
        );
        assert_eq!(
            msg(normalize_update_payload(&json!({"visible": "maybe"}))),
            "Visibility must be true or false."
        );
        assert!(normalize_update_payload(&json!({"text": "x".repeat(200)})).is_ok());
        assert_eq!(
            msg(normalize_update_payload(&json!({"text": "x".repeat(201)}))),
            "Ring text cannot exceed 200 characters."
        );
        assert!(normalize_update_payload(&json!({"text": "é".repeat(200)})).is_ok());
        assert!(
            normalize_update_payload(&json!({"text": ""})).is_ok(),
            "blank text is a valid update"
        );
        assert!(normalize_update_payload(&json!({"color": "nope"})).is_err());
    }

    #[test]
    fn horizontal_payload() {
        let h = horizontal(json!({"text": "Hello", "color": "#abcdef", "visible": true, "offset_x": "-5", "offset_y": 12.7})).unwrap();
        assert_eq!(
            h,
            HorizontalState {
                text: "Hello".into(),
                color: "#ABCDEF".into(),
                visible: true,
                offset_x: -5,
                offset_y: 12
            }
        );
        // partial updates keep the rest
        let h2 = normalize_horizontal_payload(&json!({"visible": false}), &h).unwrap();
        assert_eq!(
            (h2.text.as_str(), h2.visible, h2.offset_x),
            ("Hello", false, -5)
        );
        assert_eq!(
            msg(horizontal(json!({}))),
            "Provide at least one horizontal text setting."
        );
        assert_eq!(
            msg(horizontal(json!([1]))),
            "The request body must be a JSON object."
        );
        assert_eq!(
            msg(horizontal(json!({"offset_x": 1001}))),
            "offset_x must be between -1000 and 1000."
        );
        assert!(horizontal(json!({"offset_x": 1000, "offset_y": -1000})).is_ok());
        assert_eq!(
            msg(horizontal(json!({"offset_x": true}))),
            "offset_x must be a whole number between -1000 and 1000."
        );
        assert_eq!(
            msg(horizontal(json!({"offset_y": "abc"}))),
            "offset_y must be a whole number between -1000 and 1000."
        );
        assert_eq!(
            msg(horizontal(json!({"offset_y": null}))),
            "offset_y must be a whole number between -1000 and 1000."
        );
        assert_eq!(
            msg(horizontal(json!({"visible": 1}))),
            "visible must be true or false."
        );
        assert_eq!(
            msg(horizontal(json!({"text": "x".repeat(201)}))),
            "Horizontal text cannot exceed 200 characters."
        );
        // order of checks: a bad value wins over "nothing supplied"
        assert!(horizontal(json!({"color": "x"})).is_err());
    }

    #[test]
    fn pixel_map_payload() {
        let p = pixel(json!({"rows": ["AB", "BA"], "palette": {"A": "#ff0000", "B": "00ff00"}, "pixel_size": 4, "visible": "yes", "offset_x": 1, "offset_y": 2, "wobble": "off"})).unwrap();
        assert_eq!(p.rows, ["AB", "BA"]);
        assert_eq!(p.palette.get('A'), Some("#FF0000"));
        assert_eq!(p.palette.get('B'), Some("#00FF00"));
        assert_eq!((p.pixel_size, p.visible, p.wobble), (4, true, false));
        // keeps the existing palette when only rows are sent, and checks the symbols against it
        assert!(pixel(json!({"rows": ["##", "#."]})).is_ok());
        assert_eq!(
            msg(pixel(json!({"rows": ["#Z", "yQ"]}))),
            "Missing palette color for symbol(s): Q, Z, y"
        );
        // clear
        let c = pixel(json!({"clear": true, "visible": true})).unwrap();
        assert!(c.rows.is_empty() && !c.visible);
        assert_eq!(c.palette, PixelMapState::default().palette);
        // clear:false does not clear and counts as no setting
        assert_eq!(
            msg(pixel(json!({"clear": false}))),
            "Provide at least one pixel map setting, or set clear to true."
        );
        assert_eq!(
            msg(pixel(json!({}))),
            "Provide at least one pixel map setting, or set clear to true."
        );
        assert_eq!(
            msg(pixel(json!(5))),
            "The request body must be a JSON object."
        );
    }

    #[test]
    fn pixel_map_limits() {
        assert_eq!(
            msg(pixel(json!({"rows": "no"}))),
            "rows must be an array of strings."
        );
        assert_eq!(
            msg(pixel(json!({"rows": [1]}))),
            "rows must be an array of strings."
        );
        assert_eq!(
            msg(pixel(json!({"rows": vec!["#"; 33]}))),
            "Pixel maps can have at most 32 rows."
        );
        assert!(pixel(json!({"rows": vec!["#"; 32]})).is_ok());
        assert_eq!(
            msg(pixel(json!({"rows": [""]}))),
            "Pixel map rows must be between 1 and 32 characters wide."
        );
        assert_eq!(
            msg(pixel(json!({"rows": ["#".repeat(33)]}))),
            "Pixel map rows must be between 1 and 32 characters wide."
        );
        assert!(pixel(json!({"rows": ["#".repeat(32)]})).is_ok());
        assert_eq!(
            msg(pixel(json!({"rows": ["##", "#"]}))),
            "Every pixel map row must have exactly the same width."
        );
        assert_eq!(
            msg(pixel(
                json!({"rows": ["#\u{200b}"], "palette": {"#": "#fff000"}})
            )),
            "Pixel map rows may only contain printable characters."
        );
        assert!(pixel(json!({"rows": []})).is_ok());
        // 512 filled cells fit, 513 do not (rows are at most 32x32 = 1024)
        let full: Vec<String> = (0..16).map(|_| "#".repeat(32)).collect();
        assert!(pixel(json!({"rows": full})).is_ok());
        let too_many: Vec<String> = (0..17).map(|_| "#".repeat(32)).collect();
        assert_eq!(
            msg(pixel(json!({"rows": too_many}))),
            "Pixel maps may contain at most 512 visible cells."
        );
        let dots: Vec<String> = (0..32).map(|_| ".".repeat(32)).collect();
        assert!(
            pixel(json!({"rows": dots})).is_ok(),
            "transparent cells do not count"
        );
        assert_eq!(
            msg(pixel(json!({"pixel_size": 1}))),
            "pixel_size must be between 2 and 32."
        );
        assert_eq!(
            msg(pixel(json!({"pixel_size": 33}))),
            "pixel_size must be between 2 and 32."
        );
        assert_eq!(
            msg(pixel(json!({"pixel_size": 5000}))),
            "pixel_size must be between -1000 and 1000."
        );
        for bad_key in [json!("ab"), json!(""), json!(".")] {
            let key = bad_key.as_str().unwrap().to_string();
            let mut palette = serde_json::Map::new();
            palette.insert(key, json!("#fff000"));
            assert_eq!(
                msg(pixel(json!({"palette": palette}))),
                "Palette keys must be single printable characters other than dot or space."
            );
        }
        assert!(pixel(json!({"palette": {" ": "#fff000"}})).is_err());
        assert_eq!(
            msg(pixel(json!({"palette": []}))),
            "palette must be an object mapping one-character symbols to colors."
        );
        assert!(
            pixel(json!({"rows": ["é日"], "palette": {"é": "#fff000", "日": "#000fff"}})).is_ok()
        );
        // replacing the palette while the old rows still use its symbols is refused
        assert!(pixel(json!({"palette": {"é": "#fff000"}})).is_err());
        assert!(pixel(json!({"palette": {"#": "red"}})).is_err());
    }

    #[test]
    fn pixel_map_unicode_rows() {
        let p =
            pixel(json!({"rows": ["日本", "本日"], "palette": {"日": "#ff0000", "本": "#00ff00"}}))
                .unwrap();
        assert_eq!(p.rows.len(), 2);
        assert_eq!(
            msg(pixel(json!({"rows": ["日本", "本"]}))),
            "Every pixel map row must have exactly the same width."
        );
    }

    #[test]
    fn visualizer_payload() {
        let v = viz(json!({"levels": [0, 0.5, 1, 0.25]})).unwrap();
        assert_eq!(v.levels, [0.0, 0.5, 1.0, 0.25]);
        assert!(v.visible, "levels imply visible");
        let v = viz(json!({"levels": [0.5], "visible": false})).unwrap();
        assert!(!v.visible);
        let v = viz(json!({"levels": [], "visible": false})).unwrap();
        assert!(v.levels.is_empty() && !v.visible);
        assert_eq!(
            msg(viz(json!({"levels": []}))),
            "levels must contain between 1 and 32 numeric values."
        );
        assert_eq!(
            msg(viz(json!({"levels": [], "visible": true}))),
            "levels must contain between 1 and 32 numeric values."
        );
        assert_eq!(
            msg(viz(json!({"levels": vec![0.1; 33]}))),
            "levels must contain between 1 and 32 numeric values."
        );
        assert!(viz(json!({"levels": vec![0.1; 32]})).is_ok());
        assert_eq!(
            msg(viz(json!({"levels": "x"}))),
            "levels must contain between 1 and 32 numeric values."
        );
        assert_eq!(
            msg(viz(json!({"levels": [0.1, true]}))),
            "levels[1] must be a number between 0 and 1."
        );
        assert_eq!(
            msg(viz(json!({"levels": [0.1, "0.2"]}))),
            "levels[1] must be a number between 0 and 1."
        );
        assert_eq!(
            msg(viz(json!({"levels": [1.0001]}))),
            "levels[0] must be between 0 and 1."
        );
        assert_eq!(
            msg(viz(json!({"levels": [-0.0001]}))),
            "levels[0] must be between 0 and 1."
        );
        assert!(viz(json!({"levels": [-0.0]})).is_ok());
        assert_eq!(
            msg(viz(json!({"rows": 3}))),
            "rows must be between 4 and 16."
        );
        assert_eq!(
            msg(viz(json!({"rows": 17}))),
            "rows must be between 4 and 16."
        );
        assert_eq!(viz(json!({"rows": "16"})).unwrap().rows, 16);
        assert_eq!(
            msg(viz(json!({"pixel_size": 13}))),
            "pixel_size must be between 2 and 12."
        );
        assert_eq!(
            msg(viz(json!({"pixel_size": 1}))),
            "pixel_size must be between 2 and 12."
        );
        let v = viz(json!({"color": "112233", "accent_color": "#445566", "peak_color": "#778899", "offset_x": -3, "offset_y": 4, "wobble": false})).unwrap();
        assert_eq!(
            (
                v.color.as_str(),
                v.accent_color.as_str(),
                v.peak_color.as_str()
            ),
            ("#112233", "#445566", "#778899")
        );
        assert_eq!(
            (v.offset_x, v.offset_y, v.wobble, v.visible),
            (-3, 4, false, false)
        );
        assert_eq!(
            msg(viz(json!({}))),
            "Provide levels or visualizer display settings."
        );
        assert_eq!(
            msg(viz(json!([]))),
            "The visualizer request body must be a JSON object."
        );
        let cleared = normalize_visualizer_payload(
            &json!({"clear": true}),
            Some(&VisualizerState {
                levels: vec![0.5],
                visible: true,
                ..Default::default()
            }),
        )
        .unwrap();
        assert!(cleared.levels.is_empty() && !cleared.visible);
        // an update on top of the previous state keeps what is not sent
        let base = viz(json!({"levels": [0.5, 0.5], "color": "#010203"})).unwrap();
        let next =
            normalize_visualizer_payload(&json!({"levels": [0.1, 0.2, 0.3]}), Some(&base)).unwrap();
        assert_eq!(next.color, "#010203");
        assert_eq!(next.levels.len(), 3);
    }

    #[test]
    fn mailbox_newest_wins() {
        let mailbox = FrameMailbox::new();
        assert!(mailbox.take().is_none());
        for i in 1..=5 {
            mailbox.put(VisualizerState {
                levels: vec![f64::from(i) / 10.0],
                ..Default::default()
            });
        }
        assert_eq!(mailbox.take().unwrap().levels, [0.5]);
        assert!(mailbox.take().is_none());
    }

    #[test]
    fn offsets_never_panic_on_odd_values() {
        for odd in [
            json!(1e300),
            json!(-1e300),
            json!("9".repeat(400)),
            json!("١٢"),
            json!({}),
            json!([]),
            json!("  7  "),
        ] {
            let _ = parse_offset(&odd, "x");
        }
        assert_eq!(parse_offset(&json!("  7  "), "x").unwrap(), 7);
    }
}

#[cfg(test)]
mod icon_and_style_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn addon_badges_are_cleaned_up() {
        let state = normalize_icons_payload(&json!({
            "icon_size": 999,
            "orbit_radius": 1,
            "total_count": 1,
            "items": [{"id": " a ", "name": "one\ntwo"}, {"id": "b"}],
        }))
        .unwrap();
        assert_eq!(
            (state.icon_size, state.orbit_radius, state.total_count),
            (18, 48, 2)
        );
        assert_eq!(state.items[0].id, "a");
        assert_eq!(state.items[0].name, "onetwo");
        assert_eq!(state.items[1].name, "b");
        assert!(state.visible);
        assert!(
            !normalize_icons_payload(&json!({"items": []}))
                .unwrap()
                .visible
        );
        assert!(normalize_icons_payload(&json!({"items": [{}]})).is_err());
        assert!(normalize_icons_payload(&json!({"items": 3})).is_err());
        let many: Vec<_> = (0..40).map(|i| json!({"id": i.to_string()})).collect();
        let state = normalize_icons_payload(&json!({"items": many})).unwrap();
        assert_eq!(state.items.len(), MAX_ADDON_ICONS);
    }

    #[test]
    fn the_visualizer_style_is_checked_and_kept() {
        let rings = normalize_visualizer_payload(&json!({"style": "rings"}), None).unwrap();
        assert_eq!(rings.style, "rings");
        let same = normalize_visualizer_payload(&json!({"visible": true}), Some(&rings)).unwrap();
        assert_eq!(same.style, "rings");
        assert!(normalize_visualizer_payload(&json!({"style": "cubes"}), None).is_err());
    }
}
