//! `connect_addon`: keeps an add-on's controls in the Rubber Ring panel (port of `rubber_ring/addon_sdk.py`).
//!
//! Two ways in, one call:
//! * **Started by Rubber Ring** (`RUBBER_RING_ADDON_ID` + `RUBBER_RING_ADDON_REGISTRATION_TOKEN` set): register
//!   once with that token, then send a heartbeat every 4 s.
//! * **Started by anyone else**: `POST /v1/addons/connect`, then long-poll for settings, approval and actions;
//!   reconnect whenever the link breaks, and wait for Rubber Ring when it is not running yet.
//!
//! A background thread does the work; nothing here panics or blocks the caller after [`connect_addon`] returns.

use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cli::read_config_file;
use crate::client::{base_url_from_environment, Client};
use crate::http::{Http, Reply};
use crate::logger::Logger;
use crate::manifest::manifest_problems;

/// Answers a button press: `Ok(text)` is shown in the panel, `Err(text)` is reported as a failure.
pub type ActionHandler = Arc<dyn Fn(&str, &[String]) -> Result<String, String> + Send + Sync>;
/// Receives the full settings after the user saved them (and once when the user allowed the add-on).
pub type ConfigHandler = Arc<dyn Fn(&Value) + Send + Sync>;
/// Called once when Rubber Ring quits (or vanished); stop cleanly here.
pub type ShutdownHandler = Arc<dyn Fn() + Send + Sync>;

/// The add-on API version this SDK was written for.
pub const SUPPORTED_API_VERSION: u32 = 1;

/// How the add-on reached Rubber Ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Started by Rubber Ring from the `addons/` folder: registration token + heartbeat.
    Process,
    /// Connected over HTTP: connect + long-poll.
    Http,
}

/// The user's decision on an HTTP-connected add-on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// Waiting for Allow / Deny in the panel; settings and controls stay hidden.
    Pending,
    Approved,
}

/// Why the connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Rubber Ring sent `shutdown` (it is quitting).
    Shutdown,
    /// Rubber Ring was unreachable for 20 s after it had been talked to (it crashed).
    BaseGone,
    /// The user pressed Disconnect in the panel.
    Disconnected,
    /// The user pressed Deny; connecting again is answered with 403.
    Denied,
    /// [`Connection::close`] (or dropping the last handle).
    Closed,
}

/// Intervals; the defaults are the protocol's.  Tests shrink them.
#[derive(Debug, Clone)]
pub struct Timings {
    pub heartbeat_interval: Duration,
    pub reconnect_delay: Duration,
    pub poll_wait: Duration,
    pub action_timeout: Duration,
    /// Unreachable this long after contact: Rubber Ring is gone.
    pub base_gone: Duration,
    /// Time to stop cleanly after a shutdown before the process is ended.
    pub shutdown_grace: Duration,
    pub register_retries: u32,
    pub register_retry_delay: Duration,
}

impl Default for Timings {
    fn default() -> Timings {
        Timings {
            heartbeat_interval: Duration::from_secs(4),
            reconnect_delay: Duration::from_millis(2500),
            poll_wait: Duration::from_secs(10),
            action_timeout: Duration::from_secs(25),
            base_gone: Duration::from_secs(20),
            shutdown_grace: Duration::from_secs(4),
            register_retries: 8,
            register_retry_delay: Duration::from_millis(350),
        }
    }
}

/// The `RUBBER_RING_*` variables the base injects into add-ons it starts.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    pub base_url: Option<String>,
    pub addon_id: Option<String>,
    pub config_path: Option<PathBuf>,
    pub registration_token: Option<String>,
}

impl Environment {
    pub fn from_process() -> Environment {
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        Environment {
            base_url: var("RUBBER_RING_BASE_URL"),
            addon_id: var("RUBBER_RING_ADDON_ID"),
            config_path: var("RUBBER_RING_ADDON_CONFIG").map(PathBuf::from),
            registration_token: var("RUBBER_RING_ADDON_REGISTRATION_TOKEN"),
        }
    }

    /// Nothing set: a hand-started add-on (tests).
    pub fn empty() -> Environment {
        Environment::default()
    }

    /// What the base injects for a folder add-on.
    pub fn launched(base_url: &str, addon_id: &str, registration_token: &str) -> Environment {
        Environment {
            base_url: Some(base_url.to_owned()),
            addon_id: Some(addon_id.to_owned()),
            config_path: None,
            registration_token: Some(registration_token.to_owned()),
        }
    }

    fn launched_by_base(&self) -> bool {
        self.registration_token.is_some() && self.addon_id.is_some()
    }
}

/// Settings of [`connect_addon`].  Build with the chained methods; everything is optional.
#[derive(Clone)]
pub struct ConnectOptions {
    addon_id: Option<String>,
    api_url: Option<String>,
    on_action: Option<ActionHandler>,
    on_config: Option<ConfigHandler>,
    on_shutdown: Option<ShutdownHandler>,
    exit_with_base: bool,
    exit_process: bool,
    restart_on_config: bool,
    wait: Duration,
    logger: Option<Logger>,
    environment: Option<Environment>,
    timings: Timings,
}

impl Default for ConnectOptions {
    fn default() -> ConnectOptions {
        ConnectOptions {
            addon_id: None,
            api_url: None,
            on_action: None,
            on_config: None,
            on_shutdown: None,
            exit_with_base: true,
            exit_process: true,
            restart_on_config: false,
            wait: Duration::ZERO,
            logger: None,
            environment: None,
            timings: Timings::default(),
        }
    }
}

impl ConnectOptions {
    pub fn new() -> ConnectOptions {
        ConnectOptions::default()
    }

    /// The id when hand-started (a folder add-on always uses the id the base gives it).  Default: the
    /// manifest's `id`, else a slug of its `name`.
    pub fn addon_id(mut self, id: impl Into<String>) -> Self {
        self.addon_id = Some(id.into());
        self
    }

    /// Base URL; default `RUBBER_RING_BASE_URL`, else `http://127.0.0.1:8765`.
    pub fn api_url(mut self, url: impl Into<String>) -> Self {
        self.api_url = Some(url.into());
        self
    }

    /// Answer button presses.  Without a handler the program is started once more with
    /// `--api-url <url> --config <path> <action args...>` and its output is the answer.
    pub fn on_action<F>(mut self, handler: F) -> Self
    where
        F: Fn(&str, &[String]) -> Result<String, String> + Send + Sync + 'static,
    {
        self.on_action = Some(Arc::new(handler));
        self
    }

    /// Receive the new settings after the user saved them.
    pub fn on_config<F>(mut self, handler: F) -> Self
    where
        F: Fn(&Value) + Send + Sync + 'static,
    {
        self.on_config = Some(Arc::new(handler));
        self
    }

    /// Stop cleanly when Rubber Ring quits or vanishes.  The process is ended
    /// `Timings::shutdown_grace` (4 s) later if it is still running.
    pub fn on_shutdown<F>(mut self, handler: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.on_shutdown = Some(Arc::new(handler));
        self
    }

    /// `false` for a service that must outlive Rubber Ring (default `true`).
    pub fn exit_with_base(mut self, yes: bool) -> Self {
        self.exit_with_base = yes;
        self
    }

    /// `false` keeps the SDK from ever calling `std::process::exit` (tests; default `true`).
    pub fn exit_process(mut self, yes: bool) -> Self {
        self.exit_process = yes;
        self
    }

    /// Without an `on_config` handler, restart this program when the settings changed (default `false`).
    pub fn restart_on_config(mut self, yes: bool) -> Self {
        self.restart_on_config = yes;
        self
    }

    /// Block [`connect_addon`] up to this long for the first connection.
    pub fn wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    /// Where the SDK logs (default: stderr).  Use `CliArgs::logger()` to honour `--log-file`.
    pub fn logger(mut self, logger: Logger) -> Self {
        self.logger = Some(logger);
        self
    }

    /// Use this instead of the process environment (tests).
    pub fn environment(mut self, environment: Environment) -> Self {
        self.environment = Some(environment);
        self
    }

    pub fn timings(mut self, timings: Timings) -> Self {
        self.timings = timings;
        self
    }
}

struct State {
    token: String,
    config: Value,
    config_path: Option<PathBuf>,
    approval: Approval,
    api_version: u32,
    connected: bool,
    stop: Option<StopReason>,
    had_contact: bool,
    last_contact: Instant,
    shutting_down: bool,
}

struct Shared {
    base_url: String,
    addon_id: String,
    manifest: Value,
    mode: Mode,
    http: Http,
    client: Client,
    logger: Logger,
    timings: Timings,
    on_action: Option<ActionHandler>,
    on_config: Option<ConfigHandler>,
    on_shutdown: Option<ShutdownHandler>,
    exit_with_base: bool,
    exit_process: bool,
    restart_on_config: bool,
    state: Mutex<State>,
    changed: Condvar,
}

/// Closes the connection when the last [`Connection`] handle is dropped.
struct CloseOnDrop(Arc<Shared>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// A live link between this add-on and Rubber Ring.  Cheap to clone; the link ends when the last clone is
/// dropped (the controls leave the panel at once), after [`Connection::close`], or when Rubber Ring says so.
#[derive(Clone)]
pub struct Connection {
    shared: Arc<Shared>,
    _guard: Arc<CloseOnDrop>,
}

/// Show this add-on's controls in the Rubber Ring panel for as long as the program runs.
///
/// Returns at once (see [`ConnectOptions::wait`]); a background thread keeps the link.  `manifest` has the shape
/// of `addons/manifest.schema.json` (build it with `serde_json::json!`).
pub fn connect_addon(manifest: Value, options: ConnectOptions) -> Connection {
    let environment = options
        .environment
        .clone()
        .unwrap_or_else(Environment::from_process);
    let launched = environment.launched_by_base();
    let base_url = base_url_from_environment(
        options
            .api_url
            .as_deref()
            .or(environment.base_url.as_deref()),
    );
    let mut addon_id = options
        .addon_id
        .clone()
        .or_else(|| environment.addon_id.clone())
        .or_else(|| {
            manifest
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| {
            slug(
                manifest
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("addon"),
            )
        });
    if launched {
        addon_id = environment.addon_id.clone().unwrap_or(addon_id);
    }
    let logger = options.logger.clone().unwrap_or_else(Logger::stderr);
    let problems = manifest_problems(&manifest);
    if !problems.is_empty() {
        logger.warn(format!(
            "The add-on manifest has problems (Rubber Ring may drop some controls): {}",
            problems.join(" ")
        ));
    }
    let mode = if launched { Mode::Process } else { Mode::Http };
    let state = State {
        token: if launched {
            environment.registration_token.clone().unwrap_or_default()
        } else {
            String::new()
        },
        config: json!({}),
        config_path: environment.config_path.clone(),
        approval: if launched {
            Approval::Approved
        } else {
            Approval::Pending
        },
        api_version: 0,
        connected: false,
        stop: None,
        had_contact: false,
        last_contact: Instant::now(),
        shutting_down: false,
    };
    let shared = Arc::new(Shared {
        client: Client::new(&base_url),
        base_url,
        addon_id,
        manifest,
        mode,
        http: Http::new(),
        logger,
        timings: options.timings.clone(),
        on_action: options.on_action.clone(),
        on_config: options.on_config.clone(),
        on_shutdown: options.on_shutdown.clone(),
        exit_with_base: options.exit_with_base,
        exit_process: options.exit_process,
        restart_on_config: options.restart_on_config,
        state: Mutex::new(state),
        changed: Condvar::new(),
    });
    let worker = shared.clone();
    let name = format!("RubberRingAddon-{}", shared.addon_id);
    if thread::Builder::new()
        .name(name)
        .spawn(move || worker.run())
        .is_err()
    {
        shared
            .logger
            .error("Could not start the add-on connection thread.");
    }
    let connection = Connection {
        _guard: Arc::new(CloseOnDrop(shared.clone())),
        shared,
    };
    if !options.wait.is_zero() {
        connection.wait_connected(options.wait);
    }
    connection
}

fn slug(name: &str) -> String {
    let cleaned: String = name
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() && c.is_ascii() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join("-");
    let short: String = joined.chars().take(64).collect();
    let short = short.trim_matches('-').to_owned();
    if short.is_empty() {
        "addon".into()
    } else {
        short
    }
}

impl Connection {
    pub fn addon_id(&self) -> &str {
        &self.shared.addon_id
    }

    pub fn base_url(&self) -> &str {
        &self.shared.base_url
    }

    pub fn mode(&self) -> Mode {
        self.shared.mode
    }

    /// Client for the base's API (events, toast, ...), on the same base URL.
    pub fn client(&self) -> Client {
        self.shared.client.clone()
    }

    /// The saved settings, secrets included (only the add-on sees those); `{}` while approval is pending.
    pub fn config(&self) -> Value {
        self.shared.lock().config.clone()
    }

    /// Where the settings are stored on disk, when the base told.
    pub fn config_path(&self) -> Option<PathBuf> {
        self.shared.lock().config_path.clone()
    }

    /// Folder add-ons only: read the settings file again (the base writes it when the user saves).
    pub fn reload_config(&self) -> Value {
        let path = self.shared.lock().config_path.clone();
        if let Some(path) = path {
            self.shared.lock().config = read_config_file(&path);
        }
        self.config()
    }

    /// The base's add-on API version (`0` = unknown / not connected yet / a base from before versions).
    pub fn api_version(&self) -> u32 {
        self.shared.lock().api_version
    }

    /// `Err(text for the user)` when the base reported an API version below `minimum` (or none).
    pub fn check_api_version(&self, minimum: u32) -> Result<(), String> {
        let version = self.api_version();
        if version >= minimum {
            Ok(())
        } else {
            Err(format!(
                "This add-on needs Rubber Ring with add-on API version {minimum} or newer (found {version}). Please update Rubber Ring."
            ))
        }
    }

    pub fn is_connected(&self) -> bool {
        self.shared.lock().connected
    }

    pub fn approval(&self) -> Approval {
        self.shared.lock().approval
    }

    /// `true` once the user allowed the add-on (always for folder add-ons).
    pub fn is_approved(&self) -> bool {
        self.approval() == Approval::Approved
    }

    pub fn wait_connected(&self, timeout: Duration) -> bool {
        self.wait_for(timeout, |s| s.connected).unwrap_or(false)
    }

    /// Wait until connected **and** allowed in the panel.
    pub fn wait_approved(&self, timeout: Duration) -> bool {
        self.wait_for(timeout, |s| s.connected && s.approval == Approval::Approved)
            .unwrap_or(false)
    }

    pub fn should_stop(&self) -> bool {
        self.shared.lock().stop.is_some()
    }

    pub fn stop_reason(&self) -> Option<StopReason> {
        self.shared.lock().stop
    }

    /// Block until the connection ended (shutdown, base gone, disconnect, deny or close) and say why.
    pub fn wait_for_shutdown(&self) -> StopReason {
        loop {
            if let Some(reason) = self.wait_for_shutdown_timeout(Duration::from_secs(3600)) {
                return reason;
            }
        }
    }

    pub fn wait_for_shutdown_timeout(&self, timeout: Duration) -> Option<StopReason> {
        self.wait_for(timeout, |s| s.stop.is_some());
        self.stop_reason()
    }

    /// Leave the panel now (the controls disappear immediately).
    pub fn close(&self) {
        self.shared.close();
    }

    /// Stop talking to Rubber Ring without saying goodbye, like a crashed program (tests).
    #[doc(hidden)]
    pub fn abandon(&self) {
        self.shared.set_stop(StopReason::Closed);
    }

    fn wait_for(&self, timeout: Duration, done: impl Fn(&State) -> bool) -> Option<bool> {
        let guard = self.shared.lock();
        let (guard, _) = self
            .shared
            .changed
            .wait_timeout_while(guard, timeout, |s| !done(s) && s.stop.is_none())
            .ok()?;
        Some(done(&guard))
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn token(&self) -> String {
        self.lock().token.clone()
    }

    fn stopped(&self) -> bool {
        self.lock().stop.is_some()
    }

    fn set_stop(&self, reason: StopReason) {
        let mut state = self.lock();
        if state.stop.is_none() {
            state.stop = Some(reason);
        }
        drop(state);
        self.changed.notify_all();
    }

    fn set_connected(&self, connected: bool) {
        self.lock().connected = connected;
        self.changed.notify_all();
    }

    fn contact(&self) {
        let mut state = self.lock();
        state.last_contact = Instant::now();
        state.had_contact = true;
    }

    /// Sleep up to `duration`, waking early when stopped.  Returns `true` when stopped.
    fn sleep_or_stop(&self, duration: Duration) -> bool {
        let guard = self.lock();
        match self
            .changed
            .wait_timeout_while(guard, duration, |s| s.stop.is_none())
        {
            Ok((guard, _)) => guard.stop.is_some(),
            Err(_) => true,
        }
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Reply, String> {
        let token = self.token();
        self.http
            .call(method, &self.url(path), &token, body, timeout)
    }

    fn close(&self) {
        let (was_connected, token) = {
            let state = self.lock();
            (state.connected && state.stop.is_none(), state.token.clone())
        };
        self.set_stop(StopReason::Closed);
        if self.mode == Mode::Http && was_connected && !token.is_empty() {
            let path = format!("/v1/addons/{}/disconnect", self.addon_id);
            let _ = self.http.call(
                "POST",
                &self.url(&path),
                &token,
                Some(&json!({})),
                Duration::from_millis(1500),
            );
        }
        self.set_connected(false);
    }

    // -- closing together with Rubber Ring ------------------------------------

    /// `true` once Rubber Ring has been unreachable for `base_gone` after we had talked to it.
    fn base_may_be_gone(&self) -> bool {
        if !self.exit_with_base {
            return false;
        }
        {
            let state = self.lock();
            if !state.had_contact || state.shutting_down || state.stop.is_some() {
                return false;
            }
            if state.last_contact.elapsed() < self.timings.base_gone {
                return false;
            }
        }
        self.shutdown("Rubber Ring is no longer running.", StopReason::BaseGone);
        true
    }

    fn shutdown(&self, reason_text: &str, reason: StopReason) {
        {
            let mut state = self.lock();
            if state.shutting_down {
                return;
            }
            state.shutting_down = true;
            state.connected = false;
            if state.stop.is_none() {
                state.stop = Some(reason);
            }
        }
        self.changed.notify_all();
        self.logger
            .info(format!("{reason_text} Closing this add-on."));
        if let Some(handler) = &self.on_shutdown {
            if let Err(why) = guarded(|| handler()) {
                self.logger
                    .error(format!("The add-on's shutdown handler failed: {why}"));
            }
        }
        if self.exit_process {
            let grace = self.timings.shutdown_grace;
            let _ = thread::Builder::new()
                .name("RubberRingAddon-exit".into())
                .spawn(move || {
                    thread::sleep(grace);
                    std::process::exit(0);
                });
        }
    }

    // -- the background thread --------------------------------------------------

    fn run(self: &Arc<Self>) {
        match self.mode {
            Mode::Process => self.run_process(),
            Mode::Http => self.run_http(),
        }
    }

    fn register_process(&self) -> bool {
        let body = json!({"addon_id": self.addon_id, "manifest": self.manifest});
        for _ in 0..self.timings.register_retries.max(1) {
            if self.stopped() {
                return false;
            }
            match self.call(
                "POST",
                "/v1/addons/register",
                Some(&body),
                Duration::from_secs(3),
            ) {
                Ok(reply) if reply.ok() => {
                    let revision = reply
                        .body
                        .get("schema_revision")
                        .map(Value::to_string)
                        .unwrap_or_else(|| "ok".into());
                    self.logger.info(format!(
                        "Registered controls with Rubber Ring ({revision})."
                    ));
                    return true;
                }
                Ok(reply) if matches!(reply.status, 400 | 401 | 403 | 404) => {
                    self.logger.warn(format!(
                        "Rubber Ring rejected the registration ({}).",
                        reply.status
                    ));
                    return false;
                }
                Ok(_) => self.contact(),
                Err(_) => {}
            }
            if self.sleep_or_stop(self.timings.register_retry_delay) {
                return false;
            }
        }
        false
    }

    fn run_process(&self) {
        if !self.register_process() {
            return;
        }
        {
            let mut state = self.lock();
            // The base wrote the defaults into the settings file while registering.
            if let Some(path) = state.config_path.clone() {
                state.config = read_config_file(&path);
            }
            state.connected = true;
        }
        self.changed.notify_all();
        self.contact();
        let body = json!({"addon_id": self.addon_id});
        while !self.sleep_or_stop(self.timings.heartbeat_interval) {
            match self.call(
                "POST",
                "/v1/addons/heartbeat",
                Some(&body),
                Duration::from_secs(2),
            ) {
                Ok(reply) => {
                    self.contact();
                    if matches!(reply.status, 400 | 401 | 403 | 404) {
                        self.logger.warn(format!(
                            "Heartbeat rejected by Rubber Ring ({}); controls will expire until restarted.",
                            reply.status
                        ));
                        self.set_connected(false);
                        return;
                    }
                }
                Err(why) => {
                    self.logger
                        .debug(format!("Heartbeat failed temporarily: {why}"));
                    if self.base_may_be_gone() {
                        return;
                    }
                }
            }
        }
    }

    /// `Some(true)` connected, `Some(false)` try again later, `None` denied (stay away for good).
    fn connect_http(&self) -> Option<bool> {
        let body = json!({"addon_id": self.addon_id, "manifest": self.manifest});
        let reply = match self.call(
            "POST",
            "/v1/addons/connect",
            Some(&body),
            Duration::from_secs(3),
        ) {
            Ok(reply) => reply,
            Err(_) => return Some(false),
        };
        self.contact();
        if !reply.ok() {
            let denied = reply
                .body
                .get("denied")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if reply.status == 403 && denied {
                self.logger
                    .warn(format!("Rubber Ring: {}", reply.error_text()));
                self.set_stop(StopReason::Denied);
                return None;
            }
            let text = format!(
                "Rubber Ring refused the connection ({}): {}",
                reply.status,
                reply.error_text()
            );
            if matches!(reply.status, 400 | 409) {
                self.logger.warn(text);
            } else {
                self.logger.debug(text);
            }
            return Some(false);
        }
        let Some(token) = reply
            .body
            .get("token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        else {
            self.logger
                .warn("Rubber Ring's connect answer had no token.");
            return Some(false);
        };
        let pending = reply.body.get("approval").and_then(Value::as_str) == Some("pending");
        {
            let mut state = self.lock();
            state.token = token.to_owned();
            state.config = object_or_empty(reply.body.get("config"));
            state.config_path = reply
                .body
                .get("config_path")
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .or_else(|| state.config_path.take());
            state.approval = if pending {
                Approval::Pending
            } else {
                Approval::Approved
            };
            // 0 = a base from before versions were reported
            state.api_version = reply
                .body
                .get("api_version")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(u64::from(u32::MAX)) as u32;
            state.connected = true;
        }
        self.changed.notify_all();
        self.logger.info(format!(
            "Connected to Rubber Ring at {} as '{}'.",
            self.base_url, self.addon_id
        ));
        if pending {
            self.logger.info("Open the Rubber Ring panel and choose Allow to show this add-on's controls (asked once per add-on id).");
        }
        Some(true)
    }

    fn run_http(self: &Arc<Self>) {
        let mut announced_waiting = false;
        let mut delay = self.timings.reconnect_delay;
        while !self.stopped() {
            if !self.lock().connected {
                match self.connect_http() {
                    None => return,
                    Some(true) => {
                        announced_waiting = false;
                        delay = self.timings.reconnect_delay;
                    }
                    Some(false) => {
                        if self.base_may_be_gone() {
                            return;
                        }
                        if !announced_waiting {
                            self.logger
                                .info(format!("Waiting for Rubber Ring at {} ...", self.base_url));
                            announced_waiting = true;
                        }
                        self.sleep_or_stop(delay);
                        // A little backoff, never more than double: "connect as soon as it can" matters more.
                        delay = (delay + delay / 2).min(self.timings.reconnect_delay * 2);
                        continue;
                    }
                }
            }
            let path = format!(
                "/v1/addons/{}/poll?wait={}",
                self.addon_id,
                self.timings.poll_wait.as_secs_f64()
            );
            let reply = self.call(
                "GET",
                &path,
                None,
                self.timings.poll_wait + Duration::from_secs(5),
            );
            if self.stopped() {
                return;
            }
            match reply {
                Err(_) => {
                    self.set_connected(false);
                    if self.base_may_be_gone() {
                        return;
                    }
                    self.sleep_or_stop(self.timings.reconnect_delay);
                }
                Ok(reply) => {
                    self.contact();
                    if matches!(reply.status, 403 | 410) {
                        // Session gone (Rubber Ring restarted, or it timed out): connect again.
                        self.lock().token.clear();
                        self.set_connected(false);
                    } else if !reply.ok() {
                        self.sleep_or_stop(self.timings.reconnect_delay);
                    } else if let Some(messages) =
                        reply.body.get("messages").and_then(Value::as_array)
                    {
                        for message in messages {
                            self.handle(message);
                        }
                    }
                }
            }
        }
    }

    fn handle(self: &Arc<Self>, message: &Value) {
        match message.get("type").and_then(Value::as_str).unwrap_or("") {
            "shutdown" => self.shutdown("Rubber Ring was closed.", StopReason::Shutdown),
            "approved" => {
                {
                    let mut state = self.lock();
                    state.approval = Approval::Approved;
                    state.config = object_or_empty(message.get("config"));
                }
                self.changed.notify_all();
                self.logger.info("Allowed in the Rubber Ring panel.");
                self.notify_config();
            }
            "denied" => {
                self.logger
                    .warn("Denied in the Rubber Ring panel; this add-on stays disconnected.");
                self.set_connected(false);
                self.set_stop(StopReason::Denied);
            }
            "disconnect" => {
                self.logger.info("Disconnected from the Rubber Ring panel.");
                self.set_connected(false);
                self.set_stop(StopReason::Disconnected);
            }
            "config" => {
                self.lock().config = object_or_empty(message.get("config"));
                if self.on_config.is_some() {
                    self.notify_config();
                } else if self.restart_on_config {
                    self.restart();
                }
            }
            "action" => {
                let (message, shared) = (message.clone(), self.clone());
                let spawned = thread::Builder::new()
                    .name("RubberRingAddon-action".into())
                    .spawn(move || shared.answer_action(&message));
                if spawned.is_err() {
                    self.logger.warn("Could not start a thread for an action.");
                }
            }
            _ => {}
        }
    }
}

fn object_or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(v) if v.is_object() => v.clone(),
        _ => json!({}),
    }
}

/// Run a handler, turning a panic into an error text.
fn guarded<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "the handler panicked".into())
    })
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

impl Shared {
    fn notify_config(&self) {
        let Some(handler) = &self.on_config else {
            return;
        };
        let config = self.lock().config.clone();
        if let Err(why) = guarded(|| handler(&config)) {
            self.logger
                .error(format!("The add-on's settings handler failed: {why}"));
        }
    }

    /// Settings changed and there is no handler: start this program again and end this one.
    fn restart(&self) {
        self.logger
            .info("Settings changed; restarting to apply them.");
        self.close();
        if !self.exit_process {
            return;
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        match std::env::current_exe().and_then(|exe| Command::new(exe).args(args).spawn()) {
            Ok(_) => std::process::exit(0),
            Err(why) => self
                .logger
                .error(format!("Could not restart the add-on: {why}")),
        }
    }

    fn answer_action(&self, message: &Value) {
        let action = message
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let args: Vec<String> = message
            .get("args")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|a| {
                        a.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| a.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let outcome = match &self.on_action {
            Some(handler) => guarded(|| handler(&action, &args))
                .unwrap_or_else(|why| Err(format!("panic: {why}"))),
            None => {
                let (config_path, base_url) =
                    (self.lock().config_path.clone(), self.base_url.clone());
                run_self_action(
                    &base_url,
                    config_path.as_deref(),
                    &args,
                    self.timings.action_timeout,
                )
            }
        };
        let (ok, output) = match outcome {
            Ok(text) => (true, text),
            Err(text) => (false, text),
        };
        let body = json!({
            "request_id": message.get("request_id").cloned().unwrap_or(Value::Null),
            "ok": ok,
            "output": truncate_chars(&output, 4000),
        });
        let path = format!("/v1/addons/{}/results", self.addon_id);
        match self.call("POST", &path, Some(&body), Duration::from_secs(5)) {
            Ok(reply) if reply.ok() => {}
            Ok(reply) => self.logger.warn(format!(
                "Could not send the answer to '{action}': {}",
                reply.error_text()
            )),
            Err(why) => self
                .logger
                .warn(format!("Could not send the answer to '{action}': {why}")),
        }
    }
}

/// Default action: run this program once more with `--api-url`, `--config` and the action's arguments;
/// its output is the answer (stdout, then stderr) and a non-zero exit is a failure.
fn run_self_action(
    base_url: &str,
    config: Option<&Path>,
    args: &[String],
    timeout: Duration,
) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|why| format!("Cannot find this program: {why}"))?;
    run_program(&exe, base_url, config, args, timeout)
}

fn run_program(
    exe: &Path,
    base_url: &str,
    config: Option<&Path>,
    args: &[String],
    timeout: Duration,
) -> Result<String, String> {
    let mut command = Command::new(exe);
    command.arg("--api-url").arg(base_url);
    if let Some(path) = config {
        command.arg("--config").arg(path);
    }
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .spawn()
        .map_err(|why| format!("Could not start the action: {why}"))?;
    let read = |stream: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let out = read(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err = read(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "The action did not finish within {} seconds.",
                    timeout.as_secs()
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(why) => return Err(format!("Could not wait for the action: {why}")),
        }
    };
    let mut text = out.join().unwrap_or_default();
    text.push_str(&err.join().unwrap_or_default());
    let text = text.trim().to_owned();
    if status.success() {
        Ok(text)
    } else if text.is_empty() {
        Err(format!(
            "The action failed with exit code {}.",
            status.code().unwrap_or(-1)
        ))
    } else {
        Err(text)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn one_shot_action_programs_get_the_base_arguments_and_report_their_exit_code() {
        let args = vec!["--ping".to_owned()];
        let out = run_program(
            Path::new("echo"),
            "http://x",
            Some(Path::new("/c.json")),
            &args,
            Duration::from_secs(5),
        );
        assert_eq!(
            out,
            Ok("--api-url http://x --config /c.json --ping".to_owned())
        );
        let failed = run_program(
            Path::new("false"),
            "http://x",
            None,
            &[],
            Duration::from_secs(5),
        );
        assert_eq!(
            failed,
            Err("The action failed with exit code 1.".to_owned())
        );
        use std::os::unix::fs::PermissionsExt;
        let script = std::env::temp_dir().join(format!("rr-sdk-slow-{}.sh", std::process::id()));
        std::fs::write(&script, "#!/bin/sh\nexec sleep 5\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let slow = run_program(&script, "http://x", None, &[], Duration::from_millis(200));
        let _ = std::fs::remove_file(&script);
        assert!(slow.unwrap_err().contains("did not finish"));
    }

    #[test]
    fn handler_panics_become_errors() {
        assert_eq!(guarded(|| 1), Ok(1));
        assert_eq!(guarded(|| panic!("boom")).unwrap_err(), "boom");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Hello (Rust) Add-on!"), "hello-rust-add-on");
        assert_eq!(slug("日本"), "addon");
    }
}
