//! The JSON the front ends answer with: one object per result (of a run, of a
//! plan, of a token count, of a failure), and one per event of a run that is
//! followed.
//!
//! The command line tool writes them with `--json` and `--progress`, the MCP server
//! as the results of its tools. The schema is described in
//! docs/cli.md and versioned by `schema_version`: fields may be added to it, and
//! values to the enumerations (`error.kind`, `skipped.reason`, `format`, `event`);
//! what there is keeps its name, its type and its meaning as long as the version is
//! [`SCHEMA_VERSION`].
//!
//! The types here are the schema. They are made from the types of the core and are
//! not the serialized form of those, so that the core can change without the tools
//! that read this noticing. The names of the enumerations are the ones the core
//! gives them ([`Format::name`], [`SkipReason::name`]).

use crate::error::Failure;
use cfc_core::{Change, ConcatPlan, Format, Report, ReportedFile, SkipReason};
use serde::Serialize;
use std::path::{Component, Path};

/// The version of the schema. Raised only by a change that could break a reader.
pub const SCHEMA_VERSION: u32 = 1;

/// The encoding of the token count.
pub const TOKEN_ENCODING: &str = "cl100k_base";

/// The result of a run: the object with the command `concat`.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
    /// `null` unless the tokens were counted: on request, or because the document
    /// had a budget of tokens.
    pub tokens: Option<Tokens>,
    /// The most tokens the document was allowed to hold. Only a run with a
    /// budget writes the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    /// How many files are what.
    pub counts: ConcatCounts,
    /// Every file that passed the filters, sorted by path.
    pub files: Vec<FileEntry>,
    /// What the caller may want to know and did not ask for. Empty if nothing.
    pub warnings: Vec<Warning>,
    /// The document; `null` unless the object is to carry it.
    pub document: Option<&'a str>,
}

impl<'a> ConcatOutput<'a> {
    /// What there is to say about a run that ended with `report`, and with `tokens`
    /// if they were counted (a run with a budget of tokens has counted them
    /// itself, see [`tokens_of_run`]): its document went nowhere a reader of the
    /// JSON could look, and there is nothing to warn about, unless the methods
    /// below say so.
    pub fn new(report: &Report, tokens: Option<usize>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            command: "concat",
            root: shown_path(&report.root),
            format: format_name(report.format),
            output: None,
            bytes: report.bytes,
            tokens: tokens_of_run(report, tokens).map(Tokens::new),
            token_budget: report.token_budget,
            counts: ConcatCounts::of(report),
            files: file_entries(&report.root, &report.files),
            warnings: Warning::of_report(report),
            document: None,
        }
    }

    /// The file the document was written to, if it was written to one.
    pub fn written_to(mut self, output: Option<&Path>) -> Self {
        self.output = output.map(shown_path);
        self
    }

    /// What else the run did that its caller may not expect, beside what its
    /// report says ([`Warning::of_report`]).
    pub fn with_warnings(mut self, warnings: Vec<Warning>) -> Self {
        self.warnings.extend(warnings);
        self
    }

    /// The document, if the JSON is to carry it.
    pub fn with_document(mut self, document: Option<&'a str>) -> Self {
        self.document = document;
        self
    }
}

/// The tokens of the document of the run that ended with `report`, if they are
/// known: `counted` by the front end, or counted by the run itself, which a run
/// with a budget of tokens does. A front end that is asked for the tokens of such
/// a run has nothing to count.
pub fn tokens_of_run(report: &Report, counted: Option<usize>) -> Option<usize> {
    counted.or(report
        .tokens
        .map(|tokens| usize::try_from(tokens).unwrap_or(usize::MAX)))
}

/// How many files of a run are what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// The result of a plan: the object with the command `plan`.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
    /// For a plan with a budget of tokens, which has read the files: the size of
    /// the document.
    pub estimated_bytes: u64,
    /// The tokens the document would hold. Only a plan with a budget of tokens
    /// writes the field: it has counted them to fit the files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// The most tokens the document may hold. Only a plan with a budget writes
    /// the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    /// The sum of the sizes of the selected files: what the selection weighs
    /// before it is laid out.
    pub total_bytes: u64,
    /// How many files are what.
    pub counts: PlanCounts,
    /// Every file that passes the filters, sorted by path.
    pub files: Vec<FileEntry>,
    /// What the caller may want to know and did not ask for. Empty if nothing.
    pub warnings: Vec<Warning>,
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
            tokens: plan
                .tokens()
                .map(|tokens| Tokens::new(usize::try_from(tokens).unwrap_or(usize::MAX))),
            token_budget: plan.token_budget(),
            total_bytes: plan.selected_bytes(),
            counts: PlanCounts::of(plan),
            files: file_entries(plan.root(), files),
            warnings: Warning::of_plan(plan),
        }
    }
}

/// How many files of a plan are what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// The result of a token count: the object with the command `tokens`.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// A token count.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FileEntry {
    /// The path of the file; `null` if it is not valid Unicode and so cannot be
    /// written into JSON as it is.
    pub path: Option<String>,
    /// The path of the file from the root, with `/` between its names on every
    /// platform: what a front end takes as the name of a file. `null` if it is not valid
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
    /// What became of the file, for a run over the changed files. No other run
    /// writes the field: a list of files is as long as it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<ChangeEntry>,
}

/// What became of a file that has changed.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChangeEntry {
    /// `added`, `modified`, `deleted`, `renamed`, `untracked`; more may follow.
    pub kind: &'static str,
    /// The path the file had before, from the root with `/` between its names (as
    /// `relative_path`), for `renamed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl ChangeEntry {
    /// The entry of `change`, a change of a file of the project at `root`.
    pub fn new(root: &Path, change: &Change) -> Self {
        Self {
            kind: change.kind.name(),
            from: change
                .renamed_from
                .as_deref()
                .and_then(|from| relative_path(root, from)),
        }
    }
}

/// Why the content of a file is not in the document.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Skipped {
    /// `binary`, `too_large`, `unreadable`, `directory`, `link_out_of_project`,
    /// `special_file`, `ignored`, `vcs_metadata`, `deleted`, `over_budget`; more
    /// may follow.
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Warning {
    /// What it is about, for a program: `output_in_project`,
    /// `ignored_from_above`; more may follow.
    pub kind: &'static str,
    /// The same for a person.
    pub message: String,
    /// The path it is about; `null` if it is about none or the path is not valid
    /// Unicode.
    pub path: Option<String>,
}

impl Warning {
    /// What the plan of a run has to warn about.
    pub fn of_plan(plan: &ConcatPlan<'_>) -> Vec<Self> {
        Self::hidden_by_ignore_files_above(plan.hidden_by_ignore_files_above())
    }

    /// What the report of a run has to warn about.
    pub fn of_report(report: &Report) -> Vec<Self> {
        Self::hidden_by_ignore_files_above(&report.hidden_by_ignore_files_above)
    }

    /// One warning per ignore file above the project, for a run that has nothing
    /// to embed because these files hide every entry of the project
    /// ([`ConcatPlan::hidden_by_ignore_files_above`]).
    fn hidden_by_ignore_files_above(ignore_files: &[std::path::PathBuf]) -> Vec<Self> {
        ignore_files
            .iter()
            .map(|ignore_file| Self {
                kind: "ignored_from_above",
                message: format!(
                    "Every entry of the project is hidden by an ignore file above it, which \
                     git applies to a directory of its repository: {}. Without the ignore \
                     files the entries are listed.",
                    ignore_file.display()
                ),
                path: exact_path(ignore_file),
            })
            .collect()
    }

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

/// The result of whatever failed.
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
    /// The budget in tokens, for `token_budget_too_small`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    /// The tokens the document takes before its first file, for
    /// `token_budget_too_small`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_needed: Option<u64>,
}

impl<'a> From<&'a Failure> for ErrorBody<'a> {
    fn from(error: &'a Failure) -> Self {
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
            token_budget: error.tokens.map(|tokens| tokens.budget),
            tokens_needed: error.tokens.map(|tokens| tokens.needed),
        }
    }
}

impl<'a> From<&'a Failure> for ErrorOutput<'a> {
    fn from(error: &'a Failure) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            error: error.into(),
        }
    }
}

/// What a front end that reports a run as events writes while it runs: one object per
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
    /// The selected files are being fitted into a budget of tokens: read, and
    /// offered a place in the document. Written from time to time, not per file,
    /// and once when the last file has been offered a place; only by a run with a
    /// budget.
    Fit {
        /// How many of the selected files have been offered a place.
        offered: usize,
        /// How many files were selected, before the budget.
        total: usize,
        /// How many of the files that were offered a place fit so far.
        taken: usize,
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
            change: file
                .change
                .as_ref()
                .map(|change| ChangeEntry::new(root, change)),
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
        let mut error = Failure::new(ErrorKind::Io, "Cannot read it");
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

        let mut error = Failure::new(ErrorKind::OutputTooLarge, "too large");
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
    fn a_budget_that_is_too_small_names_what_the_document_takes() {
        let error: Failure = cfc_core::CoreError::TokenBudgetTooSmall {
            budget: 100,
            needed: 250,
        }
        .into();
        assert_eq!(error.kind, ErrorKind::TokenBudgetTooSmall);
        assert_eq!(
            to_value(ErrorOutput::from(&error)).unwrap(),
            json!({
                "schema_version": 1,
                "error": {
                    "kind": "token_budget_too_small",
                    "message": "The token budget of 100 tokens is too small: the document \
                        takes 250 tokens before its first file",
                    "path": null,
                    "token_budget": 100,
                    "tokens_needed": 250
                }
            })
        );
        assert_eq!(
            to_value(Skipped::from(&SkipReason::OverBudget)).unwrap(),
            json!({"reason": "over_budget"})
        );
    }

    /// A run and a plan with a budget say what the budget was and what the
    /// document holds of it; without one, their objects are what they were.
    #[test]
    fn a_budget_and_the_tokens_it_holds_are_part_of_the_objects() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("b.txt"), "two two two two two two two two\n").unwrap();
        let concat = || cfc_core::Concat::new(&root).header(cfc_core::Header::None);

        let plan = concat().plan().unwrap();
        let files = plan.expected_files().unwrap();
        let planned = to_value(PlanOutput::new(&plan, &files)).unwrap();
        assert!(planned.get("tokens").is_none() && planned.get("token_budget").is_none());
        let report = plan.run().unwrap().report;
        let ran = to_value(ConcatOutput::new(&report, None)).unwrap();
        assert!(ran["tokens"].is_null() && ran.get("token_budget").is_none());
        assert_eq!(tokens_of_run(&report, Some(7)), Some(7));

        let whole = to_value(ConcatOutput::new(&report, None)).unwrap()["bytes"].clone();
        let all = concat().token_budget(10_000).run().unwrap().report;
        assert_eq!(json!(all.bytes), whole);
        let budget = all.tokens.unwrap() - 1;
        let plan = concat().token_budget(budget).plan().unwrap();
        let files = plan.expected_files().unwrap();
        let planned = to_value(PlanOutput::new(&plan, &files)).unwrap();
        assert_eq!(planned["token_budget"], json!(budget));
        assert_eq!(planned["tokens"]["encoding"], "cl100k_base");
        assert_eq!(planned["counts"], json!({"selected": 1, "left_out": 1}));
        assert_eq!(
            planned["files"][1]["skipped"],
            json!({"reason": "over_budget"})
        );
        assert_eq!(planned["files"][1]["in_document"], false);
        let report = plan.run().unwrap().report;
        let ran = to_value(ConcatOutput::new(&report, None)).unwrap();
        assert_eq!(ran["token_budget"], json!(budget));
        assert_eq!(ran["tokens"], planned["tokens"]);
        assert_eq!(ran["bytes"], planned["estimated_bytes"]);
        assert_eq!(ran["files"], planned["files"]);
        assert_eq!(ran["counts"], json!({"embedded": 1, "skipped": 1}));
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
            to_value(Event::Fit {
                offered: 40,
                total: 90,
                taken: 12
            })
            .unwrap(),
            json!({"event": "fit", "offered": 40, "total": 90, "taken": 12})
        );
        assert_eq!(
            to_value(Event::Cancelling).unwrap(),
            json!({"event": "cancelling"})
        );
        let error = Failure::cancelled();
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
