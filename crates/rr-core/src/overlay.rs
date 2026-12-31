//! Overlay-wide requests: the combined timed alert (`POST /overlay`) and the UI scale
//! (`POST /scale`, `ui_settings.json`).

use crate::consts::*;
use crate::pyval;
use crate::sound::{normalize_sound_payload, Sound};
use crate::util::write_atomic;
use crate::visual::*;
use crate::{Error, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------------------------------------------------
// combined alert
// ---------------------------------------------------------------------------------------------------------------------

/// A validated `POST /overlay` body: every layer change plus the optional sound and lifetime.
/// The caller applies the layer states, bumps the generation, plays the sound and (if `duration > 0`)
/// arms a timer that sends the clear for that generation (see [`crate::Shared::queue_overlay_alert`]).
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayAlertSpec {
    /// Seconds until the layers clear again; `0` keeps them until replaced.
    pub duration: f64,
    /// Ring change (defaults to `{"visible": true}`).
    pub ring: RingUpdate,
    /// New horizontal-text state.
    pub horizontal: HorizontalState,
    /// New pixel-map state.
    pub pixel_map: PixelMapState,
    /// Sound to play together with the alert.
    pub sound: Option<Sound>,
}

/// Validates a `POST /overlay` body against the current layer states (the validation half of the Python
/// `queue_overlay_alert`).  `sound_available` mirrors the Python "Windows only" check for sounds.
pub fn normalize_overlay_alert(
    payload: &Value,
    horizontal: &HorizontalState,
    pixel_map: &PixelMapState,
    sound_available: bool,
) -> Result<OverlayAlertSpec> {
    let Some(map) = payload.as_object() else {
        return Err(Error::new("The request body must be a JSON object."));
    };
    let default_ring = json!({"visible": true});
    let default_horizontal = json!({"visible": true});
    let default_pixel = json!({"clear": true});
    let ring_payload = map.get("ring").unwrap_or(&default_ring);
    let horizontal_payload = map.get("horizontal").unwrap_or(&default_horizontal);
    let pixel_payload = map.get("pixel_map").unwrap_or(&default_pixel);
    let sound_payload = map.get("sound").filter(|v| !v.is_null());

    let duration = match map.get("duration") {
        None => 6.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(_) => {
            return Err(Error::new(
                "duration must be a number between 0 and 120 seconds.",
            ))
        }
    };
    if !duration.is_finite() || !(0.0..=120.0).contains(&duration) {
        return Err(Error::new("duration must be between 0 and 120 seconds."));
    }

    let ring = normalize_update_payload(ring_payload)?;
    let sound = match sound_payload {
        Some(raw) => {
            if !sound_available {
                return Err(Error::new(
                    "Sound playback is available only in the Windows application.",
                ));
            }
            Some(normalize_sound_payload(raw)?)
        }
        None => None,
    };
    let horizontal = normalize_horizontal_payload(horizontal_payload, horizontal)?;
    let pixel_map = normalize_pixel_map_payload(pixel_payload, pixel_map)?;
    Ok(OverlayAlertSpec {
        duration,
        ring,
        horizontal,
        pixel_map,
        sound,
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// UI scale
// ---------------------------------------------------------------------------------------------------------------------

/// A validated `POST /scale` body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OverlayScale {
    /// `{"automatic": true}`: forget the saved value and detect the scale again.
    Automatic,
    /// A manual scale, rounded to two decimals.
    Manual(f64),
}

impl OverlayScale {
    /// The Python dict form: `{"automatic": true}` or `{"scale": s, "automatic": false}`.
    pub fn to_json(self) -> Value {
        match self {
            OverlayScale::Automatic => json!({"automatic": true}),
            OverlayScale::Manual(scale) => json!({"scale": scale, "automatic": false}),
        }
    }
}

/// Validates the browser's overlay-scale request (Python `normalize_overlay_scale_payload`).
pub fn normalize_overlay_scale_payload(payload: &Value) -> Result<OverlayScale> {
    let Some(map) = payload.as_object() else {
        return Err(Error::new(
            "The overlay-scale request must be a JSON object.",
        ));
    };
    if map.get("automatic") == Some(&Value::Bool(true)) {
        return Ok(OverlayScale::Automatic);
    }
    let scale = map
        .get("scale")
        .and_then(|v| pyval::to_float(v).ok())
        .ok_or_else(|| Error::new("Provide a numeric scale between 0.75 and 2.00."))?;
    if !scale.is_finite() || !(MIN_UI_SCALE..=MAX_UI_SCALE).contains(&scale) {
        return Err(Error::new(format!(
            "Overlay scale must be between {MIN_UI_SCALE:.2} and {MAX_UI_SCALE:.2}."
        )));
    }
    Ok(OverlayScale::Manual(pyval::round_to(scale, 2)))
}

/// Body of `GET /scale`.
pub fn scale_info(ui_scale: f64, ui_scale_source: &str) -> Value {
    json!({
        "ui_scale": ui_scale,
        "ui_scale_source": ui_scale_source,
        "minimum": MIN_UI_SCALE,
        "maximum": MAX_UI_SCALE,
        "step": 0.05,
    })
}

fn settings_path(dir: &Path) -> PathBuf {
    dir.join(UI_SETTINGS_FILE)
}

/// The scale saved in `<dir>/ui_settings.json`, if present and inside the allowed range.
pub fn load_saved_overlay_scale(dir: &Path) -> Option<f64> {
    let text = std::fs::read_to_string(settings_path(dir)).ok()?;
    let data: Value = serde_json::from_str(&text).ok()?;
    let value = pyval::to_float(data.as_object()?.get("ui_scale")?).ok()?;
    if (MIN_UI_SCALE..=MAX_UI_SCALE).contains(&value) {
        Some(pyval::round_to(value, 3))
    } else {
        None
    }
}

/// Saves a manual scale (`Some`) or removes the override so that automatic detection applies (`None`).
pub fn save_overlay_scale(dir: &Path, value: Option<f64>) -> Result<()> {
    let path = settings_path(dir);
    let Some(scale) = value else {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::new(format!(
                "Could not reset overlay size settings: {e}"
            ))),
        };
    };
    if !(MIN_UI_SCALE..=MAX_UI_SCALE).contains(&scale) {
        return Err(Error::new(format!(
            "Overlay scale must be between {MIN_UI_SCALE:.2} and {MAX_UI_SCALE:.2}."
        )));
    }
    let body = serde_json::to_string_pretty(&json!({"ui_scale": pyval::round_to(scale, 3)}))?;
    write_atomic(&path, &body)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(v: Value) -> Result<OverlayAlertSpec> {
        normalize_overlay_alert(
            &v,
            &HorizontalState::default(),
            &PixelMapState::default(),
            true,
        )
    }

    #[test]
    fn empty_alert_uses_the_python_defaults() {
        let spec = alert(json!({})).unwrap();
        assert_eq!(spec.duration, 6.0);
        assert_eq!(
            spec.ring,
            RingUpdate {
                visible: Some(true),
                ..Default::default()
            }
        );
        assert!(spec.horizontal.visible);
        assert!(spec.pixel_map.rows.is_empty() && !spec.pixel_map.visible);
        assert!(spec.sound.is_none());
    }

    #[test]
    fn full_alert() {
        let spec = alert(json!({
            "duration": 0,
            "ring": {"text": "RAID ", "color": "#ff00aa", "visible": true},
            "horizontal": {"text": "Raid incoming", "visible": true, "offset_y": 90},
            "pixel_map": {"rows": ["#"], "visible": true},
            "sound": {"preset": "alert"},
        }))
        .unwrap();
        assert_eq!(spec.duration, 0.0);
        assert_eq!(spec.ring.color.as_deref(), Some("#FF00AA"));
        assert_eq!(spec.horizontal.text, "Raid incoming");
        assert_eq!(spec.horizontal.offset_y, 90);
        assert_eq!(spec.pixel_map.rows, ["#"]);
        assert_eq!(spec.sound.unwrap().preset.as_deref(), Some("alert"));
    }

    #[test]
    fn alert_validation() {
        assert_eq!(
            alert(json!([])).unwrap_err().to_string(),
            "The request body must be a JSON object."
        );
        assert_eq!(
            alert(json!({"duration": true})).unwrap_err().to_string(),
            "duration must be a number between 0 and 120 seconds."
        );
        assert_eq!(
            alert(json!({"duration": "5"})).unwrap_err().to_string(),
            "duration must be a number between 0 and 120 seconds."
        );
        assert_eq!(
            alert(json!({"duration": -1})).unwrap_err().to_string(),
            "duration must be between 0 and 120 seconds."
        );
        assert_eq!(
            alert(json!({"duration": 120.5})).unwrap_err().to_string(),
            "duration must be between 0 and 120 seconds."
        );
        assert!(alert(json!({"duration": 120})).is_ok());
        assert_eq!(
            alert(json!({"ring": "x"})).unwrap_err().to_string(),
            "The request body must be a JSON object."
        );
        assert_eq!(
            alert(json!({"ring": {}})).unwrap_err().to_string(),
            "No valid update values were supplied."
        );
        assert!(alert(json!({"horizontal": {"color": "bad"}})).is_err());
        assert!(alert(json!({"pixel_map": {"rows": ["Z"]}})).is_err());
        assert!(alert(json!({"sound": {"preset": "nope"}})).is_err());
        assert!(
            alert(json!({"sound": null})).is_ok(),
            "null sound means no sound"
        );
        let no_sound = normalize_overlay_alert(
            &json!({"sound": {"preset": "chime"}}),
            &HorizontalState::default(),
            &PixelMapState::default(),
            false,
        );
        assert_eq!(
            no_sound.unwrap_err().to_string(),
            "Sound playback is available only in the Windows application."
        );
    }

    #[test]
    fn scale_payload() {
        assert_eq!(
            normalize_overlay_scale_payload(&json!({"automatic": true})).unwrap(),
            OverlayScale::Automatic
        );
        assert_eq!(
            normalize_overlay_scale_payload(&json!({"scale": 1.234})).unwrap(),
            OverlayScale::Manual(1.23)
        );
        assert_eq!(
            normalize_overlay_scale_payload(&json!({"scale": "1.5"})).unwrap(),
            OverlayScale::Manual(1.5)
        );
        assert_eq!(
            normalize_overlay_scale_payload(&json!({"scale": 0.75, "automatic": false})).unwrap(),
            OverlayScale::Manual(0.75)
        );
        assert_eq!(
            normalize_overlay_scale_payload(&json!({"scale": 2})).unwrap(),
            OverlayScale::Manual(2.0)
        );
        let range = "Overlay scale must be between 0.75 and 2.00.";
        for bad in [
            json!(0.74),
            json!(2.01),
            json!("inf"),
            json!("nan"),
            json!(-1),
        ] {
            assert_eq!(
                normalize_overlay_scale_payload(&json!({"scale": bad}))
                    .unwrap_err()
                    .to_string(),
                range
            );
        }
        let numeric = "Provide a numeric scale between 0.75 and 2.00.";
        for body in [
            json!({}),
            json!({"scale": null}),
            json!({"scale": "x"}),
            json!({"scale": []}),
            json!({"automatic": false}),
        ] {
            assert_eq!(
                normalize_overlay_scale_payload(&body)
                    .unwrap_err()
                    .to_string(),
                numeric
            );
        }
        assert_eq!(
            normalize_overlay_scale_payload(&json!("x"))
                .unwrap_err()
                .to_string(),
            "The overlay-scale request must be a JSON object."
        );
        assert_eq!(
            OverlayScale::Manual(1.5).to_json(),
            json!({"scale": 1.5, "automatic": false})
        );
        assert_eq!(
            OverlayScale::Automatic.to_json(),
            json!({"automatic": true})
        );
    }

    #[test]
    fn scale_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("rr-core-scale-{}", crate::util::uuid4_hex()));
        assert_eq!(load_saved_overlay_scale(&dir), None);
        save_overlay_scale(&dir, Some(1.23456)).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("ui_settings.json")).unwrap(),
            "{\n  \"ui_scale\": 1.235\n}"
        );
        assert_eq!(load_saved_overlay_scale(&dir), Some(1.235));
        assert!(save_overlay_scale(&dir, Some(3.0)).is_err());
        assert!(save_overlay_scale(&dir, Some(f64::NAN)).is_err());
        save_overlay_scale(&dir, None).unwrap();
        assert_eq!(load_saved_overlay_scale(&dir), None);
        save_overlay_scale(&dir, None).unwrap();
        // out-of-range and garbage files are ignored
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ui_settings.json"), r#"{"ui_scale": 9}"#).unwrap();
        assert_eq!(load_saved_overlay_scale(&dir), None);
        std::fs::write(dir.join("ui_settings.json"), "not json").unwrap();
        assert_eq!(load_saved_overlay_scale(&dir), None);
        std::fs::write(dir.join("ui_settings.json"), r#"{"ui_scale": "1.5"}"#).unwrap();
        assert_eq!(load_saved_overlay_scale(&dir), Some(1.5));
        std::fs::write(dir.join("ui_settings.json"), "[1]").unwrap();
        assert_eq!(load_saved_overlay_scale(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scale_info_shape() {
        let info = scale_info(1.0, "automatic");
        let keys: Vec<&String> = info.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["ui_scale", "ui_scale_source", "minimum", "maximum", "step"]
        );
    }
}
