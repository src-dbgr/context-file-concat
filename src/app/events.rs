//! Defines the events the backend sends to the frontend. (What the frontend sends is
//! defined in [`super::ipc`].)

use serde::Serialize;
use std::path::PathBuf;

use super::snapshot::Snapshot;
use super::state::GeneratedDocument;
use cfc_core::ScanProgress;

/// Events sent from the Rust backend to the WebView (UI thread).
///
/// Each variant corresponds to a specific JavaScript function (`window.*`) that will be called in the frontend.
#[derive(Debug)]
pub enum UserEvent {
    /// A complete state update to re-render the UI. It is made and sent in one step
    /// (see [`super::snapshot::send_snapshot`]).
    StateUpdate(Snapshot),
    /// Content for the file preview panel.
    ShowFilePreview {
        content: String,
        language: String,
        search_term: Option<String>,
        path: PathBuf,
    },
    /// The generated, concatenated content for the main preview. The host keeps the
    /// document; the UI names its id when it asks for it to be saved.
    ShowGeneratedContent {
        document: GeneratedDocument,
        token_count: usize,
        /// What the document is made of, for a generation that was asked for more
        /// than the selection: a budget of tokens. `None` for any other.
        summary: Option<GenerationSummary>,
    },
    /// What the size of the output means for a generation that was asked for.
    OutputSize(OutputSizeNotice),
    /// The ignore button of a row has added no pattern, and why.
    IgnorePathRefused(IgnorePathRefusal),
    /// An error message to be displayed to the user.
    ShowError(String),
    /// The result of a file save operation.
    SaveResult(SaveResult),
    /// The result of a configuration export.
    ConfigExported(bool),
    /// A progress update during a directory scan.
    ScanProgress(ScanProgress),
    /// Indicates that a file is being dragged over the window.
    DragStateChanged(bool),
}

/// How a save of the output ended. Every `saveFile` command that names something to
/// save is answered with exactly one of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SaveResult {
    /// The file was written to `path` (written lossily if it is not valid Unicode,
    /// like every path the UI is sent).
    Saved { path: String },
    /// The user dismissed the save dialog. Nothing was written.
    Cancelled,
    /// Nothing was saved, for the reason `error` gives: the message of the operating
    /// system.
    Failed { error: String },
    /// Nothing was saved and nobody was asked for a file: the host does not hold the
    /// generated document `document_id` (any more).
    ///
    /// This is the answer to a save that lost a race, and the UI recovers from it. A
    /// save names the document the UI shows *when the button is pressed*, and the host
    /// may have given that document up a moment before: a later generation has
    /// finished and replaced it, or a file preview has taken its place in the editor,
    /// and the event that tells the UI so is still on its way. The UI still has the
    /// text it showed and saves that instead, once, as an edited text (see `saveFile`
    /// in `src/ui/src/lib/modules/editor.ts`). The text of an output crosses the IPC
    /// boundary a second time only then; the host does not have to keep documents
    /// around until the UI has confirmed their successors.
    DocumentUnavailable { document_id: u64 },
}

/// The most files that did not fit a budget a [`GenerationSummary`] names. The
/// summary crosses the IPC boundary once, with its document; the number of them is
/// always sent.
pub const MAX_OVER_BUDGET_FILES_SHOWN: usize = 200;

/// What a document that was generated within a budget of tokens is made of
/// (`showGeneratedContent`): how much of the selection fit, and what was left out.
/// The numbers are those of the report of the core (`cfc_core::Report`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GenerationSummary {
    /// The most tokens the document was allowed to hold.
    pub token_budget: u64,
    /// The number of files that have a block in the document.
    pub embedded_files: usize,
    /// The number of files that did not fit.
    pub over_budget_files: usize,
    /// What the files that did not fit weigh together on disk, in bytes.
    pub over_budget_bytes: u64,
    /// The files that did not fit, in the order of the document; at most
    /// [`MAX_OVER_BUDGET_FILES_SHOWN`] of them.
    pub over_budget: Vec<OverBudgetFile>,
}

/// A file that did not fit the budget of tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OverBudgetFile {
    /// The path the document would have shown for it.
    pub path: String,
    /// The size of the file on disk, in bytes; `None` if it is not known.
    pub size: Option<u64>,
}

impl GenerationSummary {
    /// The summary of a run with a budget of tokens; `None` for a report of a run
    /// without one.
    pub fn of(report: &cfc_core::Report) -> Option<Self> {
        let token_budget = report.token_budget?;
        let over_budget = || {
            report
                .files
                .iter()
                .filter(|file| file.skipped == Some(cfc_core::SkipReason::OverBudget))
        };
        Some(Self {
            token_budget,
            embedded_files: report.files.iter().filter(|file| file.in_document).count(),
            over_budget_files: over_budget().count(),
            over_budget_bytes: over_budget().filter_map(|file| file.size).sum(),
            over_budget: over_budget()
                .take(MAX_OVER_BUDGET_FILES_SHOWN)
                .map(|file| OverBudgetFile {
                    path: file.display_path.clone(),
                    size: file.size,
                })
                .collect(),
        })
    }
}

/// What the size of the output means for a generation that was asked for. The sizes
/// are bytes; `estimated_bytes` is told from the file sizes of the scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OutputSizeNotice {
    /// The generation runs, but its output is larger than `limit_bytes`: showing it
    /// will take a moment.
    Large {
        estimated_bytes: u64,
        limit_bytes: u64,
    },
    /// The generation was refused: its output would be larger than `limit_bytes`.
    TooLarge {
        estimated_bytes: u64,
        limit_bytes: u64,
    },
}

/// Why the ignore button of a tree row (`addIgnorePath`) has added no pattern: the
/// entry has a name that no pattern of the application can name. `name` is that
/// name, written lossily if it is not valid Unicode. The UI words the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum IgnorePathRefusal {
    /// The name of the file ends with whitespace outside ASCII (a no-break space,
    /// an ideographic space), which the matcher drops from the end of a pattern.
    TrailingWhitespace { name: String },
    /// A name on the way to the entry is not valid Unicode; a pattern is text.
    NotUnicode { name: String },
}
