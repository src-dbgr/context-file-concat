//! The core of the Context File Concatenator: everything it does with a project
//! apart from showing it.
//!
//! The crate scans a directory the way git sees it, tells text files from binary
//! ones, filters and searches the listing, concatenates selected files into one
//! document for a language model (plain text, Markdown or XML) and counts the tokens
//! of that document. It reads the file system and never writes to it. It keeps no
//! state: every operation gets its input as parameters (paths, patterns, limits) and
//! returns a result or a [`CoreError`]. It knows no user interface and no
//! application; the desktop application is one caller among possible others.
//!
//! # Quickstart
//!
//! [`Concat`] goes the whole way from a directory to the document:
//!
//! ```
//! use cfc_core::{token_counter, CancellationToken, Concat, Format};
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     // A small project to work on. Any directory will do.
//!     let project = tempfile::tempdir()?;
//!     let root = project.path().join("project");
//!     std::fs::create_dir_all(root.join("src"))?;
//!     std::fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
//!     std::fs::write(root.join("notes.log"), "not wanted\n")?;
//!     std::fs::write(root.join("logo.png"), [0x89, b'P', b'N', b'G'])?;
//!
//!     // `.gitignore` files are respected; `*.log` is ignored on top of them.
//!     let output = Concat::new(&root)
//!         .ignore(["*.log"])
//!         .format(Format::Markdown)
//!         .run()?;
//!
//!     // A heading with the path, then the content in a fenced code block.
//!     assert!(output.document.contains("main.rs`\n\n```rs\nfn main() {}\n```"));
//!     assert!(!output.document.contains("not wanted"));
//!
//!     // What the document is made of: the files in it, and those left out.
//!     let report = &output.report;
//!     assert_eq!(report.bytes, output.document.len() as u64);
//!     assert_eq!(report.embedded().count(), 1);
//!     let skipped: Vec<_> = report.skipped().collect();
//!     assert_eq!(skipped.len(), 1);
//!     assert!(skipped[0].path.ends_with("logo.png")); // binary: named, not embedded
//!
//!     // The token count is a step of its own.
//!     let tokens = token_counter::count_tokens(&output.document, &CancellationToken::new());
//!     assert!(tokens.is_some_and(|tokens| tokens > 0));
//!     Ok(())
//! }
//! ```
//!
//! The same builder narrows the selection down ([`Concat::include`],
//! [`Concat::only_files`], [`Concat::extension`], [`Concat::name_contains`],
//! [`Concat::content_contains`]; with the feature `git` also `Concat::changed`, the
//! files that have changed), shapes the document
//! ([`Concat::tree`], [`Concat::relative_paths`], [`Concat::format`],
//! [`Concat::header`]), limits it ([`Concat::max_file_size`],
//! [`Concat::max_output_size`]) and makes the run cancellable and observable
//! ([`Concat::cancel_with`], [`Concat::on_progress`]). Instead of returning the
//! document, [`Concat::write_to`] streams it into any [`std::io::Write`], and
//! [`Concat::plan`] tells which files a run would embed and how large the document
//! would be before a single file is read. A document that is streamed is counted on
//! its way: [`token_counter::TokenCountingWriter`] is a writer that counts what is
//! written through it, with the result of [`token_counter::count_tokens`] for the
//! whole text.
//!
//! # Formats and reproducible documents
//!
//! A document comes in one of the layouts of [`Format`]: `Plain` (the layout of the
//! desktop application, the default), `Markdown` or `Xml`; how each of them escapes
//! content is specified there. There is no JSON document format: for structured
//! output, serialize the [`Report`] of a run (feature `serde`).
//!
//! By default a document begins with a header that names the time of its generation
//! ([`Header::Now`]), so two runs differ in their first line. Pass
//! [`Header::Timestamp`] or [`Header::None`] for documents that are the same
//! whenever they are generated; everything else in a document follows from the
//! project (the files are embedded in the order of their paths).
//!
//! # The building blocks
//!
//! The facade composes these and holds no logic of its own. Use them directly for
//! what it does not offer: a selection of your own, a listing that is kept and
//! filtered several times, a scan that delivers its results while it runs.
//!
//! | Step      | Types                                                                 |
//! | --------- | --------------------------------------------------------------------- |
//! | Scan      | [`DirectoryScanner`], [`ScanRequest`], [`ScanProgress`], [`ScanListing`], [`ScanSummary`], [`FileItem`] |
//! | Ignore    | [`IgnoreRules`] (gitignore syntax, negations win)                     |
//! | Filter    | [`FileNameMatcher`], [`SearchEngine`], [`ContentSearch`], [`is_blank`], [`select_files`] |
//! | Generate  | [`FileHandler`], [`GenerationRequest`], [`Format`], [`Header`], [`AppendedFile`], [`SkipReason`], [`TreeGenerator`] |
//! | Count     | [`token_counter`] (`cl100k_base`)                                     |
//! | Text or binary | [`file_detection`], the one rule all of the above apply          |
//! | Paths     | [`Boundary`]: whether a path lies inside a set of directories, decided without looking outside of them |
//!
//! Scan a project, select its text files, build the document:
//!
//! ```
//! use cfc_core::{
//!     select_files, CancellationToken, DirectoryScanner, FileHandler, GenerationRequest,
//!     Header, ScanRequest,
//! };
//! use std::collections::HashSet;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let project = tempfile::tempdir()?;
//!     let root = project.path().canonicalize()?;
//!     std::fs::create_dir(root.join("src"))?;
//!     std::fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
//!     std::fs::write(root.join("logo.png"), [0x89, b'P', b'N', b'G'])?;
//!
//!     let max_file_size = cfc_core::DEFAULT_MAX_FILE_SIZE;
//!     // Cancelled by whoever wants the work to end early; here, by nobody.
//!     let cancel = CancellationToken::new();
//!
//!     // Scan.
//!     let scanner = DirectoryScanner::new(HashSet::new()).with_max_file_size(max_file_size);
//!     let items = scanner
//!         .scan(&ScanRequest::project(&root, None), &cancel, |_progress| {})?
//!         .items;
//!
//!     // Select: every text file, in the order of a document.
//!     let selected = select_files(&items, |item| !item.is_binary);
//!     assert_eq!(selected, [root.join("src/main.rs")]);
//!
//!     // Generate, with a tree of everything that was listed.
//!     let request = GenerationRequest::new(&root, selected)
//!         .with_tree(items, HashSet::new())
//!         .with_max_file_size(max_file_size)
//!         .with_header(Header::None);
//!     let document = FileHandler::generate(request, &cancel, |_file| {})?;
//!     assert!(document.contains("fn main() {}"));
//!     Ok(())
//! }
//! ```
//!
//! [`FileHandler::write`] is the same generation into a writer, and
//! [`FileHandler::estimate_output_size`] tells the size of a document beforehand.
//!
//! # Blocking, cancellable, and async on request
//!
//! Every operation is a plain function that blocks until it is done, and the crate
//! needs no async runtime. The long ones ([`Concat::run`],
//! [`DirectoryScanner::scan`], [`DirectoryScanner::scan_in_batches`],
//! [`FileHandler::generate`], [`ContentSearch::matching_paths`],
//! [`token_counter::count_tokens`]) use threads of their own to be fast and have
//! ended all of their work when they return. They are cancelled through a
//! [`CancellationToken`]: the operation is handed the token, and a clone of it is
//! cancelled from another thread or from one of the operation's callbacks.
//!
//! A caller on an async runtime keeps them off its executor threads. For Tokio the
//! feature below does that: for the facade, for the scan, for the generation and for
//! the token count.
//!
//! # Features
//!
//! None is on by default.
//!
//! | Feature      | What it adds                                                |
//! | ------------ | ----------------------------------------------------------- |
//! | `tokio`      | The same operations as futures, run on Tokio's blocking pool: the finishers of the facade (`Concat::run_async`, `Concat::write_to_async`, `Concat::plan_async`, and `run_async` and `write_to_async` of a `ConcatPlan`), `DirectoryScanner::scan_async`, `DirectoryScanner::scan_in_batches_async`, `FileHandler::generate_async` and `token_counter::count_tokens_async`. A panic of the work becomes [`CoreError::WorkerFailed`], and a future that is dropped cancels its work, as if its token had been cancelled. |
//! | `serde`      | `Serialize` and `Deserialize` for the values a caller passes on: [`Report`], [`ReportedFile`], [`SkipReason`], [`Format`], [`FileItem`], [`ScanProgress`]. |
//! | `local-time` | `Header::local_now`: the header with the local time, as the desktop application shows it. Without it the crate knows UTC only. |
//! | `git`        | `Concat::changed`: a run over the files that have changed ([`ChangedFiles`]: in the working tree, or since a revision), with what became of each ([`Change`]) and, on request, the diff in the document. Git is asked, as a process: the program `git` has to be on the `PATH`. This is the only code of the crate that starts a process (`src/git.rs`). |
//!
//! Without features the crate depends on neither Tokio nor chrono, and on serde not
//! by itself (the tokenizer `bpe` brings it along), and it starts no process.
//!
//! # Stability
//!
//! The crate is not published and its API may still change. What is meant to last is
//! built for it: the types a caller receives or matches on are `#[non_exhaustive]`
//! (they are made through constructors and builders), [`CoreError`] names its
//! fields, and a new [`Format`] is an addition.
//!
//! `examples/concat.rs` is the facade in a few lines. The command line tool `cfc`
//! (`crates/cfc-cli`) is a caller of this crate like the desktop application.

#![warn(missing_docs)]

mod boundary;
mod budget;
mod cancellation;
mod changes;
mod concat;
mod confinement;
mod error;
pub mod file_detection;
mod file_handler;
mod format;
#[cfg(feature = "git")]
mod git;
mod header;
mod ignore_files;
mod ignore_rules;
mod one_line;
mod read_ahead;
mod scanner;
mod search;
pub mod token_counter;
#[cfg(feature = "tokio")]
mod tokio_api;
mod tree_generator;
mod vcs;

use std::path::PathBuf;

/// The default of the size limit, used where the caller does not pass one: files
/// larger than the limit are not listed by the scanner, not read by the content search
/// and not inlined into the generated output. A caller with a limit of its own (the
/// application has a configured one) passes it to all three; nothing else in the core
/// depends on the size of a file.
pub const DEFAULT_MAX_FILE_SIZE: u64 = 20 * 1024 * 1024;

/// Represents a single item (file or directory) found during a directory scan.
///
/// With the feature `serde` it can be serialized and deserialized.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FileItem {
    /// The full path to the file or directory.
    pub path: PathBuf,
    /// `true` if the item is a directory.
    pub is_directory: bool,
    /// `true` if the file is detected as binary.
    pub is_binary: bool,
    /// The size of the file in bytes. For directories, this is typically 0.
    pub size: u64,
    /// The depth of the item in the directory tree, relative to the scan root.
    pub depth: usize,
    /// The path of the parent directory, if it exists.
    pub parent: Option<PathBuf>,
}

// The public vocabulary of the core. The modules behind it are private, so that
// callers do not depend on its file layout and every item has one path.
pub use boundary::{Boundary, Place};
pub use cancellation::CancellationToken;
pub use changes::{Change, ChangeKind, ChangedFiles, ChangesSection};
pub use concat::{Concat, ConcatPlan, Concatenation, Progress, Report, ReportedFile};
pub use error::CoreError;
pub use file_handler::{AppendedFile, FileHandler, GenerationRequest, SkipReason};
pub use format::{Format, UnknownFormat};
pub use header::Header;
pub use ignore_files::HiddenFromAbove;
pub use ignore_rules::IgnoreRules;
pub use one_line::on_one_line;
pub use scanner::{DirectoryScanner, ScanListing, ScanProgress, ScanRequest, ScanSummary};
pub use search::{
    is_blank, select_files, ContentSearch, ContentSearchRequest, FileNameMatcher, SearchEngine,
};
pub use tree_generator::{TreeGenerator, TreeScope, UnknownTreeScope};
pub use vcs::{lies_in_vcs_metadata, repository_root};
