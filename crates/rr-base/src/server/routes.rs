//! The route table: the Python `do_GET` / `do_POST` / `do_DELETE` in the same order of precedence.

use rr_core::overlay::{normalize_overlay_scale_payload, save_overlay_scale, OverlayScale};
use rr_core::util::now_secs;
use rr_core::{manifest, pyval};
use serde_json::{json, Map, Value};

use super::{AppState, Reply, Request};
use crate::addons::{is_addon_path, route, AddonRequest};
use crate::urlq;

const PANEL_HTML: &str = include_str!("../../assets/panel.html");
const OBS_INDEX: &[u8] = include_bytes!("../../../../obs/browser_source/index.html");
const OBS_SCRIPT: &[u8] = include_bytes!("../../../../obs/browser_source/overlay-script.js");
const OBS_DASHBOARD: &[u8] = include_bytes!("../../../../obs/browser_source/dashboard.html");
const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "application/javascript; charset=utf-8";

/// Every route with a concrete example path (`<id>` replaced), for the route-table test and `SERVER.md`.
pub const ROUTES: &[(&str, &str)] = &[
    ("GET", "/"),
    ("GET", "/index.html"),
    ("GET", "/health"),
    ("GET", "/obs"),
    ("GET", "/obs/"),
    ("GET", "/obs/overlay-script.js"),
    ("GET", "/dashboard"),
    ("GET", "/dashboard/"),
    ("GET", "/addons"),
    ("GET", "/addons/demo/log"),
    ("GET", "/v1/addons/demo/poll"),
    ("GET", "/v1/addons/demo/config"),
    ("GET", "/v1/source/state"),
    ("GET", "/v1/state"),
    ("GET", "/v1/health"),
    ("GET", "/v1/diagnostics"),
    ("GET", "/v1/profiles"),
    ("GET", "/renderer"),
    ("GET", "/scale"),
    ("GET", "/sounds"),
    ("GET", "/horizontal"),
    ("GET", "/pixel-map"),
    ("GET", "/visualizer"),
    ("GET", "/chat"),
    ("GET", "/update?text=hi"),
    ("POST", "/addons/demo/start"),
    ("POST", "/addons/demo/stop"),
    ("POST", "/addons/demo/config"),
    ("POST", "/addons/demo/approve"),
    ("POST", "/addons/demo/deny"),
    ("POST", "/addons/approvals/reset"),
    ("POST", "/addons/demo/actions/ping"),
    ("POST", "/v1/addons/register"),
    ("POST", "/v1/addons/heartbeat"),
    ("POST", "/v1/addons/connect"),
    ("POST", "/v1/addons/demo/results"),
    ("POST", "/v1/addons/demo/disconnect"),
    ("POST", "/v1/events"),
    ("POST", "/v1/position"),
    ("POST", "/v1/profiles"),
    ("POST", "/v1/diagnostics"),
    ("POST", "/v1/integrations"),
    ("POST", "/scale"),
    ("POST", "/shutdown"),
    ("POST", "/overlay"),
    ("POST", "/v1/toast"),
    ("POST", "/chat"),
    ("POST", "/chat/clear"),
    ("POST", "/update"),
    ("POST", "/horizontal"),
    ("POST", "/pixel-map"),
    ("POST", "/visualizer/frame"),
    ("POST", "/visualizer/stop"),
    ("POST", "/addon-icons"),
    ("POST", "/sound"),
    ("DELETE", "/v1/events?source_id=demo"),
];

fn ok(value: Value) -> Reply {
    Reply::Json(200, value)
}

fn bad(message: impl ToString) -> Reply {
    Reply::Json(400, json!({"error": message.to_string()}))
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn addon_reply(app: &AppState, request: &Request, method: &str) -> Option<Reply> {
    if !is_addon_path(&request.path) {
        return None;
    }
    let Some(host) = app.host.as_ref() else {
        let body = if request.path == "/addons" {
            json!({"error": "Add-on host is unavailable. Check renderer.log for the startup error.", "detail": app.host_error})
        } else {
            json!({"error": "The add-on runtime is unavailable.", "detail": app.host_error})
        };
        return Some(Reply::Json(503, body));
    };
    let addon_request = AddonRequest {
        method,
        path: &request.path,
        query: &request.query,
        token: request.header(manifest::TOKEN_HEADER),
        has_body: request.has_body(),
    };
    let read = || request.json();
    route(host, &app.shared.runtime, &addon_request, &read)
        .map(|(status, body)| Reply::Json(status, body))
}

// ---- GET -----------------------------------------------------------------------------------------------------------

pub(super) fn get(app: &AppState, request: &Request) -> Reply {
    let path = request.path.as_str();
    let shared = &app.shared;
    match path {
        "/" | "/index.html" => return Reply::Html(PANEL_HTML),
        "/health" => return ok(json!({"status": "ok"})),
        "/obs" | "/obs/" => return Reply::Asset(HTML, OBS_INDEX),
        "/obs/overlay-script.js" => return Reply::Asset(JS, OBS_SCRIPT),
        "/dashboard" | "/dashboard/" => return Reply::Asset(HTML, OBS_DASHBOARD),
        _ => {}
    }
    if let Some(reply) = addon_reply(app, request, "GET") {
        return reply;
    }
    let runtime = &shared.runtime;
    match path {
        "/v1/source/state" => {
            runtime.touch_browser_source();
            ok(runtime.snapshot())
        }
        "/v1/state" => ok(runtime.snapshot()),
        "/v1/health" => ok(json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "api_version": manifest::API_VERSION,
            "uptime_seconds": pyval::round_to(now_secs() - runtime.started, 1),
            "addon_config_dir": app.host.as_ref().map_or_else(String::new, |h| h.config_dir().to_string_lossy().into_owned()),
        })),
        "/v1/diagnostics" => ok(runtime.diagnostics()),
        "/v1/profiles" => ok(runtime.profiles.all()),
        "/renderer" => ok(shared.renderer.snapshot()),
        "/scale" => ok(shared.renderer.scale_json()),
        "/sounds" => ok(rr_core::sound::sounds_info()),
        "/horizontal" => ok(to_value(&shared.horizontal())),
        "/pixel-map" => ok(to_value(&shared.pixel_map())),
        "/visualizer" => ok(to_value(&shared.visualizer())),
        "/chat" => ok(shared.chat.public_snapshot()),
        "/update" => {
            let payload: Map<String, Value> = urlq::parse_qs(&request.query, true)
                .into_iter()
                .filter_map(|(key, mut values)| {
                    (!values.is_empty()).then(|| (key, Value::String(values.remove(0))))
                })
                .collect();
            let payload = Value::Object(payload);
            match shared.queue_update(&payload) {
                Ok(_) => ok(json!({"queued": payload})),
                Err(error) => bad(error),
            }
        }
        _ => {
            // Text shortcut: /YOUR%20TEXT%20HERE
            let clean = urlq::unquote(path.trim_start_matches('/'));
            if clean.is_empty() || clean == "favicon.ico" {
                return Reply::Json(404, json!({"error": "Not found"}));
            }
            match shared.queue_update(&json!({"text": format!("{clean} • "), "visible": true})) {
                Ok(update) => ok(json!({"updated_text": update.text})),
                Err(error) => bad(error),
            }
        }
    }
}

// ---- POST ----------------------------------------------------------------------------------------------------------

fn queued(result: rr_core::Result<Value>, status: u16) -> Reply {
    match result {
        Ok(body) => Reply::Json(status, body),
        Err(error) => bad(error),
    }
}

pub(super) fn post(app: &AppState, request: &Request) -> Reply {
    let path = request.path.as_str();
    let shared = &app.shared;
    if let Some(reply) = addon_reply(app, request, "POST") {
        return reply;
    }

    if matches!(
        path,
        "/v1/events" | "/v1/position" | "/v1/profiles" | "/v1/diagnostics" | "/v1/integrations"
    ) {
        let payload = match request.json() {
            Ok(value) if value.is_object() => value,
            Ok(_) => return bad("The request body must be a JSON object."),
            Err(message) => return bad(message),
        };
        let runtime = &shared.runtime;
        runtime.count_request();
        let accepted = || Reply::Json(202, json!({"status": "accepted"}));
        return match path {
            "/v1/events" => queued(runtime.events.submit(&payload), 202),
            "/v1/position" => runtime
                .set_position(&payload)
                .map_or_else(bad, |()| accepted()),
            "/v1/profiles" => queued(runtime.profiles.update(&payload), 200),
            "/v1/diagnostics" => runtime
                .apply_diagnostics(&payload)
                .map_or_else(bad, |()| accepted()),
            _ => runtime
                .set_integration(&payload)
                .map_or_else(bad, |()| accepted()),
        };
    }

    match path {
        "/scale" => post_scale(app, request),
        "/shutdown" => {
            shared.shutdown();
            ok(json!({"status": "shutting down"}))
        }
        "/overlay" => match request
            .json()
            .map_err(rr_core::Error::new)
            .and_then(|p| shared.queue_overlay_alert(&p))
        {
            Ok(alert) => {
                if alert.duration > 0.0 {
                    app.arm_overlay_timer(alert.generation, alert.duration);
                }
                Reply::Json(202, alert.to_json())
            }
            Err(error) => bad(error),
        },
        "/v1/toast" => {
            let clock = app.local_clock.map(|f| f());
            match request
                .json()
                .map_err(rr_core::Error::new)
                .and_then(|p| shared.queue_toast(&p, clock.as_deref()))
            {
                Ok(toast) => Reply::Json(202, toast.queued_json()),
                Err(error) => bad(error),
            }
        }
        "/chat" => queued(
            request
                .json()
                .map_err(rr_core::Error::new)
                .and_then(|p| shared.enqueue_chat(&p)),
            202,
        ),
        "/chat/clear" => {
            shared.clear_chat();
            ok(json!({"cleared": true}))
        }
        "/update" => match request
            .json()
            .map_err(rr_core::Error::new)
            .and_then(|p| shared.queue_update(&p))
        {
            Ok(update) => ok(json!({"queued": to_value(&update)})),
            Err(error) => bad(error),
        },
        "/horizontal" => match request
            .json()
            .map_err(rr_core::Error::new)
            .and_then(|p| shared.set_horizontal(&p))
        {
            Ok(state) => ok(json!({"horizontal": to_value(&state), "queued": true})),
            Err(error) => bad(error),
        },
        "/pixel-map" => match request
            .json()
            .map_err(rr_core::Error::new)
            .and_then(|p| shared.set_pixel_map(&p))
        {
            Ok(state) => ok(json!({"pixel_map": to_value(&state), "queued": true})),
            Err(error) => bad(error),
        },
        "/visualizer/frame" => queued(
            request
                .json()
                .map_err(rr_core::Error::new)
                .and_then(|p| shared.queue_visualizer_frame(&p)),
            202,
        ),
        "/visualizer/stop" => queued(shared.stop_visualizer(), 202),
        "/addon-icons" => queued(
            request
                .json()
                .map_err(rr_core::Error::new)
                .and_then(|p| shared.set_addon_icons(&p)),
            202,
        ),
        "/sound" => {
            if !shared.sound_available() {
                return Reply::Json(
                    503,
                    json!({"error": "Sound playback is available only in the Windows application."}),
                );
            }
            match request
                .json()
                .map_err(rr_core::Error::new)
                .and_then(|p| shared.queue_sound(&p))
            {
                Ok(sound) => Reply::Json(202, sound.queued_json()),
                Err(error) => bad(error),
            }
        }
        _ => Reply::Json(404, json!({"error": "Endpoint not found"})),
    }
}

/// The scale automatic detection would pick: published by the render loop (`auto_ui_scale`), else the current one.
fn automatic_scale(app: &AppState) -> (f64, String) {
    let renderer = &app.shared.renderer;
    let scale = renderer
        .get("auto_ui_scale")
        .and_then(|v| pyval::to_float(&v).ok())
        .filter(|s| (rr_core::consts::MIN_UI_SCALE..=rr_core::consts::MAX_UI_SCALE).contains(s))
        .unwrap_or_else(|| renderer.ui_scale());
    let source = renderer
        .get("auto_ui_scale_source")
        .map_or_else(|| "automatic".to_string(), |v| pyval::to_str(&v));
    (scale, source)
}

fn post_scale(app: &AppState, request: &Request) -> Reply {
    let payload = match request.json() {
        Ok(p) => p,
        Err(message) => return bad(message),
    };
    let scale = match normalize_overlay_scale_payload(&payload) {
        Ok(scale) => scale,
        Err(error) => return bad(error),
    };
    let fail = |error: rr_core::Error| Reply::Json(500, json!({"error": error.0}));
    match scale {
        OverlayScale::Automatic => {
            if let Err(error) = save_overlay_scale(&app.settings_dir, None) {
                return fail(error);
            }
            let (value, source) = automatic_scale(app);
            if let Err(error) = app.shared.queue_scale(value, &source) {
                return bad(error);
            }
            Reply::Json(
                202,
                json!({"queued": true, "automatic": true, "ui_scale": value, "ui_scale_source": source}),
            )
        }
        OverlayScale::Manual(value) => {
            if let Err(error) = save_overlay_scale(&app.settings_dir, Some(value)) {
                return fail(error);
            }
            if let Err(error) = app.shared.queue_scale(value, "saved browser setting") {
                return bad(error);
            }
            Reply::Json(
                202,
                json!({"queued": true, "ui_scale": value, "ui_scale_source": "saved browser setting"}),
            )
        }
    }
}

// ---- DELETE --------------------------------------------------------------------------------------------------------

pub(super) fn delete(app: &AppState, request: &Request) -> Reply {
    if request.path != "/v1/events" {
        return Reply::Json(404, json!({"error": "Endpoint not found"}));
    }
    let Some(source_id) = urlq::first(&request.query, "source_id") else {
        return bad("source_id is required; global clear is disabled.");
    };
    ok(app.shared.runtime.events.clear_source(&source_id))
}
