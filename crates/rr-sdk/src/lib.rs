//! `rr-sdk`: the Rubber Ring add-on SDK (blocking, std threads, `ureq`; no async runtime).
//!
//! * [`connect_addon`] puts an add-on's controls in the web panel and keeps the link (see `API.md`).
//! * [`Client`] talks to the base's API: events, toast, position, chat, visualizer, health.
//! * [`CliArgs`] / [`Logger`] cover the arguments the base passes to folder add-ons and the log file.
//! * [`testing::MockBase`] is an in-process stand-in for the base to test add-ons end to end.

mod http;

pub mod cli;
pub mod client;
pub mod connection;
pub mod localtime;
pub mod logger;
pub mod manifest;
pub mod runtime;
pub mod testing;

pub use cli::{default_config_path, read_config_file, CliArgs};
pub use client::{
    base_url_from_environment, Client, ClientError, Event, Position, Toast, DEFAULT_API_URL,
};
pub use connection::{
    connect_addon, ActionHandler, Approval, ConfigHandler, ConnectOptions, Connection, Environment,
    Mode, ShutdownHandler, StopReason, Timings, SUPPORTED_API_VERSION,
};
pub use http::Reply;
pub use logger::Logger;
pub use manifest::{manifest_problems, validate_manifest};

pub use localtime::LocalTime;
pub use runtime::{
    hold_window_on_error, set_status, setting_bool, setting_f64, setting_str, sleep_unless_stopped,
    wait_for_settings,
};
