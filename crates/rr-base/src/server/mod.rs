//! The HTTP API on `127.0.0.1:8765` (port of the Python `RingAPIHandler`).
//!
//! axum/tokio only move bytes: every request goes through one fallback handler that runs [`dispatch`] on the
//! blocking pool, so the (blocking) add-on calls and panics are isolated per request (a panic becomes a 500 JSON
//! answer) and the route table below stays an ordinary `match` with the exact Python precedence.

mod routes;

use std::future::IntoFuture;
use std::net::TcpListener as StdListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::Router;
use rr_core::consts::MAX_BODY_BYTES;
use rr_core::{guard, Shared};
use serde_json::{json, Value};

use crate::addons::AddonHost;

pub use routes::ROUTES;

/// Everything a request handler needs.
pub struct AppState {
    /// Renderer-facing shared state.
    pub shared: Arc<Shared>,
    /// The add-on host (`None` when it could not start: the add-on routes answer 503).
    pub host: Option<Arc<AddonHost>>,
    /// Why the host is missing (shown in the 503 `detail`).
    pub host_error: String,
    /// Where `ui_settings.json` lives.
    pub settings_dir: PathBuf,
    /// The port the server really listens on (the guard compares `Host`/`Origin` against it).
    pub port: u16,
    /// Local wall clock as `HH:MM` for toasts without `time` (std has no time zone; `None` falls back to UTC).
    pub local_clock: Option<fn() -> String>,
    timer: AlertTimer,
}

impl AppState {
    /// Creates the state and the alert timer thread.
    pub fn new(
        shared: Arc<Shared>,
        host: Option<Arc<AddonHost>>,
        settings_dir: PathBuf,
        port: u16,
    ) -> AppState {
        AppState {
            timer: AlertTimer::new(shared.clone()),
            shared,
            host,
            host_error: String::new(),
            settings_dir,
            port,
            local_clock: None,
        }
    }

    /// Sets the text shown as `detail` when the add-on host is missing.
    pub fn with_host_error(mut self, error: String) -> AppState {
        self.host_error = error;
        self
    }

    /// Sets the local clock used for toasts.
    pub fn with_local_clock(mut self, clock: fn() -> String) -> AppState {
        self.local_clock = Some(clock);
        self
    }

    /// Arms the timer that ends a combined `/overlay` alert.
    pub(crate) fn arm_overlay_timer(&self, generation: u64, seconds: f64) {
        self.timer.arm(generation, Duration::from_secs_f64(seconds));
    }
}

// ---- alert timer ---------------------------------------------------------------------------------------------------

struct TimerShared {
    slot: Mutex<(Option<(Instant, u64)>, bool)>,
    wake: Condvar,
}

/// One thread for all `/overlay` alerts: only the newest generation can still expire, so one slot is enough.
struct AlertTimer {
    shared: Arc<TimerShared>,
}

impl AlertTimer {
    fn new(target: Arc<Shared>) -> AlertTimer {
        let shared = Arc::new(TimerShared {
            slot: Mutex::new((None, false)),
            wake: Condvar::new(),
        });
        let worker = shared.clone();
        let _ = std::thread::Builder::new()
            .name("rr-alert-timer".into())
            .spawn(move || loop {
                let mut slot = worker.slot.lock().unwrap_or_else(|p| p.into_inner());
                loop {
                    if slot.1 {
                        return;
                    }
                    match slot.0 {
                        None => slot = worker.wake.wait(slot).unwrap_or_else(|p| p.into_inner()),
                        Some((due, generation)) => {
                            let now = Instant::now();
                            if now >= due {
                                slot.0 = None;
                                drop(slot);
                                target.expire_overlay_alert(generation);
                                break;
                            }
                            slot = worker
                                .wake
                                .wait_timeout(slot, due - now)
                                .unwrap_or_else(|p| p.into_inner())
                                .0;
                        }
                    }
                }
            });
        AlertTimer { shared }
    }

    fn arm(&self, generation: u64, after: Duration) {
        let mut slot = self.shared.slot.lock().unwrap_or_else(|p| p.into_inner());
        slot.0 = Some((Instant::now() + after, generation));
        self.shared.wake.notify_all();
    }
}

impl Drop for AlertTimer {
    fn drop(&mut self) {
        self.shared.slot.lock().unwrap_or_else(|p| p.into_inner()).1 = true;
        self.shared.wake.notify_all();
    }
}

// ---- requests and replies ------------------------------------------------------------------------------------------

/// The request body as far as the handlers care.
pub enum RequestBody {
    /// Up to 64 KiB.
    Data(Bytes),
    /// Declared or actual size above the limit.
    TooLarge,
}

/// A parsed request handed to [`dispatch`].
pub struct Request {
    /// HTTP method.
    pub method: Method,
    /// Raw (still percent-encoded) path without query.
    pub path: String,
    /// Raw query string.
    pub query: String,
    /// Headers.
    pub headers: HeaderMap,
    /// Body.
    pub body: RequestBody,
}

impl Request {
    /// A header as text (`""` when absent or not text).
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    /// Whether `Content-Length` says there is a body.
    pub fn has_body(&self) -> bool {
        self.header("content-length")
            .trim()
            .parse::<i64>()
            .is_ok_and(|n| n > 0)
    }

    /// The body as JSON; the errors are the user-facing Python texts.
    pub fn json(&self) -> Result<Value, String> {
        match &self.body {
            RequestBody::TooLarge => Err("The request body is too large.".into()),
            RequestBody::Data(bytes) if bytes.is_empty() => {
                Err("The request body is empty.".into())
            }
            RequestBody::Data(bytes) => {
                let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
                serde_json::from_str(text).map_err(|e| e.to_string())
            }
        }
    }
}

/// What a handler answers.
pub enum Reply {
    /// JSON body with a status.
    Json(u16, Value),
    /// `text/html`.
    Html(&'static str),
    /// A packaged asset.
    Asset(&'static str, &'static [u8]),
    /// `204` for `OPTIONS`.
    NoContent,
}

impl Reply {
    fn into_response(self) -> Response {
        let mut response = match self {
            Reply::Json(status, body) => {
                let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
                build(status, "application/json; charset=utf-8", bytes)
            }
            Reply::Html(text) => build(200, "text/html; charset=utf-8", text.as_bytes().to_vec()),
            Reply::Asset(content_type, bytes) => build(200, content_type, bytes.to_vec()),
            Reply::NoContent => {
                let mut r = Response::new(Body::empty());
                *r.status_mut() = StatusCode::NO_CONTENT;
                r.headers_mut().insert(
                    header::ALLOW,
                    HeaderValue::from_static("GET, POST, OPTIONS"),
                );
                return r;
            }
        };
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}

fn build(status: u16, content_type: &'static str, body: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

/// Runs one request through the guard and the route table.
pub fn dispatch(app: &AppState, request: &Request) -> Reply {
    let refused = guard::check_request(
        |name| {
            request
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        },
        app.port,
    );
    if let Some(reason) = refused {
        return Reply::Json(403, json!({"error": reason}));
    }
    match request.method {
        Method::OPTIONS => Reply::NoContent,
        Method::GET => routes::get(app, request),
        Method::POST => routes::post(app, request),
        Method::DELETE => routes::delete(app, request),
        _ => Reply::Json(501, json!({"error": "Unsupported method."})),
    }
}

async fn handle(
    axum::extract::State(app): axum::extract::State<Arc<AppState>>,
    request: axum::extract::Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let declared = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let body = if parts.method != Method::POST {
        RequestBody::Data(Bytes::new())
    } else if declared.is_some_and(|n| n as usize > MAX_BODY_BYTES) {
        RequestBody::TooLarge
    } else {
        match axum::body::to_bytes(body, MAX_BODY_BYTES + 1).await {
            Ok(bytes) if bytes.len() <= MAX_BODY_BYTES => RequestBody::Data(bytes),
            _ => RequestBody::TooLarge,
        }
    };
    let request = Request {
        method: parts.method,
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        headers: parts.headers,
        body,
    };
    match tokio::task::spawn_blocking(move || dispatch(&app, &request)).await {
        Ok(reply) => reply.into_response(),
        Err(error) => Reply::Json(
            500,
            json!({"error": format!("Internal API error: {}", panic_text(error))}),
        )
        .into_response(),
    }
}

fn panic_text(error: tokio::task::JoinError) -> String {
    match error.try_into_panic() {
        Ok(payload) => payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "handler panicked".into()),
        Err(error) => error.to_string(),
    }
}

/// The axum router (for tests that drive it with `tower::ServiceExt::oneshot`).
pub fn router(app: Arc<AppState>) -> Router {
    Router::new().fallback(handle).with_state(app)
}

/// A running server; dropping it does not stop it, call [`Running::stop`].
pub struct Running {
    port: u16,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    housekeeping: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
}

impl Running {
    /// The port it listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Stops accepting, drops open connections and joins the threads.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if let Some((flag, handle)) = self.housekeeping.take() {
            flag.store(true, Ordering::Relaxed);
            handle.thread().unpark();
            let _ = handle.join();
        }
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Serves `state` on `listener` from a background thread (its own tokio runtime) and starts the add-on
/// housekeeping thread.
pub fn spawn(listener: StdListener, state: AppState) -> std::io::Result<Running> {
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let state = Arc::new(state);
    let (shutdown, stop) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::io::Result<()>>();
    let app = router(state.clone());
    let thread = std::thread::Builder::new()
        .name("rr-http".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .max_blocking_threads(512)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(l) => l,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                let serve = axum::serve(listener, app).into_future();
                tokio::select! {
                    _ = serve => {}
                    _ = stop => {}
                }
            });
            // Long polls still parked on the blocking pool must not hold the process up.
            runtime.shutdown_timeout(Duration::from_millis(300));
        })?;
    ready_rx
        .recv()
        .map_err(|_| std::io::Error::other("the HTTP thread ended early"))??;
    let housekeeping = state.host.clone().map(|host| {
        let flag = Arc::new(AtomicBool::new(false));
        let stop = flag.clone();
        let handle = std::thread::Builder::new()
            .name("rr-addon-housekeeping".into())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    host.housekeeping();
                    std::thread::park_timeout(Duration::from_secs(1));
                }
            });
        (flag, handle)
    });
    let housekeeping = match housekeeping {
        Some((flag, Ok(handle))) => Some((flag, handle)),
        _ => None,
    };
    Ok(Running {
        port,
        shutdown: Some(shutdown),
        thread: Some(thread),
        housekeeping,
    })
}
