//! `cfc`, the Context File Concatenator on the command line.
//!
//! The tool is a thin layer over the facade of `cfc-core`
//! ([`Concat`](cfc_core::Concat)): [`cli`] reads the arguments and turns them into a
//! run, [`commands`] runs it and writes the result, [`diagnostics`] is standard
//! error, [`files_from`] the list of `--files-from`, [`output`] the file a document
//! is written to. The schema of the result for tools and what a command fails with
//! are the library of this crate (`cfc_interface::json`, `cfc_interface::error`), for other
//! front ends to share. What a file is, which files are taken and what a document
//! looks like is decided by the core alone.
//!
//! The interface (commands, options, the JSON, exit codes) is described in
//! `docs/cli.md`.

mod cli;
mod commands;
mod diagnostics;
mod exit;
mod files_from;
mod output;
mod version;

use cfc_interface::error::Failure;
use cfc_interface::json;
use clap::error::ErrorKind as ClapErrorKind;
use cli::{Cli, Command};
use commands::Context;
use diagnostics::Diagnostics;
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
        diagnostics: Diagnostics::new(global.json, global.quiet, global.progress),
    };
    let outcome = match &command {
        Command::Concat(args) => {
            cancel_on_signal(&context);
            commands::concat(args, &context)
        }
        Command::Plan(args) => {
            cancel_on_signal(&context);
            commands::plan(args, &context)
        }
        // Counting leaves nothing behind that would have to be tidied up, and it
        // may be waiting for a terminal to say something: a signal ends it the way
        // it ends any process.
        Command::Tokens(args) => commands::tokens(args, &context),
        Command::Version => commands::version(&context),
    };
    match outcome {
        Ok(()) => ExitCode::from(exit::SUCCESS),
        Err(error) => fail(&error, context.json, context.diagnostics),
    }
}

/// From now on the signals that ask a process to end cancel the run instead of
/// ending the process: Ctrl-C (SIGINT), SIGTERM (what `kill` and a tool that stops
/// its child send) and SIGHUP (the terminal went away); on Windows Ctrl-C and
/// Ctrl-Break. The scan, the search and the generation stop at their next step, the
/// command fails with `cancelled`, and what it was writing is removed.
///
/// A second signal ends the process at once, for a run that cannot get to its next
/// step (its output is a pipe nobody reads). Nothing is tidied up then: a temporary
/// file may stay beside the output file.
fn cancel_on_signal(context: &Context) {
    let cancel = context.cancel.clone();
    let diagnostics = context.diagnostics;
    let installed = ctrlc::set_handler(move || {
        if cancel.is_cancelled() {
            std::process::exit(i32::from(exit::INTERRUPTED));
        }
        cancel.cancel();
        // After the token: whoever reads this knows the run is ending.
        diagnostics.cancelling();
    });
    if let Err(error) = installed {
        // The run works without; a signal then ends it at once.
        context
            .diagnostics
            .tell(|| format!("signals will not be handled: {error}"));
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
        // What is wrong, without the usage and the tips that follow it: those are
        // for a person at a terminal, who gets them without `--json`.
        let failure = Failure::usage(first_line_of_complaint(&error.render().to_string()));
        return fail(&failure, true, Diagnostics::new(true, false, false));
    }
    // The help goes to standard output, a complaint to standard error.
    let _ = error.print();
    // 0 for the help that was asked for, 2 for everything else.
    ExitCode::from(if error.use_stderr() {
        exit::USAGE
    } else {
        exit::SUCCESS
    })
}

/// The sentence a rendered error of clap begins with.
fn first_line_of_complaint(rendered: &str) -> &str {
    let line = rendered.trim().lines().next().unwrap_or_default();
    line.strip_prefix("error: ").unwrap_or(line)
}

/// Reports `error` and returns the exit code that goes with it: as JSON on standard
/// output for a tool, on standard error for whoever reads that.
fn fail(error: &Failure, json: bool, diagnostics: Diagnostics) -> ExitCode {
    if json {
        // If standard output is gone as well, the exit code is all that is left.
        let _ = commands::write_json(&json::ErrorOutput::from(error));
    }
    diagnostics.failed(error);
    ExitCode::from(exit::of(error.kind))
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

    #[test]
    fn a_complaint_is_its_first_line() {
        let rendered = "error: unexpected argument '--bogus' found\n\n  tip: to pass \
                        '--bogus' as a value, use '-- --bogus'\n\nUsage: cfc concat <ROOT>\n";
        assert_eq!(
            first_line_of_complaint(rendered),
            "unexpected argument '--bogus' found"
        );
        assert_eq!(first_line_of_complaint("plain\nmore"), "plain");
        assert_eq!(first_line_of_complaint(""), "");
    }
}
