//! A document that fits a budget of tokens: which of the files of a run get a block
//! in a document that may hold no more than so many tokens
//! ([`Concat::token_budget`](crate::Concat::token_budget)).
//!
//! Two things are decided here, and nothing else: the order in which the files are
//! offered a place ([`order`]), and which of them get one ([`fit`]). What a file
//! is, which files a run selects and what a document looks like is decided where
//! it always is; the budget is told the selection and asks the layout for its
//! parts.
//!
//! # The order
//!
//! Few rules, each of which a person can check by looking at a path:
//!
//! 1. A file that was named itself ([`Concat::only_files`](crate::Concat::only_files))
//!    comes before every file that was not.
//! 2. What introduces a project comes next ([`introduces_a_project`]): its
//!    README and its manifests (`Cargo.toml`, `package.json`, `pyproject.toml`
//!    and the like), on the level nearest to the root that has such a file, and
//!    on that level alone. The manifests of the packages further down are files
//!    like any others: a repository of many packages has hundreds of them.
//! 3. A file that is written by a tool rather than by a person comes after every
//!    other file ([`comes_last`]): lock files, minified and generated code,
//!    snapshots, bulk data, logs, and what lies in a directory of dependencies or
//!    of generated code.
//! 4. A file nearer to the root comes before one further down.
//! 5. A smaller file comes before a larger one.
//! 6. What is still equal is ordered by path.
//!
//! # Which files fit
//!
//! The files are offered a place in that order, and each is taken if the document
//! with it still fits: a file that does not fit is passed over and the next one is
//! tried, so that a large file does not keep the small ones behind it out. The
//! document keeps its own order, that of the paths.
//!
//! # How the tokens are counted
//!
//! The count of a document is the one of [`token_counter`](crate::token_counter),
//! and it is never estimated: the document is made of parts (what opens it, the
//! tree, the list of the changes and their diff, a block per file, what closes
//! it), and where a part ends with a line feed and the next one begins with
//! something that is no whitespace, the count of the whole is the sum of the
//! counts of the parts (the rule by which a long text is counted in pieces). The
//! parts of every format are laid out that way, so every block is counted once,
//! when its file is read, and the files are read once: the blocks that were taken
//! are kept for the generation.
//!
//! Two parts change with what is taken: the opening names the number of files,
//! and a tree of the selection shows them. The opening is counted anew for every
//! file. The tree is counted anew when it matters: as long as an upper bound for
//! it shows that a file fits, the file is taken on that; the tree is counted where
//! the bound does not settle the question, and once more at the end. Should a
//! document ever be over its budget then (a bound that was none, parts that do not
//! lie apart), the files that were taken last are taken out again until it fits:
//! the budget holds in every case.
//!
//! # Which files are not read
//!
//! A file whose block cannot fit into what is left of the budget is not opened.
//! That is known without reading it in two cases:
//!
//! - Not even the block of a file without content would fit (its frame alone).
//! - The file is text of so many bytes that it cannot have so few tokens: a token
//!   stands for at most as many bytes as the longest token of the vocabulary has
//!   (`fewest_tokens_of`), and the block of a file holds no fewer bytes than the
//!   file. The second half is why the rule is for text alone, and for text the
//!   scan has looked at: the content of a text file is embedded as it is, or
//!   decoded and escaped by rules that put at least a byte for every byte (a byte
//!   of a legacy encoding becomes a character, an invalid sequence of up to three
//!   bytes U+FFFD, a character XML cannot hold U+FFFD, `]]>` two sections). What
//!   gets a marker instead of its content has a block that says nothing about
//!   its size: a binary file, a file that cannot be read. The scan tells both (it
//!   has read the bytes that decide whether a file is text, and takes a file it
//!   cannot open as binary), so the rule applies to the files it has listed as
//!   text, at the size the file system reports when the file is due, and to no
//!   file that was taken on the word of the caller.
//!
//! Neither changes what a run takes: a file that is not read for one of them
//! would have been read and found not to fit. As everything a run says about the
//! files of its scan, this holds for files that do not change while it runs.

use crate::changes::ChangesSection;
use crate::file_handler::{display_path, read_ahead_limits, Body, SelectedEntries};
use crate::format::{Format, Renderer, Summary};
use crate::read_ahead::{read_ahead, Probed, Source};
use crate::token_counter::{fewest_tokens_of, TextCounter};
use crate::tree_generator::{items_of_selection, shown_name, TreeGenerator};
use crate::{CancellationToken, CoreError, SkipReason};
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The least time between two reports of the progress of a fitting
/// ([`Fitting`]): that of the reports of a scan.
const PROGRESS_THROTTLE: Duration = crate::scanner::PROGRESS_UPDATE_THROTTLE;

/// How far the fitting of a selection is: what [`fit`] reports from time to time,
/// and when it has offered the last file a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fitting {
    /// How many files have been offered a place.
    pub offered: usize,
    /// How many files there are to offer one.
    pub candidates: usize,
    /// How many of the files that were offered a place have been taken.
    pub taken: usize,
}

/// The names of files that come last ([`comes_last`]), in lower case: lock files
/// that do not end in `.lock`.
const NAMES_THAT_COME_LAST: [&str; 5] = [
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "packages.lock.json",
    "go.sum",
];

/// What the name of a file that comes last ends with ([`comes_last`]), in lower
/// case: lock files, minified and bundled code and its source maps, code that a
/// generator writes beside its source, snapshots of tests, bulk data and logs.
///
/// A source map is told by what it is the map of (`.js.map`): `.map` alone is
/// also the ending of files people write.
const ENDINGS_THAT_COME_LAST: [&str; 18] = [
    ".lock",
    ".min.js",
    ".min.mjs",
    ".min.css",
    ".bundle.js",
    ".js.map",
    ".mjs.map",
    ".css.map",
    ".pb.go",
    "_pb2.py",
    ".g.dart",
    ".designer.cs",
    ".snap",
    ".csv",
    ".tsv",
    ".jsonl",
    ".ndjson",
    ".log",
];

/// The names of directories whose files come last ([`comes_last`]), in lower case:
/// dependencies that are kept with a project, and bundled or generated code.
///
/// `build`, `out` and `target` are not among them: each is also the name of a
/// directory of sources (the build scripts of a project, a package named `out`),
/// and where it holds the output of a build it is ignored as a rule, so that its
/// files are no candidates at all.
const DIRECTORIES_THAT_COME_LAST: [&str; 7] = [
    "vendor",
    "third_party",
    "node_modules",
    "dist",
    "generated",
    "__generated__",
    "__snapshots__",
];

/// `true` if the file at `relative`, a path from the root of its project, is one
/// a budget offers a place after every other file: by its name
/// (`NAMES_THAT_COME_LAST`, `ENDINGS_THAT_COME_LAST`) or by a directory it lies in
/// (`DIRECTORIES_THAT_COME_LAST`), in any ASCII case. The path decides: nothing is
/// read.
pub(crate) fn comes_last(relative: &Path) -> bool {
    let mut names = relative
        .components()
        .map(|name| name.as_os_str().to_string_lossy().to_ascii_lowercase());
    let Some(file_name) = names.next_back() else {
        return false;
    };
    NAMES_THAT_COME_LAST.contains(&file_name.as_str())
        || ENDINGS_THAT_COME_LAST
            .iter()
            .any(|ending| file_name.ends_with(ending))
        || names.any(|directory| DIRECTORIES_THAT_COME_LAST.contains(&directory.as_str()))
}

/// The names of the manifests of a project ([`introduces_a_project`]), in lower
/// case: what says which project this is, what it is made with and what it needs.
const MANIFESTS: [&str; 11] = [
    "cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "gemfile",
    "composer.json",
    "deno.json",
    "mix.exs",
];

/// What the name of a manifest ends with where its name is that of its project
/// ([`introduces_a_project`]), in lower case.
const ENDINGS_OF_MANIFESTS: [&str; 1] = [".csproj"];

/// `true` if the file at `relative`, a path from the root of its project, is one
/// that introduces a project, by its name in any ASCII case: a README (`README`,
/// with any ending: `README.md`, `readme.de.txt`) or a manifest ([`MANIFESTS`],
/// [`ENDINGS_OF_MANIFESTS`]). Whether it is one of *the* project is a matter of
/// where it lies ([`order`]).
pub(crate) fn introduces_a_project(relative: &Path) -> bool {
    let Some(file_name) = relative.file_name() else {
        return false;
    };
    let file_name = file_name.to_string_lossy().to_ascii_lowercase();
    file_name.split('.').next() == Some("readme")
        || MANIFESTS.contains(&file_name.as_str())
        || ENDINGS_OF_MANIFESTS
            .iter()
            .any(|ending| file_name.ends_with(ending))
}

/// The order in which the `files` of a selection (paths of the project at `root`,
/// with their `sizes` as far as they are known) are offered a place in a document
/// with a budget: the indices of `files`, by the rules of the module. `named` tells
/// whether a file was named itself.
pub(crate) fn order(
    root: &Path,
    files: &[PathBuf],
    sizes: &[Option<u64>],
    named: impl Fn(&Path) -> bool,
) -> Vec<usize> {
    /// Where a file stands among the files that were not named.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Place {
        IntroducesTheProject,
        Ordinary,
        Last,
    }
    let relative = |index: usize| {
        let path = &files[index];
        path.strip_prefix(root).unwrap_or(path)
    };
    let depth = |index: usize| relative(index).components().count();
    let last: Vec<bool> = (0..files.len())
        .map(|index| comes_last(relative(index)))
        .collect();
    // The level of the project itself: the one nearest to the root that has a
    // file to introduce it.
    let introducing = |index: usize| !last[index] && introduces_a_project(relative(index));
    let level_of_the_project = (0..files.len())
        .filter(|&index| introducing(index))
        .map(depth)
        .min();

    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by_cached_key(|&index| {
        let depth = depth(index);
        let place = match (last[index], introducing(index)) {
            (true, _) => Place::Last,
            (false, true) if Some(depth) == level_of_the_project => Place::IntroducesTheProject,
            (false, _) => Place::Ordinary,
        };
        (
            !named(&files[index]),
            place,
            depth,
            // A size that is not known is that of a file that is not there.
            sizes.get(index).copied().flatten().unwrap_or(u64::MAX),
            &files[index],
        )
    });
    order
}

/// What the tree of a document with a budget shows.
pub(crate) enum TreeOf<'a> {
    /// The document has no tree.
    Nothing,
    /// The project: this tree, whatever is taken.
    Project(&'a str),
    /// The files that are taken, without what these patterns hide.
    Selection {
        /// [`GenerationRequest::tree_ignore_patterns`](crate::GenerationRequest::tree_ignore_patterns).
        ignore_patterns: &'a HashSet<String>,
    },
}

/// The document the files are fitted into: everything about it that takes tokens
/// and is not a file.
pub(crate) struct Layout<'a> {
    /// The project root.
    pub root: &'a Path,
    /// Whether the files are headed by their paths from the project.
    pub relative_paths: bool,
    /// The layout.
    pub format: Format,
    /// The time the header names; `None` if the document has no header.
    pub generated_at: Option<&'a str>,
    /// The tree.
    pub tree: TreeOf<'a>,
    /// The list of the changes, and their diff if the document shows it.
    pub changes: Option<&'a ChangesSection>,
    /// Files larger than this many bytes get a marker instead of their content.
    pub max_file_size: u64,
}

/// A selection that fits its budget.
pub(crate) struct Fitted {
    /// The files that were taken: indices of the selection, in its order.
    pub taken: Vec<usize>,
    /// What the document embeds for each of `taken` (`None` for a directory).
    pub bodies: Vec<Option<Body>>,
    /// The files that did not fit: indices of the selection, in its order.
    pub over_budget: Vec<usize>,
    /// The tokens of the document.
    pub tokens: u64,
    /// The size of the document, in bytes.
    pub bytes: u64,
    /// How many of the files that did not fit were not read.
    #[cfg(test)]
    pub unread: usize,
    /// How often a tree of the selection was drawn and counted.
    #[cfg(test)]
    pub tree_counts: usize,
}

/// A part of a document, as far as a budget needs to know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    tokens: u64,
    bytes: u64,
    /// `true` if the part can be counted by itself wherever it stands between
    /// parts of which that is true: it ends with a line feed and begins with
    /// something that is no whitespace, or it is empty.
    apart: bool,
}

impl Piece {
    const EMPTY: Piece = Piece {
        tokens: 0,
        bytes: 0,
        apart: true,
    };

    fn of(text: &str, cancel: &CancellationToken) -> Result<Self, CoreError> {
        Ok(Self {
            tokens: tokens_of(text, cancel)?,
            bytes: text.len() as u64,
            apart: text.is_empty()
                || (text.ends_with('\n') && !text.starts_with(char::is_whitespace)),
        })
    }
}

thread_local! {
    /// The counter of this thread: the blocks are counted on the threads that
    /// read the files, each with a working memory of its own.
    static COUNTER: RefCell<TextCounter> = RefCell::new(TextCounter::new());
}

/// The tokens of `text`, counted on this thread.
fn tokens_of(text: &str, cancel: &CancellationToken) -> Result<u64, CoreError> {
    COUNTER
        .with(|counter| counter.borrow_mut().count(text, cancel))
        .map(|tokens| tokens as u64)
        .ok_or(CoreError::Cancelled)
}

/// The block of a file as one text.
fn block(renderer: &dyn Renderer, display_path: &str, body: &Body) -> String {
    let part = renderer.file(display_path, &body.text, body.skipped.as_ref());
    let mut text = String::with_capacity(part.len());
    text.extend(part.pieces());
    text
}

/// What becomes of an entry of the selection when it is read for a budget.
enum Counted {
    /// A directory: it has no block.
    NoBlock,
    /// A file that was not read: the budget had no room for a block of it,
    /// whatever its content.
    Unread,
    /// A file, with what the document embeds for it and what its block takes.
    Block(Body, Piece),
    /// The run was cancelled.
    Cancelled,
}

/// The entries of a selection in the order of the budget, each read and its block
/// counted: what is read ahead of the fitting, on several threads.
struct CountedEntries<'a> {
    entries: SelectedEntries<'a>,
    /// The paths the document shows for the entries.
    display_paths: &'a [String],
    /// Which of the entries the scan has listed as text: those whose block holds
    /// at least the bytes of the file.
    known_text: &'a [bool],
    renderer: &'static dyn Renderer,
    cancel: &'a CancellationToken,
    /// At most this many tokens are left for the blocks that are yet to be taken.
    /// It only ever falls.
    left: &'a AtomicU64,
}

impl CountedEntries<'_> {
    /// What the block of entry `index` takes at least, whatever the file turns
    /// out to be: the fewest tokens of its block for a file without content and
    /// of its blocks with a marker in the place of the content, each with the
    /// least a marker can say (a format may write a marker shorter than an empty
    /// block: XML says it in an attribute of an empty element).
    fn floor(&self, index: usize) -> Result<u64, CoreError> {
        let display_path = &self.display_paths[index];
        let bodies = [
            Body::text(String::new()),
            Body::skipped(SkipReason::Binary),
            Body::skipped(SkipReason::TooLarge { size: 0 }),
            Body::skipped(SkipReason::Unreadable {
                message: String::new(),
            }),
        ];
        let mut floor = u64::MAX;
        for body in &bodies {
            let block = block(self.renderer, display_path, body);
            floor = floor.min(tokens_of(&block, self.cancel)?);
        }
        Ok(floor)
    }

    fn counted(&self, index: usize, body: Option<Body>) -> Counted {
        let Some(body) = body else {
            return Counted::NoBlock;
        };
        let text = block(self.renderer, &self.display_paths[index], &body);
        match Piece::of(&text, self.cancel) {
            Ok(piece) => Counted::Block(body, piece),
            Err(_) => Counted::Cancelled,
        }
    }
}

impl Source for CountedEntries<'_> {
    type Entry = Counted;

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn probe(&self, index: usize) -> Probed<Counted> {
        match self.entries.probe(index) {
            Probed::Settled(body) => Probed::Settled(self.counted(index, body)),
            // A file there is no room for is not read: text of so many bytes that
            // it has more tokens than are left, whatever it holds, or any file
            // once not even its frame fits. (What is left only ever falls, so
            // whoever fits the files finds no more room than there is now.)
            Probed::Weighs(bytes) => {
                let left = self.left.load(Ordering::SeqCst);
                if self.known_text[index] && fewest_tokens_of(bytes) > left {
                    return Probed::Settled(Counted::Unread);
                }
                match self.floor(index) {
                    Ok(floor) if floor > left => Probed::Settled(Counted::Unread),
                    Ok(_) => Probed::Weighs(bytes),
                    Err(_) => Probed::Settled(Counted::Cancelled),
                }
            }
        }
    }

    fn load(&self, index: usize) -> Counted {
        self.counted(index, self.entries.load(index))
    }
}

/// The tree of a document while its files are fitted: what it takes for the files
/// that were taken so far.
struct Tree<'a> {
    layout: &'a Layout<'a>,
    renderer: &'static dyn Renderer,
    cancel: &'a CancellationToken,
    /// The files that were taken, for a tree of the selection.
    taken: Vec<PathBuf>,
    /// The directories that lead to them.
    directories: HashSet<PathBuf>,
    /// The tree of the first `counted` files of `taken`, counted.
    exact: Piece,
    counted: usize,
    /// An upper bound for what the files after them add to it.
    bound: u64,
    /// How often a tree of the selection was drawn and counted.
    counts: Cell<usize>,
}

impl<'a> Tree<'a> {
    /// The tree of a document without files.
    fn new(
        layout: &'a Layout<'a>,
        renderer: &'static dyn Renderer,
        cancel: &'a CancellationToken,
    ) -> Result<Self, CoreError> {
        let mut tree = Self {
            layout,
            renderer,
            cancel,
            taken: Vec::new(),
            directories: HashSet::new(),
            exact: Piece::EMPTY,
            counted: 0,
            bound: 0,
            counts: Cell::new(0),
        };
        tree.exact = match layout.tree {
            TreeOf::Nothing => Piece::EMPTY,
            TreeOf::Project(text) => tree.part(text)?,
            TreeOf::Selection { .. } => tree.of(None)?,
        };
        Ok(tree)
    }

    /// The part of the document that shows the tree `text`.
    fn part(&self, text: &str) -> Result<Piece, CoreError> {
        let part = self.renderer.tree(text).pieces().collect::<String>();
        Piece::of(&part, self.cancel)
    }

    /// The tree of the files that were taken, and of `more` if there is one,
    /// counted. For a tree of the selection.
    fn of(&self, more: Option<&Path>) -> Result<Piece, CoreError> {
        let TreeOf::Selection { ignore_patterns } = self.layout.tree else {
            return Ok(self.exact);
        };
        let files: Vec<PathBuf> = self
            .taken
            .iter()
            .map(PathBuf::as_path)
            .chain(more)
            .map(Path::to_path_buf)
            .collect();
        let items = items_of_selection(self.layout.root, &files);
        let text = TreeGenerator::generate_tree(&items, self.layout.root, ignore_patterns);
        self.counts.set(self.counts.get() + 1);
        self.part(&text)
    }

    /// The directories that lead to `path` and to none of the files taken so far.
    fn new_directories<'p>(&'p self, path: &'p Path) -> impl Iterator<Item = &'p Path> {
        let root = self.layout.root;
        path.ancestors()
            .skip(1)
            .take_while(move |directory| *directory != root && directory.starts_with(root))
            .take_while(|directory| !self.directories.contains(*directory))
    }

    /// What `path` is taken to add to the tree at most: its line and the line of
    /// every directory that leads to it alone, each counted by itself as a line
    /// of the tree at its depth, and a token more per level and two per line for
    /// what the lines around it change (the connectors of the neighbours). Zero
    /// for a tree that does not show the selection. A heuristic as well, and
    /// generous: a file that is taken on it and does not fit is taken out again
    /// when the document is counted in the end.
    fn bound_for(&self, path: &Path) -> Result<u64, CoreError> {
        if !matches!(self.layout.tree, TreeOf::Selection { .. }) {
            return Ok(0);
        }
        let depth_of = |entry: &Path| {
            entry
                .strip_prefix(self.layout.root)
                .map_or(1, |below| below.components().count())
        };
        let line = |entry: &Path, icon: &str| {
            let depth = depth_of(entry);
            let name = shown_name(entry.file_name().unwrap_or(OsStr::new("")));
            let line = format!(
                "{}├── {icon} {name}\n",
                "│   ".repeat(depth.saturating_sub(1))
            );
            Ok::<u64, CoreError>(tokens_of(&line, self.cancel)? + depth as u64 + 2)
        };
        let mut bound = line(path, "📄")?;
        for directory in self.new_directories(path) {
            bound += line(directory, "📁")?;
        }
        Ok(bound)
    }

    /// What the tree of the files taken so far is taken to take at least: what it
    /// took when it was last counted.
    ///
    /// A heuristic, not a bound that is proven: it rests on a tree not taking
    /// fewer tokens for showing more files, which holds for every tree that was
    /// looked at and which the encoding does not promise (a line that is added
    /// changes the connectors of its neighbours). It is used for one thing, the
    /// short cut that passes a file over without counting the tree with it. The
    /// budget does not rest on it: what a document takes is counted in the end,
    /// with the tree as it is.
    fn at_least(&self) -> u64 {
        self.exact.tokens
    }

    /// No more than the tree of the files taken so far takes.
    fn at_most(&self) -> u64 {
        self.exact.tokens + self.bound
    }

    /// `path` is taken, and adds at most `bound` to the tree.
    fn take(&mut self, path: &Path, bound: u64) {
        let directories: Vec<PathBuf> = self.new_directories(path).map(Path::to_path_buf).collect();
        self.directories.extend(directories);
        self.taken.push(path.to_path_buf());
        self.bound += bound;
        // A tree that does not show the selection is the same with the file.
        if !matches!(self.layout.tree, TreeOf::Selection { .. }) {
            self.counted = self.taken.len();
        }
    }

    /// `path` is taken, and the tree with it is `exact`.
    fn take_counted(&mut self, path: &Path, exact: Piece) {
        self.take(path, 0);
        self.exact = exact;
        self.counted = self.taken.len();
        self.bound = 0;
    }

    /// The file that was taken last is taken out again.
    fn take_back(&mut self) {
        self.taken.pop();
        // Counted anew by whoever asks next ([`Self::settle`]).
        self.counted = usize::MAX;
    }

    /// The tree of the files that were taken, counted.
    fn settle(&mut self) -> Result<Piece, CoreError> {
        if self.counted != self.taken.len() {
            self.exact = self.of(None)?;
            self.counted = self.taken.len();
            self.bound = 0;
        }
        Ok(self.exact)
    }
}

#[cfg(test)]
thread_local! {
    /// For a test of what follows the count of a document: so many times the
    /// count is taken to be over the budget, whatever it is, on this thread. No
    /// document that fits is over its budget otherwise, as far as anybody has
    /// seen, so nothing else gets a file taken out again.
    static COUNTS_TAKEN_TO_BE_OVER: Cell<usize> = const { Cell::new(0) };
}

/// A file that was taken.
struct Taken {
    /// Its index in the selection.
    index: usize,
    body: Option<Body>,
    block: Piece,
}

/// Fits `files`, the selection of a run in the order of its document, into a
/// document of `layout` that holds at most `budget` tokens: the files are offered a
/// place in `order` (indices of `files`, see [`order`]), read once, and taken if
/// the document with them fits. `known_text` says of each of `files` whether the
/// scan has listed it as text (see the module documentation: such a file is not
/// read where its size alone tells that it does not fit).
///
/// Fails with [`CoreError::TokenBudgetTooSmall`] if the document does not fit
/// without any file, and with [`CoreError::Cancelled`] if `cancel` is cancelled.
/// Like the generation it reads the files on threads of its own, and returns when
/// they have ended. `progress` is told how far it is ([`Fitting`]), on the calling
/// thread: from time to time, and at the end, when the document has been counted
/// and the number of the files that are taken is final.
pub(crate) fn fit(
    layout: &Layout<'_>,
    budget: u64,
    files: &[PathBuf],
    known_text: &[bool],
    order: &[usize],
    cancel: &CancellationToken,
    mut progress: impl FnMut(Fitting),
) -> Result<Fitted, CoreError> {
    let renderer = layout.format.renderer();
    let opening = |total_files: usize| {
        let summary = layout.generated_at.map(|generated_at| Summary {
            generated_at,
            total_files,
        });
        renderer.opening(summary.as_ref())
    };
    // What does not change with the files: the list of the changes and their
    // diff, as one text, and what closes the document.
    let mut changes = String::new();
    if let Some(section) = layout.changes {
        changes.extend(renderer.changes(&section.lines).pieces());
        if let Some(diff) = &section.diff {
            changes.extend(renderer.diff(diff).pieces());
        }
    }
    let changes_piece = Piece::of(&changes, cancel)?;
    let closing = Piece::of(renderer.closing(), cancel)?;
    let fixed = changes_piece.tokens + closing.tokens;
    let mut tree = Tree::new(layout, renderer, cancel)?;

    // The document without any file has to fit.
    let empty = Piece::of(&opening(0), cancel)?;
    let needed = empty.tokens + tree.at_least() + fixed;
    if needed > budget {
        return Err(CoreError::TokenBudgetTooSmall { budget, needed });
    }

    // The files in the order of the budget, as they are read.
    let ranked: Vec<PathBuf> = order.iter().map(|&index| files[index].clone()).collect();
    let display_paths = ranked
        .iter()
        .map(|path| display_path(path, layout.root, layout.relative_paths))
        .collect::<Result<Vec<String>, CoreError>>()?;
    let known_text: Vec<bool> = order
        .iter()
        .map(|&index| known_text.get(index).copied().unwrap_or(false))
        .collect();
    let left = AtomicU64::new(budget - needed);
    let source = CountedEntries {
        entries: SelectedEntries {
            paths: &ranked,
            max_file_size: layout.max_file_size,
        },
        display_paths: &display_paths,
        known_text: &known_text,
        renderer,
        cancel,
        left: &left,
    };

    let mut taken: Vec<Taken> = Vec::new();
    let mut over_budget: Vec<usize> = Vec::new();
    // The tokens of the blocks that were taken.
    let mut blocks = 0u64;
    #[cfg(test)]
    let mut unread = 0;
    let mut last_report = Instant::now();
    read_ahead(&source, read_ahead_limits(), |entries| {
        for (position, &index) in order.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(CoreError::Cancelled);
            }
            // What became of the files before this one.
            if last_report.elapsed() > PROGRESS_THROTTLE {
                last_report = Instant::now();
                progress(Fitting {
                    offered: position,
                    candidates: order.len(),
                    taken: taken.len(),
                });
            }
            let (body, block) = match entries.next()? {
                Some(Counted::Cancelled) => return Err(CoreError::Cancelled),
                Some(Counted::NoBlock) => (None, Piece::EMPTY),
                Some(Counted::Block(body, block)) => (Some(body), block),
                Some(Counted::Unread) | None => {
                    #[cfg(test)]
                    {
                        unread += 1;
                    }
                    over_budget.push(index);
                    continue;
                }
            };
            // What is left for this block at most: the tree may take more than it
            // is known to. A block there is no room for whatever it holds does
            // not fit (the rule by which such a file is not read).
            let room = left.load(Ordering::SeqCst);
            if body.is_some() && source.floor(position)? > room || block.tokens > room {
                over_budget.push(index);
                continue;
            }
            // The document with this file, but for its tree.
            let path = &files[index];
            let with_it = Piece::of(&opening(taken.len() + 1), cancel)?.tokens
                + fixed
                + blocks
                + block.tokens;
            let bound = tree.bound_for(path)?;
            if with_it + tree.at_most() + bound <= budget {
                tree.take(path, bound);
            } else {
                // The bound does not say. What is left is not known exactly either,
                // as long as the tree of the files that were taken is not counted:
                // it is counted now, once for all the files that are offered a
                // place before the next one is taken. Most of those that do not
                // fit do not fit into what is left then, and need no tree of
                // their own (in a large selection each of these is as much work
                // as the selection is large).
                let counted = tree.settle()?;
                let spent = Piece::of(&opening(taken.len()), cancel)?.tokens
                    + counted.tokens
                    + fixed
                    + blocks;
                left.fetch_min(budget.saturating_sub(spent), Ordering::SeqCst);
                if block.tokens > left.load(Ordering::SeqCst) {
                    over_budget.push(index);
                    continue;
                }
                if with_it + tree.at_most() + bound <= budget {
                    tree.take(path, bound);
                } else {
                    // Still open: the tree with the file is counted.
                    let exact = tree.of(Some(path))?;
                    if with_it + exact.tokens > budget {
                        over_budget.push(index);
                        continue;
                    }
                    tree.take_counted(path, exact);
                }
            }
            blocks += block.tokens;
            taken.push(Taken { index, body, block });
            let spent =
                Piece::of(&opening(taken.len()), cancel)?.tokens + tree.at_least() + fixed + blocks;
            // (Never more than it was: a file that was not read for want of room
            // stays one there is no room for.)
            left.fetch_min(budget.saturating_sub(spent), Ordering::SeqCst);
        }
        Ok(())
    })?;

    // The document as it is, counted: the tree of what was taken, and the opening
    // with the number of files. A file that was taken on a bound that did not hold
    // is taken out again, the last one first.
    let (opening_piece, tree_piece, tokens) = loop {
        let opening_piece = Piece::of(&opening(taken.len()), cancel)?;
        let tree_piece = tree.settle()?;
        let apart = opening_piece.apart
            && tree_piece.apart
            && changes_piece.apart
            && closing.apart
            && taken.iter().all(|file| file.block.apart);
        let tokens = match apart {
            true => opening_piece.tokens + tree_piece.tokens + fixed + blocks,
            // Parts that do not lie apart are counted together: the document, as
            // the generation puts it together.
            false => {
                let tree_text = match layout.tree {
                    TreeOf::Nothing => None,
                    TreeOf::Project(text) => Some(text.to_string()),
                    TreeOf::Selection { ignore_patterns } => {
                        let items = items_of_selection(layout.root, &tree.taken);
                        Some(TreeGenerator::generate_tree(
                            &items,
                            layout.root,
                            ignore_patterns,
                        ))
                    }
                };
                let mut document = opening(taken.len());
                if let Some(tree_text) = &tree_text {
                    document.extend(renderer.tree(tree_text).pieces());
                }
                document += &changes;
                let mut in_order: Vec<&Taken> = taken.iter().collect();
                in_order.sort_by_key(|file| file.index);
                for file in in_order {
                    if let Some(body) = &file.body {
                        let display_path =
                            display_path(&files[file.index], layout.root, layout.relative_paths)?;
                        document += &block(renderer, &display_path, body);
                    }
                }
                document += renderer.closing();
                tokens_of(&document, cancel)?
            }
        };
        #[cfg(test)]
        let tokens = match COUNTS_TAKEN_TO_BE_OVER.replace(0) {
            0 => tokens,
            times => {
                COUNTS_TAKEN_TO_BE_OVER.set(times - 1);
                budget + 1
            }
        };
        if tokens <= budget {
            break (opening_piece, tree_piece, tokens);
        }
        let Some(last) = taken.pop() else {
            // Not even the document without a file, counted as a whole.
            return Err(CoreError::TokenBudgetTooSmall {
                budget,
                needed: tokens,
            });
        };
        blocks -= last.block.tokens;
        over_budget.push(last.index);
        tree.take_back();
    };
    // The last report, of the files that are taken for good: after the count of
    // the document, which may have taken some out again.
    if !order.is_empty() {
        progress(Fitting {
            offered: order.len(),
            candidates: order.len(),
            taken: taken.len(),
        });
    }

    let bytes = opening_piece.bytes
        + tree_piece.bytes
        + changes_piece.bytes
        + closing.bytes
        + taken.iter().map(|file| file.block.bytes).sum::<u64>();
    taken.sort_by_key(|file| file.index);
    over_budget.sort_unstable();
    let (indices, bodies) = taken
        .into_iter()
        .map(|file| (file.index, file.body))
        .unzip();
    Ok(Fitted {
        taken: indices,
        bodies,
        over_budget,
        tokens,
        bytes,
        #[cfg(test)]
        unread,
        #[cfg(test)]
        tree_counts: tree.counts.get(),
    })
}

#[cfg(test)]
mod tests;
