//! OAuth (authorization-code flow with a loopback redirect) and the few Helix calls the add-ons need.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::store::{Credentials, TokenFile, Tokens};

const REDIRECT_PORT: u16 = 17563;

/// Where Twitch lives (tests point these at a local server).
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub id: String,
    pub helix: String,
    pub eventsub: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints {
            id: "https://id.twitch.tv/oauth2".into(),
            helix: "https://api.twitch.tv/helix".into(),
            eventsub: "wss://eventsub.wss.twitch.tv/ws".into(),
        }
    }
}

/// A failed Twitch call.  Never contains tokens or the client secret.
#[derive(Debug)]
pub struct Error {
    pub message: String,
    /// Network trouble or a server error: worth retrying as is (no new sign-in needed).
    pub transient: bool,
}

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Error {
        Error {
            message: message.into(),
            transient: false,
        }
    }

    pub(crate) fn transient(message: impl Into<String>) -> Error {
        Error {
            message: message.into(),
            transient: true,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// Maps a transport error (always transient).
fn fail<E: fmt::Display>(what: &str) -> impl Fn(E) -> Error + '_ {
    move |error| Error::transient(format!("{what}: {error}"))
}

/// One EventSub subscription.
pub struct Subscription {
    pub kind: &'static str,
    pub version: &'static str,
    pub condition: Value,
}

/// A Twitch account.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub login: String,
}

/// A signed-in application user.
pub struct Session {
    credentials: Credentials,
    pub(crate) endpoints: Endpoints,
    file: TokenFile,
    tokens: Tokens,
    scopes: Vec<String>,
    agent: ureq::Agent,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Percent-encodes everything outside the unreserved set.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |j: usize| bytes.get(j).and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
            (b'+', ..) => out.push(b' '),
            (other, ..) => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn random_state() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(fail("No random numbers"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn open_browser(url: &str) {
    let (program, arguments): (&str, &[&str]) = if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else {
        ("xdg-open", &[])
    };
    let _ = std::process::Command::new(program)
        .args(arguments)
        .arg(url)
        .spawn();
}

/// Reads one redirect request and returns the code when it carries the right state.
fn handle_redirect(stream: TcpStream, state: &str) -> Option<Result<String, Error>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut line = String::new();
    BufReader::new((&stream).take(8192))
        .read_line(&mut line)
        .ok()?;
    let target = line.split_whitespace().nth(1)?;
    let query = target.split_once('?').map_or("", |(_, q)| q);
    let value = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, v)| decode(v))
    };
    let result = if value("state").as_deref() != Some(state) {
        None // favicon requests and anything that is not our redirect
    } else if let Some(code) = value("code") {
        Some(Ok(code))
    } else {
        let why = value("error_description").unwrap_or_else(|| "sign-in was refused".into());
        Some(Err(Error::new(format!("Twitch: {why}"))))
    };
    let (status, text) = match &result {
        Some(Ok(_)) => (
            "200 OK",
            "Signed in. You can close this tab and return to Rubber Ring.",
        ),
        Some(Err(_)) => ("200 OK", "Twitch sign-in was not completed."),
        None => ("404 Not Found", "Not found."),
    };
    let _ = write!(
        &stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    result
}

fn wait_for_code(state: &str, should_stop: &dyn Fn() -> bool) -> Result<String, Error> {
    // "localhost" can be either loopback address.
    let listeners: Vec<TcpListener> = ["127.0.0.1", "::1"]
        .iter()
        .filter_map(|host| TcpListener::bind((*host, REDIRECT_PORT)).ok())
        .filter(|l| l.set_nonblocking(true).is_ok())
        .collect();
    if listeners.is_empty() {
        return Err(Error::new(format!(
            "Port {REDIRECT_PORT} is in use (is the other Twitch add-on signing in right now?)."
        )));
    }
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline && !should_stop() {
        for listener in &listeners {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = handle_redirect(stream, state) {
                        return result;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(Error::new(format!("Sign-in server: {e}"))),
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(Error::new("Sign-in was not completed in time."))
}

fn body(mut response: ureq::http::Response<ureq::Body>, what: &str) -> Result<(u16, Value), Error> {
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(fail(what))?;
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

fn message(value: &Value) -> &str {
    value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("no details")
}

impl Session {
    /// Uses the saved token if it is still good (refreshing it when needed), otherwise opens the browser to sign in.
    pub fn sign_in(
        credentials: Credentials,
        endpoints: Endpoints,
        file: TokenFile,
        scopes: &[&str],
        should_stop: &dyn Fn() -> bool,
        log: &rr_sdk::Logger,
    ) -> Result<Session, Error> {
        let mut session = Session {
            tokens: Tokens {
                access: String::new(),
                refresh: String::new(),
            },
            credentials,
            endpoints,
            file,
            scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
            agent: agent(),
        };
        if let Some(saved) = session.file.load() {
            session.tokens = saved;
            match session.check() {
                Ok(()) => return Ok(session),
                // Being offline must not open a browser window.
                Err(error) if error.transient => return Err(error),
                Err(error) => log.info(format!("The saved Twitch sign-in needs renewing: {error}")),
            }
        }
        let state = random_state()?;
        let redirect = format!("http://localhost:{REDIRECT_PORT}");
        let url = format!(
            "{}/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&state={state}&force_verify=true",
            session.endpoints.id,
            encode(&session.credentials.client_id),
            encode(&redirect),
            encode(&session.scopes.join(" ")),
        );
        log.info(format!(
            "Sign in to Twitch in your browser. If it does not open, visit:\n{url}"
        ));
        open_browser(&url);
        let code = wait_for_code(&state, should_stop)?;
        session.request_token(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
        ])?;
        Ok(session)
    }

    fn request_token(&mut self, grant: &[(&str, &str)]) -> Result<(), Error> {
        let mut form = vec![
            ("client_id", self.credentials.client_id.as_str()),
            ("client_secret", self.credentials.client_secret.as_str()),
        ];
        form.extend_from_slice(grant);
        let response = self
            .agent
            .post(format!("{}/token", self.endpoints.id))
            .send_form(form)
            .map_err(fail("Cannot reach Twitch"))?;
        let (status, value) = body(response, "Twitch token")?;
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let tokens = Tokens {
            access: text("access_token"),
            refresh: text("refresh_token"),
        };
        if status >= 500 || status == 429 {
            return Err(Error::transient(format!("Twitch is busy ({status})")));
        }
        if status != 200 || tokens.access.is_empty() || tokens.refresh.is_empty() {
            return Err(Error::new(format!(
                "Twitch refused the sign-in ({status}: {})",
                message(&value)
            )));
        }
        self.file
            .save(&tokens)
            .map_err(fail("Cannot save the Twitch token"))?;
        self.tokens = tokens;
        Ok(())
    }

    /// Exchanges the refresh token for a new pair.
    pub fn refresh(&mut self) -> Result<(), Error> {
        let refresh = self.tokens.refresh.clone();
        self.request_token(&[("grant_type", "refresh_token"), ("refresh_token", &refresh)])
    }

    /// Twitch asks applications to validate tokens at start and hourly.
    pub fn check(&mut self) -> Result<(), Error> {
        let validate = |session: &Session| {
            let response = session
                .agent
                .get(format!("{}/validate", session.endpoints.id))
                .header("Authorization", format!("OAuth {}", session.tokens.access))
                .call()
                .map_err(fail("Cannot reach Twitch"))?;
            body(response, "Twitch validation")
        };
        let (mut status, mut value) = validate(self)?;
        if status == 401 {
            self.refresh()?;
            (status, value) = validate(self)?;
        }
        if status >= 500 || status == 429 {
            return Err(Error::transient(format!("Twitch is busy ({status})")));
        }
        if status != 200 {
            return Err(Error::new(format!("token check failed ({status})")));
        }
        let granted: Vec<&str> = value["scopes"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        match self.scopes.iter().find(|s| !granted.contains(&s.as_str())) {
            Some(missing) => Err(Error::new(format!("the permission {missing} is missing"))),
            None => Ok(()),
        }
    }

    /// A Helix call, renewing an expired token once.
    fn helix(&mut self, path: &str, post: Option<&Value>) -> Result<(u16, Value), Error> {
        for attempt in 0..2 {
            let url = format!("{}{path}", self.endpoints.helix);
            let authorization = format!("Bearer {}", self.tokens.access);
            let response = match post {
                Some(payload) => self
                    .agent
                    .post(url)
                    .header("Authorization", authorization)
                    .header("Client-Id", &self.credentials.client_id)
                    .header("Content-Type", "application/json")
                    .send(payload.to_string()),
                None => self
                    .agent
                    .get(url)
                    .header("Authorization", authorization)
                    .header("Client-Id", &self.credentials.client_id)
                    .call(),
            }
            .map_err(fail("Cannot reach Twitch"))?;
            let result = body(response, "Twitch API")?;
            if result.0 != 401 || attempt == 1 {
                return Ok(result);
            }
            self.refresh()?;
        }
        Err(Error::new("Twitch kept refusing the token."))
    }

    /// The account with this login, or the signed-in account for `None`.
    pub fn user(&mut self, login: Option<&str>) -> Result<Option<User>, Error> {
        let path = match login {
            Some(login) => format!("/users?login={}", encode(&login.to_lowercase())),
            None => "/users".into(),
        };
        let (status, value) = self.helix(&path, None)?;
        if status != 200 {
            return Err(Error::new(format!(
                "Twitch user lookup failed ({status}: {})",
                message(&value)
            )));
        }
        Ok(value["data"].get(0).map(|user| User {
            id: user["id"].as_str().unwrap_or("").to_string(),
            login: user["login"].as_str().unwrap_or("").to_string(),
        }))
    }

    pub(crate) fn subscribe(
        &mut self,
        session_id: &str,
        subscription: &Subscription,
    ) -> Result<(), Error> {
        let payload = json!({
            "type": subscription.kind,
            "version": subscription.version,
            "condition": subscription.condition,
            "transport": {"method": "websocket", "session_id": session_id},
        });
        let (status, value) = self.helix("/eventsub/subscriptions", Some(&payload))?;
        if status == 202 || status == 409 {
            return Ok(());
        }
        Err(Error::new(format!(
            "Twitch refused the {} subscription ({status}: {})",
            subscription.kind,
            message(&value)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encoding() {
        assert_eq!(encode("a b:c/d"), "a%20b%3Ac%2Fd");
        assert_eq!(decode("a%20b+c%zz"), "a b c%zz");
    }

    #[test]
    fn redirect_needs_the_right_state() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let send = |line: &str| {
            let mut client = TcpStream::connect(address).unwrap();
            write!(client, "GET {line} HTTP/1.1\r\n\r\n").unwrap();
            handle_redirect(listener.accept().unwrap().0, "s3cret")
        };
        assert!(send("/favicon.ico").is_none());
        assert!(send("/?code=abc&state=wrong").is_none());
        assert_eq!(send("/?code=abc&state=s3cret").unwrap().unwrap(), "abc");
        assert!(send("/?error=access_denied&state=s3cret").unwrap().is_err());
    }
}
