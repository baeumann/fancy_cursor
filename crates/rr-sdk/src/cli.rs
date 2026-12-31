//! Command-line and file helpers for add-ons that the base starts (folder add-ons and one-shot actions).
//!
//! The base starts `addons/<id>/Program` with `--api-url <url> --config <settings.json> --log-file <file>` and,
//! for a button without a handler, the action's own `args` after those.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::client::{base_url_from_environment, Client};
use crate::logger::Logger;

/// The arguments the base passes, plus everything else in `rest` (the action's own arguments).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CliArgs {
    pub api_url: Option<String>,
    pub config: Option<PathBuf>,
    pub log_file: Option<PathBuf>,
    pub rest: Vec<String>,
}

impl CliArgs {
    /// Parse `std::env::args()` (without the program name).
    pub fn parse() -> CliArgs {
        CliArgs::parse_from(std::env::args().skip(1))
    }

    /// Accepts `--flag value` and `--flag=value`; a flag without a value is kept in `rest`.
    pub fn parse_from<I, S>(args: I) -> CliArgs
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut out = CliArgs::default();
        let mut iter = args.into_iter().map(Into::into).peekable();
        while let Some(arg) = iter.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => {
                    (flag.to_owned(), Some(value.to_owned()))
                }
                _ => (arg.clone(), None),
            };
            if !matches!(flag.as_str(), "--api-url" | "--config" | "--log-file") {
                out.rest.push(arg);
                continue;
            }
            let value = match inline {
                Some(value) => value,
                None => match iter.next() {
                    Some(value) => value,
                    None => {
                        out.rest.push(arg);
                        break;
                    }
                },
            };
            match flag.as_str() {
                "--api-url" => out.api_url = Some(value),
                "--config" => out.config = Some(PathBuf::from(value)),
                _ => out.log_file = Some(PathBuf::from(value)),
            }
        }
        out
    }

    /// `--api-url`, else `RUBBER_RING_BASE_URL`, else the default address.
    pub fn base_url(&self) -> String {
        base_url_from_environment(self.api_url.as_deref())
    }

    /// A logger writing to `--log-file` (stderr only without one).
    pub fn logger(&self) -> Logger {
        // Under Rubber Ring stderr is already written to the log file; logging there twice would double lines.
        let managed = std::env::var_os("RUBBER_RING_ADDON_ID").is_some();
        match &self.log_file {
            Some(path) if !managed => Logger::to_file(path),
            _ => Logger::stderr(),
        }
    }

    /// `--config`, else `RUBBER_RING_ADDON_CONFIG`, else what [`default_config_path`] finds.
    pub fn config_path(&self, addon_id: &str, fallback: Option<&Path>) -> Option<PathBuf> {
        self.config
            .clone()
            .or_else(|| default_config_path(addon_id, fallback, self.api_url.as_deref()))
    }

    /// The saved settings (secrets included) read from [`CliArgs::config_path`]; `{}` when unreadable.
    pub fn load_config(&self, addon_id: &str) -> Value {
        match self.config_path(addon_id, None) {
            Some(path) => read_config_file(&path),
            None => Value::Object(Default::default()),
        }
    }
}

/// Where this add-on's settings live, so a hand-started add-on uses the panel's settings: the environment
/// variable `RUBBER_RING_ADDON_CONFIG`, else the base's `addon_config_dir` from `/v1/health`, else `fallback`.
pub fn default_config_path(
    addon_id: &str,
    fallback: Option<&Path>,
    api_url: Option<&str>,
) -> Option<PathBuf> {
    if let Ok(env) = std::env::var("RUBBER_RING_ADDON_CONFIG") {
        if !env.trim().is_empty() {
            return Some(PathBuf::from(env.trim()));
        }
    }
    let client = Client::with_timeout(
        base_url_from_environment(api_url),
        Duration::from_millis(1500),
    );
    if let Ok(health) = client.health() {
        let folder = health
            .get("addon_config_dir")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !folder.is_empty() && !addon_id.is_empty() {
            return Some(Path::new(folder).join(format!("{addon_id}.json")));
        }
    }
    fallback.map(Path::to_path_buf)
}

/// Read a settings file: a JSON object, or `{}` when it is missing, unreadable or not an object.
pub fn read_config_file(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Default::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_arguments_the_base_passes() {
        let args = CliArgs::parse_from([
            "--api-url",
            "http://127.0.0.1:1",
            "--config=/tmp/a.json",
            "--log-file",
            "/tmp/a.log",
            "--test",
            "x",
        ]);
        assert_eq!(args.api_url.as_deref(), Some("http://127.0.0.1:1"));
        assert_eq!(args.config, Some(PathBuf::from("/tmp/a.json")));
        assert_eq!(args.log_file, Some(PathBuf::from("/tmp/a.log")));
        assert_eq!(args.rest, ["--test", "x"]);
    }

    #[test]
    fn dangling_flag_and_unknown_flags_are_kept() {
        let args = CliArgs::parse_from(["--ping", "--config"]);
        assert_eq!(args.rest, ["--ping", "--config"]);
        assert_eq!(args.config, None);
    }

    #[test]
    fn config_file_reader_tolerates_garbage() {
        let path = std::env::temp_dir().join(format!("rr-sdk-cfg-{}.json", std::process::id()));
        std::fs::write(&path, "{oops").unwrap();
        assert_eq!(read_config_file(&path), serde_json::json!({}));
        std::fs::write(&path, r#"{"a":1}"#).unwrap();
        assert_eq!(read_config_file(&path)["a"], 1);
        let _ = std::fs::remove_file(&path);
        assert_eq!(read_config_file(&path), serde_json::json!({}));
    }
}
