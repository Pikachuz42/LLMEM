//! basalt-manager — start, monitor and upgrade the Basalt local LLM engine (Windows / Linux).
//!
//! The crate exposes a library (`basalt_manager`) used by the `bman` binary and the tests.

pub mod config;
pub mod gui;
pub mod models;
pub mod net;
pub mod releases;
pub mod server;
pub mod sys;
pub mod ui;
pub mod upgrade;

pub use cli::run_cli;

pub mod cli;

/// Crate version (from Cargo.toml).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
