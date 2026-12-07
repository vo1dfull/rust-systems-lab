//! The `sizehound` command: argument parsing, reports and the terminal UI.
//!
//! This is a library only so that tests and the screenshot example can drive
//! the UI without a terminal. The engine is in `sizehound-core`.

mod args;
mod commands;
mod output;
pub mod tui;

use args::Args;
use clap::Parser;
use std::io::{self, Write};
use std::process::ExitCode;

/// Runs the program and returns its exit code.
pub fn run() -> ExitCode {
    match commands::run(Args::parse()) {
        Ok(code) => code,
        // `sizehound top | head` closes the pipe early. That is not an error.
        Err(e) if is_broken_pipe(e.as_ref()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr(), "sizehound: {e}");
            ExitCode::from(2)
        }
    }
}

fn is_broken_pipe(e: &(dyn std::error::Error + 'static)) -> bool {
    let io = e.downcast_ref::<io::Error>().map(io::Error::kind);
    let json = e.downcast_ref::<serde_json::Error>().and_then(serde_json::Error::io_error_kind);
    io.or(json) == Some(io::ErrorKind::BrokenPipe)
}
