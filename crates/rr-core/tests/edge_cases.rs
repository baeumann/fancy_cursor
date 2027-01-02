//! Property-style edge tests: odd JSON thrown at every normaliser must never panic, and whatever is
//! accepted must respect the documented limits.

use rr_core::chat::normalize_chat_message;
use rr_core::color::normalize_color;
use rr_core::events::EventManager;
use rr_core::manifest::{apply_settings, redact, Manifest};
use rr_core::overlay::{normalize_overlay_alert, normalize_overlay_scale_payload};
use rr_core::profiles::ProfileStore;
use rr_core::sound::normalize_sound_payload;
use rr_core::toast::normalize_toast;
use rr_core::visual::*;
use serde_json::{json, Map, Value};

/// Tiny deterministic xorshift so failures are reproducible without extra dependencies.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const STRINGS: &[&str] = &[
    "",
    " ",
    "0",
    "1",
    "-1",
    "true",
    "false",
    "yes",
    "off",
    "null",
    "nan",
    "inf",
    "-inf",
    "1e999",
    "1_000",
    "#fff",
    "#00FFAA",
    "00ffaa",
    "日本語",
    "🎉🎉",
    "é",
    "\u{0}",
    "\u{200b}",
    "\n",
    "  padded  ",
    "C5 E5 G5",
    "1343",
    "........",
    "x",
    ".",
    "[]",
    "{}",
    "[1,2]",
    "{\"a\":1}",
    "../../etc/passwd",
    "%00",
    "<script>",
    "ab",
    "\u{fe0f}",
];

fn long_string(rng: &mut Rng) -> String {
    let unit = ["a", "é", "日", "🎉", "#", "."][rng.below(6)];
    unit.repeat([0, 1, 31, 32, 33, 80, 81, 199, 200, 201, 499, 500, 501, 2049][rng.below(14)])
}

fn random_value(rng: &mut Rng, depth: u32) -> Value {
    match rng.below(if depth > 2 { 7 } else { 9 }) {
        0 => Value::Null,
        1 => Value::Bool(rng.below(2) == 0),
        2 => json!(rng.next() as i64 % 5000 - 2500),
        3 => json!((rng.next() % 10_000) as f64 / 1000.0 - 2.0),
        4 | 5 => Value::String(STRINGS[rng.below(STRINGS.len())].to_string()),
        6 => Value::String(long_string(rng)),
        7 => Value::Array(
            (0..rng.below(5))
                .map(|_| random_value(rng, depth + 1))
                .collect(),
        ),
        _ => {
            let mut m = Map::new();
            for _ in 0..rng.below(4) {
                m.insert(
                    STRINGS[rng.below(STRINGS.len())].to_string(),
                    random_value(rng, depth + 1),
                );
            }
            Value::Object(m)
        }
    }
}

fn random_object(rng: &mut Rng, keys: &[&str]) -> Value {
    let mut m = Map::new();
    for key in keys {
        if rng.below(3) != 0 {
            m.insert((*key).to_string(), random_value(rng, 0));
        }
    }
    Value::Object(m)
}

const ROUNDS: usize = 4000;

#[test]
fn non_object_bodies_are_always_refused() {
    let bodies = [
        json!(null),
        json!(true),
        json!(5),
        json!(1.5),
        json!("text"),
        json!([]),
        json!([{"a": 1}]),
    ];
    let h = HorizontalState::default();
    let p = PixelMapState::default();
    for body in &bodies {
        assert!(normalize_update_payload(body).is_err());
        assert!(normalize_horizontal_payload(body, &h).is_err());
        assert!(normalize_pixel_map_payload(body, &p).is_err());
        assert!(normalize_visualizer_payload(body, None).is_err());
        assert!(normalize_sound_payload(body).is_err());
        assert!(normalize_chat_message(body).is_err());
        assert!(normalize_toast(body, &["soothing"], None).is_err());
        assert!(normalize_overlay_alert(body, &h, &p, true).is_err());
        assert!(normalize_overlay_scale_payload(body).is_err());
        assert!(EventManager::default().submit(body).is_err());
        assert!(manifest_parse_is_error(body));
    }
}

fn manifest_parse_is_error(body: &Value) -> bool {
    Manifest::parse(body).is_err()
}

#[test]
fn empty_objects_are_refused_where_something_is_required() {
    let h = HorizontalState::default();
    let p = PixelMapState::default();
    let empty = json!({});
    assert!(normalize_update_payload(&empty).is_err());
    assert!(normalize_horizontal_payload(&empty, &h).is_err());
    assert!(normalize_pixel_map_payload(&empty, &p).is_err());
    assert!(normalize_visualizer_payload(&empty, None).is_err());
    assert!(normalize_sound_payload(&empty).is_err());
    assert!(normalize_chat_message(&empty).is_err());
    assert!(normalize_toast(&empty, &["soothing"], None).is_err());
    assert!(normalize_overlay_scale_payload(&empty).is_err());
    assert!(EventManager::default().submit(&empty).is_err());
    // the combined alert has defaults for everything
    assert!(normalize_overlay_alert(&empty, &h, &p, true).is_ok());
}

#[test]
fn blank_and_whitespace_values() {
    for blank in ["", " ", "\t\n", "\u{a0}"] {
        assert!(normalize_chat_message(&json!({"username": blank, "message": "x"})).is_err());
        assert!(normalize_chat_message(&json!({"username": "x", "message": blank})).is_err());
        assert!(normalize_toast(&json!({"title": blank}), &["soothing"], None).is_err());
        assert!(EventManager::default()
            .submit(&json!({"source_id": blank}))
            .is_err());
        assert!(normalize_color(&json!(blank)).is_err());
        assert!(normalize_sound_payload(&json!({"matrix": blank})).is_err());
    }
    // blank ring text is legitimate
    assert!(normalize_update_payload(&json!({"text": ""})).is_ok());
}

#[test]
fn random_input_never_panics_and_respects_limits() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let h = HorizontalState::default();
    let p = PixelMapState::default();
    let manifest = Manifest::parse(&json!({"settings": [
        {"key": "t", "type": "text", "max_length": 10},
        {"key": "n", "type": "number", "min": 0, "max": 100},
        {"key": "c", "type": "checkbox"},
        {"key": "s", "type": "select", "options": [{"value": "a"}, {"value": "b"}]},
        {"key": "j", "type": "json"},
        {"key": "p", "type": "password"},
        {"key": "l", "type": "list", "max_rows": 3, "columns": [{"key": "x", "type": "time"}, {"key": "y", "type": "number", "min": 0, "max": 5}]},
    ]})).unwrap();
    let sounds = ["soothing", "chime"];
    let events = EventManager::default();
    let dir = std::env::temp_dir().join(format!("rr-core-edge-{}", rr_core::util::uuid4_hex()));
    let profiles = ProfileStore::new(dir.join("profiles.json"));

    for _ in 0..ROUNDS {
        // ring
        let body = random_object(&mut rng, &["text", "color", "visible"]);
        if let Ok(update) = normalize_update_payload(&body) {
            assert!(none_or(update.text.as_deref(), |t| t.chars().count() <= 200));
            if let Some(color) = &update.color {
                assert!(
                    color.len() == 7
                        && color.starts_with('#')
                        && color[1..]
                            .chars()
                            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
                );
            }
        }
        // horizontal
        let body = random_object(
            &mut rng,
            &["text", "color", "visible", "offset_x", "offset_y"],
        );
        if let Ok(state) = normalize_horizontal_payload(&body, &h) {
            assert!(state.text.chars().count() <= 200);
            assert!(
                (-1000..=1000).contains(&state.offset_x)
                    && (-1000..=1000).contains(&state.offset_y)
            );
        }
        // pixel map
        let body = random_object(
            &mut rng,
            &[
                "rows",
                "palette",
                "pixel_size",
                "visible",
                "offset_x",
                "offset_y",
                "wobble",
                "clear",
            ],
        );
        if let Ok(state) = normalize_pixel_map_payload(&body, &p) {
            assert!(state.rows.len() <= 32);
            assert!(state
                .rows
                .windows(2)
                .all(|w| w[0].chars().count() == w[1].chars().count()));
            assert!(state.rows.iter().all(|r| r.chars().count() <= 32));
            assert!((2..=32).contains(&state.pixel_size));
            let filled = state
                .rows
                .iter()
                .flat_map(|r| r.chars())
                .filter(|c| *c != '.' && *c != ' ')
                .count();
            assert!(filled <= 512);
            assert!(state
                .rows
                .iter()
                .flat_map(|r| r.chars())
                .all(|c| c == '.' || c == ' ' || state.palette.contains(c)));
        }
        // visualizer
        let body = random_object(
            &mut rng,
            &[
                "levels",
                "rows",
                "pixel_size",
                "color",
                "accent_color",
                "peak_color",
                "offset_x",
                "offset_y",
                "wobble",
                "visible",
                "clear",
            ],
        );
        if let Ok(state) = normalize_visualizer_payload(&body, None) {
            assert!(
                state.levels.len() <= 32 && state.levels.iter().all(|l| (0.0..=1.0).contains(l))
            );
            assert!((4..=16).contains(&state.rows) && (2..=12).contains(&state.pixel_size));
        }
        // sound
        let body = random_object(&mut rng, &["preset", "matrix", "step_ms", "volume"]);
        if let Ok(sound) = normalize_sound_payload(&body) {
            assert!((80..=600).contains(&sound.step_ms) && (0.05..=0.5).contains(&sound.volume));
            assert!(
                !sound.notes.is_empty()
                    && sound.notes.len() <= 24
                    && sound.notes.iter().any(Option::is_some)
            );
        }
        // chat
        let body = random_object(
            &mut rng,
            &["username", "message", "color", "badges", "duration"],
        );
        if let Ok(message) = normalize_chat_message(&body) {
            assert!(!message.username.is_empty() && message.username.chars().count() <= 32);
            assert!(!message.message.is_empty() && message.message.chars().count() <= 500);
            assert!(
                message.badges.len() <= 4 && message.badges.iter().all(|b| b.chars().count() <= 12)
            );
            assert!((2.0..=120.0).contains(&message.duration));
        }
        // toast
        let body = random_object(
            &mut rng,
            &["title", "label", "time", "sound", "duration", "color"],
        );
        if let Ok(toast) = normalize_toast(&body, &sounds, Some("12:00")) {
            assert!(
                toast.title.chars().count() <= 80
                    && toast.label.chars().count() <= 24
                    && !toast.label.is_empty()
            );
            assert!((1.0..=60.0).contains(&toast.duration));
            assert!(toast.color.len() == 7);
        }
        // overlay
        let body = random_object(
            &mut rng,
            &["ring", "horizontal", "pixel_map", "sound", "duration"],
        );
        if let Ok(spec) = normalize_overlay_alert(&body, &h, &p, true) {
            assert!((0.0..=120.0).contains(&spec.duration));
        }
        let _ = normalize_overlay_scale_payload(&random_object(&mut rng, &["scale", "automatic"]));
        // events
        let body = random_object(
            &mut rng,
            &[
                "source_id",
                "event",
                "priority",
                "layers",
                "duration",
                "text",
                "sound",
                "color",
            ],
        );
        let _ = events.submit(&body);
        // profiles
        if rng.below(20) == 0 {
            let body = random_object(&mut rng, &["profile_id", "settings", "activate"]);
            let _ = profiles.update(&body);
        }
        // manifest + config
        let body = random_object(&mut rng, &["name", "description", "settings", "actions"]);
        let _ = Manifest::parse(&body);
        let settings = random_object(&mut rng, &["t", "n", "c", "s", "j", "p", "l", "unknown"]);
        if let Ok(applied) = apply_settings(&manifest, &Map::new(), &json!({"settings": settings}))
        {
            let config = Value::Object(applied.config);
            let n = &config["n"];
            assert!(n.is_null() || n.as_f64().is_some_and(|v| (0.0..=100.0).contains(&v)));
            assert!(none_or(config["t"].as_str(), |t| t.chars().count() <= 10));
            assert!(none_or(config["l"].as_array(), |rows| rows.len() <= 3));
            let public = redact(&manifest, &config);
            assert_eq!(public["p"], "");
        }
    }
    let snapshot = events.snapshot();
    assert!(snapshot["queue_length"].as_u64().unwrap() <= 128);
    let _ = std::fs::remove_dir_all(dir);
}

fn none_or<T>(value: Option<T>, check: impl Fn(T) -> bool) -> bool {
    match value {
        None => true,
        Some(v) => check(v),
    }
}

#[test]
fn unicode_survives_round_trips() {
    let h =
        normalize_horizontal_payload(&json!({"text": "日本語 🎉 é"}), &HorizontalState::default())
            .unwrap();
    let encoded = serde_json::to_string(&h).unwrap();
    let back: HorizontalState = serde_json::from_str(&encoded).unwrap();
    assert_eq!(back.text, "日本語 🎉 é");
    let p = normalize_pixel_map_payload(
        &json!({"rows": ["日日", "日日"], "palette": {"日": "#ff0000"}}),
        &PixelMapState::default(),
    )
    .unwrap();
    let back: PixelMapState = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(back, p);
}

#[test]
fn numbers_at_the_edges_of_every_range() {
    let h = HorizontalState::default();
    for (value, ok) in [
        (json!(-1000), true),
        (json!(1000), true),
        (json!(-1001), false),
        (json!(1001), false),
        (json!(999.99), true),
        (json!(1000.9), true),
        (json!("1000"), true),
        (json!("1001"), false),
        (json!(1e30), false),
        (json!(-1e30), false),
    ] {
        assert_eq!(
            normalize_horizontal_payload(&json!({"offset_x": value.clone()}), &h).is_ok(),
            ok,
            "{value}"
        );
    }
    for (value, ok) in [
        (json!(1.99), false),
        (json!(2), true),
        (json!(120), true),
        (json!(120.01), false),
        (json!(f64::MAX), false),
        (json!(5e-324), false),
    ] {
        assert_eq!(
            normalize_chat_message(
                &json!({"username": "a", "message": "m", "duration": value.clone()})
            )
            .is_ok(),
            ok,
            "{value}"
        );
    }
}
