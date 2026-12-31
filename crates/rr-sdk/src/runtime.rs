//! Small things every long-running add-on needs: waiting for settings, reading them leniently, reporting a status,
//! and keeping a double-clicked console window open long enough to read why it stopped.

use std::io::{BufRead, IsTerminal, Write};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::client::Client;
use crate::connection::Connection;

/// Waits until the base is reachable and the add-on is allowed, then returns the settings.  Keeps waiting when
/// Rubber Ring is not running yet; `None` only when the connection ended.
pub fn wait_for_settings(connection: &Connection) -> Option<Value> {
    while !connection.should_stop() {
        if connection.wait_approved(Duration::from_millis(500)) {
            return Some(connection.config());
        }
    }
    None
}

/// Sleeps for `time`, returning early (`true`) when the add-on should stop.
pub fn sleep_unless_stopped(connection: &Connection, time: Duration) -> bool {
    let started = Instant::now();
    loop {
        if connection.should_stop() {
            return true;
        }
        let left = time.saturating_sub(started.elapsed());
        if left.is_zero() {
            return false;
        }
        thread::sleep(left.min(Duration::from_millis(200)));
    }
}

/// Shows the add-on's state in the panel (`POST /v1/integrations`); failures are ignored.
pub fn set_status(client: &Client, integration_id: &str, status: &str) {
    let _ = client.post_json(
        "/v1/integrations",
        &json!({"integration_id": integration_id, "status": status}),
    );
}

/// A number setting (also accepted as text), clamped to `low..=high`.
pub fn setting_f64(settings: &Value, key: &str, default: f64, low: f64, high: f64) -> f64 {
    let value = match settings.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    };
    value
        .filter(|v| v.is_finite())
        .unwrap_or(default)
        .clamp(low, high)
}

/// A text setting; `default` when missing or empty.
pub fn setting_str(settings: &Value, key: &str, default: &str) -> String {
    settings
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

/// A checkbox setting.
pub fn setting_bool(settings: &Value, key: &str, default: bool) -> bool {
    match settings.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        _ => default,
    }
}

/// `true` when this program has a console window of its own (it was started by double-clicking), so the window
/// vanishes the moment the program ends.
#[cfg(windows)]
fn own_console_window() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(processes: *mut u32, count: u32) -> u32;
    }
    let mut processes = [0u32; 2];
    // SAFETY: the buffer holds `count` entries.
    unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 2) == 1 }
}

#[cfg(not(windows))]
fn own_console_window() -> bool {
    false
}

/// Call before exiting with an error: a double-clicked window waits for Enter.  Does nothing when Rubber Ring
/// started the add-on or when it runs in a terminal that stays open.
pub fn hold_window_on_error() {
    let managed = std::env::var_os("RUBBER_RING_ADDON_ID").is_some();
    if managed || !own_console_window() || !std::io::stdin().is_terminal() {
        return;
    }
    print!("\nPress Enter to close this window...");
    let _ = std::io::stdout().flush();
    let _ = std::io::stdin().lock().read_line(&mut String::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_read_leniently() {
        let s = json!({"n": "7", "big": 1e9, "b": "yes", "t": "  "});
        assert_eq!(setting_f64(&s, "n", 1.0, 0.0, 10.0), 7.0);
        assert_eq!(setting_f64(&s, "big", 1.0, 0.0, 10.0), 10.0);
        assert_eq!(setting_f64(&s, "none", 3.0, 0.0, 10.0), 3.0);
        assert!(setting_bool(&s, "b", false));
        assert_eq!(setting_str(&s, "t", "x"), "x");
    }
}
