//! Provides the functionality for recursively scanning directories.

use crate::boundary::Boundary;
use crate::cancellation::Cancellation;
use crate::confinement::{Entry, Project};
use crate::file_detection::is_text_file;
use crate::ignore_files::{HiddenFromAbove, IgnoreFiles};
use crate::vcs;
use crate::{CancellationToken, CoreError, FileItem, IgnoreRules, DEFAULT_MAX_FILE_SIZE};
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Represents the progress of a directory scan.
///
/// With the feature `serde` it can be serialized and deserialized.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ScanProgress {
    /// How many entries (files and directories) the walk has visited so far.
    pub files_scanned: usize,
    /// How many files were left out so far because they are larger than the size limit.
    pub large_files_skipped: usize,
    /// The entry the walk was at when this report was made.
    pub current_scanning_path: String,
}

/// What a scan has listed ([`DirectoryScanner::scan`]). More fields may follow.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ScanListing {
    /// The files and directories, in the order of the walk.
    pub items: Vec<FileItem>,
    /// Those of the scanner's custom ignore patterns that were active: each of them
    /// decided about at least one entry of this scan.
    pub active_ignore_patterns: HashSet<String>,
    /// The files that are not among the items because they are larger than the size
    /// limit of the scanner, in the order of the walk. Whether they are binary has
    /// not been looked at (`is_binary` is `false`).
    pub too_large: Vec<FileItem>,
    /// The links that are not among the items because they lead out of the project,
    /// in the order of the walk: nothing, unless the scan keeps to its project
    /// ([`DirectoryScanner::with_keep_to_project`]). What they lead to has not been
    /// looked at (`is_binary` is `false`, the size is that of the link).
    pub links_out_of_project: Vec<FileItem>,
    /// The entries that are not among the items because they are neither files nor
    /// directories (a FIFO, a socket, a device, or a link to one), in the order of
    /// the walk: nothing, unless the scan keeps to its project. None of them has
    /// been opened.
    pub special_files: Vec<FileItem>,
    /// The links that are not among the items because they lead to what a version
    /// control system keeps for itself (`.git/config` under another name), in the
    /// order of the walk. No scan lists such a link, as none lists what it leads
    /// to. What they lead to has not been opened (`is_binary` is `false`, the size
    /// is that of the link).
    pub links_into_vcs_metadata: Vec<FileItem>,
    /// The ignore files of the directories above the project that hid entries of
    /// it ([`DirectoryScanner::with_ignore_files`]), sorted by path, each with the
    /// number of entries it hid. Their rules are the ones nobody sees who looks at
    /// the project: a caller can say where a listing that is smaller than
    /// expected, or empty, comes from.
    pub hidden_from_above: Vec<HiddenFromAbove>,
}

/// What a scan that delivers its items in batches has to say at its end
/// ([`DirectoryScanner::scan_in_batches`]). More fields may follow.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ScanSummary {
    /// See [`ScanListing::active_ignore_patterns`].
    pub active_ignore_patterns: HashSet<String>,
    /// See [`ScanListing::too_large`].
    pub too_large: Vec<FileItem>,
    /// See [`ScanListing::links_out_of_project`].
    pub links_out_of_project: Vec<FileItem>,
    /// See [`ScanListing::special_files`].
    pub special_files: Vec<FileItem>,
    /// See [`ScanListing::links_into_vcs_metadata`].
    pub links_into_vcs_metadata: Vec<FileItem>,
    /// See [`ScanListing::hidden_from_above`].
    pub hidden_from_above: Vec<HiddenFromAbove>,
}

pub(crate) const PROGRESS_UPDATE_THROTTLE: Duration = Duration::from_millis(100);

/// Describes which part of a project a scan covers.
///
/// A scan always happens *in the context of a project*: ignore rules (the user's custom
/// patterns as well as the chain of `.gitignore` files) are anchored at the project root,
/// and [`FileItem::depth`] is counted from there. Where the walk starts is a separate
/// matter: a full scan starts at the project root itself, a lazy load starts at one of
/// its subdirectories. Keeping the two apart is what makes a lazily loaded level
/// identical to the same level of a full scan.
///
/// The same holds for a scan of named entries ([`ScanRequest::entries`]): it lists
/// what a full scan lists of them, and visits nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    project_root: PathBuf,
    start_dir: PathBuf,
    /// How many levels below `start_dir` are listed; `None` means all of them.
    max_depth: Option<usize>,
    /// The depth of `start_dir` relative to `project_root`.
    start_depth: usize,
    /// The only entries that are listed, with what lies below them; `None`: every
    /// entry below `start_dir`.
    only: Option<Arc<NamedEntries>>,
}

/// The entries a scan is limited to ([`ScanRequest::entries`]): paths of the
/// project, none of them the root.
#[derive(Debug, PartialEq, Eq)]
struct NamedEntries {
    named: HashSet<PathBuf>,
    /// The directories on the way from the project root to a named entry: walked,
    /// and listed only if they are named themselves or lie below a named entry.
    leading: HashSet<PathBuf>,
}

impl NamedEntries {
    /// `true` if the entry at `path`, `depth` levels below the project root, is
    /// one of the named entries or lies below one.
    fn cover(&self, path: &Path, depth: usize) -> bool {
        path.ancestors()
            .take(depth)
            .any(|at_or_above| self.named.contains(at_or_above))
    }

    /// `true` for the entries the walk has to visit: the named ones, what lies
    /// below them, and the directories that lead to them.
    fn is_on_route(&self, path: &Path, depth: usize) -> bool {
        self.leading.contains(path) || self.cover(path, depth)
    }

    /// `true` for the entries of the walk that are listed. `path` is on the route.
    fn lists(&self, path: &Path, depth: usize) -> bool {
        // All but the few that are on the route only because they lead somewhere.
        !self.leading.contains(path) || self.cover(path, depth)
    }
}

impl ScanRequest {
    /// A scan of the whole project, optionally limited to `max_depth` levels.
    pub fn project(project_root: impl Into<PathBuf>, max_depth: Option<usize>) -> Self {
        let project_root = project_root.into();
        Self {
            start_dir: project_root.clone(),
            project_root,
            max_depth,
            start_depth: 0,
            only: None,
        }
    }

    /// A scan of the entries `paths` name, files or directories of the project at
    /// `project_root`: it lists each of them that a scan of the whole project
    /// lists, and for a directory everything such a scan lists below it. Nothing
    /// else is listed, and nothing else is visited but the directories that lead
    /// to the named entries (they are walked, as the rules of a project are those
    /// of its directories from the root down, and not listed).
    ///
    /// The items are those of the full scan, by construction: an entry the full
    /// scan does not list is not listed here either, be it named or below a named
    /// directory. That is so for an entry an ignore file or a pattern hides, for
    /// one in a directory that is hidden, for what a version control system keeps
    /// for itself, for what lies behind a link to a directory, and for what is not
    /// there. A caller learns that from the listing: the entry is not in it.
    ///
    /// This is for a caller that knows which part of a large project it wants: the
    /// cost is that of the named directories and of the way to them, not that of
    /// the project.
    ///
    /// A path is relative to the project root, or absolute. It has to be one of the
    /// project by the rule of [`directory_level`](Self::directory_level), or the
    /// request is refused. A path that names the project root itself asks for all
    /// of it: the request is then that of [`project`](Self::project).
    pub fn entries<P: Into<PathBuf>>(
        project_root: impl Into<PathBuf>,
        paths: impl IntoIterator<Item = P>,
    ) -> Result<Self, CoreError> {
        let project_root = project_root.into();
        let mut named = HashSet::new();
        let mut leading = HashSet::new();
        for path in paths {
            let (path, depth) = path_below(&project_root, &project_root.join(path.into()))?;
            if depth == 0 {
                return Ok(Self::project(project_root, None));
            }
            leading.extend(
                path.ancestors()
                    .skip(1)
                    .take(depth - 1)
                    .map(Path::to_path_buf),
            );
            named.insert(path);
        }
        Ok(Self {
            only: Some(Arc::new(NamedEntries { named, leading })),
            ..Self::project(project_root, None)
        })
    }

    /// A scan of the direct children of `directory`, which must lie inside
    /// `project_root` (or be the project root itself).
    ///
    /// "Inside" is decided on the path as it is written, without asking the file
    /// system: `directory` has to be the project root followed by names, and
    /// nothing else. A path that starts with the project root and then leaves it
    /// (`/project/../etc`) is refused, however it would resolve; so is one that
    /// merely starts with the same characters (`/project-two`). The directory that
    /// is scanned is the path made of exactly those names, so `.` and doubled
    /// separators, which name no other directory, do not survive either.
    pub fn directory_level(
        project_root: impl Into<PathBuf>,
        directory: impl Into<PathBuf>,
    ) -> Result<Self, CoreError> {
        let project_root = project_root.into();
        let (start_dir, start_depth) = path_below(&project_root, &directory.into())?;
        Ok(Self {
            project_root,
            start_dir,
            max_depth: Some(1),
            start_depth,
            only: None,
        })
    }

    /// The directory that anchors ignore rules and item depths.
    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    /// The directory whose content is listed.
    pub fn start_dir(&self) -> &Path {
        &self.start_dir
    }

    /// The number of levels listed below the start directory (`None`: unlimited).
    pub fn max_depth(&self) -> Option<usize> {
        self.max_depth
    }

    /// The depth limit as the walker needs it: counted from the project root.
    fn max_depth_from_project_root(&self) -> Option<usize> {
        self.max_depth.map(|depth| self.start_depth + depth)
    }

    /// `true` for the entries the walk has to visit: the directories leading from the
    /// project root to the start directory, and everything below the start directory;
    /// of that, for a scan of named entries, what leads to them, they themselves and
    /// what lies below them. `depth` is the depth of the entry below the project root.
    fn is_on_route(&self, path: &Path, depth: usize) -> bool {
        match &self.only {
            None => path.starts_with(&self.start_dir) || self.start_dir.starts_with(path),
            Some(only) => only.is_on_route(path, depth),
        }
    }
}

/// `path` as a path of the project at `project_root`, and its depth below the root:
/// the root followed by the names `path` adds to it, and by nothing else.
///
/// This is the one rule for "inside the project", decided on the path as it is
/// written (see [`ScanRequest::directory_level`]): a path that does not begin with
/// the root is refused ([`CoreError::PathStrip`]), and so is one that leaves it on
/// its way ([`CoreError::OutsideProject`]).
pub(crate) fn path_below(project_root: &Path, path: &Path) -> Result<(PathBuf, usize), CoreError> {
    let mut below = project_root.to_path_buf();
    let mut depth = 0;
    for component in path.strip_prefix(project_root)?.components() {
        match component {
            std::path::Component::Normal(name) => {
                below.push(name);
                depth += 1;
            }
            // `..`, and whatever else is no name.
            _ => {
                return Err(CoreError::OutsideProject {
                    path: path.to_path_buf(),
                })
            }
        }
    }
    Ok((below, depth))
}

/// The first directory on the way from `project_root` down to `path` that is a
/// symbolic link, if there is one. `path` is a path of the project
/// ([`path_below`]); neither the root nor `path` itself is looked at.
///
/// A scan does not follow links, so nothing below a linked directory is part of a
/// project, wherever the link leads. Whoever takes a path of the project that the
/// scan has not listed asks this before reading it.
pub(crate) fn linked_directory_above(project_root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(project_root).ok()?;
    let mut directory = project_root.to_path_buf();
    let mut names = relative.components().peekable();
    while let Some(name) = names.next() {
        if names.peek().is_none() {
            break;
        }
        directory.push(name);
        let is_link = std::fs::symlink_metadata(&directory)
            .is_ok_and(|metadata| metadata.file_type().is_symlink());
        if is_link {
            return Some(directory);
        }
    }
    None
}

/// Scans a directory for files and subdirectories, respecting ignore patterns.
///
/// # What no scan lists
///
/// The entries a version control system keeps its own data under (`.git`, be it a
/// directory or the file of a worktree or a submodule, `.hg`, `.svn`, `.jj`, at
/// any depth) and what lies below them are not listed, and neither is a symbolic
/// link that leads to one of them (`notes.txt -> .git/config`: the same content
/// under another name; [`ScanListing::links_into_vcs_metadata`] names it). They are not part of a
/// project but its history, and they can hold what must not leave the machine
/// (`.git/config` names the remotes, with the credentials somebody wrote into
/// their addresses). This is no ignore rule and cannot be switched off: it holds
/// with [`with_ignore_files(false)`](Self::with_ignore_files) as well, and a
/// pattern that takes such an entry back (`!.git`) does not bring it into the
/// listing. The directory a scan is asked to scan is not looked at this way: a
/// scan of `.git` itself lists what is in it.
#[derive(Debug, Clone)]
pub struct DirectoryScanner {
    ignore_patterns: HashSet<String>,
    /// Whether the ignore files of the project and of the user decide as well.
    respect_ignore_files: bool,
    /// Whether the scan keeps to its project (see [`crate::confinement`]).
    keep_to_project: bool,
    /// Where a scan that keeps to its project may read the ignore files of the
    /// directories above the project.
    parent_ignore_files_within: Option<Boundary>,
    /// A global gitignore in the place of the one of the user, for tests, which
    /// must not depend on the machine they run on. No other build has the field.
    #[cfg(test)]
    global_gitignore: Option<ignore::gitignore::Gitignore>,
    /// Files larger than this many bytes are not listed.
    max_file_size: u64,
    /// The minimum time between two progress reports.
    progress_throttle: Duration,
    /// How the result is cut into batches.
    batch_limits: BatchLimits,
}

/// What has to be looked at to tell whether a listed entry is binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContentKind {
    /// A directory, or something that has no content to read (a socket, a device).
    None,
    /// A regular file: its own content.
    File,
    /// A symbolic link (the walk does not follow links): the content of the file it
    /// points to, which is what the preview, the search and the generation read.
    Link,
}

impl ContentKind {
    /// The kind of an entry with this metadata (of the entry itself, not of the
    /// target of a link).
    fn of(metadata: &std::fs::Metadata) -> Self {
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            Self::Link
        } else if file_type.is_file() {
            Self::File
        } else {
            Self::None
        }
    }
}

/// An entry the walk has listed, together with what has to be looked at to tell
/// whether it is binary (`item.is_binary` is `false` until that has happened).
#[derive(Debug)]
struct ListedEntry {
    item: FileItem,
    kind: ContentKind,
}

/// When the walk closes the batch it is filling and hands it over.
///
/// A batch is the unit in which a scan delivers its result
/// ([`DirectoryScanner::scan_in_batches`]) and at the same time the unit of work of
/// the threads that look at the contents. The count keeps a batch small enough for
/// those threads to start while the walk is still in its first directories and makes
/// handing over cheap; the age makes sure that a slow walk (a network drive) delivers
/// what it has found without waiting for a batch to fill up. The age is watched by a
/// thread of its own ([`hand_over_aged_batches`]), so a batch goes out in time even
/// while the walk is stuck in a single slow directory listing.
#[derive(Debug, Clone, Copy)]
struct BatchLimits {
    max_items: usize,
    max_age: Duration,
}

/// The limits of a scan in production. A walk of a local disk lists some 100,000
/// entries per second, so the count decides there (a few hundred small batches per
/// second, which is what the measurements of [`MAX_CONTENT_THREADS`] were made with).
const BATCH_LIMITS: BatchLimits = BatchLimits {
    max_items: 256,
    max_age: Duration::from_millis(100),
};

/// Tells whether the entry at `path` is binary by the application-wide rule
/// ([`crate::file_detection`]), which `is_text` applies to a path ([`is_text_file`] in
/// production).
///
/// A file that cannot be read is taken as binary, to be on the safe side. A link is
/// judged by the file it points to; a link that leads to no file (broken, or to a
/// directory) has no content and is not binary, like the preview and the generation,
/// which report such an entry as unreadable rather than as binary.
fn is_binary_content(
    path: &Path,
    kind: ContentKind,
    is_text: &impl Fn(&Path) -> io::Result<bool>,
) -> bool {
    let has_content = match kind {
        ContentKind::None => false,
        ContentKind::File => true,
        // `metadata` follows the link.
        ContentKind::Link => std::fs::metadata(path).is_ok_and(|target| target.is_file()),
    };
    has_content && !is_text(path).unwrap_or(false)
}

/// Looks at the content of every entry of `batch` and returns the finished items, in
/// the order of the batch. `None` if the scan was cancelled before the end of the
/// batch: no further file is opened then, and a batch that is not complete is not
/// delivered.
fn classify_batch(
    batch: Vec<ListedEntry>,
    cancellation: Cancellation<'_>,
    is_text: &impl Fn(&Path) -> io::Result<bool>,
) -> Option<Vec<FileItem>> {
    let mut items = Vec::with_capacity(batch.len());
    for ListedEntry { mut item, kind } in batch {
        if cancellation.is_cancelled() {
            return None;
        }
        item.is_binary = is_binary_content(&item.path, kind, is_text);
        items.push(item);
    }
    Some(items)
}

/// Delivers batches that are finished in any order in the order they were handed
/// over: a batch waits here until all the batches before it have been delivered.
///
/// `deliver` is called under a lock, one batch at a time, from whichever thread
/// completes the next batch in line. It should therefore be quick (in production it
/// passes the batch on through a channel).
struct InOrder<'a> {
    deliver: &'a (dyn Fn(Vec<FileItem>) + Sync),
    line: Mutex<Line>,
}

/// The state of [`InOrder`]: the number of the batch that is delivered next, and the
/// finished batches that come after it.
#[derive(Default)]
struct Line {
    next: usize,
    waiting: BTreeMap<usize, Vec<FileItem>>,
}

impl<'a> InOrder<'a> {
    fn new(deliver: &'a (dyn Fn(Vec<FileItem>) + Sync)) -> Self {
        Self {
            deliver,
            line: Mutex::new(Line::default()),
        }
    }

    /// Takes the finished batch with the number `sequence` and delivers every batch
    /// whose turn it is now.
    fn submit(&self, sequence: usize, batch: Vec<FileItem>) {
        let mut line = self
            .line
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        line.waiting.insert(sequence, batch);
        loop {
            let next = line.next;
            let Some(batch) = line.waiting.remove(&next) else {
                break;
            };
            (self.deliver)(batch);
            line.next += 1;
        }
    }
}

/// Runs `produce`, looks at the content of the entries of every batch it hands over
/// while it runs, and passes the finished batches to `on_batch`, in the order they
/// were handed over. Returns the result of `produce` once all of that is done.
///
/// This is the part of a scan that opens files, one per listed file whose extension
/// does not settle the question. Opening a file is slow where a directory listing is
/// fast, in particular the first time, so it is neither done in the walk nor after
/// it: `produce` (the walk) runs on the calling thread, and the threads of
/// [`content_pool`] work off its batches meanwhile, one batch per task.
///
/// Once the scan is cancelled no further file is opened. The batch a thread was
/// working on is then incomplete and is dropped, and with it every batch after it
/// (nothing is delivered out of order). What a cancelled scan has delivered up to
/// then is a correct, if partial, listing.
fn classify_alongside<R>(
    cancellation: Cancellation<'_>,
    is_text: &(impl Fn(&Path) -> io::Result<bool> + Sync),
    on_batch: &(dyn Fn(Vec<FileItem>) + Sync),
    produce: impl FnOnce(&mut (dyn FnMut(Vec<ListedEntry>) + Send)) -> R,
) -> R {
    let in_order = InOrder::new(on_batch);
    // `in_place_scope`: `produce` stays on this thread, only the batches go to the pool.
    match content_pool() {
        Some(pool) => pool.in_place_scope(|scope| {
            hand_over_batches(scope, cancellation, is_text, &in_order, produce)
        }),
        None => rayon::in_place_scope(|scope| {
            hand_over_batches(scope, cancellation, is_text, &in_order, produce)
        }),
    }
}

/// The body of [`classify_alongside`] inside the scope of the thread pool: runs
/// `produce` and spawns a task for every batch it hands over.
fn hand_over_batches<'scope, R>(
    scope: &rayon::Scope<'scope>,
    cancellation: Cancellation<'scope>,
    is_text: &'scope (impl Fn(&Path) -> io::Result<bool> + Sync),
    in_order: &'scope InOrder<'scope>,
    produce: impl FnOnce(&mut (dyn FnMut(Vec<ListedEntry>) + Send)) -> R,
) -> R {
    let mut handed_over = 0;
    produce(&mut |batch| {
        let sequence = handed_over;
        handed_over += 1;
        scope.spawn(move |_| {
            if let Some(items) = classify_batch(batch, cancellation, is_text) {
                in_order.submit(sequence, items);
            }
        });
    })
}

/// The most threads that open files at the same time during a scan.
///
/// Opening files scales with the number of threads only up to a point (the threads
/// get in each other's way inside the file system). Measured on macOS with 16 cores,
/// scanning 26,000 files, of which the walk alone takes 0.14 s:
///
/// | Threads | Content cached | Files opened for the first time |
/// | ------- | -------------- | ------------------------------- |
/// | 1       | 0.50 s         | 1.4 s                           |
/// | 4       | 0.26 s         | 0.70 s                          |
/// | 8       | 0.32 s         | 0.44 s                          |
/// | 16      | 0.48 s         | (not measured)                  |
///
/// 8 is close to the best of both columns. (The figures are from looking at the
/// contents after the walk; doing it alongside the walk takes the walk's share off
/// all of them.)
const MAX_CONTENT_THREADS: usize = 8;

/// The number of threads of [`content_pool`].
fn content_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_CONTENT_THREADS)
}

/// The thread pool the contents are looked at on: [`content_threads`] threads, built
/// when the first scan needs it. `None` if it cannot be built, in which case the
/// work runs on rayon's global pool.
fn content_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(content_threads())
            .thread_name(|index| format!("cfc-scan-content-{index}"))
            .build()
            .map_err(|e| tracing::warn!("No thread pool for the scan: {e}. Using the default."))
            .ok()
    })
    .as_ref()
}

/// The number of threads the contents are actually looked at on: those of
/// [`content_pool`], or of rayon's global pool where that stands in.
#[cfg(test)]
fn content_pool_threads() -> usize {
    content_pool().map_or_else(rayon::current_num_threads, |pool| {
        pool.current_num_threads()
    })
}

/// What a scan loop needs besides the entries of its walk.
struct WalkSettings<'a> {
    /// Entries up to and including this depth (the start directory of the scan and
    /// the directories leading to it) are walked but neither counted nor reported.
    start_depth: usize,
    /// The only entries that are counted and reported, with what lies below them
    /// (what leads to them is walked); `None`: all of them.
    only: Option<Arc<NamedEntries>>,
    /// Files larger than this many bytes are counted as skipped and not reported.
    max_file_size: u64,
    /// The project the scan keeps to; `None` if it lists whatever is there.
    project: Option<Project>,
    /// The project directory of a scan that does not keep to its project, to tell
    /// which of its links lead into the metadata of a version control system (a
    /// scan that keeps to its project is told by `project`). `None`: no link is
    /// looked at.
    links_judged_below: Option<&'a Path>,
    cancellation: Cancellation<'a>,
    /// The minimum time between two progress reports.
    progress_throttle: Duration,
    batch_limits: BatchLimits,
}

/// A scan: turns the entries a walk yields into `FileItem`s and passes them to
/// `on_batch`, batch by batch, in the order of the walk.
///
/// It takes the entries as an iterator rather than walking itself, so the loop
/// (throttling, cancellation, what happens when an entry changes or disappears between
/// being listed and being looked at) can be driven deterministically.
///
/// The walk itself ([`walk_entries`]) is sequential: it defines the order of the
/// result, the progress and where a cancellation stops it, and it does not open a
/// file. Whether the files are binary is found out on other threads while the walk
/// goes on, see [`classify_alongside`]; a batch is delivered when that is known for
/// all of its entries, so every item that leaves the scan is final.
///
/// Returns the entries the walk left out ([`LeftOut`]).
///
/// [`CoreError::WorkerFailed`] if the thread that watches the age of the batches
/// cannot be started; nothing is walked then.
fn stream_walker_results<F>(
    walker: impl Iterator<Item = Result<ignore::DirEntry, ignore::Error>>,
    settings: &WalkSettings,
    progress_callback: F,
    on_batch: &(dyn Fn(Vec<FileItem>) + Sync),
) -> Result<LeftOut, CoreError>
where
    F: FnMut(ScanProgress),
{
    let max_age = settings.batch_limits.max_age;
    classify_alongside(
        settings.cancellation,
        &is_text_file,
        on_batch,
        |hand_over| {
            let open_batch = Mutex::new(OpenBatch::new(settings.batch_limits, hand_over));
            let walk_ended = WalkEnded::default();
            std::thread::scope(|threads| {
                // Signalled when the walk returns, also when it does so by panicking:
                // the scope waits for the thread.
                let _signal = walk_ended.signal_on_drop();
                std::thread::Builder::new()
                    .name("cfc-scan-batch-age".to_string())
                    .spawn_scoped(threads, || {
                        hand_over_aged_batches(&open_batch, max_age, &walk_ended)
                    })
                    .map_err(|error| {
                        CoreError::worker_failed(format!(
                            "no thread could be started to watch the age of the batches: {error}"
                        ))
                    })?;
                Ok(walk_entries(
                    walker,
                    settings,
                    progress_callback,
                    &open_batch,
                ))
            })
        },
    )
}

/// The batch the walk is filling, and where it goes when it is closed. Shared by the
/// walk, which adds the entries, and the thread that watches the age of the batch.
struct OpenBatch<'a> {
    entries: Vec<ListedEntry>,
    /// When the first entry of the batch was added.
    opened: Instant,
    limits: BatchLimits,
    hand_over: &'a mut (dyn FnMut(Vec<ListedEntry>) + Send),
}

impl<'a> OpenBatch<'a> {
    fn new(limits: BatchLimits, hand_over: &'a mut (dyn FnMut(Vec<ListedEntry>) + Send)) -> Self {
        Self {
            entries: Vec::with_capacity(limits.max_items),
            opened: Instant::now(),
            limits,
            hand_over,
        }
    }

    /// Adds an entry; a batch that is full by this is handed over.
    fn push(&mut self, entry: ListedEntry) {
        if self.entries.is_empty() {
            self.opened = Instant::now();
        }
        self.entries.push(entry);
        if self.entries.len() >= self.limits.max_items {
            self.close();
        }
    }

    /// Hands the batch over if it has been open for long enough.
    fn close_if_aged(&mut self) {
        if self.opened.elapsed() >= self.limits.max_age {
            self.close();
        }
    }

    /// Hands over what the batch holds (if anything) and starts the next one.
    fn close(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        let batch = std::mem::replace(&mut self.entries, Vec::with_capacity(self.limits.max_items));
        (self.hand_over)(batch);
    }
}

/// Tells the thread that watches the age of the open batch that the walk has ended.
#[derive(Default)]
struct WalkEnded {
    ended: Mutex<bool>,
    changed: std::sync::Condvar,
}

impl WalkEnded {
    /// A guard that raises the signal when it is dropped.
    fn signal_on_drop(&self) -> impl Drop + '_ {
        struct Signal<'a>(&'a WalkEnded);
        impl Drop for Signal<'_> {
            fn drop(&mut self) {
                *lock(&self.0.ended) = true;
                self.0.changed.notify_all();
            }
        }
        Signal(self)
    }
}

/// Hands over the open batch whenever it has reached `max_age`, until the walk has
/// ended. Runs on a thread of its own beside the walk: the walk can only look at the
/// age of its batch between two entries, and on a slow file system it may wait for a
/// single directory listing for a long time with entries in hand.
///
/// It looks twice per `max_age`, so a batch leaves at most half of that late.
fn hand_over_aged_batches(open_batch: &Mutex<OpenBatch>, max_age: Duration, walk: &WalkEnded) {
    let mut ended = lock(&walk.ended);
    while !*ended {
        ended = walk
            .changed
            .wait_timeout(ended, max_age / 2)
            .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
        if !*ended {
            lock(open_batch).close_if_aged();
        }
    }
}

/// The loop of a scan: lists the entries of `walker` in its order, reports the
/// progress and stops when the scan is cancelled. The entries are added to
/// `open_batch`, which hands them over in batches (see [`BatchLimits`]);
/// `FileItem::is_binary` is left `false` here. Returns the entries that were left
/// out of the batches ([`LeftOut`]).
fn walk_entries<F>(
    walker: impl Iterator<Item = Result<ignore::DirEntry, ignore::Error>>,
    settings: &WalkSettings,
    mut progress_callback: F,
    open_batch: &Mutex<OpenBatch>,
) -> LeftOut
where
    F: FnMut(ScanProgress),
{
    let mut left_out = LeftOut::default();
    // The project directory as the file system resolves it, once a link asks.
    let mut resolved_root: Option<PathBuf> = None;
    let mut files_scanned = 0;
    let mut last_update = Instant::now();

    for result in walker {
        if settings.cancellation.is_cancelled() {
            // What has not been handed over yet is not going to be looked at either.
            return left_out;
        }

        let entry = match result {
            Ok(e) => e,
            // An error here means the walker couldn't process an entry, e.g., due to
            // permissions on a directory it was trying to read. We log it and continue.
            Err(e) => {
                tracing::warn!("Skipping entry due to walker error: {}", e);
                continue;
            }
        };

        // Check for the start directory (and its ancestors) and skip it *before*
        // incrementing the counter. This prevents inflating the scanned count with
        // directories that are not part of the result.
        if entry.depth() <= settings.start_depth {
            continue;
        }
        // Neither are the directories that only lead to a named entry.
        if settings
            .only
            .as_ref()
            .is_some_and(|only| !only.lists(entry.path(), entry.depth()))
        {
            continue;
        }

        // All logic related to counting and progress now happens only for valid entries.
        files_scanned += 1;
        if Instant::now().duration_since(last_update) > settings.progress_throttle {
            tracing::debug!(
                "[SCANNER] Throttling condition met. Invoking progress callback for {} files.",
                files_scanned
            );
            let path_str = entry.path().to_string_lossy().into_owned();
            progress_callback(ScanProgress {
                files_scanned,
                large_files_skipped: left_out.too_large.len(),
                current_scanning_path: path_str,
            });
            last_update = Instant::now();
        }

        let metadata = match entry.metadata() {
            Ok(md) => md,
            // An error here could be a race condition (file deleted during scan) or
            // permissions on a specific file. We log it and continue.
            Err(e) => {
                tracing::warn!(
                    "Skipping entry {} due to metadata error: {}",
                    entry.path().display(),
                    e
                );
                continue;
            }
        };

        let item = FileItem {
            path: entry.path().to_path_buf(),
            is_directory: metadata.is_dir(),
            // Entered once the content has been looked at.
            is_binary: false,
            size: metadata.len(),
            depth: entry.depth(),
            parent: entry.path().parent().map(PathBuf::from),
        };
        if !item.is_directory && item.size > settings.max_file_size {
            left_out.too_large.push(item);
            continue;
        }
        let kind = ContentKind::of(&metadata);
        // Before the entry is handed over: nobody opens what a scan that keeps to
        // its project leaves aside, not even to tell whether it is text.
        if let Some(project) = settings.project.as_ref().filter(|_| !item.is_directory) {
            match project.entry(&item.path, metadata.file_type()) {
                Entry::Ordinary => {}
                Entry::LinkOutOfProject => {
                    left_out.links_out_of_project.push(item);
                    continue;
                }
                Entry::Special => {
                    left_out.special_files.push(item);
                    continue;
                }
                Entry::LinkIntoVcsMetadata => {
                    left_out.links_into_vcs_metadata.push(item);
                    continue;
                }
            }
        } else if let Some(root) = settings
            .links_judged_below
            .filter(|_| metadata.file_type().is_symlink())
        {
            // A link to what no scan lists is not listed either, by any scan. (Few
            // entries are links: the others are not looked at for this.)
            let resolved_root = resolved_root
                .get_or_insert_with(|| root.canonicalize().unwrap_or_else(|_| root.into()));
            if vcs::link_leads_into_metadata(&item.path, resolved_root) {
                left_out.links_into_vcs_metadata.push(item);
                continue;
            }
        }

        lock(open_batch).push(ListedEntry { item, kind });
    }
    lock(open_batch).close();
    left_out
}

/// The entries a walk has visited and not handed over, each kind in the order of
/// the walk.
#[derive(Debug, Default)]
struct LeftOut {
    /// Files larger than the size limit.
    too_large: Vec<FileItem>,
    /// Links that lead out of the project, where the scan keeps to it.
    links_out_of_project: Vec<FileItem>,
    /// What is neither a file nor a directory, where the scan keeps to its project.
    special_files: Vec<FileItem>,
    /// Links to metadata of a version control system.
    links_into_vcs_metadata: Vec<FileItem>,
}

impl DirectoryScanner {
    /// Creates a scanner that skips files above the default size limit
    /// ([`DEFAULT_MAX_FILE_SIZE`]).
    pub fn new(ignore_patterns: HashSet<String>) -> Self {
        Self {
            ignore_patterns,
            respect_ignore_files: true,
            keep_to_project: false,
            parent_ignore_files_within: None,
            #[cfg(test)]
            global_gitignore: None,
            max_file_size: DEFAULT_MAX_FILE_SIZE,
            progress_throttle: PROGRESS_UPDATE_THROTTLE,
            batch_limits: BATCH_LIMITS,
        }
    }

    /// Whether the scan respects ignore files: the `.gitignore` and `.ignore` files
    /// of the project, `.git/info/exclude` and the global gitignore of the user.
    /// `true` by default.
    ///
    /// The ignore files of a project are those git reads for it. Where the project
    /// is a directory below the root of a Git repository (the nearest directory
    /// above it that has a `.git` entry), these are also the `.gitignore` and
    /// `.ignore` files of the directories above it up to that root, and the
    /// `.git/info/exclude` of the repository: `.env` in the `.gitignore` of a
    /// repository hides `backend/.env` in a scan of `backend` as well. No file
    /// above the repository is a rule of the project, and a project in no
    /// repository has no rules above it. The files above decide about the entries
    /// of the project, not about the project itself: the directory a scan is asked
    /// for is scanned, also where the repository ignores it.
    ///
    /// With `false` only the patterns the scanner was created with hide anything:
    /// the scan lists what is on disk, the content of build directories included.
    /// What a version control system keeps for itself (`.git`) is not listed
    /// either way: see [`DirectoryScanner`].
    pub fn with_ignore_files(mut self, respect: bool) -> Self {
        self.respect_ignore_files = respect;
        self
    }

    /// Replaces the size limit: files larger than `max_file_size` bytes are not listed.
    pub fn with_max_file_size(mut self, max_file_size: u64) -> Self {
        self.max_file_size = max_file_size;
        self
    }

    /// Whether the scan keeps to its project. `false` by default: a project is
    /// whatever its directory leads to. With `true` the scan opens nothing but
    /// regular files inside the project directory:
    ///
    /// - A symbolic link that leads out of the project is not listed, and nothing of
    ///   what it leads to is read, not even to tell text from binary; the result
    ///   names it ([`ScanListing::links_out_of_project`]). Where a link leads is
    ///   decided by a [`Boundary`](crate::Boundary) around the project directory:
    ///   step by step, without looking at what lies outside, so that a link out of
    ///   the project is one whether its target exists or not. A link that leads
    ///   into the project stays an entry, and so does one that leads to nothing
    ///   inside it.
    /// - An entry that is neither a file nor a directory (a FIFO, a socket, a
    ///   device, or a link to one) is not listed and not opened; the result names
    ///   it ([`ScanListing::special_files`]).
    /// - Of the ignore files of the project the `.gitignore` and `.ignore` files
    ///   inside it are read, none of them through a link that leads out of it, and
    ///   the `.git/info/exclude` of a repository that begins in it, if that is a
    ///   regular file with no link on the way (not the one of a linked worktree
    ///   or a submodule, which is kept elsewhere). The ignore files of the
    ///   directories above the project are read only if the caller says where
    ///   the scan may read them
    ///   ([`with_parent_ignore_files_within`](Self::with_parent_ignore_files_within)).
    /// - The global gitignore of the user is read, as by every scan: it is the
    ///   user's list, not the project's. Its place is taken from the
    ///   configuration of the user alone (`core.excludesFile` of `~/.gitconfig`
    ///   or `$XDG_CONFIG_HOME/git/config`, else `$XDG_CONFIG_HOME/git/ignore`),
    ///   never from that of a repository, and a path there that is not absolute
    ///   names no file for such a scan.
    ///
    /// - A project root that lies in such metadata, is such a directory or leads
    ///   into one is not scanned: the scan fails with [`CoreError::VcsMetadata`].
    ///   (Any other scan lists what is in a `.git` it is asked for.)
    ///
    /// This is for a caller that reads a project on behalf of somebody who must not
    /// read anything else. It says what is so when the scan passes an entry: it is
    /// no protection against a project that is changed while it is read.
    pub fn with_keep_to_project(mut self, keep: bool) -> Self {
        self.keep_to_project = keep;
        self
    }

    /// Where a scan that keeps to its project
    /// ([`with_keep_to_project`](Self::with_keep_to_project)) may read the ignore
    /// files of the directories above the project: inside the directories of
    /// `readable`, and nowhere else. Not set, such a scan reads no ignore file
    /// above its project. A scan that does not keep to its project reads them as
    /// git does and is not told anything by this.
    ///
    /// This is for a caller that serves a set of directories and scans projects
    /// inside them: a project below the root of its repository is then listed as
    /// git sees it, as far as the repository lies inside what is served. The
    /// `.gitignore` and `.ignore` files of the directories above the project are
    /// read, going up, as long as the directory lies inside `readable` and up to
    /// the root of the repository (a directory with a `.git` entry); each of them
    /// only if it is a regular file inside `readable`, or a link to one.
    ///
    /// Nothing outside `readable` is looked at, not even to learn whether a
    /// repository begins there: what a scan lists must not depend on what lies out
    /// there. So where the root of the repository is not inside `readable`, the
    /// files of every directory between the project and the edge of `readable`
    /// decide; those above the edge do not, whatever git would make of them.
    pub fn with_parent_ignore_files_within(mut self, readable: Boundary) -> Self {
        self.parent_ignore_files_within = Some(readable);
        self
    }

    /// The global gitignore a test gave this scanner; none in every other build.
    fn given_global_gitignore(&self) -> Option<ignore::gitignore::Gitignore> {
        #[cfg(test)]
        {
            self.global_gitignore.clone()
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    /// The global gitignore of a scan that keeps to its project: that of the user
    /// ([`global_gitignore_of_the_user`](crate::ignore_files::global_gitignore_of_the_user)).
    /// In the tests of this crate it is the one a test gave the scanner, and an
    /// empty one otherwise: what a test lists must not depend on what the
    /// machine it runs on hides.
    fn global_gitignore_of_a_kept_scan(&self) -> ignore::gitignore::Gitignore {
        #[cfg(test)]
        {
            self.global_gitignore
                .clone()
                .unwrap_or_else(ignore::gitignore::Gitignore::empty)
        }
        #[cfg(not(test))]
        {
            crate::ignore_files::global_gitignore_of_the_user()
        }
    }

    /// A scanner that takes `global` for the global gitignore of the user, whose
    /// file it does not look at: what a test lists is then the same on every
    /// machine.
    #[cfg(test)]
    pub(crate) fn with_global_gitignore(mut self, global: ignore::gitignore::Gitignore) -> Self {
        self.global_gitignore = Some(global);
        self
    }

    /// A scanner that reports its progress at most every `throttle`.
    #[cfg(test)]
    pub(crate) fn new_with_throttle(ignore_patterns: HashSet<String>, throttle: Duration) -> Self {
        Self {
            progress_throttle: throttle,
            ..Self::new(ignore_patterns)
        }
    }

    /// Performs the scan described by `request` and returns everything it lists at
    /// once ([`ScanListing`]): the items in the order of the walk, and the custom
    /// ignore patterns that were active. This is
    /// [`DirectoryScanner::scan_in_batches`] with the batches collected; see there
    /// for how the scan works and when it fails.
    ///
    /// The call blocks until the scan has ended. A scan that is cancelled (through
    /// `cancel`, from another thread or from `progress_callback`) is no error:
    /// it returns what it had delivered up to then.
    pub fn scan<F>(
        &self,
        request: &ScanRequest,
        cancel: &CancellationToken,
        progress_callback: F,
    ) -> Result<ScanListing, CoreError>
    where
        F: FnMut(ScanProgress),
    {
        let collected = Mutex::new(Vec::new());
        let summary = self.scan_in_batches(request, cancel, progress_callback, |batch| {
            lock(&collected).extend(batch);
        })?;
        let items = collected
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(ScanListing {
            items,
            active_ignore_patterns: summary.active_ignore_patterns,
            too_large: summary.too_large,
            links_out_of_project: summary.links_out_of_project,
            special_files: summary.special_files,
            links_into_vcs_metadata: summary.links_into_vcs_metadata,
            hidden_from_above: summary.hidden_from_above,
        })
    }

    /// Performs the scan described by `request` and delivers what it lists while it
    /// runs: `on_batch` is called with one batch of finished items after the other,
    /// in the order of the walk, every item exactly once. Progress is reported via
    /// `progress_callback`. The result ([`ScanSummary`]) is what the batches do not
    /// say: the custom ignore patterns that were active, and the files that were
    /// left out for their size.
    ///
    /// The call blocks until the scan has ended; no async runtime is involved (with
    /// the feature `tokio` there are `scan_async` and `scan_in_batches_async` for
    /// callers that have one). The walk and `progress_callback` run on the calling
    /// thread. `on_batch` is called from the threads of the scan and holds up the
    /// delivery of the following batches while it runs, so it should only pass the
    /// batch on. How the walk is cut into batches is described at `BatchLimits`.
    /// When the scan returns, none of its work is still running.
    ///
    /// Cancelling `cancel` ends the scan early: the walk stops at its next entry
    /// and no further file is opened. The batches delivered so far are a correct but
    /// partial listing, and the scan returns `Ok` like one that ran to its end. A
    /// panic of one of the callbacks is passed on to the caller.
    ///
    /// The scan fails with [`CoreError::WorkerFailed`] if a thread it needs cannot be
    /// started; nothing has been delivered then. A project root that does not exist
    /// or cannot be read is no error (yet): it lists nothing.
    ///
    /// The scan uses the `ignore` crate for high-performance, gitignore-aware
    /// directory traversal. The custom ignore patterns are applied through
    /// [`IgnoreRules`], which also reports which of them were active.
    ///
    /// The walk always begins at the project root, even when only a subdirectory is
    /// requested: on its way down it visits nothing but the directories leading to the
    /// start directory. That way the `.gitignore` files of all ancestors inside the
    /// project, the anchoring of the custom patterns and the depth of the items are the
    /// same as in a full scan by construction. A start directory that is itself ignored
    /// consequently yields nothing.
    pub fn scan_in_batches<F, B>(
        &self,
        request: &ScanRequest,
        cancel: &CancellationToken,
        progress_callback: F,
        on_batch: B,
    ) -> Result<ScanSummary, CoreError>
    where
        F: FnMut(ScanProgress),
        B: Fn(Vec<FileItem>) + Sync,
    {
        // A scan that keeps to its project lists nothing a version control system
        // keeps for itself: not as an entry, and not as the project.
        if self.keep_to_project && vcs::lies_in_vcs_metadata(request.project_root()) {
            return Err(CoreError::VcsMetadata {
                path: request.project_root().to_path_buf(),
            });
        }
        let mut walker_builder = ignore::WalkBuilder::new(request.project_root());

        let rules = Arc::new(IgnoreRules::new(
            request.project_root(),
            &self.ignore_patterns,
        ));

        let project = self
            .keep_to_project
            .then(|| Project::at(request.project_root()));
        // The walk reads the `.ignore` and `.gitignore` files of the project
        // itself, wherever they are and whatever they are; those above the
        // project and the exclude files of the repositories are read here. A scan
        // that keeps to its project reads all of them here, the ones it may read.
        // Either way they are applied in the filter below ([`IgnoreFiles`]).
        let read_by_the_walk = self.respect_ignore_files && project.is_none();
        let ignore_files = match (&project, self.respect_ignore_files) {
            (_, false) => None,
            (None, true) => Some(IgnoreFiles::beside_the_walk(
                request.project_root(),
                self.given_global_gitignore(),
            )),
            (Some(project), true) => Some(IgnoreFiles::of_project(
                request.project_root(),
                project.clone(),
                self.parent_ignore_files_within.as_ref(),
                self.global_gitignore_of_a_kept_scan(),
            )),
        }
        .map(Arc::new);
        // The filter of the walk takes one of its own; this one tells afterwards
        // what the files above the project have hidden.
        let ignore_files_of_the_scan = ignore_files.clone();

        walker_builder
            .max_depth(request.max_depth_from_project_root())
            .hidden(false)
            // The files above the project are read here: the walk would not stop
            // at the repository ([`IgnoreFiles`]).
            .parents(false)
            .ignore(read_by_the_walk)
            // The global gitignore decides last. Where a file that is read here
            // can take back what it hides, it is read here as well
            // ([`IgnoreFiles::reads_global`]): once, either way.
            .git_global(
                read_by_the_walk
                    && !ignore_files
                        .as_ref()
                        .is_some_and(|files| files.reads_global()),
            )
            .git_ignore(read_by_the_walk)
            // The exclude file in a `.git` directory, in the chain of the walk
            // before the global gitignore. Those the walk does not find (a
            // linked worktree, a submodule) are read here
            // ([`IgnoreFiles::enter`]).
            .git_exclude(read_by_the_walk)
            .require_git(false) // CRITICAL: Don't require a .git repo to exist.
            .follow_links(false);

        // The walk is top-down and does not descend into excluded directories, so
        // asking the rules about each entry on its own is the complete answer. The
        // rules remember which patterns decided, which is the report of active ones.
        let walk_rules = Arc::clone(&rules);
        let settings = WalkSettings {
            start_depth: request.start_depth,
            only: request.only.clone(),
            max_file_size: self.max_file_size,
            links_judged_below: project.is_none().then_some(request.project_root()),
            project,
            cancellation: Cancellation::requested_by(cancel),
            progress_throttle: self.progress_throttle,
            batch_limits: self.batch_limits,
        };
        // The walker keeps its filter for as long as it lives, so the filter gets a
        // request of its own.
        let route = request.clone();
        let max_depth = request.max_depth_from_project_root();
        walker_builder.filter_entry(move |entry| {
            // Stay on the route to the start directory. Entries beside it are not
            // part of this scan, so they must not activate a pattern either.
            if !route.is_on_route(entry.path(), entry.depth()) {
                return false;
            }
            let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
            // The ignore files first, as where the walk reads them: what they hide
            // activates no pattern.
            if ignore_files
                .as_ref()
                .is_some_and(|files| files.ignore(entry.path(), is_dir))
            {
                return false;
            }
            if walk_rules.ignores_entry(entry.path(), is_dir) {
                return false;
            }
            // Last, so that a pattern that names such an entry is reported as
            // active, as it was before the scan knew the names itself.
            if vcs::is_metadata(entry.file_name()) {
                return false;
            }
            // A directory the walk goes on into may be where a repository begins.
            if is_dir && max_depth.is_none_or(|max| entry.depth() < max) {
                if let Some(files) = &ignore_files {
                    files.enter(entry.path());
                }
            }
            true
        });

        let walker = walker_builder.build();

        let left_out = stream_walker_results(walker, &settings, progress_callback, &on_batch)?;
        Ok(ScanSummary {
            active_ignore_patterns: rules.matched_patterns(),
            too_large: left_out.too_large,
            links_out_of_project: left_out.links_out_of_project,
            special_files: left_out.special_files,
            links_into_vcs_metadata: left_out.links_into_vcs_metadata,
            hidden_from_above: ignore_files_of_the_scan
                .map(|files| files.hidden_from_above())
                .unwrap_or_default(),
        })
    }
}

/// Locks `mutex`, whether or not a thread panicked while it held the lock.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The entries of `walker`, with `observe` called on each one right before the scan
    /// loop gets to see it. This is how a test makes something happen at an exact
    /// point of a scan: delete the file that comes up next, raise the cancellation
    /// flag after the fifth entry, let time pass.
    fn observing_each_entry(
        walker: ignore::Walk,
        mut observe: impl FnMut(&ignore::DirEntry),
    ) -> impl Iterator<Item = Result<ignore::DirEntry, ignore::Error>> {
        walker.inspect(move |entry| {
            if let Ok(entry) = entry {
                observe(entry);
            }
        })
    }
    /// The whole result of the scan loop over `walker`, in the order of the walk,
    /// cut into batches by the limits of production.
    fn process_walker_results<F>(
        walker: impl Iterator<Item = Result<ignore::DirEntry, ignore::Error>>,
        start_depth: usize,
        max_file_size: u64,
        cancel: CancellationToken,
        progress_callback: F,
        progress_throttle: Duration,
    ) -> Vec<FileItem>
    where
        F: FnMut(ScanProgress),
    {
        let settings = WalkSettings {
            start_depth,
            only: None,
            max_file_size,
            project: None,
            links_judged_below: None,
            cancellation: Cancellation::requested_by(&cancel),
            progress_throttle,
            batch_limits: BATCH_LIMITS,
        };
        batches_of_walk(walker, &settings, progress_callback).concat()
    }

    /// The batches the scan loop delivers for `walker`, in the order of delivery.
    fn batches_of_walk<F>(
        walker: impl Iterator<Item = Result<ignore::DirEntry, ignore::Error>>,
        settings: &WalkSettings,
        progress_callback: F,
    ) -> Vec<Vec<FileItem>>
    where
        F: FnMut(ScanProgress),
    {
        let batches = Mutex::new(Vec::new());
        stream_walker_results(walker, settings, progress_callback, &|batch| {
            batches.lock().unwrap().push(batch);
        })
        .unwrap();
        batches.into_inner().unwrap()
    }

    use cfc_test_support::setup_test_logging;
    use std::fs;
    use std::panic;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use tempfile::TempDir;

    /// Creates a temporary, realistic file system structure for robust testing.
    fn setup_test_filesystem() -> (TempDir, PathBuf) {
        let temp_dir = tempfile::tempdir().expect("Failed to create temp directory");
        let root = temp_dir.path().to_path_buf();
        fs::create_dir_all(root.join("src/core")).unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join(".gitignore"), b"/target/\n*.log\nnode_modules/").unwrap();
        fs::write(root.join("src/main.rs"), b"fn main() {}").unwrap();
        fs::write(root.join("src/core/scanner.rs"), b"// ...").unwrap();
        fs::write(root.join("debug.log"), b"log data").unwrap();
        fs::create_dir(root.join("node_modules")).unwrap();
        fs::write(root.join("node_modules/some_dep"), b"{}").unwrap();
        // Add a large file to test the size limit skip
        let large_file_path = root.join("large_file.bin");
        let large_file = fs::File::create(&large_file_path).unwrap();
        large_file.set_len(DEFAULT_MAX_FILE_SIZE + 1).unwrap();
        (temp_dir, root)
    }

    /// Verifies the main success path: respecting .gitignore, custom ignores, and large file skips.
    #[test]
    fn test_scan_respects_all_ignore_mechanisms() {
        setup_test_logging();
        let (_temp_dir, root) = setup_test_filesystem();
        let mut custom_ignores = HashSet::new();
        custom_ignores.insert("src/core/".to_string()); // Custom rule

        let scanner = DirectoryScanner::new(custom_ignores);

        let ScanListing { items: files, .. } = scanner
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        let paths: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();

        // Check file that should be present
        assert!(paths.contains(&root.join("src/main.rs")));
        // Check custom ignore rule
        assert!(!paths.contains(&root.join("src/core/scanner.rs")));
        // Check .gitignore rules
        assert!(!paths.iter().any(|p| p.starts_with(root.join("target"))));
        assert!(!paths.contains(&root.join("debug.log")));
        // Check large file skip
        assert!(!paths.contains(&root.join("large_file.bin")));
    }

    /// Verifies that the `max_depth` parameter is correctly honored.
    #[test]
    fn test_max_depth_is_honored() {
        setup_test_logging();
        let (_temp_dir, root) = setup_test_filesystem();
        let scanner = DirectoryScanner::new(HashSet::new());

        let ScanListing { items: files, .. } = scanner
            .scan(
                &ScanRequest::project(&root, Some(1)),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        let paths: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();

        // Check for expected items at depth 1 that are NOT ignored by .gitignore or size
        assert!(paths.contains(&root.join("src")));
        assert!(paths.contains(&root.join(".gitignore")));

        // Check for items that should be IGNORED and thus absent
        assert!(!paths.contains(&root.join("target"))); // Ignored by .gitignore
        assert!(!paths.contains(&root.join("debug.log"))); // Ignored by .gitignore
        assert!(!paths.contains(&root.join("node_modules"))); // Ignored by .gitignore
        assert!(!paths.contains(&root.join("large_file.bin"))); // Skipped due to size

        // Verify that no items have a depth greater than 1
        for file in files {
            assert!(
                file.depth <= 1,
                "Found item with depth > 1: {:?}",
                file.path
            );
        }
    }

    /// Verifies that the scan stops promptly upon cancellation.
    #[test]
    fn test_cancellation_stops_scan() {
        setup_test_logging();
        let (_temp_dir, root) = setup_test_filesystem();
        for i in 0..200 {
            fs::write(root.join(format!("file_{i}.txt")), "data").unwrap();
        }

        let cancel = CancellationToken::new();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let task_cancel = cancel.clone();
        let walker = ignore::WalkBuilder::new(&root).require_git(false).build();

        // A small delay per entry makes sure the cancellation happens mid-scan.
        let walker = observing_each_entry(walker, |_| {
            std::thread::sleep(std::time::Duration::from_millis(1));
        });

        let handle = std::thread::spawn(move || {
            process_walker_results(
                walker,
                0,
                DEFAULT_MAX_FILE_SIZE,
                task_cancel,
                move |progress| {
                    if progress.files_scanned > 20 {
                        let _ = tx.send(());
                    }
                },
                PROGRESS_UPDATE_THROTTLE, // Use standard throttle for this test
            )
        });

        // Wait for the signal that the scan is well underway.
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("No signal: the test timed out, or the scan ended without sending");

        // Now, cancel the operation.
        cancel.cancel();
        let files = handle.join().expect("Scan task panicked");

        // What was delivered are the batches that were complete by then (possibly
        // none), not the whole walk.
        assert!(
            files.len() < 200,
            "Scan should have stopped early, but found {} files",
            files.len()
        );
    }

    /// Verifies that the progress callback is invoked deterministically.
    #[test]
    fn test_progress_callback_is_invoked_deterministically() {
        setup_test_logging();
        // Create an isolated, clean environment for this test.
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        fs::write(root.join("file1.txt"), "data1").unwrap();
        fs::write(root.join("file2.txt"), "data2").unwrap();

        let walker = ignore::WalkBuilder::new(root).build();
        let progress_updates = Arc::new(Mutex::new(Vec::new()));
        let updates_clone = progress_updates.clone();

        let mut entries_seen = 0;
        // The walk yields the root dir first (depth 0), then file1.txt. Sleeping when
        // the *first file* comes up lets the throttle interval pass exactly once.
        let walker = observing_each_entry(walker, move |entry| {
            entries_seen += 1;
            if entry.depth() > 0 && entries_seen == 2 {
                std::thread::sleep(PROGRESS_UPDATE_THROTTLE + Duration::from_millis(10));
            }
        });

        process_walker_results(
            walker,
            0,
            DEFAULT_MAX_FILE_SIZE,
            CancellationToken::new(),
            move |progress| {
                updates_clone.lock().unwrap().push(progress);
            },
            PROGRESS_UPDATE_THROTTLE, // Use standard throttle
        );

        let updates = progress_updates.lock().unwrap();
        assert_eq!(
            updates.len(),
            1,
            "Progress callback should have been called exactly once."
        );
        assert_eq!(updates[0].files_scanned, 1);
    }

    /// Verifies that custom ignore patterns that are used are reported back.
    #[test]
    fn test_active_ignore_patterns_are_reported() {
        setup_test_logging();
        let (_temp_dir, root) = setup_test_filesystem();
        let mut custom_ignores = HashSet::new();
        // Use a pattern that is NOT in the .gitignore to isolate the test's purpose.
        let pattern_to_match = "src/main.rs".to_string();
        let pattern_not_to_match = "*.tmp".to_string();
        custom_ignores.insert(pattern_to_match.clone());
        custom_ignores.insert(pattern_not_to_match.clone());

        let scanner = DirectoryScanner::new(custom_ignores);
        let ScanListing {
            items: files,
            active_ignore_patterns: active_patterns,
            ..
        } = scanner
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        // 1. Check that the pattern was correctly reported as active.
        assert!(
            active_patterns.contains(&pattern_to_match),
            "Expected 'src/main.rs' to be an active pattern."
        );
        assert!(
            !active_patterns.contains(&pattern_not_to_match),
            "Expected '*.tmp' not to be an active pattern."
        );
        assert_eq!(active_patterns.len(), 1);

        // 2. Check that the file matching the active pattern was actually excluded.
        let paths: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        assert!(!paths.contains(&root.join("src/main.rs")));
    }

    /// A negated pattern re-includes what another custom pattern excludes, and both
    /// are reported as active. The scan agrees with [`IgnoreRules::is_ignored`] about
    /// every path, which is what keeps the scan and the local filtering in step.
    #[test]
    fn test_negated_custom_pattern_reincludes_entries() {
        setup_test_logging();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path().to_path_buf();
        fs::create_dir_all(root.join("docs/drafts")).unwrap();
        fs::create_dir_all(root.join("out")).unwrap();
        let all = [
            "docs/a.md",
            "docs/keep.md",
            "docs/drafts/keep.md",
            "notes.md",
            "main.rs",
            "out/keep.md",
        ];
        for path in all {
            fs::write(root.join(path), b"text").unwrap();
        }
        let patterns: HashSet<String> = ["*.md", "!keep.md", "out", "*.unused"]
            .into_iter()
            .map(String::from)
            .collect();

        let ScanListing {
            items: files,
            active_ignore_patterns: active_patterns,
            ..
        } = DirectoryScanner::new(patterns.clone())
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        let listed: HashSet<PathBuf> = files
            .iter()
            .filter(|item| !item.is_directory)
            .map(|item| item.path.clone())
            .collect();
        let expected: HashSet<PathBuf> = ["docs/keep.md", "docs/drafts/keep.md", "main.rs"]
            .into_iter()
            .map(|path| root.join(path))
            .collect();
        assert_eq!(listed, expected);
        assert_eq!(
            active_patterns,
            ["*.md", "!keep.md", "out"]
                .into_iter()
                .map(String::from)
                .collect::<HashSet<_>>()
        );

        let rules = IgnoreRules::new(&root, &patterns);
        for path in all {
            let path = root.join(path);
            assert_eq!(
                rules.is_ignored(&path, false),
                !listed.contains(&path),
                "{path:?}"
            );
        }
    }

    /// Verifies that paths with special characters are handled correctly.
    #[test]
    fn test_scan_with_special_characters_in_paths() {
        setup_test_logging();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let special_dir = root.join("ein Ordner mit Leerzeichen");
        fs::create_dir(&special_dir).unwrap();
        let special_file = special_dir.join("Lösung.rs");
        fs::write(&special_file, "fn solution() {}").unwrap();

        let scanner = DirectoryScanner::new(HashSet::new());
        let ScanListing { items: files, .. } = scanner
            .scan(
                &ScanRequest::project(root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        let paths: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        assert!(paths.contains(&special_file));
        assert!(paths.contains(&special_dir));
    }

    /// Verifies that the scanner runs correctly when no custom ignores are provided.
    #[test]
    fn test_scan_handles_empty_custom_ignores() {
        setup_test_logging();
        let (_temp_dir, root) = setup_test_filesystem();
        let scanner = DirectoryScanner::new(HashSet::new());

        let ScanListing {
            items: files,
            active_ignore_patterns: active_patterns,
            ..
        } = scanner
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        assert!(!files.is_empty());
        assert!(active_patterns.is_empty());
    }

    /// Verifies that an invalid ignore pattern does not crash the scanner.
    #[test]
    fn test_scan_with_invalid_ignore_pattern() {
        setup_test_logging();
        let (_temp_dir, root) = setup_test_filesystem();
        let mut custom_ignores = HashSet::new();
        custom_ignores.insert("[".to_string());

        let scanner = DirectoryScanner::new(custom_ignores);
        let ScanListing {
            items: files,
            active_ignore_patterns: active_patterns,
            ..
        } = scanner
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        assert!(active_patterns.is_empty());
        assert!(!files.is_empty());
    }

    // =========================================================================================
    // SECTION: ROBUSTNESS AND EDGE CASE TESTS (NEW AND CORRECTED)
    // =========================================================================================

    /// This test covers an error during directory iteration. By making a subdirectory
    /// unreadable, we simulate an I/O error that the `ignore::Walk` iterator will yield.
    /// The scanner should gracefully skip this directory and continue scanning others.
    #[test]
    #[cfg(unix)] // Relies on Unix-style permissions.
    fn test_scan_unreadable_directory() {
        use cfc_test_support::running_as_root;
        use std::os::unix::fs::PermissionsExt;

        if running_as_root() {
            eprintln!("Skipping permission-based test because process runs as root (Docker/act).");
            return;
        }
        setup_test_logging();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let unreadable_dir = root.join("unreadable");
        fs::create_dir(&unreadable_dir).unwrap();
        fs::write(unreadable_dir.join("secret.txt"), "cant see me").unwrap();

        let mut perms = fs::metadata(&unreadable_dir).unwrap().permissions();
        perms.set_mode(0o300); // Write/execute only for owner, no read.
        fs::set_permissions(&unreadable_dir, perms.clone()).unwrap();

        let scanner = DirectoryScanner::new(HashSet::new());
        let ScanListing { items: files, .. } = scanner
            .scan(
                &ScanRequest::project(root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        let paths: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        assert!(paths.contains(&unreadable_dir));
        assert!(!paths.contains(&unreadable_dir.join("secret.txt")));

        // Cleanup: restore permissions so the temp dir can be deleted.
        perms.set_mode(0o755);
        fs::set_permissions(&unreadable_dir, perms).unwrap();
    }

    /// Tests that the scanner continues gracefully if it fails to get metadata for a single entry.
    /// This is simulated by deleting a file *during* the scan, a realistic race condition.
    ///
    /// Not on Windows: there the walker hands out the metadata it read together with
    /// the directory listing, so what happens to the file afterwards is not seen.
    #[cfg(not(windows))]
    #[test]
    fn test_scanner_skips_entry_on_metadata_error() {
        setup_test_logging();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let file_ok = root.join("file_ok.txt");
        let file_to_delete = root.join("file_to_delete.txt");
        fs::write(&file_ok, "good data").unwrap();
        fs::write(&file_to_delete, "bad data").unwrap();

        let walker = ignore::WalkBuilder::new(root).build();

        let hook_file_to_delete = file_to_delete.clone();
        let walker = observing_each_entry(walker, move |entry: &ignore::DirEntry| {
            if entry.path() == hook_file_to_delete {
                // Deleting the file here causes the subsequent `entry.metadata()` call to fail.
                fs::remove_file(&hook_file_to_delete).unwrap();
            }
        });

        // The loop is driven directly, with entries that change under its feet.
        let files = process_walker_results(
            walker,
            0,
            DEFAULT_MAX_FILE_SIZE,
            CancellationToken::new(),
            |_| {},
            PROGRESS_UPDATE_THROTTLE,
        );

        let paths: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();

        assert!(
            paths.contains(&file_ok),
            "The readable file should be included."
        );
        assert!(
            !paths.contains(&file_to_delete),
            "The file that was deleted should be skipped."
        );
    }

    /// Provides a targeted test of the cancellation flag, ensuring the walker loop
    /// terminates promptly after the flag is set.
    #[test]
    fn test_cancellation_is_near_immediate() {
        setup_test_logging();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        for i in 0..100 {
            fs::write(root.join(format!("file_{}.txt", i)), "data").unwrap();
        }

        let walker = ignore::WalkBuilder::new(root).build();
        let cancel = CancellationToken::new();
        let files_processed_count = Arc::new(AtomicUsize::new(0));

        let hook_cancel_flag = cancel.clone();
        let hook_files_processed = files_processed_count.clone();

        let walker = observing_each_entry(walker, move |entry: &ignore::DirEntry| {
            if entry.depth() > 0 {
                // Skip counting the root directory itself.
                let count = hook_files_processed.fetch_add(1, Ordering::SeqCst);
                if count == 5 {
                    hook_cancel_flag.cancel();
                }
            }
        });

        let files = process_walker_results(
            walker,
            0,
            DEFAULT_MAX_FILE_SIZE,
            cancel,
            |_| {},
            PROGRESS_UPDATE_THROTTLE,
        );

        // The ignore::Walk iterator might have a small internal buffer, so the stop
        // might not be *exactly* at 5, but it should be very close. A value like 20
        // provides a safe upper bound that is much lower than the total count (100).
        assert!(
            files.len() < 20,
            "Scan should have stopped almost immediately. Processed: {}",
            files.len()
        );
    }

    /// A panic of a callback is not swallowed by the threads of the scan: the caller
    /// gets it, once those threads have ended (the call would not return otherwise).
    /// The throttle is zero, so the callback is called for the first entry.
    #[test]
    fn a_panic_of_the_progress_callback_is_passed_on_to_the_caller() {
        setup_test_logging();
        let (_temp_dir, root) = setup_test_filesystem();
        let scanner = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO);

        let panic = panic::catch_unwind(|| {
            scanner.scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_progress: ScanProgress| panic!("Deliberate panic in callback"),
            )
        })
        .unwrap_err();

        assert_eq!(
            panic.downcast_ref::<&str>(),
            Some(&"Deliberate panic in callback")
        );
    }

    /// The scan runs its walk and reports its progress on the thread of the caller,
    /// so the callback needs neither be shared between threads nor outlive the call.
    #[test]
    fn the_progress_is_reported_on_the_calling_thread() {
        let (_temp_dir, root) = setup_test_filesystem();
        let scanner = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO);
        let caller = std::thread::current().id();
        // Neither `Send` nor `Sync`.
        let reports = std::rc::Rc::new(std::cell::Cell::new(0));

        let ScanListing { items: files, .. } = scanner
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {
                    assert_eq!(std::thread::current().id(), caller);
                    reports.set(reports.get() + 1);
                },
            )
            .unwrap();

        assert!(reports.get() >= files.len(), "{}", reports.get());
    }

    /// The flag can be raised from within the scan: it then returns what it had
    /// delivered, which is less than everything.
    #[test]
    fn a_scan_cancelled_from_its_progress_callback_returns_a_partial_listing() {
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        for i in 0..1000 {
            fs::write(root.join(format!("file_{i:04}.txt")), "data").unwrap();
        }
        let scanner = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO);
        let cancel = CancellationToken::new();

        let ScanListing { items: files, .. } = scanner
            .scan(&ScanRequest::project(root, None), &cancel, |_| {
                cancel.cancel();
            })
            .unwrap();

        assert!(files.len() < 1000, "{}", files.len());
    }

    /// Tests how the scanner handles a file being replaced by a directory mid-scan.
    /// This is a plausible race condition. The scanner should correctly identify the
    /// item as a directory at the time of processing.
    ///
    /// Not on Windows: there the walker hands out the metadata it read together with
    /// the directory listing, so what happens to the file afterwards is not seen.
    #[cfg(not(windows))]
    #[test]
    fn test_scanner_handles_file_being_replaced_by_directory() {
        setup_test_logging();
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let path_to_replace = root.join("race_condition.data");
        fs::write(&path_to_replace, "i will be replaced").unwrap();

        let walker = ignore::WalkBuilder::new(root).build();

        let hook_path_to_replace = path_to_replace.clone();
        let walker = observing_each_entry(walker, move |entry: &ignore::DirEntry| {
            if entry.path() == hook_path_to_replace {
                // This simulates a race condition where the file is replaced by a directory
                // after being discovered by the directory walker.
                fs::remove_file(&hook_path_to_replace).unwrap();
                fs::create_dir(&hook_path_to_replace).unwrap();
            }
        });

        let files = process_walker_results(
            walker,
            0,
            DEFAULT_MAX_FILE_SIZE,
            CancellationToken::new(),
            |_| {},
            PROGRESS_UPDATE_THROTTLE,
        );

        // The scanner should process the item based on what it is when metadata is read.
        assert_eq!(files.len(), 1, "The item should have been processed.");
        let item = &files[0];

        // Assert the *correct* behavior: the scanner identified it as a directory.
        assert!(
            item.is_directory,
            "Item should be classified as a directory."
        );
        assert!(
            !item.is_binary,
            "A directory should not be classified as binary."
        );
    }

    /// A project in which ignore rules of every kind apply *inside* a subdirectory:
    /// the root `.gitignore` (glob and root-anchored rule), a nested `.gitignore` with a
    /// whitelist rule, and a user pattern in the form `add_ignore_path` produces.
    fn setup_project_with_ignored_entries_in_subdirectory() -> (TempDir, PathBuf) {
        let temp_dir = tempfile::tempdir().expect("Failed to create temp directory");
        let root = temp_dir.path().to_path_buf();
        fs::create_dir_all(root.join("src/build_out")).unwrap();
        fs::create_dir_all(root.join("src/generated")).unwrap();
        fs::create_dir_all(root.join("src/core/nested")).unwrap();
        fs::write(root.join(".gitignore"), "*.gen\n/src/build_out/\n").unwrap();
        fs::write(root.join("src/.gitignore"), "!keep.gen\n").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(root.join("src/secret.gen"), "secret").unwrap();
        fs::write(root.join("src/keep.gen"), "kept").unwrap();
        fs::write(root.join("src/build_out/artifact.o"), "obj").unwrap();
        fs::write(root.join("src/generated/bindings.rs"), "// generated").unwrap();
        fs::write(root.join("src/core/lib.rs"), "// lib").unwrap();
        fs::write(root.join("src/core/cache.gen"), "cache").unwrap();
        fs::write(root.join("src/core/nested/deep.rs"), "// deep").unwrap();
        fs::write(root.join("top.gen"), "top").unwrap();
        (temp_dir, root)
    }

    /// The comparable essence of scan results: what was found, as what, and how deep.
    fn summarize(items: impl IntoIterator<Item = FileItem>) -> Vec<(PathBuf, bool, usize)> {
        let mut summary: Vec<_> = items
            .into_iter()
            .map(|item| (item.path, item.is_directory, item.depth))
            .collect();
        summary.sort();
        summary
    }

    /// A lazily loaded directory level must be indistinguishable from the same level of
    /// a full scan: same entries (ignore rules anchored at the project root, parent
    /// `.gitignore` files honoured) and same depth values.
    #[test]
    fn lazy_level_of_subdirectory_equals_same_level_of_full_scan() {
        setup_test_logging();
        let (_temp_dir, root) = setup_project_with_ignored_entries_in_subdirectory();
        let scanner = DirectoryScanner::new(HashSet::from(["/src/generated/".to_string()]));
        let no_cancel = CancellationToken::new;

        let ScanListing { items: full, .. } = scanner
            .scan(&ScanRequest::project(&root, None), &no_cancel(), |_| {})
            .unwrap();

        for (directory, expected_depth) in [(root.join("src"), 2), (root.join("src/core"), 3)] {
            let request = ScanRequest::directory_level(&root, &directory).unwrap();
            let ScanListing { items: lazy, .. } =
                scanner.scan(&request, &no_cancel(), |_| {}).unwrap();

            let expected: Vec<FileItem> = full
                .iter()
                .filter(|item| item.parent.as_deref() == Some(directory.as_path()))
                .cloned()
                .collect();
            assert!(
                !expected.is_empty(),
                "precondition: level must not be empty"
            );
            assert!(lazy.iter().all(|item| item.depth == expected_depth));
            assert_eq!(
                summarize(lazy),
                summarize(expected),
                "lazy level of {directory:?} differs from the full scan"
            );
        }
    }

    /// Spells out the user-visible part of the comparison above for the reported scenario.
    #[test]
    fn lazy_level_hides_entries_ignored_relative_to_project_root() {
        setup_test_logging();
        let (_temp_dir, root) = setup_project_with_ignored_entries_in_subdirectory();
        let pattern = "/src/generated/".to_string();
        let scanner = DirectoryScanner::new(HashSet::from([pattern.clone()]));

        let ScanListing {
            items,
            active_ignore_patterns: active_patterns,
            ..
        } = scanner
            .scan(
                &ScanRequest::directory_level(&root, root.join("src")).unwrap(),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        let names: HashSet<String> = items
            .iter()
            .map(|item| {
                item.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let expected_names: HashSet<String> = [".gitignore", "main.rs", "keep.gen", "core"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(names, expected_names);
        assert_eq!(active_patterns, HashSet::from([pattern]));
    }

    /// Entries beside the route to the start directory are not part of a lazy load, so
    /// they neither show up nor mark a custom pattern as active.
    #[test]
    fn lazy_level_ignores_everything_beside_its_route() {
        setup_test_logging();
        let (_temp_dir, root) = setup_project_with_ignored_entries_in_subdirectory();
        fs::create_dir(root.join("docs")).unwrap();
        fs::write(root.join("docs/readme.md"), "# docs").unwrap();
        let scanner = DirectoryScanner::new(HashSet::from(["docs/".to_string()]));

        let ScanListing {
            items,
            active_ignore_patterns: active_patterns,
            ..
        } = scanner
            .scan(
                &ScanRequest::directory_level(&root, root.join("src/core")).unwrap(),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        assert!(items
            .iter()
            .all(|item| item.parent.as_deref() == Some(root.join("src/core").as_path())));
        assert!(active_patterns.is_empty());
    }

    /// A directory that is ignored itself has no visible content, whichever way it is scanned.
    #[test]
    fn lazy_level_of_ignored_directory_is_empty() {
        setup_test_logging();
        let (_temp_dir, root) = setup_project_with_ignored_entries_in_subdirectory();
        let scanner = DirectoryScanner::new(HashSet::new());

        let ScanListing { items, .. } = scanner
            .scan(
                &ScanRequest::directory_level(&root, root.join("src/build_out")).unwrap(),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

        assert!(items.is_empty());
    }

    #[test]
    fn directory_level_request_rejects_directory_outside_project() {
        let result = ScanRequest::directory_level("/project", "/elsewhere/src");

        assert!(matches!(result, Err(CoreError::PathStrip { .. })));
    }

    /// The request is the boundary: nothing gets past it that is not the project
    /// root followed by names, whatever the path would resolve to on disk.
    #[test]
    fn directory_level_request_rejects_a_path_that_leaves_the_project() {
        for outside in [
            "/project/..",
            "/project/../etc",
            "/project/../project-two/src",
            "/project/src/../../etc",
            "/project/src/..",
            "/project/./../etc",
            "/project//../etc",
            // Back inside in the end, but not a path made of names.
            "/project/src/../src",
            "/project/../project/src",
        ] {
            let result = ScanRequest::directory_level("/project", outside);
            assert!(
                matches!(result, Err(CoreError::OutsideProject { .. })),
                "{outside}: {result:?}"
            );
        }
        // A sibling that starts with the same characters is not inside.
        for sibling in ["/project-two", "/projects/src", "/projec", "/"] {
            let result = ScanRequest::directory_level("/project", sibling);
            assert!(
                matches!(result, Err(CoreError::PathStrip { .. })),
                "{sibling}: {result:?}"
            );
        }
        assert!(ScanRequest::directory_level("/project", "relative/src").is_err());
    }

    /// `.` and doubled or trailing separators name the same directory; what is
    /// scanned is the directory written with its names only.
    #[test]
    fn directory_level_request_is_made_of_the_names_below_the_root() {
        let plain = ScanRequest::directory_level("/project", "/project/src/core").unwrap();
        assert_eq!(plain.start_dir(), Path::new("/project/src/core"));
        for spelling in [
            "/project/./src/core",
            "/project//src///core",
            "/project/src/core/",
            "/project/src/./core/.",
        ] {
            let request = ScanRequest::directory_level("/project", spelling).unwrap();
            assert_eq!(request, plain, "{spelling}");
            // As text, not as a path (which would look past `.` and separators):
            // the root as given, and the names joined the way the platform does.
            assert_eq!(
                request.start_dir().as_os_str(),
                Path::new("/project").join("src").join("core").as_os_str(),
                "{spelling}"
            );
        }
    }

    #[test]
    fn project_request_starts_at_the_project_root() {
        let request = ScanRequest::project("/project", Some(1));

        assert_eq!(request.project_root(), Path::new("/project"));
        assert_eq!(request.start_dir(), Path::new("/project"));
        assert_eq!(request.max_depth(), Some(1));
        assert_eq!(
            ScanRequest::directory_level("/project", "/project").unwrap(),
            request
        );
    }

    /// The ignore files of a project are respected unless the scanner is told not
    /// to; its own patterns decide either way.
    #[test]
    fn ignore_files_are_respected_on_request_only() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_path_buf();
        fs::create_dir_all(root.join("target")).unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        fs::write(root.join(".ignore"), "*.tmp\n").unwrap();
        fs::write(root.join("sub/.gitignore"), "local.txt\n").unwrap();
        fs::write(root.join("target/out.bin"), "built").unwrap();
        fs::write(root.join("a.tmp"), "scratch").unwrap();
        fs::write(root.join("sub/local.txt"), "mine").unwrap();
        fs::write(root.join("sub/kept.txt"), "ours").unwrap();
        fs::write(root.join("notes.log"), "log").unwrap();
        let names = |scanner: DirectoryScanner| {
            let listing = scanner
                .scan(
                    &ScanRequest::project(&root, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            let mut names: Vec<String> = listing
                .items
                .iter()
                .filter(|item| !item.is_directory)
                .map(|item| {
                    let relative = item.path.strip_prefix(&root).unwrap();
                    relative.to_string_lossy().replace('\\', "/")
                })
                .collect();
            names.sort();
            names
        };
        let patterns = || HashSet::from(["*.log".to_string()]);

        assert_eq!(
            names(DirectoryScanner::new(patterns())),
            [".gitignore", ".ignore", "sub/.gitignore", "sub/kept.txt"]
        );
        assert_eq!(
            names(DirectoryScanner::new(patterns()).with_ignore_files(true)),
            names(DirectoryScanner::new(patterns()))
        );
        assert_eq!(
            names(DirectoryScanner::new(patterns()).with_ignore_files(false)),
            [
                ".gitignore",
                ".ignore",
                "a.tmp",
                "sub/.gitignore",
                "sub/kept.txt",
                "sub/local.txt",
                "target/out.bin"
            ]
        );
    }

    /// The size limit is a property of the scanner: the default is the limit of the
    /// core, a custom one decides which files are listed and which count as skipped.
    #[test]
    fn scan_applies_the_configured_file_size_limit() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_path_buf();
        fs::write(root.join("fits.txt"), b"12345").unwrap();
        fs::write(root.join("too_big.txt"), b"123456").unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        let skipped = Arc::new(AtomicUsize::new(0));
        let skipped_by_scan = skipped.clone();

        let ScanListing {
            items: files,
            too_large,
            ..
        } = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO)
            .with_max_file_size(5)
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                move |progress| {
                    skipped_by_scan.fetch_max(progress.large_files_skipped, Ordering::SeqCst);
                },
            )
            .unwrap();

        let mut names: Vec<String> = files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["dir", "fits.txt"], "Directories have no size");
        // What was left out is named, with its size.
        let left_out: Vec<(&Path, u64, usize)> = too_large
            .iter()
            .map(|item| (item.path.as_path(), item.size, item.depth))
            .collect();
        assert_eq!(left_out, [(root.join("too_big.txt").as_path(), 6, 1)]);

        let ScanListing {
            items: default_files,
            too_large,
            ..
        } = DirectoryScanner::new(HashSet::new())
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();
        assert_eq!(default_files.len(), 3);
        assert!(too_large.is_empty());
    }

    // =========================================================================
    // SECTION: Telling binary files from text (after the walk, in parallel)
    // =========================================================================

    /// Scans `root` with the loop of the scanner, in the (sorted) order of the walk.
    fn scan_sorted(root: &Path) -> Vec<FileItem> {
        let walker = ignore::WalkBuilder::new(root)
            .hidden(false)
            .follow_links(false)
            .sort_by_file_path(|a, b| a.cmp(b))
            .build();
        process_walker_results(
            walker,
            0,
            DEFAULT_MAX_FILE_SIZE,
            CancellationToken::new(),
            |_| {},
            PROGRESS_UPDATE_THROTTLE,
        )
    }

    /// Looks at the content of `items` (of the kinds named index by index) the way a
    /// scan does: handed over in batches of the size of production. `items` becomes
    /// what was delivered, which is the whole list unless the scan was cancelled.
    fn classify_content(
        items: &mut Vec<FileItem>,
        kinds: &[ContentKind],
        cancel: &CancellationToken,
        is_text: &(impl Fn(&Path) -> io::Result<bool> + Sync),
    ) {
        let mut entries: Vec<ListedEntry> = std::mem::take(items)
            .into_iter()
            .zip(kinds)
            .map(|(item, kind)| ListedEntry { item, kind: *kind })
            .collect();
        let delivered = Mutex::new(Vec::new());
        classify_alongside(
            Cancellation::requested_by(cancel),
            is_text,
            &|batch| delivered.lock().unwrap().extend(batch),
            |hand_over| {
                while !entries.is_empty() {
                    let rest = entries.split_off(entries.len().min(BATCH_LIMITS.max_items));
                    hand_over(std::mem::replace(&mut entries, rest));
                }
            },
        );
        *items = delivered.into_inner().unwrap();
    }

    fn file_items(count: usize) -> Vec<FileItem> {
        (0..count)
            .map(|i| FileItem {
                path: PathBuf::from(format!("/project/file_{i}.txt")),
                ..Default::default()
            })
            .collect()
    }

    /// The list comes out in the order of the walk, each file with its own verdict,
    /// however the parallel look at the contents is scheduled.
    #[test]
    fn test_classifying_in_parallel_keeps_the_order_of_the_walk() {
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let mut expected = Vec::new();
        for dir in 0..8 {
            let dir_name = format!("dir_{dir}");
            fs::create_dir(root.join(&dir_name)).unwrap();
            expected.push((root.join(&dir_name), false));
            for file in 0..40 {
                // Sorted by name; every third file is binary by content.
                let path = root.join(&dir_name).join(format!("file_{file:02}.dat"));
                let is_binary = file % 3 == 0;
                let content: &[u8] = if is_binary { b"\x00\x01" } else { b"text" };
                fs::write(&path, content).unwrap();
                expected.push((path, is_binary));
            }
        }

        for _ in 0..3 {
            let listed: Vec<(PathBuf, bool)> = scan_sorted(root)
                .into_iter()
                .map(|item| (item.path, item.is_binary))
                .collect();
            assert_eq!(listed, expected);
        }
    }

    /// Only entries with content are looked at, each one exactly once, and what the
    /// rule says is what the item gets. A file that cannot be read counts as binary.
    #[test]
    fn test_classify_content_asks_the_rule_once_per_file() {
        let mut items = file_items(6);
        items[1].is_directory = true;
        let kinds = [
            ContentKind::File,
            ContentKind::None,
            ContentKind::File,
            ContentKind::File,
            ContentKind::None,
            ContentKind::File,
        ];
        let asked = Mutex::new(Vec::new());
        let is_text = |path: &Path| {
            asked.lock().unwrap().push(path.to_path_buf());
            match path.file_name().unwrap().to_str().unwrap() {
                "file_0.txt" => Ok(true),
                "file_2.txt" => Ok(false),
                "file_3.txt" => Err(io::Error::other("permission denied")),
                "file_5.txt" => Ok(true),
                other => panic!("{other} has no content to look at"),
            }
        };

        classify_content(&mut items, &kinds, &CancellationToken::new(), &is_text);

        let verdicts: Vec<bool> = items.iter().map(|item| item.is_binary).collect();
        assert_eq!(verdicts, [false, false, true, true, false, false]);
        let mut asked = asked.into_inner().unwrap();
        asked.sort();
        assert_eq!(
            asked,
            [0, 2, 3, 5].map(|i| PathBuf::from(format!("/project/file_{i}.txt")))
        );
    }

    /// A cancellation stops the look at the contents: files that have not been
    /// started are not opened any more.
    #[test]
    fn test_classify_content_stops_when_the_scan_is_cancelled() {
        const FILES: usize = 20_000;
        let mut items = file_items(FILES);
        let kinds = vec![ContentKind::File; FILES];
        let cancel = CancellationToken::new();
        let asked = AtomicUsize::new(0);
        // The first file that is looked at cancels the scan.
        let is_text = |_: &Path| {
            asked.fetch_add(1, Ordering::SeqCst);
            cancel.cancel();
            Ok(false)
        };

        classify_content(&mut items, &kinds, &cancel, &is_text);

        // Only the files the worker threads had begun with at that moment got through.
        let asked = asked.load(Ordering::SeqCst);
        assert!(
            (1..=content_pool_threads()).contains(&asked),
            "{asked} of {FILES} files were looked at"
        );
        // No batch was complete at that moment, so none was delivered.
        assert!(items.is_empty(), "{} items were delivered", items.len());
    }

    /// The contents are looked at, and the finished batch is delivered, while the walk
    /// is still under way, not after it: the walk below does not end before the first
    /// batch it handed over has been delivered. (If the batch were only worked off
    /// after the walk, the walk would wait in vain and the test would fail.)
    #[test]
    fn test_batches_are_delivered_while_the_walk_goes_on() {
        let (delivered_tx, delivered_rx) = std::sync::mpsc::channel();
        let delivered_tx = Mutex::new(delivered_tx);
        let is_text = |_: &Path| Ok(true);
        let entries: Vec<ListedEntry> = file_items(BATCH_LIMITS.max_items)
            .into_iter()
            .map(|item| ListedEntry {
                item,
                kind: ContentKind::File,
            })
            .collect();

        let delivered_during_the_walk = classify_alongside(
            Cancellation::requested_by(&CancellationToken::new()),
            &is_text,
            &|batch| {
                let _ = delivered_tx.lock().unwrap().send(batch.len());
            },
            |hand_over| {
                hand_over(entries);
                // The walk is not done yet: this is still inside it.
                delivered_rx.recv_timeout(Duration::from_secs(30))
            },
        );

        assert_eq!(delivered_during_the_walk, Ok(BATCH_LIMITS.max_items));
    }

    /// Batches that are finished out of order are delivered in the order they were
    /// handed over: here the first batch is the slowest by far.
    #[test]
    fn test_batches_are_delivered_in_the_order_of_the_walk() {
        const BATCHES: usize = 12;
        let is_text = |path: &Path| {
            if path.starts_with("/batch_0") {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(true)
        };
        let delivered = Mutex::new(Vec::new());

        classify_alongside(
            Cancellation::requested_by(&CancellationToken::new()),
            &is_text,
            &|batch| delivered.lock().unwrap().push(batch[0].path.clone()),
            |hand_over| {
                for batch in 0..BATCHES {
                    hand_over(vec![ListedEntry {
                        item: FileItem {
                            path: PathBuf::from(format!("/batch_{batch}/file.txt")),
                            ..Default::default()
                        },
                        kind: ContentKind::File,
                    }]);
                }
            },
        );

        let expected: Vec<PathBuf> = (0..BATCHES)
            .map(|batch| PathBuf::from(format!("/batch_{batch}/file.txt")))
            .collect();
        assert_eq!(delivered.into_inner().unwrap(), expected);
    }

    fn walk_settings(cancel: &CancellationToken, batch_limits: BatchLimits) -> WalkSettings<'_> {
        WalkSettings {
            start_depth: 0,
            only: None,
            max_file_size: DEFAULT_MAX_FILE_SIZE,
            project: None,
            links_judged_below: None,
            cancellation: Cancellation::requested_by(cancel),
            progress_throttle: PROGRESS_UPDATE_THROTTLE,
            batch_limits,
        }
    }

    fn sorted_walk(root: &Path) -> ignore::Walk {
        ignore::WalkBuilder::new(root)
            .hidden(false)
            .follow_links(false)
            .sort_by_file_path(|a, b| a.cmp(b))
            .build()
    }

    /// A project of `count` files `file_000.txt`, ... in one directory.
    fn flat_project(count: usize) -> TempDir {
        let temp_dir = tempfile::tempdir().unwrap();
        for file in 0..count {
            fs::write(temp_dir.path().join(format!("file_{file:03}.txt")), "text").unwrap();
        }
        temp_dir
    }

    /// The walk closes a batch when it holds the configured number of entries; the
    /// last, incomplete one is not lost. Together the batches are the list, in order.
    #[test]
    fn test_a_walk_is_cut_into_batches_by_count() {
        let project = flat_project(25);
        let cancel = CancellationToken::new();
        let limits = BatchLimits {
            max_items: 10,
            max_age: Duration::from_secs(3600),
        };

        let batches = batches_of_walk(
            sorted_walk(project.path()),
            &walk_settings(&cancel, limits),
            |_| {},
        );

        let sizes: Vec<usize> = batches.iter().map(Vec::len).collect();
        assert_eq!(sizes, [10, 10, 5]);
        let names: Vec<String> = batches
            .concat()
            .iter()
            .map(|item| {
                item.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let expected: Vec<String> = (0..25).map(|file| format!("file_{file:03}.txt")).collect();
        assert_eq!(names, expected);
    }

    /// A batch that has reached the configured age is delivered while the walk is
    /// still waiting for its next entry (a slow directory listing): the walk below
    /// only goes on once the entries it has listed so far have arrived.
    #[test]
    fn test_an_aged_batch_is_delivered_while_the_walk_is_stuck() {
        let project = flat_project(6);
        let cancel = CancellationToken::new();
        let limits = BatchLimits {
            max_items: 1000,
            max_age: Duration::from_millis(20),
        };
        let (delivered_tx, delivered_rx) = std::sync::mpsc::channel();
        let batches = Mutex::new(Vec::new());
        // The walk hangs before its fourth file (the root comes first).
        let mut seen = 0;
        let mut delivered_while_stuck = None;
        let walker = observing_each_entry(sorted_walk(project.path()), |_| {
            seen += 1;
            if seen == 5 {
                delivered_while_stuck = delivered_rx.recv_timeout(Duration::from_secs(30)).ok();
            }
        });

        stream_walker_results(
            walker,
            &walk_settings(&cancel, limits),
            |_| {},
            &|batch: Vec<FileItem>| {
                let _ = delivered_tx.send(batch.len());
                batches.lock().unwrap().push(batch);
            },
        )
        .unwrap();

        assert!(
            delivered_while_stuck.is_some_and(|size| (1..=3).contains(&size)),
            "{delivered_while_stuck:?}"
        );
        assert_eq!(batches.into_inner().unwrap().concat().len(), 6);
    }

    /// A batch that has been open for longer than the configured age is handed over
    /// with what it holds: a slow walk delivers what it has found so far.
    #[test]
    fn test_a_slow_walk_delivers_batches_by_age() {
        let project = flat_project(6);
        let cancel = CancellationToken::new();
        let limits = BatchLimits {
            max_items: 1000,
            max_age: Duration::from_millis(20),
        };
        // The walk takes its time before the fourth file (the root comes first): it
        // goes on only once the batch has been handed over by its age. Waiting for
        // the delivery instead of sleeping keeps a slow machine from merging the
        // two halves.
        let (delivered_tx, delivered_rx) = std::sync::mpsc::channel();
        let batches = Mutex::new(Vec::new());
        let mut seen = 0;
        let walker = observing_each_entry(sorted_walk(project.path()), |_| {
            seen += 1;
            if seen == 5 {
                let _ = delivered_rx.recv_timeout(Duration::from_secs(30));
            }
        });

        stream_walker_results(
            walker,
            &walk_settings(&cancel, limits),
            |_| {},
            &|batch: Vec<FileItem>| {
                let _ = delivered_tx.send(());
                batches.lock().unwrap().push(batch);
            },
        )
        .unwrap();
        let batches = batches.into_inner().unwrap();

        // The pause splits the walk (3 + 3, or further on a machine that stalls
        // elsewhere too). Nothing is lost or reordered.
        assert!(batches.len() >= 2, "{} batch(es)", batches.len());
        assert!(batches.iter().all(|batch| !batch.is_empty()));
        let names: Vec<String> = batches
            .concat()
            .iter()
            .map(|item| {
                item.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let expected: Vec<String> = (0..6).map(|file| format!("file_{file:03}.txt")).collect();
        assert_eq!(names, expected);
    }

    /// What a cancelled scan has delivered is a prefix of the walk, in whole batches.
    #[test]
    fn test_a_cancelled_walk_has_delivered_a_prefix_in_whole_batches() {
        let project = flat_project(25);
        let cancel = CancellationToken::new();
        let limits = BatchLimits {
            max_items: 10,
            max_age: Duration::from_secs(3600),
        };
        let (delivered_tx, delivered_rx) = std::sync::mpsc::channel();
        let batches = Mutex::new(Vec::new());
        // The scan is cancelled when the walk comes to the 16th file, after the first
        // batch has been delivered.
        let mut seen = 0;
        let walker = observing_each_entry(sorted_walk(project.path()), |_| {
            seen += 1;
            if seen == 17 {
                delivered_rx
                    .recv_timeout(Duration::from_secs(30))
                    .expect("the first batch is delivered during the walk");
                cancel.cancel();
            }
        });

        stream_walker_results(
            walker,
            &walk_settings(&cancel, limits),
            |_| {},
            &|batch: Vec<FileItem>| {
                batches.lock().unwrap().push(batch);
                let _ = delivered_tx.send(());
            },
        )
        .unwrap();

        let batches = batches.into_inner().unwrap();
        assert!(
            batches.len() == 1 && batches[0].len() == 10,
            "one whole batch is delivered, the half-filled one is not: {:?}",
            batches.iter().map(Vec::len).collect::<Vec<_>>()
        );
        assert!(batches[0][9].path.ends_with("file_009.txt"));
    }

    /// The scanner delivers every item exactly once and in the order in which
    /// `scan` returns them, and reports the active patterns at the end.
    #[test]
    fn scan_in_batches_delivers_the_result_of_a_scan_piece_by_piece() {
        let (_temp_dir, root) = setup_test_filesystem();
        let patterns = HashSet::from(["*.log".to_string()]);
        let request = ScanRequest::project(&root, None);
        let ScanListing {
            items: expected,
            active_ignore_patterns: expected_patterns,
            ..
        } = DirectoryScanner::new(patterns.clone())
            .scan(&request, &CancellationToken::new(), |_| {})
            .unwrap();
        let mut scanner = DirectoryScanner::new(patterns);
        scanner.batch_limits.max_items = 2;
        let batches = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&batches);

        let active_patterns = scanner
            .scan_in_batches(
                &request,
                &CancellationToken::new(),
                |_| {},
                move |batch| sink.lock().unwrap().push(batch),
            )
            .unwrap()
            .active_ignore_patterns;

        let batches = std::mem::take(&mut *batches.lock().unwrap());
        assert!(batches.len() > 1 && batches.iter().all(|batch| batch.len() <= 2));
        // The walk is not sorted, but two walks of an unchanged tree agree.
        assert_eq!(summarize(batches.concat()), summarize(expected));
        assert_eq!(active_patterns, expected_patterns);
    }

    /// However many batches the entries make up, every entry is delivered exactly
    /// once, in its place and with its own verdict.
    #[test]
    fn test_every_submitted_entry_gets_its_verdict() {
        for count in [
            0,
            1,
            BATCH_LIMITS.max_items - 1,
            BATCH_LIMITS.max_items,
            BATCH_LIMITS.max_items + 1,
            3 * BATCH_LIMITS.max_items + 7,
        ] {
            let mut items = file_items(count);
            let kinds = vec![ContentKind::File; count];
            // Binary: every file with an odd number.
            let is_text = |path: &Path| {
                let name = path.file_stem().unwrap().to_str().unwrap();
                let number: usize = name.trim_start_matches("file_").parse().unwrap();
                Ok(number.is_multiple_of(2))
            };

            classify_content(&mut items, &kinds, &CancellationToken::new(), &is_text);

            let verdicts: Vec<bool> = items.iter().map(|item| item.is_binary).collect();
            let expected: Vec<bool> = (0..count).map(|number| number % 2 == 1).collect();
            assert_eq!(verdicts, expected, "{count} entries");
        }
    }

    #[test]
    fn test_contents_are_looked_at_on_a_bounded_pool() {
        assert!((1..=MAX_CONTENT_THREADS).contains(&content_threads()));
        let pool = content_pool().expect("the pool can be built");
        assert_eq!(pool.current_num_threads(), content_threads());
        // The work does run there.
        let mut items = file_items(1);
        let is_text = |_: &Path| {
            let thread = std::thread::current();
            assert!(thread.name().unwrap().starts_with("cfc-scan-content-"));
            Ok(true)
        };
        classify_content(
            &mut items,
            &[ContentKind::File],
            &CancellationToken::new(),
            &is_text,
        );
    }

    #[test]
    fn test_classify_content_does_nothing_for_a_scan_cancelled_during_the_walk() {
        let mut items = file_items(100);
        let kinds = vec![ContentKind::File; 100];
        let is_text = |path: &Path| -> io::Result<bool> { panic!("{path:?} was looked at") };

        classify_content(
            &mut items,
            &kinds,
            &CancellationToken::cancelled(),
            &is_text,
        );

        assert!(items.iter().all(|item| !item.is_binary));
    }

    /// A symbolic link is judged by the file it points to, which is what the preview,
    /// the search and the generation read. A link without a file behind it has no
    /// content: it is not binary.
    #[cfg(unix)]
    #[test]
    fn test_symbolic_links_are_classified_by_their_target() {
        use std::os::unix::fs::symlink;

        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("text"), "plain text").unwrap();
        fs::write(outside.path().join("binary"), b"\x00\x01\x02").unwrap();
        fs::create_dir(outside.path().join("directory")).unwrap();

        symlink(outside.path().join("text"), root.join("to_text")).unwrap();
        symlink(outside.path().join("binary"), root.join("to_binary")).unwrap();
        symlink(outside.path().join("text"), root.join("to_text.png")).unwrap();
        symlink(outside.path().join("directory"), root.join("to_directory")).unwrap();
        symlink(outside.path().join("missing"), root.join("broken")).unwrap();
        symlink(root.join("loop"), root.join("loop")).unwrap();

        let verdicts: Vec<(String, bool, bool)> = scan_sorted(root)
            .into_iter()
            .map(|item| {
                let name = item.path.file_name().unwrap().to_str().unwrap().to_string();
                (name, item.is_directory, item.is_binary)
            })
            .collect();

        assert_eq!(
            verdicts,
            [
                ("broken".to_string(), false, false),
                ("loop".to_string(), false, false),
                ("to_binary".to_string(), false, true),
                ("to_directory".to_string(), false, false),
                ("to_text".to_string(), false, false),
                // The extension of the listed name counts, as for a regular file.
                ("to_text.png".to_string(), false, true),
            ]
        );
    }

    /// The scan and the preview agree about a linked file as about any other.
    #[cfg(unix)]
    #[test]
    fn test_scan_and_preview_agree_on_linked_files() {
        use crate::FileHandler;
        use std::os::unix::fs::symlink;

        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("text"), "plain text").unwrap();
        fs::write(outside.path().join("binary"), b"\x00\x01\x02").unwrap();
        symlink(outside.path().join("text"), root.join("to_text")).unwrap();
        symlink(outside.path().join("binary"), root.join("to_binary")).unwrap();

        for item in scan_sorted(root) {
            let preview = FileHandler::get_file_preview(&item.path, 10).unwrap();
            assert_eq!(
                preview == "[BINARY FILE]",
                item.is_binary,
                "{:?}",
                item.path
            );
        }
    }

    /// A scanner that keeps to its project lists no link that leads out of it and
    /// opens nothing behind one; it names them instead. Links into the project and
    /// links that lead nowhere are entries as before. The default follows every
    /// link, as the test above says.
    #[cfg(unix)]
    #[test]
    fn links_that_lead_out_of_the_project_are_left_aside_on_request() {
        use std::os::unix::fs::symlink;

        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path().join("project");
        fs::create_dir_all(root.join("sub")).unwrap();
        let outside = temp_dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("binary"), b"\x00\x01\x02").unwrap();
        fs::write(root.join("text"), "plain text").unwrap();

        symlink(outside.join("binary"), root.join("to_binary")).unwrap();
        symlink(&outside, root.join("to_directory")).unwrap();
        // Out of the project by a relative path, and by way of another link.
        symlink("../../outside/binary", root.join("sub/relative")).unwrap();
        symlink("../to_binary", root.join("sub/hop")).unwrap();
        symlink("../text", root.join("sub/inside")).unwrap();
        // To nothing: inside the project, outside of it (directly, behind a
        // directory that is a link, and by way of another link), and to itself.
        symlink("missing", root.join("broken")).unwrap();
        symlink(outside.join("missing"), root.join("broken_out")).unwrap();
        symlink("../to_directory/missing", root.join("sub/broken_behind")).unwrap();
        symlink("../broken_out", root.join("sub/broken_hop")).unwrap();
        symlink(root.join("loop"), root.join("loop")).unwrap();

        let scan = |scanner: DirectoryScanner| {
            let listing = scanner
                .scan(
                    &ScanRequest::project(&root, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            let names = |items: &[FileItem]| {
                let mut names: Vec<(String, bool)> = items
                    .iter()
                    .map(|item| {
                        let name = item.path.strip_prefix(&root).unwrap();
                        (name.to_str().unwrap().to_string(), item.is_binary)
                    })
                    .collect();
                names.sort();
                names
            };
            (names(&listing.items), names(&listing.links_out_of_project))
        };
        let entry = |name: &str, is_binary: bool| (name.to_string(), is_binary);

        let (items, left_aside) = scan(DirectoryScanner::new(HashSet::new()));
        assert_eq!(items.len(), 12);
        assert!(items.contains(&entry("to_binary", true)));
        assert!(left_aside.is_empty());

        let (items, left_aside) =
            scan(DirectoryScanner::new(HashSet::new()).with_keep_to_project(true));
        assert_eq!(
            items,
            [
                entry("broken", false),
                entry("loop", false),
                entry("sub", false),
                entry("sub/inside", false),
                entry("text", false),
            ]
        );
        // What they lead to was not looked at: none of them is known to be binary.
        // A link out of the project is one whether there is something at its end
        // or not.
        assert_eq!(
            left_aside,
            [
                entry("broken_out", false),
                entry("sub/broken_behind", false),
                entry("sub/broken_hop", false),
                entry("sub/hop", false),
                entry("sub/relative", false),
                entry("to_binary", false),
                entry("to_directory", false),
            ]
        );

        // The answer does not change when the target appears.
        fs::write(outside.join("missing"), "now it is there").unwrap();
        let (again, left_aside_again) =
            scan(DirectoryScanner::new(HashSet::new()).with_keep_to_project(true));
        assert_eq!((again, left_aside_again), (items, left_aside));
    }

    /// The boundary is the root as the file system resolves it, so a project that
    /// is scanned through a link keeps its own links.
    #[cfg(unix)]
    #[test]
    fn the_project_of_a_linked_root_is_the_directory_behind_the_link() {
        use std::os::unix::fs::symlink;

        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path().join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("text"), "plain text").unwrap();
        fs::write(temp_dir.path().join("beside"), "not of the project").unwrap();
        symlink(root.join("text"), root.join("inside")).unwrap();
        symlink(temp_dir.path().join("beside"), root.join("outside")).unwrap();
        let link = temp_dir.path().join("link");
        symlink(&root, &link).unwrap();

        let project = Project::at(&link);
        assert_eq!(project.named_entry(&link.join("inside")), Entry::Ordinary);
        assert_eq!(
            project.named_entry(&link.join("outside")),
            Entry::LinkOutOfProject
        );
        // No link, nothing that leads anywhere.
        assert_eq!(project.named_entry(&link.join("text")), Entry::Ordinary);
        assert_eq!(project.named_entry(&link.join("missing")), Entry::Ordinary);
        // A link that leads to nothing: where it would lead decides.
        symlink("not-there", root.join("broken")).unwrap();
        symlink("../not-there", root.join("broken-out")).unwrap();
        assert_eq!(project.named_entry(&link.join("broken")), Entry::Ordinary);
        assert_eq!(
            project.named_entry(&link.join("broken-out")),
            Entry::LinkOutOfProject
        );
        // In a circle: nowhere, so not out of the project either.
        symlink("circle", root.join("circle")).unwrap();
        assert_eq!(project.named_entry(&link.join("circle")), Entry::Ordinary);
        // A root that is not there has nothing inside it.
        let nowhere = Project::at(&temp_dir.path().join("missing"));
        assert_eq!(
            nowhere.named_entry(&link.join("inside")),
            Entry::LinkOutOfProject
        );
    }

    // =========================================================================
    // SECTION: What a version control system keeps for itself
    // =========================================================================

    /// The paths of the items of a scan of `root` by `scanner`, below the root,
    /// with `/`, sorted.
    fn listed_names(scanner: &DirectoryScanner, root: &Path) -> Vec<String> {
        let listing = scanner
            .scan(
                &ScanRequest::project(root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();
        let mut names: Vec<String> = listing
            .items
            .iter()
            .map(|item| {
                let relative = item.path.strip_prefix(root).unwrap();
                relative.to_string_lossy().replace('\\', "/")
            })
            .collect();
        names.sort();
        names
    }

    fn write_file(root: &Path, file: &str, content: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A repository as `git init` leaves it, with a worktree-like directory (whose
    /// `.git` is a file) and the directories of other version control systems.
    fn project_with_vcs_metadata() -> (TempDir, PathBuf) {
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path().join("project");
        for (file, content) in [
            (
                ".git/config",
                "[remote \"origin\"]\n\turl = https://user:token@example.com/x.git\n",
            ),
            (".git/HEAD", "ref: refs/heads/main\n"),
            (".git/hooks/pre-commit.sample", "#!/bin/sh\n"),
            (".git/info/exclude", "# nothing\n"),
            (".gitignore", "*.log\n"),
            (".gitattributes", "* text=auto\n"),
            (".github/workflows/ci.yml", "on: push\n"),
            ("src/main.rs", "fn main() {}\n"),
            ("vendor/module/.git", "gitdir: ../../.git/modules/module\n"),
            ("vendor/module/lib.rs", "// lib\n"),
            (
                "legacy/.hg/hgrc",
                "[paths]\ndefault = https://user:token@example.com/hg\n",
            ),
            ("legacy/.svn/wc.db", "db\n"),
            ("legacy/.jj/repo/store/git/config", "[core]\n"),
            ("legacy/code.py", "pass\n"),
        ] {
            write_file(&root, file, content);
        }
        (temp_dir, root)
    }

    const PROJECT_WITHOUT_ITS_VCS_METADATA: [&str; 12] = [
        ".gitattributes",
        ".github",
        ".github/workflows",
        ".github/workflows/ci.yml",
        ".gitignore",
        "legacy",
        "legacy/code.py",
        "src",
        "src/main.rs",
        "vendor",
        "vendor/module",
        "vendor/module/lib.rs",
    ];

    /// `.git` (a directory, or the file of a worktree or a submodule), `.hg`,
    /// `.svn` and `.jj` are not listed, at any depth, and nothing below them:
    /// whether the ignore files are read or not, and whoever reads them.
    #[test]
    fn what_a_version_control_system_keeps_for_itself_is_never_listed() {
        let (_temp_dir, root) = project_with_vcs_metadata();
        let scanner = || DirectoryScanner::new(HashSet::new());
        for scanner in [
            scanner(),
            scanner().with_ignore_files(false),
            scanner().with_keep_to_project(true),
            scanner()
                .with_keep_to_project(true)
                .with_ignore_files(false),
        ] {
            assert_eq!(
                listed_names(&scanner, &root),
                PROJECT_WITHOUT_ITS_VCS_METADATA,
                "{scanner:?}"
            );
        }
    }

    /// It is no ignore rule: a pattern cannot take such an entry back. A pattern
    /// that names one is reported as active, as before the scan knew the names.
    #[test]
    fn no_pattern_brings_vcs_metadata_into_a_listing() {
        let (_temp_dir, root) = project_with_vcs_metadata();
        let patterns = |patterns: &[&str]| -> HashSet<String> {
            patterns.iter().map(|pattern| pattern.to_string()).collect()
        };
        for taking_back in [
            patterns(&["!.git"]),
            patterns(&["!.git", "!.git/**", "!.hg", "!.svn", "!.jj"]),
        ] {
            for ignore_files in [true, false] {
                let scanner =
                    DirectoryScanner::new(taking_back.clone()).with_ignore_files(ignore_files);
                assert_eq!(
                    listed_names(&scanner, &root),
                    PROJECT_WITHOUT_ITS_VCS_METADATA
                );
            }
        }

        let listing = DirectoryScanner::new(patterns(&[".git", "*.nothing"]))
            .scan(
                &ScanRequest::project(&root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();
        assert_eq!(listing.active_ignore_patterns, patterns(&[".git"]));
    }

    /// The directory a scan is asked for is the project, whatever it is called:
    /// the names decide about the entries of a scan, not about its root.
    #[test]
    fn a_scan_of_vcs_metadata_itself_lists_it() {
        let (_temp_dir, root) = project_with_vcs_metadata();
        assert_eq!(
            listed_names(&DirectoryScanner::new(HashSet::new()), &root.join(".git")),
            [
                "HEAD",
                "config",
                "hooks",
                "hooks/pre-commit.sample",
                "info",
                "info/exclude"
            ]
        );
    }

    /// A level that is loaded on its own (as the application does when a directory
    /// is expanded) is the level of the full scan.
    #[test]
    fn a_directory_level_has_no_vcs_metadata_either() {
        let (_temp_dir, root) = project_with_vcs_metadata();
        let level = |directory: &str| {
            let listing = DirectoryScanner::new(HashSet::new())
                .scan(
                    &ScanRequest::directory_level(&root, root.join(directory)).unwrap(),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            let mut names: Vec<String> = listing
                .items
                .iter()
                .map(|item| {
                    item.path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            names.sort();
            names
        };
        assert_eq!(level("legacy"), ["code.py"]);
        assert_eq!(level("vendor/module"), ["lib.rs"]);
        // What is not listed has no levels.
        assert_eq!(level(".git"), [] as [&str; 0]);
        assert_eq!(level(".git/hooks"), [] as [&str; 0]);
    }

    // =========================================================================
    // SECTION: A scan of named entries
    // =========================================================================

    /// A project with everything a scan decides about: ignore files at several
    /// levels, a custom pattern, a file beyond the size limit, metadata of a
    /// version control system and, where there are links, a linked directory.
    fn project_for_named_scans() -> (TempDir, PathBuf) {
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path().join("project");
        for (file, content) in [
            (".gitignore", "target/\n*.log\n"),
            (".git/config", "[core]\n"),
            ("README.md", "# readme\n"),
            ("build.log", "log\n"),
            ("src/main.rs", "fn main() {}\n"),
            ("src/lib.rs", "pub fn lib() {}\n"),
            ("src/.gitignore", "generated/\n!keep.log\n"),
            ("src/keep.log", "kept\n"),
            ("src/trace.log", "hidden\n"),
            ("src/core/a.rs", "// a\n"),
            ("src/core/deep/b.rs", "// b\n"),
            (
                "src/core/deep/big.txt",
                "0123456789ABCDEF0123456789ABCDEF\n",
            ),
            ("src/core/notes.custom", "custom\n"),
            ("src/generated/code.rs", "// generated\n"),
            ("target/debug/out.bin", "bin\n"),
            ("docs/guide.md", "# guide\n"),
            ("docs/api/index.md", "# api\n"),
            ("empty/.keep-out.log", "hidden\n"),
        ] {
            write_file(&root, file, content);
        }
        fs::create_dir_all(root.join("hollow")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("docs", root.join("linked-docs")).unwrap();
        (temp_dir, root)
    }

    fn scanner_for_named_scans() -> DirectoryScanner {
        DirectoryScanner::new(HashSet::from(["*.custom".to_string()])).with_max_file_size(25)
    }

    /// Everything an item says, to compare items by.
    type Listed = (PathBuf, bool, bool, u64, usize, Option<PathBuf>);

    /// What a scan by `request` lists and leaves out, by path, sorted.
    fn outcome(scanner: &DirectoryScanner, request: &ScanRequest) -> (Vec<Listed>, Vec<PathBuf>) {
        let listing = scanner
            .scan(request, &CancellationToken::new(), |_| {})
            .unwrap();
        let mut items: Vec<Listed> = listing
            .items
            .into_iter()
            .map(|item| {
                (
                    item.path,
                    item.is_directory,
                    item.is_binary,
                    item.size,
                    item.depth,
                    item.parent,
                )
            })
            .collect();
        items.sort();
        let mut too_large: Vec<PathBuf> = listing
            .too_large
            .into_iter()
            .map(|item| item.path)
            .collect();
        too_large.sort();
        (items, too_large)
    }

    /// A scan of named entries lists what the scan of the project lists of them
    /// and below them, item for item, whatever is named: files, directories, what
    /// is hidden, what is not there, entries inside one another.
    #[test]
    fn a_scan_of_named_entries_is_that_part_of_the_scan_of_the_project() {
        let (_temp_dir, root) = project_for_named_scans();
        let selections: &[&[&str]] = &[
            &["src"],
            &["src/main.rs"],
            &["src/core", "docs/guide.md"],
            &["src/core/deep/b.rs", "src/core/deep/big.txt", "README.md"],
            &["src", "src/core", "src/core/a.rs"],
            &["src/core/deep", "src"],
            &["docs", "hollow", "empty"],
            // What a scan does not list: hidden by an ignore file, in a hidden
            // directory, hidden by a pattern, of a version control system, not
            // there, and what lies behind a link to a directory.
            &["target", "build.log", "src/trace.log", "src/keep.log"],
            &[
                "target/debug/out.bin",
                "src/generated",
                "src/generated/code.rs",
            ],
            &[
                "src/core/notes.custom",
                ".git",
                ".git/config",
                "missing",
                "missing/x",
            ],
            &["linked-docs", "linked-docs/guide.md"],
            &[],
        ];
        for keep_to_project in [false, true] {
            let scanner = scanner_for_named_scans().with_keep_to_project(keep_to_project);
            let (all, all_too_large) = outcome(&scanner, &ScanRequest::project(&root, None));
            for selection in selections {
                let named: Vec<PathBuf> = selection.iter().map(|name| root.join(name)).collect();
                let is_named = |path: &Path| named.iter().any(|named| path.starts_with(named));
                let expected: Vec<Listed> = all
                    .iter()
                    .filter(|item| is_named(&item.0))
                    .cloned()
                    .collect();
                let expected_too_large: Vec<PathBuf> = all_too_large
                    .iter()
                    .filter(|path| is_named(path))
                    .cloned()
                    .collect();

                // Relative to the root or absolute: a path of the project.
                let request = ScanRequest::entries(&root, selection.iter().copied()).unwrap();
                assert_eq!(request, ScanRequest::entries(&root, &named).unwrap());
                let (items, too_large) = outcome(&scanner, &request);
                assert_eq!(items, expected, "{selection:?}");
                assert_eq!(too_large, expected_too_large, "{selection:?}");
            }
        }

        // And it has listed something of each kind.
        let (items, too_large) = outcome(
            &scanner_for_named_scans(),
            &ScanRequest::entries(&root, ["src", "docs/guide.md", "target"]).unwrap(),
        );
        let names: Vec<String> = items
            .iter()
            .map(|item| {
                let below = item.0.strip_prefix(&root).unwrap();
                below.to_string_lossy().replace('\\', "/")
            })
            .collect();
        assert_eq!(
            names,
            [
                "docs/guide.md",
                "src",
                "src/.gitignore",
                "src/core",
                "src/core/a.rs",
                "src/core/deep",
                "src/core/deep/b.rs",
                "src/keep.log",
                "src/lib.rs",
                "src/main.rs",
            ]
        );
        assert_eq!(too_large, [root.join("src/core/deep/big.txt")]);
        let depth_of = |name: &str| {
            let item = items.iter().find(|item| item.0 == root.join(name));
            item.unwrap().4
        };
        assert_eq!((depth_of("src"), depth_of("src/core/deep/b.rs")), (1, 4));
    }

    /// The patterns that are reported as active are those that decided about an
    /// entry of the scan: what lies beside the named entries activates none.
    #[test]
    fn a_scan_of_named_entries_activates_the_patterns_of_its_entries_only() {
        let (_temp_dir, root) = project_for_named_scans();
        let scanner =
            DirectoryScanner::new(HashSet::from(["*.custom".to_string(), "*.md".to_string()]));
        let active = |names: &[&str]| {
            scanner
                .scan(
                    &ScanRequest::entries(&root, names.iter().copied()).unwrap(),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap()
                .active_ignore_patterns
        };
        assert_eq!(active(&["src"]), HashSet::from(["*.custom".to_string()]));
        assert_eq!(active(&["docs"]), HashSet::from(["*.md".to_string()]));
        assert_eq!(active(&["src/main.rs"]), HashSet::new());
    }

    /// Only what is named is visited, and the way to it: a directory beside it is
    /// not read. (It cannot be: reading it fails.)
    #[cfg(unix)]
    #[test]
    fn a_scan_of_named_entries_visits_nothing_beside_them() {
        use std::os::unix::fs::PermissionsExt;

        let (_temp_dir, root) = project_for_named_scans();
        let visited = Mutex::new(Vec::new());
        let scanner = DirectoryScanner::new_with_throttle(HashSet::new(), Duration::ZERO);
        let listing = scanner
            .scan(
                &ScanRequest::entries(&root, ["src/core/deep"]).unwrap(),
                &CancellationToken::new(),
                |progress| visited.lock().unwrap().push(progress.files_scanned),
            )
            .unwrap();
        // The named directory and its two files: what leads to it is not counted.
        assert_eq!(listing.items.len() + listing.too_large.len(), 3);
        assert_eq!(visited.lock().unwrap().last(), Some(&3));

        // A directory that cannot be read is no obstacle beside the way.
        let locked = root.join("docs");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let listing = scanner.scan(
            &ScanRequest::entries(&root, ["src/main.rs"]).unwrap(),
            &CancellationToken::new(),
            |_| {},
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(listing.unwrap().items.len(), 1);
    }

    /// A named entry is a path of the project, or the request is refused; the root
    /// itself is all of the project.
    #[test]
    fn a_scan_of_named_entries_takes_paths_of_the_project() {
        let root = Path::new("/project");
        for outside in ["../elsewhere", "src/../../elsewhere", "src/.."] {
            assert!(
                matches!(
                    ScanRequest::entries(root, [outside]),
                    Err(CoreError::OutsideProject { .. })
                ),
                "{outside}"
            );
        }
        assert!(matches!(
            ScanRequest::entries(root, [root.join("src/../../etc")]),
            Err(CoreError::OutsideProject { .. })
        ));
        assert!(matches!(
            ScanRequest::entries(root, ["/elsewhere/file"]),
            Err(CoreError::PathStrip { .. })
        ));
        assert_eq!(
            ScanRequest::entries(root, [root.to_path_buf(), root.join("src")]).unwrap(),
            ScanRequest::project(root, None)
        );
        // `.` and doubled separators name no other entry.
        assert_eq!(
            ScanRequest::entries(root, [root.join("./src//main.rs")]).unwrap(),
            ScanRequest::entries(root, [root.join("src/main.rs")]).unwrap()
        );
    }
}
