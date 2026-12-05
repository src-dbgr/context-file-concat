//! Defines the custom error type for the `core` module.

use std::path::{PathBuf, StripPrefixError};
use thiserror::Error;

/// The primary error type for the `core` module.
///
/// This enum encapsulates all possible errors that can occur during
/// core operations like file scanning, content generation, and pattern matching.
#[derive(Debug, Error, Clone)]
pub enum CoreError {
    /// Represents an I/O error, typically from file system operations.
    #[error("I/O error for path {1}: {0}")]
    Io(String, PathBuf),

    /// A thread the operation ran on did not do its work: it panicked, or it could
    /// not be started. The text says which and why.
    #[error("A background thread failed: {0}")]
    WorkerFailed(String),

    /// Represents a failure to strip a path prefix.
    #[error("Failed to strip prefix from path: {0}")]
    PathStrip(String),

    /// A path that was to be a directory of the project does not name one: it
    /// leaves the project on its way (`..`), or is anything but names below the root.
    #[error("Not a directory of the project: {0}")]
    OutsideProject(PathBuf),

    /// Represents a user-initiated cancellation of an operation.
    #[error("Operation was cancelled by the user")]
    Cancelled,

    /// The output document would be larger than the caller allows (`limit` bytes).
    #[error(
        "The output would be larger than {} MiB. Select fewer files.",
        .limit / (1024 * 1024)
    )]
    OutputTooLarge {
        /// The most the document was allowed to weigh, in bytes.
        limit: u64,
    },
}

// A manual From implementation because the source error is not Clone
impl From<StripPrefixError> for CoreError {
    fn from(e: StripPrefixError) -> Self {
        CoreError::PathStrip(e.to_string())
    }
}
