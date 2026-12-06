//! Standard error: what a command says beside its result.
//!
//! Three audiences, one at a time. A person reads lines that begin with `cfc:`
//! (a summary, a warning, a failure). A tool that asked for `--progress` reads one
//! JSON object per line ([`Event`]) and nothing else. A tool that asked for
//! `--json` alone reads nothing here: its result on standard output says it all.
//!
//! Nothing written here can fail a command: if standard error is gone, what was to
//! be said is not said.

use cfc_core::Progress;
use cfc_interface::error::{ErrorKind, Failure};
use cfc_interface::json::{Event, Warning};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether it has been said that the run is ending (see
/// [`Diagnostics::cancelling`]). Read and written with standard error locked.
static CANCELLING_SAID: AtomicBool = AtomicBool::new(false);

/// What standard error carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audience {
    /// Lines for a person.
    Person {
        /// Without the summary and the notes (`--quiet`).
        quiet: bool,
    },
    /// One JSON object per line (`--progress`).
    Events,
    /// Nothing (`--json` without `--progress`).
    Nobody,
}

/// Standard error, for the audience the command line chose. Cheap to copy: it holds
/// no stream, and every line is written in one piece.
#[derive(Debug, Clone, Copy)]
pub struct Diagnostics {
    audience: Audience,
}

impl Diagnostics {
    /// What `--json`, `--quiet` and `--progress` make of standard error.
    pub fn new(json: bool, quiet: bool, progress: bool) -> Self {
        let audience = match (progress, json) {
            (true, _) => Audience::Events,
            (false, true) => Audience::Nobody,
            (false, false) => Audience::Person { quiet },
        };
        Self { audience }
    }

    /// What a person wants to know about a run that went well: its summary, and
    /// notes on the way. Left out with `--quiet`.
    pub fn tell(&self, line: impl FnOnce() -> String) {
        if self.audience == (Audience::Person { quiet: false }) {
            write_line(format_args!("cfc: {}", line()));
        }
    }

    /// Something the run did that its caller may not expect. (With `--json` the
    /// result names it as well.)
    pub fn warn(&self, warning: &Warning) {
        match self.audience {
            Audience::Person { quiet: false } => {
                write_line(format_args!("cfc: {}", warning.message));
            }
            Audience::Events => write_event(&Event::Warning(warning)),
            Audience::Person { quiet: true } | Audience::Nobody => {}
        }
    }

    /// The progress of a run of the facade, for whoever follows it.
    pub fn progress(&self, progress: Progress<'_>) {
        if self.audience != Audience::Events {
            return;
        }
        match progress {
            Progress::Scanning(scan) => write_event(&Event::Scan {
                entries: scan.files_scanned,
                path: &scan.current_scanning_path,
            }),
            Progress::Appended {
                file,
                appended,
                selected,
            } => write_event(&Event::File {
                index: appended,
                total: selected,
                display_path: file.display_path,
                bytes: file.bytes_written,
                skipped: file.skipped.map(|reason| reason.name()),
            }),
            // An entry without a block is an entry of the run all the same: the
            // count gets to its end.
            Progress::PassedOver {
                display_path,
                reason,
                bytes_written,
                appended,
                selected,
                ..
            } => write_event(&Event::File {
                index: appended,
                total: selected,
                display_path,
                bytes: bytes_written,
                skipped: Some(reason.name()),
            }),
            // Progress of a kind this tool does not know yet.
            _ => {}
        }
    }

    /// The run was told to end and is ending. Said once, by whoever gets to it
    /// first: the thread the signal arrives on, or the command when it fails for it
    /// (the signal's thread may be waiting for standard error, which the command
    /// holds while a slow reader takes its lines). So it is said before the failure,
    /// which stays the last thing a run says.
    pub fn cancelling(&self) {
        let mut stderr = io::stderr().lock();
        if CANCELLING_SAID.swap(true, Ordering::SeqCst) {
            return;
        }
        let line = match self.audience {
            Audience::Person { .. } => "cfc: interrupted, stopping\n".to_string(),
            Audience::Events => event_line(&Event::Cancelling),
            Audience::Nobody => return,
        };
        let _ = stderr.write_all(line.as_bytes());
    }

    /// The command has failed. A reader of standard output that went away is not
    /// told that it went away.
    pub fn failed(&self, error: &Failure) {
        if error.kind == ErrorKind::ClosedPipe {
            return;
        }
        if error.kind == ErrorKind::Cancelled {
            self.cancelling();
        }
        match self.audience {
            Audience::Person { .. } => write_line(format_args!("cfc: {}", error.message)),
            Audience::Events => write_event(&Event::Error(error.into())),
            Audience::Nobody => {}
        }
    }
}

/// Writes one line to standard error, in one piece, so that lines written from
/// different threads do not run into each other.
fn write_line(line: std::fmt::Arguments<'_>) {
    let mut text = line.to_string();
    text.push('\n');
    let _ = io::stderr().lock().write_all(text.as_bytes());
}

fn write_event(event: &Event<'_>) {
    let _ = io::stderr().lock().write_all(event_line(event).as_bytes());
}

/// `event` as the line it is written as. (An event is made of text and numbers:
/// there is nothing in it that could not be written.)
fn event_line(event: &Event<'_>) -> String {
    let mut line = serde_json::to_string(event).unwrap_or_default();
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_options_choose_who_standard_error_is_for() {
        let audience = |json, quiet, progress| Diagnostics::new(json, quiet, progress).audience;
        assert_eq!(
            audience(false, false, false),
            Audience::Person { quiet: false }
        );
        assert_eq!(
            audience(false, true, false),
            Audience::Person { quiet: true }
        );
        assert_eq!(audience(true, false, false), Audience::Nobody);
        assert_eq!(audience(true, true, false), Audience::Nobody);
        // Progress is asked for by a tool, with the result as JSON or without.
        assert_eq!(audience(false, false, true), Audience::Events);
        assert_eq!(audience(true, false, true), Audience::Events);
    }
}
