//! Addon Orbit: shows which other add-ons are running, as small badges circling the cursor, plus their number.
//!
//! It only reads the add-on list (`GET /addons`) and tells Rubber Ring what to draw (`POST /addon-icons`); the
//! drawing and the animation happen in Rubber Ring itself.  The badges vanish a few seconds after the last update,
//! so nothing stays behind if this program is ended the hard way.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rr_sdk::{
    connect_addon, set_status, setting_bool, setting_f64, sleep_unless_stopped, wait_for_settings,
    CliArgs, Client, ConnectOptions,
};
use serde_json::{json, Value};

const ADDON_ID: &str = "addon-orbit";
const ICONS_PATH: &str = "/addon-icons";
const EVERY: Duration = Duration::from_millis(1500);

fn manifest() -> Value {
    let number = |key: &str, label: &str, default: i64, min: i64, max: i64| json!({"key": key, "label": label, "type": "number", "default": default, "min": min, "max": max, "step": 1});
    json!({
        "name": "Addon Orbit",
        "description": "Shows the other running add-ons as small badges circling the cursor, with their number.",
        "settings": [
            {"key": "show_count", "label": "Show how many are running", "type": "checkbox", "default": true},
            {"key": "show_names", "label": "Always show the names", "type": "checkbox", "default": false,
             "description": "Otherwise a name appears for a few seconds when its add-on starts."},
            number("icon_size", "Badge size", 11, 7, 18),
            number("orbit_radius", "Distance from the cursor", 78, 48, 160),
            number("max_icons", "Most badges", 16, 4, 20),
        ],
        "actions": [
            {"id": "refresh", "label": "Refresh", "description": "Updates the badges at once and shows all names again."},
        ],
    })
}

/// Picture and colour for the add-ons that come with Rubber Ring; others get their first letter.
fn look(id: &str) -> (&'static str, &'static str) {
    match id {
        "audio-visualizer" => ("equalizer", "#9B72FF"),
        "obs-companion" => ("monitor", "#F06478"),
        "scheduler" => ("clock", "#F5B544"),
        "twitch-alerts" => ("bell", "#E879B9"),
        "twitch-chat" => ("chat", "#53B8E8"),
        _ => {
            const OTHERS: [&str; 5] = ["#4ADE80", "#FB923C", "#22D3EE", "#A3E635", "#A78BFA"];
            let sum: usize = id.bytes().map(usize::from).sum();
            ("generic", OTHERS[sum % OTHERS.len()])
        }
    }
}

/// The running add-ons other than this one, sorted by id, and how many there are.
fn running(list: &Value, most: usize) -> (Vec<Value>, usize) {
    let mut found: Vec<(&str, &str)> = list["addons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|addon| {
            addon["running"] == true
                && addon["registered"] == true
                && !matches!(addon["approval"].as_str(), Some("pending" | "denied"))
        })
        .filter_map(|addon| {
            let id = addon["id"].as_str().filter(|id| !id.is_empty())?;
            (id != ADDON_ID).then(|| (id, addon["name"].as_str().unwrap_or(id)))
        })
        .collect();
    found.sort_unstable();
    found.dedup_by(|a, b| a.0 == b.0);
    let total = found.len();
    let items = found
        .into_iter()
        .take(most)
        .map(|(id, name)| {
            let (kind, color) = look(id);
            json!({"id": id, "name": name, "kind": kind, "color": color})
        })
        .collect();
    (items, total)
}

fn payload(list: &Value, settings: &Value) -> Value {
    let whole = |key: &str, default: f64, low: f64, high: f64| {
        setting_f64(settings, key, default, low, high) as i64
    };
    let (items, total) = running(list, whole("max_icons", 16.0, 4.0, 20.0) as usize);
    json!({
        "visible": !items.is_empty(),
        "items": items,
        "total_count": total,
        "show_count": setting_bool(settings, "show_count", true),
        "show_names": setting_bool(settings, "show_names", false),
        "icon_size": whole("icon_size", 11.0, 7.0, 18.0),
        "orbit_radius": whole("orbit_radius", 78.0, 48.0, 160.0),
    })
}

fn hide(client: &Client) {
    let _ = client.post_json(ICONS_PATH, &json!({"visible": false}));
}

fn main() -> ExitCode {
    let cli = CliArgs::parse();
    let client = Client::new(cli.base_url());
    let log = cli.logger();
    let refresh = Arc::new(AtomicBool::new(false));
    let asked = Arc::clone(&refresh);
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .addon_id(ADDON_ID)
            .api_url(cli.base_url())
            .logger(log.clone())
            .on_action(move |action, _| match action {
                "refresh" => {
                    asked.store(true, Ordering::SeqCst);
                    Ok("The badges are being refreshed.".into())
                }
                other => Err(format!("Unknown action: {other}")),
            }),
    );

    let mut status = String::new();
    let mut complained = false;
    while wait_for_settings(&connection).is_some() {
        // starting over makes the badges "appear" again, with their names
        if refresh.swap(false, Ordering::SeqCst) {
            hide(&client);
        }
        let sent = client.get_json("/addons").and_then(|list| {
            let body = payload(&list, &connection.config());
            client.post_json(ICONS_PATH, &body)?;
            Ok(body["total_count"].as_u64().unwrap_or(0))
        });
        match sent {
            Ok(count) => {
                complained = false;
                let now = format!("showing-{count}");
                if now != status {
                    set_status(&client, ADDON_ID, &now);
                    status = now;
                }
            }
            Err(error) if !complained => {
                log.warn(format!("Could not update the badges: {error}"));
                complained = true;
            }
            Err(_) => {}
        }
        // short naps, so that "Refresh" does not wait for the next round
        let mut waited = Duration::ZERO;
        while waited < EVERY && !refresh.load(Ordering::SeqCst) {
            if sleep_unless_stopped(&connection, Duration::from_millis(100)) {
                break;
            }
            waited += Duration::from_millis(100);
        }
        if connection.should_stop() {
            break;
        }
    }
    hide(&client);
    connection.close();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of `GET /addons`: approved add-ons have `"approval": null`.
    fn list() -> Value {
        json!({"addons": [
            {"id": "addon-orbit", "name": "Addon Orbit", "running": true, "registered": true, "approval": null},
            {"id": "twitch-chat", "name": "Twitch Chat", "running": true, "registered": true, "approval": null},
            {"id": "scheduler", "name": "Scheduler", "running": false, "registered": false, "approval": null},
            {"id": "mine", "name": "My tool", "running": true, "registered": false, "approval": "pending"},
            {"id": "hello", "name": "Hello", "running": true, "registered": true, "approval": null},
        ]})
    }

    #[test]
    fn only_other_running_approved_addons_are_shown() {
        let (items, total) = running(&list(), 16);
        assert_eq!(total, 2);
        assert_eq!(items[0]["id"], "hello");
        assert_eq!(items[0]["kind"], "generic");
        assert_eq!(items[1]["kind"], "chat");
    }

    #[test]
    fn the_count_includes_addons_without_a_badge() {
        let body = payload(&list(), &json!({"max_icons": 4, "icon_size": 99}));
        assert_eq!(body["total_count"], 2);
        assert_eq!(body["icon_size"], 18);
        assert_eq!(running(&list(), 1).0.len(), 1);
        assert_eq!(running(&list(), 1).1, 2);
        assert_eq!(payload(&json!({}), &json!({}))["visible"], false);
    }
}
