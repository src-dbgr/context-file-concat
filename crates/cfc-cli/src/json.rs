//! The machine interface of `cfc`: what `--json` writes to standard output.
//!
//! One JSON object per run, on one line. The schema is described in docs/cli.md and
//! versioned by `schema_version`: fields may be added to it, and values to the
//! enumerations (`error.kind`, `skipped.reason`, `format`); what there is keeps its
//! name, its type and its meaning as long as the version is [`SCHEMA_VERSION`].
//!
//! The types here are the schema. They are made from the types of the core and are
//! not the serialized form of those, so that the core can change without the tools
//! that read this noticing. The names of the enumerations are the ones the core
//! gives them ([`Format::name`], [`SkipReason::name`]).

use crate::error::CliError;
use cfc_core::{Format, ReportedFile, SkipReason};
use serde::Serialize;
use std::path::Path;

/// The version of the schema. Raised only by a change that could break a reader.
pub const SCHEMA_VERSION: u32 = 1;

/// The encoding of the token count.
pub const TOKEN_ENCODING: &str = "cl100k_base";

/// What `cfc concat --json` writes.
#[derive(Debug, Serialize)]
pub struct ConcatOutput<'a> {
    pub schema_version: u32,
    pub command: &'static str,
    /// The project root, absolute.
    pub root: String,
    pub format: &'static str,
    /// The file the document was written to; `null` if it went nowhere or into
    /// `document`.
    pub output: Option<String>,
    /// The size of the document.
    pub bytes: u64,
    /// `null` unless `--tokens` was given.
    pub tokens: Option<Tokens>,
    pub counts: ConcatCounts,
    pub files: Vec<FileEntry>,
    /// The document; `null` unless `--include-document` was given.
    pub document: Option<&'a str>,
}

/// How many files of a run are what.
#[derive(Debug, Serialize)]
pub struct ConcatCounts {
    /// Files whose content is in the document.
    pub embedded: usize,
    /// Files whose content is not: left out, or in the document with a marker.
    pub skipped: usize,
}

/// What `cfc plan --json` writes.
#[derive(Debug, Serialize)]
pub struct PlanOutput {
    pub schema_version: u32,
    pub command: &'static str,
    pub root: String,
    pub format: &'static str,
    /// What the document would weigh: an estimate, slightly on the high side.
    pub estimated_bytes: u64,
    pub counts: PlanCounts,
    pub files: Vec<FileEntry>,
}

/// How many files of a plan are what.
#[derive(Debug, Serialize)]
pub struct PlanCounts {
    /// Files the document would have a block for.
    pub selected: usize,
    /// Files that pass the filters and would be left out.
    pub left_out: usize,
}

/// What `cfc tokens --json` writes.
#[derive(Debug, Serialize)]
pub struct TokensOutput {
    pub schema_version: u32,
    pub command: &'static str,
    /// The file that was counted; `null` for standard input.
    pub input: Option<String>,
    /// The size of the text.
    pub bytes: u64,
    pub tokens: Tokens,
}

/// A token count.
#[derive(Debug, Serialize)]
pub struct Tokens {
    pub encoding: &'static str,
    pub count: usize,
}

impl Tokens {
    pub fn new(count: usize) -> Self {
        Self {
            encoding: TOKEN_ENCODING,
            count,
        }
    }
}

/// A file of a run or of a plan.
#[derive(Debug, Serialize)]
pub struct FileEntry {
    /// The path of the file; `null` if it is not valid Unicode and so cannot be
    /// written into JSON as it is.
    pub path: Option<String>,
    /// The path the document shows for the file. Always text: what is not valid
    /// Unicode is replaced in it (U+FFFD).
    pub display_path: String,
    /// `true` if the document has a block for the file (with its content, or with a
    /// marker if `skipped` is not `null`).
    pub in_document: bool,
    /// Why the content of the file is not in the document; `null` if it is.
    pub skipped: Option<Skipped>,
}

/// Why the content of a file is not in the document.
#[derive(Debug, Serialize)]
pub struct Skipped {
    /// `binary`, `too_large`, `unreadable`; more may follow.
    pub reason: &'static str,
    /// The size of the file in bytes, for `too_large`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// What the operating system said, for `unreadable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// What a failed command writes with `--json`.
#[derive(Debug, Serialize)]
pub struct ErrorOutput<'a> {
    pub schema_version: u32,
    pub error: ErrorBody<'a>,
}

#[derive(Debug, Serialize)]
pub struct ErrorBody<'a> {
    /// What a tool tells apart, see [`ErrorKind`](crate::error::ErrorKind).
    pub kind: &'static str,
    /// What a person reads.
    pub message: &'a str,
    /// The path the failure is about; `null` if it is about none, or if the path
    /// is not valid Unicode.
    pub path: Option<String>,
    /// The pattern, for `invalid_pattern`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<&'a str>,
    /// The limit in bytes, for `output_too_large`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

impl<'a> From<&'a CliError> for ErrorOutput<'a> {
    fn from(error: &'a CliError) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            error: ErrorBody {
                kind: error.kind.name(),
                message: &error.message,
                path: error.path.as_deref().and_then(exact_path),
                pattern: error.pattern.as_deref(),
                limit: error.limit,
            },
        }
    }
}

impl From<&ReportedFile> for FileEntry {
    fn from(file: &ReportedFile) -> Self {
        Self {
            path: exact_path(&file.path),
            display_path: file.display_path.clone(),
            in_document: file.in_document,
            skipped: file.skipped.as_ref().map(Skipped::from),
        }
    }
}

impl From<&SkipReason> for Skipped {
    fn from(reason: &SkipReason) -> Self {
        let (size, message) = match reason {
            SkipReason::TooLarge { size } => (Some(*size), None),
            SkipReason::Unreadable { message } => (None, Some(message.clone())),
            // `binary`, and reasons to come: the name says it.
            _ => (None, None),
        };
        Self {
            reason: reason.name(),
            size,
            message,
        }
    }
}

/// The entries of the files of a report or of a plan.
pub fn file_entries(files: &[ReportedFile]) -> Vec<FileEntry> {
    files.iter().map(FileEntry::from).collect()
}

/// The name of a format in the JSON.
pub fn format_name(format: Format) -> &'static str {
    format.name()
}

/// `path` as JSON can hold it without changing it; `None` if it is not valid
/// Unicode. A path that was changed would name another file, or none.
pub fn exact_path(path: &Path) -> Option<String> {
    path.to_str().map(str::to_string)
}

/// `path` as text in any case, for the fields that describe (the root, the output):
/// what is not valid Unicode is replaced.
pub fn shown_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use serde_json::{json, to_value};

    #[test]
    fn a_reason_carries_the_name_of_the_core_and_its_details() {
        assert_eq!(
            to_value(Skipped::from(&SkipReason::Binary)).unwrap(),
            json!({"reason": "binary"})
        );
        assert_eq!(
            to_value(Skipped::from(&SkipReason::TooLarge { size: 7 })).unwrap(),
            json!({"reason": "too_large", "size": 7})
        );
        let unreadable = SkipReason::Unreadable {
            message: "denied".to_string(),
        };
        assert_eq!(
            to_value(Skipped::from(&unreadable)).unwrap(),
            json!({"reason": "unreadable", "message": "denied"})
        );
    }

    #[test]
    fn an_error_names_its_kind_and_what_it_is_about() {
        let mut error = CliError::new(ErrorKind::Io, "Cannot read it");
        error.path = Some("/p/a.txt".into());
        assert_eq!(
            to_value(ErrorOutput::from(&error)).unwrap(),
            json!({
                "schema_version": 1,
                "error": {"kind": "io", "message": "Cannot read it", "path": "/p/a.txt"}
            })
        );
        let mut error = CliError::new(ErrorKind::OutputTooLarge, "too large");
        error.limit = Some(10);
        assert_eq!(
            to_value(ErrorOutput::from(&error)).unwrap(),
            json!({
                "schema_version": 1,
                "error": {"kind": "output_too_large", "message": "too large", "path": null, "limit": 10}
            })
        );
    }

    /// A name that is not valid Unicode cannot be written into JSON as it is: the
    /// exact path is left out, the path that is shown is text all the same.
    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_unicode_is_not_changed_into_another_one() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        use std::path::PathBuf;

        let path = PathBuf::from("/p").join(OsStr::from_bytes(b"caf\xe9.txt"));
        assert_eq!(exact_path(&path), None);
        assert_eq!(shown_path(&path), "/p/caf\u{fffd}.txt");
        assert_eq!(
            exact_path(Path::new("/p/café.txt")).as_deref(),
            Some("/p/café.txt")
        );
    }
}
