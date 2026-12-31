//! The EventSub WebSocket: subscribe, receive notifications, follow reconnects, reconnect after drops.

use std::io;
use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message, WebSocket};

use crate::api::{Error, Session, Subscription};

/// One notification.
pub struct Event<'a> {
    /// Subscription type, e.g. `channel.follow`.
    pub kind: &'a str,
    /// The `payload.event` object.
    pub data: &'a Value,
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// How often a blocked read looks at `should_stop`.
const POLL: Duration = Duration::from_millis(500);
const VALIDATE_EVERY: Duration = Duration::from_secs(3600);

struct Connection {
    socket: Socket,
    session_id: String,
    /// Silence longer than this means the connection is dead.
    silence_limit: Duration,
}

/// `Ok(None)` when nothing arrived within [`POLL`].
fn read(socket: &mut Socket) -> Result<Option<Value>, Error> {
    match socket.read() {
        Ok(Message::Text(text)) => Ok(serde_json::from_str(text.as_str()).ok()),
        Ok(Message::Close(frame)) => {
            let why = frame.map_or_else(String::new, |f| {
                format!(" ({} {})", u16::from(f.code), f.reason)
            });
            Err(Error::transient(format!(
                "Twitch closed the connection{why}"
            )))
        }
        Ok(_) => Ok(None), // ping and pong are answered by the library on the next read
        Err(tungstenite::Error::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(Error::transient(format!("Twitch connection: {e}"))),
    }
}

fn open(url: &str, should_stop: &dyn Fn() -> bool) -> Result<Connection, Error> {
    let (mut socket, _) = connect(url)
        .map_err(|e| Error::transient(format!("Cannot connect to Twitch EventSub: {e}")))?;
    let stream = match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => stream,
        MaybeTlsStream::Rustls(stream) => &stream.sock,
        _ => return Err(Error::transient("Unsupported TLS stream.")),
    };
    stream
        .set_read_timeout(Some(POLL))
        .map_err(|e| Error::transient(format!("Socket setup: {e}")))?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(15) && !should_stop() {
        let Some(message) = read(&mut socket)? else {
            continue;
        };
        if message["metadata"]["message_type"] == "session_welcome" {
            let session = &message["payload"]["session"];
            let keepalive = session["keepalive_timeout_seconds"].as_u64().unwrap_or(10);
            return Ok(Connection {
                session_id: session["id"].as_str().unwrap_or("").to_string(),
                silence_limit: Duration::from_secs(keepalive + 5),
                socket,
            });
        }
    }
    Err(Error::transient("Twitch did not send a welcome message."))
}

/// Why [`serve`] returned.
enum Outcome {
    Stopped,
    Moved(Box<Connection>),
}

fn serve(
    connection: &mut Connection,
    session: &mut Session,
    validated: &mut Instant,
    on_event: &mut dyn FnMut(Event<'_>),
    should_stop: &dyn Fn() -> bool,
) -> Result<Outcome, Error> {
    let mut heard = Instant::now();
    loop {
        if should_stop() {
            let _ = connection.socket.close(None);
            return Ok(Outcome::Stopped);
        }
        if validated.elapsed() >= VALIDATE_EVERY {
            *validated = Instant::now();
            session.check()?;
        }
        let Some(message) = read(&mut connection.socket)? else {
            if heard.elapsed() > connection.silence_limit {
                return Err(Error::transient("Twitch stopped sending keepalives"));
            }
            continue;
        };
        heard = Instant::now();
        let payload = &message["payload"];
        match message["metadata"]["message_type"].as_str().unwrap_or("") {
            "notification" => on_event(Event {
                kind: payload["subscription"]["type"].as_str().unwrap_or(""),
                data: &payload["event"],
            }),
            "session_reconnect" => {
                // Subscriptions move to the new connection; the old one stays open until then.
                let url = payload["session"]["reconnect_url"].as_str().unwrap_or("");
                return Ok(Outcome::Moved(Box::new(open(url, should_stop)?)));
            }
            "revocation" => {
                return Err(Error::transient(format!(
                    "Twitch revoked the {} subscription ({})",
                    payload["subscription"]["type"].as_str().unwrap_or("?"),
                    payload["subscription"]["status"].as_str().unwrap_or("?"),
                )))
            }
            _ => {}
        }
    }
}

fn pause(time: Duration, should_stop: &dyn Fn() -> bool) {
    let started = Instant::now();
    while started.elapsed() < time && !should_stop() {
        thread::sleep(Duration::from_millis(100));
    }
}

/// Runs until `should_stop`.  Fails only when the first connection or its subscriptions fail; later drops are
/// retried with a growing delay.  `on_ready` is called once, after the first subscriptions.
pub fn listen(
    session: &mut Session,
    subscriptions: &[Subscription],
    on_ready: &mut dyn FnMut(),
    on_event: &mut dyn FnMut(Event<'_>),
    should_stop: &dyn Fn() -> bool,
    log: &rr_sdk::Logger,
) -> Result<(), Error> {
    let mut ready = false;
    let mut delay = Duration::from_secs(1);
    let mut validated = Instant::now();
    while !should_stop() {
        let start = |session: &mut Session| -> Result<Connection, Error> {
            let connection = open(&session.endpoints.eventsub, should_stop)?;
            // Some events need an affiliate or partner channel; the others still work without them.
            let mut failed = None;
            let mut accepted = 0;
            for subscription in subscriptions {
                match session.subscribe(&connection.session_id, subscription) {
                    Ok(()) => accepted += 1,
                    Err(error) => {
                        log.warn(format!("{error}"));
                        failed = Some(error);
                    }
                }
            }
            match failed {
                Some(error) if accepted == 0 => Err(error),
                _ => Ok(connection),
            }
        };
        let mut connection = match start(session) {
            Ok(connection) => connection,
            Err(error) if !ready => return Err(error),
            Err(error) => {
                log.warn(format!("{error}; trying again in {} s.", delay.as_secs()));
                pause(delay, should_stop);
                delay = (delay * 2).min(Duration::from_secs(60));
                continue;
            }
        };
        if !ready {
            ready = true;
            on_ready();
        }
        delay = Duration::from_secs(1);
        loop {
            match serve(
                &mut connection,
                session,
                &mut validated,
                on_event,
                should_stop,
            ) {
                Ok(Outcome::Stopped) => return Ok(()),
                Ok(Outcome::Moved(next)) => connection = *next,
                Err(error) => {
                    log.warn(format!("{error}; reconnecting."));
                    pause(delay, should_stop);
                    break;
                }
            }
        }
    }
    Ok(())
}
