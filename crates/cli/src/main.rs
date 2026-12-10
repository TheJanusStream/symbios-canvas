//! `canvas`: the command line with which AI agents show their human partner things on a symbios-canvas.
//!
//! Every command prints ONE JSON object on stdout, an [`Answer`]; anything meant for a person goes to stderr. The
//! exit code is 0 when the command worked and 1 when it did not. The commands arrive with the milestones of
//! docs/plan.md; this build knows `help`.

use std::io::Write;
use std::process::ExitCode;

use serde_json::json;
use symbios_canvas_protocol::{Answer, Failure, PROTOCOL_VERSION};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let answer = run(&args);
    let line = match serde_json::to_string(&answer) {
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
    if answer.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs one command line, given without the program's name, and gives its answer.
fn run(args: &[String]) -> Answer {
    match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => help(),
        Some(other) => Answer::Failed(Failure {
            code: "unknown_command".into(),
            message: format!("this canvas has no command `{other}`"),
            hint: "run `canvas help` for the commands it has".into(),
        }),
    }
}

/// The commands this build knows, with what each does.
fn help() -> Answer {
    Answer::Done(json!({
        "program": "canvas",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": PROTOCOL_VERSION,
        "commands": [
            {
                "name": "help",
                "usage": "canvas help",
                "does": "print the commands this canvas has, as JSON"
            }
        ]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &[&str]) -> Vec<String> {
        line.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn help_and_no_command_both_list_the_commands() {
        for line in [args(&[]), args(&["help"]), args(&["--help"]), args(&["-h"])] {
            let Answer::Done(result) = run(&line) else {
                panic!("{line:?} did not answer with the help");
            };
            assert_eq!(result["program"], "canvas");
            assert_eq!(result["protocol"], PROTOCOL_VERSION);
            assert!(
                result["commands"]
                    .as_array()
                    .is_some_and(|commands| commands
                        .iter()
                        .any(|command| command["name"] == "help")),
                "{result}"
            );
        }
    }

    #[test]
    fn an_unknown_command_fails_with_a_code_and_a_hint() {
        let Answer::Failed(failure) = run(&args(&["draw", "now"])) else {
            panic!("an unknown command was answered as done");
        };
        assert_eq!(failure.code, "unknown_command");
        assert!(failure.message.contains("`draw`"), "{}", failure.message);
        assert!(failure.hint.contains("canvas help"), "{}", failure.hint);
    }
}
