//! What has changed in a project: the files a version control system tells apart
//! from the ones it has recorded, and what became of each.
//!
//! Nothing here asks a version control system anything, and nothing here reads a
//! file: this is the vocabulary ([`ChangeKind`], [`Change`]), what a caller asks
//! for ([`ChangedFiles`]), and the answer as the facade works with it
//! ([`ChangeSet`], and the diff of the files a document is to show it for). Who
//! gives the answer is another module (`git`, behind the
//! feature of that name: the only code of the crate that starts a process). The
//! facade knows a source of changes, not git.

use crate::{Boundary, CancellationToken, CoreError};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What became of a file that has changed.
///
/// More kinds may follow: match with a wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum ChangeKind {
    /// The file is new, and the version control system knows it (it was added to
    /// the index, or committed since the revision the changes are told from).
    Added,
    /// The content of the file, or its mode, is another.
    Modified,
    /// The file is gone. It has no content to embed: a run reports it
    /// ([`SkipReason::Deleted`](crate::SkipReason::Deleted)).
    Deleted,
    /// The file has another name ([`Change::renamed_from`] is the one it had); its
    /// content may have changed as well.
    Renamed,
    /// The file is new, and the version control system has not been told about it
    /// (and does not ignore it).
    Untracked,
}

impl ChangeKind {
    /// Every kind, in the order of their declaration.
    pub const ALL: &'static [ChangeKind] = &[
        ChangeKind::Added,
        ChangeKind::Modified,
        ChangeKind::Deleted,
        ChangeKind::Renamed,
        ChangeKind::Untracked,
    ];

    /// The name of the kind: `added`, `modified`, `deleted`, `renamed` or
    /// `untracked`. It is what a document shows and what the feature `serde`
    /// writes.
    pub fn name(self) -> &'static str {
        match self {
            ChangeKind::Added => "added",
            ChangeKind::Modified => "modified",
            ChangeKind::Deleted => "deleted",
            ChangeKind::Renamed => "renamed",
            ChangeKind::Untracked => "untracked",
        }
    }
}

/// The change of a file of a run that was asked for the changed files
/// ([`ReportedFile::change`](crate::ReportedFile::change)). More fields may follow.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Change {
    /// What became of the file.
    pub kind: ChangeKind,
    /// The path the file had before, for [`ChangeKind::Renamed`]: a path of the
    /// project, absolute like the path of the file.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub renamed_from: Option<PathBuf>,
}

/// Which changes a run is asked for (`Concat::changed`, with the feature `git`): the
/// files that differ from a revision of the repository the project lies in. More
/// may follow: begin with [`ChangedFiles::in_working_tree`].
///
/// - [`in_working_tree`](Self::in_working_tree): what differs from the last commit
///   (`HEAD`), staged or not, and the files git has not been told about and does
///   not ignore.
/// - [`since`](Self::since): the same, told from an earlier revision: what was
///   committed since then is a change as well.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ChangedFiles {
    /// The revision the changes are told from: a commit, a tag, a branch, anything
    /// git reads as a commit (`v1.2.0`, `main`, `HEAD~3`). `None`: the last commit.
    ///
    /// The changes are those since the point where the history of the working tree
    /// left that revision (its merge base with `HEAD`): for a tag or a commit the
    /// work is based on, that is the revision itself; for a branch that has moved on
    /// since the work began (`main`), it is what the work has changed, and not what
    /// has happened on the branch meanwhile. That is what a review of the work
    /// looks at (`git diff main...`, plus what is not committed yet).
    pub since: Option<String>,
    /// Whether the document shows how the files have changed, as a unified diff,
    /// beside what they hold now.
    pub diff: bool,
}

impl ChangedFiles {
    /// What has changed in the working tree since the last commit.
    pub fn in_working_tree() -> Self {
        Self::default()
    }

    /// Tells the changes from `revision` instead of the last commit: see
    /// [`since`](Self::since).
    pub fn since(mut self, revision: impl Into<String>) -> Self {
        self.since = Some(revision.into());
        self
    }

    /// Sets [`diff`](Self::diff).
    pub fn with_diff(mut self, diff: bool) -> Self {
        self.diff = diff;
        self
    }
}

/// Where a source of changes may look.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(feature = "git"), allow(dead_code))]
pub(crate) enum KeepWithin<'a> {
    /// Wherever it is led: the run reads what its caller names.
    Anywhere,
    /// The run keeps to its project and reads nothing above it.
    Project,
    /// The run keeps to its project and may read above it inside these
    /// directories.
    Directories(&'a Boundary),
}

/// What a source of changes is asked: the changes of one project, for one run.
// Read by the sources of changes, of which a build without features has none.
#[cfg_attr(not(feature = "git"), allow(dead_code))]
pub(crate) struct ChangeQuery<'a> {
    /// The project directory: absolute, under the name the run shows it by.
    pub root: &'a Path,
    /// Whether the ignore files decide which new files are none of the project's.
    pub ignore_files: bool,
    /// Where the source may look.
    pub keep_within: KeepWithin<'a>,
    /// Cancels the question.
    pub cancel: &'a CancellationToken,
}

/// Answers a [`ChangeQuery`]. Run once, where the run begins.
pub(crate) type ChangeSource =
    Box<dyn FnOnce(&ChangeQuery<'_>) -> Result<Changes, CoreError> + Send>;

/// What a source of changes answers: the changed files, and, if the diff of them
/// was asked for, the way to it. The diff is fetched when a document is built, for
/// the files the document shows it for: a plan has no use for it.
pub(crate) struct Changes {
    /// The changed files.
    pub set: ChangeSet,
    /// Fetches the diff; `None` if none was asked for, or there is nothing the
    /// files could be compared with.
    pub diff: Option<DiffSource>,
}

/// What the diff of changed files is asked for.
// Read by the sources of changes, of which a build without features has none.
#[cfg_attr(not(feature = "git"), allow(dead_code))]
pub(crate) struct DiffQuery<'a> {
    /// The files whose parts are wanted, as the [`ChangeSet`] named them. The
    /// parts of other files are not kept.
    pub wanted: &'a HashSet<PathBuf>,
    /// The most the wanted parts may weigh together, in bytes: beyond it the
    /// question ends with [`CoreError::OutputTooLarge`], and nothing more is read.
    pub limit: u64,
    /// Cancels the question.
    pub cancel: &'a CancellationToken,
}

/// Answers a [`DiffQuery`]: the unified diff of each wanted file that has one, by
/// its path.
pub(crate) type DiffSource =
    Box<dyn FnOnce(&DiffQuery<'_>) -> Result<HashMap<PathBuf, String>, CoreError> + Send>;

/// The changed files of a project, by their paths (absolute, in the order of a
/// document).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ChangeSet {
    files: BTreeMap<PathBuf, Change>,
}

// Made by the sources of changes, of which a build without features has none.
#[cfg_attr(not(feature = "git"), allow(dead_code))]
impl ChangeSet {
    /// No change.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the change of `path`. A file is one change: what is recorded later
    /// replaces what was.
    pub fn insert(&mut self, path: PathBuf, change: Change) {
        self.files.insert(path, change);
    }
}

impl ChangeSet {
    /// The change of `path`, if it has changed.
    pub fn get(&self, path: &Path) -> Option<&Change> {
        self.files.get(path)
    }

    /// The file a source named `named` is `spelled` on disk (in another case, or
    /// with its characters composed otherwise, where the file system takes the
    /// two for one name): its change is that of the file as the disk names it.
    pub fn respell(&mut self, named: &Path, spelled: PathBuf) {
        if let Some(change) = self.files.remove(named) {
            self.files.entry(spelled).or_insert(change);
        }
    }

    /// `true` if `path` has changed and is still there: a file that can be
    /// embedded.
    pub fn has_present(&self, path: &Path) -> bool {
        self.get(path)
            .is_some_and(|change| change.kind != ChangeKind::Deleted)
    }

    /// The changed files that are still there, sorted by path.
    pub fn present(&self) -> impl Iterator<Item = &PathBuf> {
        self.of_kind(|kind| kind != ChangeKind::Deleted)
    }

    /// The files that are gone, sorted by path.
    pub fn deleted(&self) -> impl Iterator<Item = &PathBuf> {
        self.of_kind(|kind| kind == ChangeKind::Deleted)
    }

    fn of_kind(&self, wanted: impl Fn(ChangeKind) -> bool) -> impl Iterator<Item = &PathBuf> {
        self.files
            .iter()
            .filter(move |(_, change)| wanted(change.kind))
            .map(|(path, _)| path)
    }
}

/// A change as a document names it: one entry of its list of changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangeLine {
    /// What became of the file.
    pub kind: ChangeKind,
    /// The path the document shows for the file.
    pub display_path: String,
    /// The path the document shows for the name the file had before, for
    /// [`ChangeKind::Renamed`].
    pub renamed_from: Option<String>,
}

/// What a document says about the changes of its files: the list of them, and how
/// they have changed if that was asked for. Made by a run that was asked for the
/// changed files; see [`GenerationRequest::changes`](crate::GenerationRequest).
/// The diff is fetched when the document is built: the section of a plan has
/// none yet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangesSection {
    /// One entry per changed file, in the order of the document.
    pub(crate) lines: Vec<ChangeLine>,
    /// The unified diff of these files; `None` if the document is to have none.
    pub(crate) diff: Option<String>,
}

impl ChangesSection {
    /// How many changes the document lists.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// `true` if the document lists no change.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(kind: ChangeKind) -> Change {
        Change {
            kind,
            renamed_from: None,
        }
    }

    #[test]
    fn the_kinds_have_names_of_their_own() {
        let names: Vec<&str> = ChangeKind::ALL.iter().map(|kind| kind.name()).collect();
        assert_eq!(
            names,
            ["added", "modified", "deleted", "renamed", "untracked"]
        );
    }

    #[test]
    fn a_request_begins_with_the_working_tree() {
        let request = ChangedFiles::in_working_tree();
        assert_eq!((request.since.as_deref(), request.diff), (None, false));
        let request = request.since("v1").with_diff(true);
        assert_eq!((request.since.as_deref(), request.diff), (Some("v1"), true));
    }

    /// A file that is gone has changed, and is none that can be embedded.
    #[test]
    fn a_set_tells_the_files_that_are_there_from_those_that_are_gone() {
        let mut changes = ChangeSet::new();
        changes.insert("/p/b.txt".into(), file(ChangeKind::Modified));
        changes.insert("/p/a.txt".into(), file(ChangeKind::Deleted));
        changes.insert("/p/c.txt".into(), file(ChangeKind::Untracked));
        // What is recorded later replaces what was.
        changes.insert("/p/d.txt".into(), file(ChangeKind::Deleted));
        changes.insert("/p/d.txt".into(), file(ChangeKind::Untracked));

        let paths = |paths: Vec<&PathBuf>| -> Vec<String> {
            paths
                .into_iter()
                .map(|path| path.display().to_string())
                .collect()
        };
        assert_eq!(
            paths(changes.present().collect()),
            ["/p/b.txt", "/p/c.txt", "/p/d.txt"]
        );
        assert_eq!(paths(changes.deleted().collect()), ["/p/a.txt"]);
        assert!(changes.has_present(Path::new("/p/b.txt")));
        assert!(!changes.has_present(Path::new("/p/a.txt")));
        assert!(!changes.has_present(Path::new("/p/z.txt")));
        assert!(changes.get(Path::new("/p/a.txt")).is_some());

        // A file under the name the disk has for it keeps its change.
        changes.respell(Path::new("/p/b.txt"), "/p/B.txt".into());
        assert!(changes.has_present(Path::new("/p/B.txt")));
        assert!(changes.get(Path::new("/p/b.txt")).is_none());
        changes.respell(Path::new("/p/nothing"), "/p/else".into());
        assert!(changes.get(Path::new("/p/else")).is_none());
    }
}
