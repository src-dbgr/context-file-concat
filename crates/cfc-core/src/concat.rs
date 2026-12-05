//! From a directory to a document in one go: [`Concat`].
//!
//! Nothing is scanned, filtered, searched or generated here. The facade composes the
//! building blocks of the crate ([`DirectoryScanner`], [`FileNameMatcher`],
//! [`ContentSearch`], [`select_files`], [`FileHandler`]) in the order the desktop
//! application uses them,
//! and adds what a caller wants to know afterwards ([`Report`]).

use crate::file_handler::display_path;
use crate::{
    is_blank, select_files, AppendedFile, CancellationToken, ContentSearch, CoreError,
    DirectoryScanner, FileHandler, FileItem, FileNameMatcher, Format, GenerationRequest, Header,
    ScanProgress, ScanRequest, SearchEngine, SkipReason, DEFAULT_MAX_FILE_SIZE,
};
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

/// What a run of [`Concat`] is doing at the moment: what its progress callback is
/// told. More kinds of progress may follow: match with a wildcard arm.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Progress<'a> {
    /// The project is being scanned. Reported from time to time, not per entry.
    Scanning(&'a ScanProgress),
    /// The block of a file has been appended to the document.
    Appended {
        /// The file.
        file: AppendedFile<'a>,
        /// How many files the document holds now, this one included.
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
/// 1. **Scan** the directory the way git sees it: `.gitignore` files are respected,
///    and [`ignore`](Self::ignore) adds patterns of the same syntax. Files larger
///    than [`max_file_size`](Self::max_file_size) are left out.
/// 2. **Select** every file that passes the filters
///    ([`name_contains`](Self::name_contains), [`extension`](Self::extension),
///    [`content_contains`](Self::content_contains)); without filters, every file.
///    Binary files are not embedded.
/// 3. **Generate** the document: a header, the directory tree of the project (of all
///    of it, not only of the selected files), and the selected files, sorted by
///    path.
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
    name_query: String,
    extension: String,
    content_query: String,
    case_sensitive: bool,
    binary_markers: bool,
    tree: bool,
    tree_ignore_patterns: HashSet<String>,
    prune_empty_directories: bool,
    relative_paths: bool,
    max_file_size: u64,
    max_output_size: u64,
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
    /// The path may be relative; it is resolved when the run begins.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            ignore_patterns: HashSet::new(),
            name_query: String::new(),
            extension: String::new(),
            content_query: String::new(),
            case_sensitive: false,
            binary_markers: false,
            tree: true,
            tree_ignore_patterns: HashSet::new(),
            prune_empty_directories: false,
            relative_paths: true,
            max_file_size: DEFAULT_MAX_FILE_SIZE,
            max_output_size: u64::MAX,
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

    /// Embeds only files with this extension (`rs` or `.rs`; `no extension` for
    /// files without one). A blank text is no filter. The rules are those of
    /// [`FileNameMatcher`].
    pub fn extension(mut self, extension: impl Into<String>) -> Self {
        self.extension = extension.into();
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

    /// Whether the document starts with the directory tree of the project.
    /// Default: `true`.
    pub fn tree(mut self, tree: bool) -> Self {
        self.tree = tree;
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
    /// Fails with [`CoreError::Io`] if the root is not a directory that can be
    /// resolved, and with [`CoreError::Cancelled`] if the run was cancelled.
    pub fn plan(self) -> Result<ConcatPlan<'a>, CoreError> {
        let Self {
            root,
            ignore_patterns,
            name_query,
            extension,
            content_query,
            case_sensitive,
            binary_markers,
            tree,
            tree_ignore_patterns,
            prune_empty_directories,
            relative_paths,
            max_file_size,
            max_output_size,
            format,
            header,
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

        // Absolute and without `.` or `..`: the tree is headed by the name of the
        // directory, and the paths of the files are shown relative to its parent.
        let root = resolve_root(&root)?;

        // 1. Scan. A scan that is cancelled returns what it has; a document of a
        //    part of the project is not what was asked for.
        let listing = DirectoryScanner::new(ignore_patterns)
            .with_max_file_size(max_file_size)
            .scan(
                &ScanRequest::project(&root, None),
                &cancellation,
                |progress| {
                    if let Some(on_progress) = on_progress.as_mut() {
                        on_progress(Progress::Scanning(&progress));
                    }
                },
            )?;
        cancelled()?;
        let mut items = listing.items;

        // 2. Select: by name first, which costs nothing, then by content.
        let name_matcher = FileNameMatcher::new(&name_query, &extension, case_sensitive);
        let content_matches = if is_blank(&content_query) {
            None
        } else {
            let candidates: Vec<FileItem> = items
                .iter()
                .filter(|item| !item.is_directory && name_matcher.matches_all(&item.path))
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
            name_matcher.matches_all(&item.path)
                && content_matches
                    .as_ref()
                    .is_none_or(|matches| matches.contains(&item.path))
        };
        let is_selected =
            |item: &FileItem| passes_filters(item) && (binary_markers || !item.is_binary);
        let selected_files = select_files(&items, is_selected);

        // What passes the filters and is not going to be in the document, with the
        // reason. A file that is too large has no content the search could have
        // looked at: under a content filter it is no match.
        let not_in_document = |item: &FileItem, reason: SkipReason| {
            Ok(ReportedFile {
                display_path: display_path(&item.path, &root, relative_paths)?,
                path: item.path.clone(),
                in_document: false,
                skipped: Some(reason),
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
            .filter(|item| content_matches.is_none() && name_matcher.matches_all(&item.path))
            .map(|item| not_in_document(item, SkipReason::TooLarge { size: item.size }));
        let mut left_out = binary
            .chain(too_large)
            .collect::<Result<Vec<_>, CoreError>>()?;
        left_out.sort_by(|a, b| a.path.cmp(&b.path));

        // The size of the document, from the sizes the scan has recorded.
        let expected_output_size = FileHandler::estimate_output_size(
            items.iter().filter(|item| is_selected(item)),
            tree.then_some(items.as_slice()),
            max_file_size,
            format,
        );

        // 3. What is to be generated. The tree shows the project, not the selection.
        let mut request = GenerationRequest::new(&root, selected_files)
            .with_relative_paths(relative_paths)
            .with_max_file_size(max_file_size)
            .with_max_output_size(max_output_size)
            .with_expected_output_size(expected_output_size)
            .with_format(format)
            .with_header(header);
        if tree {
            if prune_empty_directories {
                SearchEngine::retain_directories_with_files(&mut items);
            }
            request = request.with_tree(items, tree_ignore_patterns);
        }

        Ok(ConcatPlan {
            request,
            left_out,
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

/// The directory a run works on: `root` as an absolute path without `.`, `..` and
/// links.
fn resolve_root(root: &Path) -> Result<PathBuf, CoreError> {
    let resolved = root
        .canonicalize()
        .map_err(|error| CoreError::io(root, &error))?;
    if resolved.is_dir() {
        Ok(resolved)
    } else {
        Err(CoreError::Io {
            path: resolved,
            message: "not a directory".to_string(),
        })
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
    /// The files that pass the filters and get no block in the document.
    left_out: Vec<ReportedFile>,
    cancellation: CancellationToken,
    on_progress: Option<ProgressCallback<'a>>,
}

impl ConcatPlan<'_> {
    /// The project root, resolved.
    pub fn root(&self) -> &Path {
        &self.request.root_path
    }

    /// The files the document will have a block for, in the order of the document.
    pub fn files(&self) -> &[PathBuf] {
        &self.request.selected_files
    }

    /// The files that pass the filters and will not be in the document, with the
    /// reason: binary files (unless they get a marker,
    /// [`Concat::binary_markers`]), and files beyond the size limit.
    pub fn left_out(&self) -> &[ReportedFile] {
        &self.left_out
    }

    /// What the document will weigh, in bytes: an estimate from the sizes the scan
    /// has recorded, a few bytes per file on the high side for files that have not
    /// changed since (see [`FileHandler::estimate_output_size`]). No file has been
    /// read for it.
    pub fn estimated_size(&self) -> u64 {
        self.request.expected_output_size
    }

    /// What the generation is asked for: the request the plan hands to
    /// [`FileHandler`].
    pub fn request(&self) -> &GenerationRequest {
        &self.request
    }

    /// Generates the document and returns it with its [`Report`]. See
    /// [`Concat::run`].
    pub fn run(self) -> Result<Concatenation, CoreError> {
        let (document, report) = self.generate(|request, cancellation, on_file| {
            let document = FileHandler::generate(request, cancellation, on_file)?;
            let bytes = document.len() as u64;
            Ok((document, bytes))
        })?;
        Ok(Concatenation { document, report })
    }

    /// Generates the document into `writer` and returns the [`Report`]. See
    /// [`Concat::write_to`].
    pub fn write_to(self, writer: impl io::Write) -> Result<Report, CoreError> {
        let ((), report) = self.generate(|request, cancellation, on_file| {
            let bytes = FileHandler::write(request, writer, cancellation, on_file)?;
            Ok(((), bytes))
        })?;
        Ok(report)
    }

    /// Lets `generate` build the document (it returns what it built, and the size
    /// of the document), and puts together the report from what the generation
    /// tells about its files.
    fn generate<T>(
        self,
        generate: impl FnOnce(
            GenerationRequest,
            &CancellationToken,
            &mut dyn FnMut(&AppendedFile<'_>),
        ) -> Result<(T, u64), CoreError>,
    ) -> Result<(T, Report), CoreError> {
        let Self {
            request,
            left_out: mut files,
            cancellation,
            mut on_progress,
        } = self;
        let (root, format) = (request.root_path.clone(), request.format);
        let selected = request.selected_files.len();
        files.reserve(selected);
        let mut appended = 0;

        let (output, bytes) = generate(request, &cancellation, &mut |file| {
            appended += 1;
            files.push(ReportedFile {
                path: file.path.to_path_buf(),
                display_path: file.display_path.to_string(),
                in_document: true,
                skipped: file.skipped.cloned(),
            });
            if let Some(on_progress) = on_progress.as_mut() {
                on_progress(Progress::Appended {
                    file: *file,
                    appended,
                    selected,
                });
            }
        })?;

        // One list, in the order of the document.
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((
            output,
            Report {
                root,
                format,
                bytes,
                files,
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
    /// The project root, resolved.
    pub root: PathBuf,
    /// The layout of the document.
    pub format: Format,
    /// The size of the document, in bytes.
    pub bytes: u64,
    /// Every file that passed the filters, sorted by path: those in the document
    /// (in its order), and those that were left out of it.
    pub files: Vec<ReportedFile>,
}

impl Report {
    /// The files whose content the document holds.
    pub fn embedded(&self) -> impl Iterator<Item = &ReportedFile> {
        self.files.iter().filter(|file| file.skipped.is_none())
    }

    /// The files whose content the document does not hold, each with the reason
    /// (`skipped`) and whether the document has a marker for it (`in_document`).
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
    /// `true` if the document has a block for the file: with its content, or with a
    /// marker if `skipped` names a reason.
    pub in_document: bool,
    /// Why the content of the file is not in the document; `None` if it is.
    pub skipped: Option<SkipReason>,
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
        let root = dir.path().canonicalize().unwrap().join("project");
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

    /// A root that is written in a roundabout way is the same project.
    #[test]
    fn the_root_is_resolved() {
        let (dir, root) = project();
        // From the path as it was given, not from the resolved one: what a caller
        // types.
        let roundabout = dir.path().join("project").join("src").join("..").join(".");

        let plan = concat(&roundabout).plan().unwrap();
        assert_eq!(plan.root(), root);
        let output = plan.run().unwrap();

        assert_eq!(output.document, concat(&root).run().unwrap().document);
        assert!(output
            .document
            .contains("=====================\nproject/\n"));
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
                        "in_document": false,
                        "skipped": { "reason": "binary" }
                    },
                    {
                        "path": "notes.txt",
                        "display_path": "project/notes.txt",
                        "in_document": true,
                        "skipped": null
                    },
                    {
                        "path": "src/main.rs",
                        "display_path": "project/src/main.rs",
                        "in_document": false,
                        "skipped": { "reason": "too_large", "size": 21 }
                    }
                ]
            })
        );
        let back: Report = serde_json::from_value(serde_json::to_value(&report).unwrap()).unwrap();
        assert_eq!(back, report);
    }
}
