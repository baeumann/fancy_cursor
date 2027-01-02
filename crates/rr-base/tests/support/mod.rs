//! Test harness: the real router on an ephemeral port with a `Shared`, an add-on host and a temp dir, no overlay.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rr_base::addons::{AddonHost, HostOptions};
use rr_base::server::{self, AppState, Running};
use rr_core::profiles::ProfileStore;
use rr_core::{Receivers, Shared};
use serde_json::{json, Value};

/// Runnable in tests: `.exe` (fake binaries) and `.bin` on every OS.
pub fn runnable(path: &Path) -> bool {
    matches!(
        path.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref(),
        Some("exe" | "bin")
    )
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        let path = std::env::temp_dir().join(format!("rr-base-test-{}", rr_core::util::uuid4_hex()));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn options(require_approval: bool) -> HostOptions {
    HostOptions {
        require_approval,
        is_runnable: runnable,
        ..HostOptions::default()
    }
}

pub struct TestServer {
    pub tmp: TempDir,
    pub port: u16,
    pub url: String,
    pub shared: Arc<Shared>,
    pub rx: Receivers,
    pub host: Arc<AddonHost>,
    running: Option<Running>,
}

impl TestServer {
    pub fn start() -> TestServer {
        Self::start_with(false, |_| {})
    }

    pub fn with_approval() -> TestServer {
        Self::start_with(true, |_| {})
    }

    pub fn start_with(require_approval: bool, tweak: impl FnOnce(&mut HostOptions)) -> TestServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        Self::start_on(listener, require_approval, tweak)
    }

    pub fn start_on(listener: std::net::TcpListener, require_approval: bool, tweak: impl FnOnce(&mut HostOptions)) -> TestServer {
        let tmp = TempDir::new();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let (shared, rx) = Shared::new(ProfileStore::new(tmp.0.join("profiles.json")));
        shared.runtime.set_native_bridge(None);
        let mut opts = options(require_approval);
        tweak(&mut opts);
        let host = Arc::new(AddonHost::new(tmp.0.join("addons"), tmp.0.join("user"), &url, opts).unwrap());
        let state = AppState::new(shared.clone(), Some(host.clone()), tmp.0.clone(), port);
        let running = server::spawn(listener, state).unwrap();
        TestServer {
            tmp,
            port,
            url,
            shared,
            rx,
            host,
            running: Some(running),
        }
    }

    pub fn root(&self) -> &Path {
        &self.tmp.0
    }

    /// Stops the HTTP server only (a crash of the base, as far as add-ons can tell).
    pub fn stop_http(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop();
        }
    }

    pub fn raw(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> (u16, String) {
        raw_request(self.port, method, path, headers, body)
    }

    pub fn get(&self, path: &str) -> (u16, Value) {
        let (status, body) = self.raw("GET", path, &[], None);
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    pub fn post(&self, path: &str, payload: &Value) -> (u16, Value) {
        let body = payload.to_string();
        let (status, text) = self.raw("POST", path, &[("Content-Type", "application/json")], Some(&body));
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    pub fn delete(&self, path: &str) -> (u16, Value) {
        let (status, body) = self.raw("DELETE", path, &[], None);
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    pub fn addon(&self, id: &str) -> Option<Value> {
        let (_, list) = self.get("/addons");
        list["addons"].as_array()?.iter().find(|a| a["id"] == id).cloned()
    }

    /// Adds an executable (fake) add-on folder `addons/<id>/<file>`.
    pub fn add_folder_addon(&self, id: &str, file: &str, content: &[u8]) -> PathBuf {
        let folder = self.root().join("addons").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(file);
        std::fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.host.close(0.0);
        self.stop_http();
    }
}

pub fn raw_request(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> (u16, String) {
    let (status, _, text) = raw_request_full(port, method, path, headers, body);
    (status, text)
}

/// A plain HTTP/1.1 request over a socket (so that any `Host` / `Origin` can be sent); returns status, header
/// lines (lower-cased names) and body.
pub fn raw_request_full(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, Vec<(String, String)>, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(45))).unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        request.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (key, value) in headers {
        request.push_str(&format!("{key}: {value}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }
    stream.write_all(request.as_bytes()).unwrap();
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
        .collect();
    (status, headers, body.to_string())
}

pub fn wait_for(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    condition()
}

pub fn demo_manifest() -> Value {
    json!({
        "name": "Demo Add-on",
        "description": "Controls contributed by the add-on process.",
        "settings": [
            {"key": "host", "label": "Host", "type": "text", "default": "localhost"},
            {"key": "port", "label": "Port", "type": "number", "default": 1234, "min": 1, "max": 65535},
            {"key": "password", "label": "Password", "type": "password", "default": "", "secret": true},
            {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": true},
            {"key": "rules", "label": "Rules", "type": "json", "default": {}},
        ],
        "actions": [{"id": "setup", "label": "Setup", "args": ["--setup"]}],
    })
}
