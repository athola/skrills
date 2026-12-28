//! Command-line surface for skrills.
//!
//! Holds the clap definitions, the per-subcommand handlers and the dispatcher
//! that routes between them. `skrills-server` keeps the MCP server, the HTTP
//! transport and the skill engine those handlers call into.

#![deny(unsafe_code)]

pub mod cli;
pub mod cold_window_cli;
mod commands;
pub mod config;
pub mod dispatcher;
pub mod doctor;
mod shutdown_signal;
pub mod tui;

pub use dispatcher::run;
