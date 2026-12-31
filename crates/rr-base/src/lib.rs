//! Server half of `RubberRingFollower`: the HTTP API and the add-on host.
//!
//! This is a library so that tests (and nothing else) can start the real router on an ephemeral port without any
//! overlay window.  The overlay (`app`, `platform`) lives in the binary only.

pub mod addons;
pub mod config;
pub mod server;
pub mod urlq;
