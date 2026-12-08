//! What a front end fails with: a kind (which is what a program reads and acts
//! on), a message for a person, and the details of the kind.

use cfc_core::CoreError;
use std::io;
use std::path::{Path, PathBuf};

/// What went wrong, as a tool tells it apart. The names are part of the JSON
/// schema: one may be added, none is renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// What the front end was asked is nothing it can do: a command line that is
    /// none, arguments of a call that cannot be read.
    Usage,
    /// A pattern is not a valid glob.
    InvalidPattern,
    /// A path that was named is not one of the project, or not one the front end
    /// may read.
    OutsideProject,
    /// A path that was named as a file is a directory, or no file at all.
    NotAFile,
    /// The directory that was named as a project lies in what a version control
    /// system keeps for itself (`.git`), for a front end that does not read that.
    VcsMetadata,
    /// The revision the changed files were to be told from names no commit.
    InvalidRevision,
    /// What has changed could not be told: git is missing, the project lies in no
    /// repository (or in none the front end may read), or git failed.
    Git,
    /// The document, or the answer as a whole, would exceed the limit it was given.
    OutputTooLarge,
    /// The document does not fit its budget of tokens even without a file: its
    /// header, its tree and what it says about changes take more.
    TokenBudgetTooSmall,
    /// The run was interrupted.
    Cancelled,
    /// Something could not be read.
    Io,
    /// The output could not be written.
    Write,
    /// The reader of standard output has closed it. No failure to report: the
    /// command ends quietly.
    ClosedPipe,
    /// The text whose tokens were to be counted is not UTF-8.
    InvalidUtf8,
    /// Anything else: a failure inside the tool.
    Internal,
}

impl ErrorKind {
    /// Every kind.
    pub const ALL: [ErrorKind; 15] = [
        ErrorKind::Usage,
        ErrorKind::InvalidPattern,
        ErrorKind::OutsideProject,
        ErrorKind::NotAFile,
        ErrorKind::VcsMetadata,
        ErrorKind::InvalidRevision,
        ErrorKind::Git,
        ErrorKind::OutputTooLarge,
        ErrorKind::TokenBudgetTooSmall,
        ErrorKind::Cancelled,
        ErrorKind::Io,
        ErrorKind::Write,
        ErrorKind::ClosedPipe,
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
            ErrorKind::VcsMetadata => "vcs_metadata",
            ErrorKind::InvalidRevision => "invalid_revision",
            ErrorKind::Git => "git",
            ErrorKind::OutputTooLarge => "output_too_large",
            ErrorKind::TokenBudgetTooSmall => "token_budget_too_small",
            ErrorKind::Cancelled => "cancelled",
            ErrorKind::Io => "io",
            ErrorKind::Write => "write",
            ErrorKind::ClosedPipe => "closed_pipe",
            ErrorKind::InvalidUtf8 => "invalid_utf8",
            ErrorKind::Internal => "internal",
        }
    }
}

/// A failure of a front end.
///
/// It is what every function of a front end returns in its `Err`, so it is kept
/// small: what only one kind has to say lies behind a pointer, and
/// a test holds the size (a `PathBuf` is larger on Windows than elsewhere).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// What went wrong, for a program.
    pub kind: ErrorKind,
    /// What a person reads.
    pub message: String,
    /// The path the failure is about, if it is about one.
    pub path: Option<PathBuf>,
    /// What the kind has to say beyond that, if it is one of those that do. Read
    /// with [`Failure::pattern`], [`Failure::limit`] and [`Failure::tokens`].
    detail: Option<Box<Detail>>,
}

/// What a failure of one kind says beyond its message and its path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Detail {
    /// The pattern, for [`ErrorKind::InvalidPattern`].
    Pattern(String),
    /// The limit in bytes, for [`ErrorKind::OutputTooLarge`].
    Limit(u64),
    /// The budget and what the document takes without a file, in tokens, for
    /// [`ErrorKind::TokenBudgetTooSmall`].
    Tokens(TokenShortfall),
}

/// A budget of tokens that a document does not fit even without a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenShortfall {
    /// The most tokens the document may hold.
    pub budget: u64,
    /// The tokens the document takes before its first file.
    pub needed: u64,
}

impl Failure {
    /// A failure of `kind` with a message for a person.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            path: None,
            detail: None,
        }
    }

    /// What was asked is nothing the front end can do.
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Usage, message)
    }

    /// The run was cancelled.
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

    /// `path` could not be written; `reason` is what the system said.
    pub fn writing(path: &Path, reason: impl std::fmt::Display) -> Self {
        Self::new(
            ErrorKind::Write,
            format!("Cannot write {}: {reason}", path.display()),
        )
        .about(path)
    }

    /// Standard output did not take what it was handed. If its reader has closed
    /// it (`kind` is [`BrokenPipe`](io::ErrorKind::BrokenPipe)) that is
    /// [`ErrorKind::ClosedPipe`], which is no failure to report.
    pub fn writing_stdout(kind: io::ErrorKind, reason: impl std::fmt::Display) -> Self {
        match kind {
            io::ErrorKind::BrokenPipe => Self::new(
                ErrorKind::ClosedPipe,
                "Standard output was closed before the output was complete",
            ),
            _ => Self::new(
                ErrorKind::Write,
                format!("Cannot write to standard output: {reason}"),
            ),
        }
    }

    /// Names the path the failure is about.
    pub fn about(mut self, path: &Path) -> Self {
        self.path = Some(path.to_path_buf());
        self
    }

    /// The pattern, for [`ErrorKind::InvalidPattern`].
    pub fn pattern(&self) -> Option<&str> {
        match self.detail.as_deref() {
            Some(Detail::Pattern(pattern)) => Some(pattern),
            _ => None,
        }
    }

    /// The limit in bytes, for [`ErrorKind::OutputTooLarge`].
    pub fn limit(&self) -> Option<u64> {
        match self.detail.as_deref() {
            Some(Detail::Limit(limit)) => Some(*limit),
            _ => None,
        }
    }

    /// The budget and what the document takes without a file, in tokens, for
    /// [`ErrorKind::TokenBudgetTooSmall`].
    pub fn tokens(&self) -> Option<TokenShortfall> {
        match self.detail.as_deref() {
            Some(Detail::Tokens(tokens)) => Some(*tokens),
            _ => None,
        }
    }
}

/// An error of the core: its kind for the tool, its text for the person. The text
/// is the one of the core; nothing is worded twice.
impl From<CoreError> for Failure {
    fn from(error: CoreError) -> Self {
        let message = error.to_string();
        let (kind, path, detail) = match error {
            CoreError::Io { path, .. } => (ErrorKind::Io, Some(path), None),
            CoreError::Write { .. } => (ErrorKind::Write, None, None),
            CoreError::OutsideProject { path } => (ErrorKind::OutsideProject, Some(path), None),
            CoreError::NotAFile { path } => (ErrorKind::NotAFile, Some(path), None),
            CoreError::VcsMetadata { path } => (ErrorKind::VcsMetadata, Some(path), None),
            CoreError::InvalidPattern { pattern, .. } => (
                ErrorKind::InvalidPattern,
                None,
                Some(Detail::Pattern(pattern)),
            ),
            CoreError::InvalidRevision { .. } => (ErrorKind::InvalidRevision, None, None),
            CoreError::Git { path, .. } => (ErrorKind::Git, Some(path), None),
            CoreError::Cancelled => (ErrorKind::Cancelled, None, None),
            CoreError::OutputTooLarge { limit } => {
                (ErrorKind::OutputTooLarge, None, Some(Detail::Limit(limit)))
            }
            CoreError::TokenBudgetTooSmall { budget, needed } => (
                ErrorKind::TokenBudgetTooSmall,
                None,
                Some(Detail::Tokens(TokenShortfall { budget, needed })),
            ),
            // A thread that failed, a path that could not be shown, and whatever the
            // core learns to fail with later.
            _ => (ErrorKind::Internal, None, None),
        };
        Self {
            kind,
            message,
            path,
            detail: detail.map(Box::new),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_kinds_have_names_of_their_own() {
        let names: HashSet<&str> = ErrorKind::ALL.iter().map(|kind| kind.name()).collect();
        assert_eq!(names.len(), ErrorKind::ALL.len());
    }

    /// Every function of a front end returns a `Failure` in its `Err`, and Clippy
    /// refuses one of 128 bytes or more (`result_large_err`). The size depends on
    /// the platform: a `PathBuf` takes 24 bytes on Unix and 32 on Windows, which
    /// is how a `Failure` that passed here once failed the build there. The bound
    /// is that of Windows with a field to spare, so that a field too many is
    /// noticed on every platform.
    #[test]
    fn a_failure_stays_small_on_every_platform() {
        let size = std::mem::size_of::<Failure>();
        assert!(size <= 80, "a Failure takes {size} bytes");
    }

    #[test]
    fn an_error_of_the_core_keeps_its_text_and_its_details() {
        let outside: Failure = CoreError::OutsideProject {
            path: "/p/../etc".into(),
        }
        .into();
        assert_eq!(outside.kind, ErrorKind::OutsideProject);
        assert_eq!(outside.message, "Outside the project: /p/../etc");
        assert_eq!(outside.path, Some(PathBuf::from("/p/../etc")));

        let metadata: Failure = CoreError::VcsMetadata {
            path: "/p/.git".into(),
        }
        .into();
        assert_eq!(metadata.kind, ErrorKind::VcsMetadata);
        assert_eq!(metadata.kind.name(), "vcs_metadata");
        assert_eq!(metadata.message, "Inside version control metadata: /p/.git");
        assert_eq!(metadata.path, Some(PathBuf::from("/p/.git")));

        let too_large: Failure = CoreError::OutputTooLarge { limit: 1536 }.into();
        assert_eq!(too_large.kind, ErrorKind::OutputTooLarge);
        assert_eq!(too_large.limit(), Some(1536));
        assert!(too_large.message.contains("1.5 KiB"));

        let pattern: Failure = CoreError::InvalidPattern {
            pattern: "a[".into(),
            message: "unclosed".into(),
        }
        .into();
        assert_eq!(pattern.kind, ErrorKind::InvalidPattern);
        assert_eq!(pattern.pattern(), Some("a["));
        assert_eq!(pattern.limit(), None);

        let budget: Failure = CoreError::TokenBudgetTooSmall {
            budget: 10,
            needed: 25,
        }
        .into();
        assert_eq!(budget.kind, ErrorKind::TokenBudgetTooSmall);
        assert_eq!(
            budget.tokens(),
            Some(TokenShortfall {
                budget: 10,
                needed: 25
            })
        );

        assert_eq!(Failure::cancelled().kind, ErrorKind::Cancelled);

        // A reader that went away is told apart from a write that failed, by the
        // kind of the error and not by its text.
        let closed = Failure::writing_stdout(io::ErrorKind::BrokenPipe, "Broken pipe");
        assert_eq!(closed.kind, ErrorKind::ClosedPipe);
        let full = Failure::writing_stdout(io::ErrorKind::StorageFull, "no space");
        assert_eq!(full.kind, ErrorKind::Write);
        assert_eq!(full.message, "Cannot write to standard output: no space");
        let failed: Failure = CoreError::WorkerFailed {
            message: "it panicked".into(),
        }
        .into();
        assert_eq!(failed.kind, ErrorKind::Internal);
    }
}
