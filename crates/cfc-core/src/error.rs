//! The error type of the crate.

use std::path::{PathBuf, StripPrefixError};
use thiserror::Error;

/// What an operation of this crate fails with.
///
/// The variants carry text rather than the errors they stem from, so that an error
/// can be cloned and sent to wherever it is shown. More variants may follow: match
/// with a wildcard arm.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoreError {
    /// The file system refused to read `path`.
    #[error("I/O error for path {}: {message}", .path.display())]
    Io {
        /// What was to be read.
        path: PathBuf,
        /// What the operating system said.
        message: String,
    },

    /// The document could not be written to where it was to go (the writer handed to
    /// a streaming generation failed). What the writer had accepted up to then
    /// stands.
    #[error("The output could not be written: {message}")]
    Write {
        /// What kind of failure the writer reported, for a caller that treats some
        /// of them in a way of their own (a reader that closed its pipe:
        /// [`BrokenPipe`](std::io::ErrorKind::BrokenPipe)).
        kind: std::io::ErrorKind,
        /// What the writer said.
        message: String,
    },

    /// A thread the operation ran on did not do its work: it panicked, or it could
    /// not be started.
    #[error("A background thread failed: {message}")]
    WorkerFailed {
        /// Which thread, and why.
        message: String,
    },

    /// A path could not be shown relative to the directory it was expected in.
    #[error("Failed to strip prefix from path: {message}")]
    PathStrip {
        /// What the standard library said.
        message: String,
    },

    /// A path that was to be one of the project (a directory to scan, a file to
    /// embed) is not: it does not begin with the root, leaves the project on its way
    /// (`..`), lies behind a linked directory, or is anything but names below the
    /// root. The message says no more than that; what the path was meant to be is
    /// for the caller to say.
    #[error("Outside the project: {}", .path.display())]
    OutsideProject {
        /// The path that was refused.
        path: PathBuf,
    },

    /// A directory that was to be scanned by a run that keeps to its project lies
    /// in what a version control system keeps for itself (`.git`, `.hg`, `.svn`,
    /// `.jj`), or is such a directory: by its names, or by where it leads
    /// ([`lies_in_vcs_metadata`](crate::lies_in_vcs_metadata)). Such a run reads
    /// nothing in there, so there is no project to scan. The answer is the same
    /// whether the directory exists or not.
    #[error("Inside version control metadata: {}", .path.display())]
    VcsMetadata {
        /// The path that was refused.
        path: PathBuf,
    },

    /// A path that was to be a file of a project is neither a file nor a
    /// directory: a FIFO, a socket, a device (for a run that keeps to its project,
    /// which opens no such thing).
    #[error("Not a file: {}", .path.display())]
    NotAFile {
        /// The path that was refused.
        path: PathBuf,
    },

    /// A pattern (of the gitignore syntax) is not a valid glob. Only where patterns
    /// are checked ([`IgnoreRules::try_new`](crate::IgnoreRules::try_new), the
    /// facade); elsewhere such a pattern is no rule and matches nothing.
    #[error("Invalid pattern `{pattern}`: {message}")]
    InvalidPattern {
        /// The pattern as it was written.
        pattern: String,
        /// What is wrong with it.
        message: String,
    },

    /// What has changed in a project could not be told: git, which is asked
    /// (`Concat::changed`, with the feature `git`), could not be started, the
    /// project lies in no repository (for a run that keeps to its project: in none
    /// that begins where the run may read), or git failed. The message says which.
    #[error("{message}")]
    Git {
        /// The project that was asked about.
        path: PathBuf,
        /// What went wrong, with what git said about it.
        message: String,
    },

    /// The revision the changes of a project were to be told from is none they can
    /// be told from: it names no commit of the repository, or one whose history
    /// has nothing in common with that of the working tree, or it is nothing that
    /// could name a commit (it is empty, or would be read as an option).
    #[error(
        "Not a revision the changes can be told from: `{revision}` (it names no commit of \
         the repository, or one without a common history)"
    )]
    InvalidRevision {
        /// The revision as it was written.
        revision: String,
    },

    /// The operation was cancelled (see [`CancellationToken`](crate::CancellationToken)).
    #[error("Operation was cancelled by the user")]
    Cancelled,

    /// The output document would be larger than the caller allows (`limit` bytes).
    /// The message names the limit in the unit that suits it (`512 bytes`,
    /// `1.5 KiB`, `200 MiB`); what to do about it is for the caller to say.
    #[error("The output would be larger than the limit of {}", ByteSize(*.limit))]
    OutputTooLarge {
        /// The most the document was allowed to weigh, in bytes.
        limit: u64,
    },

    /// The document cannot be fitted into its budget of tokens
    /// (`Concat::token_budget`): what it holds before its first file (the header,
    /// the tree, the list of the changes and their diff) and what closes it take
    /// more tokens than the budget allows. What to do about it is for the caller
    /// to say.
    #[error(
        "The token budget of {budget} tokens is too small: the document takes {needed} \
         tokens before its first file"
    )]
    TokenBudgetTooSmall {
        /// The most tokens the document was allowed to hold.
        budget: u64,
        /// The tokens of the document without any file.
        needed: u64,
    },
}

/// A number of bytes as a person reads it: in bytes below 1 KiB, else in KiB, MiB or
/// GiB (powers of 1024), with one decimal unless it is a whole number of the unit.
struct ByteSize(u64);

impl std::fmt::Display for ByteSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const UNITS: [(u64, &str); 3] = [(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")];
        let bytes = self.0;
        let Some((unit, name)) = UNITS.into_iter().find(|(unit, _)| bytes >= *unit) else {
            return write!(f, "{bytes} bytes");
        };
        if bytes.is_multiple_of(unit) {
            write!(f, "{} {name}", bytes / unit)
        } else {
            // Rounded down: the limit is never shown as more than it is.
            let tenths = (u128::from(bytes) * 10 / u128::from(unit)) as u64;
            write!(f, "{}.{} {name}", tenths / 10, tenths % 10)
        }
    }
}

impl CoreError {
    /// A failure to read `path`.
    pub(crate) fn io(path: impl Into<PathBuf>, error: &std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            message: error.to_string(),
        }
    }

    /// A thread that did not do its work.
    pub(crate) fn worker_failed(message: impl Into<String>) -> Self {
        Self::WorkerFailed {
            message: message.into(),
        }
    }
}

// A manual From implementation because the source error is not Clone
impl From<StripPrefixError> for CoreError {
    fn from(e: StripPrefixError) -> Self {
        CoreError::PathStrip {
            message: e.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The application shows these texts to the user as they are; the ones it words
    /// itself (`OutsideProject`, `OutputTooLarge`) are neutral here.
    #[test]
    fn the_messages_are_those_the_application_shows() {
        let io = CoreError::io("/p/a.txt", &std::io::Error::other("denied"));
        assert_eq!(io.to_string(), "I/O error for path /p/a.txt: denied");
        assert_eq!(
            CoreError::worker_failed("it panicked").to_string(),
            "A background thread failed: it panicked"
        );
        assert_eq!(
            CoreError::OutsideProject {
                path: "/p/../etc".into()
            }
            .to_string(),
            "Outside the project: /p/../etc"
        );
        assert_eq!(
            CoreError::Cancelled.to_string(),
            "Operation was cancelled by the user"
        );
    }

    #[test]
    fn a_limit_is_named_in_the_unit_that_suits_it() {
        let message = |limit| CoreError::OutputTooLarge { limit }.to_string();
        let limit_in = |limit| {
            let message = message(limit);
            message
                .strip_prefix("The output would be larger than the limit of ")
                .unwrap_or_else(|| panic!("{message}"))
                .to_string()
        };
        assert_eq!(limit_in(0), "0 bytes");
        assert_eq!(limit_in(10), "10 bytes");
        assert_eq!(limit_in(1023), "1023 bytes");
        assert_eq!(limit_in(1024), "1 KiB");
        assert_eq!(limit_in(1536), "1.5 KiB");
        assert_eq!(limit_in(1024 * 1024 - 1), "1023.9 KiB");
        assert_eq!(limit_in(200 * 1024 * 1024), "200 MiB");
        assert_eq!(limit_in(200 * 1024 * 1024 + 1), "200.0 MiB");
        assert_eq!(limit_in(3 << 30), "3 GiB");
        assert_eq!(limit_in(u64::MAX), "17179869183.9 GiB");
    }
}
