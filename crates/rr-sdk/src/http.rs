//! Blocking JSON-over-HTTP transport shared by the connection and the client.
//!
//! HTTP status codes are data here (the add-on protocol branches on them), only transport failures are errors.

use std::time::Duration;

use serde_json::Value;

pub(crate) const TOKEN_HEADER: &str = "X-Rubber-Ring-Addon-Token";

/// One answer from the base: the status code and the JSON body (`Null` when it was empty or not JSON).
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The `error` text of a failed reply, or a generic text.
    pub fn error_text(&self) -> String {
        self.body
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("HTTP {}", self.status))
    }
}

#[derive(Clone)]
pub(crate) struct Http {
    agent: ureq::Agent,
}

impl Http {
    pub(crate) fn new() -> Http {
        // Loopback only: never go through a system proxy (ureq reads *_PROXY by default).
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(5)))
            .user_agent("rr-sdk")
            .build();
        Http {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// `Err` only when no HTTP answer arrived (refused, timed out, broken connection).
    pub(crate) fn call(
        &self,
        method: &str,
        url: &str,
        token: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Reply, String> {
        let result = match method {
            "GET" | "DELETE" => {
                let builder = if method == "GET" {
                    self.agent.get(url)
                } else {
                    self.agent.delete(url)
                };
                let mut builder = builder.config().timeout_global(Some(timeout)).build();
                if !token.is_empty() {
                    builder = builder.header(TOKEN_HEADER, token);
                }
                builder.call()
            }
            _ => {
                let mut builder = self
                    .agent
                    .post(url)
                    .config()
                    .timeout_global(Some(timeout))
                    .build()
                    .header("Content-Type", "application/json");
                if !token.is_empty() {
                    builder = builder.header(TOKEN_HEADER, token);
                }
                let text = body.map(Value::to_string).unwrap_or_else(|| "{}".into());
                builder.send(text)
            }
        };
        let mut response = result.map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|error| error.to_string())?;
        let body = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(Reply { status, body })
    }
}

/// Percent-encode a query value (unreserved characters stay).
pub(crate) fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
