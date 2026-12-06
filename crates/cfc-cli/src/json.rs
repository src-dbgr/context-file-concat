//! The machine interface of `cfc`: what `--json` writes to standard output, and what
//! `--progress` writes to standard error.
//!
//! One JSON object per run on standard output, on one line; one JSON object per
//! event on standard error, each on a line of its own. The schema is described in
//! docs/cli.md and versioned by `schema_version`: fields may be added to it, and
//! values to the enumerations (`error.kind`, `skipped.reason`, `format`, `event`);
//! what there is keeps its name, its type and its meaning as long as the version is
//! [`SCHEMA_VERSION`].
//!
//! The types here are the schema. They are made from the types of the core and are
//! not the serialized form of those, so that the core can change without the tools
//! that read this noticing. The names of the enumerations are the ones the core
//! gives them ([`Format::name`], [`SkipReason::name`]).

use crate::error::CliError;
use cfc_core::{ConcatPlan, Format, Report, ReportedFile, SkipReason};
use serde::Serialize;
use std::path::{Component, Path};

/// The version of the schema. Raised only by a change that could break a reader.
pub const SCHEMA_VERSION: u32 = 1;

/// The encoding of the token count.
pub const TOKEN_ENCODING: &str = "cl100k_base";

/// What `cfc concat --json` writes.
#[derive(Debug, Serialize)]
pub struct ConcatOutput<'a> {
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// `concat`.
    pub command: &'static str,
    /// The project root, absolute.
    pub root: String,
    /// The layout of the document.
    pub format: &'static str,
    /// The file the document was written to; `null` if it went nowhere or into
    /// `document`.
    pub output: Option<String>,
    /// The size of the document.
    pub bytes: u64,
    /// `null` unless `--tokens` was given.
    pub tokens: Option<Tokens>,
    /// How many files are what.
    pub counts: ConcatCounts,
    /// Every file that passed the filters, sorted by path.
    pub files: Vec<FileEntry>,
    /// What the caller may want to know and did not ask for. Empty if nothing.
    pub warnings: Vec<Warning>,
    /// The document; `null` unless `--include-document` was given.
    pub document: Option<&'a str>,
}

impl<'a> ConcatOutput<'a> {
    /// What there is to say about a run that ended with `report`, and with `tokens`
    /// if they were counted: its document went nowhere a reader of the JSON could
    /// look, and there is nothing to warn about, unless the methods below say so.
    pub fn new(report: &Report, tokens: Option<usize>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command: "concat",
            root: shown_path(&report.root),
            format: format_name(report.format),
            output: None,
            bytes: report.bytes,
            tokens: tokens.map(Tokens::new),
            counts: ConcatCounts::of(report),
            files: file_entries(&report.root, &report.files),
            warnings: Vec::new(),
            document: None,
        }
    }

    /// The file the document was written to, if it was written to one.
    pub fn written_to(mut self, output: Option<&Path>) -> Self {
        self.output = output.map(shown_path);
        self
    }

    /// What the run did that its caller may not expect.
    pub fn with_warnings(mut self, warnings: Vec<Warning>) -> Self {
        self.warnings = warnings;
        self
    }

    /// The document, if the JSON is to carry it.
    pub fn with_document(mut self, document: Option<&'a str>) -> Self {
        self.document = document;
        self
    }
}

/// How many files of a run are what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ConcatCounts {
    /// Files whose content is in the document.
    pub embedded: usize,
    /// Files whose content is not: left out, or in the document with a marker.
    pub skipped: usize,
}

impl ConcatCounts {
    /// The counts of the run that ended with `report`.
    pub fn of(report: &Report) -> Self {
        Self {
            embedded: report.embedded().count(),
            skipped: report.skipped().count(),
        }
    }
}

/// What `cfc plan --json` writes.
#[derive(Debug, Serialize)]
pub struct PlanOutput {
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// `plan`.
    pub command: &'static str,
    /// The project root, absolute.
    pub root: String,
    /// The layout the document would have.
    pub format: &'static str,
    /// What the document would weigh: an estimate, slightly on the high side.
    pub estimated_bytes: u64,
    /// The sum of the sizes of the selected files: what the selection weighs
    /// before it is laid out.
    pub total_bytes: u64,
    /// How many files are what.
    pub counts: PlanCounts,
    /// Every file that passes the filters, sorted by path.
    pub files: Vec<FileEntry>,
}

impl PlanOutput {
    /// What `plan` says about its run. `files` are the files it expects
    /// ([`ConcatPlan::expected_files`]): asking for them can fail, and their caller
    /// may have a use for them beside this.
    pub fn new(plan: &ConcatPlan<'_>, files: &[ReportedFile]) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command: "plan",
            root: shown_path(plan.root()),
            format: format_name(plan.request().format),
            estimated_bytes: plan.estimated_size(),
            total_bytes: plan.selected_bytes(),
            counts: PlanCounts::of(plan),
            files: file_entries(plan.root(), files),
        }
    }
}

/// How many files of a plan are what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PlanCounts {
    /// Files the document would have a block for.
    pub selected: usize,
    /// Files that pass the filters and would be left out.
    pub left_out: usize,
}

impl PlanCounts {
    /// The counts of `plan`.
    pub fn of(plan: &ConcatPlan<'_>) -> Self {
        Self {
            selected: plan.files().len(),
            left_out: plan.left_out().len(),
        }
    }
}

/// What `cfc tokens --json` writes.
#[derive(Debug, Serialize)]
pub struct TokensOutput {
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// `tokens`.
    pub command: &'static str,
    /// The file that was counted; `null` for standard input.
    pub input: Option<String>,
    /// The size of the text.
    pub bytes: u64,
    /// The count.
    pub tokens: Tokens,
}

impl TokensOutput {
    /// The count of a text of `bytes` bytes that was read from `input` (`None`:
    /// from no file).
    pub fn new(input: Option<&Path>, bytes: u64, tokens: usize) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command: "tokens",
            input: input.map(shown_path),
            bytes,
            tokens: Tokens::new(tokens),
        }
    }
}

/// What `cfc version --json` writes: what this `cfc` is and can do, for a tool to
/// ask before it relies on it.
#[derive(Debug, Serialize)]
pub struct VersionOutput {
    /// [`SCHEMA_VERSION`]: the schema this `cfc` writes.
    pub schema_version: u32,
    /// `version`.
    pub command: &'static str,
    /// The version of the tool.
    pub version: &'static str,
    /// The commands it has.
    pub commands: Vec<String>,
    /// The formats of `--format`.
    pub formats: Vec<&'static str>,
    /// The encodings tokens are counted in.
    pub token_encodings: Vec<&'static str>,
    /// What it can do beyond the first version of the interface, by name
    /// ([`FEATURES`]). A name is added with the ability and never taken away
    /// within a schema version.
    pub features: Vec<&'static str>,
}

/// The abilities [`VersionOutput::features`] names: `--files-from`, `--progress`,
/// `--include-document`.
pub const FEATURES: [&str; 3] = ["files_from", "progress", "include_document"];

impl VersionOutput {
    /// The description of this build, with the commands it is told.
    pub fn new(version: &'static str, commands: Vec<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command: "version",
            version,
            commands,
            formats: Format::ALL.iter().map(|format| format.name()).collect(),
            token_encodings: vec![TOKEN_ENCODING],
            features: FEATURES.to_vec(),
        }
    }
}

/// A token count.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Tokens {
    /// [`TOKEN_ENCODING`].
    pub encoding: &'static str,
    /// The number of tokens.
    pub count: usize,
}

impl Tokens {
    /// `count` tokens of the encoding of this tool.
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
    /// The path of the file from the root, with `/` between its names on every
    /// platform: what `--file` and `--files-from` take. `null` if it is not valid
    /// Unicode.
    pub relative_path: Option<String>,
    /// The path the document shows for the file. Always text: what is not valid
    /// Unicode is replaced in it (U+FFFD).
    pub display_path: String,
    /// The size of the file on disk in bytes, as the scan found it; `null` if it is
    /// not known (a file that was named and is not there).
    pub size: Option<u64>,
    /// `true` if the document has a block for the file (with its content, or with a
    /// marker if `skipped` is not `null`).
    pub in_document: bool,
    /// Why the content of the file is not in the document; `null` if it is.
    pub skipped: Option<Skipped>,
}

/// Why the content of a file is not in the document.
#[derive(Debug, Serialize)]
pub struct Skipped {
    /// `binary`, `too_large`, `unreadable`, `directory`, `link_out_of_project`;
    /// more may follow.
    pub reason: &'static str,
    /// The size of the file in bytes, for `too_large`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// What the operating system said, for `unreadable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Something a run did that its caller may not expect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    /// What it is about, for a program: `output_in_project`; more may follow.
    pub kind: &'static str,
    /// The same for a person.
    pub message: String,
    /// The path it is about; `null` if it is about none or the path is not valid
    /// Unicode.
    pub path: Option<String>,
}

impl Warning {
    /// The file the document is written to is a file of the project, and was left
    /// out of the run for it.
    pub fn output_in_project(output: &Path) -> Self {
        Self {
            kind: "output_in_project",
            message: format!(
                "The output file is a file of the project and was left out of the document: {}",
                output.display()
            ),
            path: exact_path(output),
        }
    }
}

/// What a failed command writes with `--json`.
#[derive(Debug, Serialize)]
pub struct ErrorOutput<'a> {
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// The failure.
    pub error: ErrorBody<'a>,
}

/// A failure.
#[derive(Debug, Serialize)]
pub struct ErrorBody<'a> {
    /// What a tool tells apart, see [`ErrorKind`](crate::error::ErrorKind).
    pub kind: &'static str,
    /// What a person reads.
    pub message: &'a str,
    /// The path the failure is about, absolute; `null` if it is about none, or if
    /// the path is not valid Unicode.
    pub path: Option<String>,
    /// The pattern, for `invalid_pattern`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<&'a str>,
    /// The limit in bytes, for `output_too_large`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

impl<'a> From<&'a CliError> for ErrorBody<'a> {
    fn from(error: &'a CliError) -> Self {
        Self {
            kind: error.kind.name(),
            message: &error.message,
            path: error.path.as_deref().and_then(|path| {
                // Absolute, so that it means the same to a reader in another
                // working directory. Not resolved: it is the path that was named.
                let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
                exact_path(&absolute)
            }),
            pattern: error.pattern.as_deref(),
            limit: error.limit,
        }
    }
}

impl<'a> From<&'a CliError> for ErrorOutput<'a> {
    fn from(error: &'a CliError) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            error: error.into(),
        }
    }
}

/// What `--progress` writes to standard error while a command runs: one object per
/// line, told apart by `event`. More events may follow; a reader passes over the
/// ones it does not know.
#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event<'a> {
    /// The project is being scanned. Written from time to time, not per entry.
    Scan {
        /// How many entries (files and directories) the scan has visited.
        entries: usize,
        /// The entry it is at.
        path: &'a str,
    },
    /// The block of a file has been appended to the document.
    File {
        /// The number of the file among the selected ones, from 1.
        index: usize,
        /// How many files were selected.
        total: usize,
        /// The path the document shows for the file.
        display_path: &'a str,
        /// The size of the document so far, this file included.
        bytes: u64,
        /// The reason if the block holds a marker instead of the content
        /// (`skipped.reason`); `null` if it holds the content.
        skipped: Option<&'static str>,
    },
    /// The run did something its caller may not expect.
    Warning(&'a Warning),
    /// The run was told to end (an interrupt) and is ending.
    Cancelling,
    /// The command has failed. The last event of its run.
    Error(ErrorBody<'a>),
}

impl FileEntry {
    /// The entry of `file`, a file of the project at `root`.
    pub fn new(root: &Path, file: &ReportedFile) -> Self {
        Self {
            path: exact_path(&file.path),
            relative_path: relative_path(root, &file.path),
            display_path: file.display_path.clone(),
            size: file.size,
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

/// The entries of the files of a report or of a plan of the project at `root`.
pub fn file_entries(root: &Path, files: &[ReportedFile]) -> Vec<FileEntry> {
    files
        .iter()
        .map(|file| FileEntry::new(root, file))
        .collect()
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

/// `path` from `root`, with `/` between its names whatever the platform writes
/// there; `None` if it is not below the root or not valid Unicode.
pub fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let mut relative = String::new();
    for component in path.strip_prefix(root).ok()?.components() {
        let Component::Normal(name) = component else {
            return None;
        };
        if !relative.is_empty() {
            relative.push('/');
        }
        relative.push_str(name.to_str()?);
    }
    (!relative.is_empty()).then_some(relative)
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
        let absolute = std::path::absolute("p/a.txt").unwrap();
        let mut error = CliError::new(ErrorKind::Io, "Cannot read it");
        error.path = Some(absolute.clone());
        assert_eq!(
            to_value(ErrorOutput::from(&error)).unwrap(),
            json!({
                "schema_version": 1,
                "error": {"kind": "io", "message": "Cannot read it", "path": absolute}
            })
        );
        // A path is absolute, however it was named.
        error.path = Some("p/a.txt".into());
        assert_eq!(
            to_value(ErrorOutput::from(&error)).unwrap()["error"]["path"],
            json!(absolute)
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

    #[test]
    fn a_relative_path_is_written_with_slashes() {
        let root = Path::new("some").join("project");
        let file = root.join("src").join("app").join("main.rs");
        assert_eq!(
            relative_path(&root, &file).as_deref(),
            Some("src/app/main.rs")
        );
        assert_eq!(
            relative_path(&root, &root.join("a.txt")).as_deref(),
            Some("a.txt")
        );
        // Not below the root, or the root itself: no path from it.
        assert_eq!(relative_path(&root, Path::new("elsewhere/a.txt")), None);
        assert_eq!(relative_path(&root, &root), None);
        assert_eq!(relative_path(&root, &root.join("..").join("a.txt")), None);
    }

    #[test]
    fn events_are_told_apart_by_their_name() {
        assert_eq!(
            to_value(Event::Scan {
                entries: 3,
                path: "p/a"
            })
            .unwrap(),
            json!({"event": "scan", "entries": 3, "path": "p/a"})
        );
        assert_eq!(
            to_value(Event::File {
                index: 1,
                total: 2,
                display_path: "p/a.txt",
                bytes: 10,
                skipped: None
            })
            .unwrap(),
            json!({"event": "file", "index": 1, "total": 2, "display_path": "p/a.txt", "bytes": 10, "skipped": null})
        );
        assert_eq!(
            to_value(Event::Cancelling).unwrap(),
            json!({"event": "cancelling"})
        );
        let error = CliError::cancelled();
        assert_eq!(
            to_value(Event::Error((&error).into())).unwrap(),
            json!({"event": "error", "kind": "cancelled", "message": error.message, "path": null})
        );
        let warning = Warning::output_in_project(Path::new("/p/out.txt"));
        let event = to_value(Event::Warning(&warning)).unwrap();
        assert_eq!(event["event"], "warning");
        assert_eq!(event["kind"], "output_in_project");
        assert_eq!(event["path"], "/p/out.txt");
    }

    #[test]
    fn the_version_names_what_the_tool_can_do() {
        let version = VersionOutput::new("1.2.3", vec!["concat".to_string()]);
        assert_eq!(
            to_value(version).unwrap(),
            json!({
                "schema_version": 1,
                "command": "version",
                "version": "1.2.3",
                "commands": ["concat"],
                "formats": ["plain", "markdown", "xml"],
                "token_encodings": ["cl100k_base"],
                "features": ["files_from", "progress", "include_document"],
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
        assert_eq!(relative_path(Path::new("/p"), &path), None);
        assert_eq!(shown_path(&path), "/p/caf\u{fffd}.txt");
        assert_eq!(
            exact_path(Path::new("/p/café.txt")).as_deref(),
            Some("/p/café.txt")
        );
    }
}
