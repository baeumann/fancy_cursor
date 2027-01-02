//! Credentials and tokens in the user's application-data folder (never next to the program).

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[cfg(windows)]
use base64::{engine::general_purpose::STANDARD, Engine as _};

use crate::secrets::read_secret;

/// The folder of the Python add-ons: `%APPDATA%\RubberRingFollower` and its macOS / Linux equivalents.
pub fn app_data_dir() -> PathBuf {
    let home = || std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    if let Some(custom) = std::env::var_os("RUBBER_RING_DATA_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(custom)
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map_or_else(|| PathBuf::from("."), PathBuf::from)
            .join("RubberRingFollower")
    } else if cfg!(target_os = "macos") {
        home().join("Library/Application Support/RubberRingFollower")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map_or_else(|| home().join(".config"), PathBuf::from)
            .join("rubber-ring-follower")
    }
}

/// Writes a file only this user can read, replacing it in one step.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    let _ = fs::remove_file(&temporary);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&temporary)?.write_all(bytes)?;
    fs::rename(&temporary, path)
}

fn read_object(path: &Path) -> Option<Value> {
    serde_json::from_str::<Value>(&fs::read_to_string(path).ok()?)
        .ok()
        .filter(Value::is_object)
}

fn field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// The Twitch application and channel.
#[derive(Clone, Default, PartialEq)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
    pub channel: String,
}

impl Credentials {
    pub fn path() -> PathBuf {
        app_data_dir().join("twitch_config.json")
    }

    /// What is saved on disk (empty fields when there is nothing).
    pub fn load(path: &Path) -> Credentials {
        let Some(data) = read_object(path) else {
            return Credentials::default();
        };
        #[allow(unused_mut)]
        let mut credentials = Credentials {
            client_id: field(&data, "client_id"),
            client_secret: field(&data, "client_secret"),
            channel: field(&data, "channel"),
        };
        #[cfg(windows)]
        {
            let protected = field(&data, "client_secret_protected");
            if let Some(encoded) = protected.strip_prefix("dpapi:") {
                let secret = STANDARD
                    .decode(encoded)
                    .ok()
                    .and_then(|bytes| crate::secrets::unprotect(&bytes).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok());
                match secret {
                    Some(secret) => credentials.client_secret = secret,
                    None => eprintln!(
                        "Warning: could not decrypt {}; asking again.",
                        path.display()
                    ),
                }
            } else if !credentials.client_secret.is_empty() {
                // An old plain-text file: encrypt it now.
                let _ = credentials.save(path);
            }
        }
        credentials
    }

    /// Saves them; the secret is encrypted on Windows.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut data = json!({"client_id": self.client_id, "channel": self.channel});
        if !self.client_secret.is_empty() {
            #[cfg(windows)]
            {
                let encrypted = crate::secrets::protect(self.client_secret.as_bytes())?;
                data["client_secret_protected"] =
                    json!(format!("dpapi:{}", STANDARD.encode(encrypted)));
            }
            #[cfg(not(windows))]
            {
                data["client_secret"] = json!(self.client_secret);
            }
        }
        write_private(path, serde_json::to_string_pretty(&data)?.as_bytes())
    }

    /// Values entered in the panel (`panel`, empty fields ignored) win over the environment and the saved file.
    /// Whatever is still missing is asked for when run in a terminal.  New values are saved for both add-ons.
    pub fn resolve(path: &Path, panel: &Credentials) -> Result<Credentials, String> {
        let saved = Credentials::load(path);
        let env = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let pick = |entered: &str, key: &str, saved: &str| {
            Some(entered.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| env(key))
                .unwrap_or_else(|| saved.to_string())
        };
        let mut found = Credentials {
            client_id: pick(&panel.client_id, "TWITCH_CLIENT_ID", &saved.client_id),
            client_secret: pick(
                &panel.client_secret,
                "TWITCH_CLIENT_SECRET",
                &saved.client_secret,
            ),
            channel: pick(&panel.channel, "TWITCH_CHANNEL", &saved.channel),
        };
        found.channel = found.channel.trim_start_matches('@').to_string();
        if !found.client_id.is_empty()
            && !found.client_secret.is_empty()
            && !found.channel.is_empty()
        {
            if found != saved {
                if let Err(error) = found.save(path) {
                    eprintln!("Warning: cannot save the Twitch settings: {error}");
                }
            }
            return Ok(found);
        }
        if !io::stdin().is_terminal() {
            return Err("Twitch is not set up yet. Enter the Client ID, Client Secret and channel in this add-on's \
                        settings in the Rubber Ring panel, then press Save. (Create the application at \
                        https://dev.twitch.tv/console/apps with the redirect URL http://localhost:17563.)"
                .into());
        }
        println!("\nTwitch setup (your credentials are saved on this computer only).");
        println!("Create an application at https://dev.twitch.tv/console/apps");
        println!("Set its OAuth redirect URL to: http://localhost:17563\n");
        let ask = |prompt: &str| -> Result<String, String> {
            print!("{prompt}");
            io::stdout().flush().map_err(|e| e.to_string())?;
            let mut line = String::new();
            io::stdin()
                .lock()
                .read_line(&mut line)
                .map_err(|e| e.to_string())?;
            Ok(line.trim().to_string())
        };
        if found.client_id.is_empty() {
            found.client_id = ask("Twitch Client ID: ")?;
        }
        if found.client_secret.is_empty() {
            found.client_secret =
                read_secret("Twitch Client Secret (input hidden): ").map_err(|e| e.to_string())?;
        }
        if found.channel.is_empty() {
            found.channel = ask("Twitch channel login: ")?
                .trim_start_matches('@')
                .to_string();
        }
        if found.client_id.is_empty() || found.client_secret.is_empty() || found.channel.is_empty()
        {
            return Err("Client ID, Client Secret and channel login are required.".into());
        }
        found
            .save(path)
            .map_err(|e| format!("Cannot save the Twitch settings: {e}"))?;
        println!("Twitch settings saved to: {}", path.display());
        Ok(found)
    }
}

/// An OAuth token pair.
#[derive(Clone, PartialEq)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

/// Where one add-on keeps its tokens (alerts and chat ask for different permissions).
pub struct TokenFile(pub PathBuf);

impl TokenFile {
    pub fn load(&self) -> Option<Tokens> {
        #[allow(unused_mut)]
        let mut data = read_object(&self.0)?;
        #[cfg(windows)]
        let protected = field(&data, "storage") == "dpapi-v1";
        #[cfg(windows)]
        if protected {
            let bytes = STANDARD.decode(field(&data, "data")).ok()?;
            data = serde_json::from_slice(&crate::secrets::unprotect(&bytes).ok()?).ok()?;
        }
        let tokens = Tokens {
            access: field(&data, "token"),
            refresh: field(&data, "refresh"),
        };
        if tokens.access.is_empty() || tokens.refresh.is_empty() {
            return None;
        }
        #[cfg(windows)]
        if !protected {
            let _ = self.save(&tokens);
        }
        Some(tokens)
    }

    pub fn save(&self, tokens: &Tokens) -> io::Result<()> {
        let data = json!({"token": tokens.access, "refresh": tokens.refresh}).to_string();
        #[cfg(windows)]
        let data = {
            let encrypted = crate::secrets::protect(data.as_bytes())?;
            json!({"storage": "dpapi-v1", "data": STANDARD.encode(encrypted)}).to_string()
        };
        write_private(&self.0, data.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_and_tokens_round_trip() {
        let dir = std::env::temp_dir().join(format!("rr-twitch-store-{}", std::process::id()));
        let path = dir.join("twitch_config.json");
        let credentials = Credentials {
            client_id: "id".into(),
            client_secret: "secret".into(),
            channel: "someone".into(),
        };
        credentials.save(&path).unwrap();
        assert!(Credentials::load(&path) == credentials);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let file = TokenFile(dir.join("token.json"));
        assert!(file.load().is_none());
        let tokens = Tokens {
            access: "a".into(),
            refresh: "r".into(),
        };
        file.save(&tokens).unwrap();
        assert!(file.load() == Some(tokens));
        fs::remove_dir_all(dir).unwrap();
    }
}
