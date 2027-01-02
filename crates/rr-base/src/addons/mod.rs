//! Add-on host: discovery of add-on folders, processes, HTTP connections, approvals and settings.
//!
//! Port of `rubber_ring/addons.py`.  Everything lives behind one mutex + condvar (`Inner`), exactly like the Python
//! `RLock`/`Condition`; long-polls wait on the condvar (one blocking thread per idle poller, which is fine for a
//! handful of local add-ons).

mod api;

pub use api::{is_addon_path, route, AddonRequest};

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rr_core::manifest::{self, Manifest};
use rr_core::pyval;
use serde_json::{json, Map, Value};

/// File extensions that make a file part of an add-on package.
pub const DISCOVERABLE_EXTENSIONS: [&str; 5] = ["exe", "bin", "dll", "so", "dylib"];

/// Why an add-on call failed; the HTTP layer maps each kind to a status code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddonError {
    /// 409: the id is in use by a live connection or process.
    Conflict(String),
    /// 410: the HTTP connection no longer exists.
    Gone(String),
    /// 403 with `"denied": true`: the user said no to this id.
    Denied(String),
    /// 403: wrong token, or the add-on is not allowed yet.
    Permission(String),
    /// 504: an action was not answered in time.
    Timeout(String),
    /// 400: everything else the caller can fix (Python `ValueError`, `RuntimeError`, `OSError`).
    Invalid(String),
}

impl fmt::Display for AddonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (AddonError::Conflict(m)
        | AddonError::Gone(m)
        | AddonError::Denied(m)
        | AddonError::Permission(m)
        | AddonError::Timeout(m)
        | AddonError::Invalid(m)) = self;
        f.write_str(m)
    }
}

impl std::error::Error for AddonError {}

impl From<rr_core::Error> for AddonError {
    fn from(value: rr_core::Error) -> Self {
        AddonError::Invalid(value.0)
    }
}

/// `Result` of host calls.
pub type HostResult<T> = Result<T, AddonError>;

fn invalid<T>(message: impl Into<String>) -> HostResult<T> {
    Err(AddonError::Invalid(message.into()))
}

/// The add-ons of this repository (folder id, program name), as `cargo build` names them.  Only used to find them
/// next to the main program; a release has them in `addons/<id>/`.
const BUILT_HERE: [(&str, &str); 6] = [
    ("addon-orbit", "RubberRingAddonOrbit"),
    ("audio-visualizer", "RubberRingAudioVisualizer"),
    ("obs-companion", "RubberRingOBSCompanion"),
    ("scheduler", "RubberRingScheduler"),
    ("twitch-alerts", "RubberRingTwitchAddon"),
    ("twitch-chat", "RubberRingTwitchChat"),
];

/// Knobs of the host; the defaults are the production values.
#[derive(Clone)]
pub struct HostOptions {
    /// A program that connects over HTTP is shown only after the user allowed it once.
    pub require_approval: bool,
    /// Whether a discovered file can be started (`.exe` on Windows, executable `.bin` elsewhere).
    pub is_runnable: fn(&Path) -> bool,
    /// Called for every launched process (Windows: put it into the kill-on-close job).
    pub adopt: fn(&Child) -> bool,
    /// A folder add-on without heartbeat for this long loses its controls.
    pub heartbeat_timeout: Duration,
    /// An HTTP-connected add-on must poll at least this often.
    pub connection_timeout: Duration,
    /// How long a panel button waits for the add-on's answer.
    pub action_timeout: Duration,
    /// Where `cargo build` leaves the add-ons: side by side with the main program, not in `addons/`.
    pub build_dir: Option<PathBuf>,
}

/// The production check for runnable files.
pub fn default_is_runnable(path: &Path) -> bool {
    let ext = extension(path);
    if cfg!(windows) {
        ext == "exe"
    } else {
        (ext == "bin" || ext.is_empty()) && is_executable_file(path)
    }
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

fn no_adopt(_: &Child) -> bool {
    false
}

impl Default for HostOptions {
    fn default() -> Self {
        HostOptions {
            require_approval: true,
            is_runnable: default_is_runnable,
            adopt: no_adopt,
            heartbeat_timeout: Duration::from_secs_f64(manifest::HEARTBEAT_TIMEOUT_SECONDS),
            connection_timeout: Duration::from_secs_f64(manifest::CONNECTION_TIMEOUT_SECONDS),
            action_timeout: Duration::from_secs_f64(manifest::ACTION_TIMEOUT_SECONDS),
            build_dir: None,
        }
    }
}

/// How to start an add-on (`_command` in Python).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    /// Program followed by its arguments (`--api-url`, `--config`, `--log-file`, then extra arguments).
    pub command: Vec<String>,
    /// The `RUBBER_RING_*` variables added to the inherited environment.
    pub env: HashMap<String, String>,
    /// Working directory (the folder of the executable).
    pub cwd: PathBuf,
}

struct Descriptor {
    id: String,
    manifest: Manifest,
    registered: bool,
    connection: Option<&'static str>,
    schema_revision: u64,
    files: Vec<String>,
    executable: Option<PathBuf>,
    native_modules: Vec<PathBuf>,
}

impl Descriptor {
    fn bare(id: &str) -> Descriptor {
        Descriptor {
            id: id.to_string(),
            manifest: Manifest::default(),
            registered: false,
            connection: None,
            schema_revision: 0,
            files: Vec::new(),
            executable: None,
            native_modules: Vec::new(),
        }
    }
}

type ActionAnswer = (bool, String);

struct Pending {
    answer: Mutex<Option<ActionAnswer>>,
    done: Condvar,
}

impl Pending {
    fn finish(&self, ok: bool, output: String) {
        *self.answer.lock().unwrap_or_else(|p| p.into_inner()) = Some((ok, output));
        self.done.notify_all();
    }
}

struct Session {
    token: String,
    queue: Vec<Value>,
    pending: HashMap<String, Arc<Pending>>,
    approved: bool,
}

/// A connection that was ended on purpose; its next poll still hears why (instead of reconnecting blindly).
struct Dismissed {
    when: Instant,
    kind: &'static str,
    delivered: bool,
}

#[derive(Default)]
struct Approvals {
    allowed: BTreeSet<String>,
    denied: BTreeSet<String>,
}

#[derive(Default)]
struct Inner {
    addons: Vec<Descriptor>,
    approvals: Approvals,
    sessions: HashMap<String, Session>,
    dismissed: HashMap<String, Dismissed>,
    processes: HashMap<String, Child>,
    last_errors: HashMap<String, String>,
    tokens: HashMap<String, String>,
    heartbeats: HashMap<String, Instant>,
}

impl Inner {
    fn index(&self, id: &str) -> Option<usize> {
        self.addons.iter().position(|a| a.id == id)
    }

    fn descriptor(&self, id: &str) -> HostResult<&Descriptor> {
        self.addons
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| AddonError::Invalid(format!("Unknown add-on binary: {id}")))
    }

    fn descriptor_mut(&mut self, id: &str) -> HostResult<&mut Descriptor> {
        self.addons
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| AddonError::Invalid(format!("Unknown add-on binary: {id}")))
    }

    fn is_approved(&self, id: &str) -> bool {
        self.sessions.get(id).is_none_or(|s| s.approved)
    }

    fn process_alive(&mut self, id: &str) -> bool {
        matches!(
            self.processes.get_mut(id).map(Child::try_wait),
            Some(Ok(None))
        )
    }
}

/// The add-on platform of the base application.
pub struct AddonHost {
    addons_dir: PathBuf,
    config_dir: PathBuf,
    api_url: String,
    options: HostOptions,
    inner: Mutex<Inner>,
    wake: Condvar,
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A random 64-hex-digit secret (session and registration tokens).
fn new_token() -> String {
    #[cfg(unix)]
    {
        let mut bytes = [0u8; 32];
        if std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .is_ok()
        {
            return bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    format!(
        "{}{}",
        rr_core::util::uuid4_hex(),
        rr_core::util::uuid4_hex()
    )
}

/// Comparison that does not stop at the first differing byte (Python `hmac.compare_digest`).
fn same_secret(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
}

/// Asks the process to end, waits up to `grace`, then kills it.
fn end_process(child: &mut Child, grace: Duration) {
    if matches!(child.try_wait(), Ok(None)) {
        terminate(child);
        let deadline = Instant::now() + grace;
        loop {
            match child.try_wait() {
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                _ => break,
            }
        }
    }
}

fn tail_of(path: &Path, limit: u64) -> String {
    let read = || -> std::io::Result<String> {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(limit)))?;
        let mut raw = Vec::new();
        file.read_to_end(&mut raw)?;
        Ok(String::from_utf8_lossy(&raw).trim().to_string())
    };
    read().unwrap_or_default()
}

impl AddonHost {
    /// Creates the host and scans the add-ons folder.  `config_dir` receives `<id>.json`, `_approvals.json`
    /// and `logs/`.
    pub fn new(
        addons_dir: impl AsRef<Path>,
        config_dir: impl AsRef<Path>,
        api_url: &str,
        options: HostOptions,
    ) -> Result<AddonHost, String> {
        let config_dir = absolute(config_dir.as_ref());
        std::fs::create_dir_all(&config_dir)
            .map_err(|e| format!("cannot create {}: {e}", config_dir.display()))?;
        let addons_dir = absolute(addons_dir.as_ref());
        let _ = std::fs::create_dir_all(&addons_dir);
        let host = AddonHost {
            addons_dir,
            config_dir,
            api_url: api_url.trim_end_matches('/').to_string(),
            options,
            inner: Mutex::new(Inner::default()),
            wake: Condvar::new(),
        };
        {
            let mut g = host.lock();
            host.load_approvals(&mut g);
            host.refresh_locked(&mut g);
        }
        Ok(host)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Folder of the per-add-on settings files (`GET /v1/health` reports it as `addon_config_dir`).
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// The folder scanned for add-on packages.
    pub fn addons_dir(&self) -> &Path {
        &self.addons_dir
    }

    fn config_path(&self, id: &str) -> PathBuf {
        self.config_dir.join(format!("{id}.json"))
    }

    fn log_path(&self, id: &str) -> PathBuf {
        self.config_dir.join("logs").join(format!("{id}.log"))
    }

    // ---- discovery -----------------------------------------------------------------------------------------------

    fn scan_files(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.is_file() {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        walk(&self.addons_dir, &mut files);
        // Linux and macOS programs usually have no extension at all.
        files.retain(|p| {
            let ext = extension(p);
            DISCOVERABLE_EXTENSIONS.contains(&ext.as_str())
                || (cfg!(unix) && ext.is_empty() && is_executable_file(p))
        });
        files.sort();
        files
    }

    fn id_for_file(&self, path: &Path) -> String {
        // addons/<plugin-id>/<program>: nested dependencies stay grouped under the first folder; a binary directly
        // in addons/ uses its own file name.
        let parent = path
            .parent()
            .and_then(|p| p.strip_prefix(&self.addons_dir).ok());
        let identity = parent
            .and_then(|p| p.components().next())
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        manifest::slug(&identity)
    }

    /// Rescans the add-ons folder: removed files lose their UI and process.
    pub fn refresh_discovery(&self) {
        let mut g = self.lock();
        self.refresh_locked(&mut g);
    }

    fn refresh_locked(&self, g: &mut Inner) {
        let mut discovered: Vec<Descriptor> = Vec::new();
        for path in self.scan_files() {
            let id = self.id_for_file(&path);
            let at = discovered
                .iter()
                .position(|d| d.id == id)
                .unwrap_or_else(|| {
                    discovered.push(Descriptor::bare(&id));
                    discovered.len() - 1
                });
            let entry = &mut discovered[at];
            let relative = path
                .strip_prefix(&self.addons_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            entry.files.push(relative);
            if matches!(extension(&path).as_str(), "dll" | "so" | "dylib") {
                entry.native_modules.push(absolute(&path));
            } else if (self.options.is_runnable)(&path) {
                // Several executables: prefer the one named like its package folder.
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if entry.executable.is_none() || stem == id {
                    entry.executable = Some(absolute(&path));
                }
            }
        }

        self.add_built(&mut discovered);

        let removed: Vec<String> = g
            .addons
            .iter()
            .filter(|a| !discovered.iter().any(|d| d.id == a.id) && !g.sessions.contains_key(&a.id))
            .map(|a| a.id.clone())
            .collect();
        for id in &removed {
            if let Some(mut child) = g.processes.remove(id) {
                end_process(&mut child, Duration::from_secs(2));
            }
            self.deactivate_locked(g, id);
            g.addons.retain(|a| &a.id != id);
            g.tokens.remove(id);
            g.last_errors.remove(id);
        }
        for mut fresh in discovered {
            match g.index(&fresh.id) {
                None => g.addons.push(fresh),
                Some(at) => {
                    // The live schema/liveness fields survive; file identity always comes from disk.
                    let current = &mut g.addons[at];
                    fresh.manifest = std::mem::take(&mut current.manifest);
                    fresh.registered = current.registered;
                    fresh.connection = current.connection;
                    fresh.schema_revision = current.schema_revision;
                    g.addons[at] = fresh;
                }
            }
        }
        self.expire_locked(g);
    }

    /// Add-ons lying next to the main program.  One in the add-ons folder with the same id wins.
    fn add_built(&self, discovered: &mut Vec<Descriptor>) {
        let Some(dir) = &self.options.build_dir else {
            return;
        };
        for (id, program) in BUILT_HERE {
            let name = format!("{program}{}", std::env::consts::EXE_SUFFIX);
            let path = dir.join(&name);
            if discovered
                .iter()
                .any(|d| d.id == id && d.executable.is_some())
                || !path.is_file()
                || !(self.options.is_runnable)(&path)
            {
                continue;
            }
            let at = discovered
                .iter()
                .position(|d| d.id == id)
                .unwrap_or_else(|| {
                    discovered.push(Descriptor::bare(id));
                    discovered.len() - 1
                });
            discovered[at].files.push(name);
            discovered[at].executable = Some(absolute(&path));
        }
    }

    fn expire_locked(&self, g: &mut Inner) {
        let now = Instant::now();
        let stale: Vec<String> = g
            .heartbeats
            .iter()
            .filter(|(id, seen)| {
                let limit = if g.sessions.contains_key(*id) {
                    self.options.connection_timeout
                } else {
                    self.options.heartbeat_timeout
                };
                now.duration_since(**seen) > limit
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.deactivate_locked(g, &id);
        }
    }

    fn close_session_locked(&self, g: &mut Inner, id: &str, notify: Option<&'static str>) {
        let Some(session) = g.sessions.remove(id) else {
            return;
        };
        if let Some(kind) = notify {
            let now = Instant::now();
            g.dismissed
                .retain(|_, d| now.duration_since(d.when) < Duration::from_secs(120));
            g.dismissed.insert(
                session.token.clone(),
                Dismissed {
                    when: now,
                    kind,
                    delivered: false,
                },
            );
        }
        for pending in session.pending.values() {
            pending.finish(false, "The add-on disconnected before it answered.".into());
        }
        self.wake.notify_all();
    }

    /// Drops the live schema and connection of an add-on (it left, expired or was stopped); a folder add-on keeps
    /// its row so that it can be started again.
    fn deactivate_locked(&self, g: &mut Inner, id: &str) {
        let Some(at) = g.index(id) else {
            return;
        };
        self.close_session_locked(g, id, None);
        g.heartbeats.remove(id);
        g.tokens.remove(id);
        if g.addons[at].files.is_empty() {
            g.addons.remove(at);
            return;
        }
        let d = &mut g.addons[at];
        d.manifest = Manifest::default();
        d.registered = false;
        d.connection = None;
        d.schema_revision += 1;
    }

    /// Test and housekeeping hook: forgets the live state of an add-on like a base restart would.
    pub fn deactivate_runtime(&self, id: &str) {
        let mut g = self.lock();
        self.deactivate_locked(&mut g, id);
    }

    /// Drops add-ons whose heartbeat or poll stopped; called by the housekeeping thread.
    pub fn housekeeping(&self) {
        let mut g = self.lock();
        self.expire_locked(&mut g);
        for id in g.processes.keys().cloned().collect::<Vec<_>>() {
            self.process_status_locked(&mut g, &id);
        }
    }

    // ---- config files --------------------------------------------------------------------------------------------

    fn read_config(&self, id: &str) -> Map<String, Value> {
        std::fs::read_to_string(self.config_path(id))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn write_config(&self, id: &str, config: &Map<String, Value>) -> HostResult<()> {
        let text =
            serde_json::to_string_pretty(config).map_err(|e| AddonError::Invalid(e.to_string()))?;
        write_private(&self.config_path(id), &text)
    }

    /// The config an add-on gets: its schema defaults overlaid with the saved values (secrets included).
    fn full_config(&self, g: &Inner, id: &str) -> Map<String, Value> {
        let stored = self.read_config(id);
        match g.descriptor(id) {
            Ok(d) => manifest::merge_with_defaults(&d.manifest, &stored),
            Err(_) => stored,
        }
    }

    fn apply_defaults(&self, g: &Inner, id: &str) -> HostResult<Map<String, Value>> {
        let mut config = self.read_config(id);
        if manifest::fill_missing_defaults(&g.descriptor(id)?.manifest, &mut config) {
            self.write_config(id, &config)?;
        }
        Ok(config)
    }

    fn public_locked(&self, g: &Inner, id: &str, config: Option<Map<String, Value>>) -> Value {
        let config = config.unwrap_or_else(|| self.full_config(g, id));
        let manifest = g
            .descriptor(id)
            .map(|d| d.manifest.clone())
            .unwrap_or_default();
        manifest::redact(&manifest, &Value::Object(config))
    }

    /// The settings for the panel: secrets blanked, `<key>_set` tells whether one is stored.
    pub fn public_config(&self, id: &str) -> HostResult<Value> {
        let g = self.lock();
        g.descriptor(id)?;
        Ok(self.public_locked(&g, id, None))
    }

    // ---- approvals -----------------------------------------------------------------------------------------------

    fn approvals_path(&self) -> PathBuf {
        // Ids cannot start with "_", so no add-on can collide with it.
        self.config_dir.join("_approvals.json")
    }

    fn load_approvals(&self, g: &mut Inner) {
        let Some(stored) = std::fs::read_to_string(self.approvals_path())
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return;
        };
        let pick = |key: &str| -> BTreeSet<String> {
            stored
                .get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|s| manifest::is_valid_addon_id(s))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        g.approvals = Approvals {
            allowed: pick("allowed"),
            denied: pick("denied"),
        };
    }

    fn save_approvals(&self, g: &Inner) -> HostResult<()> {
        let body = json!({"allowed": g.approvals.allowed, "denied": g.approvals.denied});
        let text =
            serde_json::to_string_pretty(&body).map_err(|e| AddonError::Invalid(e.to_string()))?;
        write_atomic(&self.approvals_path(), &text, false)
    }

    /// The user allows or denies a program that connected over HTTP (the decision is remembered).
    pub fn decide(&self, id: &str, allow: bool) -> HostResult<Value> {
        let id = id.trim();
        if !manifest::is_valid_addon_id(id) {
            return invalid("Unknown add-on id.");
        }
        let mut g = self.lock();
        {
            let approvals = &mut g.approvals;
            let (add, remove) = if allow {
                (&mut approvals.allowed, &mut approvals.denied)
            } else {
                (&mut approvals.denied, &mut approvals.allowed)
            };
            add.insert(id.to_string());
            remove.remove(id);
        }
        self.save_approvals(&g)?;
        let waiting = g.sessions.get(id).map(|s| s.approved);
        if allow && waiting == Some(false) {
            let config = self.apply_defaults(&g, id)?;
            if let Some(session) = g.sessions.get_mut(id) {
                session.approved = true;
                session
                    .queue
                    .push(json!({"type": "approved", "config": config}));
            }
            self.wake.notify_all();
        } else if !allow && waiting.is_some() {
            self.close_session_locked(&mut g, id, Some("denied"));
            self.deactivate_locked(&mut g, id);
        }
        Ok(json!({"addon_id": id, "allowed": allow}))
    }

    /// Forgets every decision: programs ask again the next time they connect.
    pub fn reset_approvals(&self) -> HostResult<Value> {
        let mut g = self.lock();
        g.approvals = Approvals::default();
        self.save_approvals(&g)?;
        Ok(json!({"allowed": [], "denied": []}))
    }

    // ---- registration of folder add-ons ---------------------------------------------------------------------------

    fn check_registration_token(g: &Inner, id: &str, token: &str, what: &str) -> HostResult<()> {
        let expected = g.tokens.get(id).map_or("", String::as_str);
        if expected.is_empty() || token.is_empty() || !same_secret(expected, token) {
            return Err(AddonError::Permission(what.to_string()));
        }
        Ok(())
    }

    /// `POST /v1/addons/register`: a process started by the base announces its controls.
    pub fn register_runtime(
        &self,
        id: &str,
        token: &str,
        raw_manifest: &Value,
    ) -> HostResult<Value> {
        let mut g = self.lock();
        g.descriptor(id)?;
        Self::check_registration_token(
            &g,
            id,
            token,
            "Add-on registration token is invalid or expired. Launch the add-on from the Add-ons page.",
        )?;
        let parsed = Manifest::parse(raw_manifest)?;
        let revision = {
            let d = g.descriptor_mut(id)?;
            d.manifest = parsed;
            d.schema_revision += 1;
            d.registered = true;
            d.connection = Some("process");
            d.schema_revision
        };
        g.heartbeats.insert(id.to_string(), Instant::now());
        self.apply_defaults(&g, id)?;
        Ok(json!({"registered": true, "addon_id": id, "schema_revision": revision}))
    }

    /// `POST /v1/addons/heartbeat`.
    pub fn heartbeat(&self, id: &str, token: &str) -> HostResult<Value> {
        let mut g = self.lock();
        g.descriptor(id)?;
        Self::check_registration_token(
            &g,
            id,
            token,
            "Add-on heartbeat token is invalid or expired.",
        )?;
        if !g.descriptor(id)?.registered {
            return Err(AddonError::Permission(
                "Add-on has not registered its controls.".into(),
            ));
        }
        g.heartbeats.insert(id.to_string(), Instant::now());
        Ok(json!({"ok": true, "addon_id": id}))
    }

    // ---- HTTP connections ----------------------------------------------------------------------------------------

    /// `POST /v1/addons/connect`: a program that is already running connects itself.  The reply carries the
    /// session token.  While a connection is alive nobody else can take its id unless they hold that token.
    pub fn connect_external(
        &self,
        id: &str,
        raw_manifest: &Value,
        current_token: &str,
    ) -> HostResult<Value> {
        let id = id.trim();
        if !manifest::is_valid_addon_id(id) {
            return invalid(manifest::BAD_ID_MESSAGE);
        }
        let parsed = Manifest::parse(raw_manifest)?;
        let mut g = self.lock();
        self.expire_locked(&mut g);
        if g.process_alive(id) {
            return Err(AddonError::Conflict(format!(
                "'{id}' is running as a process started by Rubber Ring; stop it first."
            )));
        }
        if g.descriptor(id).is_ok_and(|d| d.registered) {
            let expected = g.tokens.get(id).map_or("", String::as_str);
            if expected.is_empty()
                || current_token.is_empty()
                || !same_secret(expected, current_token)
            {
                return Err(AddonError::Conflict(format!(
                    "'{id}' is already connected. Disconnect it first, or pass its current token."
                )));
            }
        }
        if self.options.require_approval && g.approvals.denied.contains(id) {
            return Err(AddonError::Denied(format!(
                "'{id}' was denied in the Rubber Ring panel. Use \"Forget add-on decisions\" there to ask again."
            )));
        }
        let approved = !self.options.require_approval || g.approvals.allowed.contains(id);
        self.close_session_locked(&mut g, id, None);
        if g.index(id).is_none() {
            g.addons.push(Descriptor::bare(id));
        }
        let revision = {
            let d = g.descriptor_mut(id)?;
            d.manifest = parsed;
            d.schema_revision += 1;
            d.registered = true;
            d.connection = Some("http");
            d.schema_revision
        };
        let token = new_token();
        g.tokens.insert(id.to_string(), token.clone());
        g.heartbeats.insert(id.to_string(), Instant::now());
        g.last_errors.remove(id);
        g.sessions.insert(
            id.to_string(),
            Session {
                token: token.clone(),
                queue: Vec::new(),
                pending: HashMap::new(),
                approved,
            },
        );
        let config = if approved {
            self.apply_defaults(&g, id)?
        } else {
            Map::new()
        };
        Ok(json!({
            "connected": true, "addon_id": id, "token": token, "api_version": manifest::API_VERSION,
            "approval": if approved { "approved" } else { "pending" },
            "schema_revision": revision,
            "config": config, "config_path": self.config_path(id).to_string_lossy(),
            "poll_url": format!("{}/v1/addons/{id}/poll", self.api_url),
            "poll_wait_seconds": manifest::POLL_WAIT_SECONDS,
            "timeout_seconds": self.options.connection_timeout.as_secs_f64(),
        }))
    }

    fn session_mut<'a>(g: &'a mut Inner, id: &str, token: &str) -> HostResult<&'a mut Session> {
        let session = g
            .sessions
            .get_mut(id)
            .ok_or_else(|| AddonError::Gone(format!("'{id}' is not connected.")))?;
        if token.is_empty() || !same_secret(&session.token, token) {
            return Err(AddonError::Permission(
                "The add-on connection token is invalid.".into(),
            ));
        }
        Ok(session)
    }

    /// Long-poll: hands over queued settings/action messages, or an empty list after `wait` seconds.
    pub fn poll(&self, id: &str, token: &str, wait: f64) -> HostResult<Value> {
        let wait = if wait.is_finite() {
            wait.clamp(0.0, manifest::POLL_WAIT_SECONDS)
        } else {
            manifest::POLL_WAIT_SECONDS
        };
        let deadline = Instant::now() + Duration::from_secs_f64(wait);
        let mut g = self.lock();
        if !g.sessions.contains_key(id) && !token.is_empty() {
            if let Some(ended) = g.dismissed.get_mut(token) {
                ended.delivered = true;
                let kind = ended.kind;
                self.wake.notify_all();
                return Ok(json!({"messages": [{"type": kind}], "schema_revision": 0}));
            }
        }
        Self::session_mut(&mut g, id, token)?;
        g.heartbeats.insert(id.to_string(), Instant::now());
        loop {
            // Re-resolve every round: the session may have been closed while we slept.
            if !g.sessions.contains_key(id) {
                if let Some(ended) = g.dismissed.get_mut(token) {
                    ended.delivered = true;
                    let kind = ended.kind;
                    self.wake.notify_all();
                    return Ok(json!({"messages": [{"type": kind}], "schema_revision": 0}));
                }
                return Err(AddonError::Gone(format!("'{id}' was disconnected.")));
            }
            let session = Self::session_mut(&mut g, id, token)?;
            if !session.queue.is_empty() {
                let messages = std::mem::take(&mut session.queue);
                g.heartbeats.insert(id.to_string(), Instant::now());
                self.wake.notify_all();
                let revision = g.descriptor(id).map_or(0, |d| d.schema_revision);
                return Ok(json!({"messages": messages, "schema_revision": revision}));
            }
            let now = Instant::now();
            if now >= deadline {
                g.heartbeats.insert(id.to_string(), now);
                let revision = g.descriptor(id).map_or(0, |d| d.schema_revision);
                return Ok(json!({"messages": [], "schema_revision": revision}));
            }
            g = self
                .wake
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// `POST /v1/addons/<id>/results`.
    pub fn post_result(
        &self,
        id: &str,
        token: &str,
        request_id: &str,
        ok: bool,
        output: &str,
    ) -> HostResult<Value> {
        let mut g = self.lock();
        let session = Self::session_mut(&mut g, id, token)?;
        let Some(pending) = session.pending.remove(request_id) else {
            return invalid("Unknown or expired request id.");
        };
        pending.finish(ok, output.chars().take(4000).collect());
        Ok(json!({"accepted": true}))
    }

    /// `POST /v1/addons/<id>/disconnect`.
    pub fn disconnect_external(&self, id: &str, token: &str) -> HostResult<Value> {
        let mut g = self.lock();
        Self::session_mut(&mut g, id, token)?;
        self.close_session_locked(&mut g, id, None);
        self.deactivate_locked(&mut g, id);
        Ok(json!({"disconnected": true}))
    }

    /// `GET /v1/addons/<id>/config`: the add-on's own, unredacted settings.
    pub fn get_config(&self, id: &str, token: &str) -> HostResult<Value> {
        let mut g = self.lock();
        Self::session_mut(&mut g, id, token)?;
        if !g.is_approved(id) {
            return Ok(json!({})); // nothing is shared before the user allowed the add-on
        }
        Ok(Value::Object(self.full_config(&g, id)))
    }

    fn push_config(&self, g: &mut Inner, id: &str) -> bool {
        let config = self.full_config(g, id);
        let Some(session) = g.sessions.get_mut(id).filter(|s| s.approved) else {
            return false;
        };
        session.queue.retain(|m| m["type"] != "config");
        let excess = session
            .queue
            .len()
            .saturating_sub(manifest::MAX_QUEUED_MESSAGES);
        session.queue.drain(..excess);
        session
            .queue
            .push(json!({"type": "config", "config": config}));
        self.wake.notify_all();
        true
    }

    fn run_http_action(&self, id: &str, action: &manifest::Action) -> HostResult<Value> {
        let (request_id, pending) = {
            let mut g = self.lock();
            let Some(session) = g.sessions.get_mut(id) else {
                return invalid("The add-on is not connected.");
            };
            if session.queue.len() >= manifest::MAX_QUEUED_MESSAGES {
                return invalid("The add-on is not picking up requests.");
            }
            let request_id = new_token()[..16].to_string();
            let pending = Arc::new(Pending {
                answer: Mutex::new(None),
                done: Condvar::new(),
            });
            session.pending.insert(request_id.clone(), pending.clone());
            session.queue.push(json!({"type": "action", "request_id": request_id, "action": action.id, "args": action.args}));
            self.wake.notify_all();
            (request_id, pending)
        };
        let deadline = Instant::now() + self.options.action_timeout;
        let answer = {
            let mut slot = pending.answer.lock().unwrap_or_else(|p| p.into_inner());
            while slot.is_none() {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                slot = pending
                    .done
                    .wait_timeout(slot, deadline - now)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            }
            slot.take()
        };
        let Some((ok, output)) = answer else {
            if let Some(session) = self.lock().sessions.get_mut(id) {
                session.pending.remove(&request_id);
            }
            return Err(AddonError::Timeout(format!(
                "The add-on did not answer '{}' within {:.0} seconds.",
                action.id,
                self.options.action_timeout.as_secs_f64()
            )));
        };
        if !ok {
            let message = if output.is_empty() {
                "Action failed.".to_string()
            } else {
                output
            };
            self.lock()
                .last_errors
                .insert(id.to_string(), message.clone());
            return invalid(message);
        }
        Ok(json!({"ok": true, "output": output, "message": action_message(action)}))
    }

    // ---- settings ------------------------------------------------------------------------------------------------

    /// `POST /addons/<id>/config`: validates and saves settings from the panel, pushes them to a connected add-on
    /// or restarts a launched one.  Returns the redacted config.
    pub fn save_config(&self, id: &str, payload: &Value) -> HostResult<Value> {
        let mut g = self.lock();
        g.descriptor(id)?;
        if !g.is_approved(id) {
            return Err(AddonError::Permission("Allow this add-on first.".into()));
        }
        let stored = self.read_config(id);
        let applied = manifest::apply_settings(&g.descriptor(id)?.manifest, &stored, payload)?;
        self.write_config(id, &applied.config)?;
        let restarted = applied.changed && g.process_alive(id);
        if restarted {
            self.stop_locked(&mut g, id)?;
            self.start_locked(&mut g, id)?;
        }
        let pushed = applied.changed && self.push_config(&mut g, id);
        let mut public = self.public_locked(&g, id, Some(applied.config));
        if let Value::Object(map) = &mut public {
            if restarted {
                map.insert("_restarted_to_apply".into(), Value::Bool(true));
            }
            if pushed {
                map.insert("_sent_to_addon".into(), Value::Bool(true));
            }
        }
        Ok(public)
    }

    // ---- logs ----------------------------------------------------------------------------------------------------

    /// The last `lines` lines (at most 64 KiB) of an add-on's log file; `None` for an unknown add-on.
    pub fn read_log(&self, id: &str, lines: usize) -> Option<Value> {
        if !manifest::is_valid_addon_id(id) {
            return None;
        }
        let lines = lines.clamp(1, 1000);
        let path = self.log_path(id);
        {
            let g = self.lock();
            if g.index(id).is_none() && !g.sessions.contains_key(id) && !path.exists() {
                return None;
            }
        }
        let read = || -> std::io::Result<(u64, Vec<u8>)> {
            let mut file = std::fs::File::open(&path)?;
            let size = file.metadata()?.len();
            file.seek(SeekFrom::Start(
                size.saturating_sub(manifest::MAX_LOG_BYTES),
            ))?;
            let mut raw = Vec::new();
            file.read_to_end(&mut raw)?;
            Ok((size, raw))
        };
        let Ok((size, raw)) = read() else {
            return Some(json!({
                "addon_id": id, "available": false, "text": "",
                "note": "This add-on has no log file here. Add-ons that connect over HTTP keep their own logs.",
            }));
        };
        let mut text = String::from_utf8_lossy(&raw).into_owned();
        if size > manifest::MAX_LOG_BYTES {
            // The first line is probably cut in half.
            text = text
                .split_once('\n')
                .map_or(String::new(), |(_, rest)| rest.to_string());
        }
        let all: Vec<&str> = text.lines().collect();
        let tail = all[all.len().saturating_sub(lines)..].join("\n");
        let raw_lines = String::from_utf8_lossy(&raw).lines().count();
        Some(json!({
            "addon_id": id, "available": true, "text": tail, "size": size,
            "truncated": size > manifest::MAX_LOG_BYTES || raw_lines > lines,
        }))
    }

    // ---- processes -----------------------------------------------------------------------------------------------

    /// How to start an add-on (also creates its registration token).
    pub fn launch_spec(&self, id: &str, extra_args: &[String]) -> HostResult<LaunchSpec> {
        let mut g = self.lock();
        self.launch_spec_locked(&mut g, id, extra_args)
    }

    fn launch_spec_locked(
        &self,
        g: &mut Inner,
        id: &str,
        extra_args: &[String],
    ) -> HostResult<LaunchSpec> {
        let d = g.descriptor(id)?;
        let Some(executable) = d.executable.clone() else {
            if !d.native_modules.is_empty() {
                return invalid(
                    "This add-on package contains only native DLL/SO modules; it needs a compatible executable host to run.",
                );
            }
            return invalid(format!("No runnable executable was found for {id}."));
        };
        let executable = absolute(&executable);
        let config_path = self.config_path(id);
        let mut command = vec![
            executable.to_string_lossy().into_owned(),
            "--api-url".into(),
            self.api_url.clone(),
            "--config".into(),
            config_path.to_string_lossy().into_owned(),
            "--log-file".into(),
            self.log_path(id).to_string_lossy().into_owned(),
        ];
        command.extend(extra_args.iter().cloned());
        let token = g
            .tokens
            .entry(id.to_string())
            .or_insert_with(new_token)
            .clone();
        let env = HashMap::from([
            ("RUBBER_RING_BASE_URL".to_string(), self.api_url.clone()),
            ("RUBBER_RING_ADDON_ID".to_string(), id.to_string()),
            (
                "RUBBER_RING_ADDON_CONFIG".to_string(),
                config_path.to_string_lossy().into_owned(),
            ),
            ("RUBBER_RING_ADDON_REGISTRATION_TOKEN".to_string(), token),
            (
                "RUBBER_RING_ADDON_REGISTER_URL".to_string(),
                format!("{}/v1/addons/register", self.api_url),
            ),
            (
                "RUBBER_RING_PARENT_PID".to_string(),
                std::process::id().to_string(),
            ),
        ]);
        let cwd = executable
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        Ok(LaunchSpec { command, env, cwd })
    }

    fn base_command(spec: &LaunchSpec) -> Command {
        let mut command = Command::new(&spec.command[0]);
        command
            .args(&spec.command[1..])
            .current_dir(&spec.cwd)
            .envs(&spec.env);
        command.stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        command
    }

    fn process_status_locked(&self, g: &mut Inner, id: &str) -> Value {
        let mut running_pid = None;
        let mut exited = None;
        if let Some(child) = g.processes.get_mut(id) {
            match child.try_wait() {
                Ok(None) => running_pid = Some(child.id()),
                Ok(Some(status)) => exited = Some(status),
                Err(_) => exited = Some(Default::default()),
            }
        }
        if let Some(status) = exited {
            g.processes.remove(id);
            if !status.success() && !g.last_errors.contains_key(id) {
                let tail = tail_of(&self.log_path(id), 1800);
                let message = if tail.is_empty() {
                    match status.code() {
                        Some(code) => format!("Process exited with code {code}."),
                        None => "Process was terminated.".to_string(),
                    }
                } else {
                    tail
                };
                g.last_errors.insert(id.to_string(), message);
            }
            self.deactivate_locked(g, id);
        }
        json!({"running": running_pid.is_some(), "pid": running_pid, "last_error": g.last_errors.get(id)})
    }

    /// `POST /addons/<id>/start`.
    pub fn start(&self, id: &str) -> HostResult<Value> {
        let mut g = self.lock();
        self.start_locked(&mut g, id)
    }

    fn start_locked(&self, g: &mut Inner, id: &str) -> HostResult<Value> {
        // Files copied in since the last look (a new build, a new add-on) count too.
        if g.descriptor(id).map_or(true, |d| d.executable.is_none()) {
            self.refresh_locked(g);
        }
        g.descriptor(id)?;
        if g.sessions.contains_key(id) {
            return invalid(
                "This add-on is already connected over HTTP; it manages its own process.",
            );
        }
        let current = self.process_status_locked(g, id);
        if current["running"] == Value::Bool(true) {
            return Ok(current);
        }
        if g.descriptor(id)?.executable.is_none() {
            return invalid(
                "No executable is present in this add-on folder. Add a runnable .exe/.bin alongside any native DLL files.",
            );
        }
        g.last_errors.remove(id);
        g.tokens.insert(id.to_string(), new_token());
        let spec = self.launch_spec_locked(g, id, &[])?;
        let log_path = self.log_path(id);
        if let Some(parent) = log_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| AddonError::Invalid(e.to_string()))?;
        }
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| AddonError::Invalid(e.to_string()))?;
        let log_err = log
            .try_clone()
            .map_err(|e| AddonError::Invalid(e.to_string()))?;
        let child = Self::base_command(&spec)
            .stdout(log)
            .stderr(log_err)
            .spawn()
            .map_err(|e| AddonError::Invalid(format!("Could not start {id}: {e}")))?;
        (self.options.adopt)(&child);
        g.processes.insert(id.to_string(), child);
        std::thread::sleep(Duration::from_millis(100));
        let status = self.process_status_locked(g, id);
        if status["running"] != Value::Bool(true) {
            let message = status["last_error"].as_str().map_or_else(
                || format!("{id} exited immediately. Check its add-on log."),
                str::to_string,
            );
            return invalid(message);
        }
        Ok(status)
    }

    /// `POST /addons/<id>/stop`: an HTTP connection is disconnected, a launched process is ended.
    pub fn stop(&self, id: &str) -> HostResult<Value> {
        let mut g = self.lock();
        self.stop_locked(&mut g, id)
    }

    fn stop_locked(&self, g: &mut Inner, id: &str) -> HostResult<Value> {
        g.descriptor(id)?;
        if g.sessions.contains_key(id) {
            self.close_session_locked(g, id, Some("disconnect"));
            self.deactivate_locked(g, id);
            return Ok(json!({"running": false, "pid": null, "last_error": null}));
        }
        if let Some(mut child) = g.processes.remove(id) {
            end_process(&mut child, Duration::from_secs(4));
        }
        self.deactivate_locked(g, id);
        g.tokens.remove(id);
        Ok(self.process_status_locked(g, id))
    }

    /// `POST /addons/<id>/actions/<action>`.
    pub fn run_action(&self, id: &str, action_id: &str) -> HostResult<Value> {
        let (action, over_http) = {
            let g = self.lock();
            let d = g.descriptor(id)?;
            let Some(action) = d.manifest.action(action_id).cloned() else {
                return invalid(format!("Unknown action '{action_id}' for add-on '{id}'."));
            };
            if g.sessions.contains_key(id) && !g.is_approved(id) {
                return Err(AddonError::Permission("Allow this add-on first.".into()));
            }
            (action, g.sessions.contains_key(id))
        };
        if over_http {
            return self.run_http_action(id, &action);
        }
        let spec = self.launch_spec(id, &action.args)?;
        let output_path = self
            .config_dir
            .join("logs")
            .join(format!("{id}.action.tmp"));
        if let Some(parent) = output_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let out =
            std::fs::File::create(&output_path).map_err(|e| AddonError::Invalid(e.to_string()))?;
        let err = out
            .try_clone()
            .map_err(|e| AddonError::Invalid(e.to_string()))?;
        let mut child = Self::base_command(&spec)
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| AddonError::Invalid(format!("Could not run {id}: {e}")))?;
        (self.options.adopt)(&child);
        let deadline = Instant::now() + self.options.action_timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(15))
                }
                _ => break None,
            }
        };
        let Some(status) = status else {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&output_path);
            return invalid(format!(
                "The action '{action_id}' timed out after {:.0} seconds.",
                self.options.action_timeout.as_secs_f64()
            ));
        };
        let output = String::from_utf8_lossy(&std::fs::read(&output_path).unwrap_or_default())
            .trim()
            .to_string();
        let _ = std::fs::remove_file(&output_path);
        if !status.success() {
            let detail = if output.is_empty() {
                format!(
                    "Action failed with exit code {}.",
                    status.code().unwrap_or(-1)
                )
            } else {
                output
            };
            self.lock()
                .last_errors
                .insert(id.to_string(), detail.clone());
            return invalid(detail);
        }
        Ok(json!({"ok": true, "output": output, "message": action_message(&action)}))
    }

    // ---- listing -------------------------------------------------------------------------------------------------

    /// `GET /addons`.
    pub fn list_addons(&self, integrations: &Map<String, Value>) -> Value {
        let mut g = self.lock();
        self.refresh_locked(&mut g);
        let mut items = Vec::new();
        let ids: Vec<String> = g.addons.iter().map(|a| a.id.clone()).collect();
        for id in ids {
            let process = self.process_status_locked(&mut g, &id);
            // The status check may have deactivated or removed the entry.
            let Some(d) = g.addons.iter().find(|a| a.id == id) else {
                continue;
            };
            let over_http = g.sessions.contains_key(&id);
            let waiting = over_http && !g.is_approved(&id);
            let registered = d.registered && g.heartbeats.contains_key(&id) && !waiting;
            let shown = registered || waiting;
            let integration_status = if registered {
                integrations.get(&id).and_then(|i| i.get("status")).cloned()
            } else {
                None
            };
            items.push(json!({
                "id": id,
                "name": if shown { d.manifest.name.clone() } else { manifest::pretty_name(&id) },
                "approval": if waiting { json!("pending") } else { Value::Null },
                "description": if registered { d.manifest.description.clone() } else { String::new() },
                "file_label": d.files.join(", "),
                "files": d.files,
                "settings": if registered { d.manifest.settings.iter().map(|s| s.to_json()).collect() } else { Vec::new() },
                "actions": if registered { d.manifest.actions.iter().map(|a| a.to_json()).collect() } else { Vec::new() },
                "schema_revision": d.schema_revision,
                "registered": registered,
                "config": self.public_locked(&g, &id, None),
                "running": process["running"] == Value::Bool(true) || over_http,
                "connection": if shown { d.connection.map_or(Value::Null, |c| json!(c)) } else { Value::Null },
                "pid": process["pid"],
                "last_error": process["last_error"],
                "integration_status": integration_status,
                "launchable": d.executable.is_some() && !over_http,
                "origin": if d.files.is_empty() { "connection" } else { "folder" },
                "native_modules": d.native_modules.iter()
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect::<Vec<_>>(),
            }));
        }
        json!({"addons": items, "folder": self.addons_dir.to_string_lossy()})
    }

    // ---- shutdown ------------------------------------------------------------------------------------------------

    /// Rubber Ring is quitting: connected programs are told to shut down (they get `grace` seconds to hear it),
    /// launched add-ons are stopped.
    pub fn close(&self, grace: f64) {
        self.announce_shutdown(grace);
        let mut g = self.lock();
        for child in g.processes.values_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                terminate(child);
            }
        }
        let ids: Vec<String> = g.addons.iter().map(|a| a.id.clone()).collect();
        for id in ids {
            let _ = self.stop_locked(&mut g, &id);
        }
        Self::kill_children(&mut g);
    }

    fn announce_shutdown(&self, grace: f64) {
        let mut g = self.lock();
        let ids: Vec<String> = g.sessions.keys().cloned().collect();
        let mut tokens = Vec::new();
        for id in ids {
            if let Some(session) = g.sessions.get(&id) {
                tokens.push(session.token.clone());
            }
            self.close_session_locked(&mut g, &id, Some("shutdown"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(grace.max(0.0));
        // The add-on's next poll collects the message; wait until every one did (or the grace time is over).
        while tokens
            .iter()
            .any(|t| g.dismissed.get(t).is_some_and(|d| !d.delivered))
        {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            g = self
                .wake
                .wait_timeout(g, (deadline - now).min(Duration::from_millis(50)))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    fn kill_children(g: &mut Inner) {
        for (_, mut child) in g.processes.drain() {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

impl Drop for AddonHost {
    /// Last resort: no launched add-on may outlive Rubber Ring.
    fn drop(&mut self) {
        let g = self.inner.get_mut().unwrap_or_else(|p| p.into_inner());
        Self::kill_children(g);
    }
}

fn action_message(action: &manifest::Action) -> String {
    if !action.description.is_empty() {
        action.description.clone()
    } else if !action.label.is_empty() {
        action.label.clone()
    } else {
        "Action completed.".to_string()
    }
}

fn write_atomic(path: &Path, text: &str, private: bool) -> HostResult<()> {
    let temporary = path.with_extension("json.tmp");
    let io = |e: std::io::Error| AddonError::Invalid(e.to_string());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let _ = private;
        let mut file = options.open(&temporary).map_err(io)?;
        file.write_all(text.as_bytes()).map_err(io)?;
    }
    std::fs::rename(&temporary, path).map_err(io)
}

fn write_private(path: &Path, text: &str) -> HostResult<()> {
    write_atomic(path, text, true)
}

/// Lowercase text of a JSON value as Python `str()` would show it (ids in request bodies).
pub(crate) fn text_of(value: Option<&Value>) -> String {
    value.map_or_else(String::new, pyval::to_str)
}

#[cfg(test)]
mod build_dir_tests {
    use super::*;

    fn any_file(path: &Path) -> bool {
        path.is_file()
    }

    #[test]
    fn programs_from_cargo_build_are_found_and_the_addons_folder_wins() {
        let root = std::env::temp_dir().join(format!("rr-built-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let packaged = root.join("addons").join("scheduler");
        std::fs::create_dir_all(&packaged).unwrap();
        let file = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
        for name in ["RubberRingScheduler", "RubberRingAddonOrbit", "Unrelated"] {
            std::fs::write(root.join(file(name)), "x").unwrap();
        }
        std::fs::write(packaged.join(file("RubberRingScheduler")), "x").unwrap();
        #[cfg(unix)]
        {
            // only files marked as programs count here
            use std::os::unix::fs::PermissionsExt;
            let program = packaged.join("RubberRingScheduler");
            std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let host = AddonHost::new(
            root.join("addons"),
            root.join("user"),
            "http://127.0.0.1:1",
            HostOptions {
                is_runnable: any_file,
                build_dir: Some(root.clone()),
                ..HostOptions::default()
            },
        )
        .unwrap();
        let g = host.lock();
        let mut ids: Vec<&str> = g.addons.iter().map(|a| a.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["addon-orbit", "scheduler"]);
        let scheduler = g
            .descriptor("scheduler")
            .ok()
            .and_then(|d| d.executable.clone());
        assert!(scheduler.unwrap().starts_with(absolute(&packaged)));
        drop(g);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A new add-on crate must be added to `BUILT_HERE`.
    #[test]
    fn every_addon_crate_is_listed() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut found = 0;
        for entry in std::fs::read_dir(crates).unwrap().flatten() {
            if !entry.file_name().to_string_lossy().starts_with("addon-") {
                continue;
            }
            let manifest = std::fs::read_to_string(entry.path().join("Cargo.toml")).unwrap();
            assert!(
                BUILT_HERE
                    .iter()
                    .any(|(_, program)| manifest.contains(&format!("\"{program}\""))),
                "{manifest}"
            );
            found += 1;
        }
        assert_eq!(found, BUILT_HERE.len());
    }
}
