//! Settings, and which OBS event becomes which Rubber Ring notification.

use rr_sdk::{setting_bool, setting_f64, setting_str};
use serde_json::{json, Map, Value};

#[derive(Clone)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    pub password: String,
    mic_input: String,
    duration: f64,
    sounds: bool,
    enabled: Map<String, Value>,
    styles: Map<String, Value>,
}

/// priority, seconds, colour, sound
fn default_style(event: &str) -> (&'static str, f64, &'static str, Option<&'static str>) {
    match event {
        "stream_started" => ("high", 8.0, "#9b59ff", Some("success")),
        "stream_stopped" => ("critical", 5.0, "#777b8f", Some("notification")),
        "recording_started" => ("normal", 5.0, "#ef4444", Some("success")),
        "recording_stopped" => ("high", 5.0, "#22c55e", Some("success")),
        "scene_changed" => ("low", 3.0, "#38bdf8", None),
        "mic_muted" => ("normal", 5.0, "#ef4444", Some("warning")),
        "mic_unmuted" => ("high", 4.0, "#22c55e", Some("success")),
        "replay_saved" => ("normal", 4.0, "#f59e0b", Some("success")),
        _ => ("critical", 10.0, "#ef4444", Some("warning")),
    }
}

/// The panel switch that turns an event off.
fn switch(event: &str) -> &'static str {
    match event {
        "recording_started" | "recording_stopped" => "notify_recording",
        "scene_changed" => "notify_scene_changes",
        "mic_muted" | "mic_unmuted" => "notify_microphone",
        "replay_saved" => "notify_replay_saves",
        _ => "notify_streaming",
    }
}

impl Settings {
    pub fn from(value: &Value) -> Settings {
        let object = |key: &str| match value.get(key) {
            Some(Value::Object(o)) => o.clone(),
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_default(),
            _ => Map::new(),
        };
        let mut enabled = object("enabled");
        for event in [
            "stream_started",
            "stream_stopped",
            "stream_error",
            "recording_started",
            "recording_stopped",
            "scene_changed",
            "mic_muted",
            "mic_unmuted",
            "replay_saved",
        ] {
            if value.get(switch(event)).is_some() {
                enabled.insert(
                    event.into(),
                    json!(setting_bool(value, switch(event), true)),
                );
            }
        }
        Settings {
            host: setting_str(value, "host", "127.0.0.1"),
            port: setting_f64(value, "port", 4455.0, 1.0, 65535.0) as u16,
            password: value
                .get("password")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            mic_input: setting_str(value, "mic_input", ""),
            duration: setting_f64(value, "duration", 5.0, 0.5, 60.0),
            sounds: setting_bool(value, "sounds", true),
            enabled,
            styles: object("event_styles"),
        }
    }

    /// The body for `POST /v1/events`, or `None` when this notification is switched off.
    fn notification(&self, event: &str, text: String) -> Option<Value> {
        if self.enabled.get(event) == Some(&Value::Bool(false)) {
            return None;
        }
        let (priority, seconds, color, sound) = default_style(event);
        // A style the user wrote replaces the built-in one for that event.
        let (priority, seconds, color, sound, layers) = match self.styles.get(event) {
            Some(Value::Object(style)) => (
                style
                    .get("priority")
                    .and_then(Value::as_str)
                    .unwrap_or(priority)
                    .to_string(),
                style
                    .get("duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.duration),
                style
                    .get("color")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                style.get("sound").cloned().unwrap_or_else(|| json!(sound)),
                style.get("layers").cloned(),
            ),
            _ => (
                priority.to_string(),
                seconds,
                Some(color.to_string()),
                json!(sound),
                None,
            ),
        };
        let mut payload = json!({
            "event": format!("obs.{event}"),
            "source_id": "obs-companion",
            "priority": priority,
            "layers": layers.unwrap_or_else(|| json!({"ring": true, "particles": true, "toast": true})),
            "duration": seconds.clamp(0.5, 60.0),
            "text": text,
            "sound": if self.sounds { sound } else { Value::Null },
        });
        if let Some(color) = color.filter(|c| !c.is_empty()) {
            payload["color"] = json!(color);
        }
        Some(payload)
    }

    /// The notification for an OBS event.
    pub fn for_event(&self, kind: &str, data: &Value) -> Option<Value> {
        // Only the finished states count: STARTING/STOPPING/PAUSED would announce everything twice.
        let state = data["outputState"].as_str().unwrap_or("");
        let started = state.ends_with("_STARTED");
        let stopped = state.ends_with("_STOPPED");
        match kind {
            "StreamStateChanged" if started => {
                self.notification("stream_started", "LIVE — OBS streaming started".into())
            }
            "StreamStateChanged" if stopped => {
                self.notification("stream_stopped", "OBS streaming stopped".into())
            }
            "StreamStateChanged" if state.ends_with("_RECONNECTING") => {
                self.notification("stream_error", "OBS stream is reconnecting".into())
            }
            "RecordStateChanged" if started => {
                self.notification("recording_started", "Recording started".into())
            }
            "RecordStateChanged" if stopped => {
                self.notification("recording_stopped", "Recording saved".into())
            }
            "CurrentProgramSceneChanged" => {
                let scene = data["sceneName"].as_str().unwrap_or("New scene");
                self.notification("scene_changed", format!("OBS scene: {scene}"))
            }
            "InputMuteStateChanged" => {
                let input = data["inputName"].as_str().unwrap_or("");
                if !self.mic_input.is_empty() && input != self.mic_input {
                    return None;
                }
                let muted = data["inputMuted"].as_bool().unwrap_or(false);
                let name = if input.is_empty() {
                    "Microphone"
                } else {
                    input
                };
                if muted {
                    self.notification("mic_muted", format!("{name} muted"))
                } else {
                    self.notification("mic_unmuted", format!("{name} unmuted"))
                }
            }
            "ReplayBufferSaved" => self.notification("replay_saved", "Replay buffer saved".into()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str) -> Value {
        json!({"outputState": format!("OBS_WEBSOCKET_OUTPUT_{name}")})
    }

    #[test]
    fn a_stream_is_announced_once() {
        let settings = Settings::from(&json!({}));
        assert!(settings
            .for_event("StreamStateChanged", &state("STARTING"))
            .is_none());
        let live = settings
            .for_event("StreamStateChanged", &state("STARTED"))
            .unwrap();
        assert_eq!(live["event"], "obs.stream_started");
        assert_eq!(live["duration"], 8.0);
        assert!(settings
            .for_event("StreamStateChanged", &state("STOPPING"))
            .is_none());
        assert!(settings
            .for_event("RecordStateChanged", &state("PAUSED"))
            .is_none());
    }

    #[test]
    fn switches_styles_and_the_microphone_filter_apply() {
        let settings = Settings::from(&json!({
            "notify_recording": false, "mic_input": "Mic", "sounds": false,
            "event_styles": {"mic_muted": {"color": "#010203", "duration": 99}},
        }));
        assert!(settings
            .for_event("RecordStateChanged", &state("STARTED"))
            .is_none());
        assert!(settings
            .for_event(
                "InputMuteStateChanged",
                &json!({"inputName": "Music", "inputMuted": true})
            )
            .is_none());
        let muted = settings
            .for_event(
                "InputMuteStateChanged",
                &json!({"inputName": "Mic", "inputMuted": true}),
            )
            .unwrap();
        assert_eq!(
            (muted["color"].as_str(), muted["duration"].as_f64()),
            (Some("#010203"), Some(60.0))
        );
        assert!(muted["sound"].is_null());
    }
}
