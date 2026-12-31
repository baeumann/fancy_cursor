//! The one error type of the crate: a plain, user-facing message.
//!
//! The HTTP layer turns it into `{"error": msg}` with status 400, so the text is part of the API.

use std::fmt;

/// A validation or I/O failure with a message that may be shown to the API caller or panel user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

/// `Result` with [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Creates an error from any message.
    pub fn new(message: impl Into<String>) -> Self {
        Error(message.into())
    }

    /// The message text.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(value: String) -> Self {
        Error(value)
    }
}

impl From<&str> for Error {
    fn from(value: &str) -> Self {
        Error(value.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Error(value.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Error(value.to_string())
    }
}

impl From<Error> for String {
    fn from(value: Error) -> Self {
        value.0
    }
}

/// Shorthand: `err!("text {}", x)` returns `Err(Error)`.
#[macro_export]
macro_rules! err {
    ($($arg:tt)*) => {
        Err($crate::Error::new(format!($($arg)*)))
    };
}
