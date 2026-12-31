//! Twitch EventSub notifications (follows, subscriptions, cheers, raids, channel point redemptions).

mod alerts;

use std::process::ExitCode;
use std::time::Duration;

use rr_sdk::{
    connect_addon, hold_window_on_error, set_status, setting_bool, setting_f64, setting_str,
    sleep_unless_stopped, wait_for_settings, CliArgs, Client, ConnectOptions, Connection, Logger,
};
use rr_twitch::{app_data_dir, listen, Credentials, Endpoints, Session, Subscription, TokenFile};
use serde_json::{json, Value};

use alerts::Alert;

const ADDON_ID: &str = "twitch-alerts";
const SCOPES: [&str; 4] = [
    "moderator:read:followers",
    "channel:read:subscriptions",
    "bits:read",
    "channel:read:redemptions",
];

fn manifest() -> Value {
    json!({
        "name": "Twitch Alerts",
        "description": "Twitch EventSub notifications for follows, subscriptions, cheers, raids and channel point redemptions.",
        "settings": [
            {"key": "client_id", "label": "Twitch application Client ID", "type": "text", "default": "", "max_length": 64,
             "description": "From https://dev.twitch.tv/console/apps (OAuth redirect URL: http://localhost:17563). Leave empty if already set up."},
            {"key": "client_secret", "label": "Twitch Client Secret", "type": "password", "secret": true, "default": "", "max_length": 128},
            {"key": "channel", "label": "Twitch channel", "type": "text", "default": "", "max_length": 64},
            {"key": "alert_duration", "label": "Alert duration (seconds)", "type": "number", "default": 6, "min": 0.5, "max": 60, "step": 0.5},
            {"key": "enable_sounds", "label": "Enable notification sounds", "type": "checkbox", "default": true},
        ],
        "actions": [{"id": "test-alert", "label": "Send test alert", "description": "Sends a test alert through the main Rubber Ring overlay.", "args": ["--test-alert"]}],
    })
}

struct Options {
    duration: f64,
    sounds: bool,
}

impl Options {
    fn from(settings: &Value) -> Options {
        let env = |key: &str| std::env::var(key).ok();
        let default_duration = env("RUBBER_RING_ALERT_DURATION")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(6.0);
        let default_sounds = env("RUBBER_RING_ENABLE_SOUNDS").is_none_or(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        });
        Options {
            duration: setting_f64(settings, "alert_duration", default_duration, 0.5, 60.0),
            sounds: setting_bool(settings, "enable_sounds", default_sounds),
        }
    }
}

fn send(client: &Client, alert: &Alert, options: &Options, log: &Logger) -> bool {
    let mut sent = client.post_json("/overlay", &alert.payload(options.duration, options.sounds));
    // Where the base cannot play sounds, the alert is still worth showing.
    if options.sounds
        && sent
            .as_ref()
            .is_err_and(|e| e.to_string().contains("Sound playback"))
    {
        sent = client.post_json("/overlay", &alert.payload(options.duration, false));
    }
    match sent {
        Ok(_) => true,
        Err(error) => {
            log.error(format!("Could not show the alert: {error}"));
            false
        }
    }
}

/// Signs in and forwards events until the add-on is told to stop.
fn session(
    connection: &Connection,
    client: &Client,
    settings: &Value,
    log: &Logger,
) -> Result<(), rr_twitch::Error> {
    let entered = Credentials {
        client_id: setting_str(settings, "client_id", ""),
        client_secret: setting_str(settings, "client_secret", ""),
        channel: setting_str(settings, "channel", ""),
    };
    let credentials = Credentials::resolve(&Credentials::path(), &entered).map_err(|message| {
        set_status(client, ADDON_ID, "needs-credentials");
        rr_twitch::Error {
            message,
            transient: false,
        }
    })?;
    let channel = credentials.channel.clone();
    let stop = || connection.should_stop();
    set_status(client, ADDON_ID, "connecting");
    let mut session = Session::sign_in(
        credentials,
        Endpoints::default(),
        TokenFile(app_data_dir().join("twitch_user_token.json")),
        &SCOPES,
        &stop,
        log,
    )?;
    let fatal = |message: String| rr_twitch::Error {
        message,
        transient: false,
    };
    let me = session
        .user(None)?
        .ok_or_else(|| fatal("Twitch did not say who signed in.".into()))?;
    let broadcaster = session
        .user(Some(&channel))?
        .ok_or_else(|| fatal(format!("Twitch channel '{channel}' was not found.")))?;
    let id = broadcaster.id.as_str();
    let sub = |kind, version, condition| Subscription {
        kind,
        version,
        condition,
    };
    let subscriptions = [
        sub(
            "channel.follow",
            "2",
            json!({"broadcaster_user_id": id, "moderator_user_id": me.id}),
        ),
        sub("channel.subscribe", "1", json!({"broadcaster_user_id": id})),
        sub("channel.cheer", "1", json!({"broadcaster_user_id": id})),
        sub("channel.raid", "1", json!({"to_broadcaster_user_id": id})),
        sub(
            "channel.channel_points_custom_reward_redemption.add",
            "1",
            json!({"broadcaster_user_id": id}),
        ),
    ];
    let options = Options::from(settings);
    listen(
        &mut session,
        &subscriptions,
        &mut || {
            set_status(client, ADDON_ID, "connected");
            log.info(format!(
                "Connected to Twitch channel '{channel}'. Alerts hide after {:.1} s.",
                options.duration
            ));
            send(client, &alerts::connected(), &options, log);
        },
        &mut |event| {
            if let Some(alert) = alerts::for_event(event.kind, event.data) {
                send(client, &alert, &options, log);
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
    // The add-on never exits because of a problem: it says what is wrong and stays, so the settings can be fixed
    // in the panel (saving restarts it).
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
    set_status(client, ADDON_ID, "stopped");
    connection.close();
}

fn main() -> ExitCode {
    let cli = CliArgs::parse();
    let client = Client::new(cli.base_url());
    let log = cli.logger();
    let flag = |name: &str| cli.rest.iter().any(|a| a == name);
    if flag("--check-api") {
        return match client.health() {
            Ok(_) => {
                println!("Rubber Ring is answering at {}.", cli.base_url());
                ExitCode::SUCCESS
            }
            Err(error) => {
                println!(
                    "Rubber Ring is not answering at {}: {error}",
                    cli.base_url()
                );
                hold_window_on_error();
                ExitCode::from(2)
            }
        };
    }
    if flag("--test-alert") {
        let options = Options::from(&cli.load_config(ADDON_ID));
        return if send(&client, &alerts::test(), &options, &log) {
            println!("Test alert sent.");
            ExitCode::SUCCESS
        } else {
            println!("The test alert could not be sent. Is Rubber Ring running?");
            hold_window_on_error();
            ExitCode::FAILURE
        };
    }
    run(&cli, &client, log);
    ExitCode::SUCCESS
}
