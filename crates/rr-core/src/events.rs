//! Priority-aware notification arbitration for integrations (`/v1/events`).
//!
//! A notification either owns all the layers it asks for or none of them.  A higher-priority event may
//! pre-empt lower-priority owners.  A source can only clear its own active/queued events.

use crate::pyval;
use crate::util::{is_hex_color_3_or_6, now_secs, uuid4};
use crate::{Error, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Priority names, lowest first.
pub const PRIORITIES: [&str; 4] = ["low", "normal", "high", "critical"];

fn rank(priority: &str) -> usize {
    PRIORITIES.iter().position(|p| *p == priority).unwrap_or(1)
}

/// Layers an event occupies when the request names none.
pub fn default_layers() -> Map<String, Value> {
    let mut layers = Map::new();
    for (name, on) in [
        ("ring", true),
        ("horizontal", false),
        ("pixel", false),
        ("particles", true),
        ("toast", true),
    ] {
        layers.insert(name.into(), Value::Bool(on));
    }
    layers
}

/// A submitted event (public fields only; the expiry deadline is private).
#[derive(Debug, Clone, Serialize)]
pub struct RingEvent {
    /// Random UUID.
    pub event_id: String,
    /// Owner of the event.
    pub source_id: String,
    /// Short event name (at most 100 characters).
    pub name: String,
    /// `low`, `normal`, `high` or `critical`.
    pub priority: String,
    /// Layers that are on (`name -> true`), in request order.
    pub layers: Map<String, Value>,
    /// Seconds (0.1..=300).
    pub duration: f64,
    /// Display text (at most 500 characters).
    pub text: String,
    /// Optional sound id (at most 80 characters).
    pub sound: Option<String>,
    /// Optional `#RGB` / `#RRGGBB`.
    pub color: Option<String>,
    /// Wall-clock creation time (Unix seconds).
    pub created_at: f64,
    /// Wall-clock expiry time (Unix seconds).
    pub expires_at: f64,
    #[serde(skip)]
    deadline: Option<Instant>,
}

impl RingEvent {
    /// JSON form served by `/v1/state`.
    pub fn public(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    fn layer_names(&self) -> impl Iterator<Item = &String> {
        self.layers.keys()
    }

    fn expired(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|d| d <= now)
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// Active events in activation order.
    active: Vec<RingEvent>,
    queue: Vec<RingEvent>,
    /// layer -> event id, in the order the layers were taken.
    owners: Vec<(String, String)>,
    dropped: u64,
}

impl Inner {
    fn conflicts(&self, event: &RingEvent) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for layer in event.layer_names() {
            if let Some((_, owner)) = self.owners.iter().find(|(l, _)| l == layer) {
                if self.active.iter().any(|e| &e.event_id == owner) && !ids.contains(owner) {
                    ids.push(owner.clone());
                }
            }
        }
        ids
    }

    fn can_activate(&self, event: &RingEvent) -> bool {
        let r = rank(&event.priority);
        self.conflicts(event)
            .iter()
            .filter_map(|id| self.active.iter().find(|e| &e.event_id == id))
            .all(|owner| r > rank(&owner.priority))
    }

    fn activate(&mut self, event: RingEvent) {
        for id in self.conflicts(&event) {
            self.remove_active(&id);
        }
        for layer in event.layer_names() {
            self.owners.retain(|(l, _)| l != layer);
            self.owners.push((layer.clone(), event.event_id.clone()));
        }
        self.active.push(event);
    }

    fn remove_active(&mut self, event_id: &str) {
        if let Some(index) = self.active.iter().position(|e| e.event_id == event_id) {
            self.active.remove(index);
            self.owners.retain(|(_, owner)| owner != event_id);
        }
    }

    fn sort_queue(&mut self) {
        self.queue.sort_by(|a, b| {
            rank(&b.priority).cmp(&rank(&a.priority)).then(
                a.created_at
                    .partial_cmp(&b.created_at)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
        });
    }

    fn expire(&mut self, now: Instant) {
        let gone: Vec<String> = self
            .active
            .iter()
            .filter(|e| e.expired(now))
            .map(|e| e.event_id.clone())
            .collect();
        for id in gone {
            self.remove_active(&id);
        }
        self.queue.retain(|e| !e.expired(now));
        self.promote();
    }

    fn promote(&mut self) {
        while let Some(index) = self.queue.iter().position(|e| self.can_activate(e)) {
            let event = self.queue.remove(index);
            self.activate(event);
        }
    }
}

/// Thread-safe event arbiter.
#[derive(Debug)]
pub struct EventManager {
    max_queue: usize,
    inner: Mutex<Inner>,
    last_event_at: Mutex<Option<f64>>,
}

impl Default for EventManager {
    fn default() -> Self {
        Self::new(128)
    }
}

impl EventManager {
    /// Creates a manager whose waiting queue holds at most `max_queue` events (at least 1).
    pub fn new(max_queue: usize) -> Self {
        EventManager {
            max_queue: max_queue.max(1),
            inner: Mutex::new(Inner::default()),
            last_event_at: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Validates and submits an event.  Returns `{"status": "active"|"queued"|"dropped", "event_id", "queue_length"}`.
    pub fn submit(&self, payload: &Value) -> Result<Value> {
        let event = build_event(payload, Instant::now(), now_secs())?;
        let now = Instant::now();
        let mut inner = self.lock();
        inner.expire(now);
        let event_id = event.event_id.clone();
        let created = event.created_at;
        let status = if inner.can_activate(&event) {
            inner.activate(event);
            "active"
        } else if inner.queue.len() < self.max_queue {
            inner.queue.push(event);
            inner.sort_queue();
            "queued"
        } else {
            inner.dropped += 1;
            "dropped"
        };
        let queue_length = inner.queue.len();
        drop(inner);
        *self.last_event_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(created);
        Ok(json!({"status": status, "event_id": event_id, "queue_length": queue_length}))
    }

    /// Removes the active and queued events of one source.  Returns `{"active_cleared", "queued_cleared"}`.
    pub fn clear_source(&self, source_id: &str) -> Value {
        let mut inner = self.lock();
        let ids: Vec<String> = inner
            .active
            .iter()
            .filter(|e| e.source_id == source_id)
            .map(|e| e.event_id.clone())
            .collect();
        for id in &ids {
            inner.remove_active(id);
        }
        let before = inner.queue.len();
        inner.queue.retain(|e| e.source_id != source_id);
        let queued = before - inner.queue.len();
        inner.promote();
        json!({"active_cleared": ids.len(), "queued_cleared": queued})
    }

    /// Current state: `active` (highest priority first), `queue_length`, `queued`, `owned_layers`, `dropped_events`.
    pub fn snapshot(&self) -> Value {
        let mut inner = self.lock();
        inner.expire(Instant::now());
        let mut active: Vec<&RingEvent> = inner.active.iter().collect();
        active.sort_by_key(|e| std::cmp::Reverse(rank(&e.priority)));
        let mut owned = Map::new();
        for (layer, owner) in &inner.owners {
            owned.insert(layer.clone(), Value::String(owner.clone()));
        }
        json!({
            "active": active.iter().map(|e| e.public()).collect::<Vec<_>>(),
            "queue_length": inner.queue.len(),
            "queued": inner.queue.iter().map(RingEvent::public).collect::<Vec<_>>(),
            "owned_layers": owned,
            "dropped_events": inner.dropped,
        })
    }

    /// Wall-clock time of the last submitted event (Unix seconds), if any.
    pub fn last_event_at(&self) -> Option<f64> {
        *self.last_event_at.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn build_event(payload: &Value, now_mono: Instant, now_wall: f64) -> Result<RingEvent> {
    let Some(map) = payload.as_object() else {
        return Err(Error::new("Event payload must be a JSON object"));
    };
    let text_of = |key: &str, default: &str| {
        map.get(key)
            .map_or_else(|| default.to_string(), pyval::to_str)
    };

    let source_id = text_of("source_id", "").trim().to_string();
    if source_id.is_empty() {
        return Err(Error::new("source_id is required"));
    }
    let name_raw = text_of("event", "notification").trim().to_string();
    let name_full = if name_raw.is_empty() {
        "notification".to_string()
    } else {
        name_raw
    };
    let priority = text_of("priority", "normal").to_lowercase();
    if !PRIORITIES.contains(&priority.as_str()) {
        return Err(Error::new(format!(
            "priority must be one of: {}",
            PRIORITIES.join(", ")
        )));
    }

    let layers = match map.get("layers") {
        None => default_layers(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return Err(Error::new("layers must be an object")),
    };
    let mut layers: Map<String, Value> = layers
        .into_iter()
        .filter(|(_, v)| pyval::truthy(v))
        .map(|(k, _)| (k, Value::Bool(true)))
        .collect();
    if layers.is_empty() {
        layers.insert("toast".into(), Value::Bool(true));
    }

    let duration = match map.get("duration") {
        None => 5.0,
        Some(v) => pyval::to_float(v).map_err(Error::new)?,
    };
    if !(0.1..=300.0).contains(&duration) {
        return Err(Error::new("duration must be between 0.1 and 300 seconds"));
    }
    let text = match map.get("text") {
        None => pyval::truncate_chars(&name_full, 500),
        Some(v) => pyval::truncate_chars(&pyval::to_str(v), 500),
    };
    let sound = match map.get("sound") {
        None | Some(Value::Null) => None,
        Some(v) => Some(pyval::truncate_chars(&pyval::to_str(v), 80)),
    };
    let color = match map.get("color") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let color = pyval::to_str(v);
            if !is_hex_color_3_or_6(&color) {
                return Err(Error::new("color must be a hex color such as #8b5cf6"));
            }
            Some(color)
        }
    };
    Ok(RingEvent {
        event_id: uuid4(),
        source_id,
        name: pyval::truncate_chars(&name_full, 100),
        priority,
        layers,
        duration,
        text,
        sound,
        color,
        created_at: now_wall,
        expires_at: now_wall + duration,
        deadline: Some(now_mono + Duration::from_secs_f64(duration)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;

    fn event(source: &str, name: &str, priority: &str, layers: Value, duration: f64) -> Value {
        json!({"source_id": source, "event": name, "priority": priority, "layers": layers, "duration": duration, "text": name})
    }
    fn simple(source: &str, name: &str) -> Value {
        event(source, name, "normal", json!({"ring": true}), 5.0)
    }
    fn status(v: &Value) -> &str {
        v["status"].as_str().unwrap()
    }

    #[test]
    fn conflicting_notifications_queue() {
        let m = EventManager::default();
        let first = m.submit(&simple("reminders", "reminder")).unwrap();
        let second = m.submit(&simple("twitch", "raid")).unwrap();
        assert_eq!(status(&first), "active");
        assert_eq!(status(&second), "queued");
        assert_eq!(second["queue_length"], 1);
        assert_eq!(m.snapshot()["active"][0]["source_id"], "reminders");
    }

    #[test]
    fn critical_event_preempts_lower_priority_owner() {
        let m = EventManager::default();
        m.submit(&event(
            "reminders",
            "reminder",
            "low",
            json!({"ring": true}),
            5.0,
        ))
        .unwrap();
        let mut payload = event("twitch", "raid", "critical", json!({"ring": true}), 5.0);
        payload["color"] = json!("#a855f7");
        let result = m.submit(&payload).unwrap();
        assert_eq!(status(&result), "active");
        let snap = m.snapshot();
        assert_eq!(snap["active"].as_array().unwrap().len(), 1);
        assert_eq!(snap["active"][0]["source_id"], "twitch");
        assert_eq!(snap["active"][0]["color"], "#a855f7");
    }

    #[test]
    fn equal_priority_does_not_preempt() {
        let m = EventManager::default();
        m.submit(&event("a", "a", "high", json!({"ring": true}), 5.0))
            .unwrap();
        assert_eq!(
            status(
                &m.submit(&event("b", "b", "high", json!({"ring": true}), 5.0))
                    .unwrap()
            ),
            "queued"
        );
    }

    #[test]
    fn independent_layers_can_run_at_once() {
        let m = EventManager::default();
        m.submit(&event("one", "ring", "normal", json!({"ring": true}), 5.0))
            .unwrap();
        let result = m
            .submit(&event(
                "two",
                "toast",
                "normal",
                json!({"toast": true}),
                5.0,
            ))
            .unwrap();
        assert_eq!(status(&result), "active");
        assert_eq!(m.snapshot()["active"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn source_clear_does_not_clear_other_sources() {
        let m = EventManager::default();
        m.submit(&event("one", "one", "normal", json!({"ring": true}), 5.0))
            .unwrap();
        m.submit(&event("two", "two", "normal", json!({"toast": true}), 5.0))
            .unwrap();
        let cleared = m.clear_source("one");
        assert_eq!(cleared["active_cleared"], 1);
        let snap = m.snapshot();
        let sources: Vec<&str> = snap["active"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["source_id"].as_str().unwrap())
            .collect();
        assert_eq!(sources, ["two"]);
    }

    #[test]
    fn clearing_a_source_promotes_the_queue() {
        let m = EventManager::default();
        m.submit(&simple("one", "owner")).unwrap();
        m.submit(&simple("two", "waiting")).unwrap();
        m.submit(&simple("one", "also waiting")).unwrap();
        let cleared = m.clear_source("one");
        assert_eq!(
            (
                cleared["active_cleared"].as_u64(),
                cleared["queued_cleared"].as_u64()
            ),
            (Some(1), Some(1))
        );
        let snap = m.snapshot();
        assert_eq!(snap["active"][0]["source_id"], "two");
        assert_eq!(snap["queue_length"], 0);
    }

    #[test]
    fn expired_queued_events_are_not_promoted() {
        let m = EventManager::default();
        m.submit(&event("one", "owner", "normal", json!({"ring": true}), 1.0))
            .unwrap();
        m.submit(&event("two", "short", "normal", json!({"ring": true}), 0.1))
            .unwrap();
        sleep(Duration::from_millis(150));
        let snap = m.snapshot();
        let sources: Vec<&str> = snap["active"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["source_id"].as_str().unwrap())
            .collect();
        assert_eq!(sources, ["one"]);
        assert_eq!(snap["queue_length"], 0);
    }

    #[test]
    fn expiry_promotes_the_next_waiting_event() {
        let m = EventManager::default();
        m.submit(&event("one", "owner", "normal", json!({"ring": true}), 0.1))
            .unwrap();
        m.submit(&event("two", "next", "normal", json!({"ring": true}), 5.0))
            .unwrap();
        sleep(Duration::from_millis(150));
        assert_eq!(m.snapshot()["active"][0]["source_id"], "two");
    }

    #[test]
    fn queue_is_bounded_and_priority_ordered() {
        let m = EventManager::new(2);
        m.submit(&simple("a", "a")).unwrap();
        m.submit(&event("b", "b", "low", json!({"ring": true}), 5.0))
            .unwrap();
        m.submit(&event(
            "c",
            "c",
            "high",
            json!({"toast": true, "ring": true}),
            5.0,
        ))
        .unwrap(); // pre-empts a
        let third = m.submit(&simple("d", "d")).unwrap();
        let fourth = m.submit(&simple("e", "e")).unwrap();
        assert_eq!(status(&third), "queued");
        let snap = m.snapshot();
        assert_eq!(snap["queue_length"], 2);
        assert_eq!(status(&fourth), "dropped");
        assert_eq!(snap["dropped_events"], 1);
        let queued: Vec<&str> = snap["queued"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["source_id"].as_str().unwrap())
            .collect();
        assert_eq!(queued[0], "d", "normal before low");
    }

    #[test]
    fn defaults_and_public_shape() {
        let m = EventManager::default();
        m.submit(&json!({"source_id": " s ", "text": "hello"}))
            .unwrap();
        let snap = m.snapshot();
        let e = snap["active"][0].as_object().unwrap();
        let keys: Vec<&String> = e.keys().collect();
        assert_eq!(
            keys,
            [
                "event_id",
                "source_id",
                "name",
                "priority",
                "layers",
                "duration",
                "text",
                "sound",
                "color",
                "created_at",
                "expires_at"
            ]
        );
        assert_eq!(e["source_id"], "s");
        assert_eq!(e["name"], "notification");
        assert_eq!(e["priority"], "normal");
        assert_eq!(
            e["layers"],
            json!({"ring": true, "particles": true, "toast": true})
        );
        assert_eq!(e["duration"], 5.0);
        assert_eq!(e["sound"], Value::Null);
        assert!(
            (e["expires_at"].as_f64().unwrap() - e["created_at"].as_f64().unwrap() - 5.0).abs()
                < 1e-6
        );
        let keys: Vec<&String> = snap.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "active",
                "queue_length",
                "queued",
                "owned_layers",
                "dropped_events"
            ]
        );
        assert_eq!(
            snap["owned_layers"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["ring", "particles", "toast"]
        );
        assert!(m.last_event_at().is_some());
    }

    #[test]
    fn text_defaults_to_the_event_name_and_empty_layers_fall_back_to_toast() {
        let m = EventManager::default();
        m.submit(&json!({"source_id": "s", "event": "  Raid  ", "layers": {"ring": false, "x": 0, "y": ""}})).unwrap();
        let e = &m.snapshot()["active"][0];
        assert_eq!(e["name"], "Raid");
        assert_eq!(e["text"], "Raid");
        assert_eq!(e["layers"], json!({"toast": true}));
    }

    #[test]
    fn validation_errors() {
        let m = EventManager::default();
        let err = |v: Value| m.submit(&v).unwrap_err().to_string();
        assert_eq!(err(json!([])), "Event payload must be a JSON object");
        assert_eq!(err(json!({})), "source_id is required");
        assert_eq!(err(json!({"source_id": "  "})), "source_id is required");
        assert_eq!(
            err(json!({"source_id": "s", "priority": "urgent"})),
            "priority must be one of: low, normal, high, critical"
        );
        assert_eq!(
            err(json!({"source_id": "s", "layers": []})),
            "layers must be an object"
        );
        assert_eq!(
            err(json!({"source_id": "s", "layers": null})),
            "layers must be an object"
        );
        assert_eq!(
            err(json!({"source_id": "s", "duration": 0.05})),
            "duration must be between 0.1 and 300 seconds"
        );
        assert_eq!(
            err(json!({"source_id": "s", "duration": 301})),
            "duration must be between 0.1 and 300 seconds"
        );
        assert!(err(json!({"source_id": "s", "duration": "abc"}))
            .contains("could not convert string to float"));
        assert!(err(json!({"source_id": "s", "duration": null})).contains("NoneType"));
        assert_eq!(
            err(json!({"source_id": "s", "color": "red"})),
            "color must be a hex color such as #8b5cf6"
        );
        assert_eq!(
            err(json!({"source_id": "s", "color": "#12345"})),
            "color must be a hex color such as #8b5cf6"
        );
        assert_eq!(m.snapshot()["active"].as_array().unwrap().len(), 0);
        for ok in [
            json!({"source_id": "s", "color": "#abc"}),
            json!({"source_id": "s", "priority": "HIGH", "duration": "0.5"}),
            json!({"source_id": "s", "duration": 300}),
        ] {
            assert!(m.submit(&ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn long_and_unicode_fields_are_cut_by_characters() {
        let m = EventManager::default();
        m.submit(&json!({"source_id": "s", "event": "é".repeat(150), "text": "日".repeat(600), "sound": "ü".repeat(100)})).unwrap();
        let e = &m.snapshot()["active"][0];
        assert_eq!(e["name"].as_str().unwrap().chars().count(), 100);
        assert_eq!(e["text"].as_str().unwrap().chars().count(), 500);
        assert_eq!(e["sound"].as_str().unwrap().chars().count(), 80);
    }

    #[test]
    fn thread_safety_smoke() {
        let m = std::sync::Arc::new(EventManager::default());
        let handles: Vec<_> = (0..4)
            .map(|t| {
                let m = m.clone();
                std::thread::spawn(move || {
                    for i in 0..50 {
                        m.submit(&json!({"source_id": format!("s{t}"), "event": format!("e{i}"), "layers": {"ring": true}, "duration": 0.1})).unwrap();
                        m.snapshot();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let snap = m.snapshot();
        assert!(snap["active"].as_array().unwrap().len() <= 1);
    }
}
