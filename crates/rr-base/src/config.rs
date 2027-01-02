//! Process-level configuration: folders, ports, environment variables, startup logs, opening the browser.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rr_core::consts::{API_HOST, API_PORT};

/// Overrides the settings folder.
pub const ENV_DATA_DIR: &str = "RUBBER_RING_DATA_DIR";
/// Overrides the add-ons folder.
pub const ENV_ADDONS_DIR: &str = "RUBBER_RING_ADDONS_DIR";
/// Overrides the API port (default 8765).
pub const ENV_PORT: &str = "RUBBER_RING_PORT";
/// `1` keeps the panel from opening in the browser.
pub const ENV_NO_BROWSER: &str = "RUBBER_RING_NO_BROWSER";

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `%APPDATA%\RubberRingFollower` on Windows, `$XDG_CONFIG_HOME/RubberRingFollower` or `~/.config/RubberRingFollower`
/// elsewhere; `RUBBER_RING_DATA_DIR` wins.
pub fn settings_dir() -> PathBuf {
    if let Some(dir) = env_path(ENV_DATA_DIR) {
        return dir;
    }
    let base = if cfg!(windows) {
        env_path("APPDATA").or_else(|| env_path("USERPROFILE"))
    } else {
        env_path("XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| env_path("HOME").map(|home| home.join(".config")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("RubberRingFollower")
}

/// `<exe dir>/addons`; `RUBBER_RING_ADDONS_DIR` wins.
pub fn addons_dir() -> PathBuf {
    if let Some(dir) = env_path(ENV_ADDONS_DIR) {
        return dir;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.join("addons")))
        .unwrap_or_else(|| PathBuf::from("addons"))
}

/// The folder of the main program, where `cargo build` also puts the add-ons.  `None` when
/// `RUBBER_RING_ADDONS_DIR` chooses where add-ons come from.
pub fn built_programs_dir() -> Option<PathBuf> {
    if env_path(ENV_ADDONS_DIR).is_some() {
        return None;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
}

/// The API port: `RUBBER_RING_PORT` or 8765.
pub fn api_port() -> Result<u16, String> {
    match std::env::var(ENV_PORT) {
        Ok(text) if !text.trim().is_empty() => match text.trim().parse::<u16>() {
            Ok(port) if port > 0 => Ok(port),
            _ => Err(format!(
                "{ENV_PORT} must be a port number between 1 and 65535 (got '{text}')."
            )),
        },
        _ => Ok(API_PORT),
    }
}

/// Whether the panel must not be opened automatically.
pub fn no_browser() -> bool {
    std::env::var(ENV_NO_BROWSER)
        .map(|v| {
            matches!(
                v.trim().to_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Opens `url` in the default browser; failures are ignored (the URL stays usable by hand).
pub fn open_browser(url: &str) {
    use std::process::{Command, Stdio};
    let mut command = if cfg!(windows) {
        let mut c = Command::new("cmd");
        // The empty title argument keeps `start` from treating the URL as the window title.
        c.args(["/C", "start", "", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(mut child) = command.spawn() {
        // Reap it in the background so no zombie is left behind.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// `true` when something on `port` answers `GET /health` like a Rubber Ring does.
pub fn another_instance_answers(port: u16) -> bool {
    let Some(addr) = (API_HOST, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
    else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let request =
        format!("GET /health HTTP/1.0\r\nHost: {API_HOST}:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut reply = Vec::new();
    let _ = stream.take(8192).read_to_end(&mut reply);
    let text = String::from_utf8_lossy(&reply);
    text.starts_with("HTTP/1.")
        && text.contains(" 200 ")
        && text.replace(' ', "").contains("\"status\":\"ok\"")
}

/// `YYYY-MM-DDTHH:MM:SS` in UTC (std has no time zone support).
pub fn iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn now_iso() -> String {
    iso_utc(rr_core::util::now_secs() as u64)
}

fn append(path: &Path, text: &str) -> Option<PathBuf> {
    std::fs::create_dir_all(path.parent()?).ok()?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    file.write_all(text.as_bytes()).ok()?;
    Some(path.to_path_buf())
}

/// Appends a line to `<settings>/logs/renderer.log` (startup problems, add-on runtime errors).
pub fn log_line(settings_dir: &Path, message: &str) {
    let _ = append(
        &settings_dir.join("logs").join("renderer.log"),
        &format!("[{}Z] {message}\n", now_iso()),
    );
}

/// Appends a startup failure to `<settings>/logs/startup.log`; returns the file when it could be written.
pub fn write_fatal_log(settings_dir: &Path, message: &str) -> Option<PathBuf> {
    append(
        &settings_dir.join("logs").join("startup.log"),
        &format!(
            "\n{}\n{}Z startup failure\n{message}\n",
            "=".repeat(72),
            now_iso()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_utc_formats_known_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00");
        assert_eq!(iso_utc(1_782_864_000 + 3661), "2026-07-01T01:01:01");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00");
    }
}
