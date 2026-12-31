//! Reminder Scheduler add-on for Rubber Ring Follower.
//!
//! Rubber Ring itself is only the platform; reminders are this add-on.  It keeps the reminder list in its own
//! settings (an editable table in the Rubber Ring panel) and, when a reminder is due, asks the platform to show a
//! notification card with `POST /v1/toast`.  It runs from the `addons/` folder or can be started by hand.

mod reminders;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use rr_sdk::{
    connect_addon, default_config_path, hold_window_on_error, CliArgs, Client, ConnectOptions,
    LocalTime, Logger, StopReason, Toast,
};
use serde_json::{json, Value};

use reminders::{Files, Scheduler, Settings};

const ADDON_ID: &str = "scheduler";

fn manifest() -> Value {
    let sounds = json!([
        {"value": "soothing", "label": "Soothing (default)"}, {"value": "chime", "label": "Soft chime"},
        {"value": "soft", "label": "Soft pulse"}, {"value": "success", "label": "Success"},
        {"value": "alert", "label": "Alert"}, {"value": "none", "label": "No sound"},
    ]);
    json!({
        "id": ADDON_ID,
        "name": "Reminder Scheduler",
        "description": "Shows a notification card (and a sound) at the time of each reminder. Add rows below, then save.",
        "settings": [
            {"key": "reminders", "label": "Reminders", "type": "list", "default": [], "max_rows": 100, "wide": true,
             "description": "One-time reminders switch themselves off after they have fired.",
             "columns": [
                {"key": "title", "label": "What should I remind you?", "type": "text", "max_length": 80, "placeholder": "e.g. Eat lunch"},
                {"key": "time", "label": "Time", "type": "time", "default": "12:00"},
                {"key": "repeat", "label": "Repeat", "type": "select", "default": "daily", "options": [
                    {"value": "daily", "label": "Every day"}, {"value": "weekdays", "label": "Weekdays (Mon–Fri)"},
                    {"value": "once", "label": "One time only"}]},
                {"key": "date", "label": "Date (one time only)", "type": "date"},
                {"key": "sound", "label": "Sound", "type": "select", "default": "soothing", "options": sounds},
                {"key": "enabled", "label": "On", "type": "checkbox", "default": true},
             ]},
            {"key": "catch_up_minutes", "label": "Still show a reminder that was missed by up to (minutes)", "type": "number", "default": 10, "min": 0, "max": 120, "step": 1,
             "description": "Covers a PC that was asleep or busy at the exact time. 0 = only in the exact minute. A reminder you create after its time is never shown late."},
            {"key": "snooze_minutes", "label": "Snooze for (minutes)", "type": "number", "default": 10, "min": 1, "max": 240, "step": 1},
            {"key": "poll_interval", "label": "Check interval (seconds)", "type": "number", "default": 1.0, "min": 0.25, "max": 10, "step": 0.25},
        ],
        "actions": [
            {"id": "test", "label": "Show a test reminder", "description": "Shows a notification card with the sound of the first reminder.", "args": ["--test"]},
            {"id": "snooze", "label": "Snooze the last reminder", "description": "Shows the reminder that fired last once more after the snooze time.", "args": ["--snooze"]},
        ],
    })
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

/// Where versions before the add-on split kept the reminders.
fn legacy_alerts() -> PathBuf {
    std::env::var_os("APPDATA")
        .map_or_else(home, PathBuf::from)
        .join("RubberRingFollower")
        .join("alerts.json")
}

fn show(client: &Client, title: &str, label: &str, time: &str, sound: &str) -> Result<(), String> {
    client
        .toast(&Toast::new(title).label(label).time(time).sound(sound))
        .map(drop)
        .map_err(|e| e.to_string())
}

fn run(cli: &CliArgs, client: &Client, files: Files, log: Logger) {
    let imported = files.import_legacy(&legacy_alerts());
    if imported > 0 {
        log.info(format!(
            "Took over {imported} reminder(s) from the old built-in list."
        ));
    }
    // Shows the reminder table in the Rubber Ring panel and keeps trying while Rubber Ring is not up yet.
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .addon_id(ADDON_ID)
            .api_url(cli.base_url())
            .logger(log.clone()),
    );
    log.info(format!(
        "Reminder Scheduler started (settings: {}).",
        files.config().display()
    ));
    let mut scheduler = Scheduler::new(files);
    loop {
        let settings = scheduler.tick(LocalTime::now(), &mut |card| {
            let result = show(client, &card.title, card.label, &card.time, &card.sound);
            match &result {
                Ok(()) => log.info(format!("Showed reminder '{}'.", card.title)),
                Err(error) => {
                    log.warn(format!("Could not show reminder '{}': {error}", card.title))
                }
            }
            result.is_ok()
        });
        let pause = Duration::from_secs_f64(settings.poll_interval);
        match connection.wait_for_shutdown_timeout(pause) {
            Some(StopReason::Shutdown | StopReason::BaseGone | StopReason::Closed) => break,
            // The panel connection was removed: reminders keep running.
            Some(_) => thread::sleep(pause),
            None => {}
        }
    }
    connection.close();
    log.info("Reminder Scheduler stopped.");
}

/// The Test button: a card with the sound of the first reminder.
fn show_test(client: &Client, config: &Path) -> Result<String, String> {
    let settings = Settings::load(config);
    let sound = settings
        .reminders
        .iter()
        .find(|row| row.is_object())
        .map_or_else(|| "soothing".to_string(), reminders::sound_of);
    show(
        client,
        "This is a test reminder",
        "REMINDER",
        &LocalTime::now().hhmm(),
        &sound,
    )
    .map_err(|_| "Rubber Ring did not answer. Is it running?".to_string())?;
    Ok("A test reminder was shown.".into())
}

fn main() -> ExitCode {
    let cli = CliArgs::parse();
    let test = cli.rest.iter().any(|a| a == "--test");
    let snooze = cli.rest.iter().any(|a| a == "--snooze");
    let api_url = cli.base_url();
    let fallback = home().join(".rubber_ring").join("scheduler.json");
    let config = cli
        .config
        .clone()
        .or_else(|| default_config_path(ADDON_ID, Some(&fallback), Some(&api_url)))
        .unwrap_or(fallback);
    let client = Client::new(&api_url);
    let files = Files::new(config);

    // The panel buttons start a short second process.
    if test || snooze {
        let result = if test {
            show_test(&client, files.config())
        } else {
            files.snooze_last(LocalTime::now())
        };
        return match result {
            Ok(message) => {
                println!("{message}");
                ExitCode::SUCCESS
            }
            Err(message) => {
                println!("{message}");
                hold_window_on_error();
                ExitCode::FAILURE
            }
        };
    }
    let mut cli = cli;
    cli.log_file
        .get_or_insert_with(|| home().join(".rubber_ring").join("scheduler.log"));
    let log = cli.logger();
    run(&cli, &client, files, log);
    ExitCode::SUCCESS
}
