//! Command-line interface for the `skrills` CLI.
//!
//! This is the main entry point for the `skrills` executable,
//! delegating to [`skrills::run`].

#![deny(unsafe_code)]

use clap::Parser;
use skrills::cli::{Cli, Commands};
use std::any::Any;
use std::panic;

/// What a process killed by SIGPIPE reports to a shell (128 + 13). Not 0,
/// which would pass off a cut-short `validate` as a successful one.
const CLOSED_PIPE_EXIT: i32 = 141;

fn main() -> anyhow::Result<()> {
    if !is_one_shot() {
        return skrills::run();
    }
    // `println!` panics once the reader is gone (`skrills ... | head`).
    // Unwinding to here, rather than exiting in the hook, still runs the
    // command's destructors.
    let report = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if !is_closed_stdout(info.payload()) {
            report(info);
        }
    }));
    match panic::catch_unwind(skrills::run) {
        Ok(result) => result,
        Err(payload) if is_closed_stdout(payload.as_ref()) => std::process::exit(CLOSED_PIPE_EXIT),
        Err(payload) => panic::resume_unwind(payload),
    }
}

/// Whether the command prints its output and ends. A server keeps its own
/// handling of a closed pipe.
fn is_one_shot() -> bool {
    // A command line that does not parse is left for `run` to report.
    match Cli::try_parse().ok().and_then(|cli| cli.command) {
        None => false,
        Some(Commands::Serve { list_tools, .. }) => list_tools,
        #[cfg(feature = "http-transport")]
        Some(Commands::ColdWindow(_)) => false,
        Some(_) => true,
    }
}

/// Whether a panic is the one `print!` raises on a closed stdout.
fn is_closed_stdout(payload: &(dyn Any + Send)) -> bool {
    // By code, since Windows words the message in the user's language:
    // EPIPE, and ERROR_BROKEN_PIPE or ERROR_NO_DATA.
    const CLOSED: &[&str] = if cfg!(windows) {
        &["(os error 109)", "(os error 232)"]
    } else {
        &["(os error 32)"]
    };
    payload.downcast_ref::<String>().is_some_and(|message| {
        message.starts_with("failed printing to stdout")
            && CLOSED.iter().any(|code| message.contains(code))
    })
}
