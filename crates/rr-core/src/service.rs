//! Shared runtime state of the HTTP server: cursor position, metrics, integration status, the event
//! arbiter and the profile store.  This is what `/v1/state`, `/v1/source/state` and `/v1/diagnostics` serve.
//!
//! Thread-safe (`Send + Sync`): one internal mutex guards position, metrics, integrations and the mirrored
//! overlay layers; events and profiles carry their own locks.

use crate::consts::{MAX_OVERLAY_LAYERS_BYTES, NATIVE_BRIDGE_PORT};
use crate::events::EventManager;
use crate::profiles::ProfileStore;
use crate::pyval;
use crate::util::now_secs;
use crate::{Error, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard};

/// Last reported cursor position.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Position {
    /// Virtual-desktop x.
    pub x: f64,
    /// Virtual-desktop y.
    pub y: f64,
    /// Profile/display id the cursor is on.
    pub display: String,
    /// Pressed mouse buttons (at most 8 names).
    pub buttons: Vec<String>,
    /// Unix seconds of the last update (0 = never).
    pub updated_at: f64,
}

/// Counters and last-seen values reported by clients.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Metrics {
    /// Number of counted API requests.
    pub requests: u64,
    /// FPS reported by the OBS Browser Source (0..=1000).
    pub browser_fps: Option<f64>,
    /// `waiting`, `connected`, ... (at most 40 characters).
    pub browser_source: String,
    /// Unix seconds when the Browser Source last polled (0 = never).
    pub browser_source_last_seen: f64,
    /// Renderer mode reported by the Browser Source.
    pub renderer_mode: String,
    /// GPU name reported by the Browser Source.
    pub gpu_device: String,
    /// Last error text reported by a client.
    pub last_error: Option<String>,
    /// Unix seconds of `last_error`.
    pub last_error_at: Option<f64>,
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics {
            requests: 0,
            browser_fps: None,
            browser_source: "waiting".into(),
            browser_source_last_seen: 0.0,
            renderer_mode: "waiting".into(),
            gpu_device: "not reported".into(),
            last_error: None,
            last_error_at: None,
        }
    }
}

/// Everything behind the state mutex.
#[derive(Debug)]
pub struct State {
    /// Cursor position.
    pub position: Position,
    /// Metrics.
    pub metrics: Metrics,
    /// Integration id -> `{"status", "updated_at"}` in first-seen order.
    pub integrations: Map<String, Value>,
    /// Layer snapshot mirrored to the OBS Browser Source (`{}` until the renderer publishes one).
    pub overlay_layers: Value,
}

/// The shared runtime state.
#[derive(Debug)]
pub struct RuntimeState {
    /// Unix seconds when the process started.
    pub started: f64,
    /// Priority-aware event arbiter.
    pub events: EventManager,
    /// Display profiles.
    pub profiles: Arc<ProfileStore>,
    state: Mutex<State>,
    bridge: Mutex<Option<(UdpSocket, SocketAddr)>>,
}

impl RuntimeState {
    /// Creates the state.  The optional native-OBS UDP bridge (`127.0.0.1:8767`) is enabled.
    pub fn new(profiles: Arc<ProfileStore>) -> Self {
        let bridge = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .ok()
            .map(|socket| {
                (
                    socket,
                    SocketAddr::from((Ipv4Addr::LOCALHOST, NATIVE_BRIDGE_PORT)),
                )
            });
        RuntimeState {
            started: now_secs(),
            events: EventManager::default(),
            profiles,
            state: Mutex::new(State {
                position: Position {
                    x: 0.0,
                    y: 0.0,
                    display: "primary".into(),
                    buttons: Vec::new(),
                    updated_at: 0.0,
                },
                metrics: Metrics::default(),
                integrations: Map::new(),
                overlay_layers: json!({}),
            }),
            bridge: Mutex::new(bridge),
        }
    }

    /// Locks the state for direct access (keep the critical section short).
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs `f` on the metrics.
    pub fn update_metrics<R>(&self, f: impl FnOnce(&mut Metrics) -> R) -> R {
        f(&mut self.lock().metrics)
    }

    /// Counts one API request (`metrics.requests += 1`).
    pub fn count_request(&self) {
        self.lock().metrics.requests += 1;
    }

    /// Stops the UDP bridge (the Python `close()`).
    pub fn close(&self) {
        *self.bridge.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Redirects the UDP bridge (e.g. to a test socket) or disables it with `None`.
    pub fn set_native_bridge(&self, target: Option<SocketAddr>) {
        let mut bridge = self.bridge.lock().unwrap_or_else(|p| p.into_inner());
        *bridge = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .ok()
            .zip(target);
    }

    /// Handles `POST /v1/position`: `{"x", "y", "profile_id"?, "display"?, "buttons"?}`.
    /// Picks (and activates) the profile whose monitor contains the point, preferring the smallest monitor
    /// and the active profile on ties.
    pub fn set_position(&self, payload: &Value) -> Result<()> {
        let Some(map) = payload.as_object() else {
            return Err(Error::new("The request body must be a JSON object."));
        };
        let coordinate = |key: &str| -> Result<f64> {
            match map.get(key) {
                None => Err(Error::new(format!("{key} is required."))),
                Some(v) => pyval::to_float(v).map_err(Error::new),
            }
        };
        let (x, y) = (coordinate("x")?, coordinate("y")?);
        let profiles = self.profiles.all();
        let active_id = profiles["active"].as_str().unwrap_or("primary").to_string();
        let requested = map
            .get("profile_id")
            .map_or_else(String::new, |v| pyval::to_str(v).trim().to_string());
        let mut resolved = requested;
        if resolved.is_empty() {
            let mut candidates: Vec<(f64, String)> = Vec::new();
            if let Some(all) = profiles["profiles"].as_object() {
                for (id, profile) in all {
                    let monitor = profile.get("monitor");
                    let get = |key: &str| {
                        monitor
                            .and_then(|m| m.get(key))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                    };
                    let (left, top, width, height) =
                        (get("x"), get("y"), get("width"), get("height"));
                    if width > 0.0
                        && height > 0.0
                        && left <= x
                        && x < left + width
                        && top <= y
                        && y < top + height
                    {
                        candidates.push((width * height, id.clone()));
                    }
                }
            }
            if !candidates.is_empty() {
                let smallest = candidates
                    .iter()
                    .map(|(area, _)| *area)
                    .fold(f64::INFINITY, f64::min);
                let best: Vec<&String> = candidates
                    .iter()
                    .filter(|(area, _)| *area == smallest)
                    .map(|(_, id)| id)
                    .collect();
                resolved = if best.contains(&&active_id) {
                    active_id.clone()
                } else {
                    best[0].clone()
                };
            }
        }
        if !resolved.is_empty() && resolved != active_id {
            self.profiles.activate(&resolved);
        }
        let buttons: Vec<String> = match map.get("buttons") {
            Some(Value::Array(items)) => items.iter().take(8).map(pyval::to_str).collect(),
            _ => Vec::new(),
        };
        let display = match map.get("display") {
            Some(v) if pyval::truthy(v) => pyval::to_str(v),
            _ if !resolved.is_empty() => resolved,
            _ => "primary".to_string(),
        };
        self.lock().position = Position {
            x,
            y,
            display,
            buttons,
            updated_at: now_secs(),
        };
        if let Some((socket, target)) = &*self.bridge.lock().unwrap_or_else(|p| p.into_inner()) {
            let _ = socket.send_to(format!("{x:.3},{y:.3}").as_bytes(), target);
        }
        Ok(())
    }

    /// Publishes the current visual-layer snapshot for the transparent OBS rendering (deep copy, at most
    /// 512 KiB of JSON).
    pub fn set_overlay_layers(&self, payload: &Value) -> Result<()> {
        if !payload.is_object() {
            return Err(Error::new("Overlay layer state must be an object."));
        }
        let size = serde_json::to_vec(payload)?.len();
        if size > MAX_OVERLAY_LAYERS_BYTES {
            return Err(Error::new("Overlay layer state exceeds 512 KiB."));
        }
        self.lock().overlay_layers = payload.clone();
        Ok(())
    }

    /// `true` when the OBS Browser Source polled within `max_age` seconds (default in Python: 2.5).
    pub fn browser_source_active(&self, max_age: f64) -> bool {
        let last_seen = self.lock().metrics.browser_source_last_seen;
        last_seen > 0.0 && now_secs() - last_seen <= max_age
    }

    /// What `GET /v1/source/state` does before answering: stamp the Browser Source as seen (and mark it
    /// `connected` if it was still `waiting`).
    pub fn touch_browser_source(&self) {
        let mut state = self.lock();
        state.metrics.browser_source_last_seen = now_secs();
        if state.metrics.browser_source == "waiting" {
            state.metrics.browser_source = "connected".into();
        }
    }

    /// Records an integration's status (`{"status", "updated_at"}`).
    pub fn mark_integration(&self, id: &str, status: &str) {
        self.lock().integrations.insert(
            id.to_string(),
            json!({"status": status, "updated_at": now_secs()}),
        );
    }

    /// Handles `POST /v1/integrations`: `{"integration_id", "status"?}`.
    pub fn set_integration(&self, payload: &Value) -> Result<()> {
        let map = payload
            .as_object()
            .ok_or_else(|| Error::new("The request body must be a JSON object."))?;
        let id = map
            .get("integration_id")
            .map_or_else(String::new, pyval::to_str);
        let id = id.trim();
        if id.is_empty() {
            return Err(Error::new("integration_id is required"));
        }
        let status = map
            .get("status")
            .map_or_else(|| "connected".to_string(), pyval::to_str);
        self.mark_integration(id, &pyval::truncate_chars(&status, 40));
        Ok(())
    }

    /// Handles `POST /v1/diagnostics`: `fps`, `browser_source`, `renderer_mode`, `gpu_device`, `last_error`.
    pub fn apply_diagnostics(&self, payload: &Value) -> Result<()> {
        let map = payload
            .as_object()
            .ok_or_else(|| Error::new("The request body must be a JSON object."))?;
        let mut state = self.lock();
        let metrics = &mut state.metrics;
        let text = |key: &str, limit: usize| {
            map.get(key)
                .map(|v| pyval::truncate_chars(&pyval::to_str(v), limit))
        };
        if let Some(v) = map.get("fps") {
            let fps = pyval::to_float(v).map_err(Error::new)?;
            // Python `max(0, min(fps, 1000))`, NaN becomes 0
            let capped = if 1000.0 < fps { 1000.0 } else { fps };
            metrics.browser_fps = Some(if capped > 0.0 { capped } else { 0.0 });
        }
        if let Some(v) = text("browser_source", 40) {
            metrics.browser_source = v;
            metrics.browser_source_last_seen = now_secs();
        }
        if let Some(v) = text("renderer_mode", 40) {
            metrics.renderer_mode = v;
        }
        if let Some(v) = text("gpu_device", 160) {
            metrics.gpu_device = v;
        }
        if let Some(v) = text("last_error", 500) {
            metrics.last_error = Some(v);
            metrics.last_error_at = Some(now_secs());
        }
        Ok(())
    }

    /// `/v1/state` body: `position, profile, events, metrics, integrations, overlay_layers, server_time`.
    pub fn snapshot(&self) -> Value {
        let (position, metrics, integrations, layers) = {
            let state = self.lock();
            (
                state.position.clone(),
                state.metrics.clone(),
                state.integrations.clone(),
                state.overlay_layers.clone(),
            )
        };
        json!({
            "position": position,
            "profile": self.profiles.current(),
            "events": self.events.snapshot(),
            "metrics": metrics,
            "integrations": integrations,
            "overlay_layers": layers,
            "server_time": now_secs(),
        })
    }

    /// `/v1/diagnostics` body.
    pub fn diagnostics(&self) -> Value {
        let snap = self.snapshot();
        let connected: Vec<&String> = snap["integrations"]
            .as_object()
            .map(|all| {
                all.iter()
                    .filter(|(_, item)| {
                        matches!(
                            item.get("status").and_then(Value::as_str),
                            Some("connected" | "reconnecting" | "connecting")
                        )
                    })
                    .map(|(id, _)| id)
                    .collect()
            })
            .unwrap_or_default();
        let layers: Vec<&String> = snap["events"]["owned_layers"]
            .as_object()
            .map(|m| m.keys().collect())
            .unwrap_or_default();
        json!({
            "status": "ok",
            "uptime_seconds": pyval::round_to(now_secs() - self.started, 1),
            "renderer": "OBS Browser Source / Canvas 2D (per-pixel alpha)",
            "renderer_mode": snap["metrics"]["renderer_mode"],
            "gpu_device": snap["metrics"]["gpu_device"],
            "fps": snap["metrics"]["browser_fps"],
            "api": "healthy",
            "requests": snap["metrics"]["requests"],
            "active_layers": layers,
            "active_notifications": snap["events"]["active"].as_array().map_or(0, Vec::len),
            "queued_notifications": snap["events"]["queue_length"],
            "connected_integrations": connected,
            "browser_source": snap["metrics"]["browser_source"],
            "last_error": snap["metrics"]["last_error"],
            "last_error_at": snap["metrics"]["last_error_at"],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> (RuntimeState, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("rr-core-service-{}", crate::util::uuid4_hex()));
        let runtime = RuntimeState::new(Arc::new(ProfileStore::new(dir.join("profiles.json"))));
        runtime.set_native_bridge(None);
        (runtime, dir)
    }

    #[test]
    fn health_snapshot_and_source_owned_events() {
        let (rt, dir) = runtime();
        let r = rt.events.submit(&json!({"source_id": "test-addon", "event": "test", "priority": "high", "layers": {"toast": true}, "duration": 2})).unwrap();
        assert_eq!(r["status"], "active");
        let state = rt.snapshot();
        assert_eq!(state["events"]["active"][0]["source_id"], "test-addon");
        rt.events.clear_source("test-addon");
        assert_eq!(rt.snapshot()["events"]["active"], json!([]));
        let keys: Vec<&String> = state.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "position",
                "profile",
                "events",
                "metrics",
                "integrations",
                "overlay_layers",
                "server_time"
            ]
        );
        let keys: Vec<&String> = state["metrics"].as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "requests",
                "browser_fps",
                "browser_source",
                "browser_source_last_seen",
                "renderer_mode",
                "gpu_device",
                "last_error",
                "last_error_at"
            ]
        );
        let keys: Vec<&String> = state["position"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["x", "y", "display", "buttons", "updated_at"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn position_updates_and_monitor_profile_selection() {
        let (rt, dir) = runtime();
        rt.profiles
            .update(&json!({"profile_id": "left-4k", "settings": {
                "monitor": {"x": -3840, "y": 0, "width": 3840, "height": 2160},
                "output": {"width": 3840, "height": 2160},
            }, "activate": false}))
            .unwrap();
        rt.set_position(&json!({"x": -2000, "y": 400, "buttons": ["left"]}))
            .unwrap();
        let state = rt.snapshot();
        assert_eq!(state["profile"]["monitor"]["x"], -3840);
        assert_eq!(state["position"]["x"], -2000.0);
        assert_eq!(state["position"]["buttons"], json!(["left"]));
        assert_eq!(state["position"]["display"], "left-4k");
        assert!(state["position"]["updated_at"].as_f64().unwrap() > 0.0);
        // back on the primary monitor
        rt.set_position(&json!({"x": 10, "y": 10})).unwrap();
        assert_eq!(rt.profiles.active_id(), "primary");
        // outside every monitor keeps the active profile
        rt.set_position(&json!({"x": 99999, "y": 0, "display": "x"}))
            .unwrap();
        assert_eq!(rt.profiles.active_id(), "primary");
        assert_eq!(rt.snapshot()["position"]["display"], "x");
        // an explicit unknown profile id changes nothing
        rt.set_position(&json!({"x": 1, "y": 1, "profile_id": "ghost"}))
            .unwrap();
        assert_eq!(rt.profiles.active_id(), "primary");
        assert_eq!(rt.snapshot()["position"]["display"], "ghost");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn position_validation_and_button_limits() {
        let (rt, dir) = runtime();
        assert!(rt.set_position(&json!([])).is_err());
        assert!(rt.set_position(&json!({"y": 1})).is_err());
        assert!(rt.set_position(&json!({"x": "a", "y": 1})).is_err());
        assert!(rt.set_position(&json!({"x": null, "y": 1})).is_err());
        rt.set_position(&json!({"x": "5.5", "y": true, "buttons": (0..12).map(|i| format!("b{i}")).collect::<Vec<_>>()})).unwrap();
        let state = rt.snapshot();
        assert_eq!(state["position"]["x"], 5.5);
        assert_eq!(state["position"]["y"], 1.0);
        assert_eq!(state["position"]["buttons"].as_array().unwrap().len(), 8);
        rt.set_position(&json!({"x": 1, "y": 1, "buttons": "left"}))
            .unwrap();
        assert_eq!(rt.snapshot()["position"]["buttons"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn smallest_matching_monitor_wins() {
        let (rt, dir) = runtime();
        rt.profiles.update(&json!({"profile_id": "small", "activate": false, "settings": {"monitor": {"x": 0, "y": 0, "width": 100, "height": 100}}})).unwrap();
        rt.set_position(&json!({"x": 50, "y": 50})).unwrap();
        assert_eq!(rt.profiles.active_id(), "small");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn browser_source_heartbeat_is_age_limited() {
        let (rt, dir) = runtime();
        assert!(!rt.browser_source_active(2.5));
        rt.update_metrics(|m| m.browser_source_last_seen = now_secs());
        assert!(rt.browser_source_active(2.5));
        rt.update_metrics(|m| m.browser_source_last_seen = now_secs() - 10.0);
        assert!(!rt.browser_source_active(2.5));
        rt.touch_browser_source();
        assert!(rt.browser_source_active(2.5));
        assert_eq!(rt.lock().metrics.browser_source, "connected");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn diagnostics_reports_single_shared_runtime() {
        let (rt, dir) = runtime();
        let d = rt.diagnostics();
        assert_eq!(d["status"], "ok");
        assert_eq!(d["api"], "healthy");
        assert_eq!(d["active_notifications"], 0);
        assert_eq!(d["fps"], Value::Null);
        assert_eq!(
            d["renderer"],
            "OBS Browser Source / Canvas 2D (per-pixel alpha)"
        );
        let keys: Vec<&String> = d.as_object().unwrap().keys().collect();
        assert_eq!(
            keys[..4],
            ["status", "uptime_seconds", "renderer", "renderer_mode"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn overlay_layer_snapshot_is_deep_copied_for_obs_source() {
        let (rt, dir) = runtime();
        let mut layers = json!({
            "ring": {"visible": true, "text": "RUBBER", "nodes": [{"x": 12.5, "y": -3.0}]},
            "pixel_map": {"visible": true, "nodes": [{"x": 40, "y": 8, "color": "#FF00AA"}]},
            "particles": [{"x": 1, "y": 2, "opacity": 0.5}],
        });
        rt.set_overlay_layers(&layers).unwrap();
        layers["ring"]["nodes"][0]["x"] = json!(999);
        let mut snapshot = rt.snapshot();
        assert_eq!(snapshot["overlay_layers"]["ring"]["nodes"][0]["x"], 12.5);
        snapshot["overlay_layers"]["pixel_map"]["nodes"]
            .as_array_mut()
            .unwrap()
            .clear();
        assert_eq!(
            rt.snapshot()["overlay_layers"]["pixel_map"]["nodes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn overlay_layer_payload_is_bounded() {
        let (rt, dir) = runtime();
        let err = rt
            .set_overlay_layers(&json!({"message": "x".repeat(513 * 1024)}))
            .unwrap_err();
        assert!(err.to_string().contains("512 KiB"));
        assert!(rt.set_overlay_layers(&json!([1])).is_err());
        assert!(rt
            .set_overlay_layers(&json!({"message": "x".repeat(500 * 1024)}))
            .is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stopped_integrations_are_not_reported_as_connected() {
        let (rt, dir) = runtime();
        rt.mark_integration("obs-companion", "stopped");
        rt.mark_integration("scheduler", "connected");
        rt.mark_integration("twitch", "reconnecting");
        rt.mark_integration("old", "registered");
        assert_eq!(
            rt.diagnostics()["connected_integrations"],
            json!(["scheduler", "twitch"])
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn diagnostics_and_integration_posts() {
        let (rt, dir) = runtime();
        rt.count_request();
        rt.apply_diagnostics(&json!({"fps": 5000, "browser_source": "x".repeat(100), "renderer_mode": "canvas", "gpu_device": "GPU", "last_error": "boom"})).unwrap();
        let d = rt.diagnostics();
        assert_eq!(d["fps"], 1000.0);
        assert_eq!(d["browser_source"].as_str().unwrap().len(), 40);
        assert_eq!(
            (
                d["renderer_mode"].as_str(),
                d["gpu_device"].as_str(),
                d["last_error"].as_str(),
                d["requests"].as_u64()
            ),
            (Some("canvas"), Some("GPU"), Some("boom"), Some(1))
        );
        assert!(d["last_error_at"].as_f64().unwrap() > 0.0);
        rt.apply_diagnostics(&json!({"fps": -3})).unwrap();
        assert_eq!(rt.diagnostics()["fps"], 0.0);
        assert!(rt.apply_diagnostics(&json!({"fps": "fast"})).is_err());
        assert!(rt.apply_diagnostics(&json!(5)).is_err());
        rt.set_integration(&json!({"integration_id": " twitch ", "status": "connecting"}))
            .unwrap();
        assert_eq!(
            rt.snapshot()["integrations"]["twitch"]["status"],
            "connecting"
        );
        rt.set_integration(&json!({"integration_id": "obs"}))
            .unwrap();
        assert_eq!(rt.snapshot()["integrations"]["obs"]["status"], "connected");
        assert_eq!(
            rt.set_integration(&json!({"status": "x"}))
                .unwrap_err()
                .to_string(),
            "integration_id is required"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn position_is_mirrored_to_the_udp_bridge() {
        let (rt, dir) = runtime();
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        rt.set_native_bridge(Some(listener.local_addr().unwrap()));
        rt.set_position(&json!({"x": 1.23456, "y": -2})).unwrap();
        let mut buf = [0u8; 64];
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"1.235,-2.000");
        rt.close();
        rt.set_position(&json!({"x": 1, "y": 2})).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn runtime_state_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RuntimeState>();
    }
}
