//! The core of the Context File Concatenator: everything it does with a project
//! apart from showing it.
//!
//! The crate scans a directory the way git sees it, tells text files from binary
//! ones, filters and searches the listing, concatenates selected files into one
//! document for a language model and counts the tokens of that document. It reads the
//! file system and never writes to it. It keeps no state: every operation gets its
//! input as parameters (paths, patterns, limits) and returns a result or a
//! [`CoreError`]. It knows no user interface and no application; the desktop
//! application is one caller among possible others.
//!
//! # Overview
//!
//! | Step      | Types                                                                 |
//! | --------- | --------------------------------------------------------------------- |
//! | Scan      | [`DirectoryScanner`], [`ScanRequest`], [`ScanProgress`], [`ScanListing`], [`FileItem`] |
//! | Ignore    | [`IgnoreRules`] (gitignore syntax, negations win)                     |
//! | Filter    | [`FileNameMatcher`], [`SearchEngine`], [`ContentSearch`], [`is_blank`] |
//! | Generate  | [`FileHandler`], [`GenerationRequest`], [`GenerationObserver`], [`TreeGenerator`] |
//! | Count     | [`token_counter`] (`cl100k_base`)                                     |
//! | Text or binary | [`file_detection`], the one rule all of the above apply          |
//!
//! # Blocking, and async on request
//!
//! Every operation is a plain function that blocks until it is done, and the crate
//! needs no async runtime. The long ones ([`DirectoryScanner::scan`],
//! [`DirectoryScanner::scan_in_batches`], [`FileHandler::generate`],
//! [`ContentSearch::matching_paths`], [`token_counter::count_tokens`]) use threads of
//! their own to be fast and have ended all of their work when they return. They are
//! cancelled through a flag (`AtomicBool`) the caller raises, from another thread or
//! from one of their callbacks.
//!
//! A caller on an async runtime keeps them off its executor threads. For Tokio the
//! feature below does that for the scan and the generation.
//!
//! # Features
//!
//! | Feature | Default | What it adds                                                |
//! | ------- | ------- | ----------------------------------------------------------- |
//! | `tokio` | off     | `DirectoryScanner::scan_async`, `DirectoryScanner::scan_in_batches_async` and `FileHandler::generate_async`: the same operations as futures, run on Tokio's blocking pool. A panic of the work becomes [`CoreError::WorkerFailed`], and a future that is dropped cancels its work, as if the flag had been raised. |
//!
//! Without the feature the crate does not depend on Tokio.
//!
//! # Example
//!
//! Scan a project, select its text files, build the document and count its tokens:
//!
//! ```
//! use cfc_core::{token_counter, DirectoryScanner, FileHandler, GenerationRequest, ScanRequest};
//! use std::collections::HashSet;
//! use std::path::PathBuf;
//! use std::sync::atomic::AtomicBool;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     // A small project to work on. Any directory will do.
//!     let project = tempfile::tempdir()?;
//!     let root = project.path().canonicalize()?;
//!     std::fs::create_dir(root.join("src"))?;
//!     std::fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
//!     std::fs::write(root.join("notes.log"), "not wanted\n")?;
//!     std::fs::write(root.join("logo.png"), [0x89, b'P', b'N', b'G'])?;
//!
//!     let max_file_size = cfc_core::DEFAULT_MAX_FILE_SIZE;
//!     // Raised by whoever wants the work to end early; here, by nobody.
//!     let cancel = AtomicBool::new(false);
//!
//!     // Scan: `.gitignore` files are respected, `*.log` is ignored on top of them.
//!     let ignore_patterns = HashSet::from(["*.log".to_string()]);
//!     let scanner = DirectoryScanner::new(ignore_patterns).with_max_file_size(max_file_size);
//!     let items = scanner
//!         .scan(&ScanRequest::project(&root, None), &cancel, |_progress| {})?
//!         .items;
//!
//!     // Select: every text file, in the order of the scan.
//!     let selected: Vec<PathBuf> = items
//!         .iter()
//!         .filter(|item| !item.is_directory && !item.is_binary)
//!         .map(|item| item.path.clone())
//!         .collect();
//!     assert_eq!(selected, [root.join("src/main.rs")]);
//!
//!     // Generate: the size is known beforehand, from the sizes of the scan.
//!     let expected_output_size = FileHandler::estimate_output_size(
//!         items.iter().filter(|item| selected.contains(&item.path)),
//!         Some(&items),
//!         max_file_size,
//!     );
//!     let document = FileHandler::generate(
//!         GenerationRequest {
//!             selected_files: selected,
//!             root_path: root,
//!             include_tree: true,
//!             items_for_tree: items,
//!             tree_ignore_patterns: HashSet::new(),
//!             use_relative_paths: true,
//!             max_file_size,
//!             max_output_size: u64::MAX,
//!             expected_output_size,
//!         },
//!         &cancel,
//!         &(),
//!     )?;
//!     assert!(document.contains("fn main() {}"));
//!     assert!(!document.contains("not wanted"));
//!
//!     // Count.
//!     let tokens = token_counter::count_tokens(&document, &cancel);
//!     assert!(tokens.is_some_and(|tokens| tokens > 0));
//!     Ok(())
//! }
//! ```
//!
//! The same as a command line tool: `examples/concat.rs`.

#![warn(missing_docs)]

mod cancellation;
mod error;
pub mod file_detection;
mod file_handler;
mod ignore_rules;
mod read_ahead;
mod scanner;
mod search;
pub mod token_counter;
#[cfg(feature = "tokio")]
mod tokio_api;
mod tree_generator;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The default of the size limit, used where the caller does not pass one: files
/// larger than the limit are not listed by the scanner, not read by the content search
/// and not inlined into the generated output. A caller with a limit of its own (the
/// application has a configured one) passes it to all three; nothing else in the core
/// depends on the size of a file.
pub const DEFAULT_MAX_FILE_SIZE: u64 = 20 * 1024 * 1024;

/// Represents a single item (file or directory) found during a directory scan.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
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
pub use error::CoreError;
pub use file_handler::{FileHandler, GenerationObserver, GenerationRequest};
pub use ignore_rules::IgnoreRules;
pub use scanner::{DirectoryScanner, ScanListing, ScanProgress, ScanRequest};
pub use search::{is_blank, ContentSearch, ContentSearchRequest, FileNameMatcher, SearchEngine};
pub use tree_generator::TreeGenerator;
