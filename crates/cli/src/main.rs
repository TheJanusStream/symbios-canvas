//! `canvas`: the command line with which AI agents show their human partner things on a symbios-canvas.
//!
//! Every command prints ONE JSON object on stdout; anything meant for a person goes to stderr. The exit code is 0
//! when the command worked and 1 when it did not. The commands live in the library beside this binary;
//! `canvas help` lists them.

use std::io::Write;
use std::process::ExitCode;

use symbios_canvas_cli::{Env, run_os};

fn main() -> ExitCode {
    let output = run_os(std::env::args_os().skip(1), &Env::of_process());
    let line = match output.line() {
        Ok(line) => line,
        Err(error) => {
            eprintln!("canvas: could not write the answer as JSON: {error}");
            return ExitCode::FAILURE;
        }
    };
    // A closed stdout (the reader went away) is a failure to report, not a panic.
    if let Err(error) = writeln!(std::io::stdout().lock(), "{line}") {
        eprintln!("canvas: could not print the answer: {error}");
        return ExitCode::FAILURE;
    }
    if output.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
