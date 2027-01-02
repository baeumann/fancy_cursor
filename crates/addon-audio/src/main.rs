//! Audio Visualizer: records what the computer plays (or a microphone) and streams spectrum levels to the base.

mod capture;
mod spectrum;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use rr_sdk::{
    connect_addon, hold_window_on_error, set_status, setting_f64, setting_str,
    sleep_unless_stopped, wait_for_settings, CliArgs, Client, ConnectOptions, Connection, Logger,
};
use serde_json::{json, Value};

use capture::{Capture, Wanted};
use spectrum::Analyzer;

const ADDON_ID: &str = "audio-visualizer";
const PREVIEW: Duration = Duration::from_millis(2500);

fn manifest() -> Value {
    let number = |key: &str, label: &str, default: f64, min: f64, max: f64, step: f64| json!({"key": key, "label": label, "type": "number", "default": default, "min": min, "max": max, "step": step});
    let color = |key: &str, label: &str, default: &str| json!({"key": key, "label": label, "type": "text", "default": default, "max_length": 7});
    json!({
        "name": "Audio Visualizer",
        "description": "Captures system or microphone audio and draws a spectrum beside the cursor.",
        "settings": [
            {"key": "source", "label": "Audio source", "type": "select", "default": "system", "options": [
                {"value": "system", "label": "System output"}, {"value": "microphone", "label": "Microphone / input device"}]},
            {"key": "device", "label": "Device name (optional)", "type": "text", "default": "", "max_length": 200},
            {"key": "color_mode", "label": "Colours", "type": "select", "default": "rainbow", "options": [
                {"value": "rainbow", "label": "Moving rainbow"}, {"value": "custom", "label": "The three colours below"}]},
            {"key": "style", "label": "Style", "type": "select", "default": "bars", "options": [
                {"value": "bars", "label": "Spectrum bars beside the cursor"}, {"value": "rings", "label": "Concentric circles around the cursor"},
                {"value": "both", "label": "Both"}]},
            number("columns", "Spectrum columns", 24.0, 12.0, 32.0, 1.0),
            number("rows", "Spectrum height", 12.0, 4.0, 16.0, 1.0),
            number("pixel_size", "Block size", 6.0, 2.0, 12.0, 1.0),
            number("sensitivity", "Sensitivity", 3.0, 0.2, 20.0, 0.1),
            number("fps", "Update rate (FPS)", 30.0, 5.0, 60.0, 1.0),
            color("color", "Low block colour", "#00FFAA"),
            color("accent_color", "Middle block colour", "#37BFFF"),
            color("peak_color", "Top block colour", "#FF4BC8"),
            number("offset_x", "Horizontal offset", 150.0, -1000.0, 1000.0, 1.0),
            number("offset_y", "Vertical offset", 90.0, -1000.0, 1000.0, 1.0),
        ],
        "actions": [
            {"id": "test-visualizer", "label": "Test the visualizer", "description": "Shows a moving test spectrum for a few seconds.", "args": ["--test-visualizer"]},
            {"id": "list-devices", "label": "List available audio devices", "description": "Prints the available capture devices to the add-on log.", "args": ["--list-devices"]},
        ],
    })
}

struct Settings {
    system: bool,
    device: String,
    columns: usize,
    sensitivity: f64,
    fps: f64,
    /// Everything of a frame except the levels.
    look: Value,
}

fn hex_color(settings: &Value, key: &str, default: &str) -> String {
    let value = setting_str(settings, key, default);
    let valid = value.len() == 7
        && value.starts_with('#')
        && value[1..].chars().all(|c| c.is_ascii_hexdigit());
    if valid {
        value
    } else {
        default.to_string()
    }
}

impl Settings {
    fn from(value: &Value) -> Settings {
        let whole = |key: &str, default: f64, low: f64, high: f64| {
            setting_f64(value, key, default, low, high) as i64
        };
        let color_mode = match setting_str(value, "color_mode", "rainbow").as_str() {
            "custom" => "custom",
            _ => "rainbow",
        };
        Settings {
            system: setting_str(value, "source", "system") != "microphone",
            device: setting_str(value, "device", ""),
            columns: whole("columns", 24.0, 12.0, 32.0) as usize,
            sensitivity: setting_f64(value, "sensitivity", 3.0, 0.2, 20.0),
            fps: setting_f64(value, "fps", 30.0, 5.0, 60.0),
            look: json!({
                "rows": whole("rows", 12.0, 4.0, 16.0),
                "pixel_size": whole("pixel_size", 6.0, 2.0, 12.0),
                "color_mode": color_mode,
                "style": match setting_str(value, "style", "bars").as_str() {
                    style @ ("rings" | "both") => style.to_string(),
                    _ => "bars".to_string(),
                },
                "color": hex_color(value, "color", "#00FFAA"),
                "accent_color": hex_color(value, "accent_color", "#37BFFF"),
                "peak_color": hex_color(value, "peak_color", "#FF4BC8"),
                "visible": true,
                "offset_x": whole("offset_x", 150.0, -1000.0, 1000.0),
                "offset_y": whole("offset_y", 90.0, -1000.0, 1000.0),
                "wobble": true,
            }),
        }
    }

    fn frame(&self, levels: &[f32]) -> Value {
        let mut frame = self.look.clone();
        frame["levels"] = levels
            .iter()
            .map(|&l| (f64::from(l.clamp(0.0, 1.0)) * 1000.0).round() / 1000.0)
            .collect();
        frame
    }
}

/// A made-up song: a kick drum and two waves running across the columns.
fn demo_levels(columns: usize, time: f32) -> Vec<f32> {
    let kick = (1.0 - (time * 2.1).fract() * 2.6).max(0.0);
    (0..columns)
        .map(|i| {
            let x = i as f32 / columns as f32;
            let wave = (x * 11.0 - time * 7.0).sin() * 0.5 + 0.5;
            let other = (x * 23.0 + time * 4.3).sin() * 0.5 + 0.5;
            let low = if x < 0.22 { kick } else { 0.0 };
            (low * 0.95 + (wave * 0.55 + other * 0.25) * (1.0 - x * 0.45)).min(1.0)
        })
        .collect()
}

/// Sends the test spectrum for `time`; `false` when the base did not take it.
fn play_demo(
    client: &Client,
    settings: &Settings,
    time: Duration,
    stop: &dyn Fn() -> bool,
) -> bool {
    let started = Instant::now();
    while started.elapsed() < time && !stop() {
        let levels = demo_levels(settings.columns, started.elapsed().as_secs_f32());
        if client.visualizer_frame(&settings.frame(&levels)).is_err() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(33));
    }
    true
}

/// Records and sends frames until the add-on stops, the device fails or the default device changes.
fn stream(
    connection: &Connection,
    client: &Client,
    settings: &Settings,
    capture: &mut Capture,
    log: &Logger,
) {
    let mut analyzer = Analyzer::new(
        capture.rate,
        settings.columns,
        settings.sensitivity,
        settings.fps,
    );
    let interval = Duration::from_secs_f64(1.0 / settings.fps);
    let mut samples = Vec::with_capacity(spectrum::BLOCK);
    let default_at_start = capture::default_device_name(settings.system);
    let mut next = Instant::now();
    let mut heard = Instant::now();
    let mut checked = Instant::now();
    let mut status = "";
    let mut complained = false;
    while !connection.should_stop() && !capture.failed() {
        let fresh = capture.newest(&mut samples);
        if fresh {
            heard = Instant::now();
        }
        // Windows delivers nothing at all while nothing is playing: that is silence, not the last block again.
        let quiet = heard.elapsed() > Duration::from_millis(150);
        let levels = if quiet {
            vec![0.0; settings.columns]
        } else {
            analyzer.levels(&samples)
        };
        let now_status = if levels.iter().any(|&l| l > 0.0) {
            "capturing"
        } else {
            "input-silent"
        };
        if let Err(error) = client.visualizer_frame(&settings.frame(&levels)) {
            if !complained {
                log.warn(format!("Rubber Ring did not take a frame: {error}"));
                complained = true;
            }
            if sleep_unless_stopped(connection, Duration::from_millis(500)) {
                break;
            }
        }
        if checked.elapsed() >= Duration::from_secs(2) {
            checked = Instant::now();
            status = "";
            if settings.device.is_empty()
                && capture::default_device_name(settings.system) != default_at_start
            {
                log.info("The default audio device changed.");
                break;
            }
        }
        if status != now_status {
            status = now_status;
            set_status(client, ADDON_ID, status);
        }
        next += interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
}

fn run(cli: &CliArgs, client: &Client, log: Logger, demo: bool) {
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .addon_id(ADDON_ID)
            .api_url(cli.base_url())
            .logger(log.clone())
            .restart_on_config(true),
    );
    let mut reported = String::new();
    let mut preview = true;
    while let Some(value) = wait_for_settings(&connection) {
        let settings = Settings::from(&with_overrides(value, &cli.rest));
        let stop = || connection.should_stop();
        if demo {
            set_status(client, ADDON_ID, "test-spectrum");
            play_demo(client, &settings, Duration::from_secs(86_400), &stop);
            break;
        }
        if preview {
            preview = false;
            set_status(client, ADDON_ID, "test-spectrum");
            play_demo(client, &settings, PREVIEW, &stop);
        }
        let wanted = Wanted {
            system: settings.system,
            device: &settings.device,
        };
        match Capture::open(&wanted) {
            Ok(mut capture) => {
                reported.clear();
                log.info(format!(
                    "Listening to {} ({} Hz).",
                    capture.device, capture.rate
                ));
                stream(&connection, client, &settings, &mut capture, &log);
            }
            Err(error) => {
                set_status(client, ADDON_ID, "waiting-for-input");
                if error != reported {
                    log.error(format!("{error} Trying again every few seconds."));
                    reported = error;
                }
                if sleep_unless_stopped(&connection, Duration::from_secs(3)) {
                    break;
                }
            }
        }
        if sleep_unless_stopped(&connection, Duration::from_millis(700)) {
            break;
        }
    }
    let _ = client.visualizer_stop();
    set_status(client, ADDON_ID, "stopped");
    connection.close();
}

/// Command-line options of the old script (`--source`, `--device`, `--columns`, ...) override the saved settings.
fn with_overrides(mut settings: Value, args: &[String]) -> Value {
    for key in [
        "source",
        "device",
        "columns",
        "rows",
        "sensitivity",
        "fps",
        "color",
        "accent_color",
        "peak_color",
        "color_mode",
        "style",
        "pixel_size",
        "offset_x",
        "offset_y",
    ] {
        let flag = format!("--{}", key.replace('_', "-"));
        let value = args.iter().enumerate().find_map(|(i, a)| {
            if *a == flag {
                args.get(i + 1).cloned()
            } else {
                a.strip_prefix(&format!("{flag}=")).map(str::to_string)
            }
        });
        if let Some(value) = value {
            settings[key] = Value::String(value);
        }
    }
    settings
}

fn main() -> ExitCode {
    let cli = CliArgs::parse();
    let client = Client::new(cli.base_url());
    let log = cli.logger();
    let flag = |name: &str| cli.rest.iter().any(|a| a == name);
    if flag("--list-devices") {
        for line in capture::list_devices() {
            println!("{line}");
            log.info(line);
        }
        hold_window_on_error();
        return ExitCode::SUCCESS;
    }
    let settings = || Settings::from(&with_overrides(cli.load_config(ADDON_ID), &cli.rest));
    if flag("--test-visualizer") {
        let settings = settings();
        let shown = play_demo(&client, &settings, Duration::from_secs(5), &|| false);
        // A running capture takes over again with its next frame.
        let _ = client.visualizer_stop();
        return if shown {
            println!("Test spectrum shown.");
            ExitCode::SUCCESS
        } else {
            println!("Rubber Ring did not accept the test spectrum. Is it running?");
            hold_window_on_error();
            ExitCode::FAILURE
        };
    }
    if flag("--diagnose") {
        let settings = settings();
        for line in capture::list_devices() {
            println!("{line}");
        }
        match Capture::open(&Wanted {
            system: settings.system,
            device: &settings.device,
        }) {
            Ok(capture) => println!("Recording works: {} ({} Hz).", capture.device, capture.rate),
            Err(error) => println!("Recording does not work: {error}"),
        }
        match client.health() {
            Ok(_) => println!("Rubber Ring API: OK ({}).", cli.base_url()),
            Err(error) => println!("Rubber Ring API: not answering ({error})."),
        }
        hold_window_on_error();
        return ExitCode::SUCCESS;
    }
    let demo = flag("--demo");
    run(&cli, &client, log, demo);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_accepted_by_the_base_rules() {
        let settings = Settings::from(
            &json!({"columns": 99, "rows": "2", "color": "red", "color_mode": "custom"}),
        );
        assert_eq!(settings.columns, 32);
        let frame = settings.frame(&demo_levels(settings.columns, 0.3));
        assert_eq!(frame["rows"], 4);
        assert_eq!(frame["color"], "#00FFAA");
        assert_eq!(frame["levels"].as_array().unwrap().len(), 32);
        assert!(frame["levels"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| (0.0..=1.0).contains(&l.as_f64().unwrap())));
    }

    #[test]
    fn command_line_options_override_settings() {
        let args = [
            "--source".to_string(),
            "microphone".into(),
            "--columns=12".into(),
        ];
        let settings = Settings::from(&with_overrides(json!({"source": "system"}), &args));
        assert!(!settings.system);
        assert_eq!(settings.columns, 12);
    }
}
