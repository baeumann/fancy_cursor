//! A small OBS WebSocket v5 client: identify (with authentication), requests and events.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tungstenite::{Message, WebSocket};

/// General, Scenes, Inputs and Outputs: the low-volume events this add-on shows.
pub const EVENTS: u32 = 1 | 4 | 8 | 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub enum Error {
    /// The password is missing or wrong: retrying quickly is pointless.
    Password(String),
    /// OBS is closed, restarting or unreachable.
    Connection(String),
    /// OBS refused a request.
    Request(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Password(m) | Error::Connection(m) | Error::Request(m) => f.write_str(m),
        }
    }
}

/// The answer to the server's challenge.
pub fn authentication(password: &str, salt: &str, challenge: &str) -> String {
    let secret = STANDARD.encode(Sha256::digest(format!("{password}{salt}")));
    STANDARD.encode(Sha256::digest(format!("{secret}{challenge}")))
}

pub struct Client {
    socket: WebSocket<TcpStream>,
    next_id: u64,
    /// Events that arrived while waiting for a reply.
    pending: Vec<(String, Value)>,
}

fn lost(error: impl std::fmt::Display) -> Error {
    Error::Connection(format!("connection to OBS lost: {error}"))
}

fn open_stream(host: &str, port: u16) -> Result<TcpStream, Error> {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::Connection(format!("unknown OBS host '{host}': {e}")))?;
    let mut last = format!("no address for '{host}'");
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = error.to_string(),
        }
    }
    Err(Error::Connection(format!(
        "OBS is not reachable at {host}:{port} ({last}). Is OBS running with its WebSocket server enabled?"
    )))
}

impl Client {
    pub fn connect(
        host: &str,
        port: u16,
        password: &str,
        subscriptions: u32,
    ) -> Result<Client, Error> {
        let stream = open_stream(host, port)?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT)).map_err(lost)?;
        stream
            .set_write_timeout(Some(REPLY_TIMEOUT))
            .map_err(lost)?;
        let url = format!(
            "ws://{}:{port}/",
            if host.contains(':') {
                "localhost"
            } else {
                host.trim()
            }
        );
        let (socket, _) = tungstenite::client(url.as_str(), stream).map_err(|e| {
            Error::Connection(format!(
                "the server on {host}:{port} is not an OBS WebSocket: {e}"
            ))
        })?;
        let mut client = Client {
            socket,
            next_id: 0,
            pending: Vec::new(),
        };
        let hello = client.expect(0)?;
        let mut identify = json!({"rpcVersion": 1, "eventSubscriptions": subscriptions});
        if let Some(auth) = hello.get("authentication") {
            if password.is_empty() {
                return Err(Error::Password(
                    "OBS asks for a password, but none is saved. Copy it from OBS → Tools → WebSocket Server Settings."
                        .into(),
                ));
            }
            identify["authentication"] = json!(authentication(
                password,
                auth["salt"].as_str().unwrap_or(""),
                auth["challenge"].as_str().unwrap_or("")
            ));
        }
        client.send(1, identify)?;
        client.expect(2)?;
        client
            .socket
            .get_mut()
            .set_read_timeout(Some(POLL))
            .map_err(lost)?;
        Ok(client)
    }

    fn send(&mut self, op: u64, data: Value) -> Result<(), Error> {
        self.socket
            .send(Message::text(json!({"op": op, "d": data}).to_string()))
            .map_err(lost)
    }

    /// One message `(op, data)`, or `None` if nothing arrived within the read timeout.
    fn read(&mut self) -> Result<Option<(u64, Value)>, Error> {
        match self.socket.read() {
            Ok(Message::Text(text)) => {
                let mut value: Value = serde_json::from_str(text.as_str()).map_err(lost)?;
                let op = value["op"]
                    .as_u64()
                    .ok_or_else(|| lost("unexpected message"))?;
                Ok(Some((op, value["d"].take())))
            }
            Ok(Message::Close(frame)) => {
                if frame.as_ref().is_some_and(|f| u16::from(f.code) == 4009) {
                    return Err(Error::Password(
                        "OBS rejected the password. Check OBS → Tools → WebSocket Server Settings."
                            .into(),
                    ));
                }
                Err(lost("OBS closed the connection"))
            }
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                Ok(None)
            }
            Err(error) => Err(lost(error)),
        }
    }

    /// Waits for the handshake message with this opcode.
    fn expect(&mut self, wanted: u64) -> Result<Value, Error> {
        let started = Instant::now();
        while started.elapsed() < REPLY_TIMEOUT {
            if let Some((op, data)) = self.read()? {
                if op == wanted {
                    return Ok(data);
                }
            }
        }
        Err(lost("OBS did not answer"))
    }

    fn keep_event(&mut self, data: &mut Value) {
        if let Some(kind) = data["eventType"].as_str().map(str::to_string) {
            self.pending.push((kind, data["eventData"].take()));
        }
    }

    /// Sends a request and returns its `responseData`.
    pub fn request(&mut self, kind: &str, data: Value) -> Result<Value, Error> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        self.send(
            6,
            json!({"requestType": kind, "requestId": id, "requestData": data}),
        )?;
        let started = Instant::now();
        while started.elapsed() < REPLY_TIMEOUT {
            match self.read()? {
                Some((7, mut reply)) if reply["requestId"] == id.as_str() => {
                    let status = &reply["requestStatus"];
                    if status["result"].as_bool() == Some(true) {
                        return Ok(reply["responseData"].take());
                    }
                    return Err(Error::Request(format!(
                        "OBS refused {kind}: {} (code {})",
                        status["comment"].as_str().unwrap_or("no reason given"),
                        status["code"]
                    )));
                }
                Some((5, mut event)) => self.keep_event(&mut event),
                _ => {}
            }
        }
        Err(lost(format!("no answer to {kind}")))
    }

    /// The events that arrived; waits at most one poll interval.
    pub fn events(&mut self) -> Result<Vec<(String, Value)>, Error> {
        if let Some((5, mut event)) = self.read()? {
            self.keep_event(&mut event);
        }
        Ok(std::mem::take(&mut self.pending))
    }

    pub fn close(mut self) {
        let _ = self.socket.close(None);
        let _ = self.socket.flush();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn authentication_matches_a_reference_value() {
        let answer = super::authentication(
            "supersecretpassword",
            "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
            "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=",
        );
        assert_eq!(answer, "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4=");
    }
}
