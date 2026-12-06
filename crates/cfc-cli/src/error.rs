//! What a command fails with: a kind (which decides the exit code and is what a
//! tool reads), a message for a person, and the details of the kind.

use cfc_core::CoreError;
use std::io;
use std::path::{Path, PathBuf};

/// The exit codes of `cfc`. They are part of its interface (docs/cli.md).
pub mod exit_code {
    /// The command did what it was asked to do.
    pub const SUCCESS: u8 = 0;
    /// The command failed while it ran: a file could not be read or written.
    pub const FAILURE: u8 = 1;
    /// The command line is not one of `cfc`, or names what cannot be: a pattern
    /// that is no glob, a file that is not one of the project.
    pub const USAGE: u8 = 2;
    /// The document would be larger than `--max-output` allows.
    pub const OUTPUT_TOO_LARGE: u8 = 3;
    /// The run was interrupted (Ctrl-C): 128 + SIGINT, as a shell reports it.
    pub const INTERRUPTED: u8 = 130;
}

/// What went wrong, as a tool tells it apart. The names are part of the JSON
/// schema: one may be added, none is renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The command line is invalid.
    Usage,
    /// A pattern is not a valid glob.
    InvalidPattern,
    /// A file named with `--file` is not one of the project.
    OutsideProject,
    /// A path named with `--file` is a directory.
    NotAFile,
    /// The document would exceed `--max-output`.
    OutputTooLarge,
    /// The run was interrupted.
    Cancelled,
    /// Something could not be read.
    Io,
    /// The output could not be written.
    Write,
    /// The text whose tokens were to be counted is not UTF-8.
    InvalidUtf8,
    /// Anything else: a failure inside the tool.
    Internal,
}

impl ErrorKind {
    /// Every kind.
    #[cfg(test)]
    pub const ALL: [ErrorKind; 10] = [
        ErrorKind::Usage,
        ErrorKind::InvalidPattern,
        ErrorKind::OutsideProject,
        ErrorKind::NotAFile,
        ErrorKind::OutputTooLarge,
        ErrorKind::Cancelled,
        ErrorKind::Io,
        ErrorKind::Write,
        ErrorKind::InvalidUtf8,
        ErrorKind::Internal,
    ];

    /// The name of the kind in the JSON (`error.kind`).
    pub fn name(self) -> &'static str {
        match self {
            ErrorKind::Usage => "usage",
            ErrorKind::InvalidPattern => "invalid_pattern",
            ErrorKind::OutsideProject => "outside_project",
            ErrorKind::NotAFile => "not_a_file",
            ErrorKind::OutputTooLarge => "output_too_large",
            ErrorKind::Cancelled => "cancelled",
            ErrorKind::Io => "io",
            ErrorKind::Write => "write",
            ErrorKind::InvalidUtf8 => "invalid_utf8",
            ErrorKind::Internal => "internal",
        }
    }

    /// The exit code of a command that fails this way.
    pub fn exit_code(self) -> u8 {
        match self {
            ErrorKind::Usage
            | ErrorKind::InvalidPattern
            | ErrorKind::OutsideProject
            | ErrorKind::NotAFile => exit_code::USAGE,
            ErrorKind::OutputTooLarge => exit_code::OUTPUT_TOO_LARGE,
            ErrorKind::Cancelled => exit_code::INTERRUPTED,
            ErrorKind::Io | ErrorKind::Write | ErrorKind::InvalidUtf8 | ErrorKind::Internal => {
                exit_code::FAILURE
            }
        }
    }
}

/// The failure of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub kind: ErrorKind,
    /// What a person reads.
    pub message: String,
    /// The path the failure is about, if it is about one.
    pub path: Option<PathBuf>,
    /// The pattern, for [`ErrorKind::InvalidPattern`].
    pub pattern: Option<String>,
    /// The limit in bytes, for [`ErrorKind::OutputTooLarge`].
    pub limit: Option<u64>,
}

impl CliError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            path: None,
            pattern: None,
            limit: None,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Usage, message)
    }

    pub fn cancelled() -> Self {
        CoreError::Cancelled.into()
    }

    /// `path` could not be read.
    pub fn reading(path: &Path, error: &io::Error) -> Self {
        Self::new(
            ErrorKind::Io,
            format!("Cannot read {}: {error}", path.display()),
        )
        .about(path)
    }

    /// `path` could not be written.
    pub fn writing(path: &Path, error: &io::Error) -> Self {
        Self::new(
            ErrorKind::Write,
            format!("Cannot write {}: {error}", path.display()),
        )
        .about(path)
    }

    /// Standard output did not take what it was handed.
    pub fn writing_stdout(error: &io::Error) -> Self {
        Self::new(
            ErrorKind::Write,
            format!("Cannot write to standard output: {error}"),
        )
    }

    /// Names the path the failure is about.
    pub fn about(mut self, path: &Path) -> Self {
        self.path = Some(path.to_path_buf());
        self
    }
}

/// An error of the core: its kind for the tool, its text for the person. The text
/// is the one of the core; nothing is worded twice.
impl From<CoreError> for CliError {
    fn from(error: CoreError) -> Self {
        let message = error.to_string();
        let (kind, path, pattern, limit) = match error {
            CoreError::Io { path, .. } => (ErrorKind::Io, Some(path), None, None),
            CoreError::Write { .. } => (ErrorKind::Write, None, None, None),
            CoreError::OutsideProject { path } => {
                (ErrorKind::OutsideProject, Some(path), None, None)
            }
            CoreError::NotAFile { path } => (ErrorKind::NotAFile, Some(path), None, None),
            CoreError::InvalidPattern { pattern, .. } => {
                (ErrorKind::InvalidPattern, None, Some(pattern), None)
            }
            CoreError::Cancelled => (ErrorKind::Cancelled, None, None, None),
            CoreError::OutputTooLarge { limit } => {
                (ErrorKind::OutputTooLarge, None, None, Some(limit))
            }
            // A thread that failed, a path that could not be shown, and whatever the
            // core learns to fail with later.
            _ => (ErrorKind::Internal, None, None, None),
        };
        Self {
            kind,
            message,
            path,
            pattern,
            limit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_kinds_have_names_of_their_own_and_documented_exit_codes() {
        let names: HashSet<&str> = ErrorKind::ALL.iter().map(|kind| kind.name()).collect();
        assert_eq!(names.len(), ErrorKind::ALL.len());
        for kind in ErrorKind::ALL {
            assert!([1, 2, 3, 130].contains(&kind.exit_code()), "{kind:?}");
        }
        assert_eq!(ErrorKind::Usage.exit_code(), 2);
        assert_eq!(ErrorKind::InvalidPattern.exit_code(), 2);
        assert_eq!(ErrorKind::OutputTooLarge.exit_code(), 3);
        assert_eq!(ErrorKind::Cancelled.exit_code(), 130);
        assert_eq!(ErrorKind::Io.exit_code(), 1);
    }

    #[test]
    fn an_error_of_the_core_keeps_its_text_and_its_details() {
        let outside: CliError = CoreError::OutsideProject {
            path: "/p/../etc".into(),
        }
        .into();
        assert_eq!(outside.kind, ErrorKind::OutsideProject);
        assert_eq!(outside.message, "Outside the project: /p/../etc");
        assert_eq!(outside.path, Some(PathBuf::from("/p/../etc")));

        let too_large: CliError = CoreError::OutputTooLarge { limit: 1536 }.into();
        assert_eq!(too_large.kind, ErrorKind::OutputTooLarge);
        assert_eq!(too_large.limit, Some(1536));
        assert!(too_large.message.contains("1.5 KiB"));

        let pattern: CliError = CoreError::InvalidPattern {
            pattern: "a[".into(),
            message: "unclosed".into(),
        }
        .into();
        assert_eq!(pattern.kind, ErrorKind::InvalidPattern);
        assert_eq!(pattern.pattern.as_deref(), Some("a["));

        assert_eq!(CliError::cancelled().kind, ErrorKind::Cancelled);
        let failed: CliError = CoreError::WorkerFailed {
            message: "it panicked".into(),
        }
        .into();
        assert_eq!(failed.kind, ErrorKind::Internal);
    }
}
