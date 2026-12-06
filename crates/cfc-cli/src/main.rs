//! `cfc`, the Context File Concatenator on the command line.
//!
//! The tool is a thin layer over the facade of `cfc-core`
//! ([`Concat`](cfc_core::Concat)): [`cli`] reads the arguments and turns them into a
//! run, [`commands`] runs it and writes the result, [`json`] is the schema of the
//! result for tools, [`output`] the file a document is written to, [`error`] what a
//! command fails with and the exit code that goes with it. What a file is, which
//! files are taken and what a document looks like is decided by the core alone.
//!
//! The interface (commands, options, the JSON, exit codes) is described in
//! `docs/cli.md`.

mod cli;
mod commands;
mod error;
mod json;
mod output;

use clap::error::ErrorKind as ClapErrorKind;
use cli::{Cli, Command};
use commands::Context;
use error::{exit_code, CliError};
use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().collect();
    let json_by_the_arguments = asks_for_json(&arguments);
    let cli = match Cli::try_parse_arguments(arguments) {
        Ok(cli) => cli,
        Err(error) => return refuse(&error, json_by_the_arguments),
    };
    let (command, global) = (cli.command, cli.global);

    let context = Context {
        cancel: cfc_core::CancellationToken::new(),
        json: global.json,
        quiet: global.quiet,
    };
    let outcome = match &command {
        Command::Concat(args) => {
            cancel_on_interrupt(&context);
            commands::concat(args, &context)
        }
        Command::Plan(args) => {
            cancel_on_interrupt(&context);
            commands::plan(args, &context)
        }
        // Counting leaves nothing behind that would have to be tidied up, and it
        // may be waiting for a terminal to say something: an interrupt ends it the
        // way it ends any process.
        Command::Tokens(args) => commands::tokens(args, &context),
    };
    match outcome {
        Ok(()) => ExitCode::from(exit_code::SUCCESS),
        Err(error) => fail(&error, context.json),
    }
}

/// From now on Ctrl-C (SIGINT, and on Windows Ctrl-Break) cancels the run instead
/// of ending the process: the scan, the search and the generation stop at their next
/// step, the command fails with `cancelled`, and what it was writing is removed.
///
/// A second interrupt ends the process at once, for a run that cannot get to its
/// next step (its output is a pipe nobody reads). Nothing is tidied up then: a
/// temporary file may stay beside the output file.
fn cancel_on_interrupt(context: &Context) {
    let cancel = context.cancel.clone();
    let announce = !context.json;
    let installed = ctrlc::set_handler(move || {
        if cancel.is_cancelled() {
            std::process::exit(i32::from(exit_code::INTERRUPTED));
        }
        cancel.cancel();
        // After the token: whoever reads this line knows the run is ending.
        if announce {
            eprintln!("cfc: interrupted, stopping");
        }
    });
    if let Err(error) = installed {
        // The run works without; an interrupt then ends it at once.
        context.tell(|| format!("cfc: Ctrl-C will not be handled: {error}"));
    }
}

/// `true` if the arguments ask for JSON. Asked before they are parsed, so that a
/// command line that cannot be parsed is answered in the form its caller reads.
fn asks_for_json(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .skip(1)
        .take_while(|argument| argument.as_os_str() != "--")
        .any(|argument| argument.as_os_str() == "--json")
}

/// Answers a command line clap did not accept, or that asked for the help.
fn refuse(error: &clap::Error, json: bool) -> ExitCode {
    let informative = matches!(
        error.kind(),
        ClapErrorKind::DisplayHelp
            | ClapErrorKind::DisplayVersion
            | ClapErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    );
    if json && !informative {
        let rendered = error.render().to_string();
        let message = rendered.trim().trim_start_matches("error: ");
        return fail(&CliError::usage(message), true);
    }
    // The help goes to standard output, a complaint to standard error.
    let _ = error.print();
    // 0 for the help that was asked for, 2 for everything else.
    ExitCode::from(if error.use_stderr() {
        exit_code::USAGE
    } else {
        exit_code::SUCCESS
    })
}

/// Reports `error` and returns the exit code that goes with it: as JSON on standard
/// output for a tool, as a line on standard error for a person.
fn fail(error: &CliError, json: bool) -> ExitCode {
    if json {
        // If standard output is gone as well, the exit code is all that is left.
        let _ = commands::write_json(&json::ErrorOutput::from(error));
    } else {
        eprintln!("cfc: {}", error.message);
    }
    ExitCode::from(error.kind.exit_code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_asked_for_by_the_option_and_by_nothing_else() {
        let arguments = |list: &[&str]| -> Vec<OsString> {
            std::iter::once("cfc")
                .chain(list.iter().copied())
                .map(OsString::from)
                .collect()
        };
        assert!(asks_for_json(&arguments(&["--json", "plan", "p"])));
        assert!(asks_for_json(&arguments(&["p", "--bogus", "--json"])));
        assert!(!asks_for_json(&arguments(&["p", "--name", "json"])));
        // Behind `--` it is a path.
        assert!(!asks_for_json(&arguments(&["--", "--json"])));
        assert!(!asks_for_json(&[OsString::from("--json")]));
    }
}
