//! A complete Rubber Ring add-on in Rust (the SDK is `rr-sdk`).
//!
//!     cargo run -- [http://127.0.0.1:8765]
//!
//! It connects, shows a "Greeting" setting and a "Say hello" button in the Rubber Ring panel and closes when
//! Rubber Ring closes.  The first time, the panel asks you to Allow it.  When Rubber Ring starts it from the
//! `addons/` folder (`--api-url`, `--config`, `--log-file`) the same code registers with the injected token.

use std::sync::{Arc, Mutex};

use rr_sdk::{connect_addon, CliArgs, Client, ConnectOptions, StopReason, Toast};
use serde_json::{json, Value};

const ADDON_ID: &str = "hello-rust";
const DEFAULT_GREETING: &str = "Hello from Rust!";

fn greeting_of(config: &Value) -> String {
    config
        .get("greeting")
        .and_then(Value::as_str)
        .filter(|g| !g.is_empty())
        .unwrap_or(DEFAULT_GREETING)
        .to_owned()
}

fn main() {
    // `--api-url` is what the base passes; a hand-started run may give the URL as the first argument.
    let cli = CliArgs::parse();
    let logger = cli.logger();
    let base_url = match (&cli.api_url, cli.rest.first()) {
        (Some(url), _) => url.clone(),
        (None, Some(url)) if url.starts_with("http") => url.clone(),
        _ => cli.base_url(),
    };

    let manifest = json!({
        "name": "Hello (Rust)",
        "description": "A tiny add-on written in Rust with rr-sdk.",
        "settings": [{"key": "greeting", "label": "Greeting", "type": "text", "default": DEFAULT_GREETING, "max_length": 60}],
        "actions": [{"id": "hello", "label": "Say hello", "description": "Shows the greeting as a notification card."}],
    });

    let greeting = Arc::new(Mutex::new(DEFAULT_GREETING.to_owned()));
    let toast_client = Client::new(&base_url);
    let (on_config_greeting, on_action_greeting) = (greeting.clone(), greeting.clone());

    let connection = connect_addon(
        manifest,
        ConnectOptions::new()
            .api_url(&base_url)
            .addon_id(ADDON_ID)
            .logger(logger.clone())
            // New settings: after the user saved them, and once when the user allowed the add-on.
            .on_config(move |config| {
                if let Ok(mut current) = on_config_greeting.lock() {
                    *current = greeting_of(config);
                }
            })
            // A button was pressed; the text we return is shown in the panel.
            .on_action(move |action, _args| match action {
                "hello" => {
                    let text = on_action_greeting
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    toast_client
                        .toast(&Toast::new(&text).label("HELLO").sound("chime"))
                        .map_err(|error| error.to_string())?;
                    Ok(format!("Said: {text}"))
                }
                other => Err(format!("Unknown action {other}")),
            }),
    );

    // Already allowed before (or started by Rubber Ring): the settings are there right away.
    if connection.wait_connected(std::time::Duration::from_secs(2)) && connection.is_approved() {
        if let Ok(mut current) = greeting.lock() {
            *current = greeting_of(&connection.config());
        }
    }

    // Shutdown (Rubber Ring quit), base gone (it crashed, 20 s), Disconnect or Deny in the panel: all end here.
    match connection.wait_for_shutdown() {
        StopReason::Shutdown => logger.info("Rubber Ring was closed."),
        StopReason::BaseGone => logger.info("Rubber Ring is gone."),
        StopReason::Disconnected | StopReason::Denied => logger.info("Left the panel."),
        StopReason::Closed => {}
    }
    connection.close();
}
