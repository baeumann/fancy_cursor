//! HTTP routes of the add-on platform, independent of the web server (port of `rubber_ring/addon_api.py`).
//!
//! ```text
//! GET  /addons                                   list folder add-ons and connected add-ons
//! POST /addons/<id>/start | stop | config        control from the web panel
//! POST /addons/<id>/approve | deny               allow or refuse a program that connected over HTTP
//! POST /addons/approvals/reset                   forget those decisions
//! POST /addons/<id>/actions/<action>             run an action the add-on contributed
//! GET  /addons/<id>/log?lines=200                the tail of the add-on's log file
//! POST /v1/addons/register | heartbeat           a process started by the base app
//! POST /v1/addons/connect                        a program started anywhere connects itself
//! GET  /v1/addons/<id>/poll?wait=10 | config     ... long-poll / read settings
//! POST /v1/addons/<id>/results | disconnect
//! ```

use rr_core::manifest::{is_valid_action_id, is_valid_addon_id};
use rr_core::service::RuntimeState;
use serde_json::{json, Map, Value};

use super::{text_of, AddonError, AddonHost};
use crate::urlq;

const RESET: &str = "/addons/approvals/reset";

enum Kind<'a> {
    List,
    Reset,
    Log(&'a str),
    Control(&'a str, &'a str),
    Action(&'a str, &'a str),
    Session(&'a str, &'a str),
    Register,
    Heartbeat,
    Connect,
    /// Anything else below `/v1/addons/`.
    Unknown,
}

fn classify(path: &str) -> Option<Kind<'_>> {
    if path == "/addons" {
        return Some(Kind::List);
    }
    if path == RESET {
        return Some(Kind::Reset);
    }
    if let Some(rest) = path.strip_prefix("/v1/addons/") {
        let parts: Vec<&str> = rest.split('/').collect();
        return Some(match parts.as_slice() {
            ["register"] => Kind::Register,
            ["heartbeat"] => Kind::Heartbeat,
            ["connect"] => Kind::Connect,
            [id, op @ ("poll" | "results" | "config" | "disconnect")] if is_valid_addon_id(id) => {
                Kind::Session(id, op)
            }
            _ => Kind::Unknown,
        });
    }
    let rest = path.strip_prefix("/addons/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        [id, "log"] if is_valid_addon_id(id) => Some(Kind::Log(id)),
        [id, op @ ("start" | "stop" | "config" | "approve" | "deny")] if is_valid_addon_id(id) => {
            Some(Kind::Control(id, op))
        }
        [id, "actions", action] if is_valid_addon_id(id) && is_valid_action_id(action) => {
            Some(Kind::Action(id, action))
        }
        _ => None,
    }
}

/// Whether the add-on platform owns this path (the host may still be missing: 503).
pub fn is_addon_path(path: &str) -> bool {
    classify(path).is_some()
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("The request body must be a JSON object.".into()),
    }
}

fn mark(runtime: &RuntimeState, id: &str, status: &str) {
    runtime.mark_integration(id, status);
}

/// Integration status follows the connection: a known integration becomes `stopped` when its add-on left.
fn forget_if_gone(runtime: &RuntimeState, id: &str) {
    let known = runtime.lock().integrations.contains_key(id);
    if known {
        mark(runtime, id, "stopped");
    }
}

fn error_reply(error: AddonError) -> (u16, Value) {
    match error {
        AddonError::Conflict(m) => (409, json!({"error": m})),
        AddonError::Gone(m) => (410, json!({"error": m})),
        AddonError::Denied(m) => (403, json!({"error": m, "denied": true})),
        AddonError::Permission(m) => (403, json!({"error": m})),
        AddonError::Timeout(m) => (504, json!({"error": m})),
        AddonError::Invalid(m) => (400, json!({"error": m})),
    }
}

/// Request data the add-on routes need.
pub struct AddonRequest<'a> {
    /// `GET`, `POST`, ...
    pub method: &'a str,
    /// Path without query.
    pub path: &'a str,
    /// Raw query string.
    pub query: &'a str,
    /// Value of `X-Rubber-Ring-Addon-Token` (empty when absent).
    pub token: &'a str,
    /// `Content-Length > 0`.
    pub has_body: bool,
}

/// Answers an add-on request, or `None` when the path is not one of ours.
pub fn route(
    host: &AddonHost,
    runtime: &RuntimeState,
    request: &AddonRequest<'_>,
    read_json: &dyn Fn() -> Result<Value, String>,
) -> Option<(u16, Value)> {
    let kind = classify(request.path)?;
    let result = dispatch(host, runtime, request, kind, read_json);
    Some(match result {
        Ok(reply) => reply,
        Err(Failure::Host(error)) => error_reply(error),
        Err(Failure::Bad(message)) => (400, json!({"error": message})),
    })
}

enum Failure {
    Host(AddonError),
    Bad(String),
}

impl From<AddonError> for Failure {
    fn from(value: AddonError) -> Self {
        Failure::Host(value)
    }
}

impl From<String> for Failure {
    fn from(value: String) -> Self {
        Failure::Bad(value)
    }
}

type Reply = Result<(u16, Value), Failure>;

fn merged(head: (&str, Value), tail: Value) -> Value {
    let mut map = Map::new();
    map.insert(head.0.to_string(), head.1);
    if let Value::Object(rest) = tail {
        map.extend(rest);
    }
    Value::Object(map)
}

fn dispatch(
    host: &AddonHost,
    runtime: &RuntimeState,
    request: &AddonRequest<'_>,
    kind: Kind<'_>,
    read_json: &dyn Fn() -> Result<Value, String>,
) -> Reply {
    let (get, post) = (request.method == "GET", request.method == "POST");
    let token = request.token;
    let not_allowed = || Ok((405, json!({"error": "Method not allowed."})));
    match kind {
        Kind::List if get => {
            let integrations = runtime.lock().integrations.clone();
            Ok((200, host.list_addons(&integrations)))
        }
        Kind::Log(id) if get => {
            let lines = urlq::first(request.query, "lines")
                .filter(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_digit()))
                .and_then(|l| l.parse::<usize>().ok())
                .unwrap_or(200);
            match host.read_log(id, lines) {
                Some(body) => Ok((200, body)),
                None => Ok((404, json!({"error": format!("Unknown add-on '{id}'.")}))),
            }
        }
        Kind::Register if post => {
            let payload = object(read_json()?)?;
            let id = text_of(payload.get("addon_id"));
            let manifest = payload.get("manifest").cloned().unwrap_or(Value::Null);
            let result = host.register_runtime(&id, token, &manifest)?;
            mark(runtime, &id, "registered");
            Ok((200, result))
        }
        Kind::Heartbeat if post => {
            let payload = object(read_json()?)?;
            Ok((
                200,
                host.heartbeat(&text_of(payload.get("addon_id")), token)?,
            ))
        }
        Kind::Connect if post => {
            let payload = object(read_json()?)?;
            let id = text_of(payload.get("addon_id"));
            let manifest = payload.get("manifest").cloned().unwrap_or(Value::Null);
            let result = host.connect_external(&id, &manifest, token)?;
            let approved = result["approval"] == "approved";
            mark(
                runtime,
                id.trim(),
                if approved {
                    "registered"
                } else {
                    "waiting-approval"
                },
            );
            Ok((200, result))
        }
        Kind::Session(id, op) => match (op, request.method) {
            ("poll", "GET") => {
                let wait = urlq::first(request.query, "wait")
                    .map_or(10.0, |w| w.trim().parse::<f64>().unwrap_or(10.0));
                Ok((200, host.poll(id, token, wait)?))
            }
            ("config", "GET") => Ok((200, json!({"config": host.get_config(id, token)?}))),
            ("results", "POST") => {
                let payload = object(read_json()?)?;
                let ok = payload.get("ok").is_none_or(rr_core::pyval::truthy);
                let result = host.post_result(
                    id,
                    token,
                    &text_of(payload.get("request_id")),
                    ok,
                    &text_of(payload.get("output")),
                )?;
                Ok((200, result))
            }
            ("disconnect", "POST") => {
                let result = host.disconnect_external(id, token)?;
                forget_if_gone(runtime, id);
                Ok((200, result))
            }
            _ => not_allowed(),
        },
        Kind::Reset if post => Ok((200, merged(("reset", json!(true)), host.reset_approvals()?))),
        Kind::Control(id, op) if post => {
            let payload = if request.has_body {
                read_json()?
            } else {
                json!({})
            };
            match op {
                "start" => Ok((202, merged(("started", json!(true)), host.start(id)?))),
                "approve" | "deny" => {
                    let allow = op == "approve";
                    let result = host.decide(id, allow)?;
                    if allow {
                        mark(runtime, id, "registered");
                    } else {
                        forget_if_gone(runtime, id);
                    }
                    Ok((200, result))
                }
                "stop" => {
                    let result = host.stop(id)?;
                    forget_if_gone(runtime, id);
                    Ok((200, merged(("stopped", json!(true)), result)))
                }
                _ => {
                    let config = host.save_config(id, &payload)?;
                    Ok((200, json!({"saved": true, "config": config})))
                }
            }
        }
        Kind::Action(id, action) if post => {
            if request.has_body {
                read_json()?;
            }
            Ok((200, host.run_action(id, action)?))
        }
        _ => not_allowed(),
    }
}
