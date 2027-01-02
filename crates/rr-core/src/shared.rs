//! [`Shared`]: everything the HTTP handlers, the render thread and the sound thread have in common.
//!
//! The Python app kept these as module globals guarded by locks; here they live in one `Arc<Shared>`.
//! Handlers call the `queue_*` / `set_*` methods (validate, store, notify the renderer); the render thread
//! drains the [`Receivers`] and reads the states.  Nothing here blocks for long or runs timers.

use crate::chat::ChatStore;
use crate::command::Command;
use crate::consts::{MAX_UI_SCALE, MIN_UI_SCALE};
use crate::overlay::{normalize_overlay_alert, scale_info};
use crate::profiles::ProfileStore;
use crate::pyval;
use crate::service::RuntimeState;
use crate::sound::{normalize_sound_payload, preset_names, Sound};
use crate::toast::{normalize_toast, Toast};
use crate::visual::*;
use crate::{Error, Result};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

/// The receiving ends created together with [`Shared`]; hand each to its consumer thread.
#[derive(Debug)]
pub struct Receivers {
    /// Renderer commands (the Python `update_queue`).
    pub commands: Receiver<Command>,
    /// Sounds to play (the Python `sound_queue`).  Dropping [`Shared`] ends the stream.
    pub sounds: Receiver<Sound>,
}

/// Live values the renderer publishes for `GET /renderer` (the Python `renderer_runtime` dict).
#[derive(Debug)]
pub struct RendererRuntime {
    values: Mutex<Map<String, Value>>,
}

impl Default for RendererRuntime {
    fn default() -> Self {
        let Value::Object(map) = json!({
            "backend": "starting",
            "info": "Renderer has not initialized yet.",
            "ui_scale": 1.0,
            "ui_scale_source": "not initialized",
            "fps": 0.0,
            "frame_ms": 0.0,
            "render_ms": 0.0,
            "objects": 0,
        }) else {
            unreachable!("literal object")
        };
        RendererRuntime {
            values: Mutex::new(map),
        }
    }
}

impl RendererRuntime {
    fn lock(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.values.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Sets one value (new keys such as `particles` or `virtual_screen` are appended).
    pub fn set(&self, key: &str, value: impl Into<Value>) {
        self.lock().insert(key.to_string(), value.into());
    }

    /// Sets several values at once.
    pub fn update<K: Into<String>, V: Into<Value>>(&self, pairs: impl IntoIterator<Item = (K, V)>) {
        let mut values = self.lock();
        for (key, value) in pairs {
            values.insert(key.into(), value.into());
        }
    }

    /// One value.
    pub fn get(&self, key: &str) -> Option<Value> {
        self.lock().get(key).cloned()
    }

    /// Body of `GET /renderer`.
    pub fn snapshot(&self) -> Value {
        Value::Object(self.lock().clone())
    }

    /// Current UI scale (1.0 when not set).
    pub fn ui_scale(&self) -> f64 {
        self.get("ui_scale")
            .and_then(|v| pyval::to_float(&v).ok())
            .unwrap_or(1.0)
    }

    /// Body of `GET /scale`.
    pub fn scale_json(&self) -> Value {
        let source = self
            .get("ui_scale_source")
            .map_or_else(|| "unknown".to_string(), |v| pyval::to_str(&v));
        scale_info(self.ui_scale(), &source)
    }
}

/// Result of [`Shared::queue_overlay_alert`].
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedAlert {
    /// Generation of this alert.
    pub generation: u64,
    /// Lifetime in seconds; when `> 0` the caller must arm a timer that calls
    /// [`Shared::expire_overlay_alert`] with `generation` (older timers may simply be left running).
    pub duration: f64,
}

impl QueuedAlert {
    /// The `202` body: `{"queued": true, "generation": g, "duration": d}`.
    pub fn to_json(&self) -> Value {
        json!({"queued": true, "generation": self.generation, "duration": self.duration})
    }
}

#[derive(Debug, Default)]
struct Layers {
    horizontal: HorizontalState,
    pixel_map: PixelMapState,
}

/// State shared between the HTTP server, the renderer and the sound thread.
#[derive(Debug)]
pub struct Shared {
    /// Position, metrics, events, profiles, integrations, mirrored overlay layers.
    pub runtime: RuntimeState,
    /// Visible chat bubbles.
    pub chat: ChatStore,
    /// Metrics published by the renderer.
    pub renderer: RendererRuntime,
    layers: Mutex<Layers>,
    visualizer: Mutex<VisualizerState>,
    frames: FrameMailbox,
    commands: Sender<Command>,
    sounds: Sender<Sound>,
    alert_lock: Mutex<()>,
    alert_generation: AtomicU64,
    sound_available: AtomicBool,
}

impl Shared {
    /// Creates the shared state around a profile store, plus the receivers for the render and sound threads.
    pub fn new(profiles: ProfileStore) -> (Arc<Shared>, Receivers) {
        let (commands, command_rx) = channel();
        let (sounds, sound_rx) = channel();
        let shared = Shared {
            runtime: RuntimeState::new(Arc::new(profiles)),
            chat: ChatStore::new(),
            renderer: RendererRuntime::default(),
            layers: Mutex::new(Layers::default()),
            visualizer: Mutex::new(VisualizerState::default()),
            frames: FrameMailbox::new(),
            commands,
            sounds,
            alert_lock: Mutex::new(()),
            alert_generation: AtomicU64::new(0),
            sound_available: AtomicBool::new(true),
        };
        (
            Arc::new(shared),
            Receivers {
                commands: command_rx,
                sounds: sound_rx,
            },
        )
    }

    /// The profile store (also reachable as `runtime.profiles`).
    pub fn profiles(&self) -> Arc<ProfileStore> {
        self.runtime.profiles.clone()
    }

    fn layers(&self) -> MutexGuard<'_, Layers> {
        self.layers.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Sends a command to the renderer; `false` when the renderer is gone.
    pub fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok()
    }

    /// Tells whether sound playback exists (the Python code only had it on Windows).  When `false`,
    /// `POST /sound` and sounds inside `/overlay` are refused with the Python message.
    pub fn set_sound_available(&self, available: bool) {
        self.sound_available.store(available, Ordering::Relaxed);
    }

    /// See [`Shared::set_sound_available`].
    pub fn sound_available(&self) -> bool {
        self.sound_available.load(Ordering::Relaxed)
    }

    // ---- ring ------------------------------------------------------------------------------------------------------

    /// `POST /update`: validate and queue a ring update; returns it for the `{"queued": ...}` reply.
    pub fn queue_update(&self, payload: &Value) -> Result<RingUpdate> {
        let update = normalize_update_payload(payload)?;
        self.send(Command::Update(update.clone()));
        Ok(update)
    }

    /// `POST /scale` after validation/saving: ask the renderer to apply a new scale.
    pub fn queue_scale(&self, scale: f64, source: &str) -> Result<()> {
        if !scale.is_finite() || !(MIN_UI_SCALE..=MAX_UI_SCALE).contains(&scale) {
            return Err(Error::new(format!(
                "Overlay scale must be between {MIN_UI_SCALE:.2} and {MAX_UI_SCALE:.2}."
            )));
        }
        self.send(Command::Scale {
            scale,
            source: source.to_string(),
        });
        Ok(())
    }

    /// `POST /shutdown`.
    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
    }

    // ---- toast and sound -------------------------------------------------------------------------------------------

    /// `POST /v1/toast`: validate and queue a notification card.  `now_hhmm` is the local `HH:MM`
    /// (falls back to UTC).
    pub fn queue_toast(&self, payload: &Value, now_hhmm: Option<&str>) -> Result<Toast> {
        let toast = normalize_toast(payload, &preset_names(), now_hhmm)?;
        self.send(Command::Alert(toast.clone()));
        Ok(toast)
    }

    /// `POST /sound`: validate and queue a sound for the sound thread.
    pub fn queue_sound(&self, payload: &Value) -> Result<Sound> {
        if !self.sound_available() {
            return Err(Error::new(
                "Sound playback is available only in the Windows application.",
            ));
        }
        let sound = normalize_sound_payload(payload)?;
        let _ = self.sounds.send(sound.clone());
        Ok(sound)
    }

    /// Queues an already validated sound (e.g. the preset of a toast, played by the renderer).
    pub fn play_sound(&self, sound: Sound) {
        let _ = self.sounds.send(sound);
    }

    // ---- horizontal text and pixel map -----------------------------------------------------------------------------

    /// Current horizontal-text state.
    pub fn horizontal(&self) -> HorizontalState {
        self.layers().horizontal.clone()
    }

    /// Current pixel-map state.
    pub fn pixel_map(&self) -> PixelMapState {
        self.layers().pixel_map.clone()
    }

    /// `POST /horizontal`: validate against the stored state, store, queue; returns the new state.
    pub fn set_horizontal(&self, payload: &Value) -> Result<HorizontalState> {
        let mut layers = self.layers();
        let updated = normalize_horizontal_payload(payload, &layers.horizontal)?;
        layers.horizontal = updated.clone();
        self.send(Command::Horizontal(updated.clone()));
        Ok(updated)
    }

    /// `POST /pixel-map`: validate against the stored state, store, queue; returns the new state.
    pub fn set_pixel_map(&self, payload: &Value) -> Result<PixelMapState> {
        let mut layers = self.layers();
        let updated = normalize_pixel_map_payload(payload, &layers.pixel_map)?;
        layers.pixel_map = updated.clone();
        self.send(Command::PixelMap(updated.clone()));
        Ok(updated)
    }

    // ---- combined alert --------------------------------------------------------------------------------------------

    /// Generation of the newest combined alert (0 before the first).
    pub fn alert_generation(&self) -> u64 {
        self.alert_generation.load(Ordering::SeqCst)
    }

    /// `POST /overlay`: validates the body as one unit, stores the new horizontal/pixel-map states, bumps
    /// the generation, queues the alert and its sound.  The caller arms the expiry timer (see [`QueuedAlert`]).
    pub fn queue_overlay_alert(&self, payload: &Value) -> Result<QueuedAlert> {
        let _serial = self.alert_lock.lock().unwrap_or_else(|p| p.into_inner());
        let spec = {
            let mut layers = self.layers();
            let spec = normalize_overlay_alert(
                payload,
                &layers.horizontal,
                &layers.pixel_map,
                self.sound_available(),
            )?;
            layers.horizontal = spec.horizontal.clone();
            layers.pixel_map = spec.pixel_map.clone();
            spec
        };
        let generation = self.alert_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.send(Command::OverlayAlert {
            generation,
            ring: spec.ring,
            horizontal: spec.horizontal,
            pixel_map: spec.pixel_map,
        });
        if let Some(sound) = spec.sound {
            let _ = self.sounds.send(sound);
        }
        Ok(QueuedAlert {
            generation,
            duration: spec.duration,
        })
    }

    /// Timer callback: queues [`Command::OverlayClear`] only if `generation` is still the newest alert.
    /// Returns whether it did.
    pub fn expire_overlay_alert(&self, generation: u64) -> bool {
        let _serial = self.alert_lock.lock().unwrap_or_else(|p| p.into_inner());
        if generation != self.alert_generation() {
            return false;
        }
        self.send(Command::OverlayClear { generation })
    }

    /// What the renderer does when an [`Command::OverlayClear`] applies: hide the horizontal text and clear
    /// the pixel map in the shared states.  Returns the new states.
    pub fn clear_overlay_layers(&self) -> (HorizontalState, PixelMapState) {
        let mut layers = self.layers();
        if let Ok(next) =
            normalize_horizontal_payload(&json!({"visible": false}), &layers.horizontal)
        {
            layers.horizontal = next;
        }
        if let Ok(next) = normalize_pixel_map_payload(&json!({"clear": true}), &layers.pixel_map) {
            layers.pixel_map = next;
        }
        (layers.horizontal.clone(), layers.pixel_map.clone())
    }

    // ---- visualizer ------------------------------------------------------------------------------------------------

    /// Current visualizer state (`GET /visualizer`).
    pub fn visualizer(&self) -> VisualizerState {
        self.visualizer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// `POST /visualizer/frame`: validate, store as state, and put it in the one-slot mailbox (an unread older
    /// frame is dropped).  Returns `{"queued": true, "columns": n, "visible": bool}`.
    pub fn queue_visualizer_frame(&self, payload: &Value) -> Result<Value> {
        let mut state = self.visualizer.lock().unwrap_or_else(|p| p.into_inner());
        let updated = normalize_visualizer_payload(payload, Some(&state))?;
        *state = updated.clone();
        let reply =
            json!({"queued": true, "columns": updated.levels.len(), "visible": updated.visible});
        self.frames.put(updated);
        Ok(reply)
    }

    /// `POST /addon-icons`: validate and hand over to the renderer.
    pub fn set_addon_icons(&self, payload: &Value) -> Result<Value> {
        let icons = crate::visual::normalize_icons_payload(payload)?;
        let reply = json!({"queued": true, "icons": icons.items.len(), "visible": icons.visible});
        self.send(Command::Icons(icons));
        Ok(reply)
    }

    /// `POST /visualizer/stop`.
    pub fn stop_visualizer(&self) -> Result<Value> {
        self.queue_visualizer_frame(&json!({"visible": false, "levels": []}))
    }

    /// The newest frame not yet taken by the renderer.
    pub fn take_visualizer_frame(&self) -> Option<VisualizerState> {
        self.frames.take()
    }

    // ---- chat ------------------------------------------------------------------------------------------------------

    /// `POST /chat`: validate, store, tell the renderer; returns the `202` body.
    pub fn enqueue_chat(&self, payload: &Value) -> Result<Value> {
        let reply = self.chat.enqueue(payload)?;
        self.send(Command::ChatRefresh);
        Ok(reply)
    }

    /// `POST /chat/clear`.
    pub fn clear_chat(&self) {
        self.chat.clear();
        self.send(Command::ChatClear);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn shared() -> (Arc<Shared>, Receivers, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rr-core-shared-{}", crate::util::uuid4_hex()));
        let (shared, rx) = Shared::new(ProfileStore::new(dir.join("profiles.json")));
        shared.runtime.set_native_bridge(None);
        (shared, rx, dir)
    }

    fn drain(rx: &Receivers) -> Vec<Command> {
        rx.commands.try_iter().collect()
    }

    #[test]
    fn update_and_scale_and_shutdown_commands() {
        let (s, rx, dir) = shared();
        assert!(s.queue_update(&json!({})).is_err());
        assert!(drain(&rx).is_empty(), "invalid input queues nothing");
        let update = s
            .queue_update(&json!({"text": "hi", "visible": true}))
            .unwrap();
        assert_eq!(update.text.as_deref(), Some("hi"));
        s.queue_scale(1.5, "saved browser setting").unwrap();
        assert!(s.queue_scale(3.0, "x").is_err());
        s.shutdown();
        let commands = drain(&rx);
        assert_eq!(commands.len(), 3);
        assert!(matches!(&commands[0], Command::Update(u) if u.visible == Some(true)));
        assert_eq!(
            commands[1],
            Command::Scale {
                scale: 1.5,
                source: "saved browser setting".into()
            }
        );
        assert_eq!(commands[2], Command::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn horizontal_and_pixel_map_state_and_commands() {
        let (s, rx, dir) = shared();
        assert_eq!(s.horizontal(), HorizontalState::default());
        let h = s
            .set_horizontal(&json!({"text": "abc", "visible": true}))
            .unwrap();
        assert_eq!(s.horizontal(), h);
        assert!(s.set_horizontal(&json!({"offset_x": 5000})).is_err());
        assert_eq!(s.horizontal(), h, "a refused update leaves the state alone");
        let p = s.set_pixel_map(&json!({"clear": true})).unwrap();
        assert!(p.rows.is_empty());
        assert_eq!(s.pixel_map(), p);
        let commands = drain(&rx);
        assert_eq!(commands, vec![Command::Horizontal(h), Command::PixelMap(p)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn overlay_alert_generation_and_expiry() {
        let (s, rx, dir) = shared();
        let first = s
            .queue_overlay_alert(
                &json!({"duration": 2, "horizontal": {"text": "A", "visible": true}}),
            )
            .unwrap();
        let second = s.queue_overlay_alert(&json!({"horizontal": {"text": "B", "visible": true}, "sound": {"preset": "chime"}})).unwrap();
        assert_eq!(
            (first.generation, second.generation, s.alert_generation()),
            (1, 2, 2)
        );
        assert_eq!(
            second.to_json(),
            json!({"queued": true, "generation": 2, "duration": 6.0})
        );
        assert_eq!(first.to_json()["duration"], 2.0);
        assert_eq!(s.horizontal().text, "B");
        assert!(
            !s.expire_overlay_alert(1),
            "an older alert's timer must not hide the newer alert"
        );
        assert!(s.expire_overlay_alert(2));
        let commands = drain(&rx);
        assert_eq!(commands.len(), 3);
        assert!(matches!(
            &commands[0],
            Command::OverlayAlert { generation: 1, .. }
        ));
        assert!(
            matches!(&commands[1], Command::OverlayAlert { generation: 2, horizontal, .. } if horizontal.text == "B")
        );
        assert_eq!(commands[2], Command::OverlayClear { generation: 2 });
        assert_eq!(rx.sounds.try_iter().count(), 1);
        let (h, p) = s.clear_overlay_layers();
        assert!(!h.visible && h.text == "B");
        assert!(p.rows.is_empty() && !p.visible);
        assert_eq!(s.horizontal(), h);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_overlay_alert_changes_nothing() {
        let (s, rx, dir) = shared();
        let before = s.horizontal();
        assert!(s
            .queue_overlay_alert(
                &json!({"horizontal": {"text": "x", "visible": true}, "pixel_map": {"rows": ["Q"]}})
            )
            .is_err());
        assert_eq!(s.horizontal(), before);
        assert_eq!(s.alert_generation(), 0);
        assert!(drain(&rx).is_empty());
        s.set_sound_available(false);
        let e = s
            .queue_overlay_alert(&json!({"sound": {"preset": "chime"}}))
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "Sound playback is available only in the Windows application."
        );
        assert_eq!(
            s.queue_sound(&json!({"preset": "chime"}))
                .unwrap_err()
                .to_string(),
            "Sound playback is available only in the Windows application."
        );
        s.set_sound_available(true);
        let sound = s.queue_sound(&json!({"preset": "chime"})).unwrap();
        assert_eq!(
            rx.sounds.recv_timeout(Duration::from_secs(1)).unwrap(),
            sound
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn toast_commands() {
        let (s, rx, dir) = shared();
        let toast = s
            .queue_toast(&json!({"title": "Stretch"}), Some("09:05"))
            .unwrap();
        assert_eq!(toast.time, "09:05");
        assert_eq!(toast.queued_json()["queued"], true);
        assert_eq!(toast.queued_json()["title"], "Stretch");
        assert_eq!(drain(&rx), vec![Command::Alert(toast)]);
        assert!(s
            .queue_toast(&json!({"title": "x", "sound": "siren"}), None)
            .is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn visualizer_frames_coalesce_and_state_accumulates() {
        let (s, _rx, dir) = shared();
        for i in 1..=5 {
            let reply = s
                .queue_visualizer_frame(&json!({"levels": [f64::from(i) / 10.0, 0.0]}))
                .unwrap();
            assert_eq!(
                reply,
                json!({"queued": true, "columns": 2, "visible": true})
            );
        }
        assert_eq!(s.take_visualizer_frame().unwrap().levels, [0.5, 0.0]);
        assert!(s.take_visualizer_frame().is_none());
        assert_eq!(s.visualizer().levels, [0.5, 0.0]);
        assert!(s.queue_visualizer_frame(&json!({"levels": [2]})).is_err());
        assert!(
            s.take_visualizer_frame().is_none(),
            "invalid frames are not queued"
        );
        let reply = s.stop_visualizer().unwrap();
        assert_eq!(
            reply,
            json!({"queued": true, "columns": 0, "visible": false})
        );
        let frame = s.take_visualizer_frame().unwrap();
        assert!(frame.levels.is_empty() && !frame.visible);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chat_commands() {
        let (s, rx, dir) = shared();
        let reply = s
            .enqueue_chat(&json!({"username": "a", "message": "hi"}))
            .unwrap();
        assert_eq!(reply["queued"], true);
        assert!(s.enqueue_chat(&json!({"username": "a"})).is_err());
        s.clear_chat();
        assert_eq!(drain(&rx), vec![Command::ChatRefresh, Command::ChatClear]);
        assert!(s.chat.active().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn renderer_runtime_defaults_and_updates() {
        let (s, _rx, dir) = shared();
        let snap = s.renderer.snapshot();
        let keys: Vec<&String> = snap.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "backend",
                "info",
                "ui_scale",
                "ui_scale_source",
                "fps",
                "frame_ms",
                "render_ms",
                "objects"
            ]
        );
        assert_eq!(
            s.renderer.scale_json()["ui_scale_source"],
            "not initialized"
        );
        s.renderer.update([
            ("backend", json!("software")),
            ("ui_scale", json!(1.25)),
            ("particles", json!(12)),
        ]);
        assert_eq!(s.renderer.ui_scale(), 1.25);
        assert_eq!(s.renderer.get("particles"), Some(json!(12)));
        s.renderer.set("fps", 59.9);
        assert_eq!(s.renderer.snapshot()["fps"], 59.9);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commands_survive_a_dropped_renderer() {
        let (s, rx, dir) = shared();
        drop(rx);
        assert!(!s.send(Command::Shutdown));
        s.queue_update(&json!({"text": "still works"})).unwrap();
        s.enqueue_chat(&json!({"username": "a", "message": "x"}))
            .unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shared_is_usable_from_many_threads() {
        let (s, rx, dir) = shared();
        let handles: Vec<_> = (0..4)
            .map(|t| {
                let s = s.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        s.queue_overlay_alert(&json!({"duration": 0, "horizontal": {"text": format!("{t}-{i}"), "visible": true}})).unwrap();
                        s.queue_visualizer_frame(&json!({"levels": [0.5]})).unwrap();
                        s.enqueue_chat(&json!({"username": "u", "message": "m"})).unwrap();
                        s.runtime.snapshot();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(s.alert_generation(), 100);
        let alerts: Vec<u64> = drain(&rx)
            .iter()
            .filter_map(|c| {
                if let Command::OverlayAlert { generation, .. } = c {
                    Some(*generation)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            alerts,
            (1..=100).collect::<Vec<_>>(),
            "commands arrive in generation order"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shared_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Shared>();
    }
}
