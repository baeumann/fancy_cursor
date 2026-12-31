//! Per-display rendering profiles with safe JSON persistence.
//!
//! A profile is a plain JSON object (so unknown keys survive) merged over [`default_profile`].

use crate::pyval;
use crate::util::{is_hex_color_3_or_6, write_atomic};
use crate::{Error, Result};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// The profile every new display starts from.
pub fn default_profile() -> Map<String, Value> {
    let Value::Object(map) = json!({
        "name": "Primary display",
        "monitor": {"x": 0, "y": 0, "width": 1920, "height": 1080},
        "output": {"width": 1920, "height": 1080},
        "scale": 1.0,
        "cursor_offset_x": 0.0,
        "cursor_offset_y": 0.0,
        "visualizer_scale": 1.0,
        "particle_density": 1.0,
        "quality": "balanced",
        "target_fps": 60,
        "show_ring": true,
        "show_particles": true,
        "ring_color": "#8b5cf6",
        "ring_radius": 24,
        "ring_thickness": 3,
    }) else {
        unreachable!("literal object")
    };
    map
}

fn merge(base: &Map<String, Value>, update: &Map<String, Value>) -> Map<String, Value> {
    let mut result = base.clone();
    for (key, value) in update {
        if key == "monitor" || key == "output" {
            if let Value::Object(new) = value {
                let mut section = match result.get(key) {
                    Some(Value::Object(old)) => old.clone(),
                    _ => Map::new(),
                };
                for (k, v) in new {
                    section.insert(k.clone(), v.clone());
                }
                result.insert(key.clone(), Value::Object(section));
                continue;
            }
        }
        result.insert(key.clone(), value.clone());
    }
    result
}

#[derive(Debug)]
struct Inner {
    profiles: Map<String, Value>,
    active: String,
}

/// Thread-safe profile registry persisted to one JSON file.
#[derive(Debug)]
pub struct ProfileStore {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl ProfileStore {
    /// Opens (or creates) the store at `path`.  A damaged file is left untouched and defaults are used
    /// until the next save.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let store = ProfileStore {
            path: path.into(),
            inner: Mutex::new(Self::fresh()),
        };
        store.load();
        store
    }

    /// A store that is never read from disk; [`ProfileStore::save`] still writes to `path`.
    fn fresh() -> Inner {
        let mut profiles = Map::new();
        profiles.insert("primary".into(), Value::Object(default_profile()));
        Inner {
            profiles,
            active: "primary".into(),
        }
    }

    /// The file this store persists to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Re-reads the file (writes the defaults when it does not exist yet).
    pub fn load(&self) {
        let mut inner = self.lock();
        if !self.path.exists() {
            let _ = self.write(&inner);
            return;
        }
        match Self::read(&self.path) {
            Some(loaded) => *inner = loaded,
            None => *inner = Self::fresh(),
        }
    }

    fn read(path: &Path) -> Option<Inner> {
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let raw = raw.as_object()?;
        let base = default_profile();
        let mut inner = Self::fresh();
        if let Some(Value::Object(profiles)) = raw.get("profiles") {
            if !profiles.is_empty() {
                inner.profiles = profiles
                    .iter()
                    .filter_map(|(k, v)| {
                        v.as_object()
                            .map(|o| (k.clone(), Value::Object(merge(&base, o))))
                    })
                    .collect();
            }
        }
        let active = raw
            .get("active")
            .map_or_else(|| "primary".to_string(), pyval::to_str);
        inner.active = if inner.profiles.contains_key(&active) {
            active
        } else {
            inner
                .profiles
                .keys()
                .next()
                .cloned()
                .unwrap_or_else(|| "primary".into())
        };
        Some(inner)
    }

    fn write(&self, inner: &Inner) -> Result<()> {
        let body = serde_json::to_string_pretty(
            &json!({"active": inner.active, "profiles": inner.profiles}),
        )?;
        write_atomic(&self.path, &body)?;
        Ok(())
    }

    /// Persists the store.
    pub fn save(&self) -> Result<()> {
        self.write(&self.lock())
    }

    /// `{"active": id, "profiles": {...}}` (the `GET /v1/profiles` body).
    pub fn all(&self) -> Value {
        let inner = self.lock();
        json!({"active": inner.active, "profiles": inner.profiles})
    }

    /// Id of the active profile.
    pub fn active_id(&self) -> String {
        self.lock().active.clone()
    }

    /// The active profile.
    pub fn current(&self) -> Map<String, Value> {
        let inner = self.lock();
        match inner.profiles.get(&inner.active) {
            Some(Value::Object(profile)) => profile.clone(),
            _ => default_profile(),
        }
    }

    /// Makes `profile_id` the active one; `false` when it does not exist.
    pub fn activate(&self, profile_id: &str) -> bool {
        let mut inner = self.lock();
        if !inner.profiles.contains_key(profile_id) {
            return false;
        }
        inner.active = profile_id.to_string();
        let _ = self.write(&inner);
        true
    }

    /// Applies `{"profile_id": ..., "settings": {...}, "activate": true}`; validates, clamps, persists.
    /// Returns `{"profile_id", "settings", "active"}`.
    pub fn update(&self, payload: &Value) -> Result<Value> {
        let Some(map) = payload.as_object() else {
            return Err(Error::new("Profile update must be a JSON object"));
        };
        let id = pyval::truncate_chars(
            pyval::to_str(map.get("profile_id").unwrap_or(&json!("primary"))).trim(),
            80,
        );
        let id = if id.is_empty() {
            "primary".to_string()
        } else {
            id
        };
        let mut inner = self.lock();
        let current = match inner.profiles.get(&id) {
            Some(Value::Object(p)) => p.clone(),
            _ => default_profile(),
        };
        let values = match map.get("settings") {
            None => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return Err(Error::new("settings must be an object")),
        };
        let mut merged = merge(&current, &values);
        validate_profile(&mut merged)?;
        inner
            .profiles
            .insert(id.clone(), Value::Object(merged.clone()));
        if map.get("activate").is_none_or(pyval::truthy) {
            inner.active = id.clone();
        }
        self.write(&inner)?;
        Ok(json!({"profile_id": id, "settings": merged, "active": inner.active}))
    }
}

fn number(section: &Map<String, Value>, key: &str) -> Result<f64> {
    match section.get(key) {
        Some(v @ Value::Number(_)) => {
            let f = pyval::to_float(v).unwrap_or(f64::NAN);
            if f.is_finite() {
                Ok(f)
            } else {
                Err(Error::new(format!("Invalid profile dimension: {key}")))
            }
        }
        _ => Err(Error::new(format!("Invalid profile dimension: {key}"))),
    }
}

fn float_of(merged: &Map<String, Value>, key: &str, default: f64) -> Result<f64> {
    match merged.get(key) {
        None => Ok(default),
        Some(v) => pyval::to_float(v).map_err(Error::new),
    }
}

/// Python `max(low, min(value, high))` including its NaN behaviour (`min`/`max` keep the first on ties).
fn clamp(value: f64, low: f64, high: f64) -> f64 {
    let capped = if high < value { high } else { value };
    if capped > low {
        capped
    } else {
        low
    }
}

fn validate_profile(merged: &mut Map<String, Value>) -> Result<()> {
    let empty = Map::new();
    let section = |name: &str| match merged.get(name) {
        Some(Value::Object(m)) => m.clone(),
        _ => empty.clone(),
    };
    let monitor = section("monitor");
    let output = section("output");
    let mut sizes = Vec::new();
    for (sec, keys) in [
        (&monitor, &["x", "y", "width", "height"][..]),
        (&output, &["width", "height"][..]),
    ] {
        for key in keys {
            sizes.push((*key, number(sec, key)?));
        }
    }
    let positive = |sec: &Map<String, Value>, key: &str| {
        sec.get(key).and_then(Value::as_f64).unwrap_or(0.0) > 0.0
    };
    if !(positive(&monitor, "width")
        && positive(&monitor, "height")
        && positive(&output, "width")
        && positive(&output, "height"))
    {
        return Err(Error::new("Monitor/output dimensions must be positive"));
    }

    let scale = float_of(merged, "scale", 1.0)?;
    let density = float_of(merged, "particle_density", 1.0)?;
    if !scale.is_finite() || !density.is_finite() {
        return Err(Error::new(
            "Scale and particle density must be finite numbers",
        ));
    }
    merged.insert("scale".into(), json!(clamp(scale, 0.25, 4.0)));
    merged.insert("particle_density".into(), json!(clamp(density, 0.0, 3.0)));

    let visualizer_scale = float_of(merged, "visualizer_scale", 1.0)?;
    let offset_x = float_of(merged, "cursor_offset_x", 0.0)?;
    let offset_y = float_of(merged, "cursor_offset_y", 0.0)?;
    if ![visualizer_scale, offset_x, offset_y]
        .iter()
        .all(|v| v.is_finite())
    {
        return Err(Error::new(
            "Visualizer scale and cursor offsets must be finite numbers",
        ));
    }
    merged.insert(
        "visualizer_scale".into(),
        json!(clamp(visualizer_scale, 0.25, 4.0)),
    );
    merged.insert(
        "cursor_offset_x".into(),
        json!(clamp(offset_x, -500.0, 500.0)),
    );
    merged.insert(
        "cursor_offset_y".into(),
        json!(clamp(offset_y, -500.0, 500.0)),
    );

    let target_fps = float_of(merged, "target_fps", 60.0)?;
    if !target_fps.is_finite() {
        return Err(Error::new("target_fps must be a finite number"));
    }
    merged.insert(
        "target_fps".into(),
        json!(clamp(target_fps, 15.0, 240.0) as i64),
    );

    for (field, low, high, default) in [
        ("ring_radius", 3.0, 120.0, 24.0),
        ("ring_thickness", 1.0, 24.0, 3.0),
    ] {
        let value = float_of(merged, field, default)?;
        if !value.is_finite() {
            return Err(Error::new(format!("{field} must be a finite number")));
        }
        merged.insert(field.into(), json!(clamp(value, low, high)));
    }

    let color = merged
        .get("ring_color")
        .map_or_else(|| "#8b5cf6".to_string(), pyval::to_str);
    if !is_hex_color_3_or_6(&color) {
        return Err(Error::new("ring_color must be a hex color"));
    }
    merged.insert("ring_color".into(), Value::String(color));
    match merged.get("quality").and_then(Value::as_str) {
        Some("battery" | "balanced" | "smooth" | "unlimited") => {}
        _ => {
            return Err(Error::new(
                "quality must be battery, balanced, smooth, or unlimited",
            ))
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("rr-core-test-{}", crate::util::uuid4_hex()));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn profile_save_reload_and_activate() {
        let tmp = TempDir::new();
        let path = tmp.path("profiles.json");
        let store = ProfileStore::new(&path);
        let saved = store
            .update(&json!({"profile_id": "4k-left", "settings": {
                "monitor": {"x": -3840, "y": 0, "width": 3840, "height": 2160},
                "output": {"width": 3840, "height": 2160}, "scale": 1.8,
                "quality": "smooth", "target_fps": 120
            }}))
            .unwrap();
        assert_eq!(saved["active"], "4k-left");
        assert_eq!(saved["settings"]["target_fps"], 120);
        let loaded = ProfileStore::new(&path);
        assert_eq!(loaded.current()["monitor"]["x"], -3840);
        assert_eq!(loaded.current()["scale"], 1.8);
        assert_eq!(loaded.active_id(), "4k-left");
        assert!(loaded.activate("primary"));
        assert!(!loaded.activate("missing"));
        assert_eq!(ProfileStore::new(&path).active_id(), "primary");
    }

    #[test]
    fn scale_is_clamped() {
        let tmp = TempDir::new();
        let store = ProfileStore::new(tmp.path("profiles.json"));
        let saved = store
            .update(&json!({"profile_id": "primary", "settings": {"scale": 12}}))
            .unwrap();
        assert_eq!(saved["settings"]["scale"], 4.0);
        let saved = store.update(&json!({"settings": {"scale": 0.01, "particle_density": 9, "target_fps": 1000, "ring_radius": 1, "ring_thickness": 99, "cursor_offset_x": -9999, "visualizer_scale": 100}})).unwrap();
        let s = &saved["settings"];
        assert_eq!(
            (
                s["scale"].as_f64(),
                s["particle_density"].as_f64(),
                s["target_fps"].as_i64()
            ),
            (Some(0.25), Some(3.0), Some(240))
        );
        assert_eq!(
            (
                s["ring_radius"].as_f64(),
                s["ring_thickness"].as_f64(),
                s["cursor_offset_x"].as_f64(),
                s["visualizer_scale"].as_f64()
            ),
            (Some(3.0), Some(24.0), Some(-500.0), Some(4.0))
        );
        let saved = store
            .update(&json!({"settings": {"target_fps": 1}}))
            .unwrap();
        assert_eq!(saved["settings"]["target_fps"], 15);
    }

    #[test]
    fn creating_the_store_writes_defaults_and_all_matches_python_shape() {
        let tmp = TempDir::new();
        let path = tmp.path("sub/profiles.json");
        let store = ProfileStore::new(&path);
        assert!(path.exists());
        let all = store.all();
        assert_eq!(all["active"], "primary");
        let keys: Vec<&String> = all["profiles"]["primary"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(keys[..4], ["name", "monitor", "output", "scale"]);
        assert_eq!(all["profiles"]["primary"]["ring_color"], "#8b5cf6");
    }

    #[test]
    fn broken_files_fall_back_to_defaults_and_are_not_overwritten_until_saved() {
        let tmp = TempDir::new();
        let path = tmp.path("profiles.json");
        for junk in ["{broken", "[1,2]", "\"x\"", ""] {
            std::fs::write(&path, junk).unwrap();
            let store = ProfileStore::new(&path);
            assert_eq!(store.active_id(), "primary");
            assert_eq!(store.current()["scale"], 1.0);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                junk,
                "left untouched"
            );
        }
    }

    #[test]
    fn loading_merges_defaults_and_repairs_the_active_id() {
        let tmp = TempDir::new();
        let path = tmp.path("profiles.json");
        std::fs::write(&path, r##"{"active": "gone", "profiles": {"left": {"scale": 2, "monitor": {"x": 5}}, "bad": 7}}"##).unwrap();
        let store = ProfileStore::new(&path);
        assert_eq!(store.active_id(), "left");
        let current = store.current();
        assert_eq!(current["scale"], 2);
        assert_eq!(
            current["monitor"],
            json!({"x": 5, "y": 0, "width": 1920, "height": 1080})
        );
        assert_eq!(current["quality"], "balanced");
        assert!(store.all()["profiles"].get("bad").is_none());
    }

    #[test]
    fn validation_errors() {
        let tmp = TempDir::new();
        let store = ProfileStore::new(tmp.path("profiles.json"));
        let err = |v: Value| store.update(&v).unwrap_err().to_string();
        assert_eq!(err(json!([])), "Profile update must be a JSON object");
        assert_eq!(err(json!({"settings": 5})), "settings must be an object");
        assert_eq!(
            err(json!({"settings": {"monitor": {"width": 0}}})),
            "Monitor/output dimensions must be positive"
        );
        assert_eq!(
            err(json!({"settings": {"output": {"height": -5}}})),
            "Monitor/output dimensions must be positive"
        );
        assert_eq!(
            err(json!({"settings": {"monitor": {"x": "left"}}})),
            "Invalid profile dimension: x"
        );
        assert_eq!(
            err(json!({"settings": {"monitor": 5}})),
            "Invalid profile dimension: x"
        );
        assert_eq!(
            err(json!({"settings": {"monitor": {"x": true}}})),
            "Invalid profile dimension: x"
        );
        assert_eq!(
            err(json!({"settings": {"quality": "ultra"}})),
            "quality must be battery, balanced, smooth, or unlimited"
        );
        assert_eq!(
            err(json!({"settings": {"quality": 5}})),
            "quality must be battery, balanced, smooth, or unlimited"
        );
        assert_eq!(
            err(json!({"settings": {"ring_color": "purple"}})),
            "ring_color must be a hex color"
        );
        assert!(err(json!({"settings": {"scale": "abc"}}))
            .contains("could not convert string to float"));
        assert!(err(json!({"settings": {"scale": null}})).contains("NoneType"));
        assert_eq!(
            err(json!({"settings": {"scale": "nan"}})),
            "Scale and particle density must be finite numbers"
        );
        assert_eq!(
            err(json!({"settings": {"cursor_offset_x": "inf"}})),
            "Visualizer scale and cursor offsets must be finite numbers"
        );
        assert_eq!(
            err(json!({"settings": {"target_fps": "nan"}})),
            "target_fps must be a finite number"
        );
        assert_eq!(
            err(json!({"settings": {"ring_radius": "inf"}})),
            "ring_radius must be a finite number"
        );
        // nothing of the failed updates was stored
        assert_eq!(store.current()["scale"], 1.0);
        assert_eq!(store.all()["profiles"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn short_hex_colors_and_string_numbers_are_accepted() {
        let tmp = TempDir::new();
        let store = ProfileStore::new(tmp.path("profiles.json"));
        let saved = store
            .update(&json!({"settings": {"ring_color": "#FFF", "scale": "2.5"}}))
            .unwrap();
        assert_eq!(saved["settings"]["scale"], 2.5);
        assert_eq!(saved["settings"]["ring_color"], "#FFF");
    }

    #[test]
    fn profile_ids_are_trimmed_cut_and_default_to_primary_and_activation_is_optional() {
        let tmp = TempDir::new();
        let store = ProfileStore::new(tmp.path("profiles.json"));
        let saved = store
            .update(&json!({"profile_id": format!("  {}  ", "ä".repeat(100)), "activate": false}))
            .unwrap();
        assert_eq!(saved["profile_id"].as_str().unwrap().chars().count(), 80);
        assert_eq!(saved["active"], "primary");
        let saved = store.update(&json!({"profile_id": "  "})).unwrap();
        assert_eq!(saved["profile_id"], "primary");
        assert_eq!(saved["active"], "primary");
        let saved = store
            .update(&json!({"profile_id": "second", "activate": 0}))
            .unwrap();
        assert_eq!(saved["active"], "primary");
        let saved = store
            .update(&json!({"profile_id": "second", "activate": "yes"}))
            .unwrap();
        assert_eq!(saved["active"], "second");
    }

    #[test]
    fn new_profiles_start_from_defaults_and_partial_monitor_updates_merge() {
        let tmp = TempDir::new();
        let store = ProfileStore::new(tmp.path("profiles.json"));
        let saved = store
            .update(&json!({"profile_id": "b", "settings": {"monitor": {"x": 100}}}))
            .unwrap();
        assert_eq!(
            saved["settings"]["monitor"],
            json!({"x": 100, "y": 0, "width": 1920, "height": 1080})
        );
        assert_eq!(saved["settings"]["name"], "Primary display");
    }
}
