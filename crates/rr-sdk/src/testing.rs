//! [`MockBase`]: an in-process stand-in for the Rubber Ring base, implementing the add-on protocol of
//! `addons/README.md` (connect, long-poll, config push, actions with results, approval, disconnect,
//! shutdown, expiry, 409/410, folder-add-on register/heartbeat) plus recording stubs of the service routes
//! (`/v1/toast`, `/v1/events`, `/chat`, `/visualizer/*`, `/v1/position`).
//!
//! It is plain `std` (a `TcpListener` and a thread per connection), so any add-on crate can use it in its tests:
//!
//! ```no_run
//! let base = rr_sdk::testing::MockBase::start();
//! // connect_addon(manifest, ConnectOptions::new().api_url(base.url()).addon_id("demo"));
//! // base.save_config("demo", serde_json::json!({"host": "x"})).unwrap();
//! // base.run_action("demo", "ping").unwrap();
//! ```

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::manifest::is_valid_addon_id;

/// Poll until `condition` is true or `timeout` passed; returns the last answer.
pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// A port nobody listens on right now.
pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

/// Behaviour switches of [`MockBase`].
#[derive(Debug, Clone)]
pub struct MockOptions {
    /// Ask for Allow/Deny before an HTTP-connected add-on gets its settings (the real base does).
    pub require_approval: bool,
    /// An HTTP-connected add-on that has not polled for this long disappears (real: 20 s).
    pub connection_timeout: Duration,
    /// A folder add-on without heartbeat for this long disappears (real: 12 s).
    pub heartbeat_timeout: Duration,
    /// An action without an answer fails after this (real: 30 s).
    pub action_timeout: Duration,
    /// Listen here (default: any free port).
    pub port: Option<u16>,
}

impl Default for MockOptions {
    fn default() -> MockOptions {
        MockOptions {
            require_approval: false,
            connection_timeout: Duration::from_secs(20),
            heartbeat_timeout: Duration::from_secs(12),
            action_timeout: Duration::from_secs(30),
            port: None,
        }
    }
}

/// A request the mock received (service routes and add-on routes alike).
#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub body: Value,
}

struct Session {
    token: String,
    queue: Vec<Value>,
    approved: bool,
}

struct Addon {
    name: String,
    settings: Vec<Value>,
    actions: Vec<Value>,
    connection: &'static str,
}

#[derive(Default)]
struct World {
    sessions: HashMap<String, Session>,
    /// Tokens of sessions that were closed with a message the add-on has not collected yet.
    dismissed: HashMap<String, String>,
    allowed: HashSet<String>,
    denied: HashSet<String>,
    addons: HashMap<String, Addon>,
    configs: HashMap<String, Map<String, Value>>,
    launch_tokens: HashMap<String, String>,
    beats: HashMap<String, Instant>,
    heartbeats: HashMap<String, u64>,
    pending: HashSet<String>,
    results: HashMap<String, (bool, String)>,
    requests: Vec<Recorded>,
}

struct Mock {
    world: Mutex<World>,
    changed: Condvar,
    options: MockOptions,
    stopped: AtomicBool,
    counter: AtomicU64,
}

enum Answer {
    Json(u16, Value),
    Hangup,
}

fn err(status: u16, text: &str) -> Answer {
    Answer::Json(status, json!({"error": text}))
}

/// The fake base.  Dropping it stops the server.
pub struct MockBase {
    mock: Arc<Mock>,
    port: u16,
}

impl MockBase {
    pub fn start() -> MockBase {
        MockBase::start_with(MockOptions::default())
    }

    /// Panics when the port cannot be bound (this is test support).
    pub fn start_with(options: MockOptions) -> MockBase {
        let listener = TcpListener::bind(("127.0.0.1", options.port.unwrap_or(0)))
            .expect("bind the mock base port");
        let port = listener
            .local_addr()
            .map(|a: SocketAddr| a.port())
            .unwrap_or(0);
        let _ = listener.set_nonblocking(true);
        let mock = Arc::new(Mock {
            world: Mutex::new(World::default()),
            changed: Condvar::new(),
            options,
            stopped: AtomicBool::new(false),
            counter: AtomicU64::new(1),
        });
        let accept = mock.clone();
        thread::spawn(move || accept_loop(&accept, &listener));
        let reaper = mock.clone();
        thread::spawn(move || {
            while !reaper.stopped.load(Ordering::SeqCst) {
                reaper.expire();
                thread::sleep(Duration::from_millis(20));
            }
        });
        MockBase { mock, port }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Like a crash: the port closes, running long-polls are cut, nothing is said to the add-ons.
    pub fn stop(&self) {
        self.mock.stopped.store(true, Ordering::SeqCst);
        self.mock.changed.notify_all();
    }

    /// The add-on as the panel's list shows it, `None` when it is not there.
    pub fn addon(&self, id: &str) -> Option<Value> {
        let w = self.mock.world();
        let addon = w.addons.get(id)?;
        let approved = w.sessions.get(id).map(|s| s.approved).unwrap_or(true);
        Some(json!({
            "id": id, "name": addon.name, "registered": true, "connection": addon.connection,
            "approval": if approved { "approved" } else { "pending" },
            "settings": if approved { addon.settings.clone() } else { vec![] },
            "actions": if approved { addon.actions.clone() } else { vec![] },
        }))
    }

    pub fn addon_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.mock.world().addons.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// The stored settings of an add-on (survive reconnects).
    pub fn config(&self, id: &str) -> Value {
        Value::Object(
            self.mock
                .world()
                .configs
                .get(id)
                .cloned()
                .unwrap_or_default(),
        )
    }

    /// Preset stored settings before the add-on connects.
    pub fn set_config(&self, id: &str, config: Value) {
        if let Value::Object(map) = config {
            self.mock.world().configs.insert(id.to_owned(), map);
        }
    }

    /// The user saves settings in the panel: merged into the stored ones and pushed to the add-on.
    pub fn save_config(&self, id: &str, settings: Value) -> Result<(), String> {
        let mut w = self.mock.world();
        if !w.addons.contains_key(id) {
            return Err(format!("Unknown add-on '{id}'."));
        }
        if w.sessions.get(id).is_some_and(|s| !s.approved) {
            return Err("Allow this add-on first.".into());
        }
        let Value::Object(new) = settings else {
            return Err("settings must be an object".into());
        };
        w.configs.entry(id.to_owned()).or_default().extend(new);
        let config = Value::Object(w.configs.get(id).cloned().unwrap_or_default());
        if let Some(session) = w.sessions.get_mut(id) {
            session.queue.retain(|m| m["type"] != "config");
            session
                .queue
                .push(json!({"type": "config", "config": config}));
        }
        drop(w);
        self.mock.changed.notify_all();
        Ok(())
    }

    /// The user presses an action button; blocks for the add-on's answer (`Ok(output)` / `Err(output)`).
    pub fn run_action(&self, id: &str, action: &str) -> Result<String, String> {
        let mut w = self.mock.world();
        let args = {
            let addon = w
                .addons
                .get(id)
                .ok_or_else(|| format!("Unknown add-on '{id}'."))?;
            let found = addon
                .actions
                .iter()
                .find(|a| a["id"] == action)
                .ok_or_else(|| format!("Unknown action '{action}' for add-on '{id}'."))?;
            found["args"].clone()
        };
        let request_id = format!("req{}", self.mock.counter.fetch_add(1, Ordering::SeqCst));
        let session = w
            .sessions
            .get_mut(id)
            .ok_or("The add-on is not connected.")?;
        if !session.approved {
            return Err("Allow this add-on first.".into());
        }
        session.queue.push(
            json!({"type": "action", "request_id": request_id, "action": action, "args": args}),
        );
        w.pending.insert(request_id.clone());
        self.mock.changed.notify_all();
        let deadline = Instant::now() + self.mock.options.action_timeout;
        loop {
            if let Some((ok, output)) = w.results.remove(&request_id) {
                return if ok { Ok(output) } else { Err(output) };
            }
            let now = Instant::now();
            if now >= deadline || self.mock.stopped.load(Ordering::SeqCst) {
                w.pending.remove(&request_id);
                return Err(format!("The add-on did not answer '{action}' in time."));
            }
            w = self.mock.wait(w, deadline - now);
        }
    }

    /// The user presses Allow.
    pub fn approve(&self, id: &str) {
        let mut w = self.mock.world();
        w.allowed.insert(id.to_owned());
        w.denied.remove(id);
        let config = self.mock.apply_defaults(&mut w, id);
        if let Some(session) = w.sessions.get_mut(id) {
            if !session.approved {
                session.approved = true;
                session
                    .queue
                    .push(json!({"type": "approved", "config": config}));
            }
        }
        drop(w);
        self.mock.changed.notify_all();
    }

    /// The user presses Deny (remembered: connecting again is `403` + `denied`).
    pub fn deny(&self, id: &str) {
        let mut w = self.mock.world();
        w.denied.insert(id.to_owned());
        w.allowed.remove(id);
        self.mock.close_session(&mut w, id, Some("denied"));
        self.mock.drop_addon(&mut w, id);
        drop(w);
        self.mock.changed.notify_all();
    }

    /// The user presses Disconnect in the panel.
    pub fn disconnect(&self, id: &str) {
        let mut w = self.mock.world();
        self.mock.close_session(&mut w, id, Some("disconnect"));
        self.mock.drop_addon(&mut w, id);
        drop(w);
        self.mock.changed.notify_all();
    }

    /// Rubber Ring quits: every add-on is told `shutdown`; waits up to `grace` for them to hear it.
    pub fn shutdown(&self, grace: Duration) {
        let mut w = self.mock.world();
        let ids: Vec<String> = w.sessions.keys().cloned().collect();
        for id in ids {
            self.mock.close_session(&mut w, &id, Some("shutdown"));
            self.mock.drop_addon(&mut w, &id);
        }
        self.mock.changed.notify_all();
        let deadline = Instant::now() + grace;
        while !w.dismissed.is_empty() && Instant::now() < deadline {
            w = self.mock.wait(w, Duration::from_millis(20));
        }
    }

    /// Like a base restart: every session is forgotten (the add-ons get `410` and connect again).
    pub fn forget_sessions(&self) {
        let mut w = self.mock.world();
        let ids: Vec<String> = w.sessions.keys().cloned().collect();
        for id in ids {
            self.mock.close_session(&mut w, &id, None);
            self.mock.drop_addon(&mut w, &id);
        }
        drop(w);
        self.mock.changed.notify_all();
    }

    /// The user presses "Forget add-on decisions".
    pub fn reset_approvals(&self) {
        let mut w = self.mock.world();
        w.allowed.clear();
        w.denied.clear();
    }

    /// Like the base starting a folder add-on: returns the registration token it would inject.
    pub fn launch(&self, id: &str) -> String {
        let token = self.mock.token();
        self.mock
            .world()
            .launch_tokens
            .insert(id.to_owned(), token.clone());
        token
    }

    /// How many heartbeats a folder add-on sent.
    pub fn heartbeats(&self, id: &str) -> u64 {
        self.mock.world().heartbeats.get(id).copied().unwrap_or(0)
    }

    /// Bodies posted to `/v1/toast`.
    pub fn toasts(&self) -> Vec<Value> {
        self.requests_to("/v1/toast")
            .into_iter()
            .map(|r| r.body)
            .collect()
    }

    /// Every request received so far, oldest first.
    pub fn requests(&self) -> Vec<Recorded> {
        self.mock.world().requests.clone()
    }

    pub fn requests_to(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.path == path)
            .collect()
    }
}

impl Drop for MockBase {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Mock {
    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, World>, timeout: Duration) -> MutexGuard<'a, World> {
        match self.changed.wait_timeout(guard, timeout) {
            Ok((guard, _)) => guard,
            Err(p) => p.into_inner().0,
        }
    }

    fn token(&self) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!(
            "mock-{nanos:x}-{}",
            self.counter.fetch_add(1, Ordering::SeqCst)
        )
    }

    fn apply_defaults(&self, w: &mut World, id: &str) -> Value {
        let defaults: Vec<(String, Value)> = w
            .addons
            .get(id)
            .map(|a| {
                a.settings
                    .iter()
                    .filter_map(|s| {
                        Some((
                            s["key"].as_str()?.to_owned(),
                            s.get("default").cloned().unwrap_or(Value::Null),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let config = w.configs.entry(id.to_owned()).or_default();
        for (key, value) in defaults {
            config.entry(key).or_insert(value);
        }
        Value::Object(config.clone())
    }

    /// End a session; with `notify` the add-on's next poll still hears that message.
    fn close_session(&self, w: &mut World, id: &str, notify: Option<&str>) {
        if let Some(session) = w.sessions.remove(id) {
            if let Some(kind) = notify {
                w.dismissed.insert(session.token, kind.to_owned());
            }
        }
    }

    fn drop_addon(&self, w: &mut World, id: &str) {
        w.addons.remove(id);
        w.beats.remove(id);
    }

    fn expire(&self) {
        let mut w = self.world();
        let now = Instant::now();
        let stale: Vec<String> = w
            .beats
            .iter()
            .filter(|(id, beat)| {
                let limit = if w.sessions.contains_key(*id) {
                    self.options.connection_timeout
                } else {
                    self.options.heartbeat_timeout
                };
                now.duration_since(**beat) > limit
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.close_session(&mut w, &id, None);
            self.drop_addon(&mut w, &id);
        }
    }

    fn handle(
        &self,
        method: &str,
        target: &str,
        token: &str,
        body: Option<Value>,
        bad_json: bool,
    ) -> Answer {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        self.world().requests.push(Recorded {
            method: method.to_owned(),
            path: path.to_owned(),
            body: body.clone().unwrap_or(Value::Null),
        });
        let object = || match &body {
            Some(Value::Object(_)) => Ok(body.clone().unwrap_or(Value::Null)),
            _ if bad_json => Err(err(400, "The request body is not valid JSON.")),
            _ => Err(err(400, "The request body must be a JSON object.")),
        };
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
        match (method, segments.as_slice()) {
            ("GET", ["v1", "health"]) | ("GET", ["health"]) => Answer::Json(
                200,
                json!({"status": "ok", "api_version": 1, "addon_config_dir": std::env::temp_dir().join("rr-mock-addons").to_string_lossy()}),
            ),
            ("POST", ["v1", "toast"])
            | ("POST", ["v1", "events"])
            | ("POST", ["chat"])
            | ("POST", ["chat", "clear"])
            | ("POST", ["v1", "position"])
            | ("POST", ["visualizer", _])
            | ("DELETE", ["v1", "events"]) => Answer::Json(202, json!({"queued": true})),
            ("POST", ["v1", "addons", "register"]) => match object() {
                Ok(b) => self.register(token, &b),
                Err(a) => a,
            },
            ("POST", ["v1", "addons", "heartbeat"]) => match object() {
                Ok(b) => self.heartbeat(token, &b),
                Err(a) => a,
            },
            ("POST", ["v1", "addons", "connect"]) => match object() {
                Ok(b) => self.connect(token, &b),
                Err(a) => a,
            },
            ("GET", ["v1", "addons", id, "poll"]) => self.poll(id, token, query),
            ("GET", ["v1", "addons", id, "config"]) => {
                let mut w = self.world();
                match self.session_check(&w, id, token) {
                    Some(a) => a,
                    None => {
                        let approved = w.sessions.get(*id).is_some_and(|s| s.approved);
                        let config = if approved {
                            self.apply_defaults(&mut w, id)
                        } else {
                            json!({})
                        };
                        Answer::Json(200, json!({"config": config}))
                    }
                }
            }
            ("POST", ["v1", "addons", id, "results"]) => match object() {
                Ok(b) => self.result(id, token, &b),
                Err(a) => a,
            },
            ("POST", ["v1", "addons", id, "disconnect"]) => {
                let mut w = self.world();
                if let Some(a) = self.session_check(&w, id, token) {
                    return a;
                }
                self.close_session(&mut w, id, None);
                self.drop_addon(&mut w, id);
                drop(w);
                self.changed.notify_all();
                Answer::Json(200, json!({"disconnected": true}))
            }
            _ => err(404, "Not found"),
        }
    }

    fn session_check(&self, w: &World, id: &str, token: &str) -> Option<Answer> {
        match w.sessions.get(id) {
            None => Some(err(410, &format!("'{id}' is not connected."))),
            Some(s) if token.is_empty() || s.token != token => {
                Some(err(403, "The add-on connection token is invalid."))
            }
            Some(_) => None,
        }
    }

    fn sanitize(manifest: &Value) -> Result<Addon, String> {
        let map = manifest
            .as_object()
            .ok_or("Add-on registration must contain a manifest object.")?;
        let name: String = map
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .chars()
            .take(100)
            .collect();
        let list = |key: &str, max: usize| match map.get(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(items)) if items.len() <= max => Ok(items.clone()),
            _ => Err(format!(
                "Add-on {key} must be a list of at most {max} entries."
            )),
        };
        let settings = list("settings", 64)?
            .into_iter()
            .filter(|s| {
                s["key"]
                    .as_str()
                    .is_some_and(crate::manifest::is_valid_setting_key)
            })
            .collect();
        let actions = list("actions", 32)?
            .into_iter()
            .filter(|a| {
                a["id"]
                    .as_str()
                    .is_some_and(crate::manifest::is_valid_action_id)
            })
            .map(|mut a| {
                if !a["args"].is_array() {
                    a["args"] = json!([]);
                }
                a
            })
            .collect();
        Ok(Addon {
            name: if name.is_empty() {
                "Add-on".into()
            } else {
                name
            },
            settings,
            actions,
            connection: "http",
        })
    }

    fn register(&self, token: &str, body: &Value) -> Answer {
        let id = body["addon_id"].as_str().unwrap_or("").to_owned();
        let mut w = self.world();
        let Some(expected) = w.launch_tokens.get(&id).cloned() else {
            return err(400, &format!("Unknown add-on binary: {id}"));
        };
        if token.is_empty() || token != expected {
            return err(403, "Add-on registration token is invalid or expired.");
        }
        let mut addon = match Mock::sanitize(&body["manifest"]) {
            Ok(a) => a,
            Err(text) => return err(400, &text),
        };
        addon.connection = "process";
        w.addons.insert(id.clone(), addon);
        w.beats.insert(id.clone(), Instant::now());
        self.apply_defaults(&mut w, &id);
        Answer::Json(
            200,
            json!({"registered": true, "addon_id": id, "schema_revision": 1}),
        )
    }

    fn heartbeat(&self, token: &str, body: &Value) -> Answer {
        let id = body["addon_id"].as_str().unwrap_or("").to_owned();
        let mut w = self.world();
        match w.launch_tokens.get(&id) {
            None => return err(400, &format!("Unknown add-on binary: {id}")),
            Some(expected) if token.is_empty() || token != expected => {
                return err(403, "Add-on heartbeat token is invalid or expired.")
            }
            Some(_) => {}
        }
        if !w.addons.contains_key(&id) {
            return err(403, "Add-on has not registered its controls.");
        }
        w.beats.insert(id.clone(), Instant::now());
        *w.heartbeats.entry(id.clone()).or_default() += 1;
        Answer::Json(200, json!({"ok": true, "addon_id": id}))
    }

    fn connect(&self, token: &str, body: &Value) -> Answer {
        let id = body["addon_id"].as_str().unwrap_or("").trim().to_owned();
        if !is_valid_addon_id(&id) {
            return err(400, "The add-on id must be 1-64 characters: lowercase letters, digits and '-', starting with a letter or digit.");
        }
        let mut addon = match Mock::sanitize(&body["manifest"]) {
            Ok(a) => a,
            Err(text) => return err(400, &text),
        };
        addon.connection = "http";
        let mut w = self.world();
        if let Some(live) = w.addons.get(&id) {
            let expected = w
                .sessions
                .get(&id)
                .map(|s| s.token.clone())
                .unwrap_or_default();
            if live.connection == "process" || token.is_empty() || token != expected {
                return err(409, &format!("'{id}' is already connected. Disconnect it first, or pass its current token."));
            }
        }
        if self.options.require_approval && w.denied.contains(&id) {
            return Answer::Json(
                403,
                json!({"error": format!("'{id}' was denied in the Rubber Ring panel. Use \"Forget add-on decisions\" there to ask again."), "denied": true}),
            );
        }
        let approved = !self.options.require_approval || w.allowed.contains(&id);
        self.close_session(&mut w, &id, None);
        w.addons.insert(id.clone(), addon);
        let new_token = self.token();
        w.sessions.insert(
            id.clone(),
            Session {
                token: new_token.clone(),
                queue: Vec::new(),
                approved,
            },
        );
        w.beats.insert(id.clone(), Instant::now());
        let config = if approved {
            self.apply_defaults(&mut w, &id)
        } else {
            json!({})
        };
        drop(w);
        self.changed.notify_all();
        Answer::Json(
            200,
            json!({
                "connected": true, "addon_id": id, "token": new_token, "api_version": 1,
                "approval": if approved { "approved" } else { "pending" }, "schema_revision": 1,
                "config": config, "config_path": std::env::temp_dir().join("rr-mock-addons").join(format!("{id}.json")).to_string_lossy(),
                "poll_url": format!("/v1/addons/{id}/poll"), "poll_wait_seconds": 10.0,
                "timeout_seconds": self.options.connection_timeout.as_secs_f64(),
            }),
        )
    }

    fn poll(&self, id: &str, token: &str, query: &str) -> Answer {
        let wait = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("wait="))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(10.0)
            .clamp(0.0, 10.0);
        let deadline = Instant::now() + Duration::from_secs_f64(wait);
        let mut w = self.world();
        loop {
            if self.stopped.load(Ordering::SeqCst) {
                return Answer::Hangup;
            }
            if !w.sessions.contains_key(id) {
                if let Some(kind) = w.dismissed.remove(token) {
                    drop(w);
                    self.changed.notify_all();
                    return Answer::Json(
                        200,
                        json!({"messages": [{"type": kind}], "schema_revision": 0}),
                    );
                }
            }
            if let Some(answer) = self.session_check(&w, id, token) {
                return answer;
            }
            w.beats.insert(id.to_owned(), Instant::now());
            let now = Instant::now();
            let Some(session) = w.sessions.get_mut(id) else {
                return err(410, "gone");
            };
            if !session.queue.is_empty() || now >= deadline {
                let messages = std::mem::take(&mut session.queue);
                return Answer::Json(200, json!({"messages": messages, "schema_revision": 1}));
            }
            w = self.wait(w, (deadline - now).min(Duration::from_millis(100)));
        }
    }

    fn result(&self, id: &str, token: &str, body: &Value) -> Answer {
        let mut w = self.world();
        if let Some(a) = self.session_check(&w, id, token) {
            return a;
        }
        let request_id = body["request_id"].as_str().unwrap_or("").to_owned();
        if !w.pending.remove(&request_id) {
            return err(400, "Unknown or expired request id.");
        }
        let output: String = body["output"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(4000)
            .collect();
        w.results
            .insert(request_id, (body["ok"].as_bool().unwrap_or(true), output));
        drop(w);
        self.changed.notify_all();
        Answer::Json(200, json!({"accepted": true}))
    }
}

fn accept_loop(mock: &Arc<Mock>, listener: &TcpListener) {
    while !mock.stopped.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let mock = mock.clone();
                thread::spawn(move || serve(&mock, stream));
            }
            Err(_) => thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn serve(mock: &Mock, stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return;
    };
    let (method, target) = (method.to_owned(), target.to_owned());
    let (mut token, mut length) = (String::new(), 0usize);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "x-rubber-ring-addon-token" => token = value.trim().to_owned(),
                _ => {}
            }
        }
    }
    let mut raw = vec![0u8; length.min(1 << 20)];
    if reader.read_exact(&mut raw).is_err() {
        raw.clear();
    }
    let parsed = serde_json::from_slice::<Value>(&raw).ok();
    let bad_json = parsed.is_none() && !raw.is_empty();
    let answer = mock.handle(&method, &target, &token, parsed, bad_json);
    let mut stream = stream;
    match answer {
        Answer::Hangup => {
            let _ = stream.shutdown(Shutdown::Both);
        }
        Answer::Json(status, body) => {
            let text = body.to_string();
            let reason = match status {
                200 => "OK",
                202 => "Accepted",
                400 => "Bad Request",
                403 => "Forbidden",
                404 => "Not Found",
                409 => "Conflict",
                410 => "Gone",
                _ => "Status",
            };
            let head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                text.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(text.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(Shutdown::Write);
        }
    }
}
