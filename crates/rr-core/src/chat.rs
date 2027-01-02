//! Chat bubbles: validation of `POST /chat` bodies and the bounded, expiring message store.

use crate::color::{fallback_chat_color, normalize_color};
use crate::consts::*;
use crate::pyval;
use crate::util::uuid4_hex;
use crate::{Error, Result};
use serde_json::{json, Map, Value};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One validated chat message.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    /// Random 32-hex-digit id.
    pub id: String,
    /// User name (at most 32 characters).
    pub username: String,
    /// Message text (1..=500 characters).
    pub message: String,
    /// `#RRGGBB`.
    pub color: String,
    /// Up to four upper-case badges of at most 12 characters.
    pub badges: Vec<String>,
    /// Lifetime in seconds (2..=120).
    pub duration: f64,
    /// When it arrived.
    pub received_at: Instant,
    /// When it disappears.
    pub expires_at: Instant,
}

impl ChatMessage {
    /// The shape served by `GET /chat` (`id, username, message, color, badges, duration`).
    pub fn public(&self) -> Value {
        json!({
            "id": self.id,
            "username": self.username,
            "message": self.message,
            "color": self.color,
            "badges": self.badges,
            "duration": self.duration,
        })
    }
}

/// Validates one chat message (Python `normalize_chat_message`).
pub fn normalize_chat_message(payload: &Value) -> Result<ChatMessage> {
    normalize_chat_message_at(payload, Instant::now())
}

fn normalize_chat_message_at(payload: &Value, now: Instant) -> Result<ChatMessage> {
    let Some(payload) = payload.as_object() else {
        return Err(Error::new("The request body must be a JSON object."));
    };
    let text = |key: &str| payload.get(key).map_or_else(String::new, pyval::to_str);
    let username = pyval::truncate_chars(text("username").trim(), CHAT_MAX_USERNAME_LENGTH);
    let message = text("message").trim().to_string();
    if username.is_empty() {
        return Err(Error::new("username is required."));
    }
    if message.is_empty() {
        return Err(Error::new("message is required."));
    }
    if message.chars().count() > CHAT_MAX_MESSAGE_LENGTH {
        return Err(Error::new(format!(
            "message cannot exceed {CHAT_MAX_MESSAGE_LENGTH} characters."
        )));
    }

    let color = match payload.get("color") {
        None | Some(Value::Null) => fallback_chat_color(&username).to_string(),
        Some(Value::String(s)) if s.is_empty() => fallback_chat_color(&username).to_string(),
        Some(other) => normalize_color(other)?,
    };

    let badges = match payload.get("badges") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .take(4)
            .filter_map(|item| {
                let text = pyval::to_str(item);
                let text = text.trim();
                (!text.is_empty()).then(|| pyval::truncate_chars(&text.to_uppercase(), 12))
            })
            .collect(),
        Some(_) => return Err(Error::new("badges must be a list of strings.")),
    };

    let duration = match payload.get("duration") {
        None => CHAT_DEFAULT_DURATION,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(_) => {
            return Err(Error::new(
                "duration must be a number between 2 and 120 seconds.",
            ))
        }
    };
    if !duration.is_finite() || !(2.0..=120.0).contains(&duration) {
        return Err(Error::new("duration must be between 2 and 120 seconds."));
    }

    Ok(ChatMessage {
        id: uuid4_hex(),
        username,
        message,
        color,
        badges,
        duration,
        received_at: now,
        expires_at: now + Duration::from_secs_f64(duration),
    })
}

/// Bounded list of visible chat messages (newest last, at most [`CHAT_MAX_MESSAGES`]).
#[derive(Debug, Default)]
pub struct ChatStore {
    messages: Mutex<Vec<ChatMessage>>,
}

impl ChatStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<ChatMessage>> {
        self.messages
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Validates and stores a message; returns the `202` body
    /// `{"queued": true, "message_id": ..., "visible_messages": n}`.
    /// The caller still has to tell the renderer to refresh (see [`crate::Shared::enqueue_chat`]).
    pub fn enqueue(&self, payload: &Value) -> Result<Value> {
        let message = normalize_chat_message(payload)?;
        Ok(self.push(message, Instant::now()))
    }

    fn push(&self, message: ChatMessage, now: Instant) -> Value {
        let mut messages = self.lock();
        messages.retain(|m| m.expires_at > now);
        let id = message.id.clone();
        messages.push(message);
        if messages.len() > CHAT_MAX_MESSAGES {
            let excess = messages.len() - CHAT_MAX_MESSAGES;
            messages.drain(..excess);
        }
        json!({"queued": true, "message_id": id, "visible_messages": messages.len()})
    }

    /// Messages that have not expired yet (expired ones are dropped).
    pub fn active(&self) -> Vec<ChatMessage> {
        self.active_at(Instant::now())
    }

    fn active_at(&self, now: Instant) -> Vec<ChatMessage> {
        let mut messages = self.lock();
        messages.retain(|m| m.expires_at > now);
        messages.clone()
    }

    /// Body of `GET /chat`.
    pub fn public_snapshot(&self) -> Value {
        let messages: Vec<Value> = self.active().iter().map(ChatMessage::public).collect();
        let mut body = Map::new();
        body.insert("messages".into(), Value::Array(messages));
        body.insert("max_messages".into(), json!(CHAT_MAX_MESSAGES));
        body.insert("position".into(), json!("left-of-cursor"));
        body.insert("appearance".into(), json!("bubbles"));
        Value::Object(body)
    }

    /// Removes every message.
    pub fn clear(&self) {
        self.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(v: Value) -> Result<ChatMessage> {
        normalize_chat_message(&v)
    }

    #[test]
    fn minimal_message_gets_defaults() {
        let m = msg(json!({"username": " alice ", "message": " hi "})).unwrap();
        assert_eq!((m.username.as_str(), m.message.as_str()), ("alice", "hi"));
        assert_eq!(m.duration, 15.0);
        assert!(m.badges.is_empty());
        assert!(m.color.starts_with('#') && m.color.len() == 7);
        assert_eq!(m.id.len(), 32);
        assert_eq!(m.color, fallback_chat_color("alice"));
    }

    #[test]
    fn fields_are_validated() {
        assert_eq!(
            msg(json!("x")).unwrap_err().to_string(),
            "The request body must be a JSON object."
        );
        assert_eq!(
            msg(json!({"message": "x"})).unwrap_err().to_string(),
            "username is required."
        );
        assert_eq!(
            msg(json!({"username": "a", "message": "  "}))
                .unwrap_err()
                .to_string(),
            "message is required."
        );
        assert!(msg(json!({"username": "a", "message": "x".repeat(501)})).is_err());
        assert!(msg(json!({"username": "a", "message": "x".repeat(500)})).is_ok());
        assert!(msg(json!({"username": "a", "message": "ä".repeat(500)})).is_ok());
        assert_eq!(
            msg(json!({"username": "u".repeat(40), "message": "m"}))
                .unwrap()
                .username
                .len(),
            32
        );
        assert_eq!(
            msg(json!({"username": "a", "message": "m", "color": "00ff00"}))
                .unwrap()
                .color,
            "#00FF00"
        );
        assert!(msg(json!({"username": "a", "message": "m", "color": "green"})).is_err());
        assert!(msg(json!({"username": "a", "message": "m", "color": " "})).is_err());
        assert!(msg(json!({"username": "a", "message": "m", "color": ""})).is_ok());
        assert!(msg(json!({"username": "a", "message": "m", "color": null})).is_ok());
        assert_eq!(
            msg(json!({"username": "a", "message": "m", "badges": "x"}))
                .unwrap_err()
                .to_string(),
            "badges must be a list of strings."
        );
        assert_eq!(
            msg(json!({"username": "a", "message": "m", "badges": null}))
                .unwrap_err()
                .to_string(),
            "badges must be a list of strings."
        );
        for bad in [
            json!("5"),
            json!(true),
            json!(null),
            json!(1),
            json!(121),
            json!(1.99),
            json!(-3),
        ] {
            assert!(
                msg(json!({"username": "a", "message": "m", "duration": bad})).is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            msg(json!({"username": "a", "message": "m", "duration": 2}))
                .unwrap()
                .duration,
            2.0
        );
        assert_eq!(
            msg(json!({"username": "a", "message": "m", "duration": 120}))
                .unwrap()
                .duration,
            120.0
        );
    }

    #[test]
    fn badges_are_trimmed_upper_cased_and_limited() {
        let m = msg(json!({"username": "a", "message": "m", "badges": [" mod ", "", "  ", "subscriber-of-the-year", 5, "d", "e"]})).unwrap();
        // only the first four entries are looked at, blanks included
        assert_eq!(m.badges, vec!["MOD", "SUBSCRIBER-O"]);
    }

    #[test]
    fn unicode_username_and_message() {
        let m = msg(json!({"username": "日本語ユーザー", "message": "こんにちは 🎉"})).unwrap();
        assert_eq!(m.message, "こんにちは 🎉");
        let m = msg(json!({"username": "😀".repeat(40), "message": "m"})).unwrap();
        assert_eq!(m.username.chars().count(), 32);
    }

    #[test]
    fn store_keeps_the_newest_seven_and_expires() {
        let store = ChatStore::new();
        for i in 0..10 {
            store
                .enqueue(&json!({"username": "a", "message": format!("m{i}")}))
                .unwrap();
        }
        let active = store.active();
        assert_eq!(active.len(), CHAT_MAX_MESSAGES);
        assert_eq!(active[0].message, "m3");
        assert_eq!(active[6].message, "m9");
        let reply = store
            .enqueue(&json!({"username": "a", "message": "m10"}))
            .unwrap();
        assert_eq!(reply["queued"], true);
        assert_eq!(reply["visible_messages"], 7);
        // expiry
        let later = Instant::now() + Duration::from_secs(16);
        assert!(store.active_at(later).is_empty());
        assert!(
            store.active().is_empty(),
            "expired messages are dropped for good"
        );
        store
            .enqueue(&json!({"username": "a", "message": "x"}))
            .unwrap();
        store.clear();
        assert!(store.active().is_empty());
    }

    #[test]
    fn expired_messages_do_not_count_against_the_limit() {
        let store = ChatStore::new();
        let now = Instant::now();
        let old = normalize_chat_message_at(
            &json!({"username": "a", "message": "old", "duration": 2}),
            now - Duration::from_secs(10),
        )
        .unwrap();
        store.push(old, now - Duration::from_secs(10));
        let reply = store.push(
            normalize_chat_message_at(&json!({"username": "a", "message": "new"}), now).unwrap(),
            now,
        );
        assert_eq!(reply["visible_messages"], 1);
    }

    #[test]
    fn public_shapes() {
        let store = ChatStore::new();
        store.enqueue(&json!({"username": "a", "message": "hi", "color": "#112233", "badges": ["mod"], "duration": 5})).unwrap();
        let body = store.public_snapshot();
        let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["messages", "max_messages", "position", "appearance"]);
        let first = body["messages"][0].as_object().unwrap();
        let keys: Vec<&String> = first.keys().collect();
        assert_eq!(
            keys,
            ["id", "username", "message", "color", "badges", "duration"]
        );
        assert_eq!(first["color"], "#112233");
        assert_eq!(first["badges"], json!(["MOD"]));
        assert_eq!(first["duration"], 5.0);
    }
}
