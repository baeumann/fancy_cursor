//! Twitch chat bubbles beside the cursor (separate from the alerts, with its own permission and token).

use std::process::ExitCode;
use std::time::Duration;

use rr_sdk::{
    connect_addon, hold_window_on_error, set_status, setting_f64, setting_str,
    sleep_unless_stopped, wait_for_settings, CliArgs, Client, ConnectOptions, Connection, Logger,
};
use rr_twitch::{app_data_dir, listen, Credentials, Endpoints, Session, Subscription, TokenFile};
use serde_json::{json, Value};

const ADDON_ID: &str = "twitch-chat";
const SCOPES: [&str; 1] = ["user:read:chat"];
const DEFAULT_DURATION: f64 = 15.0;

fn manifest() -> Value {
    json!({
        "name": "Twitch Chat Overlay",
        "description": "Shows recent Twitch chat messages as bubbles beside the cursor.",
        "settings": [
            {"key": "client_id", "label": "Twitch application Client ID", "type": "text", "default": "", "max_length": 64,
             "description": "Shared with Twitch Alerts. Leave empty if already set up there."},
            {"key": "client_secret", "label": "Twitch Client Secret", "type": "password", "secret": true, "default": "", "max_length": 128},
            {"key": "channel", "label": "Twitch channel", "type": "text", "default": "", "max_length": 64},
            {"key": "duration", "label": "Message duration (seconds)", "type": "number", "default": 15, "min": 2, "max": 120, "step": 1},
        ],
        "actions": [
            {"id": "test-message", "label": "Show test chat message", "description": "Displays a sample chat bubble.", "args": ["--test-message"]},
            {"id": "clear-chat", "label": "Clear visible chat", "description": "Removes all visible Twitch chat bubbles.", "args": ["--clear-chat"]},
        ],
    })
}

/// A `channel.chat.message` event in the shape of `POST /chat`; `None` for a message without text.
fn chat_payload(event: &Value, duration: f64) -> Option<Value> {
    let message = event["message"]["text"].as_str().unwrap_or("").trim();
    if message.is_empty() {
        return None;
    }
    let name = event["chatter_user_name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let badges: Vec<&str> = event["badges"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|b| b["set_id"].as_str())
                .filter(|s| !s.is_empty())
                .take(4)
                .collect()
        })
        .unwrap_or_default();
    Some(json!({
        "username": name.unwrap_or("Viewer").chars().take(32).collect::<String>(),
        "message": message.chars().take(500).collect::<String>(),
        "color": event["color"].as_str().filter(|c| !c.is_empty()),
        "badges": badges,
        "duration": duration,
    }))
}

fn session(
    connection: &Connection,
    client: &Client,
    settings: &Value,
    log: &Logger,
) -> Result<(), rr_twitch::Error> {
    let fatal = |message: String| rr_twitch::Error {
        message,
        transient: false,
    };
    let entered = Credentials {
        client_id: setting_str(settings, "client_id", ""),
        client_secret: setting_str(settings, "client_secret", ""),
        channel: setting_str(settings, "channel", ""),
    };
    let credentials = Credentials::resolve(&Credentials::path(), &entered).map_err(|message| {
        set_status(client, ADDON_ID, "needs-credentials");
        fatal(message)
    })?;
    let channel = credentials.channel.clone();
    let stop = || connection.should_stop();
    set_status(client, ADDON_ID, "connecting");
    let mut session = Session::sign_in(
        credentials,
        Endpoints::default(),
        TokenFile(app_data_dir().join("twitch_chat_user_token.json")),
        &SCOPES,
        &stop,
        log,
    )?;
    // The signed-in account reads the chat; the channel is the broadcaster.
    let me = session
        .user(None)?
        .ok_or_else(|| fatal("Twitch did not say who signed in.".into()))?;
    let broadcaster = session
        .user(Some(&channel))?
        .ok_or_else(|| fatal(format!("Twitch channel '{channel}' was not found.")))?;
    let duration = setting_f64(settings, "duration", DEFAULT_DURATION, 2.0, 120.0);
    let subscriptions = [Subscription {
        kind: "channel.chat.message",
        version: "1",
        condition: json!({"broadcaster_user_id": broadcaster.id, "user_id": me.id}),
    }];
    listen(
        &mut session,
        &subscriptions,
        &mut || {
            set_status(client, ADDON_ID, "connected");
            log.info(format!("Twitch chat connected: #{channel}."));
        },
        &mut |event| {
            if let Some(payload) = chat_payload(event.data, duration) {
                if let Err(error) = client.post_json("/chat", &payload) {
                    log.warn(format!("Could not forward a chat message: {error}"));
                }
            }
        },
        &stop,
        log,
    )
}

fn run(cli: &CliArgs, client: &Client, log: Logger) {
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .addon_id(ADDON_ID)
            .api_url(cli.base_url())
            .logger(log.clone())
            .restart_on_config(true),
    );
    while let Some(settings) = wait_for_settings(&connection) {
        match session(&connection, client, &settings, &log) {
            Ok(()) => break,
            Err(error) if error.transient => {
                set_status(client, ADDON_ID, "reconnecting");
                log.warn(format!("{error}. Trying again in 20 seconds."));
                if sleep_unless_stopped(&connection, Duration::from_secs(20)) {
                    break;
                }
            }
            Err(error) => {
                log.error(format!("{error}"));
                log.info(
                    "Waiting. Change the settings and press Save, or stop and start this add-on.",
                );
                while !sleep_unless_stopped(&connection, Duration::from_secs(60)) {}
                break;
            }
        }
    }
    // Old messages must not stay on screen.
    let _ = client.post_json("/chat/clear", &json!({}));
    set_status(client, ADDON_ID, "stopped");
    connection.close();
}

fn main() -> ExitCode {
    let cli = CliArgs::parse();
    let client = Client::new(cli.base_url());
    let flag = |name: &str| cli.rest.iter().any(|a| a == name);
    let one_shot = |result: Result<Value, rr_sdk::ClientError>, done: &str| match result {
        Ok(_) => {
            println!("{done}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("Rubber Ring did not accept it: {error}");
            hold_window_on_error();
            ExitCode::FAILURE
        }
    };
    if flag("--check-api") {
        return one_shot(client.health(), "Rubber Ring is answering.");
    }
    if flag("--clear-chat") {
        return one_shot(client.post_json("/chat/clear", &json!({})), "Chat cleared.");
    }
    if flag("--test-message") {
        let duration = setting_f64(
            &cli.load_config(ADDON_ID),
            "duration",
            DEFAULT_DURATION,
            2.0,
            120.0,
        );
        let sample = json!({
            "username": "RubberRingTest",
            "message": "Twitch chat bubbles are working!",
            "color": "#A970FF",
            "badges": ["MOD", "VIP"],
            "duration": duration,
        });
        return one_shot(client.post_json("/chat", &sample), "Test message shown.");
    }
    let log = cli.logger();
    run(&cli, &client, log);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_events_become_bubbles() {
        let event = json!({"chatter_user_name": "Ada", "message": {"text": " hi "}, "color": "",
                           "badges": [{"set_id": "moderator"}, {"set_id": ""}]});
        let payload = chat_payload(&event, 9.0).unwrap();
        assert_eq!(payload["message"], "hi");
        assert_eq!(payload["badges"], json!(["moderator"]));
        assert!(payload["color"].is_null());
        assert!(chat_payload(&json!({"message": {"text": "  "}}), 9.0).is_none());
    }
}
