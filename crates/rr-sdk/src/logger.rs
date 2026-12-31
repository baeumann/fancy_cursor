//! Tiny logger for add-ons: timestamped lines appended to the log file the base passes with `--log-file`
//! (the panel's **Log** button shows its tail), mirrored to stderr.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const KEEP_BYTES: usize = 128 * 1024;

/// Appends log lines to a file (when there is one) and to stderr.  Cloning shares the file.
#[derive(Clone, Default)]
pub struct Logger {
    inner: Arc<Mutex<Sink>>,
    quiet: bool,
}

#[derive(Default)]
struct Sink {
    file: Option<File>,
    path: Option<PathBuf>,
}

impl Logger {
    /// Stderr only.
    pub fn stderr() -> Logger {
        Logger::default()
    }

    /// No output at all (tests).
    pub fn silent() -> Logger {
        Logger {
            quiet: true,
            ..Logger::default()
        }
    }

    /// Append to `path` (created with its folders; an oversized file is cut to its last 128 KiB first) and to stderr.
    /// When the file cannot be opened the logger falls back to stderr only.
    pub fn to_file(path: impl AsRef<Path>) -> Logger {
        let path = path.as_ref();
        let logger = Logger::default();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        trim_file(path);
        if let Ok(mut sink) = logger.inner.lock() {
            sink.file = OpenOptions::new().create(true).append(true).open(path).ok();
            sink.path = Some(path.to_path_buf());
        }
        logger
    }

    /// Where the lines go, if to a file.
    pub fn path(&self) -> Option<PathBuf> {
        self.inner.lock().ok().and_then(|sink| sink.path.clone())
    }

    pub fn info(&self, message: impl AsRef<str>) {
        self.line("INFO", message.as_ref());
    }

    pub fn warn(&self, message: impl AsRef<str>) {
        self.line("WARNING", message.as_ref());
    }

    pub fn error(&self, message: impl AsRef<str>) {
        self.line("ERROR", message.as_ref());
    }

    pub fn debug(&self, message: impl AsRef<str>) {
        if std::env::var_os("RUBBER_RING_DEBUG").is_some() {
            self.line("DEBUG", message.as_ref());
        }
    }

    fn line(&self, level: &str, message: &str) {
        let line = format!(
            "{} {level} {}",
            utc_timestamp(),
            message.replace('\n', " | ")
        );
        if !self.quiet {
            eprintln!("{line}");
        }
        if let Ok(mut sink) = self.inner.lock() {
            if let Some(file) = sink.file.as_mut() {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}

fn trim_file(path: &Path) {
    let Ok(meta) = fs::metadata(path) else { return };
    if meta.len() <= MAX_FILE_BYTES {
        return;
    }
    let Ok(bytes) = fs::read(path) else { return };
    let start = bytes.len().saturating_sub(KEEP_BYTES);
    // Start at a line boundary so the first kept line is complete.
    let start = bytes[start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|offset| start + offset + 1)
        .unwrap_or(start);
    let _ = fs::write(path, &bytes[start..]);
}

/// `2026-12-27 14:03:09` in UTC (no time-zone database needed).
pub fn utc_timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_shape() {
        let stamp = utc_timestamp();
        assert_eq!(stamp.len(), 19);
        assert!(stamp.starts_with("20"));
    }

    #[test]
    fn writes_lines_and_trims_big_files() {
        let dir = std::env::temp_dir().join(format!("rr-sdk-log-{}", std::process::id()));
        let path = dir.join("nested").join("a.log");
        let _ = fs::remove_dir_all(&dir);
        let log = Logger::to_file(&path);
        log.info("hello\nworld");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("INFO hello | world"));
        drop(log);
        fs::write(&path, "x\n".repeat(700_000)).unwrap();
        let _ = Logger::to_file(&path);
        assert!(fs::metadata(&path).unwrap().len() <= KEEP_BYTES as u64);
        let _ = fs::remove_dir_all(&dir);
    }
}
