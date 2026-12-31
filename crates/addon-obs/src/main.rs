//! OBS Studio Companion: forwards OBS events to the overlay and sets up the OBS Browser Source.

mod events;
mod obs;
mod source;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use rr_sdk::{
    connect_addon, hold_window_on_error, set_status, sleep_unless_stopped, wait_for_settings,
    CliArgs, Client, ConnectOptions, Connection, Logger,
};
use serde_json::{json, Value};

use events::Settings;

const ADDON_ID: &str = "obs-companion";

fn manifest() -> Value {
    let check = |key: &str, label: &str| json!({"key": key, "label": label, "type": "checkbox", "default": true});
    json!({
        "name": "OBS Studio Companion",
        "description": "Connects to OBS WebSocket and forwards stream, recording, scene, microphone and replay events to the main Rubber Ring overlay.",
        "settings": [
            {"key": "host", "label": "OBS WebSocket host", "type": "text", "default": "127.0.0.1", "max_length": 255},
            {"key": "port", "label": "WebSocket port", "type": "number", "default": 4455, "min": 1, "max": 65535, "step": 1},
            {"key": "password", "label": "WebSocket password", "type": "password", "default": "", "secret": true,
             "description": "Use the password from OBS → Tools → WebSocket Server Settings. Saving changes restarts the companion."},
            {"key": "mic_input", "label": "Microphone input filter (optional)", "type": "text", "default": "", "max_length": 128},
            {"key": "duration", "label": "Notification duration (seconds)", "type": "number", "default": 5, "min": 0.5, "max": 60, "step": 0.5},
            check("sounds", "Play notification sounds"),
            check("notify_streaming", "Streaming start, stop and error notifications"),
            check("notify_recording", "Recording start and stop notifications"),
            check("notify_scene_changes", "Scene change notifications"),
            check("notify_microphone", "Microphone mute and unmute notifications"),
            check("notify_replay_saves", "Replay buffer saved notifications"),
            {"key": "event_styles", "label": "Advanced event styling (JSON)", "type": "json", "default": {}, "wide": true},
        ],
        "actions": [{
            "id": "add-source",
            "label": "Add / update full Rubber Ring overlay",
            "description": "Adds or refreshes the complete per-pixel-alpha Rubber Ring effect in the active OBS scene: animated ring, horizontal text, pixel map, visualizer, chat, particles and notifications.",
            "args": ["--add-source"],
        }],
    })
}

/// Stays connected to OBS and forwards events until the add-on stops or the connection breaks.
fn forward(
    connection: &Connection,
    client: &Client,
    settings: &Settings,
    log: &Logger,
    connected: &mut bool,
) -> Result<(), obs::Error> {
    let mut obs = obs::Client::connect(
        &settings.host,
        settings.port,
        &settings.password,
        obs::EVENTS,
    )?;
    let version = obs.request("GetVersion", json!({}))?;
    *connected = true;
    set_status(client, ADDON_ID, "connected");
    log.info(format!(
        "Connected to OBS {}.",
        version["obsVersion"].as_str().unwrap_or("")
    ));
    let mut checked = Instant::now();
    while !connection.should_stop() {
        for (kind, data) in obs.events()? {
            if kind == "ExitStarted" {
                return Err(obs::Error::Connection("OBS is closing".into()));
            }
            if let Some(payload) = settings.for_event(&kind, &data) {
                if let Err(error) = client.post_json("/v1/events", &payload) {
                    log.warn(format!(
                        "Could not send the OBS event to Rubber Ring: {error}"
                    ));
                }
            }
        }
        // A silent network failure is noticed by asking now and then.
        if checked.elapsed() >= Duration::from_secs(5) {
            checked = Instant::now();
            obs.request("GetVersion", json!({}))?;
            set_status(client, ADDON_ID, "connected");
        }
    }
    obs.close();
    Ok(())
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
    let mut delay = 2.0f64;
    let mut reported = String::new();
    while let Some(value) = wait_for_settings(&connection) {
        let settings = Settings::from(&value);
        let mut connected = false;
        let result = forward(&connection, client, &settings, &log, &mut connected);
        let Err(error) = result else { break };
        if connected {
            delay = 2.0;
            reported.clear();
        }
        let wait = match &error {
            obs::Error::Password(_) => {
                set_status(client, ADDON_ID, "needs-credentials");
                15.0
            }
            _ => {
                set_status(client, ADDON_ID, "reconnecting");
                delay
            }
        };
        // Say each problem once, not on every attempt.
        let message = error.to_string();
        if message != reported {
            log.warn(format!("{message} The companion keeps trying."));
            reported = message;
        }
        if sleep_unless_stopped(&connection, Duration::from_secs_f64(wait)) {
            break;
        }
        delay = (delay * 1.5).min(15.0);
    }
    set_status(client, ADDON_ID, "stopped");
    connection.close();
}

fn main() -> ExitCode {
    let cli = CliArgs::parse();
    let client = Client::new(cli.base_url());
    let log = cli.logger();
    if cli.rest.iter().any(|a| a == "--add-source") {
        let settings = Settings::from(&cli.load_config(ADDON_ID));
        return match source::add_browser_source(&settings, &cli.base_url()) {
            Ok(message) => {
                log.info(&message);
                println!("{message}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                log.error(format!("Could not add the OBS Browser Source: {error}"));
                println!("Could not add the OBS Browser Source: {error}");
                hold_window_on_error();
                ExitCode::from(2)
            }
        };
    }
    run(&cli, &client, log);
    ExitCode::SUCCESS
}
