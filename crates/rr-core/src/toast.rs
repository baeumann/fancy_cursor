//! Validation of platform toast requests (`POST /v1/toast`).
//!
//! A toast is the notification card in the top-right corner.  Optional `duration` (1-60 s, default 12) and
//! `color` (`#RRGGBB` accent).

use crate::pyval;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum title length (characters).
pub const MAX_TITLE: usize = 80;
/// Maximum label length (characters).
pub const MAX_LABEL: usize = 24;
/// Default display time in seconds.
pub const DEFAULT_DURATION: f64 = 12.0;
/// Shortest display time in seconds.
pub const MIN_DURATION: f64 = 1.0;
/// Longest display time in seconds.
pub const MAX_DURATION: f64 = 60.0;
/// Default accent colour.
pub const DEFAULT_COLOR: &str = "#00FFAA";

/// A validated toast.  Serialises in the Python key order (`title, label, time, sound, duration, color`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Toast {
    /// Headline.
    pub title: String,
    /// Upper-case caption above the title.
    pub label: String,
    /// `HH:MM`.
    pub time: String,
    /// Preset id or `none`.
    pub sound: String,
    /// Display time in seconds, rounded to two decimals.
    pub duration: f64,
    /// Accent colour, `#RRGGBB` upper case.
    pub color: String,
}

impl Toast {
    /// The `202` body of `POST /v1/toast`: `{"queued": true, ...toast}`.
    pub fn queued_json(&self) -> serde_json::Value {
        let mut body = serde_json::Map::new();
        body.insert("queued".into(), serde_json::Value::Bool(true));
        if let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(self) {
            body.extend(fields);
        }
        serde_json::Value::Object(body)
    }
}

fn is_clock(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && b[..2].iter().chain(&b[3..]).all(u8::is_ascii_digit)
        && (b[0] < b'2' || (b[0] == b'2' && b[1] <= b'3'))
        && b[3] <= b'5'
}

/// `HH:MM` of the current UTC time.  `std` has no local time zone; the base app should pass its own local
/// clock to [`normalize_toast`] where it can.
pub fn utc_clock() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:02}:{:02}", (secs / 3600) % 24, (secs / 60) % 60)
}

/// Validates a toast request.  `sounds` are the allowed preset ids (`none` is always allowed);
/// `now_hhmm` is the local `HH:MM` used when the request has no `time` (falls back to UTC).
pub fn normalize_toast<S: AsRef<str>>(
    payload: &Value,
    sounds: &[S],
    now_hhmm: Option<&str>,
) -> Result<Toast> {
    let Some(map) = payload.as_object() else {
        return Err(Error::new("The request body must be a JSON object."));
    };
    let text = |key: &str, default: &str| {
        map.get(key)
            .map_or_else(|| default.to_string(), pyval::to_str)
    };

    let title = text("title", "").trim().to_string();
    if title.is_empty() {
        return Err(Error::new("title is required."));
    }
    if title.chars().count() > MAX_TITLE {
        return Err(Error::new(format!(
            "title must be {MAX_TITLE} characters or fewer."
        )));
    }
    let label = pyval::truncate_chars(
        &text("label", "NOTIFICATION").trim().to_uppercase(),
        MAX_LABEL,
    );
    let label = if label.is_empty() {
        "NOTIFICATION".to_string()
    } else {
        label
    };

    let mut clock = text("time", "").trim().to_string();
    if clock.is_empty() {
        clock = now_hhmm.map_or_else(utc_clock, str::to_string);
    } else if !is_clock(&clock) {
        return Err(Error::new("time must look like 14:30."));
    }

    let sound = text("sound", "soothing").trim().to_lowercase();
    let mut allowed: Vec<&str> = sounds.iter().map(AsRef::as_ref).collect();
    allowed.push("none");
    if !allowed.contains(&sound.as_str()) {
        allowed.sort_unstable();
        allowed.dedup();
        return Err(Error::new(format!(
            "sound must be one of: {}.",
            allowed.join(", ")
        )));
    }

    let raw_duration = map.get("duration");
    let duration_value = match raw_duration {
        None | Some(Value::Null) => Value::from(DEFAULT_DURATION),
        Some(Value::String(s)) if s.is_empty() => Value::from(DEFAULT_DURATION),
        Some(v) => v.clone(),
    };
    let duration = pyval::to_float(&duration_value)
        .map_err(|_| Error::new("duration must be a number of seconds."))?;
    if matches!(raw_duration, Some(Value::Bool(_)))
        || !(MIN_DURATION..=MAX_DURATION).contains(&duration)
    {
        return Err(Error::new(format!(
            "duration must be between {} and {} seconds.",
            pyval::fmt_g(MIN_DURATION),
            pyval::fmt_g(MAX_DURATION)
        )));
    }

    let color = match map.get("color") {
        Some(v) if pyval::truthy(v) => pyval::to_str(v),
        _ => DEFAULT_COLOR.to_string(),
    };
    let color = color.trim();
    let digits = color.strip_prefix('#').unwrap_or("");
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::new("color must look like #00FFAA."));
    }
    Ok(Toast {
        title,
        label,
        time: clock,
        sound,
        duration: pyval::round_to(duration, 2),
        color: color.to_ascii_uppercase(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SOUNDS: [&str; 2] = ["soothing", "chime"];

    fn toast(v: Value) -> Result<Toast> {
        normalize_toast(&v, &SOUNDS, None)
    }

    #[test]
    fn defaults_are_filled_in() {
        let t = normalize_toast(&json!({"title": "  Stretch  "}), &SOUNDS, Some("09:05")).unwrap();
        assert_eq!(
            t,
            Toast {
                title: "Stretch".into(),
                label: "NOTIFICATION".into(),
                time: "09:05".into(),
                sound: "soothing".into(),
                duration: 12.0,
                color: "#00FFAA".into()
            }
        );
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r##"{"title":"Stretch","label":"NOTIFICATION","time":"09:05","sound":"soothing","duration":12.0,"color":"#00FFAA"}"##
        );
        let utc = toast(json!({"title": "x"})).unwrap().time;
        assert!(is_clock(&utc), "{utc}");
    }

    #[test]
    fn duration_and_colour_are_validated_and_normalised() {
        let t = toast(json!({"title": "x", "duration": "5.5", "color": "#ff8800"})).unwrap();
        assert_eq!((t.duration, t.color.as_str()), (5.5, "#FF8800"));
        for edge in [1, 60] {
            assert_eq!(
                toast(json!({"title": "x", "duration": edge}))
                    .unwrap()
                    .duration,
                f64::from(edge)
            );
        }
        assert_eq!(
            toast(json!({"title": "x", "duration": 2.456}))
                .unwrap()
                .duration,
            2.46
        );
        assert_eq!(
            toast(json!({"title": "x", "duration": null}))
                .unwrap()
                .duration,
            12.0
        );
        assert_eq!(
            toast(json!({"title": "x", "duration": ""}))
                .unwrap()
                .duration,
            12.0
        );
        for payload in [
            json!({"duration": 0.5}),
            json!({"duration": 61}),
            json!({"duration": "soon"}),
            json!({"duration": true}),
            json!({"duration": [1]}),
            json!({"duration": "nan"}),
            json!({"color": "red"}),
            json!({"color": "#fff"}),
            json!({"color": "#GGGGGG"}),
            json!({"color": "00FFAA"}),
            json!({"color": 5}),
        ] {
            let mut body = json!({"title": "x"});
            body.as_object_mut()
                .unwrap()
                .extend(payload.as_object().unwrap().clone());
            assert!(toast(body.clone()).is_err(), "{body}");
        }
        assert_eq!(
            toast(json!({"title": "x", "duration": 61}))
                .unwrap_err()
                .to_string(),
            "duration must be between 1 and 60 seconds."
        );
        assert_eq!(
            toast(json!({"title": "x", "duration": "soon"}))
                .unwrap_err()
                .to_string(),
            "duration must be a number of seconds."
        );
        // falsy colours fall back to the default, like Python's `or`
        assert_eq!(
            toast(json!({"title": "x", "color": ""})).unwrap().color,
            "#00FFAA"
        );
        assert_eq!(
            toast(json!({"title": "x", "color": null})).unwrap().color,
            "#00FFAA"
        );
        assert_eq!(
            toast(json!({"title": "x", "color": 0})).unwrap().color,
            "#00FFAA"
        );
    }

    #[test]
    fn label_is_upper_cased_and_trimmed_and_sound_none_is_allowed() {
        let t = toast(json!({"title": "x", "label": format!("reminder {}", "y".repeat(40)), "time": "23:59", "sound": "NONE"})).unwrap();
        assert!(t.label.starts_with("REMINDER Y"));
        assert_eq!(
            (t.label.chars().count(), t.time.as_str(), t.sound.as_str()),
            (24, "23:59", "none")
        );
        assert_eq!(
            toast(json!({"title": "x", "label": "   "})).unwrap().label,
            "NOTIFICATION"
        );
    }

    #[test]
    fn bad_requests_are_refused() {
        let cases = [
            json!("text"),
            json!([]),
            json!({}),
            json!({"title": " "}),
            json!({"title": "x".repeat(81)}),
            json!({"title": "a", "time": "25:00"}),
            json!({"title": "a", "time": "9:5"}),
            json!({"title": "a", "time": "12:60"}),
            json!({"title": "a", "time": "12:3a"}),
            json!({"title": "a", "sound": "siren"}),
        ];
        for payload in cases {
            assert!(toast(payload.clone()).is_err(), "{payload}");
        }
        assert_eq!(
            toast(json!({"title": "a", "sound": "siren"}))
                .unwrap_err()
                .to_string(),
            "sound must be one of: chime, none, soothing."
        );
        assert_eq!(
            toast(json!({"title": "a", "time": "24:00"}))
                .unwrap_err()
                .to_string(),
            "time must look like 14:30."
        );
        assert!(toast(json!({"title": "x".repeat(80)})).is_ok());
        assert_eq!(toast(json!({"title": 42})).unwrap().title, "42");
        assert_eq!(
            toast(json!({"title": "日本語🎉"})).unwrap().title,
            "日本語🎉"
        );
    }

    #[test]
    fn clock_validation() {
        for ok in ["00:00", "09:05", "19:59", "23:59"] {
            assert!(is_clock(ok), "{ok}");
        }
        for bad in [
            "24:00",
            "9:05",
            "12:60",
            "1200",
            "12:5",
            "ab:cd",
            "２３:５９",
            "",
        ] {
            assert!(!is_clock(bad), "{bad}");
        }
    }
}
