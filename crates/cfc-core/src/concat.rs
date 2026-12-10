//! From a directory to a document in one go: [`Concat`].
//!
//! Nothing is scanned, filtered, searched or generated here. The facade composes the
//! building blocks of the crate ([`DirectoryScanner`], [`FileNameMatcher`],
//! [`IgnoreRules`], [`ContentSearch`], [`select_files`], [`FileHandler`]) in the
//! order the desktop application uses them,
//! and adds what a caller wants to know afterwards ([`Report`]).

use crate::boundary::Boundary;
use crate::budget::{self, Layout, TreeOf};
use crate::changes::{
    Change, ChangeLine, ChangeQuery, ChangeSet, ChangeSource, DiffQuery, DiffSource, KeepWithin,
};
use crate::confinement::{Entry, Project};
use crate::file_handler::{display_path, Body};
use crate::scanner::{linked_directory_above, path_below};
use crate::tree_generator::{items_of_selection, TreeGenerator};
use crate::{
    is_blank, select_files, AppendedFile, CancellationToken, ChangesSection, ContentSearch,
    CoreError, DirectoryScanner, FileHandler, FileItem, FileNameMatcher, Format, GenerationRequest,
    Header, IgnoreRules, ScanProgress, ScanRequest, SearchEngine, SkipReason, TreeScope,
    DEFAULT_MAX_FILE_SIZE,
};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Component, Path, PathBuf};

/// What a run of [`Concat`] is doing at the moment: what its progress callback is
/// told. More kinds of progress may follow: match with a wildcard arm.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Progress<'a> {
    /// The project is being scanned. Reported from time to time, not per entry.
    Scanning(&'a ScanProgress),
    /// The selected files are being fitted into a budget of tokens
    /// ([`Concat::token_budget`]): they are read and offered a place in the
    /// document, one after the other. Reported from time to time, not per file,
    /// and once more when the last file has been offered a place; only by a run
    /// with a budget, between its scan and its document.
    Fitting {
        /// How many of the selected files have been offered a place.
        offered: usize,
        /// How many files were selected, before the budget.
        candidates: usize,
        /// How many of the files that were offered a place fit so far.
        taken: usize,
    },
    /// The block of a file has been appended to the document.
    Appended {
        /// The file.
        file: AppendedFile<'a>,
        /// How many of the selected files have been dealt with, this one included.
        /// With [`PassedOver`](Self::PassedOver) it reaches `selected`.
        appended: usize,
        /// How many files were selected for the document.
        selected: usize,
    },
    /// A selected entry has no block in the document: it turned out to be a
    /// directory (a link to one, which a scan lists like a file and does not
    /// follow). Reported in the place of the entry, so that every selected entry is
    /// accounted for once, by this or by [`Appended`](Self::Appended).
    PassedOver {
        /// The entry.
        path: &'a Path,
        /// The path the document would show for it.
        display_path: &'a str,
        /// Why it has no block: [`SkipReason::Directory`].
        reason: &'a SkipReason,
        /// The size of the document when the block before this entry was
        /// appended, in bytes (0 before the first block).
        bytes_written: u64,
        /// How many of the selected files have been dealt with, this one included.
        appended: usize,
        /// How many files were selected for the document.
        selected: usize,
    },
}

/// The callback a run reports its progress to.
type ProgressCallback<'a> = Box<dyn FnMut(Progress<'_>) + Send + 'a>;

/// Concatenates the files of a directory into one document: the whole way from a
/// path to the text, with the defaults of the desktop application.
///
/// ```
/// use cfc_core::{Concat, Format, Header};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let project = tempfile::tempdir()?;
/// # let root = project.path().join("project");
/// # std::fs::create_dir_all(root.join("src"))?;
/// # std::fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
/// # std::fs::write(root.join("notes.log"), "not wanted\n")?;
/// let output = Concat::new(&root)
///     .ignore(["*.log", "target/"])
///     .extension("rs")
///     .format(Format::Markdown)
///     .header(Header::None)
///     .run()?;
///
/// assert!(output.document.contains("```rs\nfn main() {}\n```"));
/// assert_eq!(output.report.embedded().count(), 1);
/// # Ok(())
/// # }
/// ```
///
/// # What a run does
///
/// 1. **Scan** the directory the way git sees it: `.gitignore` files are respected
///    (unless [`ignore_files`](Self::ignore_files) says otherwise), and
///    [`ignore`](Self::ignore) adds patterns of the same syntax. Files larger than
///    [`max_file_size`](Self::max_file_size) are left out. A run that is given its
///    files by name scans no more of the project than it shows
///    ([`only_files`](Self::only_files)).
/// 2. **Select** every file that passes all of the filters that are set
///    ([`include`](Self::include), [`only_files`](Self::only_files),
///    [`extension`](Self::extension), [`name_contains`](Self::name_contains),
///    [`content_contains`](Self::content_contains)); without filters, every file.
///    Binary files are not embedded.
/// 3. **Generate** the document: a header, the directory tree of the project (of all
///    of it, not only of the selected files, unless
///    [`tree_scope`](Self::tree_scope) says otherwise), and the selected files,
///    sorted by path.
///
/// [`run`](Self::run) returns the document as a `String`, with a [`Report`];
/// [`write_to`](Self::write_to) streams it into a writer instead and returns the
/// report alone. [`plan`](Self::plan) stops after the second step, for a caller
/// that wants to know what would be embedded and how large the document would be
/// before anything is read.
///
/// All of it blocks, and can be cancelled ([`cancel_with`](Self::cancel_with)) and
/// followed ([`on_progress`](Self::on_progress)). For anything the facade does not
/// offer (another selection, an own order, a tree of something else), the building
/// blocks it is made of are public: see the crate documentation.
pub struct Concat<'a> {
    root: PathBuf,
    ignore_patterns: HashSet<String>,
    ignore_files: bool,
    keep_to_project: bool,
    parent_ignore_files_within: Option<Boundary>,
    /// A global gitignore in the place of the one of the user; only a test sets
    /// it (`global_gitignore_of_a_test`, behind the feature `test-support`).
    #[cfg(feature = "test-support")]
    global_gitignore: Option<ignore::gitignore::Gitignore>,
    include_patterns: HashSet<String>,
    only_files: Option<Vec<PathBuf>>,
    /// Tells what has changed, for a run over the changed files.
    changed: Option<ChangeSource>,
    excluded_files: Vec<PathBuf>,
    name_query: String,
    extensions: Vec<String>,
    content_query: String,
    case_sensitive: bool,
    binary_markers: bool,
    tree: bool,
    tree_scope: TreeScope,
    tree_ignore_patterns: HashSet<String>,
    prune_empty_directories: bool,
    relative_paths: bool,
    max_file_size: u64,
    max_output_size: u64,
    token_budget: Option<u64>,
    format: Format,
    header: Header,
    cancellation: CancellationToken,
    on_progress: Option<ProgressCallback<'a>>,
}

impl<'a> Concat<'a> {
    /// A run over the project at `root`, with the defaults: no patterns and no
    /// filters, a directory tree, relative paths, [`Format::Plain`], a header with
    /// the time ([`Header::Now`]), files up to [`DEFAULT_MAX_FILE_SIZE`], no limit
    /// on the size of the document.
    ///
    /// The path may be relative; it is made absolute when the run begins, against
    /// the working directory of that moment. The project keeps the name it is given
    /// here: a root that is a link to a directory is scanned through the link and
    /// shown under the name of the link, in the tree, in the paths of the files and
    /// in [`Report::root`]. Only a path with `..` in it is resolved by the file
    /// system (links included), because nothing else tells what it names.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            ignore_patterns: HashSet::new(),
            ignore_files: true,
            keep_to_project: false,
            parent_ignore_files_within: None,
            #[cfg(feature = "test-support")]
            global_gitignore: None,
            include_patterns: HashSet::new(),
            only_files: None,
            changed: None,
            excluded_files: Vec::new(),
            name_query: String::new(),
            extensions: Vec::new(),
            content_query: String::new(),
            case_sensitive: false,
            binary_markers: false,
            tree: true,
            tree_scope: TreeScope::default(),
            tree_ignore_patterns: HashSet::new(),
            prune_empty_directories: false,
            relative_paths: true,
            max_file_size: DEFAULT_MAX_FILE_SIZE,
            max_output_size: u64::MAX,
            token_budget: None,
            format: Format::default(),
            header: Header::default(),
            cancellation: CancellationToken::new(),
            on_progress: None,
        }
    }

    /// Adds ignore patterns in gitignore syntax (`target/`, `*.log`, `!keep.log`),
    /// anchored at the root, on top of the `.gitignore` files of the project. What
    /// they match is not listed: it is neither embedded nor part of the tree. See
    /// [`IgnoreRules`](crate::IgnoreRules).
    ///
    /// A pattern that is not a valid glob fails the run with
    /// [`CoreError::InvalidPattern`]; that holds for every method that takes
    /// patterns.
    pub fn ignore<P: Into<String>>(mut self, patterns: impl IntoIterator<Item = P>) -> Self {
        self.ignore_patterns
            .extend(patterns.into_iter().map(Into::into));
        self
    }

    /// Embeds only files whose name contains `text`. A blank text is no filter. The
    /// rules are those of [`FileNameMatcher`].
    pub fn name_contains(mut self, text: impl Into<String>) -> Self {
        self.name_query = text.into();
        self
    }

    /// Whether the ignore files decide what the scan lists: the `.gitignore` and
    /// `.ignore` files of the project, `.git/info/exclude` and the global gitignore
    /// of the user. Default: `true`.
    ///
    /// They are the files git reads for the project: where the root is a directory
    /// below the root of a Git repository, also the `.gitignore` and `.ignore`
    /// files of the directories above it, up to the repository and not beyond, and
    /// the `.git/info/exclude` of the repository. They decide about the entries of
    /// the project, not about its root: a root the repository ignores is scanned
    /// all the same. See [`DirectoryScanner::with_ignore_files`]. Where they hide
    /// every entry of the project, so that a run has nothing to embed, the plan and
    /// the report name them ([`ConcatPlan::hidden_by_ignore_files_above`]).
    ///
    /// With `false` only the patterns of
    /// [`ignore`](Self::ignore) hide anything, so the run sees what is on disk,
    /// build directories included. What a version control system keeps for itself
    /// (`.git`, `.hg`, `.svn`, `.jj`) is no part of a project and is not listed
    /// either way ([`DirectoryScanner`]).
    pub fn ignore_files(mut self, respect: bool) -> Self {
        self.ignore_files = respect;
        self
    }

    /// Whether the run keeps to its project. Default: `false`, a project is
    /// whatever its directory leads to: a link to a file is a file of the project
    /// wherever it leads, and the ignore files are those git reads.
    ///
    /// With `true` the run opens nothing but regular files inside the project
    /// directory:
    ///
    /// - A file that is a symbolic link out of the project is not listed, so it is
    ///   neither in the tree nor searched nor embedded, and nothing of what it leads
    ///   to is read. The [`Report`] names it, with
    ///   [`SkipReason::LinkOutOfProject`]; naming it with
    ///   [`only_files`](Self::only_files) fails the run with
    ///   [`CoreError::OutsideProject`]. Where a link leads is decided step by step
    ///   and without looking outside of the project ([`Boundary`](crate::Boundary)),
    ///   so the answer is the same whether there is something at its end or not. A
    ///   link that stays inside the project is a file of it, and a broken one an
    ///   entry that cannot be read, as before. (Links to directories are never
    ///   followed, whatever is set here.)
    /// - An entry that is neither a file nor a directory (a FIFO, a socket, a
    ///   device), which can hold its reader for as long as it likes, is not opened.
    ///   The [`Report`] names it, with [`SkipReason::SpecialFile`]; named with
    ///   [`only_files`](Self::only_files) it fails the run with
    ///   [`CoreError::NotAFile`].
    /// - What a version control system keeps for itself (`.git`, `.hg`, `.svn`,
    ///   `.jj`, at any depth; the `.git` file of a worktree as well) is not read,
    ///   also where [`only_files`](Self::only_files) names it, a file or a
    ///   directory, and a link that leads there is not followed. No scan lists
    ///   such an entry, and other runs read one that is named; this run is given
    ///   its names by a program, which may have been told to name `.git/config`
    ///   (with the credentials in the addresses of its remotes). The run does not
    ///   fail: the [`Report`] names the entry with [`SkipReason::VcsMetadata`],
    ///   and nothing of it has been opened. Every other file is as it was: one
    ///   that is named is embedded, whatever it is called.
    ///   The root is no way around it: a run whose root is such a directory, lies
    ///   in one or leads into one fails with [`CoreError::VcsMetadata`], whether
    ///   the root exists or not.
    /// - Of the ignore files of the project ([`ignore_files`](Self::ignore_files))
    ///   the `.gitignore` and `.ignore` files inside it decide, none of them
    ///   through a link that leads out of it, and the `.git/info/exclude` of a
    ///   repository that begins in it, if that is a regular file with no link on
    ///   the way to it (not the one of a linked worktree or a submodule, which
    ///   is kept elsewhere). The ignore files of the directories above the
    ///   project are not read, unless
    ///   [`parent_ignore_files_within`](Self::parent_ignore_files_within) says
    ///   where the run may read them.
    /// - The global gitignore of the user decides as well, as in every run: what
    ///   the user hides everywhere stays out of the document of a project they
    ///   do not trust. It is the user's file, not the project's: its place is
    ///   taken from the configuration of the user alone (`core.excludesFile` of
    ///   `~/.gitconfig` or `$XDG_CONFIG_HOME/git/config`, else
    ///   `$XDG_CONFIG_HOME/git/ignore`), never from that of a repository, git is
    ///   not run to find it, and a path there that is not absolute names no file
    ///   for such a run. An ignore rule hides an entry and does nothing else.
    ///
    /// This is for a caller that reads a project on behalf of somebody who must not
    /// read anything else, such as a server that answers the requests of a program.
    /// It says what is so when the run looks; it is no protection against a
    /// project that is changed while the run reads it.
    pub fn keep_to_project(mut self, keep: bool) -> Self {
        self.keep_to_project = keep;
        self
    }

    /// For the tests of this workspace: `patterns` (lines of a gitignore) are the
    /// global gitignore of this run, and the file of the user is not looked at.
    /// What a test lists is then the same on every machine, whatever the user who
    /// runs the tests hides everywhere. No build that is shipped has this.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn global_gitignore_of_a_test(mut self, patterns: &[&str]) -> Self {
        let mut builder = ignore::gitignore::GitignoreBuilder::new("");
        for pattern in patterns {
            builder
                .add_line(None, pattern)
                .expect("a pattern of a test is one");
        }
        self.global_gitignore = Some(builder.build().expect("patterns of a test"));
        self
    }

    /// Where a run that keeps to its project
    /// ([`keep_to_project`](Self::keep_to_project)) may read the ignore files of the
    /// directories above the project: inside the directories of `readable`, and
    /// nowhere else. Default: nowhere. A run that does not keep to its project
    /// reads them as git does, whatever is set here.
    ///
    /// A caller that serves a set of directories and runs on projects inside them
    /// passes those directories: a project below the root of its repository is then
    /// seen as git sees it, as far as the repository lies inside them. Nothing
    /// outside of them is looked at, not even to learn where the repository
    /// begins; see [`DirectoryScanner::with_parent_ignore_files_within`] for what
    /// that means where it begins outside.
    pub fn parent_ignore_files_within(mut self, readable: Boundary) -> Self {
        self.parent_ignore_files_within = Some(readable);
        self
    }

    /// Embeds only files that these patterns match. The patterns have the syntax
    /// and the meaning of ignore patterns ([`IgnoreRules`]), read as "take" instead
    /// of "leave out": `src/` takes everything below the directory `src`, `*.rs`
    /// every Rust file, `/docs/*.md` the Markdown files right in `docs`, and
    /// `!*_test.rs` takes back files another pattern took. As with ignore patterns,
    /// a negation cannot reach into a directory that was taken as a whole: write
    /// `src/*` rather than `src/` to take back single files of it. Several calls
    /// add up; a file has to be matched by the set as a whole. If this is never
    /// called, nothing is narrowed down; patterns that match nothing (a comment
    /// line, a blank one, a name no file has) take nothing, so nothing is embedded.
    ///
    /// Unlike [`ignore`](Self::ignore) this does not touch the scan: the directory
    /// tree still shows the whole project (unless it is to show the selection,
    /// [`tree_scope`](Self::tree_scope)).
    pub fn include<P: Into<String>>(mut self, patterns: impl IntoIterator<Item = P>) -> Self {
        self.include_patterns
            .extend(patterns.into_iter().map(Into::into));
        self
    }

    /// Embeds only these files, and the files below these directories. Several
    /// calls add up. A file that is named more than once (by itself, in a directory
    /// that is named, or in another spelling the file system takes for the same:
    /// another case) is embedded once.
    ///
    /// A path is relative to the root, or absolute and then below the root as the
    /// run sees it (see [`new`](Self::new)); the rule is that of the scan
    /// ([`ScanRequest::directory_level`]): the root followed by names, nothing
    /// that leaves the project on its way. A run with a path that is not one of the
    /// project fails with [`CoreError::OutsideProject`], before it scans.
    ///
    /// **A file** that is named here is embedded even if the scan does not list it
    /// (an ignore file or a pattern hides it, it is beyond the size limit, it does
    /// not exist): the generation then says what became of it, with a marker where
    /// there is no content ([`SkipReason`]). The other filters still apply to the
    /// files named; under [`content_contains`](Self::content_contains) only files
    /// the scan has listed can match.
    ///
    /// **A directory** that is named here stands for the files the scan lists
    /// below it, at any depth: naming `src` is naming every file of `src` the run
    /// would embed without this filter, and none it would not. The ignore files
    /// and the patterns decide below a named directory as everywhere (whoever
    /// names `src` does not mean `src/target`), files beyond the size limit are
    /// left out and reported, and the other filters apply. Nothing below a named
    /// directory is "named" in the sense of the paragraph above.
    ///
    /// A directory the scan does not list stands for no file: one that an ignore
    /// file or a pattern hides, one that lies in such a directory, and what a
    /// version control system keeps for itself (`.git`). It is not walked on the
    /// word of the caller, as a file is read on it: a file is one thing and meant,
    /// a directory is whatever lies in it, and a hidden one usually holds what
    /// nobody wants in a document (`node_modules`, a build directory). The run
    /// does not fail; the [`Report`] and the plan name the directory with
    /// [`SkipReason::Ignored`]. To embed what lies in such a directory, name its
    /// files, make it the root of a run, or switch off what hides it
    /// ([`ignore_files`](Self::ignore_files)). The root itself may be named: it
    /// stands for every file of the project.
    ///
    /// A scan does not follow links to directories, so what lies behind one is no
    /// part of a project, and naming it does not make it one: a path below a
    /// directory that is a symbolic link is refused with
    /// [`CoreError::OutsideProject`], wherever the link leads, and a link to a
    /// directory that is named itself is an entry without content
    /// ([`SkipReason::Directory`]), as every run reports such a link. A file that
    /// is itself a link is read through the link, as the scan lists and every run
    /// embeds such a file (unless the run keeps to its project and the link leads
    /// out of it, see [`keep_to_project`](Self::keep_to_project)).
    ///
    /// # What such a run costs
    ///
    /// A run that names its entries walks the named directories and the
    /// directories that lead to what is named, and nothing else of the project
    /// ([`ScanRequest::entries`]): one file of a large project costs the way to
    /// it. What it embeds and reports is what it would with a scan of the whole
    /// project, as the scan of a part lists that part of the whole. Only a
    /// document that shows the project needs all of it: the tree, unless it is
    /// left out ([`tree`](Self::tree)) or is that of the selection
    /// ([`tree_scope`](Self::tree_scope)), is drawn from a scan of everything.
    pub fn only_files<P: Into<PathBuf>>(mut self, files: impl IntoIterator<Item = P>) -> Self {
        self.only_files
            .get_or_insert_with(Vec::new)
            .extend(files.into_iter().map(Into::into));
        self
    }

    /// Embeds only the files that have changed, as git tells them: in the working
    /// tree since the last commit, or since an earlier revision
    /// ([`ChangedFiles`](crate::ChangedFiles)). For a review of the work at hand,
    /// or to have it explained.
    ///
    /// This is a filter like the others, and adds to them: a changed file is
    /// embedded if the scan lists it and it passes whatever else is set. The
    /// ignore files and patterns, the size limit and the rule about binary files
    /// hold for it as for every file (a changed file that is too large or binary
    /// is reported, as ever), and with [`only_files`](Self::only_files) the files
    /// are those that are named and have changed.
    ///
    /// - **What became of each file** is in the [`Report`] and in the plan
    ///   ([`ReportedFile::change`]), and in the document, which lists the changes
    ///   after its tree (see [`Format`], "Changes").
    /// - **A file that was deleted** has no content: it is reported with
    ///   [`SkipReason::Deleted`], named in the list of the document, and has no
    ///   block. The filters by path apply to it; under
    ///   [`content_contains`](Self::content_contains) it is no match.
    /// - **A file that was renamed** is embedded under its new name, with the name
    ///   it had ([`Change::renamed_from`](crate::Change::renamed_from)).
    /// - **With [`ChangedFiles::diff`](crate::ChangedFiles::diff)** the document
    ///   also shows how the files have changed: the unified diff of the changed
    ///   files it has a block for, and of the deleted ones. A changed file that
    ///   was left out (too large, binary) has a line in the place of its part
    ///   that says so. A file git does not track has nothing to be compared
    ///   with, and no part in it; in a repository without a commit that goes for
    ///   every file. The diff is fetched when the document is built, not for a
    ///   plan (whose estimate does not count it), and is held to
    ///   [`max_output_size`](Self::max_output_size) while it is read.
    /// - **A file whose name git has recorded in another spelling** than the disk
    ///   has for it (another case, characters composed otherwise, where the file
    ///   system takes the two for one name) is the file on disk.
    ///
    /// The project may be a directory below the root of its repository: the
    /// changes are those below the project. The directories of other repositories
    /// inside the project (submodules) are not entered, and a submodule that has
    /// changed is not among the changes.
    ///
    /// # What such a run costs
    ///
    /// Git is asked with a fixed number of processes whatever the number of
    /// files. The scan then walks the changed files and the directories that lead
    /// to them, and nothing else of the project, unless the document shows the
    /// project ([`tree_scope`](Self::tree_scope)): as for a run that names its
    /// files ([`only_files`](Self::only_files)).
    ///
    /// # Failures
    ///
    /// The run fails with [`CoreError::InvalidRevision`] if the revision names no
    /// commit, or one whose history has nothing in common with that of the working
    /// tree, and with [`CoreError::Git`] if git cannot be started, the project
    /// lies in no repository, or git fails.
    ///
    /// # A run that keeps to its project
    ///
    /// For such a run ([`keep_to_project`](Self::keep_to_project)) git is asked
    /// only if the repository begins where the run may read (the project, or a
    /// directory above it inside
    /// [`parent_ignore_files_within`](Self::parent_ignore_files_within)) and is
    /// kept there; git reads no configuration and no ignore rules of the user and
    /// runs no filter the repository configures; and it has to be git 2.32 or
    /// newer. See docs/mcp.md.
    #[cfg(feature = "git")]
    pub fn changed(mut self, changes: crate::ChangedFiles) -> Self {
        self.changed = Some(Box::new(move |query| crate::git::changes(query, &changes)));
        self
    }

    /// Leaves these files aside, as if they were not there: they are neither
    /// embedded nor shown in the tree nor named in the [`Report`], whatever the
    /// filters say and even if [`only_files`](Self::only_files) names them. Several
    /// calls add up.
    ///
    /// This is for the files a run produces itself: a caller that writes the
    /// document into the project names the file it writes to here, so that the
    /// document of the run before does not become part of the next one.
    ///
    /// A path is relative to the root or absolute. It is compared with the files of
    /// the project as it is written and as the file system resolves it, so a file is
    /// recognized also where the root or the path is spelled through a link. A path
    /// that is itself a link to a file stands for both, the link and the file it
    /// leads to (each of them would bring the same content into the document). A path
    /// that is not a file of the project excludes nothing; a directory is not
    /// excluded this way ([`ignore`](Self::ignore) does that).
    /// [`ConcatPlan::excluded`] tells which files of the project were left aside.
    pub fn exclude_files<P: Into<PathBuf>>(mut self, files: impl IntoIterator<Item = P>) -> Self {
        self.excluded_files
            .extend(files.into_iter().map(Into::into));
        self
    }

    /// Embeds only files with this extension (`rs` or `.rs`; `no extension` for
    /// files without one). Several calls add up: a file needs one of the
    /// extensions. A blank text is no filter. The rules are those of
    /// [`FileNameMatcher`].
    pub fn extension(mut self, extension: impl Into<String>) -> Self {
        self.extensions.push(extension.into());
        self
    }

    /// [`extension`](Self::extension) for several extensions at once.
    pub fn extensions<E: Into<String>>(mut self, extensions: impl IntoIterator<Item = E>) -> Self {
        self.extensions
            .extend(extensions.into_iter().map(Into::into));
        self
    }

    /// Embeds only files whose content contains `text`. A blank text is no filter.
    /// The search reads every file the other filters leave over; see
    /// [`ContentSearch`].
    pub fn content_contains(mut self, text: impl Into<String>) -> Self {
        self.content_query = text.into();
        self
    }

    /// Whether [`name_contains`](Self::name_contains) and
    /// [`content_contains`](Self::content_contains) tell upper case from lower
    /// case. Default: `false`.
    pub fn case_sensitive(mut self, case_sensitive: bool) -> Self {
        self.case_sensitive = case_sensitive;
        self
    }

    /// Whether a binary file gets a block with a marker in the document
    /// (`true`, as when it is selected in the desktop application) or is left out
    /// of it (`false`, the default). The [`Report`] names it either way.
    pub fn binary_markers(mut self, binary_markers: bool) -> Self {
        self.binary_markers = binary_markers;
        self
    }

    /// Whether the document starts with a directory tree. Default: `true`. What
    /// the tree shows is [`tree_scope`](Self::tree_scope).
    pub fn tree(mut self, tree: bool) -> Self {
        self.tree = tree;
        self
    }

    /// What the directory tree shows, if the document has one
    /// ([`tree`](Self::tree)). Default: [`TreeScope::Project`], every entry the
    /// scan lists, whatever is selected: the tree tells a reader what else there
    /// is, and is as large as the project.
    ///
    /// With [`TreeScope::Selection`] it shows the files the document has a block
    /// for and the directories that lead to them, and nothing else: a table of
    /// contents, as small as the selection, whatever narrowed the selection down
    /// (a list of files, a pattern, an extension, a search). A file without content
    /// that has a block (a marker) is in it; one that is left out of the document
    /// is not. [`tree_ignore`](Self::tree_ignore) hides from it as from the other,
    /// and there is no directory without a file in it to prune.
    ///
    /// A run that is given its entries by name and does not show the project
    /// (this scope, or no tree) does not walk the project either: see
    /// [`only_files`](Self::only_files).
    pub fn tree_scope(mut self, scope: TreeScope) -> Self {
        self.tree_scope = scope;
        self
    }

    /// Adds ignore patterns (gitignore syntax) that hide entries from the directory
    /// tree, and from the tree only: a file they match is still embedded.
    pub fn tree_ignore<P: Into<String>>(mut self, patterns: impl IntoIterator<Item = P>) -> Self {
        self.tree_ignore_patterns
            .extend(patterns.into_iter().map(Into::into));
        self
    }

    /// Whether directories without any file below them are left out of the tree.
    /// Default: `false`.
    pub fn prune_empty_directories(mut self, prune: bool) -> Self {
        self.prune_empty_directories = prune;
        self
    }

    /// Whether a file is headed by its path from the directory above the root, so
    /// that it starts with the name of the project (`true`, the default), or by its
    /// full path (`false`).
    pub fn relative_paths(mut self, relative_paths: bool) -> Self {
        self.relative_paths = relative_paths;
        self
    }

    /// Files larger than this many bytes are not embedded: the scan does not list
    /// them (so they are not in the tree either), and the [`Report`] names them.
    /// Default: [`DEFAULT_MAX_FILE_SIZE`].
    pub fn max_file_size(mut self, bytes: u64) -> Self {
        self.max_file_size = bytes;
        self
    }

    /// The most the document may weigh, in bytes. A run that would exceed it fails
    /// with [`CoreError::OutputTooLarge`]; what a streaming run has written by then
    /// is described at [`FileHandler::write`]. Default: no limit.
    pub fn max_output_size(mut self, bytes: u64) -> Self {
        self.max_output_size = bytes;
        self
    }

    /// The most tokens the document may hold, counted as
    /// [`token_counter`](crate::token_counter) counts them: the document is made
    /// of as many of the selected files as fit, and of everything else it would
    /// have had (its header, its tree, the list of the changes and their diff).
    /// Default: no budget.
    ///
    /// # Which files are in the document
    ///
    /// The selected files are offered a place one after the other, and each is
    /// taken if the document with it still fits; one that does not fit is passed
    /// over, and the next is tried, so that a large file does not keep the small
    /// ones behind it out. The order in which they are offered a place:
    ///
    /// 1. A file that was named itself ([`only_files`](Self::only_files)) before
    ///    every file that was not.
    /// 2. Then what introduces the project: its README (`README` with any
    ///    ending) and its manifests (`Cargo.toml`, `package.json`,
    ///    `pyproject.toml`, `go.mod`, `pom.xml`, `build.gradle`,
    ///    `build.gradle.kts`, `Gemfile`, `composer.json`, `deno.json`, `mix.exs`,
    ///    `*.csproj`), on the level nearest to the root that has such a file and
    ///    on that level alone. Those of the packages further down are files like
    ///    any others.
    /// 3. A file a tool has written after every other file: lock files (`*.lock`,
    ///    `package-lock.json`, `npm-shrinkwrap.json`, `pnpm-lock.yaml`,
    ///    `packages.lock.json`, `go.sum`), minified and bundled code and its
    ///    source maps (`*.min.js`, `*.min.mjs`, `*.min.css`, `*.bundle.js`,
    ///    `*.js.map`, `*.mjs.map`, `*.css.map`), generated code (`*.pb.go`,
    ///    `*_pb2.py`, `*.g.dart`, `*.designer.cs`), snapshots (`*.snap`), bulk
    ///    data and logs (`*.csv`, `*.tsv`, `*.jsonl`, `*.ndjson`, `*.log`), and
    ///    what lies in a directory named `vendor`, `third_party`, `node_modules`,
    ///    `dist`, `generated`, `__generated__` or `__snapshots__`.
    /// 4. A file nearer to the root before one further down.
    /// 5. A smaller file before a larger one, by its size on disk.
    /// 6. What is still equal by path.
    ///
    /// The names are compared in any ASCII case, and nothing is read to order
    /// the files.
    ///
    /// The document keeps its order, that of the paths. A file that did not fit
    /// is reported with [`SkipReason::OverBudget`] and has no block. In the
    /// document of a run over the changed files the list of the changes and the
    /// diff are whole: they name such a file and show how it has changed.
    ///
    /// # What a budget changes about a run
    ///
    /// - The tokens are counted, never estimated, and each file is read once:
    ///   [`plan`](Self::plan) reads the files to fit them (and fetches the diff),
    ///   and keeps the content of those it takes for the generation. A plan
    ///   therefore holds about as much text as the budget allows, knows the
    ///   tokens of its document ([`ConcatPlan::tokens`]) and its exact size, and
    ///   says of every file whether it is in the document.
    /// - While the files are fitted, the run reports [`Progress::Fitting`].
    /// - A header with the time ([`Header::Now`]) names the time of the plan.
    /// - The size of the document is known before it is generated: one that
    ///   would exceed [`max_output_size`](Self::max_output_size) is refused
    ///   before anything of it is written.
    /// - A document that does not fit without any file (a tree of a large
    ///   project, a diff) fails the run with
    ///   [`CoreError::TokenBudgetTooSmall`].
    pub fn token_budget(mut self, tokens: u64) -> Self {
        self.token_budget = Some(tokens);
        self
    }

    /// The layout of the document. Default: [`Format::Plain`].
    pub fn format(mut self, format: Format) -> Self {
        self.format = format;
        self
    }

    /// What the document says about itself at its beginning. Default:
    /// [`Header::Now`], which names the time; for a document that is the same on
    /// every run, pass [`Header::Timestamp`] or [`Header::None`].
    pub fn header(mut self, header: Header) -> Self {
        self.header = header;
        self
    }

    /// Ends the run once `token` is cancelled: with [`CoreError::Cancelled`], at
    /// the next entry of the scan, the next file of the search or between two files
    /// of the document. Keep a clone of the token to cancel with.
    pub fn cancel_with(mut self, token: CancellationToken) -> Self {
        self.cancellation = token;
        self
    }

    /// The token the run is cancelled through.
    #[cfg(feature = "tokio")]
    pub(crate) fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Calls `callback` while the run goes on ([`Progress`]), on the thread that
    /// runs it. The callback may borrow from its surroundings and may cancel the
    /// run.
    pub fn on_progress(mut self, callback: impl FnMut(Progress<'_>) + Send + 'a) -> Self {
        self.on_progress = Some(Box::new(callback));
        self
    }

    /// Scans and selects, and stops before anything is generated: the result says
    /// which files a document would embed and how large it would be, and builds
    /// the document on request.
    ///
    /// Fails with [`CoreError::Io`] if the root is not a directory, with
    /// [`CoreError::VcsMetadata`] if the run keeps to its project and the root
    /// lies in the metadata of a version control system, with
    /// [`CoreError::InvalidPattern`] if a pattern is not a valid glob, with
    /// [`CoreError::OutsideProject`] if a path of
    /// [`only_files`](Self::only_files) is not one of the project (or, for a run
    /// that keeps to its project, with [`CoreError::NotAFile`] if it is neither a
    /// file nor a directory), and with [`CoreError::Cancelled`] if the run was
    /// cancelled.
    ///
    /// A run with a budget of tokens ([`token_budget`](Self::token_budget)) is the
    /// exception to "before anything is read": which files fit shows when they
    /// are read, so its plan reads them, and fails with
    /// [`CoreError::TokenBudgetTooSmall`] if the document does not fit without
    /// any file.
    pub fn plan(self) -> Result<ConcatPlan<'a>, CoreError> {
        let Self {
            root,
            ignore_patterns,
            ignore_files,
            keep_to_project,
            parent_ignore_files_within,
            #[cfg(feature = "test-support")]
            global_gitignore,
            include_patterns,
            only_files,
            changed,
            excluded_files,
            name_query,
            extensions,
            content_query,
            case_sensitive,
            binary_markers,
            tree,
            tree_scope,
            tree_ignore_patterns,
            prune_empty_directories,
            relative_paths,
            max_file_size,
            max_output_size,
            token_budget,
            format,
            mut header,
            cancellation,
            mut on_progress,
        } = self;
        let cancelled = || {
            if cancellation.is_cancelled() {
                Err(CoreError::Cancelled)
            } else {
                Ok(())
            }
        };

        // A run that keeps to its project reads nothing of what a version control
        // system keeps for itself, so such a directory is no project of its own
        // either. Said before the root is looked at: the answer is no way to tell
        // what is in there.
        if keep_to_project && crate::vcs::lies_in_vcs_metadata(&root) {
            return Err(CoreError::VcsMetadata { path: root });
        }
        // Absolute and without `.` or `..`: the tree is headed by the name of the
        // directory, and the paths of the files are shown relative to its parent.
        let root = resolve_root(&root)?;
        // What somebody has just written is checked before anything is read. The
        // patterns: a typo is an error here, not a rule without effect.
        let ignored_by_pattern = IgnoreRules::try_new(&root, &ignore_patterns)?;
        IgnoreRules::try_new(&root, &tree_ignore_patterns)?;
        // The patterns to include are ignore rules asked the other way round: a
        // file is taken if they "ignore" it. `None`: nothing was asked for.
        let included = match include_patterns.is_empty() {
            true => None,
            false => Some(IgnoreRules::try_new(&root, &include_patterns)?),
        };
        // The files that are asked for by name, as paths of the project.
        let only_files = only_files
            .map(|files| {
                files
                    .iter()
                    .map(|file| {
                        let path = root.join(file);
                        match path_below(&root, &path) {
                            Ok((path, _)) => Ok(path),
                            Err(_) => Err(CoreError::OutsideProject { path }),
                        }
                    })
                    .collect::<Result<HashSet<PathBuf>, CoreError>>()
            })
            .transpose()?;

        // The files that are to be left aside, as the listing will name them.
        let excluded_files: HashSet<PathBuf> = excluded_files
            .iter()
            .flat_map(|file| paths_of_the_project(&root, file))
            .collect();
        let only_files = only_files.map(|mut files| {
            files.retain(|file| !excluded_files.contains(file));
            files
        });

        // A run that keeps to its project does not look at what a version control
        // system keeps for itself, whoever names it. What is named there is set
        // aside by its name, before anything is asked about it: it is no entry to
        // scan for, and none to ask the file system the spelling of.
        let mut named_vcs_metadata = Vec::new();
        let only_files = only_files.map(|mut files| {
            if keep_to_project {
                files.retain(|file| {
                    let aside = lies_in_vcs_metadata(&root, file);
                    if aside {
                        named_vcs_metadata.push(file.clone());
                    }
                    !aside
                });
            }
            files
        });

        // What has changed, for a run that is about that: asked once, before the
        // scan, which then has to list no more than the changed files.
        let (mut changes, diff_source): (Option<ChangeSet>, Option<DiffSource>) = match changed {
            Some(source) => {
                let changes = source(&ChangeQuery {
                    root: &root,
                    ignore_files,
                    keep_within: match (keep_to_project, &parent_ignore_files_within) {
                        (false, _) => KeepWithin::Anywhere,
                        (true, None) => KeepWithin::Project,
                        (true, Some(readable)) => KeepWithin::Directories(readable),
                    },
                    cancel: &cancellation,
                })?;
                cancelled()?;
                (Some(changes.set), changes.diff)
            }
            None => (None, None),
        };

        // 1. Scan. A scan that is cancelled returns what it has; a document of a
        //    part of the project is not what was asked for.
        let mut scanner = DirectoryScanner::new(ignore_patterns)
            .with_ignore_files(ignore_files)
            .with_keep_to_project(keep_to_project)
            .with_max_file_size(max_file_size);
        if let Some(readable) = parent_ignore_files_within {
            scanner = scanner.with_parent_ignore_files_within(readable);
        }
        #[cfg(feature = "test-support")]
        if let Some(global) = global_gitignore {
            scanner = scanner.with_global_gitignore(global);
        }
        let mut scan = |request: &ScanRequest| {
            let listing = scanner.scan(request, &cancellation, |progress| {
                if let Some(on_progress) = on_progress.as_mut() {
                    on_progress(Progress::Scanning(&progress));
                }
            })?;
            cancelled().map(|()| listing)
        };
        // The whole project, unless the run is given its entries by name and shows
        // nothing else of the project: then what is named, which a scan of it lists
        // as the scan of the project does.
        let named_alone = match &only_files {
            Some(named) if !shows_the_project(tree, tree_scope) => Some(named.clone()),
            _ => None,
        };
        // The same goes for a run over the changed files: the scan of them lists
        // each of them that the scan of the project lists.
        let entries_alone: Option<Vec<&PathBuf>> = match (&named_alone, &changes, &only_files) {
            (Some(named), _, _) => Some(named.iter().collect()),
            (None, Some(changes), None) if !shows_the_project(tree, tree_scope) => {
                Some(changes.present().collect())
            }
            _ => None,
        };
        let scanned_entries_alone = entries_alone.is_some();
        let mut listing = match entries_alone {
            // With what is to be left aside, to tell whether it is a file of the
            // project. (A directory is not left aside, and would be walked.)
            Some(entries) => scan(&ScanRequest::entries(
                &root,
                entries.into_iter().chain(
                    excluded_files
                        .iter()
                        .filter(|path| !path.symlink_metadata().is_ok_and(|entry| entry.is_dir())),
                ),
            )?)?,
            None => scan(&ScanRequest::project(&root, None))?,
        };

        // A file may be named in another spelling than the disk has for it (another
        // case, where the file system does not tell the cases apart). It is one
        // file, under the name the scan lists it by, however often it is named.
        let only_files =
            only_files.map(|files| as_the_disk_spells_them(&root, files, &listing.items));
        // A scan of the named entries has looked for them as they were written:
        // what the disk spells otherwise it has yet to list.
        if let (Some(written), Some(spelled)) = (&named_alone, &only_files) {
            let listed: HashSet<&Path> = listing
                .items
                .iter()
                .map(|item| item.path.as_path())
                .collect();
            let respelled: Vec<&PathBuf> = spelled
                .difference(written)
                .filter(|path| !listed.contains(path.as_path()))
                .collect();
            if !respelled.is_empty() {
                let more = scan(&ScanRequest::entries(&root, respelled)?)?;
                add_to_listing(&mut listing, more);
            }
        }
        let only_files = only_files.map(|mut files| {
            files.retain(|file| !excluded_files.contains(file));
            files
        });
        // The same goes for a changed file whose name was recorded in another
        // spelling than the disk has for it (another case, or characters that are
        // composed otherwise, where the file system takes the two for one name):
        // it is the file the scan lists, or has yet to list. What the source of
        // the changes names must not get lost for being spelled its way.
        // (The source knows a file by the name it gave it: kept, to ask for its
        // diff.)
        let mut named_by_the_source: HashMap<PathBuf, PathBuf> = HashMap::new();
        if let Some(changes) = changes.as_mut() {
            let respelled: Vec<(PathBuf, PathBuf)> = {
                let listed: HashSet<&Path> = listing
                    .items
                    .iter()
                    .map(|item| item.path.as_path())
                    .collect();
                let spelling = DiskSpelling::of_project(&root);
                changes
                    .present()
                    .filter(|named| !listed.contains(named.as_path()))
                    .filter_map(|named| {
                        let spelled = spelling.of(named)?;
                        (&spelled != named).then(|| (named.clone(), spelled))
                    })
                    .collect()
            };
            if !respelled.is_empty() {
                if scanned_entries_alone {
                    let spelled = respelled.iter().map(|(_, spelled)| spelled);
                    let more = scan(&ScanRequest::entries(&root, spelled)?)?;
                    add_to_listing(&mut listing, more);
                }
                for (named, spelled) in respelled {
                    changes.respell(&named, spelled.clone());
                    named_by_the_source.insert(spelled, named);
                }
            }
        }

        // A scan that lists nothing because the ignore files above the project
        // hide every entry of it is one its caller cannot make sense of by looking
        // at the project: the files are remembered, to be named.
        let nothing_listed = [
            &listing.items,
            &listing.too_large,
            &listing.links_out_of_project,
            &listing.special_files,
            &listing.links_into_vcs_metadata,
        ]
        .iter()
        .all(|entries| entries.is_empty());
        let mut hidden_by_ignore_files_above: Vec<PathBuf> = match nothing_listed {
            true => listing
                .hidden_from_above
                .iter()
                .map(|hidden| hidden.ignore_file.clone())
                .collect(),
            false => Vec::new(),
        };

        // What is left aside is no part of the run from here on.
        let mut excluded = Vec::new();
        if !excluded_files.is_empty() {
            listing.items.retain(|item| {
                let aside = !item.is_directory && excluded_files.contains(&item.path);
                if aside {
                    excluded.push(item.path.clone());
                }
                !aside
            });
            for left_out in [
                &mut listing.too_large,
                &mut listing.links_out_of_project,
                &mut listing.special_files,
                &mut listing.links_into_vcs_metadata,
            ] {
                left_out.retain(|item| {
                    let aside = excluded_files.contains(&item.path);
                    if aside {
                        excluded.push(item.path.clone());
                    }
                    !aside
                });
            }
            excluded.sort();
        }
        let mut items = listing.items;

        // What was named, by what the scan has made of it: files, directories that
        // stand for the files below them, and what the scan has not listed, as the
        // file system shows it now.
        let named = match &only_files {
            Some(paths) => {
                // The rule of the scan, for what the scan has not listed.
                let project = keep_to_project.then(|| Project::at(&root));
                let mut named = Named::among(&root, paths, &items, project.as_ref())?;
                named.vcs_metadata.append(&mut named_vcs_metadata);
                named.vcs_metadata.sort();
                Some(named)
            }
            None => None,
        };

        // 2. Select: by path first, which costs nothing, then by content.
        let name_matchers = name_matchers(&name_query, &extensions, case_sensitive);
        let passes_filters_by_name = |path: &Path| {
            name_matchers
                .iter()
                .any(|matcher| matcher.matches_all(path))
                && included
                    .as_ref()
                    .is_none_or(|included| included.is_ignored(path, false))
                && named.as_ref().is_none_or(|named| named.takes(&root, path))
        };
        // Of the changed files, those that are still there are candidates.
        let passes_path_filters = |path: &Path| {
            passes_filters_by_name(path)
                && changes
                    .as_ref()
                    .is_none_or(|changes| changes.has_present(path))
        };
        let content_matches = if is_blank(&content_query) {
            None
        } else {
            let candidates: Vec<FileItem> = items
                .iter()
                .filter(|item| !item.is_directory && passes_path_filters(&item.path))
                .cloned()
                .collect();
            let matches = ContentSearch::new(&content_query, case_sensitive)
                .with_max_file_size(max_file_size)
                .with_cancellation(cancellation.clone())
                .matching_paths(&candidates);
            // The matches of a search that was cancelled are incomplete.
            cancelled()?;
            Some(matches)
        };
        let passes_filters = |item: &FileItem| {
            passes_path_filters(&item.path)
                && content_matches
                    .as_ref()
                    .is_none_or(|matches| matches.contains(&item.path))
        };
        let is_selected =
            |item: &FileItem| passes_filters(item) && (binary_markers || !item.is_binary);
        let mut selected_files = select_files(&items, is_selected);
        // A file that was asked for by name is taken as named, listed or not; what
        // it is turns out when it is read. Its content has not been searched, so
        // under a content filter it is no match.
        let named_and_selected: Vec<&FileItem> = named
            .iter()
            .flat_map(|named| &named.beside_the_listing)
            .filter(|item| content_matches.is_none() && passes_path_filters(&item.path))
            .collect();
        if !named_and_selected.is_empty() {
            selected_files.extend(named_and_selected.iter().map(|item| item.path.clone()));
            selected_files.sort();
        }

        // What passes the filters and is not going to be in the document, with the
        // reason. A file that is too large has no content the search could have
        // looked at: under a content filter it is no match.
        let not_in_document = |item: &FileItem, reason: SkipReason| {
            Ok(ReportedFile {
                display_path: display_path(&item.path, &root, relative_paths)?,
                path: item.path.clone(),
                size: Some(item.size),
                in_document: false,
                skipped: Some(reason),
                change: None,
            })
        };
        let binary = items
            .iter()
            .filter(|item| !item.is_directory && item.is_binary && !binary_markers)
            .filter(|item| passes_filters(item))
            .map(|item| not_in_document(item, SkipReason::Binary));
        let too_large = listing
            .too_large
            .iter()
            // Named explicitly, such a file is in the document, with a marker.
            .filter(|item| {
                content_matches.is_none()
                    && named
                        .as_ref()
                        .is_none_or(|named| !named.files.contains(&item.path))
                    && passes_path_filters(&item.path)
            })
            .map(|item| not_in_document(item, SkipReason::TooLarge { size: item.size }));
        // What a scan that keeps to its project has left aside has no content the
        // search could have looked at either. (Named, it has failed the run above.)
        let kept_out = |items: &[FileItem], reason: SkipReason| {
            items
                .iter()
                .filter(|item| content_matches.is_none() && passes_path_filters(&item.path))
                .map(|item| not_in_document(item, reason.clone()))
                .collect::<Vec<_>>()
        };
        let links_out_of_project =
            kept_out(&listing.links_out_of_project, SkipReason::LinkOutOfProject);
        let special_files = kept_out(&listing.special_files, SkipReason::SpecialFile);
        // A link into the metadata of a version control system that was named
        // itself is no entry the scan has left out: it is what its run makes of a
        // name (embedded, or set aside with the others that were named).
        let unnamed_links: Vec<FileItem> = listing
            .links_into_vcs_metadata
            .iter()
            .filter(|item| {
                named
                    .as_ref()
                    .is_none_or(|named| !named.files.contains(&item.path))
            })
            .cloned()
            .collect();
        let links_into_vcs_metadata = kept_out(&unnamed_links, SkipReason::VcsMetadata);
        // A directory that was named and that the scan does not list stands for no
        // file. It is reported whatever the filters say: they are about files.
        // So does what was named in the metadata of a version control system,
        // which a run that keeps to its project does not look at.
        let named_for_nothing = |paths: &[PathBuf], reason: SkipReason| {
            paths
                .iter()
                .map(|path| {
                    Ok(ReportedFile {
                        display_path: display_path(path, &root, relative_paths)?,
                        path: path.clone(),
                        size: None,
                        in_document: false,
                        skipped: Some(reason.clone()),
                        change: None,
                    })
                })
                .collect::<Vec<Result<ReportedFile, CoreError>>>()
        };
        let not_listed = named.iter().flat_map(|named| {
            named_for_nothing(&named.directories_not_listed, SkipReason::Ignored)
                .into_iter()
                .chain(named_for_nothing(
                    &named.vcs_metadata,
                    SkipReason::VcsMetadata,
                ))
        });
        // A file that has changed by being deleted is no entry of a scan. It is one
        // of the run if the filters by path take it and nothing the caller wrote
        // hides it (the ignore files have nothing to say about a file that is not
        // there); it has no content a search could have looked at.
        let deleted: Vec<PathBuf> = changes
            .iter()
            .flat_map(|changes| changes.deleted())
            .filter(|path| {
                content_matches.is_none()
                    && passes_filters_by_name(path)
                    && !ignored_by_pattern.is_ignored(path, false)
                    && !excluded_files.contains(*path)
                    && !lies_in_vcs_metadata(&root, path)
            })
            .cloned()
            .collect();
        let deleted = named_for_nothing(&deleted, SkipReason::Deleted);
        let mut left_out: Vec<ReportedFile> = binary
            .chain(too_large)
            .chain(links_out_of_project)
            .chain(special_files)
            .chain(links_into_vcs_metadata)
            .chain(not_listed)
            .chain(deleted)
            .collect::<Result<Vec<_>, CoreError>>()?;
        left_out.sort_by(|a, b| a.path.cmp(&b.path));

        // The sizes of the selected files, in their order: those of the scan, and
        // for a named file beside the listing what the file system said, if it
        // said anything.
        let mut selected_sizes = {
            let sizes: HashMap<&Path, u64> = items
                .iter()
                .filter(|item| !item.is_directory)
                .map(|item| (item.path.as_path(), item.size))
                .chain(named.iter().flat_map(|named| {
                    named
                        .beside_the_listing
                        .iter()
                        .filter(|item| !named.sizes_unknown.contains(&item.path))
                        .map(|item| (item.path.as_path(), item.size))
                }))
                .collect();
            selected_files
                .iter()
                .map(|path| sizes.get(path.as_path()).copied())
                .collect::<Vec<Option<u64>>>()
        };

        // A file that was named is in the document whatever hides it: the document
        // is not empty then, and there is nothing to explain.
        if !selected_files.is_empty() {
            hidden_by_ignore_files_above.clear();
        }

        // What the tree is drawn from, if it is not the listing of the scan.
        let mut tree_of_the_selection = (tree && tree_scope == TreeScope::Selection)
            .then(|| items_of_selection(&root, &selected_files));

        // The size of the document, from the sizes the scan has recorded.
        let expected_output_size = FileHandler::estimate_output_size(
            items
                .iter()
                .filter(|item| is_selected(item))
                .chain(named_and_selected),
            match &tree_of_the_selection {
                Some(selection) => Some(selection.as_slice()),
                None => tree.then_some(items.as_slice()),
            },
            max_file_size,
            format,
        );

        // What became of the files of the run that have changed: of those the
        // document has a block for, and of those that were left out.
        let changes_of_the_run: HashMap<PathBuf, Change> = match &changes {
            Some(changes) => selected_files
                .iter()
                .chain(left_out.iter().map(|file| &file.path))
                .filter_map(|path| Some((path.clone(), changes.get(path)?.clone())))
                .collect(),
            None => HashMap::new(),
        };
        for file in &mut left_out {
            file.change = changes_of_the_run.get(&file.path).cloned();
        }
        // And what the document says about them: the list, in the order of the
        // paths. (The diff is fetched when the document is built.)
        let mut section = match &changes {
            Some(_) => {
                let mut paths: Vec<&PathBuf> = changes_of_the_run.keys().collect();
                paths.sort();
                let mut section = ChangesSection::default();
                for path in paths {
                    let change = &changes_of_the_run[path];
                    section.lines.push(ChangeLine {
                        kind: change.kind,
                        display_path: display_path(path, &root, relative_paths)?,
                        renamed_from: match &change.renamed_from {
                            Some(from) => Some(display_path(from, &root, relative_paths)?),
                            None => None,
                        },
                    });
                }
                Some(section)
            }
            None => None,
        };
        // The diff follows the selection: it has a part for every changed file
        // the document has a block for and for every file that is gone, and a
        // line in the place of the part of a changed file that was left out, so
        // that what is missing is missed.
        let mut diff = match diff_source {
            Some(source) => {
                let mut wanted: HashSet<PathBuf> = selected_files
                    .iter()
                    .filter(|path| changes_of_the_run.contains_key(*path))
                    .cloned()
                    .collect();
                let mut left_out_of_it = Vec::new();
                for file in left_out.iter().filter(|file| file.change.is_some()) {
                    match &file.skipped {
                        Some(SkipReason::Deleted) => {
                            wanted.insert(file.path.clone());
                        }
                        reason => left_out_of_it.push((
                            file.path.clone(),
                            // A line of its own, whatever the path holds. (The
                            // parts of the diff name their files as git does.)
                            format!(
                                "# no diff for {}: left out ({})\n",
                                crate::on_one_line(&file.display_path),
                                reason.as_ref().map_or("not embedded", SkipReason::name)
                            ),
                        )),
                    }
                }
                // Asked for by the names the source has for the files.
                let spelled: HashMap<PathBuf, PathBuf> = named_by_the_source
                    .into_iter()
                    .filter(|(spelled, _)| wanted.contains(spelled))
                    .map(|(spelled, named)| (named, spelled))
                    .collect();
                for (named, on_disk) in &spelled {
                    wanted.remove(on_disk);
                    wanted.insert(named.clone());
                }
                Some(PlannedDiff {
                    source,
                    wanted,
                    spelled,
                    left_out_of_it,
                })
            }
            None => None,
        };

        // A document with a budget of tokens holds the files that fit: they are
        // read here, once, and what was read of those that are taken is kept for
        // the generation. Everything else the document holds is settled first,
        // since it takes its part of the budget: the diff, the time of the header.
        let mut fitted = None;
        if let Some(budget) = token_budget {
            header = header.at_this_moment();
            if let (Some(planned), Some(section)) = (diff.take(), section.as_mut()) {
                section.diff = planned.fetch(max_output_size, &cancellation)?;
            }
            let tree_of_the_project = (tree && tree_of_the_selection.is_none()).then(|| {
                if prune_empty_directories {
                    SearchEngine::retain_directories_with_files(&mut items);
                }
                TreeGenerator::generate_tree(&items, &root, &tree_ignore_patterns)
            });
            let generated_at = header.generated_at();
            let layout = Layout {
                root: &root,
                relative_paths,
                format,
                generated_at: generated_at.as_deref(),
                tree: match (&tree_of_the_project, tree) {
                    (Some(text), _) => TreeOf::Project(text),
                    (None, true) => TreeOf::Selection {
                        ignore_patterns: &tree_ignore_patterns,
                    },
                    (None, false) => TreeOf::Nothing,
                },
                changes: section.as_ref(),
                max_file_size,
            };
            let order = budget::order(&root, &selected_files, &selected_sizes, |path| {
                named
                    .as_ref()
                    .is_some_and(|named| named.files.contains(path))
            });
            // The files the scan has listed as text: it has read what decides
            // that, so their blocks hold their content, and their sizes tell
            // which of them cannot fit without their being read.
            let known_text: Vec<bool> = {
                let text: HashSet<&Path> = items
                    .iter()
                    .filter(|item| !item.is_directory && !item.is_binary)
                    .map(|item| item.path.as_path())
                    .collect();
                selected_files
                    .iter()
                    .map(|path| text.contains(path.as_path()))
                    .collect()
            };
            let fit = budget::fit(
                &layout,
                budget,
                &selected_files,
                &known_text,
                &order,
                &cancellation,
                |fitting| {
                    if let Some(on_progress) = on_progress.as_mut() {
                        on_progress(Progress::Fitting {
                            offered: fitting.offered,
                            candidates: fitting.candidates,
                            taken: fitting.taken,
                        });
                    }
                },
            )?;
            drop(generated_at);

            for &index in &fit.over_budget {
                let path = &selected_files[index];
                left_out.push(ReportedFile {
                    display_path: display_path(path, &root, relative_paths)?,
                    path: path.clone(),
                    size: selected_sizes[index],
                    in_document: false,
                    skipped: Some(SkipReason::OverBudget),
                    change: changes_of_the_run.get(path).cloned(),
                });
            }
            left_out.sort_by(|a, b| a.path.cmp(&b.path));
            selected_sizes = fit
                .taken
                .iter()
                .map(|&index| selected_sizes[index])
                .collect();
            selected_files = fit
                .taken
                .iter()
                .map(|&index| selected_files[index].clone())
                .collect();
            if tree_of_the_selection.is_some() {
                tree_of_the_selection = Some(items_of_selection(&root, &selected_files));
            }
            fitted = Some(FittedPlan {
                budget,
                tokens: fit.tokens,
                bytes: fit.bytes,
                bodies: fit.bodies,
            });
        }

        // 3. What is to be generated. The tree shows the project, unless it is to
        //    show the selection.
        let mut request = GenerationRequest::new(&root, selected_files)
            .with_relative_paths(relative_paths)
            .with_max_file_size(max_file_size)
            .with_max_output_size(max_output_size)
            .with_format(format)
            .with_header(header);
        if let Some(section) = section {
            request = request.with_changes(section);
        }
        // The size of a document that was fitted into a budget is known.
        let expected_output_size = match &fitted {
            Some(fitted) => fitted.bytes,
            None => expected_output_size.saturating_add(request.size_of_changes()),
        };
        request = request.with_expected_output_size(expected_output_size);
        if tree {
            let tree_items = tree_of_the_selection.unwrap_or_else(|| {
                if prune_empty_directories {
                    SearchEngine::retain_directories_with_files(&mut items);
                }
                items
            });
            request = request.with_tree(tree_items, tree_ignore_patterns);
        }

        Ok(ConcatPlan {
            request,
            selected_sizes,
            changes: changes_of_the_run,
            diff,
            fitted,
            left_out,
            excluded,
            hidden_by_ignore_files_above,
            cancellation,
            on_progress,
        })
    }

    /// Runs to the end and returns the document with its [`Report`].
    ///
    /// Fails as [`plan`](Self::plan) and [`FileHandler::generate`] fail. A document
    /// that would exceed [`max_output_size`](Self::max_output_size) is not returned
    /// in part.
    pub fn run(self) -> Result<Concatenation, CoreError> {
        self.plan()?.run()
    }

    /// Runs to the end and writes the document to `writer` while it is generated,
    /// so that it is never in memory as a whole. Returns the [`Report`].
    ///
    /// The bytes are those of the document [`run`](Self::run) returns. Hand over a
    /// buffered writer where a write is expensive. If the run fails after the scan,
    /// the writer has received the beginning of the document: see
    /// [`FileHandler::write`] for what exactly. To know beforehand whether a
    /// document will fit, ask a [`plan`](Self::plan) for its
    /// [`estimated_size`](ConcatPlan::estimated_size).
    pub fn write_to(self, writer: impl io::Write) -> Result<Report, CoreError> {
        self.plan()?.write_to(writer)
    }
}

/// `true` if `path`, a path of the project at `root`, names what a version control
/// system keeps for itself, or something inside it. The names decide
/// ([`vcs`](crate::vcs)): nothing is asked of the file system.
fn lies_in_vcs_metadata(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .is_ok_and(crate::vcs::lies_in_metadata)
}

/// `true` if a document shows the project beyond the files it embeds: it has a tree,
/// and the tree is that of the project. A run whose entries are named and whose
/// document does not show the project has no use for a listing of all of it.
fn shows_the_project(tree: bool, tree_scope: TreeScope) -> bool {
    tree && tree_scope == TreeScope::Project
}

/// Adds what `more` lists to `listing`, each entry once: the two are scans of
/// named entries of one project, which may lie inside one another.
fn add_to_listing(listing: &mut crate::ScanListing, more: crate::ScanListing) {
    fn add(known: &mut Vec<FileItem>, more: Vec<FileItem>) {
        let listed: HashSet<PathBuf> = known.iter().map(|item| item.path.clone()).collect();
        known.extend(more.into_iter().filter(|item| !listed.contains(&item.path)));
    }
    add(&mut listing.items, more.items);
    add(&mut listing.too_large, more.too_large);
    add(&mut listing.links_out_of_project, more.links_out_of_project);
    add(&mut listing.special_files, more.special_files);
    add(
        &mut listing.links_into_vcs_metadata,
        more.links_into_vcs_metadata,
    );
    for hidden in more.hidden_from_above {
        let known = listing
            .hidden_from_above
            .iter_mut()
            .find(|known| known.ignore_file == hidden.ignore_file);
        match known {
            Some(known) => known.entries += hidden.entries,
            None => listing.hidden_from_above.push(hidden),
        }
    }
}

/// The matchers a file name has to satisfy one of: one per extension, each with the
/// name query, or a single one if no extension is asked for. Blank extensions are no
/// filters, as for the matcher itself.
fn name_matchers(
    name_query: &str,
    extensions: &[String],
    case_sensitive: bool,
) -> Vec<FileNameMatcher> {
    let mut matchers: Vec<FileNameMatcher> = extensions
        .iter()
        .filter(|extension| !is_blank(extension))
        .map(|extension| FileNameMatcher::new(name_query, extension, case_sensitive))
        .collect();
    if matchers.is_empty() {
        matchers.push(FileNameMatcher::new(name_query, "", case_sensitive));
    }
    matchers
}

/// `named`, paths of the project ([`path_below`]), each under the name the disk has
/// for it, so that a file that is named in several spellings is named once.
///
/// A path the scan has listed is spelled as the disk spells it already. Any other
/// is asked of the file system: a file or a directory resolves to itself under its
/// name on disk; a link keeps its own name (what it leads to is another entry) in
/// its directory as the disk spells that. What is not there, what lies behind a
/// linked directory (which is refused afterwards, as it was named) and what does
/// not resolve to a path of the project stays as it was written.
fn as_the_disk_spells_them(
    root: &Path,
    named: HashSet<PathBuf>,
    items: &[FileItem],
) -> HashSet<PathBuf> {
    let listed: HashSet<&Path> = items.iter().map(|item| item.path.as_path()).collect();
    if named.iter().all(|path| listed.contains(path.as_path())) {
        return named;
    }
    let spelling = DiskSpelling::of_project(root);
    named
        .into_iter()
        .map(|path| match listed.contains(path.as_path()) {
            true => path,
            false => spelling.of(&path).unwrap_or(path),
        })
        .collect()
}

/// The names the disk has for the paths of a project: the one rule for a path
/// that somebody wrote (a caller who names a file, git that has recorded one) and
/// that the file system takes for an entry it spells otherwise.
struct DiskSpelling<'a> {
    root: &'a Path,
    /// The root as the file system resolves it, if it does.
    resolved_root: Option<PathBuf>,
}

impl<'a> DiskSpelling<'a> {
    /// The spelling of the paths of the project at `root`.
    fn of_project(root: &'a Path) -> Self {
        Self {
            root,
            resolved_root: root.canonicalize().ok(),
        }
    }

    /// `path`, a path of the project, under the name the disk has for it. `None`
    /// for what is not there, what lies behind a linked directory and what does
    /// not resolve to a path of the project.
    fn of(&self, path: &Path) -> Option<PathBuf> {
        let resolved_root = self.resolved_root.as_deref()?;
        if linked_directory_above(self.root, path).is_some() {
            return None;
        }
        let resolved = match path.symlink_metadata().ok()?.file_type().is_symlink() {
            true => path.parent()?.canonicalize().ok()?.join(path.file_name()?),
            false => path.canonicalize().ok()?,
        };
        let below = resolved.strip_prefix(resolved_root).ok()?;
        (!below.as_os_str().is_empty()).then(|| self.root.join(below))
    }
}

/// What the estimate of a document counts for a named file that cannot be looked
/// at: room for the marker that will stand in for it.
const UNREADABLE_SIZE_ESTIMATE: u64 = 160;

/// What a caller named with [`Concat::only_files`], by what the scan has made of
/// it.
struct Named {
    /// The named paths that stand for themselves: files (and links, which a scan
    /// lists as files), listed by the scan or not.
    files: HashSet<PathBuf>,
    /// The named directories the scan has listed: each stands for the files the
    /// scan lists below it.
    directories: HashSet<PathBuf>,
    /// The named directories the scan has not listed: each stands for no file.
    directories_not_listed: Vec<PathBuf>,
    /// The named paths a run that keeps to its project does not look at: what
    /// lies in the metadata of a version control system, and links that lead
    /// there.
    vcs_metadata: Vec<PathBuf>,
    /// The files of `files` the scan has not listed, as items with the size the
    /// file system reports for them now: taken on the word of the caller.
    beside_the_listing: Vec<FileItem>,
    /// The files of `beside_the_listing` whose size is an estimate, not a size.
    sizes_unknown: HashSet<PathBuf>,
}

impl Named {
    /// Sorts out `named` (paths of the project at `root`, see [`path_below`]) by
    /// the listing `items` of the scan.
    ///
    /// A path the scan has listed is what the scan says it is: a file, or a
    /// directory, which stands for what is listed below it. Any other path is one
    /// a run takes on the word of its caller instead of from the scan, so what
    /// the scan guarantees for its listing is checked for it here: it is not
    /// reached through a linked directory ([`CoreError::OutsideProject`]), and
    /// where the run keeps to its `project`, it is no link that leads out of it
    /// (the same error) and nothing but a file or a directory
    /// ([`CoreError::NotAFile`]). Of these paths a directory is one the scan does
    /// not enter (an ignore rule hides it or a directory above it, or a version
    /// control system keeps it for itself): it is noted, and stands for nothing.
    /// Everything else is a file, also one that does not exist: the document says
    /// so in its place.
    fn among(
        root: &Path,
        named: &HashSet<PathBuf>,
        items: &[FileItem],
        project: Option<&Project>,
    ) -> Result<Self, CoreError> {
        let listed: HashMap<&Path, &FileItem> = items
            .iter()
            .map(|item| (item.path.as_path(), item))
            .collect();
        // In the order of the paths, so that the same error is reported every time.
        let mut named: Vec<&PathBuf> = named.iter().collect();
        named.sort();

        let mut sorted = Self {
            files: HashSet::new(),
            directories: HashSet::new(),
            directories_not_listed: Vec::new(),
            vcs_metadata: Vec::new(),
            beside_the_listing: Vec::new(),
            sizes_unknown: HashSet::new(),
        };
        for path in named {
            // The root is the directory every scan is of.
            let listed_as_directory = match listed.get(path.as_path()) {
                Some(item) => Some(item.is_directory),
                None => (path == root).then_some(true),
            };
            match listed_as_directory {
                Some(true) => {
                    sorted.directories.insert(path.clone());
                    continue;
                }
                Some(false) => {
                    sorted.files.insert(path.clone());
                    continue;
                }
                None => {}
            }
            // What a version control system keeps for itself is not looked at by
            // a run that keeps to its project. What was named there as it is
            // written was set aside before the scan; this is a path the disk
            // spells that way (the short name Windows keeps for `.git`).
            if project.is_some() && lies_in_vcs_metadata(root, path) {
                sorted.vcs_metadata.push(path.clone());
                continue;
            }
            let entry = project.map_or(Entry::Ordinary, |project| project.named_entry(path));
            if entry == Entry::LinkIntoVcsMetadata && linked_directory_above(root, path).is_none() {
                sorted.vcs_metadata.push(path.clone());
                continue;
            }
            if linked_directory_above(root, path).is_some() || entry == Entry::LinkOutOfProject {
                return Err(CoreError::OutsideProject { path: path.clone() });
            }
            if entry == Entry::Special {
                return Err(CoreError::NotAFile { path: path.clone() });
            }
            // Of the entry itself: a link to a directory is an entry of its own,
            // which a scan lists like a file and a document passes over.
            let own = path.symlink_metadata();
            if own.as_ref().is_ok_and(|metadata| metadata.is_dir()) {
                sorted.directories_not_listed.push(path.clone());
                continue;
            }
            let size = match (std::fs::metadata(path), own) {
                // The size a scan would list for the link.
                (Ok(target), Ok(own)) if target.is_dir() => own.len(),
                (Ok(target), _) => target.len(),
                (Err(_), _) => {
                    sorted.sizes_unknown.insert(path.clone());
                    UNREADABLE_SIZE_ESTIMATE
                }
            };
            sorted.files.insert(path.clone());
            sorted.beside_the_listing.push(FileItem {
                path: path.clone(),
                size,
                depth: path
                    .strip_prefix(root)
                    .map_or(0, |below| below.components().count()),
                parent: path.parent().map(Path::to_path_buf),
                ..Default::default()
            });
        }
        Ok(sorted)
    }

    /// `true` if the file at `path`, a path of the project at `root`, is one of
    /// those that were named: it is named itself, or it lies below a directory
    /// that is.
    fn takes(&self, root: &Path, path: &Path) -> bool {
        self.files.contains(path)
            || (!self.directories.is_empty()
                && path
                    .ancestors()
                    .skip(1)
                    .take_while(|above| above.starts_with(root))
                    .any(|above| self.directories.contains(above)))
    }
}

/// `file` (relative to `root`, or absolute) as the listing of a scan of `root` would
/// name it: as it is written, if that is a path of the project, and as the file
/// system resolves it, where the root or the path is spelled through a link.
/// Nothing if it is no path of the project either way.
fn paths_of_the_project(root: &Path, file: &Path) -> Vec<PathBuf> {
    let written = root.join(file);
    let mut paths = Vec::new();
    if let Ok((path, depth)) = path_below(root, &written) {
        if depth > 0 {
            paths.push(path);
        }
    }
    // As the file system resolves it: the entry in its directory (the file itself
    // need not exist yet, its directory does), and, if the entry is a link, the
    // file the link leads to.
    let in_its_directory = || {
        let directory = written.parent()?.canonicalize().ok()?;
        Some(directory.join(written.file_name()?))
    };
    let canonical_root = root.canonicalize().ok();
    for resolved in [in_its_directory(), written.canonicalize().ok()] {
        let below_the_root = resolved
            .zip(canonical_root.as_ref())
            .and_then(|(resolved, root)| {
                let below = resolved.strip_prefix(root).ok()?;
                (!below.as_os_str().is_empty()).then(|| below.to_path_buf())
            });
        if let Some(path) = below_the_root.map(|below| root.join(below)) {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// The directory a run works on: `root` as an absolute path without `.` and `..`,
/// under the name the caller gave it.
///
/// The path is made absolute without asking the file system
/// ([`std::path::absolute`]), so a link stays the link it is, and on Windows the
/// path keeps its usual form (`C:\project`, not `\\?\C:\project`). Only where that
/// leaves a `..` in the path (it does not on Windows, which resolves `..` by the
/// text) the file system resolves it, links and all: `link/..` is not the directory
/// that holds the link.
fn resolve_root(root: &Path) -> Result<PathBuf, CoreError> {
    let io_error = |error: io::Error| CoreError::io(root, &error);
    let absolute = std::path::absolute(root).map_err(io_error)?;
    let resolved = if absolute
        .components()
        .any(|component| component == Component::ParentDir)
    {
        absolute.canonicalize().map_err(io_error)?
    } else {
        absolute
    };
    // Follows a link: a link to a directory is one.
    match std::fs::metadata(&resolved) {
        Ok(metadata) if metadata.is_dir() => Ok(resolved),
        Ok(_) => Err(CoreError::Io {
            path: resolved,
            message: "not a directory".to_string(),
        }),
        Err(error) => Err(io_error(error)),
    }
}

/// A run of [`Concat`] after the scan and the selection, before the generation:
/// what [`Concat::plan`] returns.
///
/// ```
/// use cfc_core::Concat;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let project = tempfile::tempdir()?;
/// # std::fs::write(project.path().join("a.txt"), "text\n")?;
/// # let root = project.path();
/// let plan = Concat::new(root).plan()?;
/// if plan.estimated_size() > 10 * 1024 * 1024 {
///     return Err("that is more than fits into the context".into());
/// }
/// let output = plan.run()?;
/// # assert!(output.document.contains("text\n"));
/// # Ok(())
/// # }
/// ```
pub struct ConcatPlan<'a> {
    request: GenerationRequest,
    /// The sizes of `request.selected_files`, in their order; `None` where the
    /// size of a file is not known.
    selected_sizes: Vec<Option<u64>>,
    /// What became of the files of the run that have changed, for a run over the
    /// changed files; empty otherwise.
    changes: HashMap<PathBuf, Change>,
    /// The diff the document is to show, yet to be fetched.
    diff: Option<PlannedDiff>,
    /// What fitting the selection into a budget of tokens has left to say, for a
    /// run with one.
    fitted: Option<FittedPlan>,
    /// The files that pass the filters and get no block in the document.
    left_out: Vec<ReportedFile>,
    /// The files of the project that were left aside ([`Concat::exclude_files`]).
    excluded: Vec<PathBuf>,
    /// See [`ConcatPlan::hidden_by_ignore_files_above`].
    hidden_by_ignore_files_above: Vec<PathBuf>,
    cancellation: CancellationToken,
    on_progress: Option<ProgressCallback<'a>>,
}

/// The selection of a run with a budget of tokens ([`Concat::token_budget`]), as
/// it was fitted into it.
struct FittedPlan {
    /// The most tokens the document may hold.
    budget: u64,
    /// The tokens of the document.
    tokens: u64,
    /// The size of the document, in bytes.
    bytes: u64,
    /// What the document embeds for each of the selected files, in their order;
    /// `None` for a directory. Read when the files were fitted.
    bodies: Vec<Option<Body>>,
}

/// The diff of a run over the changed files that was asked for one: what it will
/// be made of when the document is built. A plan does not fetch it.
struct PlannedDiff {
    /// Fetches the parts of the wanted files.
    source: DiffSource,
    /// The changed files the diff has a part for, if there is something to
    /// compare them with: those the document has a block for, and those that are
    /// gone.
    wanted: HashSet<PathBuf>,
    /// Of the wanted files, those the disk spells otherwise than the source of
    /// the changes names them: by the name of the source, the name on disk,
    /// which is where the file stands in the order of the document.
    spelled: HashMap<PathBuf, PathBuf>,
    /// The changed files that were left out of the document, each with the line
    /// that stands in the diff for its part.
    left_out_of_it: Vec<(PathBuf, String)>,
}

impl PlannedDiff {
    /// Fetches the diff: the parts and the lines that stand for parts, in the
    /// order of the paths. `None` if there is nothing to show. The parts together
    /// weigh at most `limit` bytes, or the diff is refused
    /// ([`CoreError::OutputTooLarge`]): a document that may weigh no more could
    /// not hold them.
    fn fetch(self, limit: u64, cancel: &CancellationToken) -> Result<Option<String>, CoreError> {
        let parts = (self.source)(&DiffQuery {
            wanted: &self.wanted,
            limit,
            cancel,
        })?;
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let mut pieces: Vec<(PathBuf, String)> = parts
            .into_iter()
            .map(|(named, part)| match self.spelled.get(&named) {
                Some(on_disk) => (on_disk.clone(), part),
                None => (named, part),
            })
            .chain(self.left_out_of_it)
            .collect();
        pieces.sort_by(|a, b| a.0.cmp(&b.0));
        let mut diff = String::with_capacity(pieces.iter().map(|(_, piece)| piece.len() + 1).sum());
        for (_, piece) in &pieces {
            diff += piece;
            if !piece.ends_with('\n') {
                diff.push('\n');
            }
        }
        Ok((!diff.is_empty()).then_some(diff))
    }
}

impl ConcatPlan<'_> {
    /// The project root as an absolute path, under the name it was given
    /// (see [`Concat::new`]).
    pub fn root(&self) -> &Path {
        &self.request.root_path
    }

    /// The files the document will have a block for, in the order of the document.
    pub fn files(&self) -> &[PathBuf] {
        &self.request.selected_files
    }

    /// The files that pass the filters and will not be in the document, with the
    /// reason: binary files (unless they get a marker,
    /// [`Concat::binary_markers`]), files beyond the size limit, and what a run
    /// that keeps to its project leaves aside ([`Concat::keep_to_project`]). Also
    /// the directories that were named ([`Concat::only_files`]) and that the scan
    /// does not list ([`SkipReason::Ignored`]), and, for a run over the changed
    /// files, the files that were deleted ([`SkipReason::Deleted`]).
    pub fn left_out(&self) -> &[ReportedFile] {
        &self.left_out
    }

    /// The files of the project that were left aside because
    /// [`Concat::exclude_files`] named them, sorted by path: files the scan listed,
    /// which would have been part of the tree and candidates for the document.
    pub fn excluded(&self) -> &[PathBuf] {
        &self.excluded
    }

    /// Why there is nothing, where the reason does not show in the project: the
    /// ignore files of the directories above the project (git applies them to a
    /// project below the root of its repository, see
    /// [`Concat::ignore_files`]) that between them hid every entry of it, sorted
    /// by path. Empty unless the scan listed nothing at all, no file is selected,
    /// and such files hid entries: a `.gitignore` with `*` in a home directory
    /// that is a repository does that to every directory below it. A front end
    /// tells its caller ([`Report::hidden_by_ignore_files_above`] is the same for
    /// the run); [`Concat::ignore_files`]`(false)` lists what they hide.
    pub fn hidden_by_ignore_files_above(&self) -> &[PathBuf] {
        &self.hidden_by_ignore_files_above
    }

    /// What the document will say about the changes of its files, for a run over
    /// the changed files (`Concat::changed`, with the feature `git`): the list of
    /// them. `None` for any other run. The diff, if the run was asked for one, is
    /// not fetched for a plan: it is no part of this, and none of
    /// [`estimated_size`](Self::estimated_size). (Unless the run has a budget of
    /// tokens, [`Concat::token_budget`], of which the diff takes its part: then
    /// it is fetched for the plan, and is part of both.)
    pub fn changes(&self) -> Option<&ChangesSection> {
        self.request.changes.as_ref()
    }

    /// The sum of the sizes of the files the document will have a block for, in
    /// bytes, as far as they are known ([`ReportedFile::size`]): what the selection
    /// weighs before it is laid out.
    pub fn selected_bytes(&self) -> u64 {
        self.selected_sizes.iter().flatten().sum()
    }

    /// What the [`Report`] of a run is expected to list, before a file has been
    /// read: every file that passes the filters, sorted by path. The files of
    /// [`files`](Self::files) are named as being in the document with their content
    /// (whether a file can be read shows when it is read: the report of the run
    /// says so then), those of [`left_out`](Self::left_out) with their reason. Each
    /// has the path the document shows for it.
    pub fn expected_files(&self) -> Result<Vec<ReportedFile>, CoreError> {
        let request = &self.request;
        let mut files = self.left_out.clone();
        files.reserve(request.selected_files.len());
        // What a plan with a budget has read of its files, it knows.
        let mut bodies = self.fitted.iter().flat_map(|fitted| &fitted.bodies);
        for (path, size) in request.selected_files.iter().zip(&self.selected_sizes) {
            let (in_document, skipped) = match (&self.fitted, bodies.next()) {
                (None, _) => (true, None),
                (Some(_), Some(Some(body))) => (true, body.skipped.clone()),
                (Some(_), _) => (false, Some(SkipReason::Directory)),
            };
            files.push(ReportedFile {
                display_path: display_path(path, &request.root_path, request.use_relative_paths)?,
                path: path.clone(),
                size: *size,
                in_document,
                skipped,
                change: self.changes.get(path).cloned(),
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// What the document will weigh, in bytes: an estimate from the sizes the scan
    /// has recorded, a few bytes per file on the high side for files that have not
    /// changed since (see [`FileHandler::estimate_output_size`]). No file has been
    /// read for it. For a run with a budget of tokens ([`Concat::token_budget`]),
    /// which has read its files, it is the size of the document.
    pub fn estimated_size(&self) -> u64 {
        self.request.expected_output_size
    }

    /// The most tokens the document may hold, for a run with a budget
    /// ([`Concat::token_budget`]); `None` for any other run.
    pub fn token_budget(&self) -> Option<u64> {
        self.fitted.as_ref().map(|fitted| fitted.budget)
    }

    /// The tokens of the document, for a run with a budget
    /// ([`Concat::token_budget`]): counted when the files were fitted into it, and
    /// what [`token_counter`](crate::token_counter) counts for the document.
    /// `None` for any other run, which has read no file yet.
    pub fn tokens(&self) -> Option<u64> {
        self.fitted.as_ref().map(|fitted| fitted.tokens)
    }

    /// What the generation is asked for: the request the plan hands to
    /// [`FileHandler`].
    pub fn request(&self) -> &GenerationRequest {
        &self.request
    }

    /// The token the generation is cancelled through: the one of the run the plan
    /// is of ([`Concat::cancel_with`]).
    #[cfg(feature = "tokio")]
    pub(crate) fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// The plan with another token to cancel its generation through.
    #[cfg(feature = "tokio")]
    pub(crate) fn cancel_with(mut self, token: CancellationToken) -> Self {
        self.cancellation = token;
        self
    }

    /// Generates the document and returns it with its [`Report`]. See
    /// [`Concat::run`].
    pub fn run(self) -> Result<Concatenation, CoreError> {
        let (document, report) = self.generate(|request, read, cancellation, on_file| {
            let document = match read {
                Some(bodies) => {
                    FileHandler::generate_preloaded(request, bodies, cancellation, on_file)?
                }
                None => FileHandler::generate(request, cancellation, on_file)?,
            };
            let bytes = document.len() as u64;
            Ok((document, bytes))
        })?;
        Ok(Concatenation { document, report })
    }

    /// Generates the document into `writer` and returns the [`Report`]. See
    /// [`Concat::write_to`].
    pub fn write_to(self, writer: impl io::Write) -> Result<Report, CoreError> {
        let ((), report) = self.generate(|request, read, cancellation, on_file| {
            let bytes = match read {
                Some(bodies) => {
                    FileHandler::write_preloaded(request, bodies, writer, cancellation, on_file)?
                }
                None => FileHandler::write(request, writer, cancellation, on_file)?,
            };
            Ok(((), bytes))
        })?;
        Ok(report)
    }

    /// Lets `generate` build the document (it returns what it built, and the size
    /// of the document), and puts together the report from what the generation
    /// tells about its files. `generate` is handed what the plan has read of the
    /// files already, if it has read them (a plan with a budget of tokens).
    fn generate<T>(
        self,
        generate: impl FnOnce(
            GenerationRequest,
            Option<Vec<Option<Body>>>,
            &CancellationToken,
            &mut dyn FnMut(&AppendedFile<'_>),
        ) -> Result<(T, u64), CoreError>,
    ) -> Result<(T, Report), CoreError> {
        let Self {
            mut request,
            selected_sizes,
            changes,
            diff,
            fitted,
            left_out: mut files,
            excluded: _,
            hidden_by_ignore_files_above,
            cancellation,
            mut on_progress,
        } = self;
        // A plan that has fitted its files into a budget knows the size of its
        // document: one that is too large is refused before a byte of it is
        // written.
        if let Some(fitted) = &fitted {
            if fitted.bytes > request.max_output_size {
                return Err(CoreError::OutputTooLarge {
                    limit: request.max_output_size,
                });
            }
        }
        // The diff, for the files it turned out to be of: fetched now that a
        // document is built, and held to the limit of that document.
        if let (Some(diff), Some(section)) = (diff, request.changes.as_mut()) {
            section.diff = diff.fetch(request.max_output_size, &cancellation)?;
        }
        let (root, format) = (request.root_path.clone(), request.format);
        let relative_paths = request.use_relative_paths;
        // The selection, to account for each of its entries: the generation reports
        // the files it appends and passes over a directory without a word.
        let selection = request.selected_files.clone();
        let selected = selection.len();
        files.reserve(selected);
        // How many entries of the selection have been dealt with, and what the
        // document weighed after the last block.
        let mut appended = 0;
        let mut bytes_written = 0;
        // The entries the generation did not report, up to `until`: directories.
        let pass_over = |appended: &mut usize,
                         bytes_written: u64,
                         until: usize,
                         files: &mut Vec<ReportedFile>,
                         on_progress: &mut Option<ProgressCallback<'_>>| {
            while *appended < until {
                let path = &selection[*appended];
                let size = selected_sizes.get(*appended).copied().flatten();
                *appended += 1;
                // A path of the selection is one below the root, so it can be shown.
                let display_path = display_path(path, &root, relative_paths)
                    .unwrap_or_else(|_| path.display().to_string());
                if let Some(on_progress) = on_progress.as_mut() {
                    on_progress(Progress::PassedOver {
                        path,
                        display_path: &display_path,
                        reason: &SkipReason::Directory,
                        bytes_written,
                        appended: *appended,
                        selected,
                    });
                }
                files.push(ReportedFile {
                    change: changes.get(path).cloned(),
                    path: path.clone(),
                    display_path,
                    size,
                    in_document: false,
                    skipped: Some(SkipReason::Directory),
                });
            }
        };

        let (token_budget, tokens, read) = match fitted {
            Some(fitted) => (
                Some(fitted.budget),
                Some(fitted.tokens),
                Some(fitted.bodies),
            ),
            None => (None, None, None),
        };
        let (output, bytes) = generate(request, read, &cancellation, &mut |file| {
            // The generation reports in the order of the selection: what lies
            // before this file and was not reported has no block.
            let position = selection[appended..]
                .iter()
                .position(|path| path == file.path)
                .map_or(appended, |ahead| appended + ahead);
            pass_over(
                &mut appended,
                bytes_written,
                position,
                &mut files,
                &mut on_progress,
            );
            bytes_written = file.bytes_written;
            let size = selected_sizes.get(appended).copied().flatten();
            appended += 1;
            files.push(ReportedFile {
                path: file.path.to_path_buf(),
                display_path: file.display_path.to_string(),
                size,
                in_document: true,
                skipped: file.skipped.cloned(),
                change: changes.get(file.path).cloned(),
            });
            if let Some(on_progress) = on_progress.as_mut() {
                on_progress(Progress::Appended {
                    file: *file,
                    appended,
                    selected,
                });
            }
        })?;
        // And what lies behind the last file.
        pass_over(
            &mut appended,
            bytes_written,
            selected,
            &mut files,
            &mut on_progress,
        );

        // One list, in the order of the document.
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((
            output,
            Report {
                root,
                format,
                bytes,
                tokens,
                token_budget,
                files,
                hidden_by_ignore_files_above,
            },
        ))
    }
}

/// A document and what there is to say about it: what [`Concat::run`] returns.
/// More fields may follow.
///
/// To count the tokens of the document, hand it to
/// [`token_counter::count_tokens`](crate::token_counter::count_tokens).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Concatenation {
    /// The document.
    pub document: String,
    /// What it is made of.
    pub report: Report,
}

/// What a run of [`Concat`] has put into its document, and what it has not. More
/// fields may follow.
///
/// With the feature `serde` the report can be serialized: it is the structured
/// output of a run (there is no JSON document format). A path that is not valid
/// Unicode cannot be serialized by every format; `display_path` always can.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Report {
    /// The project root as an absolute path, under the name it was given
    /// (see [`Concat::new`]).
    pub root: PathBuf,
    /// The layout of the document.
    pub format: Format,
    /// The size of the document, in bytes.
    pub bytes: u64,
    /// The tokens of the document, for a run with a budget of tokens
    /// ([`Concat::token_budget`]), which has counted them to fit the files; `None`
    /// for any other run (see [`Concatenation`] for how to count them).
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub tokens: Option<u64>,
    /// The most tokens the document was allowed to hold
    /// ([`Concat::token_budget`]); `None` for a run without a budget.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub token_budget: Option<u64>,
    /// Every file that passed the filters, sorted by path: those in the document
    /// (in its order), and those that were left out of it.
    pub files: Vec<ReportedFile>,
    /// The ignore files above the project that hid every entry of it, if that is
    /// why the document has no file: see
    /// [`ConcatPlan::hidden_by_ignore_files_above`]. Empty otherwise.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Vec::is_empty")
    )]
    pub hidden_by_ignore_files_above: Vec<PathBuf>,
}

impl Report {
    /// The files whose content the document holds.
    pub fn embedded(&self) -> impl Iterator<Item = &ReportedFile> {
        self.files.iter().filter(|file| file.skipped.is_none())
    }

    /// The files whose content the document does not hold, each with the reason
    /// (`skipped`) and whether the document has a marker for it (`in_document`).
    /// A selected entry that turned out to be a directory (a link to one) is among
    /// them, with [`SkipReason::Directory`] and no block in the document.
    pub fn skipped(&self) -> impl Iterator<Item = &ReportedFile> {
        self.files.iter().filter(|file| file.skipped.is_some())
    }
}

/// A file in the [`Report`] of a run. More fields may follow.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReportedFile {
    /// The file.
    pub path: PathBuf,
    /// The path the document shows for it (or would show).
    pub display_path: String,
    /// The size of the file in bytes, as the scan found it (for a file that was
    /// named and that the scan did not list: as the file system reported it when
    /// the run was planned). `None` if it is not known: the file is not there.
    /// This is the file on disk, not what the document holds of it.
    #[cfg_attr(feature = "serde", serde(default))]
    pub size: Option<u64>,
    /// `true` if the document has a block for the file: with its content, or with a
    /// marker if `skipped` names a reason.
    pub in_document: bool,
    /// Why the content of the file is not in the document; `None` if it is.
    pub skipped: Option<SkipReason>,
    /// What became of the file, for a run over the changed files
    /// (`Concat::changed`, with the feature `git`); `None` for any other run.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub change: Option<Change>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// The time every header of these tests names.
    const THEN: &str = "2026-01-02 03:04:05";

    /// A project named `project`:
    ///
    /// ```text
    /// project/
    /// ├── docs/guide.md         "# Guide\nSee main.\n"
    /// ├── empty/                (no file below it)
    /// ├── src/lib.rs            "pub fn lib() {}\n"
    /// ├── src/main.rs           "fn main() { lib(); }\n"
    /// ├── target/out.log        (ignored by .gitignore)
    /// ├── .gitignore            "target/\n"
    /// ├── logo.png              (binary)
    /// ├── notes.txt             "Main points\n"
    /// └── video.mp4             (40 bytes, binary by its extension)
    /// ```
    fn project() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        for directory in ["docs", "empty", "src", "target"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        fs::write(root.join("docs/guide.md"), "# Guide\nSee main.\n").unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn lib() {}\n").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() { lib(); }\n").unwrap();
        fs::write(root.join("target/out.log"), "built\n").unwrap();
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        fs::write(root.join("logo.png"), [0x89, b'P', b'N', b'G', 0, 1, 2]).unwrap();
        fs::write(root.join("notes.txt"), "Main points\n").unwrap();
        fs::write(root.join("video.mp4"), [7u8; 40]).unwrap();
        (dir, root)
    }

    /// A run over `root` whose document is the same every time.
    fn concat(root: &Path) -> Concat<'static> {
        Concat::new(root).header(Header::Timestamp(THEN.to_string()))
    }

    /// The names of the files below `root`, as `src/main.rs`.
    fn names<'a>(root: &Path, paths: impl IntoIterator<Item = &'a PathBuf>) -> Vec<String> {
        paths
            .into_iter()
            .map(|path| {
                let relative = path.strip_prefix(root).unwrap();
                relative.to_string_lossy().replace('\\', "/")
            })
            .collect()
    }

    fn embedded(root: &Path, report: &Report) -> Vec<String> {
        names(root, report.embedded().map(|file| &file.path))
    }

    /// A plan names the files as the report of its run does, where every selected
    /// file can be read.
    #[test]
    fn a_plan_expects_the_files_its_run_reports() {
        let (_dir, root) = project();
        for relative_paths in [true, false] {
            let plan = concat(&root).relative_paths(relative_paths).plan().unwrap();
            let expected = plan.expected_files().unwrap();
            assert_eq!(
                expected.iter().filter(|file| file.in_document).count(),
                plan.files().len()
            );
            assert!(expected
                .iter()
                .any(|file| file.skipped == Some(SkipReason::Binary)));
            let report = plan.write_to(io::sink()).unwrap();
            assert_eq!(expected, report.files);
        }
    }

    /// The facade adds nothing of its own: its document is the one the building
    /// blocks produce when they are put together by hand.
    #[test]
    fn the_document_is_that_of_the_building_blocks() {
        let (_dir, root) = project();
        let cancel = CancellationToken::new();

        let listing = DirectoryScanner::new(HashSet::from(["*.md".to_string()]))
            .scan(&ScanRequest::project(&root, None), &cancel, |_| {})
            .unwrap();
        let selected = select_files(&listing.items, |item| !item.is_binary);
        let by_hand = FileHandler::generate(
            GenerationRequest::new(&root, selected)
                .with_tree(listing.items, HashSet::new())
                .with_header(Header::Timestamp(THEN.to_string())),
            &cancel,
            |_| {},
        )
        .unwrap();

        let output = concat(&root).ignore(["*.md"]).run().unwrap();

        assert_eq!(output.document, by_hand);
        // The separator of paths is that of the platform; spelled out for one.
        #[cfg(unix)]
        assert_eq!(
            output.document,
            "# CFC Output - Generated: 2026-01-02 03:04:05\n\
             # Total files: 4\n\
             \n\
             # DIRECTORY TREE\n\
             =====================\n\
             project/\n\
             ├── 📁 docs\n\
             ├── 📁 empty\n\
             ├── 📁 src\n\
             │   ├── 📄 lib.rs\n\
             │   └── 📄 main.rs\n\
             ├── 📄 .gitignore\n\
             ├── 📄 logo.png\n\
             ├── 📄 notes.txt\n\
             └── 📄 video.mp4\n\
             =====================\n\
             \n\
             project/.gitignore\n===FILE-START===\ntarget/\n---FILE-END-----\n\n\
             project/notes.txt\n===FILE-START===\nMain points\n---FILE-END-----\n\n\
             project/src/lib.rs\n===FILE-START===\npub fn lib() {}\n---FILE-END-----\n\n\
             project/src/main.rs\n===FILE-START===\nfn main() { lib(); }\n---FILE-END-----\n\n"
        );
    }

    #[test]
    fn the_report_says_what_the_document_is_made_of() {
        let (_dir, root) = project();

        let output = concat(&root).run().unwrap();
        let report = &output.report;

        assert_eq!(report.root, root);
        assert_eq!(report.format, Format::Plain);
        assert_eq!(report.bytes, output.document.len() as u64);
        assert_eq!(
            embedded(&root, report),
            [
                ".gitignore",
                "docs/guide.md",
                "notes.txt",
                "src/lib.rs",
                "src/main.rs"
            ]
        );
        // The binary files are named, and are not in the document.
        let skipped: Vec<_> = report.skipped().collect();
        assert_eq!(
            names(&root, skipped.iter().map(|file| &file.path)),
            ["logo.png", "video.mp4"]
        );
        for file in skipped {
            assert_eq!(file.skipped, Some(SkipReason::Binary));
            assert!(!file.in_document);
            assert!(!output.document.contains(&file.display_path));
        }
        // One list, sorted, with the paths as the document shows them.
        assert!(report.files.is_sorted_by(|a, b| a.path < b.path));
        for file in report.embedded() {
            assert!(file.in_document);
            let block = format!("\n{}\n===FILE-START===\n", file.display_path);
            assert!(output.document.contains(&block), "{}", file.display_path);
        }
        // What `.gitignore` excludes is no part of anything.
        assert!(!output.document.contains("out.log"));
    }

    #[test]
    fn binary_files_get_a_marker_on_request() {
        let (_dir, root) = project();

        let output = concat(&root)
            .binary_markers(true)
            .extension("png")
            .run()
            .unwrap();

        assert_eq!(output.report.files.len(), 1);
        let logo = &output.report.files[0];
        assert_eq!(logo.skipped, Some(SkipReason::Binary));
        assert!(logo.in_document);
        assert!(output.document.contains(&format!(
            "{}\n===FILE-START===\n[BINARY OR NON-UTF8 FILE - CONTENT SKIPPED]\n",
            logo.display_path
        )));
    }

    #[test]
    fn files_beyond_the_size_limit_are_reported_and_not_listed() {
        let (_dir, root) = project();

        let output = concat(&root).max_file_size(20).run().unwrap();

        assert_eq!(
            embedded(&root, &output.report),
            [".gitignore", "docs/guide.md", "notes.txt", "src/lib.rs"]
        );
        let too_large: Vec<_> = output
            .report
            .skipped()
            .filter(|file| matches!(file.skipped, Some(SkipReason::TooLarge { .. })))
            .collect();
        assert_eq!(
            names(&root, too_large.iter().map(|file| &file.path)),
            ["src/main.rs", "video.mp4"]
        );
        assert_eq!(
            too_large[0].skipped,
            Some(SkipReason::TooLarge { size: 21 })
        );
        assert!(too_large.iter().all(|file| !file.in_document));
        // The scan has not listed them, so the tree does not show them.
        assert!(!output.document.contains("main.rs"));
    }

    #[test]
    fn the_filters_decide_what_is_embedded_and_reported() {
        let (_dir, root) = project();
        let run = |concat: Concat<'_>| {
            let report = concat.run().unwrap().report;
            names(&root, report.files.iter().map(|file| &file.path))
        };

        assert_eq!(
            run(concat(&root).extension("rs")),
            ["src/lib.rs", "src/main.rs"]
        );
        assert_eq!(
            run(concat(&root).extension(".RS")),
            ["src/lib.rs", "src/main.rs"]
        );
        assert_eq!(run(concat(&root).extension("no extension")), [".gitignore"]);
        assert_eq!(run(concat(&root).name_contains("MAIN")), ["src/main.rs"]);
        assert_eq!(
            run(concat(&root).name_contains("MAIN").case_sensitive(true)),
            Vec::<String>::new()
        );
        assert_eq!(
            run(concat(&root).name_contains("o")),
            [".gitignore", "logo.png", "notes.txt", "video.mp4"]
        );
        assert_eq!(
            run(concat(&root).name_contains("o").extension("txt")),
            ["notes.txt"]
        );
        // Blank filters are no filters.
        assert_eq!(run(concat(&root).name_contains(" ").extension("")).len(), 7);

        // The content: binary files have none that could match.
        assert_eq!(
            run(concat(&root).content_contains("main")),
            ["docs/guide.md", "notes.txt", "src/main.rs"]
        );
        assert_eq!(
            run(concat(&root).content_contains("main").case_sensitive(true)),
            ["docs/guide.md", "src/main.rs"]
        );
        assert_eq!(
            run(concat(&root).content_contains("main").extension("rs")),
            ["src/main.rs"]
        );
        assert_eq!(run(concat(&root).content_contains("   ")).len(), 7);
        assert_eq!(
            run(concat(&root).content_contains("nowhere")),
            Vec::<String>::new()
        );
        // A file beyond the limit has no content to match either.
        assert_eq!(
            run(concat(&root).content_contains("main").max_file_size(20)),
            ["docs/guide.md", "notes.txt"]
        );
    }

    /// A filter narrows the files down, not the tree: that shows the project.
    #[test]
    fn the_tree_shows_the_project_whatever_is_selected() {
        let (_dir, root) = project();
        let tree_of = |document: &str| {
            let (_, rest) = document.split_once("=====================\n").unwrap();
            rest.split_once("=====================\n")
                .unwrap()
                .0
                .to_string()
        };

        let all = concat(&root).run().unwrap().document;
        let filtered = concat(&root).extension("md").run().unwrap().document;
        assert_eq!(tree_of(&filtered), tree_of(&all));
        assert!(tree_of(&all).contains("📁 empty\n"));

        // Patterns of the tree hide from the tree only.
        let hidden = concat(&root).tree_ignore(["src/", "*.png"]).run().unwrap();
        let tree = tree_of(&hidden.document);
        assert!(!tree.contains("src") && !tree.contains("logo.png"));
        assert!(embedded(&root, &hidden.report).contains(&"src/main.rs".to_string()));

        let pruned = concat(&root).prune_empty_directories(true).run().unwrap();
        let tree = tree_of(&pruned.document);
        assert!(!tree.contains("empty") && tree.contains("📁 docs\n"));

        // Patterns of the scan take a file out of everything.
        let ignored = concat(&root)
            .ignore(["src/"])
            .ignore(["*.md"])
            .run()
            .unwrap();
        assert!(!ignored.document.contains("src"));
        assert_eq!(
            embedded(&root, &ignored.report),
            [".gitignore", "notes.txt"]
        );

        let without = concat(&root).tree(false).run().unwrap().document;
        assert!(!without.contains("DIRECTORY TREE"));
        assert!(without.starts_with(&format!(
            "# CFC Output - Generated: {THEN}\n# Total files: 5\n\nproject"
        )));
    }

    #[test]
    fn paths_are_shown_from_the_project_or_in_full() {
        let (_dir, root) = project();
        let display_paths = |concat: Concat<'_>| -> Vec<String> {
            let report = concat.extension("txt").run().unwrap().report;
            report
                .files
                .into_iter()
                .map(|file| file.display_path)
                .collect()
        };

        assert_eq!(
            display_paths(concat(&root)),
            [Path::new("project").join("notes.txt").display().to_string()]
        );
        assert_eq!(
            display_paths(concat(&root).relative_paths(false)),
            [root.join("notes.txt").display().to_string()]
        );
    }

    /// A root keeps the name it is given and becomes absolute; nothing of how the
    /// file system would spell it shows.
    #[test]
    fn the_root_is_shown_as_it_was_given() {
        let (_dir, root) = project();

        // `.` names the same directory.
        let plan = concat(&root.join(".")).plan().unwrap();
        assert_eq!(plan.root(), root);

        let output = concat(&root)
            .relative_paths(false)
            .extension("txt")
            .run()
            .unwrap();
        assert_eq!(output.report.root, root);
        let shown = &output.report.files[0].display_path;
        assert_eq!(*shown, root.join("notes.txt").display().to_string());
        // Not the form Windows resolves a path to (`\\?\C:\...`).
        for text in [output.report.root.display().to_string(), shown.clone()] {
            assert!(!text.starts_with(r"\\?\"), "{text}");
        }
        assert!(output
            .document
            .contains("=====================\nproject/\n"));
    }

    /// A root with `..` in it is the directory the file system says it is.
    #[test]
    fn a_root_with_steps_to_a_parent_is_resolved() {
        let (_dir, root) = project();
        let roundabout = root.join("src").join("..");

        let plan = concat(&roundabout).plan().unwrap();

        let resolved = plan.root().to_path_buf();
        assert!(resolved.is_absolute());
        assert!(!resolved
            .components()
            .any(|component| component == Component::ParentDir));
        assert_eq!(resolved.file_name(), root.file_name());
        assert_eq!(
            resolved.canonicalize().unwrap(),
            root.canonicalize().unwrap()
        );
        // The paths are shown from the project, so the document is the same.
        let output = plan.run().unwrap();
        assert_eq!(output.document, concat(&root).run().unwrap().document);
    }

    /// A link to a directory is a project under the name of the link.
    #[cfg(unix)]
    #[test]
    fn a_root_that_is_a_link_is_scanned_and_shown_under_its_name() {
        let (dir, root) = project();
        let link = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &link).unwrap();

        let output = concat(&link).run().unwrap();

        assert_eq!(output.report.root, link);
        assert_eq!(
            names(&link, output.report.embedded().map(|file| &file.path)),
            [
                ".gitignore",
                "docs/guide.md",
                "notes.txt",
                "src/lib.rs",
                "src/main.rs"
            ]
        );
        assert!(output.document.contains("=====================\nalias/\n"));
        // The project as it is under its own name, apart from the name.
        let direct = concat(&root).run().unwrap().document;
        assert_eq!(output.document.replace("alias/", "project/"), direct);
    }

    #[test]
    fn a_root_that_is_no_directory_is_an_error() {
        let (_dir, root) = project();

        let missing = concat(&root.join("nowhere")).run().unwrap_err();
        assert!(
            matches!(&missing, CoreError::Io { path, .. } if path.ends_with("nowhere")),
            "{missing:?}"
        );
        let file = concat(&root.join("notes.txt")).run().unwrap_err();
        assert!(
            matches!(&file, CoreError::Io { path, message }
                if path.ends_with("notes.txt") && message == "not a directory"),
            "{file:?}"
        );
    }

    #[test]
    fn a_plan_says_what_a_run_would_do_without_reading_a_file() {
        let (_dir, root) = project();

        let plan = concat(&root).plan().unwrap();

        assert_eq!(plan.root(), root);
        assert_eq!(
            names(&root, plan.files()),
            [
                ".gitignore",
                "docs/guide.md",
                "notes.txt",
                "src/lib.rs",
                "src/main.rs"
            ]
        );
        assert_eq!(
            names(&root, plan.left_out().iter().map(|file| &file.path)),
            ["logo.png", "video.mp4"]
        );
        assert_eq!(plan.request().format, Format::Plain);
        let estimate = plan.estimated_size();
        let size = plan.run().unwrap().report.bytes;
        assert!(
            size <= estimate && estimate < size + 1000,
            "{size} vs. {estimate}"
        );

        // The files may be gone by the time the plan runs: it has not opened them.
        let plan = concat(&root).plan().unwrap();
        fs::remove_file(root.join("notes.txt")).unwrap();
        let output = plan.run().unwrap();
        let notes = output
            .report
            .skipped()
            .find(|file| file.path.ends_with("notes.txt"))
            .unwrap();
        assert!(matches!(notes.skipped, Some(SkipReason::Unreadable { .. })));
        assert!(notes.in_document);
    }

    /// Streaming is the same run: the same bytes and the same report, in every
    /// format.
    #[test]
    fn the_written_document_is_the_returned_one() {
        let (_dir, root) = project();
        for &format in Format::ALL {
            let configured = || {
                concat(&root)
                    .format(format)
                    .binary_markers(true)
                    .tree_ignore(["empty"])
            };
            let output = configured().run().unwrap();

            let mut written = Vec::new();
            let report = configured().write_to(&mut written).unwrap();

            assert!(written == output.document.as_bytes(), "{format}");
            assert_eq!(report, output.report, "{format}");
            assert_eq!(report.format, format);
            assert_eq!(report.bytes, written.len() as u64);
        }
    }

    #[test]
    fn the_header_can_be_left_out_and_the_document_is_reproducible() {
        let (_dir, root) = project();
        for &format in Format::ALL {
            let run = || {
                concat(&root)
                    .format(format)
                    .header(Header::None)
                    .run()
                    .unwrap()
            };
            let document = run().document;
            assert_eq!(document, run().document, "{format}");
            assert!(!document.contains("Generated") && !document.contains("generated="));
        }
    }

    #[test]
    fn a_document_beyond_the_limit_is_refused() {
        let (_dir, root) = project();
        let size = concat(&root).run().unwrap().report.bytes;

        let fits = concat(&root).max_output_size(size).run().unwrap();
        assert_eq!(fits.report.bytes, size);

        let limit = size - 1;
        let refused = concat(&root).max_output_size(limit).run().unwrap_err();
        assert_eq!(refused, CoreError::OutputTooLarge { limit });

        // Streaming: the writer holds the beginning of the document, within the
        // limit, up to the end of the last file that fitted.
        let mut written = Vec::new();
        let mut ends = Vec::new();
        let refused = concat(&root)
            .max_output_size(limit)
            .on_progress(|progress| {
                if let Progress::Appended { file, .. } = progress {
                    ends.push(file.bytes_written);
                }
            })
            .write_to(&mut written)
            .unwrap_err();
        assert_eq!(refused, CoreError::OutputTooLarge { limit });
        assert_eq!(ends.len(), 4, "the fifth file did not fit");
        assert_eq!(written.len() as u64, ends[3]);
        assert!(fits.document.as_bytes().starts_with(&written));

        // The plan tells beforehand: its estimate is not below the size.
        assert!(concat(&root).plan().unwrap().estimated_size() >= size);
    }

    #[test]
    fn a_run_that_is_cancelled_before_it_begins_reads_nothing() {
        let (_dir, root) = project();
        let token = CancellationToken::new();
        token.cancel();
        let mut reports = 0;

        let result = concat(&root)
            .cancel_with(token)
            .on_progress(|_| reports += 1)
            .run();

        assert_eq!(result.unwrap_err(), CoreError::Cancelled);
        assert_eq!(reports, 0);
    }

    #[test]
    fn a_run_is_cancelled_between_two_files() {
        let (_dir, root) = project();
        for &format in Format::ALL {
            let token = CancellationToken::new();
            let mut written = Vec::new();
            let mut end_of_second = 0;

            let result = concat(&root)
                .format(format)
                .cancel_with(token.clone())
                .on_progress(|progress| {
                    if let Progress::Appended {
                        file, appended: 2, ..
                    } = progress
                    {
                        end_of_second = file.bytes_written;
                        token.cancel();
                    }
                })
                .write_to(&mut written);

            assert_eq!(result.unwrap_err(), CoreError::Cancelled, "{format}");
            assert_eq!(written.len() as u64, end_of_second, "{format}");
            let whole = concat(&root).format(format).run().unwrap().document;
            assert!(whole.as_bytes().starts_with(&written), "{format}");
        }
    }

    /// Cancelled from its first report, a run ends there, whatever it was doing: it
    /// reports nothing further and returns no document.
    #[test]
    fn a_run_ends_with_the_report_it_is_cancelled_from() {
        let (_dir, root) = project();
        // Enough entries for the scan to report, if it takes its time (it reports
        // from time to time); if it does not, the first report is the first file.
        for number in 0..3000 {
            fs::write(root.join("empty").join(format!("{number}.txt")), "main").unwrap();
        }
        let token = CancellationToken::new();
        let mut reports = 0;

        let result = concat(&root)
            .content_contains("main")
            .cancel_with(token.clone())
            .on_progress(|_| {
                reports += 1;
                token.cancel();
            })
            .run();

        assert_eq!(result.unwrap_err(), CoreError::Cancelled);
        assert_eq!(reports, 1);
    }

    #[test]
    fn progress_is_reported_per_file_in_the_order_of_the_document() {
        let (_dir, root) = project();
        let mut appended_files = Vec::new();

        let output = concat(&root)
            .on_progress(|progress| {
                if let Progress::Appended {
                    file,
                    appended,
                    selected,
                } = progress
                {
                    appended_files.push((file.path.to_path_buf(), appended, selected));
                }
            })
            .run()
            .unwrap();

        let expected: Vec<_> = output
            .report
            .embedded()
            .enumerate()
            .map(|(index, file)| (file.path.clone(), index + 1, 5))
            .collect();
        assert_eq!(appended_files, expected);
    }

    /// The facade can be moved to another thread with what it borrows.
    #[test]
    fn a_run_can_be_sent_to_another_thread() {
        let (_dir, root) = project();
        let mut files = 0;
        let run = concat(&root).on_progress(|progress| {
            if matches!(progress, Progress::Appended { .. }) {
                files += 1;
            }
        });

        let report = std::thread::scope(|scope| {
            scope
                .spawn(move || run.write_to(io::sink()))
                .join()
                .unwrap()
                .unwrap()
        });

        assert_eq!(report.embedded().count(), 5);
        assert_eq!(files, 5);
    }

    /// The report is the structured output of a run.
    #[cfg(feature = "serde")]
    #[test]
    fn a_report_is_serialized_as_json() {
        let (_dir, root) = project();
        fs::remove_file(root.join("video.mp4")).unwrap();
        let report = concat(&root)
            .ignore(["docs/", ".gitignore", "src/lib.rs"])
            .format(Format::Markdown)
            .max_file_size(20)
            .run()
            .unwrap()
            .report;

        let mut json = serde_json::to_value(&report).unwrap();
        // Paths as they are on every platform.
        let portable = |value: &mut serde_json::Value| {
            let path = Path::new(value.as_str().unwrap());
            let relative = path.strip_prefix(&root).unwrap_or(path);
            *value = relative.to_string_lossy().replace('\\', "/").into();
        };
        portable(&mut json["root"]);
        for file in json["files"].as_array_mut().unwrap() {
            portable(&mut file["path"]);
            portable(&mut file["display_path"]);
        }

        assert_eq!(
            json,
            serde_json::json!({
                "root": "",
                "format": "markdown",
                "bytes": report.bytes,
                "files": [
                    {
                        "path": "logo.png",
                        "display_path": "project/logo.png",
                        "size": 7,
                        "in_document": false,
                        "skipped": { "reason": "binary" }
                    },
                    {
                        "path": "notes.txt",
                        "display_path": "project/notes.txt",
                        "size": 12,
                        "in_document": true,
                        "skipped": null
                    },
                    {
                        "path": "src/main.rs",
                        "display_path": "project/src/main.rs",
                        "size": 21,
                        "in_document": false,
                        "skipped": { "reason": "too_large", "size": 21 }
                    }
                ]
            })
        );
        let back: Report = serde_json::from_value(serde_json::to_value(&report).unwrap()).unwrap();
        assert_eq!(back, report);
    }

    /// The files in the report of a run, as `src/main.rs`.
    fn reported(root: &Path, concat: Concat<'_>) -> Vec<String> {
        let report = concat.run().unwrap().report;
        names(root, report.files.iter().map(|file| &file.path))
    }

    const NOTHING: [&str; 0] = [];

    #[test]
    fn several_extensions_take_the_files_of_any_of_them() {
        let (_dir, root) = project();

        assert_eq!(
            reported(&root, concat(&root).extension("rs").extension("md")),
            ["docs/guide.md", "src/lib.rs", "src/main.rs"]
        );
        assert_eq!(
            reported(&root, concat(&root).extensions(["txt", ".PNG", ""])),
            ["logo.png", "notes.txt"]
        );
        assert_eq!(
            reported(&root, concat(&root).extensions(["rs", "no extension"])),
            [".gitignore", "src/lib.rs", "src/main.rs"]
        );
        // The name has to match as well, whatever the extension.
        assert_eq!(
            reported(
                &root,
                concat(&root).extensions(["rs", "md"]).name_contains("main")
            ),
            ["src/main.rs"]
        );
        // Blank extensions are no filters.
        assert_eq!(
            reported(&root, concat(&root).extensions(["", " "])).len(),
            7
        );
    }

    #[test]
    fn include_patterns_take_what_they_match() {
        let (_dir, root) = project();
        let all = reported(&root, concat(&root));

        assert_eq!(
            reported(&root, concat(&root).include(["src/"])),
            ["src/lib.rs", "src/main.rs"]
        );
        assert_eq!(
            reported(&root, concat(&root).include(["*.rs", "*.md"])),
            ["docs/guide.md", "src/lib.rs", "src/main.rs"]
        );
        // A negation takes back, whatever the order, ...
        assert_eq!(
            reported(&root, concat(&root).include(["!main.rs", "*.rs"])),
            ["src/lib.rs"]
        );
        assert_eq!(
            reported(&root, concat(&root).include(["!main.rs", "src/*"])),
            ["src/lib.rs"]
        );
        // ... but, as for ignore patterns, not out of a directory taken as a whole.
        assert_eq!(
            reported(&root, concat(&root).include(["!main.rs", "src/"])),
            ["src/lib.rs", "src/main.rs"]
        );
        // Anchored at the root, and adding up over several calls.
        assert_eq!(
            reported(
                &root,
                concat(&root).include(["/notes.txt"]).include(["docs/"])
            ),
            ["docs/guide.md", "notes.txt"]
        );
        // With the other filters: all of them have to hold.
        assert_eq!(
            reported(&root, concat(&root).include(["src/"]).name_contains("lib")),
            ["src/lib.rs"]
        );
        assert_eq!(
            reported(&root, concat(&root).include(["src/"]).extension("md")),
            NOTHING
        );
        assert_eq!(
            reported(&root, concat(&root).include(["no-such-file"])),
            NOTHING
        );
        assert_eq!(reported(&root, concat(&root).include(NOTHING)), all);

        // The rules are those of the ignore patterns: what a set of patterns takes
        // here is exactly what it would hide there.
        for patterns in [
            vec!["src/"],
            vec!["*.md", "logo.*"],
            vec!["/docs", "!guide.md"],
        ] {
            let taken = reported(&root, concat(&root).include(patterns.clone()));
            let left = reported(&root, concat(&root).ignore(patterns.clone()));
            let mut both: Vec<String> = taken.iter().chain(&left).cloned().collect();
            both.sort();
            assert_eq!(both, all, "{patterns:?}");
        }

        // The scan is not narrowed down: the tree shows the project.
        let document = concat(&root).include(["src/"]).run().unwrap().document;
        assert!(document.contains("📄 notes.txt\n") && !document.contains("Main points"));
    }

    #[test]
    fn only_the_files_that_are_named_are_embedded() {
        let (_dir, root) = project();

        // Relative to the root or absolute, adding up.
        assert_eq!(
            reported(
                &root,
                concat(&root)
                    .only_files(["notes.txt", "src/main.rs"])
                    .only_files([root.join("src").join("lib.rs")])
            ),
            ["notes.txt", "src/lib.rs", "src/main.rs"]
        );
        // The other filters still hold.
        assert_eq!(
            reported(
                &root,
                concat(&root)
                    .only_files(["notes.txt", "src/main.rs"])
                    .extension("rs")
            ),
            ["src/main.rs"]
        );
        assert_eq!(
            reported(
                &root,
                concat(&root)
                    .only_files(["notes.txt", "src/lib.rs"])
                    .content_contains("main")
            ),
            ["notes.txt"]
        );
        assert_eq!(reported(&root, concat(&root).only_files(NOTHING)), NOTHING);

        // A binary file that is named is treated as any binary file.
        let output = concat(&root).only_files(["logo.png"]).run().unwrap();
        assert_eq!(output.report.files.len(), 1);
        assert_eq!(output.report.files[0].skipped, Some(SkipReason::Binary));
        assert!(!output.report.files[0].in_document);
    }

    /// Named, a file is embedded although the scan does not list it; the generation
    /// says what became of it.
    #[test]
    fn a_file_that_is_named_is_embedded_whether_the_scan_lists_it_or_not() {
        let (_dir, root) = project();

        // Hidden by `.gitignore`.
        let output = concat(&root)
            .only_files(["target/out.log", "notes.txt"])
            .run()
            .unwrap();
        assert_eq!(
            embedded(&root, &output.report),
            ["notes.txt", "target/out.log"]
        );
        assert!(output.document.contains("===FILE-START===\nbuilt\n"));
        // Still no part of the tree: that is what the scan saw.
        let (tree, _) = output.document.split_once("notes.txt\n===").unwrap();
        assert!(!tree.contains("out.log"));

        // Not there.
        let output = concat(&root).only_files(["nowhere.txt"]).run().unwrap();
        assert_eq!(output.report.files.len(), 1);
        let missing = &output.report.files[0];
        assert!(missing.path.ends_with("nowhere.txt") && missing.in_document);
        assert!(matches!(
            missing.skipped,
            Some(SkipReason::Unreadable { .. })
        ));

        // Beyond the size limit: reported once, as the marker it is in the document.
        let output = concat(&root)
            .max_file_size(20)
            .only_files(["src/main.rs"])
            .run()
            .unwrap();
        assert_eq!(output.report.files.len(), 1);
        let large = &output.report.files[0];
        assert_eq!(large.skipped, Some(SkipReason::TooLarge { size: 21 }));
        assert!(large.in_document);

        // Under a content filter only what the scan has listed can match.
        assert_eq!(
            reported(
                &root,
                concat(&root)
                    .only_files(["target/out.log"])
                    .content_contains("built")
            ),
            NOTHING
        );
    }

    #[test]
    fn a_named_file_outside_the_project_is_refused_before_anything_is_read() {
        let (dir, root) = project();
        let mut reports = 0;
        let mut refused = |file: PathBuf| {
            concat(&root)
                .only_files(["notes.txt"])
                .only_files([file])
                .on_progress(|_| reports += 1)
                .run()
                .unwrap_err()
        };

        let leaving = refused(PathBuf::from("..").join("elsewhere.txt"));
        assert!(
            matches!(leaving, CoreError::OutsideProject { .. }),
            "{leaving:?}"
        );
        let leaving = refused(Path::new("src").join("..").join("..").join("x.txt"));
        assert!(
            matches!(leaving, CoreError::OutsideProject { .. }),
            "{leaving:?}"
        );
        // Absolute and not below the root: the same error, with the path.
        let other = dir.path().join("other.txt");
        assert_eq!(
            refused(other.clone()),
            CoreError::OutsideProject { path: other }
        );
        assert_eq!(reports, 0);
    }

    /// What git keeps for itself is no part of a document: not in the tree, not
    /// among the files, with the ignore files or without them, keeping to the
    /// project or not. A file in there is embedded if it is named, like every file
    /// a scan does not list.
    #[test]
    fn the_content_of_the_git_directory_is_embedded_only_if_it_is_named() {
        let (_dir, root) = project();
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::write(
            root.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://user:hunter2@example.com/x.git\n",
        )
        .unwrap();
        fs::write(root.join(".git/info/exclude"), "# nothing\n").unwrap();

        for (ignore_files, keep_to_project) in
            [(true, false), (false, false), (true, true), (false, true)]
        {
            let output = concat(&root)
                .ignore_files(ignore_files)
                .keep_to_project(keep_to_project)
                .run()
                .unwrap();
            assert!(!output.document.contains("hunter2"));
            assert!(!output.document.contains(".git\n"), "{}", output.document);
            assert!(output
                .report
                .files
                .iter()
                .all(|file| !file.path.starts_with(root.join(".git"))));
        }

        let named = concat(&root).only_files([".git/config"]).run().unwrap();
        assert_eq!(embedded(&root, &named.report), [".git/config"]);
        assert!(named.document.contains("hunter2"));
    }

    #[test]
    fn ignore_files_decide_unless_they_are_switched_off() {
        let (_dir, root) = project();
        let with_them = reported(&root, concat(&root));
        assert!(!with_them.contains(&"target/out.log".to_string()));
        assert_eq!(reported(&root, concat(&root).ignore_files(true)), with_them);

        let without = reported(&root, concat(&root).ignore_files(false));
        let mut expected = with_them.clone();
        expected.push("target/out.log".to_string());
        expected.sort();
        assert_eq!(without, expected);
        let document = concat(&root).ignore_files(false).run().unwrap().document;
        assert!(document.contains("📁 target\n"));

        // The patterns of the run itself still hide.
        assert_eq!(
            reported(&root, concat(&root).ignore_files(false).ignore(["*.log"])),
            with_them
        );
    }

    /// A pattern that is no glob is an error, whichever kind of pattern it is: a
    /// typo must not silently leave a run without the rule that was meant.
    #[test]
    fn a_pattern_that_is_no_glob_fails_the_run_before_it_scans() {
        let (_dir, root) = project();
        let invalid = |error: CoreError| {
            assert!(
                matches!(&error, CoreError::InvalidPattern { pattern, .. } if pattern == "[a"),
                "{error:?}"
            );
        };
        let mut reports = 0;

        invalid(
            concat(&root)
                .include(["*.rs", "[a"])
                .on_progress(|_| reports += 1)
                .run()
                .unwrap_err(),
        );
        invalid(concat(&root).ignore(["[a"]).run().unwrap_err());
        invalid(concat(&root).tree_ignore(["[a"]).run().unwrap_err());
        invalid(concat(&root).include(["[a"]).plan().err().unwrap());
        assert_eq!(reports, 0);
    }

    /// Patterns to include that take nothing leave nothing: they do not turn into
    /// "no filter".
    #[test]
    fn include_patterns_without_effect_take_nothing() {
        let (_dir, root) = project();

        for patterns in [
            vec!["# a comment"],
            vec![""],
            vec!["  ", "#"],
            vec!["!*.rs"],
        ] {
            assert_eq!(
                reported(&root, concat(&root).include(patterns.clone())),
                NOTHING,
                "{patterns:?}"
            );
        }
        // Beside a pattern that takes, they change nothing.
        assert_eq!(
            reported(&root, concat(&root).include(["# a comment", "", "*.md"])),
            ["docs/guide.md"]
        );
    }

    /// A repository with a secret in its `.git/config`, a worktree-like directory
    /// (whose `.git` is a file), a Mercurial directory and an `.env`.
    fn repository_with_secrets() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        for (file, content) in [
            (
                ".git/config",
                "url = https://user:hunter2@example.com/x.git\n",
            ),
            (".git/hooks/pre-push", "#!/bin/sh\n# hunter2\n"),
            ("sub/.git", "gitdir: /elsewhere/hunter2\n"),
            (
                "legacy/.hg/hgrc",
                "default = https://user:hunter2@example.com/hg\n",
            ),
            (".env", "TOKEN=in-the-env\n"),
            (".gitignore", ".env\n"),
            ("src/main.rs", "fn main() {}\n"),
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        (dir, root)
    }

    /// The files of a report as `path` or `path (reason)`.
    fn told(root: &Path, report: &Report) -> Vec<String> {
        report
            .files
            .iter()
            .map(|file| {
                let name = names(root, [&file.path]).remove(0);
                match &file.skipped {
                    None => name,
                    Some(reason) => format!("{name} ({})", reason.name()),
                }
            })
            .collect()
    }

    /// A run that keeps to its project does not read what a version control
    /// system keeps for itself, whoever names it: it reports the entry and goes
    /// on. A run that does not keep to its project reads a file that is named, as
    /// before. Every other file is embedded if it is named, by either.
    #[test]
    fn named_vcs_metadata_is_not_read_by_a_run_that_keeps_to_its_project() {
        let (_dir, root) = repository_with_secrets();
        let run = |keep: bool, named: &[&str]| {
            concat(&root)
                .keep_to_project(keep)
                .only_files(named.iter().copied())
                .run()
                .unwrap()
        };

        for named in [
            &[".git/config"][..],
            &[".git/hooks/pre-push"],
            &["sub/.git"],
            &["legacy/.hg/hgrc"],
            &[
                ".git/config",
                "sub/.git",
                "legacy/.hg/hgrc",
                "src/main.rs",
                ".env",
            ],
        ] {
            // On the word of a person: read.
            let free = run(false, named);
            assert!(free.document.contains("hunter2"), "{named:?}");
            assert!(free.report.files.iter().all(|file| file.skipped.is_none()));

            // On the word of a program: named, reported, not read.
            let kept = run(true, named);
            assert!(!kept.document.contains("hunter2"), "{named:?}");
            for file in &kept.report.files {
                let metadata = named.contains(&names(&root, [&file.path])[0].as_str())
                    && !matches!(
                        names(&root, [&file.path])[0].as_str(),
                        "src/main.rs" | ".env"
                    );
                match metadata {
                    true => {
                        assert_eq!(file.skipped, Some(SkipReason::VcsMetadata));
                        assert!(!file.in_document && file.size.is_none());
                    }
                    false => assert!(file.skipped.is_none() && file.in_document),
                }
            }
            assert_eq!(kept.report.files.len(), named.len());
        }
        assert_eq!(
            told(
                &root,
                &run(true, &[".git/config", "sub/.git", "src/main.rs", ".env"]).report
            ),
            [
                ".env",
                ".git/config (vcs_metadata)",
                "src/main.rs",
                "sub/.git (vcs_metadata)",
            ]
        );
        // The rest of the document is that of the run without those names.
        assert_eq!(
            run(true, &[".git/config", "src/main.rs", ".env"]).document,
            run(true, &["src/main.rs", ".env"]).document
        );

        // A directory: the scan does not list it for anybody; the run that keeps
        // to its project says what it is.
        for directory in [".git", ".git/hooks", "legacy/.hg"] {
            assert_eq!(
                told(&root, &run(false, &[directory]).report),
                [format!("{directory} (ignored)")]
            );
            assert_eq!(
                told(&root, &run(true, &[directory]).report),
                [format!("{directory} (vcs_metadata)")]
            );
        }

        // The names decide, in any case and whether the entry is there or not:
        // nothing is asked about it.
        for named in [
            ".GIT/config",
            ".Git/Config",
            ".git/missing",
            "nowhere/.svn/wc.db",
        ] {
            let kept = run(true, &[named]);
            assert_eq!(
                told(&root, &kept.report),
                [format!("{named} (vcs_metadata)")],
            );
            assert!(!kept.document.contains("hunter2"));
        }

        // A plan says what its run reports, and no search reads what is not read.
        let plan = concat(&root)
            .keep_to_project(true)
            .only_files([".git/config", "src/main.rs"])
            .plan()
            .unwrap();
        assert_eq!(names(&root, plan.files()), ["src/main.rs"]);
        assert_eq!(plan.left_out().len(), 1);
        let expected = plan.expected_files().unwrap();
        assert_eq!(plan.run().unwrap().report.files, expected);
        let searched = concat(&root)
            .keep_to_project(true)
            .only_files([".git/config", "src/main.rs"])
            .content_contains("hunter2")
            .run()
            .unwrap();
        assert_eq!(
            told(&root, &searched.report),
            [".git/config (vcs_metadata)"]
        );
    }

    /// A repository whose `.gitignore` hides everything (a home directory that
    /// keeps its dotfiles in git), and a directory of notes below it.
    fn notes_below_a_repository_that_ignores_everything() -> (TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let notes = home.join("dev/notes");
        fs::create_dir_all(notes.join("sub")).unwrap();
        fs::create_dir_all(home.join(".git")).unwrap();
        fs::write(home.join(".gitignore"), "*\n").unwrap();
        fs::write(notes.join("a.md"), "# a\n").unwrap();
        fs::write(notes.join("sub/b.md"), "# b\n").unwrap();
        (dir, home, notes)
    }

    /// A project whose every entry is hidden by an ignore file above it gives an
    /// empty document, as git has it. The plan and the report say which file did
    /// that: nothing in the project does.
    #[test]
    fn a_run_emptied_by_an_ignore_file_above_the_project_names_the_file() {
        let (_dir, home, notes) = notes_below_a_repository_that_ignores_everything();
        // Named as the project was named: the temporary directory is not spelled
        // the way the file system resolves it on every system (`/var` on macOS).
        let ignore_files = [home.join(".gitignore")];

        let plan = concat(&notes).plan().unwrap();
        assert!(plan.files().is_empty() && plan.left_out().is_empty());
        assert_eq!(plan.hidden_by_ignore_files_above(), ignore_files);
        let output = plan.run().unwrap();
        assert_eq!(output.report.hidden_by_ignore_files_above, ignore_files);
        assert!(output.report.files.is_empty());
        // Named directories: the same.
        for named in [&["sub"][..], &["sub", "."]] {
            let plan = concat(&notes)
                .only_files(named.iter().copied())
                .tree(false)
                .plan()
                .unwrap();
            assert_eq!(
                plan.hidden_by_ignore_files_above(),
                ignore_files,
                "{named:?}"
            );
        }

        // Nothing to say where the document is not empty, or not for that reason.
        let quiet = |concat: Concat<'_>| {
            let plan = concat.plan().unwrap();
            let hidden = plan.hidden_by_ignore_files_above().to_vec();
            assert_eq!(
                plan.run().unwrap().report.hidden_by_ignore_files_above,
                hidden
            );
            hidden.is_empty()
        };
        // A file that is named is embedded.
        assert!(quiet(concat(&notes).only_files(["a.md"])));
        // Without the ignore files, and as the repository itself sees it.
        assert!(quiet(concat(&notes).ignore_files(false)));
        assert!(quiet(concat(&home)));
        // A run that keeps to its project reads no file above it.
        assert!(quiet(concat(&notes).keep_to_project(true)));
        // Something is listed: the rule above is one among others.
        fs::write(home.join(".gitignore"), "*.md\n").unwrap();
        fs::write(notes.join("c.txt"), "c\n").unwrap();
        assert!(quiet(concat(&notes)));
        assert!(quiet(concat(&notes).extension("md")));
        // An empty project is empty.
        fs::write(home.join(".gitignore"), "*\n").unwrap();
        fs::create_dir_all(home.join("dev/empty")).unwrap();
        assert!(quiet(concat(&home.join("dev/empty"))));

        // A run that keeps to its project and may read up there says the same.
        let mut readable = Boundary::new();
        readable.add(&home).unwrap();
        let kept = concat(&notes)
            .keep_to_project(true)
            .parent_ignore_files_within(readable)
            .plan()
            .unwrap();
        assert_eq!(kept.hidden_by_ignore_files_above(), ignore_files);
    }

    /// The root is no way around it: a run that keeps to its project has no
    /// project in what a version control system keeps for itself, by whatever
    /// name it gets there and whether the directory is there or not. Any other
    /// run scans the directory it is given.
    #[test]
    fn a_root_in_vcs_metadata_is_no_project_of_a_run_that_keeps_to_its_project() {
        let (_dir, root) = repository_with_secrets();
        #[cfg(unix)]
        std::os::unix::fs::symlink(".git", root.join("gdir")).unwrap();
        let mut roots = vec![".git", ".GIT", ".git/hooks", ".git/missing", "legacy/.hg"];
        if cfg!(unix) {
            roots.extend(["gdir", "gdir/hooks", "gdir/missing"]);
        }
        for inside in roots {
            let project = root.join(inside);
            let kept = || concat(&project).keep_to_project(true);
            for run in [
                kept(),
                kept().only_files(["config"]),
                kept().content_contains("hunter2"),
                kept().ignore_files(false).tree(false),
            ] {
                assert_eq!(
                    run.plan().err(),
                    Some(CoreError::VcsMetadata {
                        path: project.clone()
                    }),
                    "{inside}"
                );
            }
            let scanned = DirectoryScanner::new(HashSet::new())
                .with_keep_to_project(true)
                .scan(
                    &ScanRequest::project(&project, None),
                    &CancellationToken::new(),
                    |_| {},
                );
            assert!(
                matches!(scanned, Err(CoreError::VcsMetadata { .. })),
                "{inside}"
            );
        }
        // Somebody who names it for themselves gets it.
        let free = concat(&root.join(".git")).run().unwrap();
        assert!(free.document.contains("hunter2"));
        // And the project beside it is one.
        assert!(concat(&root).keep_to_project(true).run().is_ok());
        assert!(concat(&root.join("src"))
            .keep_to_project(true)
            .run()
            .is_ok());
    }

    /// A link is another name for what it leads to. No scan lists a link into what
    /// a version control system keeps for itself, as none lists what it leads to:
    /// not the tree, not the search, not the document, keeping to the project or
    /// not. Named, it is what a named file in there is: read by a run that takes
    /// the word of its caller, reported by one that keeps to its project. A link
    /// to any other file of the project is a file.
    #[cfg(unix)]
    #[test]
    fn a_link_into_vcs_metadata_is_not_listed_and_read_only_on_the_word_of_a_person() {
        use std::os::unix::fs::symlink;

        let (dir, root) = repository_with_secrets();
        symlink(".git/config", root.join("notes.txt")).unwrap();
        symlink("../.git/hooks/pre-push", root.join("src/hook.sh")).unwrap();
        symlink("main.rs", root.join("src/again.rs")).unwrap();
        symlink(".git", root.join("gdir")).unwrap();
        // Into the metadata of another repository, and to nowhere.
        fs::create_dir_all(dir.path().join("other/.git")).unwrap();
        fs::write(dir.path().join("other/.git/config"), "hunter2\n").unwrap();
        symlink("../other/.git/config", root.join("theirs.txt")).unwrap();
        symlink(".git/missing", root.join("broken.txt")).unwrap();

        for keep in [false, true] {
            let found = concat(&root).keep_to_project(keep).run().unwrap();
            assert!(!found.document.contains("hunter2"), "keeping: {keep}");
            for link in ["notes.txt", "hook.sh", "gdir"] {
                assert!(!found.document.contains(&format!("📄 {link}\n")));
            }
            let mut expected = vec![
                ".gitignore",
                "broken.txt (unreadable)",
                "gdir (vcs_metadata)",
                "notes.txt (vcs_metadata)",
                "src/again.rs",
                "src/hook.sh (vcs_metadata)",
                "src/main.rs",
                match keep {
                    true => "theirs.txt (link_out_of_project)",
                    false => "theirs.txt (vcs_metadata)",
                },
            ];
            expected.sort();
            assert_eq!(told(&root, &found.report), expected, "keeping: {keep}");
            // Found below a named directory, and searched.
            let below = concat(&root)
                .keep_to_project(keep)
                .only_files(["src"])
                .tree(false)
                .run()
                .unwrap();
            assert_eq!(
                told(&root, &below.report),
                ["src/again.rs", "src/hook.sh (vcs_metadata)", "src/main.rs"]
            );
            let searched = concat(&root)
                .keep_to_project(keep)
                .content_contains("hunter2")
                .run()
                .unwrap();
            assert_eq!(told(&root, &searched.report), [] as [&str; 0]);
            let plan = concat(&root).keep_to_project(keep).plan().unwrap();
            let expected = plan.expected_files().unwrap();
            assert_eq!(
                expected
                    .iter()
                    .filter(|file| file.skipped == Some(SkipReason::VcsMetadata))
                    .count(),
                if keep { 3 } else { 4 }
            );
        }

        // Named: once in the report, either way.
        for named in [&["notes.txt"][..], &["notes.txt", "src"]] {
            let run = |keep: bool| {
                concat(&root)
                    .keep_to_project(keep)
                    .only_files(named.iter().copied())
                    .tree(false)
                    .run()
                    .unwrap()
            };
            let free = run(false);
            assert!(free.document.contains("hunter2"));
            let free = told(&root, &free.report);
            assert_eq!(
                free.iter().filter(|file| file.starts_with("notes")).count(),
                1
            );
            assert!(free.contains(&"notes.txt".to_string()), "{free:?}");

            let kept = run(true);
            assert!(!kept.document.contains("hunter2"));
            let kept = told(&root, &kept.report);
            assert_eq!(
                kept.iter().filter(|file| file.starts_with("notes")).count(),
                1
            );
            assert!(
                kept.contains(&"notes.txt (vcs_metadata)".to_string()),
                "{kept:?}"
            );
            for told in [&free, &kept] {
                assert_eq!(
                    told.contains(&"src/hook.sh (vcs_metadata)".to_string()),
                    named.len() == 2
                );
            }
        }
    }

    /// A project with directories inside one another, and in them what a scan
    /// lists and what it does not:
    ///
    /// ```text
    /// project/
    /// ├── .git/config                (of a version control system)
    /// ├── .gitignore                 "target/\n*.log\n"
    /// ├── README.md
    /// ├── docs/guide.md
    /// ├── src/.gitignore             "generated/\n"
    /// ├── src/app/main.rs
    /// ├── src/app/view/list.rs
    /// ├── src/app/view/icon.png      (binary)
    /// ├── src/app/debug.log          (ignored)
    /// ├── src/big.txt                (60 bytes)
    /// ├── src/generated/code.rs      (ignored directory)
    /// ├── src/lib.rs
    /// ├── src/target/out.rs          (ignored directory)
    /// └── target/build/out.rs        (ignored directory)
    /// ```
    fn nested_project() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        for (file, content) in [
            (".git/config", "[core]\n"),
            (".gitignore", "target/\n*.log\n"),
            ("README.md", "# readme\n"),
            ("docs/guide.md", "# guide\n"),
            ("src/.gitignore", "generated/\n"),
            ("src/app/main.rs", "fn main() {}\n"),
            ("src/app/view/list.rs", "// list\n"),
            ("src/app/debug.log", "log\n"),
            ("src/generated/code.rs", "// generated\n"),
            ("src/lib.rs", "pub fn lib() {}\n"),
            ("src/target/out.rs", "// out\n"),
            ("target/build/out.rs", "// out\n"),
        ] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fs::write(
            root.join("src/app/view/icon.png"),
            [0x89, b'P', b'N', b'G', 0],
        )
        .unwrap();
        fs::write(root.join("src/big.txt"), "x".repeat(60)).unwrap();
        (dir, root)
    }

    /// What a run over the nested project reports, as `path` or `path (reason)`.
    fn outcome(root: &Path, concat: Concat<'_>) -> Vec<String> {
        let report = concat.max_file_size(50).run().unwrap().report;
        report
            .files
            .iter()
            .map(|file| {
                let name = names(root, [&file.path]).remove(0);
                match &file.skipped {
                    None => name,
                    Some(reason) => format!("{name} ({})", reason.name()),
                }
            })
            .collect()
    }

    /// A directory that is named stands for the files a run without the filter
    /// would embed below it, and for none it would not.
    #[test]
    fn a_named_directory_stands_for_the_files_the_scan_lists_below_it() {
        let (_dir, root) = nested_project();
        let all = outcome(&root, concat(&root));
        let below = |directories: &[&str]| -> Vec<String> {
            all.iter()
                .filter(|file| {
                    directories
                        .iter()
                        .any(|directory| file.starts_with(&format!("{directory}/")))
                })
                .cloned()
                .collect()
        };

        assert_eq!(
            outcome(&root, concat(&root).only_files(["src"])),
            [
                "src/.gitignore",
                "src/app/main.rs",
                "src/app/view/icon.png (binary)",
                "src/app/view/list.rs",
                "src/big.txt (too_large)",
                "src/lib.rs",
            ]
        );
        for directories in [
            &["src"][..],
            &["src/app"],
            &["src/app/view", "docs"],
            &["src", "src/app", "src/app/view"],
            &["docs", "src/app"],
        ] {
            assert_eq!(
                outcome(&root, concat(&root).only_files(directories.iter().copied())),
                below(directories),
                "{directories:?}"
            );
        }
        // The root is every file of the project; absolute paths and a trailing
        // separator name the same directories.
        assert_eq!(outcome(&root, concat(&root).only_files(["."])), all);
        assert_eq!(outcome(&root, concat(&root).only_files([&root])), all);
        assert_eq!(
            outcome(
                &root,
                concat(&root).only_files([root.join("src/app"), PathBuf::from("docs/")])
            ),
            below(&["src/app", "docs"])
        );
    }

    /// Files and directories are named side by side, and the other filters apply
    /// to what they stand for.
    #[test]
    fn named_directories_and_named_files_add_up_and_pass_the_other_filters() {
        let (_dir, root) = nested_project();
        assert_eq!(
            outcome(
                &root,
                concat(&root).only_files(["src/app/view", "README.md", "src/lib.rs"])
            ),
            [
                "README.md",
                "src/app/view/icon.png (binary)",
                "src/app/view/list.rs",
                "src/lib.rs",
            ]
        );
        // A file that is named is taken as named, also in a directory that is
        // named; what merely lies in a named directory is not.
        assert_eq!(
            outcome(
                &root,
                concat(&root).only_files(["src", "src/app/debug.log", "src/big.txt"])
            ),
            [
                "src/.gitignore",
                "src/app/debug.log",
                "src/app/main.rs",
                "src/app/view/icon.png (binary)",
                "src/app/view/list.rs",
                "src/big.txt (too_large)",
                "src/lib.rs",
            ]
        );
        let named_too_large = concat(&root)
            .only_files(["src", "src/big.txt"])
            .max_file_size(50)
            .run()
            .unwrap();
        let big = named_too_large
            .report
            .files
            .iter()
            .find(|file| file.path == root.join("src/big.txt"));
        assert!(big.unwrap().in_document, "named: a marker in the document");

        assert_eq!(
            outcome(&root, concat(&root).only_files(["src"]).extension("rs")),
            ["src/app/main.rs", "src/app/view/list.rs", "src/lib.rs"]
        );
        assert_eq!(
            outcome(
                &root,
                concat(&root)
                    .only_files(["src"])
                    .include(["view/"])
                    .binary_markers(true)
            ),
            ["src/app/view/icon.png (binary)", "src/app/view/list.rs"]
        );
        assert_eq!(
            outcome(
                &root,
                concat(&root)
                    .only_files(["src", "docs"])
                    .content_contains("fn")
            ),
            ["src/app/main.rs", "src/lib.rs"]
        );
        assert_eq!(
            outcome(&root, concat(&root).only_files(["src"]).ignore(["app/"])),
            ["src/.gitignore", "src/big.txt (too_large)", "src/lib.rs"]
        );
        assert_eq!(
            outcome(
                &root,
                concat(&root)
                    .only_files(["src"])
                    .exclude_files(["src/lib.rs"])
            )
            .iter()
            .filter(|file| file.ends_with(".rs"))
            .count(),
            2
        );
    }

    /// A directory the scan does not list stands for no file, and the report says
    /// so: the run does not fail, and it does not walk the directory on the word
    /// of its caller.
    #[test]
    fn a_named_directory_the_scan_does_not_list_is_reported_and_stands_for_nothing() {
        let (_dir, root) = nested_project();
        for (hidden, why) in [
            ("target", "an ignore file hides it"),
            ("target/build", "it lies in a hidden directory"),
            ("src/generated", "an ignore file below the root hides it"),
            ("src/target", "an ignore file above it hides it"),
            (".git", "a version control system keeps it for itself"),
        ] {
            assert_eq!(
                outcome(&root, concat(&root).only_files([hidden])),
                [format!("{hidden} (ignored)")],
                "{why}"
            );
        }
        // A pattern of the run hides like an ignore file.
        assert_eq!(
            outcome(&root, concat(&root).only_files(["docs"]).ignore(["docs/"])),
            ["docs (ignored)"]
        );

        // Beside what is listed, and whatever the filters say.
        let plan = concat(&root)
            .only_files(["src/app", "target", "README.md"])
            .extension("rs")
            .max_file_size(50)
            .plan()
            .unwrap();
        assert_eq!(
            names(&root, plan.files()),
            ["src/app/main.rs", "src/app/view/list.rs"]
        );
        let left_out: Vec<(String, Option<SkipReason>, Option<u64>)> = plan
            .left_out()
            .iter()
            .map(|file| {
                assert!(!file.in_document);
                (
                    names(&root, [&file.path]).remove(0),
                    file.skipped.clone(),
                    file.size,
                )
            })
            .collect();
        assert_eq!(
            left_out,
            [("target".to_string(), Some(SkipReason::Ignored), None)]
        );
        let expected = plan.expected_files().unwrap();
        let output = plan.run().unwrap();
        assert_eq!(output.report.files, expected);
        assert!(!output.document.contains("out.rs"));

        // Without what hides it, it is a directory like any other; and a file in
        // it is embedded if it is named.
        assert_eq!(
            outcome(
                &root,
                concat(&root).only_files(["target"]).ignore_files(false)
            ),
            ["target/build/out.rs"]
        );
        assert_eq!(
            outcome(
                &root,
                concat(&root).only_files(["target/build/out.rs", "target"])
            ),
            ["target (ignored)", "target/build/out.rs"]
        );
        // As the root of a run it is the project.
        assert_eq!(
            outcome(&root.join("target"), concat(&root.join("target"))),
            ["build/out.rs"]
        );
        // The content of `.git` stays out, with or without the ignore files.
        assert_eq!(
            outcome(
                &root,
                concat(&root).only_files([".git"]).ignore_files(false)
            ),
            [".git (ignored)"]
        );
    }

    /// The tree of a plain document.
    fn tree_of(document: &str) -> &str {
        let (_, rest) = document.split_once("=====================\n").unwrap();
        rest.split_once("=====================\n").unwrap().0
    }

    /// The tree of the selection shows the files the document has a block for and
    /// the directories that lead to them, whatever made the selection.
    #[test]
    fn the_tree_of_the_selection_is_as_small_as_the_selection() {
        let (_dir, root) = nested_project();
        let selection = |concat: Concat<'static>| {
            let output = concat
                .tree_scope(TreeScope::Selection)
                .max_file_size(50)
                .run()
                .unwrap();
            tree_of(&output.document).to_string()
        };

        // One file of a project: one line per level.
        assert_eq!(
            selection(concat(&root).only_files(["src/app/view/list.rs"])),
            "project/\n\
             └── 📁 src\n    \
                 └── 📁 app\n        \
                     └── 📁 view\n            \
                         └── 📄 list.rs\n"
        );
        // Files and directories that were named, with the layout of every tree:
        // directories first, then by name.
        assert_eq!(
            selection(concat(&root).only_files(["src/app", "README.md", "src/lib.rs"])),
            "project/\n\
             ├── 📁 src\n\
             │   ├── 📁 app\n\
             │   │   ├── 📁 view\n\
             │   │   │   └── 📄 list.rs\n\
             │   │   └── 📄 main.rs\n\
             │   └── 📄 lib.rs\n\
             └── 📄 README.md\n"
        );
        // A selection by a filter, not by names.
        assert_eq!(
            selection(concat(&root).extension("md")),
            "project/\n\
             ├── 📁 docs\n\
             │   └── 📄 guide.md\n\
             └── 📄 README.md\n"
        );
        // What has a block is in the tree, also where the scan has listed neither
        // the file nor its directories, and where the block holds a marker.
        assert_eq!(
            selection(concat(&root).only_files(["target/build/out.rs", "src/big.txt"])),
            "project/\n\
             ├── 📁 src\n\
             │   └── 📄 big.txt\n\
             └── 📁 target\n    \
                 └── 📁 build\n        \
                     └── 📄 out.rs\n"
        );
        let view = |markers: bool| {
            selection(
                concat(&root)
                    .only_files(["src/app/view"])
                    .binary_markers(markers),
            )
        };
        assert!(view(true).contains("icon.png") && !view(false).contains("icon.png"));
        // Nothing selected: the root alone.
        assert_eq!(selection(concat(&root).extension("nothing")), "project/\n");
        // The patterns of the tree hide from it as from the other.
        assert_eq!(
            selection(
                concat(&root)
                    .only_files(["src/app", "README.md"])
                    .tree_ignore(["view/", "*.md"])
            ),
            "project/\n\
             └── 📁 src\n    \
                 └── 📁 app\n        \
                     └── 📄 main.rs\n"
        );
    }

    /// The scope says what a tree shows, not whether there is one; the default is
    /// the project, whatever is selected; and the estimate of a plan is made of
    /// the tree the document will have.
    #[test]
    fn the_scope_of_the_tree_is_the_project_unless_it_is_asked_for_the_selection() {
        let (_dir, root) = nested_project();
        let of_the_project = concat(&root).run().unwrap();
        let one_file = || concat(&root).only_files(["src/lib.rs"]);

        let by_default = one_file().run().unwrap();
        assert_eq!(
            tree_of(&by_default.document),
            tree_of(&of_the_project.document)
        );
        let named = one_file().tree_scope(TreeScope::Project).run().unwrap();
        assert_eq!(named.document, by_default.document);

        let without = one_file()
            .tree(false)
            .tree_scope(TreeScope::Selection)
            .run()
            .unwrap();
        assert_eq!(
            without.document,
            one_file().tree(false).run().unwrap().document
        );
        assert!(!without.document.contains("DIRECTORY TREE"));

        for format in Format::ALL {
            let plan = |scope| one_file().format(*format).tree_scope(scope).plan().unwrap();
            let (project, selection) = (plan(TreeScope::Project), plan(TreeScope::Selection));
            assert!(selection.estimated_size() < project.estimated_size());
            let estimate = selection.estimated_size();
            let output = selection.run().unwrap();
            assert!(output.document.contains("lib.rs"));
            assert!(!output.document.contains("guide.md"));
            assert!(
                estimate >= output.report.bytes && estimate < output.report.bytes + 200,
                "{format}: {estimate} for {}",
                output.report.bytes
            );
        }
    }

    /// A run that names its entries and does not show the project scans what is
    /// named and no more. What it embeds, reports, leaves out and leaves aside is
    /// what the same run makes of a scan of the whole project, whatever is named
    /// and whatever else is asked for.
    #[test]
    fn a_run_of_named_entries_is_the_run_over_the_whole_project() {
        let (dir, root) = nested_project();
        fs::write(root.join("out.txt"), "the document of the run before\n").unwrap();
        fs::write(dir.path().join("beside.txt"), "not of the project\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink("docs", root.join("to-docs")).unwrap();
            symlink("../beside.txt", root.join("src/out-of-project.txt")).unwrap();
            symlink("lib.rs", root.join("src/to-lib.rs")).unwrap();
        }
        // Where the file system does not tell the cases apart, a name in another
        // case is the same file.
        let folds_case = root.join("readme.MD").exists();

        let selections: Vec<Vec<&str>> = vec![
            vec!["src/lib.rs"],
            vec!["src"],
            vec!["src/app", "README.md", "docs/guide.md"],
            vec!["src", "src/app/view", "src/app/main.rs"],
            vec!["src/app/debug.log", "src/big.txt", "src/app/view/icon.png"],
            vec![
                "target",
                "target/build/out.rs",
                ".git",
                "src/generated",
                "missing.txt",
            ],
            vec!["to-docs", "src/to-lib.rs", "docs"],
            vec!["src/out-of-project.txt", "README.md"],
            vec!["out.txt", "README.md"],
            vec!["."],
            vec![],
            match folds_case {
                true => vec!["SRC/APP", "readme.MD", "Src/Lib.rs", "src/lib.rs", "DOCS"],
                false => vec!["src/app"],
            },
        ];
        type Options = fn(Concat<'static>) -> Concat<'static>;
        let options: [(&str, Options); 9] = [
            ("nothing else", |concat| concat),
            ("an extension", |concat| concat.extension("rs")),
            ("a search", |concat| concat.content_contains("fn")),
            ("patterns", |concat| {
                concat.include(["src/"]).ignore(["view/"])
            }),
            ("markers", |concat| concat.binary_markers(true)),
            ("no ignore files", |concat| concat.ignore_files(false)),
            ("a file left aside", |concat| {
                concat.exclude_files(["out.txt", "src/lib.rs", "docs"])
            }),
            ("the tree of the selection", |concat| {
                concat.tree(true).tree_scope(TreeScope::Selection)
            }),
            ("absolute paths", |concat| concat.relative_paths(false)),
        ];

        for keep_to_project in [false, true] {
            for selection in &selections {
                for (what, with) in &options {
                    let run = |shows_the_project: bool| {
                        let concat = Concat::new(&root)
                            .header(Header::None)
                            .max_file_size(50)
                            .keep_to_project(keep_to_project)
                            .only_files(selection.iter().copied())
                            .tree(false);
                        let concat = with(concat);
                        match shows_the_project {
                            true => concat.tree(true).tree_scope(TreeScope::Project),
                            false => concat,
                        }
                    };
                    let case = format!("{selection:?}, {what}, keeping to it: {keep_to_project}");
                    let (of_the_part, of_the_project) = match (run(false).plan(), run(true).plan())
                    {
                        (Ok(part), Ok(project)) => (part, project),
                        // What fails the one fails the other, the same way.
                        (part, project) => {
                            assert_eq!(part.err(), project.err(), "{case}");
                            assert!(keep_to_project, "{case}");
                            continue;
                        }
                    };
                    assert_eq!(of_the_part.files(), of_the_project.files(), "{case}");
                    assert_eq!(of_the_part.left_out(), of_the_project.left_out(), "{case}");
                    assert_eq!(of_the_part.excluded(), of_the_project.excluded(), "{case}");
                    assert_eq!(
                        of_the_part.expected_files().unwrap(),
                        of_the_project.expected_files().unwrap(),
                        "{case}"
                    );
                    let (part, project) =
                        (of_the_part.run().unwrap(), of_the_project.run().unwrap());
                    assert_eq!(part.report.files, project.report.files, "{case}");
                    // The document of the project is a tree, and then this one's
                    // blocks.
                    let blocks = match part.document.split_once("=====================\n\n") {
                        Some((_tree, blocks)) => blocks,
                        None => part.document.as_str(),
                    };
                    assert!(project.document.ends_with(blocks), "{case}");
                    assert!(project.document.len() > part.document.len(), "{case}");
                }
            }
        }
    }

    /// Only a document that shows the project needs a scan of all of it.
    #[test]
    fn the_project_is_scanned_as_a_whole_only_for_a_tree_of_the_project() {
        assert!(shows_the_project(true, TreeScope::Project));
        assert!(!shows_the_project(true, TreeScope::Selection));
        assert!(!shows_the_project(false, TreeScope::Project));
        assert!(!shows_the_project(false, TreeScope::Selection));
    }

    /// A file name may hold a line end. In the tree of every format it is one
    /// line all the same, and the estimate of a plan counts it as it is shown.
    #[cfg(unix)]
    #[test]
    fn a_name_with_a_line_end_is_one_line_of_the_tree_in_every_format() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/new\nline.txt"), "content\n").unwrap();
        fs::write(root.join("sub/esc\u{1b}[2Jape.txt"), "content\n").unwrap();
        fs::write(root.join("sub/z.txt"), "after\n").unwrap();
        let tree = "project/\n\
                    └── 📁 sub\n    \
                        ├── 📄 esc\\u{1b}[2Jape.txt\n    \
                        ├── 📄 new\\nline.txt\n    \
                        └── 📄 z.txt\n";

        for format in Format::ALL {
            for scope in TreeScope::ALL {
                let plan = Concat::new(&root)
                    .header(Header::None)
                    .format(*format)
                    .tree_scope(*scope)
                    .plan()
                    .unwrap();
                let estimate = plan.estimated_size();
                let output = plan.run().unwrap();
                assert!(
                    output.document.contains(tree),
                    "{format}: {}",
                    output.document
                );
                assert!(estimate >= output.report.bytes, "{format}");
                assert_eq!(output.report.embedded().count(), 3);
            }
        }
        // The path of the file is the path of the file: the tree is for a reader.
        let report = Concat::new(&root).run().unwrap().report;
        assert!(report
            .files
            .iter()
            .any(|file| file.path == root.join("sub/new\nline.txt")));
    }

    /// The path of a file is the first line of its block in the plain format, and
    /// one line also where a name holds a line end: every block has its three
    /// marker lines around one line of content, and the report names the file as
    /// it is named.
    #[cfg(unix)]
    #[test]
    fn a_path_with_a_line_end_is_one_line_of_the_plain_format() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("sub\rdir")).unwrap();
        fs::write(root.join("sub\rdir/new\nline.txt"), "content\n").unwrap();
        fs::write(root.join("esc\u{1b}[2Jape.txt"), "content\n").unwrap();
        fs::write(root.join("plain.txt"), "content\n").unwrap();

        let plan = Concat::new(&root)
            .header(Header::None)
            .tree(false)
            .plan()
            .unwrap();
        let estimate = plan.estimated_size();
        let output = plan.run().unwrap();
        assert_eq!(
            output.document,
            "project/esc\\u{1b}[2Jape.txt\n===FILE-START===\ncontent\n---FILE-END-----\n\n\
             project/plain.txt\n===FILE-START===\ncontent\n---FILE-END-----\n\n\
             project/sub\\rdir/new\\nline.txt\n===FILE-START===\ncontent\n---FILE-END-----\n\n"
        );
        assert!(estimate >= output.report.bytes);
        // The report is for a program: its paths are the paths.
        let shown: Vec<&str> = output
            .report
            .files
            .iter()
            .map(|file| file.display_path.as_str())
            .collect();
        assert_eq!(
            shown,
            [
                "project/esc\u{1b}[2Jape.txt",
                "project/plain.txt",
                "project/sub\rdir/new\nline.txt"
            ]
        );
    }

    /// A directory without a file, and one that is not there (which nobody can
    /// tell from a file that is not there).
    #[test]
    fn a_named_directory_without_files_and_a_path_that_is_not_there() {
        let (_dir, root) = nested_project();
        fs::create_dir_all(root.join("empty/inner")).unwrap();
        assert_eq!(outcome(&root, concat(&root).only_files(["empty"])), NOTHING);
        assert_eq!(
            outcome(&root, concat(&root).only_files(["missing"])),
            ["missing (unreadable)"]
        );
        // A link to a directory is an entry without content, listed (as every run
        // reports it) or not (`*.log` hides this one): it is not followed.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("docs", root.join("to-docs")).unwrap();
            std::os::unix::fs::symlink("docs", root.join("to-docs.log")).unwrap();
            for link in ["to-docs", "to-docs.log"] {
                assert_eq!(
                    outcome(&root, concat(&root).only_files([link])),
                    [format!("{link} (directory)")]
                );
            }
        }
    }

    /// What lies behind a link to a directory is no part of the project: the scan
    /// does not go there, and a name does not lead there either.
    #[cfg(unix)]
    #[test]
    fn a_named_file_behind_a_linked_directory_is_refused() {
        let (dir, root) = project();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "not of this project\n").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        // A link that stays inside the project is no way in either: the scan lists
        // the files where they are.
        std::os::unix::fs::symlink(root.join("src"), root.join("docs/code")).unwrap();

        for named in [
            "linked/secret.txt",
            "docs/code/main.rs",
            "linked/deeper/x.txt",
        ] {
            let error = concat(&root).only_files([named]).run().unwrap_err();
            assert_eq!(
                error,
                CoreError::OutsideProject {
                    path: root.join(named)
                },
                "{named}"
            );
        }
        // The scan agrees: nothing of it is listed.
        let document = concat(&root).ignore_files(false).run().unwrap().document;
        assert!(!document.contains("not of this project") && !document.contains("secret.txt"));

        // A file that is itself a link is read through it, named or not: that is
        // how the scan lists it and every run embeds it.
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("pointer.txt")).unwrap();
        let listed = concat(&root).extension("txt").run().unwrap();
        assert!(listed
            .document
            .contains("pointer.txt\n===FILE-START===\nnot of this project\n"));
        let named = concat(&root).only_files(["pointer.txt"]).run().unwrap();
        assert_eq!(embedded(&root, &named.report), ["pointer.txt"]);
    }

    /// The estimate counts the files that are named and not listed as well.
    #[test]
    fn the_estimate_covers_named_files_the_scan_has_not_listed() {
        let (_dir, root) = project();
        fs::write(root.join("target/big.log"), "x".repeat(5000)).unwrap();
        let configured = || {
            concat(&root).tree(false).only_files([
                "target/big.log",
                "target/out.log",
                "nowhere.txt",
                "notes.txt",
            ])
        };

        let plan = configured().plan().unwrap();
        assert_eq!(plan.files().len(), 4);
        let estimate = plan.estimated_size();
        let size = plan.run().unwrap().report.bytes;

        assert!(size > 5000);
        assert!(
            size <= estimate && estimate < size + 1000,
            "{size} vs. {estimate}"
        );
        // Beyond the size limit it is a marker, in the estimate as in the document.
        let plan = configured().max_file_size(1000).plan().unwrap();
        let estimate = plan.estimated_size();
        let size = plan.run().unwrap().report.bytes;
        assert!(
            size < 1000 && size <= estimate && estimate < size + 1000,
            "{size} vs. {estimate}"
        );
    }

    /// A file that is left aside is no part of the run: not in the document, not in
    /// its tree, not in the report, and not even if it is asked for by name.
    #[test]
    fn a_file_that_is_left_aside_is_as_if_it_were_not_there() {
        let (_dir, root) = project();
        let without = |run: Concat<'static>| {
            let plan = run.plan().unwrap();
            let excluded = names(&root, plan.excluded());
            let output = plan.run().unwrap();
            (output, excluded)
        };

        // Relative to the root, absolute, and through `.`.
        for notes in [
            PathBuf::from("notes.txt"),
            root.join("notes.txt"),
            PathBuf::from("./docs/../notes.txt"),
        ] {
            let (output, excluded) = without(concat(&root).exclude_files([&notes]));
            assert_eq!(excluded, ["notes.txt"], "{notes:?}");
            assert!(!output.document.contains("notes.txt"), "{notes:?}");
            assert_eq!(
                embedded(&root, &output.report),
                [".gitignore", "docs/guide.md", "src/lib.rs", "src/main.rs"]
            );
        }
        // The rest of the document is what it is without the file on disk.
        let (left_aside, _) = without(concat(&root).exclude_files(["notes.txt"]));
        fs::remove_file(root.join("notes.txt")).unwrap();
        assert_eq!(left_aside.document, concat(&root).run().unwrap().document);
        fs::write(root.join("notes.txt"), "Main points\n").unwrap();

        // Asked for by name all the same: left aside.
        let (output, excluded) = without(
            concat(&root)
                .only_files(["notes.txt", "src/lib.rs"])
                .exclude_files(["notes.txt"]),
        );
        assert_eq!(excluded, ["notes.txt"]);
        assert_eq!(embedded(&root, &output.report), ["src/lib.rs"]);

        // A binary file leaves the report as well; a directory, a file that is not
        // there and a file outside the project exclude nothing.
        let (output, excluded) = without(concat(&root).exclude_files([
            "logo.png",
            "src",
            "missing.txt",
            "../elsewhere.txt",
        ]));
        assert_eq!(excluded, ["logo.png"]);
        assert!(output
            .report
            .files
            .iter()
            .all(|file| !file.path.ends_with("logo.png")));
        assert!(embedded(&root, &output.report).contains(&"src/lib.rs".to_string()));
    }

    /// The root and the file may be spelled through a link: it is the same file.
    #[cfg(unix)]
    #[test]
    fn a_file_is_left_aside_however_the_way_to_it_is_spelled() {
        let (dir, root) = project();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let resolved = root.canonicalize().unwrap().join("notes.txt");

        // The project through the link, the file by its resolved path; and the
        // other way round.
        for (project, file) in [(&link, &resolved), (&root, &link.join("notes.txt"))] {
            let plan = concat(project).exclude_files([file]).plan().unwrap();
            assert_eq!(plan.excluded(), [project.join("notes.txt")]);
            assert!(!plan.files().contains(&project.join("notes.txt")));
        }
        // A file that will only be created is recognized as well.
        let plan = concat(&link)
            .exclude_files([root.canonicalize().unwrap().join("new.txt")])
            .plan()
            .unwrap();
        assert!(plan.excluded().is_empty());
        assert_eq!(
            paths_of_the_project(&link, &root.canonicalize().unwrap().join("new.txt")),
            [link.join("new.txt")]
        );
    }

    /// A report names the size of each file as the scan found it.
    #[test]
    fn files_are_reported_with_their_sizes() {
        let (_dir, root) = project();
        let plan = concat(&root)
            .only_files(["notes.txt", "src/lib.rs", "logo.png", "gone.txt"])
            .binary_markers(true)
            .plan()
            .unwrap();
        // "Main points\n" and "pub fn lib() {}\n"; the file that is not there has
        // no size, and counts for nothing.
        assert_eq!(plan.selected_bytes(), 7 + 12 + 16);
        let expected = plan.expected_files().unwrap();
        let report = plan.run().unwrap().report;
        for files in [&expected, &report.files] {
            let sizes: Vec<(String, Option<u64>)> = files
                .iter()
                .map(|file| (names(&root, [&file.path]).remove(0), file.size))
                .collect();
            assert_eq!(
                sizes,
                [
                    ("gone.txt".to_string(), None),
                    ("logo.png".to_string(), Some(7)),
                    ("notes.txt".to_string(), Some(12)),
                    ("src/lib.rs".to_string(), Some(16)),
                ]
            );
        }
        // A file that is left out for its size is named with it.
        let report = concat(&root).max_file_size(16).run().unwrap().report;
        let guide = report
            .skipped()
            .find(|file| file.path.ends_with("guide.md"));
        assert_eq!(guide.unwrap().size, Some(18));
    }

    /// A link to a directory is listed by a scan like a file and has no content: the
    /// document passes over it. The plan, the report and the progress of a run
    /// account for it all the same, so that all three speak of the same entries.
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_directory_is_accounted_for_by_plan_report_and_progress() {
        let (dir, root) = project();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("inside.txt"), "not of the project\n").unwrap();
        // In the middle of the selection, and at its end.
        std::os::unix::fs::symlink(&elsewhere, root.join("linked")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("zz-linked")).unwrap();

        let mut events = Vec::new();
        let plan = concat(&root)
            .on_progress(|progress| match progress {
                Progress::Appended {
                    file,
                    appended,
                    selected,
                } => events.push((file.path.to_path_buf(), true, appended, selected)),
                Progress::PassedOver {
                    path,
                    reason,
                    appended,
                    selected,
                    ..
                } => {
                    assert_eq!(reason, &SkipReason::Directory);
                    events.push((path.to_path_buf(), false, appended, selected));
                }
                _ => {}
            })
            .plan()
            .unwrap();
        let planned = plan.expected_files().unwrap();
        let selected = plan.files().to_vec();
        assert_eq!(selected.len(), 7);
        let output = plan.run().unwrap();

        // The report lists what the plan listed, and says what became of the links.
        let report = &output.report;
        let paths = |files: &[ReportedFile]| -> Vec<PathBuf> {
            files.iter().map(|file| file.path.clone()).collect()
        };
        assert_eq!(paths(&report.files), paths(&planned));
        let passed_over: Vec<&ReportedFile> = report
            .files
            .iter()
            .filter(|file| file.skipped == Some(SkipReason::Directory))
            .collect();
        assert_eq!(
            names(&root, passed_over.iter().map(|file| &file.path)),
            ["linked", "zz-linked"]
        );
        assert!(passed_over.iter().all(|file| !file.in_document));
        assert_eq!(passed_over[0].display_path, "project/linked");
        assert_eq!(report.embedded().count(), 5);
        // Every file keeps its own size, also behind a link.
        let size_of = |name: &str| {
            let file = report.files.iter().find(|file| file.path.ends_with(name));
            file.unwrap().size
        };
        assert_eq!(size_of("notes.txt"), Some(12));
        assert_eq!(size_of("src/main.rs"), Some(21));

        // The progress speaks of every selected entry once, in their order, and
        // gets to the end.
        assert_eq!(
            events
                .iter()
                .map(|event| event.0.clone())
                .collect::<Vec<_>>(),
            selected
        );
        assert_eq!(
            events.iter().map(|event| event.2).collect::<Vec<_>>(),
            (1..=7).collect::<Vec<_>>()
        );
        assert!(events.iter().all(|event| event.3 == 7));
        assert_eq!(events.iter().filter(|event| !event.1).count(), 2);

        // The document is the one of the building blocks, which pass over the
        // links: nothing of what lies behind them, and no block for them.
        let cancel = CancellationToken::new();
        let listing = DirectoryScanner::new(HashSet::new())
            .scan(&ScanRequest::project(&root, None), &cancel, |_| {})
            .unwrap();
        let by_hand = FileHandler::generate(
            GenerationRequest::new(&root, select_files(&listing.items, |item| !item.is_binary))
                .with_tree(listing.items, HashSet::new())
                .with_header(Header::Timestamp(THEN.to_string())),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(output.document, by_hand);
        assert!(!output.document.contains("not of the project"));
        assert!(!output.document.contains("project/linked\n==="));
    }

    /// A project with links of every kind, and a directory beside it they lead to.
    ///
    /// ```text
    /// outside/secret.txt        "not of this project\n"
    /// outside/secret.bin        (binary)
    /// project/out.txt        -> ../outside/secret.txt
    /// project/out.bin        -> ../outside/secret.bin
    /// project/out-dir        -> ../outside
    /// project/src/hop.txt    -> ../out.txt        (out of the project in two steps)
    /// project/inside.txt     -> notes.txt
    /// project/broken.txt     -> missing
    /// project/gone.txt       -> ../outside/missing.txt
    /// ```
    #[cfg(unix)]
    fn project_with_links() -> (TempDir, PathBuf) {
        use std::os::unix::fs::symlink;

        let (dir, root) = project();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "not of this project\n").unwrap();
        fs::write(outside.join("secret.bin"), [0u8, 1, 2]).unwrap();
        symlink(outside.join("secret.txt"), root.join("out.txt")).unwrap();
        symlink(outside.join("secret.bin"), root.join("out.bin")).unwrap();
        symlink(&outside, root.join("out-dir")).unwrap();
        symlink("../out.txt", root.join("src/hop.txt")).unwrap();
        symlink("notes.txt", root.join("inside.txt")).unwrap();
        symlink("missing", root.join("broken.txt")).unwrap();
        symlink(outside.join("missing.txt"), root.join("gone.txt")).unwrap();
        (dir, root)
    }

    /// By default a link to a file is a file of the project wherever it leads. A
    /// run that keeps to its project reads no link that leads out of it: it is not
    /// in the document, not in the tree, no match of a search, and the report says
    /// why. Links that stay inside, and links that lead nowhere, are what they were.
    #[cfg(unix)]
    #[test]
    fn a_run_that_keeps_to_its_project_reads_no_link_that_leads_out_of_it() {
        let (_dir, root) = project_with_links();

        let followed = concat(&root).run().unwrap();
        assert!(followed.document.contains("not of this project"));
        assert!(embedded(&root, &followed.report).contains(&"out.txt".to_string()));

        let kept = concat(&root).keep_to_project(true).run().unwrap();
        assert!(!kept.document.contains("not of this project"));
        for name in ["out.txt", "out.bin", "out-dir", "hop.txt", "gone.txt"] {
            assert!(!kept.document.contains(name), "{name}\n{}", kept.document);
        }
        let reported: Vec<(String, bool, Option<&SkipReason>)> = kept
            .report
            .files
            .iter()
            .map(|file| {
                let name = names(&root, [&file.path]).remove(0);
                (name, file.in_document, file.skipped.as_ref())
            })
            .filter(|(name, ..)| !Path::new(name).starts_with("docs") && name != "video.mp4")
            .collect();
        let out = Some(&SkipReason::LinkOutOfProject);
        let unreadable = kept.report.files.iter().find_map(|file| {
            (file.path == root.join("broken.txt"))
                .then_some(file.skipped.as_ref())
                .flatten()
        });
        assert!(matches!(unreadable, Some(SkipReason::Unreadable { .. })));
        assert_eq!(
            reported,
            [
                (".gitignore".to_string(), true, None),
                ("broken.txt".to_string(), true, unreadable),
                // Out of the project, whether there is something at its end or not.
                ("gone.txt".to_string(), false, out),
                ("inside.txt".to_string(), true, None),
                ("logo.png".to_string(), false, Some(&SkipReason::Binary)),
                ("notes.txt".to_string(), true, None),
                ("out-dir".to_string(), false, out),
                ("out.bin".to_string(), false, out),
                ("out.txt".to_string(), false, out),
                ("src/hop.txt".to_string(), false, out),
                ("src/lib.rs".to_string(), true, None),
                ("src/main.rs".to_string(), true, None),
            ]
        );
        // The link that stays inside is read through, as before.
        assert!(kept
            .document
            .contains("inside.txt\n===FILE-START===\nMain points\n"));

        // A plan says the same before a file is read, and the filters apply to what
        // is left out as to everything else.
        let plan = concat(&root)
            .keep_to_project(true)
            .extension("txt")
            .plan()
            .unwrap();
        let left_out: Vec<(String, &SkipReason)> = plan
            .left_out()
            .iter()
            .map(|file| {
                let name = names(&root, [&file.path]).remove(0);
                (name, file.skipped.as_ref().unwrap())
            })
            .collect();
        assert_eq!(
            left_out,
            [
                ("gone.txt".to_string(), &SkipReason::LinkOutOfProject),
                ("out.txt".to_string(), &SkipReason::LinkOutOfProject),
                ("src/hop.txt".to_string(), &SkipReason::LinkOutOfProject),
            ]
        );
        assert_eq!(plan.expected_files().unwrap().len(), plan.files().len() + 3);

        // What such a link leads to is no content to search: the search finds the
        // text where the links are followed, and nothing where they are not.
        let found = |concat: Concat<'_>| {
            let report = concat.content_contains("of this project").run().unwrap();
            names(&root, report.report.files.iter().map(|file| &file.path))
        };
        assert_eq!(found(concat(&root)), ["out.txt", "src/hop.txt"]);
        assert!(found(concat(&root).keep_to_project(true)).is_empty());
    }

    /// Naming a link does not make a run follow it: where the run keeps to its
    /// project, a named link that leads out of it fails the run before a file is
    /// read, whether the scan would have listed the link or an ignore file hides it.
    #[cfg(unix)]
    #[test]
    fn a_named_link_that_leads_out_of_the_project_is_refused() {
        let (dir, root) = project_with_links();
        std::os::unix::fs::symlink(
            dir.path().join("outside/secret.txt"),
            root.join("target/hidden.txt"),
        )
        .unwrap();

        for named in [
            "out.txt",
            "src/hop.txt",
            "out-dir",
            "target/hidden.txt",
            "gone.txt",
        ] {
            let error = concat(&root)
                .keep_to_project(true)
                .only_files([named])
                .run()
                .unwrap_err();
            assert_eq!(
                error,
                CoreError::OutsideProject {
                    path: root.join(named)
                },
                "{named}"
            );
        }
        // Links that stay inside, and files, are taken as named.
        let kept = concat(&root)
            .keep_to_project(true)
            .only_files(["inside.txt", "notes.txt", "broken.txt"])
            .run()
            .unwrap();
        assert_eq!(embedded(&root, &kept.report), ["inside.txt", "notes.txt"]);
        // Without the option a link is read through, named or not.
        let followed = concat(&root).only_files(["out.txt"]).run().unwrap();
        assert!(followed.document.contains("not of this project"));
    }

    /// The boundary is the project as the file system resolves it: a root that is
    /// given through a link is the directory the link leads to, and a link from
    /// there into that directory stays inside.
    #[cfg(unix)]
    #[test]
    fn the_project_of_a_linked_root_is_the_directory_the_link_leads_to() {
        let (dir, root) = project_with_links();
        let link = dir.path().join("link-to-project");
        std::os::unix::fs::symlink(&root, &link).unwrap();

        let kept = concat(&link).keep_to_project(true).run().unwrap();
        assert!(!kept.document.contains("not of this project"));
        assert!(kept
            .document
            .contains("inside.txt\n===FILE-START===\nMain points\n"));
        let left_out = kept
            .report
            .files
            .iter()
            .filter(|file| file.skipped == Some(SkipReason::LinkOutOfProject))
            .count();
        assert_eq!(left_out, 5);
    }

    /// A FIFO would hold a run that opens it for good. A run that keeps to its
    /// project does not open it: it reports it, and refuses it by name.
    #[cfg(unix)]
    #[test]
    fn a_run_that_keeps_to_its_project_opens_nothing_that_is_no_file() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let (_dir, root) = project();
        let pipe = root.join("pipe.txt");
        let name = CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: `name` ends with a NUL byte and lives longer than the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
        std::os::unix::fs::symlink("pipe.txt", root.join("to-pipe.txt")).unwrap();

        let kept = concat(&root).keep_to_project(true).run().unwrap();
        assert!(!kept.document.contains("pipe.txt"));
        let special: Vec<String> = kept
            .report
            .files
            .iter()
            .filter(|file| file.skipped == Some(SkipReason::SpecialFile))
            .map(|file| {
                assert!(!file.in_document);
                names(&root, [&file.path]).remove(0)
            })
            .collect();
        assert_eq!(special, ["pipe.txt", "to-pipe.txt"]);
        // A search has nothing to read there either.
        let found = concat(&root)
            .keep_to_project(true)
            .content_contains("main")
            .run()
            .unwrap();
        assert!(found.report.skipped().count() == 0 && found.report.embedded().count() > 0);

        for named in ["pipe.txt", "to-pipe.txt"] {
            let error = concat(&root)
                .keep_to_project(true)
                .only_files([named])
                .run()
                .unwrap_err();
            assert_eq!(
                error,
                CoreError::NotAFile {
                    path: root.join(named)
                }
            );
        }
    }

    /// A project may be named in another case than the disk spells it, where the
    /// file system does not tell the cases apart. It is the same project, with the
    /// same links: the ones that stay inside are files of it, the ones that lead
    /// out are left aside. (Where the cases are told apart, another case names
    /// another directory, and there is nothing to test.)
    #[cfg(unix)]
    #[test]
    fn a_project_that_is_named_in_another_case_keeps_its_links() {
        let (dir, root) = project_with_links();
        let shouted = dir.path().join("PROJECT");
        if !shouted.exists() {
            return;
        }
        let expected = concat(&root).keep_to_project(true).run().unwrap();
        let reasons = |report: &Report| -> Vec<(String, Option<SkipReason>)> {
            report
                .files
                .iter()
                .map(|file| {
                    let name = file.path.file_name().unwrap().to_string_lossy();
                    (name.into_owned(), file.skipped.clone())
                })
                .collect()
        };

        let kept = concat(&shouted).keep_to_project(true).run().unwrap();
        assert_eq!(reasons(&kept.report), reasons(&expected.report));
        assert!(kept
            .document
            .contains("inside.txt\n===FILE-START===\nMain points\n"));
        assert!(!kept.document.contains("not of this project"));

        let named = concat(&shouted)
            .keep_to_project(true)
            .only_files(["inside.txt"])
            .run()
            .unwrap();
        assert_eq!(named.report.embedded().count(), 1);
        let refused = concat(&shouted)
            .keep_to_project(true)
            .only_files(["out.txt"])
            .run()
            .unwrap_err();
        assert!(matches!(refused, CoreError::OutsideProject { .. }));
    }

    /// A file that is named in several spellings (where the file system does not
    /// tell the cases apart) is one file: embedded once, under the name the disk has
    /// for it, whether the scan lists it or an ignore file hides it. Where the
    /// cases are told apart, another case is another file, which is not there.
    #[test]
    fn a_file_that_is_named_in_several_spellings_is_embedded_once() {
        let (_dir, root) = project();
        let tells_cases_apart = !root.join("SRC").exists();
        let named = [
            "src/main.rs",
            "SRC/main.rs",
            "Src/MAIN.RS",
            "target/out.log",
            "TARGET/OUT.LOG",
        ];
        let run = concat(&root).tree(false).only_files(named).run().unwrap();
        let blocks = |name: &str| run.document.matches(name).count();

        assert_eq!(blocks("fn main() { lib(); }"), 1);
        assert_eq!(blocks("built\n"), 1);
        let reported = names(&root, run.report.files.iter().map(|file| &file.path));
        match tells_cases_apart {
            // The other spellings are files that are not there, and are said to be.
            true => {
                assert_eq!(reported.len(), 5);
                assert_eq!(run.report.embedded().count(), 2);
            }
            false => assert_eq!(reported, ["src/main.rs", "target/out.log"]),
        }

        // Named once each, as they are spelled: what it always was.
        let plain = concat(&root)
            .tree(false)
            .only_files(["src/main.rs", "target/out.log", "missing.txt"])
            .run()
            .unwrap();
        assert_eq!(
            names(&root, plain.report.files.iter().map(|file| &file.path)),
            ["missing.txt", "src/main.rs", "target/out.log"]
        );
    }
}
