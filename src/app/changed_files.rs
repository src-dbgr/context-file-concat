//! The files that have changed, as the application offers them: "only changed files".
//!
//! Which files have changed is a question for git, and the core asks it
//! (`cfc_core::Concat::changed`, the feature `git`: git is run as a process). This
//! module holds no rule about changes. It is what the application adds:
//!
//! * [`ChangedFilesSettings`]: what the user asks for (the switch, the revision the
//!   changes are told from, whether a document shows the diff);
//! * [`ChangeLister`]: the question, behind a trait, and [`GitChangeLister`], which
//!   puts it to the core;
//! * [`ChangedFilesAnswer`]: the answer in the form the tree works with (the set of
//!   the changed files that are there is a filter beside the others, what became of
//!   a file is shown on its row, the files that are gone are listed apart, since a
//!   tree of what is on disk has no row for them);
//! * [`start_changed_files_query`]: the question as a background task. It is asked
//!   when the user changes the settings and when a scan has completed, never per
//!   keystroke, and one question supersedes the one before it: its token is
//!   cancelled, which ends the git processes of the core.
//!
//! # What git is run for
//!
//! Git is started for the loaded directory only, i.e. for a directory the user has
//! opened, and for nothing a path of the UI names. The run is one that reads
//! wherever it is led (no `keep_to_project`), like `cfc` on the repository of its
//! user: git reads the configuration of the user and runs the filters the
//! repository configures (see `docs/architecture.md`, "The changed files").

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cfc_core::{
    CancellationToken, Change, ChangeKind, ChangedFiles, Concat, CoreError, ReportedFile,
};
use serde::Serialize;

use super::filtering::{self, auto_expand_for_matches};
use super::proxy::EventProxy;
use super::shared_state::SharedState;
use super::snapshot::send_snapshot;
use super::state::{AppState, ChangedFilesToken, StatusNotice};

/// What the user asks for: whether the tree and the document are those of the
/// changed files, and which changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangedFilesSettings {
    /// "Only changed files".
    pub enabled: bool,
    /// The revision the changes are told from (a branch, a tag, a commit), as the
    /// user wrote it and trimmed; empty for the last commit.
    pub since: String,
    /// Whether a generated document shows how the files have changed (the diff).
    pub include_diff: bool,
}

impl ChangedFilesSettings {
    /// The request for the core; `None` while the switch is off.
    pub fn request(&self) -> Option<ChangedFiles> {
        self.enabled.then(|| {
            let changes = ChangedFiles::in_working_tree().with_diff(self.include_diff);
            if self.since.is_empty() {
                changes
            } else {
                changes.since(self.since.clone())
            }
        })
    }

    /// These settings with what `change` names put in its place.
    fn with(&self, change: SettingsChange) -> Self {
        Self {
            enabled: change.enabled.unwrap_or(self.enabled),
            since: change.since.unwrap_or_else(|| self.since.clone()),
            include_diff: change.include_diff.unwrap_or(self.include_diff),
        }
    }

    /// `true` if these settings ask git the same question as `other`: the diff is
    /// fetched when a document is built and is no part of the question.
    fn ask_the_same_as(&self, other: &Self) -> bool {
        self.enabled == other.enabled && self.since == other.since
    }
}

/// An edit of the settings: what it names is set, everything else stays as the
/// host has it. The UI sends the one thing the user has changed, so an edit never
/// carries a value of a snapshot that an edit before it has outdated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsChange {
    pub enabled: Option<bool>,
    /// Trimmed by whoever makes the change.
    pub since: Option<String>,
    pub include_diff: Option<bool>,
}

impl From<ChangedFilesSettings> for SettingsChange {
    /// The edit that sets all of `settings`.
    fn from(settings: ChangedFilesSettings) -> Self {
        Self {
            enabled: Some(settings.enabled),
            since: Some(settings.since),
            include_diff: Some(settings.include_diff),
        }
    }
}

/// The most characters a revision has, see [`Revision`].
pub const MAX_REVISION_CHARS: usize = 256;

/// The revision of an edit as it is read from a message of the UI: text of the
/// user that is to reach git as one argument. A name of a branch, a tag or a commit
/// is short and holds no control character; anything else is no revision and is
/// refused where the message is read, like any payload that does not fit. (That it
/// is never an option of git is the core's to see to.)
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(try_from = "String", into = "String")]
pub struct Revision(String);

impl TryFrom<String> for Revision {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.chars().count() > MAX_REVISION_CHARS {
            return Err(format!(
                "a revision has at most {MAX_REVISION_CHARS} characters"
            ));
        }
        if text.chars().any(char::is_control) {
            return Err("a revision holds no control character".to_string());
        }
        Ok(Self(text))
    }
}

impl From<Revision> for String {
    fn from(revision: Revision) -> Self {
        revision.0
    }
}

impl Revision {
    /// The revision without the whitespace around it.
    pub fn trimmed(&self) -> String {
        self.0.trim().to_string()
    }
}

/// Why the changed files are not known.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ChangedFilesFailure {
    /// What kind of failure it is: the UI marks the field of the revision for
    /// `invalid_revision` and for nothing else.
    pub kind: FailureKind,
    /// The reason, in the words of the core.
    pub message: String,
}

/// The kinds of [`ChangedFilesFailure`].
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// The revision names no commit (or one without a common history).
    InvalidRevision,
    /// Git could not be asked: it is not installed, the directory lies in no
    /// repository, git failed.
    Git,
    /// Anything else.
    Other,
}

impl ChangedFilesFailure {
    /// The failure an error of the core is.
    pub fn of(error: &CoreError) -> Self {
        let kind = match error {
            CoreError::InvalidRevision { .. } => FailureKind::InvalidRevision,
            CoreError::Git { .. } => FailureKind::Git,
            _ => FailureKind::Other,
        };
        Self {
            kind,
            message: error.to_string(),
        }
    }
}

/// The changed files of the loaded directory, as git told them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ChangedFilesAnswer {
    /// The changed files that are there: what the tree is narrowed down to. Shared,
    /// so that the filters can tell by it whether the answer is still the same.
    present: Arc<HashSet<PathBuf>>,
    /// What became of each of them.
    changes: HashMap<PathBuf, Change>,
    /// The files that are gone, sorted by path. They have no row in the tree.
    deleted: Vec<PathBuf>,
    /// The number of changed files that are there and that no document embeds
    /// (beyond the size limit, which a scan does not list either): they have no
    /// row and are counted apart.
    left_out: usize,
}

impl ChangedFilesAnswer {
    /// The answer made of the files a plan of the core expects to report for a run
    /// over the changed files: each of them has a change.
    pub fn of(files: impl IntoIterator<Item = ReportedFile>) -> Self {
        let mut answer = Self::default();
        let mut present = HashSet::new();
        for file in files {
            let Some(change) = file.change else { continue };
            if change.kind == ChangeKind::Deleted {
                answer.deleted.push(file.path);
            } else if !file.in_document {
                answer.left_out += 1;
            } else {
                present.insert(file.path.clone());
                answer.changes.insert(file.path, change);
            }
        }
        answer.deleted.sort();
        answer.present = Arc::new(present);
        answer
    }

    /// An answer made of paths and what became of them, for a test.
    #[cfg(test)]
    pub(crate) fn for_test(files: &[(&Path, ChangeKind, Option<&Path>)]) -> Self {
        let mut answer = Self::default();
        let mut present = HashSet::new();
        for (path, kind, renamed_from) in files {
            if *kind == ChangeKind::Deleted {
                answer.deleted.push(path.to_path_buf());
                continue;
            }
            present.insert(path.to_path_buf());
            // `Change` is made by the core alone (it may grow): its serialized form
            // is the way to one from outside.
            let change = serde_json::from_value(serde_json::json!({
                "kind": kind.name(),
                "renamed_from": renamed_from,
            }))
            .expect("a change is read from its serialized form");
            answer.changes.insert(path.to_path_buf(), change);
        }
        answer.deleted.sort();
        answer.present = Arc::new(present);
        answer
    }

    /// The changed files that are there.
    pub(crate) fn present(&self) -> &Arc<HashSet<PathBuf>> {
        &self.present
    }

    /// What became of the file at `path`; `None` if it has not changed (or is gone).
    pub fn change_of(&self, path: &Path) -> Option<&Change> {
        self.changes.get(path)
    }

    /// The files that are gone, sorted by path.
    pub fn deleted(&self) -> &[PathBuf] {
        &self.deleted
    }

    /// How many changed files there are, the ones that are gone and the ones no
    /// document embeds included.
    pub fn len(&self) -> usize {
        self.present.len() + self.deleted.len() + self.left_out
    }

    /// `true` if nothing has changed.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn count(&self, kind: ChangeKind) -> usize {
        self.changes
            .values()
            .filter(|change| change.kind == kind)
            .count()
    }
}

// --- The view ---------------------------------------------------------------------

/// The most files that are gone a snapshot names. A snapshot is sent with every
/// change of the state and has to stay small; the number of them is always sent.
pub const MAX_DELETED_FILES_SHOWN: usize = 50;

/// "Only changed files" as the UI shows it: the settings, whether git is being
/// asked, and its answer in numbers. Part of every snapshot.
#[derive(Serialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct ChangedFilesView {
    pub enabled: bool,
    pub since: String,
    pub include_diff: bool,
    /// `true` while git is being asked.
    pub is_pending: bool,
    /// Why the changed files are not known: there is no repository, git is not
    /// installed, the revision names no commit. `None` if nothing went wrong.
    pub error: Option<ChangedFilesFailure>,
    /// What git answered; `None` while the switch is off, before the first answer
    /// and after a failure.
    pub summary: Option<ChangedFilesSummary>,
}

/// The answer of git in numbers, and the files that are gone by name.
#[derive(Serialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct ChangedFilesSummary {
    pub added: usize,
    pub modified: usize,
    pub renamed: usize,
    pub untracked: usize,
    /// The number of files that are gone.
    pub deleted: usize,
    /// The files that are gone, by their paths below the loaded directory, sorted;
    /// at most [`MAX_DELETED_FILES_SHOWN`] of them.
    pub deleted_files: Vec<String>,
    /// The number of changed files that are there and have no row: no document
    /// embeds them (they are beyond the size limit). Counted in none of the above.
    pub left_out: usize,
}

/// What a row of the tree says about the change of its file.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct RowChange {
    /// `added`, `modified`, `renamed` or `untracked` (`ChangeKind::name` of the
    /// core; a file that is gone has no row).
    pub kind: &'static str,
    /// The path the file had before, below the loaded directory, for a file that
    /// was renamed.
    pub renamed_from: Option<String>,
}

/// `path` as the UI shows a path that is no row: below `root`, written lossily.
fn below_root(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// The view of the changed files of `state`.
pub(crate) fn view(state: &AppState) -> ChangedFilesView {
    let settings = state.changed_files_settings();
    let root = Path::new(&state.current_path);
    let summary = state
        .changed_files_answer()
        .filter(|_| settings.enabled)
        .map(|answer| ChangedFilesSummary {
            added: answer.count(ChangeKind::Added),
            modified: answer.count(ChangeKind::Modified),
            renamed: answer.count(ChangeKind::Renamed),
            untracked: answer.count(ChangeKind::Untracked),
            deleted: answer.deleted.len(),
            deleted_files: answer
                .deleted
                .iter()
                .take(MAX_DELETED_FILES_SHOWN)
                .map(|path| below_root(path, root))
                .collect(),
            left_out: answer.left_out,
        });
    ChangedFilesView {
        enabled: settings.enabled,
        since: settings.since.clone(),
        include_diff: settings.include_diff,
        is_pending: state.is_asking_for_changed_files(),
        error: state.changed_files_error().cloned(),
        summary,
    }
}

/// What the row of the file at `path` says about its change; `None` for a file that
/// has not changed and while the tree is not that of the changed files.
pub(crate) fn row_change(
    answer: &ChangedFilesAnswer,
    root: &Path,
    path: &Path,
) -> Option<RowChange> {
    let change = answer.change_of(path)?;
    Some(RowChange {
        kind: change.kind.name(),
        renamed_from: change
            .renamed_from
            .as_deref()
            .map(|from| below_root(from, root)),
    })
}

// --- The question -----------------------------------------------------------------

/// What git is asked: the changes of one directory.
#[derive(Debug, Clone)]
pub struct ChangeRequest {
    /// The loaded directory.
    pub root: PathBuf,
    /// The ignore patterns of the configuration: what they hide is no part of the
    /// tree, and no changed file of it either.
    pub ignore_patterns: HashSet<String>,
    /// Files beyond this size are not listed by a scan; a changed one is not
    /// embedded.
    pub max_file_size: u64,
    /// Which changes.
    pub changes: ChangedFiles,
    /// Cancelled when nobody waits for the answer any more.
    pub cancellation: CancellationToken,
}

/// The outcome of a question for the changed files.
pub type ChangeOutcome = Result<ChangedFilesAnswer, CoreError>;

/// A trait abstracting the question for the changed files.
pub trait ChangeLister: Send + Sync {
    /// Tells which files of `request.root` have changed. Once the cancellation
    /// token of the request is cancelled the answer is no longer needed.
    fn changed_files(&self, request: ChangeRequest) -> impl Future<Output = ChangeOutcome> + Send;
}

/// Asks the core, which asks git.
#[derive(Clone, Copy)]
pub struct GitChangeLister;

impl ChangeLister for GitChangeLister {
    async fn changed_files(&self, request: ChangeRequest) -> ChangeOutcome {
        // A plan: git is asked and the way to the changed files is walked; no file
        // is read and no diff is fetched. Without a tree the run does not walk the
        // project either.
        let plan = Concat::new(request.root)
            .ignore(request.ignore_patterns)
            .max_file_size(request.max_file_size)
            .binary_markers(true)
            .tree(false)
            .changed(request.changes.with_diff(false))
            .cancel_with(request.cancellation)
            .plan_async()
            .await?;
        Ok(ChangedFilesAnswer::of(plan.expected_files()?))
    }
}

/// Asks for the changed files of the loaded directory with the settings of the
/// state, as a background task, and tells the UI that the question is under way.
/// A question that is still open is superseded.
///
/// Without a loaded directory, and while the switch is off, there is nothing to
/// ask: what a question before has left is cleared, and the UI is told.
///
/// The caller holds the lock on the state and passes it as `state_guard`; `state`
/// is the handle the task keeps. The task is registered with the state, which
/// aborts it when the question is superseded: that ends the work of the core.
pub fn start_changed_files_query<P: EventProxy, L: ChangeLister + 'static>(
    state_guard: &mut AppState,
    proxy: P,
    state: SharedState,
    lister: L,
) {
    let Some(changes) = state_guard
        .changed_files_settings()
        .request()
        .filter(|_| !state_guard.current_path.is_empty())
    else {
        state_guard.clear_changed_files();
        filtering::apply_filters(state_guard);
        send_snapshot(&proxy, state_guard);
        return;
    };
    let token = state_guard.begin_changed_files_query();
    let request = ChangeRequest {
        root: PathBuf::from(&state_guard.current_path),
        ignore_patterns: state_guard.config().ignore_patterns.clone(),
        max_file_size: state_guard.config().max_file_size_bytes(),
        changes,
        cancellation: token.cancellation(),
    };
    send_snapshot(&proxy, state_guard);
    let handle = tokio::spawn(changed_files_task(
        request,
        proxy,
        state,
        lister,
        token.clone(),
    ));
    state_guard.attach_changed_files_task(&token, handle);
}

/// Applies an edit of the settings (see [`SettingsChange`]) and asks git if they
/// ask another question than the ones before. Every call is answered with a
/// snapshot.
pub fn apply_settings<P: EventProxy, L: ChangeLister + 'static>(
    change: impl Into<SettingsChange>,
    proxy: P,
    state: SharedState,
    lister: L,
) {
    let mut state_guard = state.lock();
    // Without a loaded directory there is nothing the settings could apply to;
    // they belong to the directory they were made for.
    if state_guard.current_path.is_empty() {
        send_snapshot(&proxy, &state_guard);
        return;
    }
    let settings = state_guard.changed_files_settings().with(change.into());
    let previous = state_guard.set_changed_files_settings(settings.clone());
    let answered_or_asked =
        state_guard.changed_files_answer().is_some() || state_guard.is_asking_for_changed_files();
    if settings.ask_the_same_as(&previous) && (!settings.enabled || answered_or_asked) {
        // Only the diff has changed (or nothing): git has nothing new to say, and
        // the list is the one it was, so the UI keeps its place in it.
        send_snapshot(&proxy, &state_guard);
        return;
    }
    // Another question shows another list: from its top, as after a filter text.
    state_guard.tree_view.reset();
    start_changed_files_query(&mut state_guard, proxy, state.clone(), lister);
}

/// Asks git and brings its answer into the state, unless the question has been
/// superseded in the meantime (the settings have changed, another directory was
/// opened, the switch is off again).
async fn changed_files_task<P: EventProxy, L: ChangeLister>(
    request: ChangeRequest,
    proxy: P,
    state: SharedState,
    lister: L,
    token: ChangedFilesToken,
) {
    let _guard = QueryGuard {
        state: &state,
        proxy: &proxy,
        token: &token,
    };
    let outcome = lister.changed_files(request).await;

    let mut state_guard = state.lock();
    match outcome {
        Ok(answer) => {
            let changed = answer.len();
            let deleted = answer.deleted().len();
            if !state_guard.finish_changed_files_query(&token, Ok(Arc::new(answer))) {
                tracing::debug!("Discarding an outdated answer about the changed files.");
                return;
            }
            filtering::apply_filters(&mut state_guard);
            auto_expand_for_matches(&mut state_guard);
            state_guard.select_changed_files();
            state_guard.status = StatusNotice::ChangedFiles { changed, deleted };
        }
        Err(error) => {
            let failure = ChangedFilesFailure::of(&error);
            let reason = failure.message.clone();
            if !state_guard.finish_changed_files_query(&token, Err(failure)) {
                tracing::debug!("Discarding the outcome of an outdated question for changes.");
                return;
            }
            tracing::warn!("The changed files could not be told: {error}");
            // The list is shown as it is without the filter: "git failed" must not
            // look like "nothing has changed".
            filtering::apply_filters(&mut state_guard);
            state_guard.status = StatusNotice::ChangedFilesFailed { reason };
        }
    }
    send_snapshot(&proxy, &state_guard);
}

/// Releases the question when its task ends without an answer (a panic), so that
/// the UI does not wait for git for ever.
struct QueryGuard<'a, P: EventProxy> {
    state: &'a SharedState,
    proxy: &'a P,
    token: &'a ChangedFilesToken,
}

impl<P: EventProxy> Drop for QueryGuard<'_, P> {
    fn drop(&mut self) {
        let mut state = self.state.lock();
        let failed = "The question for the changed files ended without an answer.";
        let failure = ChangedFilesFailure {
            kind: FailureKind::Other,
            message: failed.to_string(),
        };
        if state.finish_changed_files_query(self.token, Err(failure)) {
            tracing::error!("{failed}");
            filtering::apply_filters(&mut state);
            send_snapshot(self.proxy, &state);
        }
    }
}

#[cfg(test)]
mod tests;
