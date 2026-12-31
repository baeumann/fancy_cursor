//! Small client for the base's loopback API (port of `rubber_ring/client.py`): events, toast, position, chat,
//! visualizer frames, health.  Everything blocks for at most the client timeout; cursor positions are coalesced
//! on a worker thread so a fast pointer callback never waits for HTTP.

use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::http::{encode_component, Http};

/// Where the base listens unless `RUBBER_RING_BASE_URL` says otherwise.
pub const DEFAULT_API_URL: &str = "http://127.0.0.1:8765";

/// The base URL from `RUBBER_RING_BASE_URL`, else the default, without a trailing slash.
pub fn base_url_from_environment(api_url: Option<&str>) -> String {
    let url = api_url
        .map(str::to_owned)
        .filter(|u| !u.trim().is_empty())
        .or_else(|| {
            std::env::var("RUBBER_RING_BASE_URL")
                .ok()
                .filter(|u| !u.trim().is_empty())
        })
        .unwrap_or_else(|| DEFAULT_API_URL.to_owned());
    url.trim().trim_end_matches('/').to_owned()
}

/// Why a client call failed.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientError {
    /// No HTTP answer (base not running, timeout, broken connection).
    Unreachable(String),
    /// The base answered with an error status; `message` is its `error` text.
    Status { status: u16, message: String },
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Unreachable(why) => write!(f, "Rubber Ring is not reachable: {why}"),
            ClientError::Status { status, message } => {
                write!(f, "Rubber Ring answered {status}: {message}")
            }
        }
    }
}

impl std::error::Error for ClientError {}

/// A notification for `POST /v1/events`.
#[derive(Debug, Clone)]
pub struct Event {
    payload: Map<String, Value>,
}

impl Event {
    pub fn new(event: &str, source_id: &str) -> Event {
        let mut payload = Map::new();
        payload.insert("event".into(), json!(event));
        payload.insert("source_id".into(), json!(source_id));
        payload.insert("priority".into(), json!("normal"));
        payload.insert(
            "layers".into(),
            json!({"ring": true, "particles": true, "toast": true}),
        );
        payload.insert("duration".into(), json!(5));
        payload.insert("text".into(), json!(event));
        payload.insert("sound".into(), Value::Null);
        Event { payload }
    }

    pub fn priority(self, priority: &str) -> Event {
        self.with("priority", json!(priority))
    }

    pub fn layers(self, layers: Value) -> Event {
        self.with("layers", layers)
    }

    pub fn duration(self, seconds: f64) -> Event {
        self.with("duration", json!(seconds))
    }

    pub fn text(self, text: &str) -> Event {
        self.with("text", json!(text))
    }

    pub fn sound(self, sound: &str) -> Event {
        self.with("sound", json!(sound))
    }

    /// Any additional field of the events API.
    pub fn with(mut self, key: &str, value: Value) -> Event {
        self.payload.insert(key.into(), value);
        self
    }

    pub fn to_json(&self) -> Value {
        Value::Object(self.payload.clone())
    }
}

/// A notification card for `POST /v1/toast` (the base validates: title <= 80 chars, duration 1-60 s, `#RRGGBB`).
#[derive(Debug, Clone)]
pub struct Toast {
    payload: Map<String, Value>,
}

impl Toast {
    pub fn new(title: &str) -> Toast {
        let mut payload = Map::new();
        payload.insert("title".into(), json!(title));
        Toast { payload }
    }

    pub fn label(self, label: &str) -> Toast {
        self.with("label", json!(label))
    }

    /// `HH:MM`
    pub fn time(self, time: &str) -> Toast {
        self.with("time", json!(time))
    }

    /// A sound preset name or `none`.
    pub fn sound(self, sound: &str) -> Toast {
        self.with("sound", json!(sound))
    }

    pub fn duration(self, seconds: f64) -> Toast {
        self.with("duration", json!(seconds))
    }

    pub fn color(self, color: &str) -> Toast {
        self.with("color", json!(color))
    }

    pub fn with(mut self, key: &str, value: Value) -> Toast {
        self.payload.insert(key.into(), value);
        self
    }

    pub fn to_json(&self) -> Value {
        Value::Object(self.payload.clone())
    }
}

/// Cursor position for `POST /v1/position`.
#[derive(Debug, Clone, Default)]
pub struct Position {
    pub x: f64,
    pub y: f64,
    /// `"primary"` when empty.
    pub display: String,
    pub profile_id: Option<String>,
    pub buttons: Vec<String>,
}

impl Position {
    pub fn new(x: f64, y: f64) -> Position {
        Position {
            x,
            y,
            display: "primary".into(),
            ..Position::default()
        }
    }

    fn to_json(&self) -> Value {
        let mut value = json!({
            "x": self.x,
            "y": self.y,
            "display": if self.display.is_empty() { "primary" } else { self.display.as_str() },
            "buttons": self.buttons,
        });
        if let (Some(id), Some(map)) = (&self.profile_id, value.as_object_mut()) {
            map.insert("profile_id".into(), json!(id));
        }
        value
    }
}

/// The newest queued position; a newer one replaces an unsent older one.
struct PositionQueue {
    slot: Mutex<(Option<Value>, bool)>,
    wake: Condvar,
}

struct Inner {
    base_url: String,
    http: Http,
    timeout: Duration,
    positions: Mutex<Option<Arc<PositionQueue>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(guard) = self.positions.lock() {
            if let Some(queue) = guard.as_ref() {
                if let Ok(mut slot) = queue.slot.lock() {
                    slot.1 = true;
                }
                queue.wake.notify_all();
            }
        }
    }
}

/// Handle to the base's API.  Cheap to clone; clones share the position worker.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    pub fn new(base_url: impl AsRef<str>) -> Client {
        Client::with_timeout(base_url, Duration::from_secs(2))
    }

    pub fn with_timeout(base_url: impl AsRef<str>, timeout: Duration) -> Client {
        Client {
            inner: Arc::new(Inner {
                base_url: base_url.as_ref().trim().trim_end_matches('/').to_owned(),
                http: Http::new(),
                timeout,
                positions: Mutex::new(None),
            }),
        }
    }

    /// `RUBBER_RING_BASE_URL` or the default address.
    pub fn from_environment() -> Client {
        Client::new(base_url_from_environment(None))
    }

    pub fn base_url(&self) -> &str {
        &self.inner.base_url
    }

    /// Any route: returns the JSON body of a 2xx answer.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ClientError> {
        let url = format!("{}{}", self.inner.base_url, path);
        let reply = self
            .inner
            .http
            .call(method, &url, "", body, self.inner.timeout)
            .map_err(ClientError::Unreachable)?;
        if reply.ok() {
            Ok(reply.body)
        } else {
            Err(ClientError::Status {
                status: reply.status,
                message: reply.error_text(),
            })
        }
    }

    pub fn get_json(&self, path: &str) -> Result<Value, ClientError> {
        self.request("GET", path, None)
    }

    pub fn post_json(&self, path: &str, body: &Value) -> Result<Value, ClientError> {
        self.request("POST", path, Some(body))
    }

    /// `GET /v1/health`: `{status, api_version, addon_config_dir, ...}`.
    pub fn health(&self) -> Result<Value, ClientError> {
        self.get_json("/v1/health")
    }

    /// Block until `/v1/health` reports `status: ok` (the add-on may be started before the base).
    pub fn wait_for_health(&self, timeout: Duration) -> Result<Value, ClientError> {
        let deadline = Instant::now() + timeout;
        loop {
            let last = match self.health() {
                Ok(body) if body.get("status").and_then(Value::as_str) == Some("ok") => {
                    return Ok(body)
                }
                Ok(_) => ClientError::Unreachable("/v1/health did not report status=ok".into()),
                Err(error) => error,
            };
            if Instant::now() >= deadline {
                return Err(last);
            }
            thread::sleep(Duration::from_millis(250));
        }
    }

    pub fn send_event(&self, event: &Event) -> Result<Value, ClientError> {
        self.post_json("/v1/events", &event.to_json())
    }

    /// Remove the events one `source_id` published (only your own).
    pub fn clear_events(&self, source_id: &str) -> Result<Value, ClientError> {
        let path = format!("/v1/events?source_id={}", encode_component(source_id));
        self.request("DELETE", &path, None)
    }

    pub fn toast(&self, toast: &Toast) -> Result<Value, ClientError> {
        self.post_json("/v1/toast", &toast.to_json())
    }

    /// `POST /chat` with `{username, message, color, badges, duration, ...}`.
    pub fn chat(&self, message: &Value) -> Result<Value, ClientError> {
        self.post_json("/chat", message)
    }

    pub fn clear_chat(&self) -> Result<Value, ClientError> {
        self.post_json("/chat/clear", &json!({}))
    }

    /// `POST /visualizer/frame` with `{levels, rows, pixel_size, color, visible, ...}`.
    pub fn visualizer_frame(&self, frame: &Value) -> Result<Value, ClientError> {
        self.post_json("/visualizer/frame", frame)
    }

    pub fn visualizer_stop(&self) -> Result<Value, ClientError> {
        self.post_json("/visualizer/stop", &json!({"visible": false}))
    }

    /// Queue a cursor position and return at once; a worker thread sends the newest one (best effort).
    pub fn update_position(&self, position: &Position) {
        let queue = {
            let Ok(mut guard) = self.inner.positions.lock() else {
                return;
            };
            if guard.is_none() {
                let queue = Arc::new(PositionQueue {
                    slot: Mutex::new((None, false)),
                    wake: Condvar::new(),
                });
                let worker = queue.clone();
                let (http, url, timeout) = (
                    self.inner.http.clone(),
                    format!("{}/v1/position", self.inner.base_url),
                    self.inner.timeout,
                );
                let spawned = thread::Builder::new()
                    .name("rr-position-publisher".into())
                    .spawn(move || position_loop(&worker, &http, &url, timeout));
                if spawned.is_err() {
                    return;
                }
                *guard = Some(queue);
            }
            guard.clone()
        };
        if let Some(queue) = queue {
            if let Ok(mut slot) = queue.slot.lock() {
                slot.0 = Some(position.to_json());
            }
            queue.wake.notify_one();
        }
    }
}

fn position_loop(queue: &PositionQueue, http: &Http, url: &str, timeout: Duration) {
    loop {
        let payload = {
            let Ok(mut slot) = queue.slot.lock() else {
                return;
            };
            while slot.0.is_none() && !slot.1 {
                slot = match queue.wake.wait(slot) {
                    Ok(slot) => slot,
                    Err(_) => return,
                };
            }
            if slot.1 {
                return;
            }
            slot.0.take()
        };
        if let Some(payload) = payload {
            // Cursor tracking is best effort: a failed send must not disturb the caller.
            let _ = http.call("POST", url, "", Some(&payload), timeout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_is_normalised() {
        assert_eq!(
            base_url_from_environment(Some("http://x:1/ ")),
            "http://x:1"
        );
        assert_eq!(
            Client::new("http://127.0.0.1:9/").base_url(),
            "http://127.0.0.1:9"
        );
    }

    #[test]
    fn unreachable_base_is_an_error_not_a_panic() {
        let client = Client::with_timeout("http://127.0.0.1:9", Duration::from_millis(300));
        assert!(matches!(client.health(), Err(ClientError::Unreachable(_))));
    }

    #[test]
    fn event_defaults_match_the_python_client() {
        let event = Event::new("ping", "me")
            .duration(2.0)
            .with("extra", json!(1))
            .to_json();
        assert_eq!(event["text"], "ping");
        assert_eq!(event["layers"]["toast"], true);
        assert_eq!(event["extra"], 1);
        assert_eq!(event["sound"], Value::Null);
    }
}
