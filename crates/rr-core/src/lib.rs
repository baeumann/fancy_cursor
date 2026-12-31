//! `rr-core`: the shared, pure-logic foundation of Rubber Ring (no OS code, no async).
//!
//! See `API.md` next to `Cargo.toml` for the module map.

#![warn(missing_docs)]

pub mod chat;
pub mod color;
pub mod command;
pub mod consts;
pub mod error;
pub mod events;
pub mod guard;
pub mod manifest;
pub mod overlay;
pub mod profiles;
pub mod pyval;
pub mod service;
pub mod shared;
pub mod sound;
pub mod toast;
pub mod util;
pub mod visual;

pub use command::Command;
pub use error::{Error, Result};
pub use shared::{QueuedAlert, Receivers, RendererRuntime, Shared};
