//! Handles file content operations like reading, previewing, and concatenation.
//!
//! Content generation is split into five concerns:
//! - a renderer lays out the parts of the output document ([`crate::format`]: pure, no
//!   IO, one per [`Format`]),
//! - a [`Sink`] takes the parts: a `String`, or whatever implements [`io::Write`],
//! - [`SelectedEntries`] reads and decodes the selected files (blocking IO),
//! - [`read_ahead`] runs that on several threads, a bounded amount ahead of the
//!   document, and hands the files out in the order of the selection,
//! - [`FileHandler::generate`] and [`FileHandler::write`] orchestrate them and honour
//!   cancellation and the size limit. What to generate is described by a
//!   [`GenerationRequest`]; a callback can follow the progress ([`AppendedFile`]).
//!
//! How large a document will be can be told beforehand, without IO, from the sizes
//! the scan has recorded: [`FileHandler::estimate_output_size`].

use crate::cancellation::Cancellation;
use crate::file_detection::{self, has_binary_extension};
use crate::format::{Part, Summary};
use crate::read_ahead::{read_ahead, Limits, Probed, Source};
use crate::tree_generator::shown_name_len;
use crate::{
    CancellationToken, ChangesSection, CoreError, FileItem, Format, Header, TreeGenerator,
    DEFAULT_MAX_FILE_SIZE,
};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Placeholder emitted instead of the content of binary / undecodable files.
const BINARY_CONTENT_MARKER: &str = "[BINARY OR NON-UTF8 FILE - CONTENT SKIPPED]";

/// Room for the marker of a file that is too large
/// (`[FILE TOO LARGE: <size> bytes - CONTENT SKIPPED]`), for the estimate.
const TOO_LARGE_MARKER_SIZE_ESTIMATE: u64 = 64;

/// Why a document does not hold the content of a file: it holds a marker instead,
/// or, for [`Directory`](Self::Directory), nothing at all.
///
/// More reasons may follow: match with a wildcard arm.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "reason", rename_all = "snake_case")
)]
pub enum SkipReason {
    /// The file is binary by the rule of the crate ([`file_detection`]).
    Binary,
    /// The file is larger than the size limit. (A scan does not list such files at
    /// all, so this is a file that has grown since, or one that was selected by
    /// other means.)
    TooLarge {
        /// The size of the file, in bytes.
        size: u64,
    },
    /// The file could not be read: it has been deleted since the scan, or access to
    /// it is denied.
    Unreadable {
        /// What the operating system said.
        message: String,
    },
    /// The entry is a directory, or a link to one (which a scan lists as an entry
    /// of its own and does not follow): it has no content. Such an entry gets no
    /// block in the document, not even a marker, and the generation does not
    /// report it; the reason is for those who account for every entry of a
    /// selection (the [`Report`](crate::Report) of a run).
    Directory,
    /// The entry is a symbolic link that leads out of the project, and the run
    /// keeps to its project
    /// ([`Concat::keep_to_project`](crate::Concat::keep_to_project)).
    /// Nothing of what it leads to was read. A scan that keeps to the project does
    /// not list such a link, so it has no block in the document; the reason is for
    /// the [`Report`](crate::Report) of a run.
    LinkOutOfProject,
    /// The entry is neither a file nor a directory (a FIFO, a socket, a device, or
    /// a link to one), and the run keeps to its project. It was not opened. Like a
    /// link out of the project it is not listed by such a scan and has no block in
    /// the document; the reason is for the [`Report`](crate::Report) of a run.
    SpecialFile,
    /// The entry is a directory that was named for a run
    /// ([`Concat::only_files`](crate::Concat::only_files)) and that the scan does
    /// not list: an ignore file or a pattern hides it or a directory above it, or
    /// it is what a version control system keeps for itself. A named directory
    /// stands for the files the scan lists below it, so this one stands for none
    /// and has no block in the document; the reason is for the
    /// [`Report`](crate::Report) of a run.
    Ignored,
    /// The entry is a link that leads into what a version control system keeps
    /// for itself (`.git`, `.hg`, `.svn`, `.jj`), which no scan lists, under its
    /// own name or under another. Or, for a run that keeps to its project
    /// ([`Concat::keep_to_project`](crate::Concat::keep_to_project)): it was
    /// named and lies in there, or is such a link. It was not opened and has no
    /// block in the document; the reason is for the [`Report`](crate::Report) of
    /// a run.
    VcsMetadata,
    /// The file has changed by being deleted, and the run was asked for the
    /// changed files (`Concat::changed`, with the feature `git`): there is no
    /// content to embed. It has no block in the document, which names it in its
    /// list of changes; the reason is for the [`Report`](crate::Report) of a run.
    Deleted,
    /// The document has a budget of tokens
    /// ([`Concat::token_budget`](crate::Concat::token_budget)), and the block of
    /// the file did not fit into what the files before it in the order of the
    /// budget had left of it. It has no block in the document; the reason is for
    /// the [`Report`](crate::Report) of a run.
    OverBudget,
}

impl SkipReason {
    /// The name of the reason: `binary`, `too_large`, `unreadable`, `directory`,
    /// `link_out_of_project`, `special_file`, `ignored`, `vcs_metadata`,
    /// `deleted` or `over_budget`.
    /// It is what the format [`Xml`](Format::Xml) writes and what the feature
    /// `serde` writes.
    pub fn name(&self) -> &'static str {
        match self {
            SkipReason::Binary => "binary",
            SkipReason::TooLarge { .. } => "too_large",
            SkipReason::Unreadable { .. } => "unreadable",
            SkipReason::Directory => "directory",
            SkipReason::LinkOutOfProject => "link_out_of_project",
            SkipReason::SpecialFile => "special_file",
            SkipReason::Ignored => "ignored",
            SkipReason::VcsMetadata => "vcs_metadata",
            SkipReason::Deleted => "deleted",
            SkipReason::OverBudget => "over_budget",
        }
    }

    /// What a document shows instead of the content, in the formats that have no
    /// other way to say it.
    fn marker(&self) -> String {
        match self {
            SkipReason::Binary => BINARY_CONTENT_MARKER.to_string(),
            SkipReason::TooLarge { size } => {
                format!("[FILE TOO LARGE: {size} bytes - CONTENT SKIPPED]")
            }
            SkipReason::Unreadable { message } => {
                format!("[FILE UNREADABLE: {message} - CONTENT SKIPPED]")
            }
            // Never shown: a directory has no block.
            SkipReason::Directory => "[DIRECTORY - NO CONTENT]".to_string(),
            // Never shown either: such a link has no block.
            SkipReason::LinkOutOfProject => "[LINK OUT OF PROJECT - CONTENT SKIPPED]".to_string(),
            SkipReason::SpecialFile => "[NOT A FILE - CONTENT SKIPPED]".to_string(),
            // Nor this: a directory has no block.
            SkipReason::Ignored => "[IGNORED DIRECTORY - NO CONTENT]".to_string(),
            // Nor this: it is not read.
            SkipReason::VcsMetadata => "[VERSION CONTROL METADATA - CONTENT SKIPPED]".to_string(),
            // Nor this: a file that is gone has no block.
            SkipReason::Deleted => "[DELETED - NO CONTENT]".to_string(),
            // Nor this: what does not fit has no block.
            SkipReason::OverBudget => "[OVER THE TOKEN BUDGET - CONTENT SKIPPED]".to_string(),
        }
    }
}

/// What a document embeds for one file: its text, or a marker and the reason for it.
#[derive(Debug, Clone)]
pub(crate) struct Body {
    pub(crate) text: String,
    pub(crate) skipped: Option<SkipReason>,
}

impl Body {
    pub(crate) fn text(text: String) -> Self {
        Self {
            text,
            skipped: None,
        }
    }

    pub(crate) fn skipped(reason: SkipReason) -> Self {
        Self {
            text: reason.marker(),
            skipped: Some(reason),
        }
    }

    /// The marker for a file that cannot be read.
    fn unreadable(file_path: &Path, error: &io::Error) -> Self {
        tracing::warn!(
            "Skipping unreadable file {}: {}",
            file_path.display(),
            error
        );
        Self::skipped(SkipReason::Unreadable {
            message: error.to_string(),
        })
    }
}

/// Where the parts of a document go, one piece of text after the other.
///
/// The generation is written once, against this trait; what it produces depends on
/// the sink alone: a `String` (which cannot fail), or the bytes handed to an
/// [`io::Write`].
trait Sink {
    /// Announces how large the document is expected to become, in bytes.
    fn reserve(&mut self, _bytes: usize) {}

    /// Appends `text`.
    fn put(&mut self, text: &str) -> io::Result<()>;

    /// The document is complete.
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sink for String {
    /// The buffer is allocated once instead of growing (and being copied) while the
    /// files are appended. A hint only: without the memory for it the document grows
    /// as it goes.
    fn reserve(&mut self, bytes: usize) {
        let _ = self.try_reserve_exact(bytes);
    }

    fn put(&mut self, text: &str) -> io::Result<()> {
        self.push_str(text);
        Ok(())
    }
}

/// A writer as a sink: every piece is written as it comes, and the writer is flushed
/// at the end.
struct Written<W>(W);

impl<W: io::Write> Sink for Written<W> {
    fn put(&mut self, text: &str) -> io::Result<()> {
        self.0.write_all(text.as_bytes())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// A document while it is generated: the sink it goes to, how much of it is there,
/// and how much there may be.
struct Document<'a, S> {
    sink: &'a mut S,
    /// The bytes handed to the sink so far.
    written: u64,
    /// The most the document may weigh.
    max_size: u64,
    /// What the document will end with; room for it is kept.
    closing: &'static str,
}

impl<S: Sink> Document<'_, S> {
    /// Appends `part`, unless the document (with its closing) would become larger
    /// than it may with it: then nothing of the part is appended.
    fn append(&mut self, part: &Part<'_>) -> Result<(), CoreError> {
        let len = part.len() as u64;
        let size = len
            .saturating_add(self.closing.len() as u64)
            .saturating_add(self.written);
        if size > self.max_size {
            return Err(CoreError::OutputTooLarge {
                limit: self.max_size,
            });
        }
        for piece in part.pieces() {
            self.sink.put(piece).map_err(write_error)?;
        }
        self.written += len;
        Ok(())
    }

    /// Appends the closing, for which room was kept, and returns the size of the
    /// document.
    fn finish(self) -> Result<u64, CoreError> {
        self.sink.put(self.closing).map_err(write_error)?;
        self.sink.finish().map_err(write_error)?;
        Ok(self.written + self.closing.len() as u64)
    }
}

/// The sink did not take what it was handed.
fn write_error(error: io::Error) -> CoreError {
    CoreError::Write {
        kind: error.kind(),
        message: error.to_string(),
    }
}

/// Returns the path under which a file is listed in the output document.
pub(crate) fn display_path(
    file_path: &Path,
    root_path: &Path,
    use_relative_paths: bool,
) -> Result<String, CoreError> {
    let shown = match root_path.parent() {
        Some(parent) if use_relative_paths => file_path.strip_prefix(parent)?,
        // Absolute paths were requested, or the root has no parent (e.g., "/").
        _ => file_path,
    };
    Ok(shown.display().to_string())
}

/// The entries of a selection as the output document embeds them: the [`Body`] of
/// each file, `None` for a directory (which the generation skips silently).
///
/// This is what the generation reads ahead of the document it builds (see
/// [`read_ahead`]). Both steps perform blocking IO.
///
/// An entry never fails: a file that cannot be read (e.g. deleted since the scan)
/// yields an inline marker, so that a single bad file does not abort the whole
/// generation.
pub(crate) struct SelectedEntries<'a> {
    pub(crate) paths: &'a [PathBuf],
    /// Files larger than this many bytes yield a marker instead of their content.
    pub(crate) max_file_size: u64,
}

impl Source for SelectedEntries<'_> {
    type Entry = Option<Body>;

    fn len(&self) -> usize {
        self.paths.len()
    }

    /// Settles everything that needs no content: directories, files that cannot be
    /// looked at, and files beyond the size limit, which are not read at all to
    /// prevent excessive memory usage.
    fn probe(&self, index: usize) -> Probed<Self::Entry> {
        let file_path = &self.paths[index];
        match fs::metadata(file_path) {
            Ok(metadata) if metadata.is_dir() => Probed::Settled(None),
            Ok(metadata) if metadata.len() > self.max_file_size => {
                Probed::Settled(Some(Body::skipped(SkipReason::TooLarge {
                    size: metadata.len(),
                })))
            }
            Ok(metadata) => Probed::Weighs(metadata.len()),
            Err(error) => Probed::Settled(Some(Body::unreadable(file_path, &error))),
        }
    }

    fn load(&self, index: usize) -> Self::Entry {
        let file_path = &self.paths[index];
        Some(match fs::read(file_path) {
            Ok(bytes) => decode_file_bytes(file_path, bytes),
            Err(error) => Body::unreadable(file_path, &error),
        })
    }
}

/// Turns raw file bytes into what is embedded for the file (pure, no IO): the decoded
/// text, or the marker for binary content.
fn decode_file_bytes(file_path: &Path, bytes: Vec<u8>) -> Body {
    decode_text(file_path, bytes).map_or_else(|| Body::skipped(SkipReason::Binary), Body::text)
}

/// Decodes the raw bytes of a file into text (pure, no IO). Returns `None` for binary
/// content.
///
/// This is the one place that defines how the application reads text, shared by the
/// output generation, the file preview and the content search, so all of them always
/// see the same characters. The rule:
///
/// 1. The content is binary if the application-wide detection says so
///    ([`file_detection::is_binary`]: an extension that is certainly binary, NUL
///    bytes or many control characters at the beginning). This is the verdict the
///    scan has stored in `FileItem::is_binary`.
/// 2. Valid UTF-8 is used as is.
/// 3. The remaining files are text with bytes that are not UTF-8, and
///    [`guess_encoding`] decides what they are: UTF-8 with damaged places, which are
///    replaced by U+FFFD while everything around them stays intact, or a legacy
///    single-byte encoding, read as Windows-1252.
pub(crate) fn decode_text(file_path: &Path, bytes: Vec<u8>) -> Option<String> {
    if file_detection::is_binary(file_path, &bytes) {
        return None;
    }
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return Some(text),
        Err(error) => error.into_bytes(),
    };
    Some(match guess_encoding(&bytes) {
        TextEncoding::Utf8 => String::from_utf8_lossy(&bytes).into_owned(),
        TextEncoding::Windows1252 => decode_windows_1252(&bytes),
    })
}

/// Decodes bytes that are known to be text (pure, no IO): by the rule of
/// [`decode_text`], without its question whether they are text at all. For text
/// that is made of the content of files and is none itself (a diff).
#[cfg_attr(not(feature = "git"), allow(dead_code))]
pub(crate) fn decode_any_text(bytes: Vec<u8>) -> String {
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return text,
        Err(error) => error.into_bytes(),
    };
    match guess_encoding(&bytes) {
        TextEncoding::Utf8 => String::from_utf8_lossy(&bytes).into_owned(),
        TextEncoding::Windows1252 => decode_windows_1252(&bytes),
    }
}

/// What text that is not valid UTF-8 as a whole is taken to be.
#[derive(Debug, PartialEq, Eq)]
enum TextEncoding {
    /// UTF-8 with some invalid sequences.
    Utf8,
    /// A legacy single-byte encoding. Windows-1252 is the superset of ISO-8859-1
    /// (Latin-1) that such files are overwhelmingly written in; every byte maps to
    /// exactly one character, so nothing is lost or replaced.
    Windows1252,
}

/// Decides how to read text that is not valid UTF-8 as a whole.
///
/// The content is UTF-8 if it holds at least one valid multi-byte UTF-8 sequence
/// (a non-ASCII character) and at least as many of them as invalid sequences;
/// otherwise it is Windows-1252. ASCII says nothing, it is the same in both.
///
/// The reasoning: in a legacy encoding a non-ASCII character is a single byte that is
/// followed by ASCII nearly always, which is invalid UTF-8, so such a file has many
/// invalid sequences and (but for rare coincidences) no valid multi-byte one. A UTF-8
/// file with a few damaged places is the opposite. Reading that one as Windows-1252
/// would garble every non-ASCII character of it.
fn guess_encoding(bytes: &[u8]) -> TextEncoding {
    let mut valid_multi_byte_sequences = 0usize;
    let mut invalid_sequences = 0usize;
    for chunk in bytes.utf8_chunks() {
        valid_multi_byte_sequences += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
        if !chunk.invalid().is_empty() {
            invalid_sequences += 1;
        }
    }
    if valid_multi_byte_sequences > 0 && valid_multi_byte_sequences >= invalid_sequences {
        TextEncoding::Utf8
    } else {
        TextEncoding::Windows1252
    }
}

/// The characters Windows-1252 assigns to the bytes `0x80..=0x9F`. All other bytes
/// denote the Unicode code point of the same value, as in ISO-8859-1. The five bytes
/// the encoding leaves undefined map to the C1 control character of the same value,
/// following the WHATWG Encoding Standard.
const WINDOWS_1252_HIGH_CONTROL_RANGE: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// Decodes bytes as Windows-1252. Total: every byte sequence has a decoding.
fn decode_windows_1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| match byte {
            0x80..=0x9F => WINDOWS_1252_HIGH_CONTROL_RANGE[usize::from(byte - 0x80)],
            _ => char::from(byte),
        })
        .collect()
}

/// The most threads the selected files are read on.
///
/// Reading a file that is in the page cache is mostly opening it, which the kernel
/// does not do much faster on many threads than on a few. Measured on a 16-core
/// machine (macOS, warm cache): the time a generation spends waiting for the contents
/// of the Linux kernel tree (97,000 files, 1.7 GB):
///
/// | threads | waiting for the files |
/// |---------|-----------------------|
/// | 1       | 2.47 s                |
/// | 2       | 1.13 s                |
/// | 4       | 0.68 s                |
/// | 6       | 0.76 s                |
/// | 8       | 0.80 s                |
///
/// Each of these threads is started for the generation and lives from its first file
/// to its last: also while it waits for the document to catch up. Several generations
/// at a time have as many each.
const MAX_READ_THREADS: usize = 4;

/// The most files that are being read or waiting to be appended beyond those the
/// document already holds. This is also the most a generation reads in vain when it
/// ends early (cancelled, or the document would become too large).
///
/// Putting the document together is faster than reading the files, so a small lead
/// is enough to keep all threads busy; a larger one was not faster in the
/// measurement above, it only held more memory.
const READ_AHEAD_FILES: usize = 64;

/// The most file content that is held beyond what the document already holds, in
/// bytes (plus the one file that is due, whatever its size). It bounds the memory a
/// generation needs on top of the document itself.
///
/// A file counts with its size on disk, while what is held is its decoded text. For
/// UTF-8 that is the same; text in a legacy encoding grows when it is decoded (at most
/// to three times its size, if every byte of it is one of the few that become three),
/// so the bound is an approximate one.
const READ_AHEAD_BYTES: u64 = 16 * 1024 * 1024;

/// How far the generation reads ahead of the document.
pub(crate) fn read_ahead_limits() -> Limits {
    Limits {
        workers: std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_READ_THREADS),
        max_entries_ahead: READ_AHEAD_FILES,
        max_bytes_ahead: READ_AHEAD_BYTES,
    }
}

/// The most a preview reads of a file, however long its lines are. A file whose
/// first lines are longer than this (minified code, a dump on one line) is cut here.
const PREVIEW_MAX_BYTES: usize = 4 * 1024 * 1024;

/// How much a preview reads at a time. It reads at most this much beyond the lines
/// it shows.
const PREVIEW_CHUNK_SIZE: usize = 16 * 1024;

/// Reads the beginning of `reader`: enough for `max_lines` lines, at most `max_bytes`
/// bytes. The second value tells whether something was left unread.
///
/// Reading stops as soon as more than `max_lines` line ends were seen, so the size of
/// what lies behind them does not matter.
///
/// A cut never ends inside a UTF-8 character: an incomplete sequence at the end of the
/// bytes read is dropped, so the cut alone cannot turn valid UTF-8 into something else.
fn read_preview_prefix(
    mut reader: impl Read,
    max_lines: usize,
    max_bytes: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    let mut line_ends = 0usize;
    let mut chunk = [0u8; PREVIEW_CHUNK_SIZE];

    let reached_end = loop {
        if line_ends > max_lines || bytes.len() > max_bytes {
            break false;
        }
        // One byte more than allowed tells a longer input from one of exactly
        // `max_bytes` bytes.
        let wanted = chunk.len().min(max_bytes + 1 - bytes.len());
        let read = match reader.read(&mut chunk[..wanted]) {
            Ok(0) => break true,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        line_ends += chunk[..read].iter().filter(|&&byte| byte == b'\n').count();
        bytes.extend_from_slice(&chunk[..read]);
    };

    if !reached_end {
        bytes.truncate(max_bytes);
        drop_incomplete_utf8_tail(&mut bytes);
    }
    Ok((bytes, !reached_end))
}

/// Removes a UTF-8 sequence the bytes end in the middle of. Sequences that are
/// invalid rather than incomplete stay.
fn drop_incomplete_utf8_tail(bytes: &mut Vec<u8>) {
    // An incomplete sequence is at most three bytes long, so only the end is checked.
    for start in bytes.len().saturating_sub(3)..bytes.len() {
        if let Err(error) = std::str::from_utf8(&bytes[start..]) {
            // `error_len() == None`: the input ended in the middle of a character.
            if error.error_len().is_none() && error.valid_up_to() == 0 {
                bytes.truncate(start);
                return;
            }
        }
    }
}

/// What a generation produces: which files, in which layout, under which limits.
///
/// A request is made with [`GenerationRequest::new`], which fills in the defaults,
/// and changed through the `with_` methods or its fields:
///
/// ```
/// use cfc_core::{Format, GenerationRequest, Header};
///
/// let request = GenerationRequest::new("/project", vec!["/project/src/main.rs".into()])
///     .with_format(Format::Markdown)
///     .with_header(Header::None)
///     .with_max_output_size(64 * 1024 * 1024);
/// assert!(!request.include_tree && request.use_relative_paths);
/// ```
///
/// The request owns what it names, so that the same request serves the blocking
/// generation and the one that runs it on another thread (`generate_async`, with the
/// feature `tokio`). More fields may follow.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct GenerationRequest {
    /// The files whose content is embedded, in output order.
    pub selected_files: Vec<PathBuf>,
    /// The project root; display paths and the tree are relative to it.
    pub root_path: PathBuf,
    /// `true` if the document starts with a directory tree of the project. Default:
    /// `false` ([`Self::with_tree`] sets it).
    pub include_tree: bool,
    /// The listing the tree is drawn from (see [`TreeGenerator::generate_tree`]).
    /// Not looked at without `include_tree`.
    pub items_for_tree: Vec<FileItem>,
    /// Ignore patterns that hide entries from the tree, and from the tree only.
    pub tree_ignore_patterns: HashSet<String>,
    /// `true` if the files are headed by their path from the directory above the
    /// project root (so it starts with the name of the project), `false` if by
    /// their full path. Default: `true`.
    pub use_relative_paths: bool,
    /// Files larger than this many bytes are represented by a marker instead of
    /// their content. Default: [`DEFAULT_MAX_FILE_SIZE`].
    pub max_file_size: u64,
    /// The most the document may weigh, in bytes. A generation that would exceed it
    /// ends with [`CoreError::OutputTooLarge`]. Default: `u64::MAX`, no limit.
    pub max_output_size: u64,
    /// What the document is expected to weigh, in bytes (see
    /// [`FileHandler::estimate_output_size`]). Only a hint for allocating the
    /// document once; 0 if unknown, which is the default.
    pub expected_output_size: u64,
    /// The layout of the document. Default: [`Format::Plain`].
    pub format: Format,
    /// What the document says about itself at its beginning. Default:
    /// [`Header::Now`].
    pub header: Header,
    /// What the document says about the changes of its files, after the tree and
    /// before the files: made by a run over the changed files (`Concat::changed`,
    /// with the feature `git`). Default: `None`, the document says nothing about
    /// changes.
    pub changes: Option<ChangesSection>,
}

impl GenerationRequest {
    /// A request for a document with the content of `selected_files`, in that order,
    /// of the project at `root_path`: without a tree, with relative paths, in the
    /// default format, without a limit on the size of the document.
    pub fn new(root_path: impl Into<PathBuf>, selected_files: Vec<PathBuf>) -> Self {
        Self {
            selected_files,
            root_path: root_path.into(),
            include_tree: false,
            items_for_tree: Vec::new(),
            tree_ignore_patterns: HashSet::new(),
            use_relative_paths: true,
            max_file_size: DEFAULT_MAX_FILE_SIZE,
            max_output_size: u64::MAX,
            expected_output_size: 0,
            format: Format::default(),
            header: Header::default(),
            changes: None,
        }
    }

    /// Sets [`Self::changes`].
    pub fn with_changes(mut self, changes: ChangesSection) -> Self {
        self.changes = Some(changes);
        self
    }

    /// What [`Self::changes`] adds to the document in the format of the request,
    /// in bytes.
    pub(crate) fn size_of_changes(&self) -> u64 {
        let renderer = self.format.renderer();
        self.changes.as_ref().map_or(0, |changes| {
            let list = renderer.changes(&changes.lines).len();
            let diff = changes
                .diff
                .as_deref()
                .map_or(0, |diff| renderer.diff(diff).len());
            (list + diff) as u64
        })
    }

    /// The document starts with a directory tree drawn from `items` (usually the
    /// listing of a scan), without the entries `ignore_patterns` hide.
    pub fn with_tree(mut self, items: Vec<FileItem>, ignore_patterns: HashSet<String>) -> Self {
        self.include_tree = true;
        self.items_for_tree = items;
        self.tree_ignore_patterns = ignore_patterns;
        self
    }

    /// Sets [`Self::use_relative_paths`].
    pub fn with_relative_paths(mut self, use_relative_paths: bool) -> Self {
        self.use_relative_paths = use_relative_paths;
        self
    }

    /// Sets [`Self::max_file_size`].
    pub fn with_max_file_size(mut self, max_file_size: u64) -> Self {
        self.max_file_size = max_file_size;
        self
    }

    /// Sets [`Self::max_output_size`].
    pub fn with_max_output_size(mut self, max_output_size: u64) -> Self {
        self.max_output_size = max_output_size;
        self
    }

    /// Sets [`Self::expected_output_size`].
    pub fn with_expected_output_size(mut self, expected_output_size: u64) -> Self {
        self.expected_output_size = expected_output_size;
        self
    }

    /// Sets [`Self::format`].
    pub fn with_format(mut self, format: Format) -> Self {
        self.format = format;
        self
    }

    /// Sets [`Self::header`].
    pub fn with_header(mut self, header: Header) -> Self {
        self.header = header;
        self
    }
}

/// A file whose block has just been appended to the document: what the callback of
/// a generation is told. More fields may follow.
///
/// The callback is called on the thread that builds the document (the one that
/// called [`FileHandler::generate`] or [`FileHandler::write`]), once per file, in
/// the order of the selection, and not for the directories in a selection. It is
/// where a progress display hooks in, and from where a generation can be cancelled
/// at an exact point between two files.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct AppendedFile<'a> {
    /// The file, as the selection names it.
    pub path: &'a Path,
    /// The path the document shows for it.
    pub display_path: &'a str,
    /// Why the document holds a marker instead of the content of the file; `None`
    /// if it holds the content.
    pub skipped: Option<&'a SkipReason>,
    /// The size of the document so far, this file included, in bytes.
    pub bytes_written: u64,
}

/// A utility struct for handling file-related operations.
///
/// This struct is stateless and provides methods as associated functions.
pub struct FileHandler;

impl FileHandler {
    /// Generates the output document as a `String`: the content of the selected
    /// files, in the layout of [`GenerationRequest::format`].
    ///
    /// The document has a header ([`GenerationRequest::header`]), an optional
    /// directory tree and one block per selected file. The call blocks until it is
    /// built; cancelling `cancel` (from another thread, or from `on_file`) ends it
    /// between two files with [`CoreError::Cancelled`]. No async runtime is involved;
    /// with the feature `tokio` there is `generate_async` for callers that have one.
    ///
    /// The files are read on several threads of the generation's own, a bounded
    /// amount ahead of the document (`READ_AHEAD_FILES`, `READ_AHEAD_BYTES`,
    /// `MAX_READ_THREADS`). The document is put together on the calling thread, where
    /// `on_file` is called as well, after every file ([`AppendedFile`]). It is the
    /// same as if the files were read one after the other, and so is what `on_file`
    /// is told. Pass `|_| {}` if the progress is of no interest.
    ///
    /// When the generation returns, successfully or not, it reads no file any more
    /// and none of its threads is left: it has waited for the reads that were
    /// running. That wait is as long as the slowest of them, so a file that hangs
    /// when it is opened or read (a FIFO, a network drive that does not answer) among
    /// the up to `READ_AHEAD_FILES` files ahead delays the return of a generation
    /// that was cancelled or refused for its size, although its own file never was
    /// that one.
    ///
    /// Files that cannot be read get an inline marker instead of aborting the
    /// generation ([`SkipReason`]). A document never grows beyond
    /// [`GenerationRequest::max_output_size`]: the generation ends with
    /// [`CoreError::OutputTooLarge`] before the part that would exceed it.
    /// [`CoreError::WorkerFailed`] is what a generation ends with whose reading
    /// threads panicked or could not be started. A panic of `on_file` is passed on
    /// to the caller, after the reading threads have ended.
    ///
    /// This is [`FileHandler::write`] into a `String`: the same code builds both.
    pub fn generate(
        request: GenerationRequest,
        cancel: &CancellationToken,
        on_file: impl FnMut(&AppendedFile<'_>),
    ) -> Result<String, CoreError> {
        Self::generate_reading_ahead(
            request,
            Cancellation::requested_by(cancel),
            on_file,
            read_ahead_limits(),
        )
    }

    /// [`Self::generate`], reading `limits` ahead of the document. The document does
    /// not depend on them.
    fn generate_reading_ahead(
        request: GenerationRequest,
        cancellation: Cancellation<'_>,
        on_file: impl FnMut(&AppendedFile<'_>),
        limits: Limits,
    ) -> Result<String, CoreError> {
        let mut document = String::new();
        Self::generate_into(&mut document, request, None, cancellation, on_file, limits)?;
        Ok(document)
    }

    /// [`Self::generate`] for a selection whose entries have been read: `bodies`
    /// holds, in the order of the selection, what the document embeds for each of
    /// them (`None` for a directory). No file is read.
    pub(crate) fn generate_preloaded(
        request: GenerationRequest,
        bodies: Vec<Option<Body>>,
        cancel: &CancellationToken,
        on_file: impl FnMut(&AppendedFile<'_>),
    ) -> Result<String, CoreError> {
        let mut document = String::new();
        Self::generate_into(
            &mut document,
            request,
            Some(bodies),
            Cancellation::requested_by(cancel),
            on_file,
            read_ahead_limits(),
        )?;
        Ok(document)
    }

    /// [`Self::write`] for a selection whose entries have been read: see
    /// [`Self::generate_preloaded`].
    pub(crate) fn write_preloaded(
        request: GenerationRequest,
        bodies: Vec<Option<Body>>,
        writer: impl io::Write,
        cancel: &CancellationToken,
        on_file: impl FnMut(&AppendedFile<'_>),
    ) -> Result<u64, CoreError> {
        Self::generate_into(
            &mut Written(writer),
            request,
            Some(bodies),
            Cancellation::requested_by(cancel),
            on_file,
            read_ahead_limits(),
        )
    }

    /// Generates the output document and writes it to `writer` while it is built,
    /// so that it is never held in memory as a whole: beyond what `writer` keeps, a
    /// generation needs the files it has read ahead (`READ_AHEAD_BYTES`, and the one
    /// file that is due). Returns the size of the document, in bytes.
    ///
    /// The document is, byte for byte, the one [`FileHandler::generate`] returns for
    /// the same request, and everything said there holds here. The writer gets it in
    /// order and in several pieces per file, some of them small: hand over a
    /// buffered writer (`BufWriter`) where a write is expensive (a file, a socket).
    /// It is flushed at the end of a successful generation.
    ///
    /// # What has been written when the generation fails
    ///
    /// A generation that fails has written the beginning of the document, and that
    /// cannot be taken back. What is guaranteed:
    ///
    /// - **Never beyond the limit.** At no time has the writer been handed more
    ///   than [`GenerationRequest::max_output_size`] bytes. A part (the header, the
    ///   tree, the block of a file) is checked before its first byte is written;
    ///   the room for what closes the document is kept free from the start.
    /// - **[`CoreError::OutputTooLarge`], [`CoreError::Cancelled`],
    ///   [`CoreError::WorkerFailed`]:** the writer holds the document up to the end
    ///   of a part: the header, the tree if there is one, and the blocks of the
    ///   files `on_file` was called for, complete. What closes the document (for
    ///   [`Format::Xml`], the end tag of the root element) is missing, and the
    ///   writer has not been flushed.
    /// - **[`CoreError::Write`]** (the writer failed): what the writer accepted
    ///   before it failed, which may end inside of a part.
    ///
    /// A caller that must not leave a partial document behind writes to a temporary
    /// place and moves the result, or asks for the size beforehand
    /// ([`FileHandler::estimate_output_size`]) and does not start a generation that
    /// will not fit.
    pub fn write(
        request: GenerationRequest,
        writer: impl io::Write,
        cancel: &CancellationToken,
        on_file: impl FnMut(&AppendedFile<'_>),
    ) -> Result<u64, CoreError> {
        Self::generate_into(
            &mut Written(writer),
            request,
            None,
            Cancellation::requested_by(cancel),
            on_file,
            read_ahead_limits(),
        )
    }

    /// The generation: puts the document described by `request` into `sink`, part by
    /// part, and returns its size in bytes. The entries of the selection are read
    /// ahead of the document, unless they have been read: then `preloaded` holds
    /// what each of them embeds, in the order of the selection.
    fn generate_into<S: Sink>(
        sink: &mut S,
        request: GenerationRequest,
        preloaded: Option<Vec<Option<Body>>>,
        cancellation: Cancellation<'_>,
        mut on_file: impl FnMut(&AppendedFile<'_>),
        limits: Limits,
    ) -> Result<u64, CoreError> {
        let GenerationRequest {
            selected_files,
            root_path,
            include_tree,
            items_for_tree,
            tree_ignore_patterns,
            use_relative_paths,
            max_file_size,
            max_output_size,
            expected_output_size,
            format,
            header,
            changes,
        } = request;
        let renderer = format.renderer();

        // Never more than the document may weigh, whatever the estimate says.
        sink.reserve(usize::try_from(expected_output_size.min(max_output_size)).unwrap_or(0));
        let mut document = Document {
            sink,
            written: 0,
            max_size: max_output_size,
            closing: renderer.closing(),
        };

        let generated_at = header.generated_at();
        let summary = generated_at.as_deref().map(|generated_at| Summary {
            generated_at,
            total_files: selected_files.len(),
        });
        let opening = renderer.opening(summary.as_ref());
        document.append(&Part::new().with(opening))?;

        if include_tree {
            let tree =
                TreeGenerator::generate_tree(&items_for_tree, &root_path, &tree_ignore_patterns);
            document.append(&renderer.tree(&tree))?;
        }
        // The list has served its purpose; the files that follow can use the memory.
        drop(items_for_tree);

        // What has changed, before the files as they are now.
        if let Some(changes) = changes {
            document.append(&renderer.changes(&changes.lines))?;
            if let Some(diff) = &changes.diff {
                document.append(&renderer.diff(diff))?;
            }
        }

        // The document is put together here, in the order of the selection, from
        // what `next` yields for each entry of it.
        let mut append_files = |next: &mut dyn FnMut() -> Result<Option<Body>, CoreError>| {
            for file_path in &selected_files {
                // Checked at the start of each file, so a cancellation takes effect
                // between two files.
                if cancellation.is_cancelled() {
                    return Err(CoreError::Cancelled);
                }

                // Directories in the selection list are silently skipped.
                let Some(body) = next()? else {
                    continue;
                };

                let display_path = display_path(file_path, &root_path, use_relative_paths)?;
                document.append(&renderer.file(
                    &display_path,
                    &body.text,
                    body.skipped.as_ref(),
                ))?;
                on_file(&AppendedFile {
                    path: file_path,
                    display_path: &display_path,
                    skipped: body.skipped.as_ref(),
                    bytes_written: document.written,
                });
            }
            Ok(())
        };
        match preloaded {
            // What has been read is not read again.
            Some(bodies) => {
                let mut bodies = bodies.into_iter();
                append_files(&mut || Ok(bodies.next().flatten()))?;
            }
            // The files are read ahead of the document, on several threads. However
            // that ends, no file is read once `read_ahead` has returned.
            None => {
                let entries = SelectedEntries {
                    paths: &selected_files,
                    max_file_size,
                };
                read_ahead(&entries, limits, |entries| {
                    append_files(&mut || Ok(entries.next()?.flatten()))
                })?;
            }
        }
        document.finish()
    }

    /// What the output document for `selected` will weigh in `format`, in bytes,
    /// told from the sizes the scan has recorded. No file is opened.
    ///
    /// `selected` are the entries whose content is embedded (directories among them
    /// are skipped, as by the generation), `tree_items` the entries of the directory
    /// tree if the document gets one. The result is an estimate, not a promise: a file
    /// may have changed since it was listed, a file in a legacy encoding grows when it
    /// is decoded, the tree is counted as if nothing of it were ignored, and content
    /// that a format has to escape grows by that (see [`Format`]). For files that
    /// are still what the scan saw it is a few bytes per file off, on the high side.
    pub fn estimate_output_size<'a>(
        selected: impl IntoIterator<Item = &'a FileItem>,
        tree_items: Option<&[FileItem]>,
        max_file_size: u64,
        format: Format,
    ) -> u64 {
        let overhead = format.renderer().overhead();

        let blocks = selected
            .into_iter()
            .filter(|item| !item.is_directory)
            .map(|item| {
                let body = if item.size > max_file_size {
                    TOO_LARGE_MARKER_SIZE_ESTIMATE
                } else if item.is_binary {
                    BINARY_CONTENT_MARKER.len() as u64
                } else {
                    item.size
                };
                // The path (at most the whole path) as the plain format shows it,
                // on one line, and the frame of the block. That is an upper bound
                // for the plain format only: Markdown and XML write a path by
                // rules of their own (a longer delimiter around backticks;
                // entities and character references), a few bytes more for a path
                // with such characters, which the estimate does not count.
                (shown_name_len(item.path.as_os_str()) as u64)
                    .saturating_add(overhead.file)
                    .saturating_add(body)
            })
            .fold(0, u64::saturating_add);

        // A line of the tree: per level of depth an indentation ("│   ", 6 bytes at
        // most), then the connector (10 bytes), the icon (5 bytes), the name as the
        // tree shows it and the line end.
        let tree = tree_items.map_or(0, |items| {
            items
                .iter()
                .map(|item| {
                    let name = item
                        .path
                        .file_name()
                        .map_or(0, |name| shown_name_len(name) as u64);
                    (item.depth as u64).saturating_mul(6) + 16 + name
                })
                .fold(overhead.tree, u64::saturating_add)
        });

        overhead.frame.saturating_add(tree).saturating_add(blocks)
    }

    /// Retrieves a truncated preview of a text file's content.
    ///
    /// Shows up to `max_lines` lines. Identifies directories and binary files. The text
    /// is decoded by the same rule as for the generated output (see `decode_text`),
    /// so a file in a legacy encoding looks the same in the preview and in the document.
    ///
    /// Only the beginning of the file is read: about as much as the lines shown take,
    /// and never more than `PREVIEW_MAX_BYTES`, however large the file is.
    pub fn get_file_preview(file_path: &Path, max_lines: usize) -> Result<String, CoreError> {
        if file_path.is_dir() {
            return Ok("[DIRECTORY]".to_string());
        }
        let io_error = |e: io::Error| CoreError::io(file_path, &e);

        // The extension settles it for formats that are certainly binary; such a
        // file is not even opened.
        if has_binary_extension(file_path) {
            return Ok(BINARY_PREVIEW_MARKER.to_string());
        }
        let mut file = fs::File::open(file_path).map_err(io_error)?;
        // Everything else is what its first bytes say, as for the scan. Looking at
        // them first keeps the preview of a binary file from reading megabytes in
        // search of line ends.
        let sample = file_detection::read_sample(&mut file).map_err(io_error)?;
        if file_detection::is_binary(file_path, &sample) {
            return Ok(BINARY_PREVIEW_MARKER.to_string());
        }

        let (bytes, is_cut) = read_preview_prefix(
            io::Cursor::new(sample).chain(file),
            max_lines,
            PREVIEW_MAX_BYTES,
        )
        .map_err(io_error)?;
        Ok(preview_of(file_path, bytes, is_cut, max_lines))
    }
}

/// What the preview shows instead of the content of a binary file.
const BINARY_PREVIEW_MARKER: &str = "[BINARY FILE]";

/// Formats the preview of a file from the beginning of its content (pure, no IO).
/// `is_cut` tells that the file goes on after `bytes`.
fn preview_of(file_path: &Path, bytes: Vec<u8>, is_cut: bool, max_lines: usize) -> String {
    let Some(text) = decode_text(file_path, bytes) else {
        return BINARY_PREVIEW_MARKER.to_string();
    };

    let mut preview = String::new();
    let mut lines = text.lines();
    for line in lines.by_ref().take(max_lines) {
        preview.push_str(line);
        preview.push('\n');
    }
    if is_cut || lines.next().is_some() {
        preview.push_str("...\n[Preview truncated]");
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileItem;
    use std::collections::HashSet;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use tempfile::TempDir;

    /// A generation that reads `limits` ahead and is cancelled through `cancel`.
    fn generate_reading_ahead(
        request: GenerationRequest,
        cancel: &CancellationToken,
        on_file: impl FnMut(&AppendedFile<'_>),
        limits: Limits,
    ) -> Result<String, CoreError> {
        FileHandler::generate_reading_ahead(
            request,
            Cancellation::requested_by(cancel),
            on_file,
            limits,
        )
    }

    /// Runs a generation with the default size limit and without an observer.
    fn generate(
        selected_files: &[PathBuf],
        root_path: &Path,
        include_tree: bool,
        items_for_tree: Vec<FileItem>,
        tree_ignore_patterns: HashSet<String>,
        use_relative_paths: bool,
        cancel: &CancellationToken,
    ) -> Result<String, CoreError> {
        FileHandler::generate(
            request(
                selected_files,
                root_path,
                include_tree,
                items_for_tree,
                tree_ignore_patterns,
                use_relative_paths,
            ),
            cancel,
            |_| {},
        )
    }

    /// A request with the default size limit.
    fn request(
        selected_files: &[PathBuf],
        root_path: &Path,
        include_tree: bool,
        items_for_tree: Vec<FileItem>,
        tree_ignore_patterns: HashSet<String>,
        use_relative_paths: bool,
    ) -> GenerationRequest {
        GenerationRequest {
            include_tree,
            items_for_tree,
            tree_ignore_patterns,
            use_relative_paths,
            // A time of the form the application shows, which the snapshots mask.
            header: Header::Timestamp("2026-01-02 03:04:05".to_string()),
            ..GenerationRequest::new(root_path, selected_files.to_vec())
        }
    }

    /// A request without a tree whose document may weigh `max_output_size` bytes.
    fn request_with_limit(
        selected_files: &[PathBuf],
        root_path: &Path,
        max_output_size: u64,
    ) -> GenerationRequest {
        GenerationRequest {
            max_output_size,
            ..request(
                selected_files,
                root_path,
                false,
                vec![],
                HashSet::new(),
                true,
            )
        }
    }

    // Die Helferfunktionen bleiben unverändert
    fn setup_test_environment() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("Failed to create temp dir");
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join("src/module")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("README.md"), "This is the main readme.").unwrap();
        fs::write(
            root.join("src/main.rs"),
            "fn main() {\n    println!(\"Hello, world!\");\n}",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn add(left: usize, right: usize) -> usize {\n    left + right\n}",
        )
        .unwrap();
        fs::write(root.join("src/module/component.rs"), "// A UI component").unwrap();
        let mut long_file_content = String::new();
        for i in 1..=20 {
            long_file_content.push_str(&format!("Line {}\n", i));
        }
        fs::write(root.join("docs/large_file.txt"), long_file_content).unwrap();
        fs::write(
            root.join("assets/logo.png"),
            [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        )
        .unwrap();
        fs::write(root.join("assets/data.bin"), [0x00, 0xFF, 0xFE, 0xFD]).unwrap();
        let large_file_path = root.join("huge_file.log");
        let mut large_file = File::create(&large_file_path).unwrap();
        let chunk = vec![0u8; 1024];
        for _ in 0..(21 * 1024) {
            large_file.write_all(&chunk).unwrap();
        }
        (dir, root)
    }

    /// Generated output with the path separators of this platform written as "/", so
    /// that one snapshot serves all platforms. On Unix this is the output itself.
    fn portable_paths(content: &str) -> String {
        if cfg!(windows) {
            content.replace(std::path::MAIN_SEPARATOR, "/")
        } else {
            content.to_owned()
        }
    }

    fn create_file_items(root: &Path, paths: &[&str]) -> Vec<FileItem> {
        paths
            .iter()
            .map(|p| {
                let full_path = root.join(p);
                let metadata = fs::metadata(&full_path).unwrap();
                let is_binary = if metadata.is_dir() {
                    false
                } else {
                    !crate::file_detection::is_text_file(&full_path).unwrap_or(false)
                };
                FileItem {
                    path: full_path.clone(),
                    is_directory: metadata.is_dir(),
                    is_binary,
                    size: metadata.len(),
                    depth: p.split('/').count(),
                    parent: full_path.parent().map(|p| p.to_path_buf()),
                }
            })
            .collect()
    }

    #[test]
    fn concatenated_content_relative_with_tree() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();

        let selected_files = vec![root.join("src/main.rs"), root.join("README.md")];
        let all_items =
            create_file_items(&root, &["src", "src/main.rs", "src/lib.rs", "README.md"]);

        let content = generate(
            &selected_files,
            &root,
            true,
            all_items,
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn concatenated_content_absolute_no_tree() {
        let (_dir, root) = setup_test_environment();
        let selected_files = vec![root.join("src/main.rs"), root.join("README.md")];
        let content = generate(
            &selected_files,
            &root,
            false,
            vec![],
            HashSet::new(),
            false,
            &CancellationToken::new(),
        )
        .unwrap();

        let content = portable_paths(&content.replace(root.to_str().unwrap(), "[ROOT]"));
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]")]);
        settings.bind(|| {
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn concatenated_content_with_tree_ignores() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();
        let selected_files = vec![
            root.join("src/main.rs"),
            root.join("README.md"),
            root.join("assets/logo.png"),
        ];
        let all_items = create_file_items(
            &root,
            &[
                "src",
                "src/main.rs",
                "README.md",
                "assets",
                "assets/logo.png",
            ],
        );
        let mut tree_ignore_patterns = HashSet::new();
        tree_ignore_patterns.insert("assets/".to_string());

        let content = generate(
            &selected_files,
            &root,
            true,
            all_items,
            tree_ignore_patterns,
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn content_reading_edge_cases() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();
        let selected_files = vec![root.join("huge_file.log"), root.join("assets/data.bin")];
        let content = generate(
            &selected_files,
            &root,
            false,
            vec![],
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn get_file_preview_all_cases() {
        let (_dir, root) = setup_test_environment();
        let dir_path = root.join("src");
        let preview = FileHandler::get_file_preview(&dir_path, 10).unwrap();
        assert_eq!(preview, "[DIRECTORY]");

        let binary_path = root.join("assets/logo.png");
        let preview = FileHandler::get_file_preview(&binary_path, 10).unwrap();
        assert_eq!(preview, "[BINARY FILE]");

        let long_file_path = root.join("docs/large_file.txt");
        let preview = FileHandler::get_file_preview(&long_file_path, 5).unwrap();
        assert!(preview.starts_with("Line 1\nLine 2\nLine 3\nLine 4\nLine 5\n"));
        assert!(preview.ends_with("...\n[Preview truncated]"));

        let short_file_path = root.join("src/main.rs");
        let preview = FileHandler::get_file_preview(&short_file_path, 10).unwrap();
        let expected_content = "fn main() {\n    println!(\"Hello, world!\");\n}\n";
        assert_eq!(preview, expected_content);
    }

    /// Runs a generation without tree and with relative paths for the given selection.
    fn generate_plain(selected_files: &[PathBuf], root: &Path) -> Result<String, CoreError> {
        generate(
            selected_files,
            root,
            false,
            vec![],
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
    }

    /// Extracts the body of the file block whose display path ends with `name`.
    fn file_block_body<'a>(content: &'a str, name: &str) -> &'a str {
        let header = format!("{name}\n===FILE-START===\n");
        let start = content.find(&header).expect("file block not found") + header.len();
        let end = content[start..]
            .find("---FILE-END-----\n")
            .expect("file block not terminated");
        &content[start..start + end]
    }

    #[test]
    fn generate_content_marks_unreadable_file_and_continues() {
        let (_dir, root) = setup_test_environment();

        let selected_files = vec![
            root.join("README.md"),                    // valid
            root.join("path/to/nonexistent/file.txt"), // vanished since the scan
            root.join("src/main.rs"),                  // must still be processed
        ];

        let content = generate_plain(&selected_files, &root)
            .expect("an unreadable file must not abort the generation");

        assert_eq!(
            file_block_body(&content, "README.md"),
            "This is the main readme.\n"
        );
        let marker = file_block_body(&content, "path/to/nonexistent/file.txt");
        assert!(
            marker.starts_with("[FILE UNREADABLE: ") && marker.ends_with(" - CONTENT SKIPPED]\n"),
            "unexpected marker: {marker:?}"
        );
        assert!(
            marker.len() > "[FILE UNREADABLE:  - CONTENT SKIPPED]\n".len(),
            "marker should state a reason: {marker:?}"
        );
        assert!(file_block_body(&content, "src/main.rs").starts_with("fn main() {"));
    }

    #[test]
    fn latin1_text_file_is_included_with_its_characters_intact() {
        let (_dir, root) = setup_test_environment();
        let latin1_path = root.join("legacy.txt");
        // "Größe: Können wir? Ja." encoded as Latin-1: 0xF6, 0xDF are not valid UTF-8.
        fs::write(&latin1_path, b"Gr\xf6\xdfe: K\xf6nnen wir? Ja.\n").unwrap();

        let content = generate_plain(&[latin1_path], &root).unwrap();

        assert_eq!(
            file_block_body(&content, "legacy.txt"),
            "Größe: Können wir? Ja.\n"
        );
    }

    #[test]
    fn windows_1252_decoding_maps_every_byte_to_one_character() {
        let all_bytes: Vec<u8> = (0..=255).collect();

        let decoded = decode_windows_1252(&all_bytes);

        assert_eq!(decoded.chars().count(), 256);
        assert!(!decoded.contains('\u{FFFD}'));
        // ASCII and the Latin-1 range are identity mappings ...
        assert_eq!(decode_windows_1252(b"A\xe4\xf6\xfc\xdf\xff"), "Aäöüßÿ");
        // ... while 0x80..=0x9F holds the Windows-specific punctuation.
        assert_eq!(
            decode_windows_1252(b"\x80 \x93x\x94 \x85 \x99"),
            "€ “x” … ™"
        );
        assert_eq!(decode_windows_1252(b"\x81"), "\u{0081}");
    }

    #[test]
    fn non_utf8_file_with_nul_bytes_is_skipped_as_binary() {
        let (_dir, root) = setup_test_environment();
        // A text extension must not override binary-looking content (e.g. UTF-16).
        let binary_path = root.join("utf16.txt");
        fs::write(&binary_path, b"\xff\xfeh\x00i\x00").unwrap();

        let content = generate_plain(&[binary_path], &root).unwrap();

        assert_eq!(
            file_block_body(&content, "utf16.txt"),
            "[BINARY OR NON-UTF8 FILE - CONTENT SKIPPED]\n"
        );
    }

    #[test]
    fn decode_file_bytes_classifies_content() {
        let decode =
            |name: &str, bytes: &[u8]| decode_file_bytes(Path::new(name), bytes.to_vec()).text;

        assert_eq!(decode("a.txt", "héllo".as_bytes()), "héllo");
        assert_eq!(decode("no_extension", b"caf\xe9"), "café");
        // The extension of a format that is never text settles it, without NUL bytes.
        assert_eq!(decode("a.png", b"caf\xe9"), BINARY_CONTENT_MARKER);
        // An extension text formats share with binary ones does not: the content does.
        assert_eq!(decode("model.obj", b"v 0 1 0\n"), "v 0 1 0\n");
        assert_eq!(decode("a.bin", b"caf\xe9"), "café");
        assert_eq!(decode("a.bin", b"\x7fELF\x00"), BINARY_CONTENT_MARKER);
        assert_eq!(decode("a.txt", b"\x00\xff"), BINARY_CONTENT_MARKER);
    }

    #[test]
    fn concatenated_content_handles_empty_selection() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();

        // Test with an empty vector of selected files
        let selected_files: Vec<PathBuf> = vec![];

        let content = generate(
            &selected_files,
            &root,
            true,   // include_tree
            vec![], // no items for tree either
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            // The snapshot should just contain the header and an empty tree
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn concatenated_content_handles_file_without_final_newline() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();

        // Create a file specifically without a trailing newline
        let no_newline_path = root.join("no_newline.txt");
        fs::write(&no_newline_path, "Line 1\nLine 2").unwrap();

        // Create an empty file
        let empty_file_path = root.join("empty.txt");
        fs::write(&empty_file_path, "").unwrap();

        let selected_files = vec![no_newline_path, empty_file_path];

        let content = generate(
            &selected_files,
            &root,
            false, // include_tree
            vec![],
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            // The snapshot will verify that a newline was added to the first file's content
            // and that the empty file was handled gracefully.
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn concatenated_content_handles_special_path_characters() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();

        // --- Setup für diesen spezifischen Test ---
        // Erstelle einen Ordner mit Leerzeichen im Namen
        let complex_dir = root.join("Mein Ordner");
        fs::create_dir(&complex_dir).unwrap();

        // Erstelle eine Datei mit Umlaut im Namen in diesem Ordner
        let special_char_path = complex_dir.join("Lösung.rs");
        fs::write(&special_char_path, "pub const ANSWER: i32 = 42;").unwrap();

        // --- Test-Inputs ---
        let selected_files = vec![special_char_path.clone()];
        let all_items = vec![
            create_file_items(&root, &["Mein Ordner"])[0].clone(),
            create_file_items(&complex_dir, &["Lösung.rs"])[0].clone(),
        ];

        // --- Execute ---
        let content = generate(
            &selected_files,
            &root,
            true, // Wir wollen den Baum sehen, um das Rendering zu prüfen
            all_items,
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        // --- Assert ---
        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            // Der Snapshot wird beweisen, ob die Sonderzeichen korrekt dargestellt werden.
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn content_reading_handles_exact_size_boundary() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();

        const MAX_SIZE: u64 = DEFAULT_MAX_FILE_SIZE;

        // --- Setup für diesen spezifischen Test ---
        // Datei 1: Exakt die maximal erlaubte Grösse
        let exact_size_path = root.join("exact_20mb_file.dat");
        let file_ok = File::create(&exact_size_path).unwrap();
        file_ok.set_len(MAX_SIZE).unwrap(); // Effizientes Erstellen einer grossen Datei

        // Datei 2: Ein Byte zu gross
        let too_large_path = root.join("too_large_file.dat");
        let file_too_large = File::create(&too_large_path).unwrap();
        file_too_large.set_len(MAX_SIZE + 1).unwrap();

        // --- Test-Inputs ---
        let selected_files = vec![exact_size_path.clone(), too_large_path.clone()];

        // --- Execute ---
        let content = generate(
            &selected_files,
            &root,
            false,
            vec![],
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        // --- Assert ---
        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            // Dieser Snapshot wird das Verhalten an der Grenze exakt dokumentieren.
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn concatenated_content_skips_directories_in_selection() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();

        // Select a valid file AND a directory
        let selected_files = vec![root.join("src/main.rs"), root.join("src")];

        let content = generate(
            &selected_files,
            &root,
            false,
            vec![],
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        // The snapshot should only contain the content of main.rs.
        // The directory should be silently skipped by the `continue` statement.
        let content = portable_paths(&content);
        let mut settings = insta::Settings::clone_current();
        settings.set_filters(vec![
            (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            (project_name, "[PROJECT_NAME]"),
        ]);
        settings.bind(|| {
            insta::assert_snapshot!(content);
        });
    }

    #[test]
    fn concatenated_content_handles_root_path_without_parent() {
        // This test covers the `else` branch of `root_path.parent()`
        let (_dir, mut root) = setup_test_environment();
        let readme_path = root.join("README.md");

        // Simulate the root path being "/"
        root = PathBuf::from("/");
        let selected_files = vec![readme_path.clone()];

        let content = generate(
            &selected_files,
            &root,
            false,
            vec![],
            HashSet::new(),
            true,
            &CancellationToken::new(),
        )
        .unwrap();

        // In this case, `use_relative_paths` falls back to the full, absolute path.
        let content = content.replace(readme_path.to_str().unwrap(), "[README_PATH]");
        insta::with_settings!({
            filters => vec![
                (r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}", "[DATETIME]"),
            ]
        }, {
            insta::assert_snapshot!(content);
        });
    }

    /// Requests cancellation as soon as the first file has been appended.
    struct CancelAfterFirstFile {
        cancel: CancellationToken,
        appended: std::sync::Mutex<Vec<PathBuf>>,
    }

    impl CancelAfterFirstFile {
        fn file_appended(&self, file_path: &Path) {
            self.appended.lock().unwrap().push(file_path.to_path_buf());
            self.cancel.cancel();
        }
    }

    #[test]
    fn generate_content_can_be_cancelled_deterministically() {
        let (_dir, root) = setup_test_environment();
        let selected_files = vec![root.join("src/main.rs"), root.join("README.md")];
        let cancel = CancellationToken::new();
        let observer = CancelAfterFirstFile {
            cancel: cancel.clone(),
            appended: Default::default(),
        };

        let result = FileHandler::generate(
            request(&selected_files, &root, false, vec![], HashSet::new(), true),
            &cancel,
            |file: &AppendedFile<'_>| observer.file_appended(file.path),
        );

        assert!(
            matches!(result, Err(CoreError::Cancelled)),
            "The generation should have been cancelled between the two files, got {result:?}"
        );
        assert_eq!(
            *observer.appended.lock().unwrap(),
            vec![root.join("src/main.rs")],
            "Only the first file may have been processed"
        );
    }

    #[test]
    fn observer_is_told_about_every_appended_file_but_not_about_directories() {
        let (_dir, root) = setup_test_environment();
        let selected_files = vec![
            root.join("src/main.rs"),
            root.join("src"),
            root.join("README.md"),
        ];
        let observer = CancelAfterFirstFile {
            cancel: CancellationToken::new(),
            appended: Default::default(),
        };

        FileHandler::generate(
            request(&selected_files, &root, false, vec![], HashSet::new(), true),
            &CancellationToken::new(),
            |file: &AppendedFile<'_>| observer.file_appended(file.path),
        )
        .unwrap();

        assert_eq!(
            *observer.appended.lock().unwrap(),
            vec![root.join("src/main.rs"), root.join("README.md")]
        );
    }

    #[test]
    fn size_limit_of_the_request_decides_which_files_are_inlined() {
        let (_dir, root) = setup_test_environment();
        let small = root.join("small.txt");
        let large = root.join("large.txt");
        fs::write(&small, "12345").unwrap();
        fs::write(&large, "123456").unwrap();
        let selected_files = vec![small, large];
        let mut request = request(&selected_files, &root, false, vec![], HashSet::new(), true);
        request.max_file_size = 5;

        let content = FileHandler::generate(request, &CancellationToken::new(), |_| {}).unwrap();

        assert_eq!(file_block_body(&content, "small.txt"), "12345\n");
        assert_eq!(
            file_block_body(&content, "large.txt"),
            "[FILE TOO LARGE: 6 bytes - CONTENT SKIPPED]\n"
        );
    }

    /// A sink that remembers the pieces it was handed.
    #[derive(Default)]
    struct Pieces(Vec<String>);

    impl Sink for Pieces {
        fn put(&mut self, text: &str) -> io::Result<()> {
            self.0.push(text.to_string());
            Ok(())
        }
    }

    #[test]
    fn a_document_takes_a_part_whole_or_not_at_all() {
        let mut sink = Pieces::default();
        let mut document = Document {
            sink: &mut sink,
            written: 0,
            max_size: 10,
            closing: "END",
        };

        document.append(&Part::new().with("ab").with("cd")).unwrap();
        assert_eq!(document.written, 4);
        // 4 + 4 + the closing are more than 10: nothing of the part is taken.
        let refused = document.append(&Part::new().with("ef").with("gh"));
        assert_eq!(refused, Err(CoreError::OutputTooLarge { limit: 10 }));
        assert_eq!(document.written, 4);
        // 4 + 3 + the closing are exactly 10.
        document.append(&Part::new().with("xyz")).unwrap();
        assert_eq!(document.finish(), Ok(10));
        assert_eq!(sink.0, ["ab", "cd", "xyz", "END"]);
    }

    #[test]
    fn a_sink_that_fails_ends_the_document_with_its_error() {
        struct Full;
        impl Sink for Full {
            fn put(&mut self, _text: &str) -> io::Result<()> {
                Err(io::Error::other("no space left"))
            }
        }
        let mut document = Document {
            sink: &mut Full,
            written: 0,
            max_size: u64::MAX,
            closing: "",
        };
        assert_eq!(
            document.append(&Part::new().with("a")),
            Err(CoreError::Write {
                kind: io::ErrorKind::Other,
                message: "no space left".to_string()
            })
        );
    }

    #[test]
    fn generation_stops_before_the_document_exceeds_its_size_limit() {
        let (_dir, root) = setup_test_environment();
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        fs::write(&first, "a".repeat(600)).unwrap();
        fs::write(&second, "b".repeat(600)).unwrap();
        let selected_files = vec![first.clone(), second];
        fn generate_within(
            selected_files: &[PathBuf],
            root: &Path,
            max_output_size: u64,
            on_file: impl FnMut(&AppendedFile<'_>),
        ) -> Result<String, CoreError> {
            FileHandler::generate(
                request_with_limit(selected_files, root, max_output_size),
                &CancellationToken::new(),
                on_file,
            )
        }
        let files = selected_files.as_slice();

        // Without a limit: this is how large the document is.
        let unlimited = generate_within(files, &root, u64::MAX, |_| {}).unwrap();
        let size = unlimited.len() as u64;
        assert!((1200..1400).contains(&size), "{size}");

        // A limit of exactly its size is met, a byte less is not.
        assert_eq!(
            generate_within(files, &root, size, |_| {}).unwrap().len() as u64,
            size
        );
        let result = generate_within(files, &root, size - 1, |_| {});
        assert!(
            matches!(result, Err(CoreError::OutputTooLarge { limit }) if limit == size - 1),
            "{result:?}"
        );

        // The limit is checked as the document grows: the first file still fitted,
        // and the generation ended before the second one was appended.
        let observer = CancelAfterFirstFile {
            // The flag of another generation: this one is not cancelled.
            cancel: CancellationToken::new(),
            appended: Default::default(),
        };
        let result = generate_within(files, &root, 1000, |file: &AppendedFile<'_>| {
            observer.file_appended(file.path)
        });
        assert!(matches!(result, Err(CoreError::OutputTooLarge { .. })));
        assert_eq!(*observer.appended.lock().unwrap(), vec![first]);
    }

    /// The expected size is a hint: it neither lifts the limit nor reserves beyond it.
    #[test]
    fn expected_size_does_not_change_what_is_generated() {
        let (_dir, root) = setup_test_environment();
        let selected_files = vec![root.join("README.md")];
        let generate_expecting = |expected_output_size| {
            let mut request = request_with_limit(&selected_files, &root, 4096);
            request.expected_output_size = expected_output_size;
            FileHandler::generate(request, &CancellationToken::new(), |_| {}).unwrap()
        };
        let body_of = |document: String| file_block_body(&document, "README.md").to_string();

        let plain = body_of(generate_expecting(0));
        assert_eq!(plain, "This is the main readme.\n");
        assert_eq!(body_of(generate_expecting(100)), plain);
        assert_eq!(body_of(generate_expecting(u64::MAX)), plain);
    }

    #[test]
    fn a_tree_alone_can_exceed_the_size_limit() {
        let (_dir, root) = setup_test_environment();
        let items = create_file_items(&root, &["src", "src/main.rs", "README.md"]);
        let mut request = request(&[], &root, true, items, HashSet::new(), true);
        request.max_output_size = 80;

        let result = FileHandler::generate(request, &CancellationToken::new(), |_| {});
        assert!(matches!(
            result,
            Err(CoreError::OutputTooLarge { limit: 80 })
        ));
    }

    #[test]
    fn estimated_size_is_close_to_the_generated_document_and_not_below_it() {
        let (_dir, root) = setup_test_environment();
        fs::write(root.join("src/big.rs"), "let x = 1;\n".repeat(4000)).unwrap();
        let listed = [
            "src",
            "src/main.rs",
            "src/big.rs",
            "src/module",
            "src/module/component.rs",
            "assets",
            "assets/logo.png",
            "README.md",
            "docs",
        ];
        // The items carry the sizes of their files, as a scan records them.
        let items = create_file_items(&root, &listed);
        let selected: Vec<&FileItem> = items.iter().filter(|item| !item.is_directory).collect();
        let selected_files: Vec<PathBuf> = selected.iter().map(|item| item.path.clone()).collect();

        for include_tree in [false, true] {
            let estimate = FileHandler::estimate_output_size(
                selected.iter().copied(),
                include_tree.then_some(items.as_slice()),
                DEFAULT_MAX_FILE_SIZE,
                Format::Plain,
            );
            let document = generate(
                &selected_files,
                &root,
                include_tree,
                items.clone(),
                HashSet::new(),
                true,
                &CancellationToken::new(),
            )
            .unwrap();
            let actual = document.len() as u64;

            assert!(estimate >= actual, "{estimate} < {actual}");
            assert!(
                estimate - actual < 100 * listed.len() as u64 + 100,
                "tree: {include_tree}, estimate {estimate}, actual {actual}"
            );
        }
    }

    #[test]
    fn estimated_size_counts_a_marker_for_content_that_is_not_embedded() {
        let item = |name: &str, size: u64, is_binary: bool, is_directory: bool| FileItem {
            path: PathBuf::from("/p").join(name),
            size,
            is_binary,
            is_directory,
            ..Default::default()
        };
        let estimate = |items: &[FileItem]| {
            FileHandler::estimate_output_size(items.iter(), None, 1000, Format::Plain)
        };
        let nothing = estimate(&[]);

        let text = estimate(&[item("a", 900, false, false)]) - nothing;
        let too_large = estimate(&[item("a", 5_000_000, false, false)]) - nothing;
        let binary = estimate(&[item("a", 900, true, false)]) - nothing;
        let directory = estimate(&[item("a", 0, false, true)]) - nothing;

        assert!((900..1000).contains(&text), "{text}");
        assert!(too_large < 150, "{too_large}");
        assert!(binary < 150, "{binary}");
        assert_eq!(directory, 0);
        // Sizes that cannot be added up do not wrap around.
        let huge = [
            item("a", u64::MAX, false, false),
            item("b", 900, false, false),
        ];
        assert_eq!(
            FileHandler::estimate_output_size(huge.iter(), None, u64::MAX, Format::Plain),
            u64::MAX
        );
    }

    #[test]
    fn generate_content_cancelled_before_start_returns_cancelled() {
        let (_dir, root) = setup_test_environment();
        // Even an unreadable file must not mask a cancellation.
        let selected_files = vec![root.join("does_not_exist.txt")];

        let result = generate(
            &selected_files,
            &root,
            false,
            vec![],
            HashSet::new(),
            true,
            &CancellationToken::cancelled(),
        );

        assert!(matches!(result, Err(CoreError::Cancelled)));
    }

    /// Records the files a generation appends and requests cancellation once
    /// `cancel_after` of them have been appended (never, if `None`).
    #[derive(Default)]
    struct Recorder {
        appended: std::sync::Mutex<Vec<PathBuf>>,
        cancel_after: Option<usize>,
        cancel: CancellationToken,
    }

    impl Recorder {
        fn file_appended(&self, file_path: &Path) {
            let mut appended = self.appended.lock().unwrap();
            appended.push(file_path.to_path_buf());
            if Some(appended.len()) == self.cancel_after {
                self.cancel.cancel();
            }
        }
    }

    /// Reads one file after the other, as the generation did before it read ahead.
    const ONE_BY_ONE: Limits = Limits {
        workers: 1,
        max_entries_ahead: 1,
        max_bytes_ahead: 0,
    };

    /// Reads on many threads, far ahead.
    const FAR_AHEAD: Limits = Limits {
        workers: 8,
        max_entries_ahead: 512,
        max_bytes_ahead: u64::MAX,
    };

    /// A selection of every kind of entry, many times over: text of various
    /// lengths (with and without a final line end, empty), a legacy encoding,
    /// binary content, a file beyond the size limit of [`mixed_request`], a
    /// directory and a file that does not exist.
    fn mixed_selection(root: &Path, rounds: usize) -> Vec<PathBuf> {
        let mut selected = Vec::new();
        for round in 0..rounds {
            let dir = root.join(format!("mixed/{round:03}"));
            fs::create_dir_all(&dir).unwrap();
            let mut add = |name: &str, content: &[u8]| {
                let path = dir.join(name);
                fs::write(&path, content).unwrap();
                selected.push(path);
            };
            add("short.txt", format!("file {round}").as_bytes());
            add("lines.txt", "line\n".repeat(round * 7 % 50).as_bytes());
            add("empty.txt", b"");
            add(
                "long.txt",
                "0123456789abcdef".repeat(round * 131).as_bytes(),
            );
            add("latin1.txt", b"caf\xE9 au lait\n");
            add("data.bin", &[0x00, 0xFF, 0xFE, 0xFD]);
            add("too_large.txt", "x".repeat(40_000).as_bytes());
            selected.push(dir.clone());
            selected.push(dir.join("missing.txt"));
        }
        selected
    }

    /// The files that [`mixed_selection`] has a block for: all but the directories.
    fn files_of(selected: &[PathBuf]) -> Vec<PathBuf> {
        selected.iter().filter(|p| !p.is_dir()).cloned().collect()
    }

    fn mixed_request(selected: &[PathBuf], root: &Path) -> GenerationRequest {
        GenerationRequest {
            max_file_size: 30_000,
            ..request(selected, root, false, vec![], HashSet::new(), true)
        }
    }

    /// The document without its first line, which holds the time of the generation.
    fn without_date(document: &str) -> &str {
        document.split_once('\n').unwrap().1
    }

    #[test]
    fn document_does_not_depend_on_how_far_is_read_ahead() {
        let (_dir, root) = setup_test_environment();
        let selected = mixed_selection(&root, 40);
        let never = CancellationToken::new;

        let one_by_one = generate_reading_ahead(
            mixed_request(&selected, &root),
            &never(),
            |_| {},
            ONE_BY_ONE,
        )
        .unwrap();

        // The blocks are those of the selection, in its order, each kind as expected.
        let block_starts: Vec<&str> = one_by_one
            .lines()
            .zip(one_by_one.lines().skip(1))
            .filter(|(_, next)| *next == "===FILE-START===")
            .map(|(path, _)| path)
            .collect();
        let expected_paths: Vec<String> = files_of(&selected)
            .iter()
            .map(|path| display_path(path, &root, true).unwrap())
            .collect();
        assert_eq!(block_starts, expected_paths);
        let sep = std::path::MAIN_SEPARATOR;
        let body = |name: &str| file_block_body(&one_by_one, &format!("039{sep}{name}"));
        assert_eq!(body("short.txt"), "file 39\n");
        assert_eq!(body("latin1.txt"), "café au lait\n");
        assert_eq!(body("data.bin"), format!("{BINARY_CONTENT_MARKER}\n"));
        assert_eq!(
            body("too_large.txt"),
            "[FILE TOO LARGE: 40000 bytes - CONTENT SKIPPED]\n"
        );
        assert!(body("missing.txt").starts_with("[FILE UNREADABLE: "));

        let tight = Limits {
            max_bytes_ahead: 10_000,
            ..FAR_AHEAD
        };
        for limits in [FAR_AHEAD, tight, read_ahead_limits()] {
            let read_ahead =
                generate_reading_ahead(mixed_request(&selected, &root), &never(), |_| {}, limits)
                    .unwrap();
            assert!(
                without_date(&read_ahead) == without_date(&one_by_one),
                "The document differs when read with {limits:?}"
            );
        }
    }

    #[test]
    fn observer_hears_of_the_files_in_the_order_of_the_selection_when_reading_ahead() {
        let (_dir, root) = setup_test_environment();
        let selected = mixed_selection(&root, 40);
        let observer = Recorder::default();

        generate_reading_ahead(
            mixed_request(&selected, &root),
            &CancellationToken::new(),
            |file: &AppendedFile<'_>| observer.file_appended(file.path),
            FAR_AHEAD,
        )
        .unwrap();

        assert_eq!(*observer.appended.lock().unwrap(), files_of(&selected));
    }

    /// A generation that ends early takes its threads with it: the next one is none
    /// the worse for it.
    #[test]
    fn a_generation_that_ends_early_leaves_nothing_behind_for_the_next_one() {
        let (_dir, root) = setup_test_environment();
        let selected = mixed_selection(&root, 20);
        let generate = |limits| {
            generate_reading_ahead(
                mixed_request(&selected, &root),
                &CancellationToken::new(),
                |_| {},
                limits,
            )
        };
        let one_by_one = generate(ONE_BY_ONE).unwrap();

        let observer = Recorder {
            cancel_after: Some(3),
            ..Recorder::default()
        };
        let cancelled = generate_reading_ahead(
            mixed_request(&selected, &root),
            &observer.cancel,
            |file: &AppendedFile<'_>| observer.file_appended(file.path),
            read_ahead_limits(),
        );
        assert!(matches!(cancelled, Err(CoreError::Cancelled)));

        let again = generate(read_ahead_limits()).unwrap();
        assert!(without_date(&again) == without_date(&one_by_one));
    }

    /// Generations at the same time, each on a thread of the caller, share nothing.
    #[test]
    fn generations_at_the_same_time_do_not_disturb_each_other() {
        let (_dir, root) = setup_test_environment();
        let selected = mixed_selection(&root, 20);
        let reversed: Vec<PathBuf> = selected.iter().rev().cloned().collect();
        let generate = |selected: &[PathBuf], limits| {
            generate_reading_ahead(
                mixed_request(selected, &root),
                &CancellationToken::new(),
                |_| {},
                limits,
            )
            .unwrap()
        };
        let expected = generate(&selected, ONE_BY_ONE);
        let expected_reversed = generate(&reversed, ONE_BY_ONE);

        let documents: Vec<(bool, String)> = std::thread::scope(|threads| {
            let generations: Vec<_> = [
                (false, read_ahead_limits()),
                (true, read_ahead_limits()),
                (false, FAR_AHEAD),
                (true, FAR_AHEAD),
                (false, read_ahead_limits()),
                (true, ONE_BY_ONE),
            ]
            .into_iter()
            .map(|(is_reversed, limits)| {
                let selected = if is_reversed { &reversed } else { &selected };
                let generate = &generate;
                threads.spawn(move || (is_reversed, generate(selected, limits)))
            })
            .collect();
            generations
                .into_iter()
                .map(|generation| generation.join().unwrap())
                .collect()
        });

        assert_eq!(documents.len(), 6);
        for (is_reversed, document) in documents {
            let expected = if is_reversed {
                &expected_reversed
            } else {
                &expected
            };
            assert!(without_date(&document) == without_date(expected));
        }
    }

    /// The observer is called on the thread of the caller, so it needs neither be
    /// shared between threads nor outlive the call; a shared one works as well.
    #[test]
    fn the_observer_is_called_on_the_calling_thread() {
        struct OnThread {
            expected: std::thread::ThreadId,
            // Neither `Send` nor `Sync`.
            calls: std::rc::Rc<std::cell::Cell<usize>>,
        }
        impl OnThread {
            fn file_appended(&self, _file_path: &Path) {
                assert_eq!(std::thread::current().id(), self.expected);
                self.calls.set(self.calls.get() + 1);
            }
        }
        let (_dir, root) = setup_test_environment();
        let selected = mixed_selection(&root, 5);
        let observer = OnThread {
            expected: std::thread::current().id(),
            calls: Default::default(),
        };

        FileHandler::generate(
            mixed_request(&selected, &root),
            &CancellationToken::new(),
            |file: &AppendedFile<'_>| observer.file_appended(file.path),
        )
        .unwrap();
        assert_eq!(observer.calls.get(), files_of(&selected).len());

        let shared = Arc::new(Recorder::default());
        FileHandler::generate(
            mixed_request(&selected, &root),
            &CancellationToken::new(),
            |file: &AppendedFile<'_>| shared.file_appended(file.path),
        )
        .unwrap();
        assert_eq!(*shared.appended.lock().unwrap(), files_of(&selected));
    }

    /// A panic of the observer reaches the caller, and the reading threads have
    /// ended by then (the call would not return otherwise).
    #[test]
    fn a_panic_of_the_observer_is_passed_on_to_the_caller() {
        struct Panics;
        impl Panics {
            fn file_appended(&self, _file_path: &Path) {
                panic!("the observer gives up");
            }
        }
        let (_dir, root) = setup_test_environment();
        let selected = mixed_selection(&root, 20);

        let panic = std::panic::catch_unwind(|| {
            FileHandler::generate(
                mixed_request(&selected, &root),
                &CancellationToken::new(),
                |file: &AppendedFile<'_>| Panics.file_appended(file.path),
            )
        })
        .unwrap_err();

        assert_eq!(panic.downcast_ref::<&str>(), Some(&"the observer gives up"));
    }

    /// The files read ahead do not get into the document, and nobody hears of them,
    /// once the generation is cancelled.
    #[test]
    fn cancellation_takes_effect_between_two_files_however_far_is_read_ahead() {
        let (_dir, root) = setup_test_environment();
        let selected = mixed_selection(&root, 40);

        for limits in [ONE_BY_ONE, FAR_AHEAD, read_ahead_limits()] {
            let observer = Recorder {
                cancel_after: Some(11),
                ..Recorder::default()
            };
            let result = generate_reading_ahead(
                mixed_request(&selected, &root),
                &observer.cancel,
                |file: &AppendedFile<'_>| observer.file_appended(file.path),
                limits,
            );

            assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
            assert_eq!(
                *observer.appended.lock().unwrap(),
                files_of(&selected)[..11],
                "{limits:?}"
            );
        }
    }

    /// The limit is checked for every file in turn: what was read ahead neither gets
    /// into the document nor counts towards its size.
    #[test]
    fn size_limit_ends_the_generation_at_the_same_file_however_far_is_read_ahead() {
        let (_dir, root) = setup_test_environment();
        let selected: Vec<PathBuf> = (0..200)
            .map(|i| {
                let path = root.join(format!("part_{i:03}.txt"));
                fs::write(&path, "b".repeat(100)).unwrap();
                path
            })
            .collect();
        // The document of the first 100 files is the limit: the 101st does not fit.
        // (100 and 200: the headers, which name the number of files, weigh the same.)
        let limit = generate_reading_ahead(
            request_with_limit(&selected[..100], &root, u64::MAX),
            &CancellationToken::new(),
            |_| {},
            ONE_BY_ONE,
        )
        .unwrap()
        .len() as u64;

        for limits in [ONE_BY_ONE, FAR_AHEAD, read_ahead_limits()] {
            let observer = Recorder::default();
            let result = generate_reading_ahead(
                request_with_limit(&selected, &root, limit),
                &CancellationToken::new(),
                |file: &AppendedFile<'_>| observer.file_appended(file.path),
                limits,
            );

            assert!(
                matches!(result, Err(CoreError::OutputTooLarge { limit: l }) if l == limit),
                "{result:?}"
            );
            assert_eq!(
                *observer.appended.lock().unwrap(),
                selected[..100],
                "{limits:?}"
            );
        }
    }

    /// What the generation reads ahead is settled by `probe` and `load` together as
    /// a file read in one go would be.
    #[test]
    fn selected_entries_settle_without_reading_what_needs_no_content() {
        let (_dir, root) = setup_test_environment();
        let entries = SelectedEntries {
            paths: &[
                root.join("README.md"),
                root.join("src"),
                root.join("huge_file.log"),
                root.join("does_not_exist.txt"),
            ],
            max_file_size: DEFAULT_MAX_FILE_SIZE,
        };

        assert!(matches!(entries.probe(0), Probed::Weighs(24)));
        let readme = entries.load(0).unwrap();
        assert_eq!(readme.text, "This is the main readme.");
        assert_eq!(readme.skipped, None);
        assert!(matches!(entries.probe(1), Probed::Settled(None)));
        assert!(matches!(
            entries.probe(2),
            Probed::Settled(Some(Body {
                text,
                skipped: Some(SkipReason::TooLarge { size: 22020096 }),
            })) if text.starts_with("[FILE TOO LARGE: 22020096 bytes")
        ));
        assert!(matches!(
            entries.probe(3),
            Probed::Settled(Some(Body {
                text,
                skipped: Some(SkipReason::Unreadable { .. }),
            })) if text.starts_with("[FILE UNREADABLE: ")
        ));
        // A file that vanishes between the two steps is unreadable, not an error.
        let vanished = entries.load(3).unwrap();
        assert!(vanished.text.starts_with("[FILE UNREADABLE: "));
        assert!(matches!(
            vanished.skipped,
            Some(SkipReason::Unreadable { .. })
        ));
    }

    /// A line that is not valid UTF-8 is shown the way the generation embeds it:
    /// decoded as Windows-1252 instead of being replaced by an error marker.
    #[test]
    fn get_preview_handles_corrupted_line() {
        let (_dir, root) = setup_test_environment();

        // Create a file that starts with valid text but contains an invalid UTF-8 sequence later
        let corrupted_file_path = root.join("corrupted.txt");
        // 0x99 is an invalid start byte for a UTF-8 sequence
        let content: Vec<u8> =
            b"This is a valid line.\nAnd this one is not -> \x99 so good.".to_vec();
        fs::write(&corrupted_file_path, content).unwrap();

        let preview = FileHandler::get_file_preview(&corrupted_file_path, 10).unwrap();

        // The snapshot shows the second line with 0x99 decoded as Windows-1252.
        insta::assert_snapshot!(preview);
    }

    #[test]
    fn preview_and_generation_show_the_same_text_for_a_latin1_file() {
        let (_dir, root) = setup_test_environment();
        let path = root.join("latin1.txt");
        fs::write(&path, b"Gr\xF6\xDFe: 5 \x80\r\nzweite Zeile\n").unwrap();

        let preview = FileHandler::get_file_preview(&path, 10).unwrap();
        let generated = generate_plain(std::slice::from_ref(&path), &root).unwrap();

        assert_eq!(preview, "Größe: 5 €\nzweite Zeile\n");
        assert_eq!(
            file_block_body(&generated, "latin1.txt"),
            "Größe: 5 €\r\nzweite Zeile\n"
        );
    }

    #[test]
    fn preview_of_binary_looking_text_extension_is_reported_as_binary() {
        let (_dir, root) = setup_test_environment();
        let path = root.join("data.txt");
        fs::write(&path, b"\x00\x01\xFF\xFE\x00\x00").unwrap();

        assert_eq!(
            FileHandler::get_file_preview(&path, 10).unwrap(),
            "[BINARY FILE]"
        );
    }

    /// The scan, the preview, the content search and the generated output apply one
    /// rule, so they agree about every file: what is listed as text can be previewed,
    /// searched and embedded, and what is listed as binary is a marker everywhere.
    #[test]
    fn scan_preview_search_and_generation_agree_on_what_is_binary() {
        use crate::ContentSearch;

        let (_dir, root) = setup_test_environment();
        // (file name, content, is it binary?)
        let cases: &[(&str, &[u8], bool)] = &[
            // Extensions that used to be taken for binary without a look.
            ("main.d", b"needle: import std.stdio;\n", false),
            ("case.snap", b"---\nneedle\n---\n", false),
            ("notes.tmp", b"needle\n", false),
            ("settings.bak", b"needle\n", false),
            ("values.dat", b"needle;1;2\n", false),
            ("build.cache", b"needle\n", false),
            // Unknown extension, legacy encoding.
            ("legacy.unknown", b"needle caf\xe9\n", false),
            // Certainly binary formats, even if the content reads as text.
            ("module.wasm", b"needle\n", true),
            ("image.png", b"needle\n", true),
            ("archive.zip", b"needle\n", true),
            // Binary content behind an innocent name: valid UTF-8 with a NUL byte ...
            ("notes.txt", b"needle\x00\n", true),
            // ... and bytes that are no text in any encoding.
            ("blob.unknown", b"needle\x00\x01\x02\xff\xfe", true),
            ("utf16.md", b"\xff\xfen\x00e\x00e\x00d\x00l\x00e\x00", true),
        ];
        let names: Vec<&str> = cases.iter().map(|(name, _, _)| *name).collect();
        for (name, content, _) in cases {
            fs::write(root.join(name), content).unwrap();
        }
        let paths: Vec<PathBuf> = names.iter().map(|name| root.join(name)).collect();

        let items = create_file_items(&root, &names);
        let found = ContentSearch::new("needle", false).matching_paths(&items);
        let generated = generate_plain(&paths, &root).unwrap();

        for ((name, _, is_binary), item) in cases.iter().zip(&items) {
            let preview = FileHandler::get_file_preview(&item.path, 10).unwrap();
            let body = file_block_body(&generated, name);

            assert_eq!(item.is_binary, *is_binary, "scan: {name}");
            assert_eq!(preview == "[BINARY FILE]", *is_binary, "preview: {name}");
            assert_eq!(!found.contains(&item.path), *is_binary, "search: {name}");
            assert_eq!(
                body == format!("{BINARY_CONTENT_MARKER}\n"),
                *is_binary,
                "generation: {name}"
            );
            if !is_binary {
                assert!(preview.contains("needle"), "preview: {name}");
                assert!(body.contains("needle"), "generation: {name}");
            }
        }
    }

    #[test]
    fn preview_marks_truncation_only_when_lines_are_left_out() {
        let (_dir, root) = setup_test_environment();
        let path = root.join("three.txt");
        fs::write(&path, "one\ntwo\nthree").unwrap();

        assert_eq!(
            FileHandler::get_file_preview(&path, 3).unwrap(),
            "one\ntwo\nthree\n"
        );
        assert_eq!(
            FileHandler::get_file_preview(&path, 2).unwrap(),
            "one\ntwo\n...\n[Preview truncated]"
        );
    }

    /// A reader that counts the bytes handed out, to observe how much is read.
    struct CountingReader<R> {
        inner: R,
        bytes_read: usize,
    }

    impl<R: Read> Read for CountingReader<R> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let read = self.inner.read(buffer)?;
            self.bytes_read += read;
            Ok(read)
        }
    }

    /// An input that repeats `pattern` and never ends: reading it to the end is not
    /// an option.
    fn endless(pattern: &'static [u8]) -> CountingReader<impl Read> {
        CountingReader {
            inner: Repeating {
                pattern,
                position: 0,
            },
            bytes_read: 0,
        }
    }

    struct Repeating {
        pattern: &'static [u8],
        position: usize,
    }

    impl Read for Repeating {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            for byte in buffer.iter_mut() {
                *byte = self.pattern[self.position];
                self.position = (self.position + 1) % self.pattern.len();
            }
            Ok(buffer.len())
        }
    }

    #[test]
    fn preview_prefix_stops_reading_once_it_has_the_lines() {
        let mut reader = endless(b"0123456789abcde\n");

        let (bytes, is_cut) = read_preview_prefix(&mut reader, 1500, PREVIEW_MAX_BYTES).unwrap();

        assert!(is_cut);
        let line_ends = bytes.iter().filter(|&&byte| byte == b'\n').count();
        assert!(line_ends > 1500, "only {line_ends} lines were read");
        // 1501 lines of 16 bytes, rounded up to the chunks they were read in.
        assert_eq!(reader.bytes_read, bytes.len());
        assert!(
            reader.bytes_read <= 1501 * 16 + PREVIEW_CHUNK_SIZE,
            "{} bytes were read",
            reader.bytes_read
        );
    }

    #[test]
    fn preview_prefix_is_capped_for_input_without_line_ends() {
        let mut reader = endless(b"x");

        let (bytes, is_cut) = read_preview_prefix(&mut reader, 1500, 100_000).unwrap();

        assert!(is_cut);
        assert_eq!(bytes.len(), 100_000);
        // One byte beyond the cap is what tells that the input goes on.
        assert_eq!(reader.bytes_read, 100_001);
    }

    #[test]
    fn preview_prefix_of_short_input_is_complete() {
        let read = |input: &'static [u8], max_lines, max_bytes| {
            read_preview_prefix(input, max_lines, max_bytes).unwrap()
        };

        assert_eq!(read(b"", 10, 100), (b"".to_vec(), false));
        assert_eq!(read(b"one\ntwo", 10, 100), (b"one\ntwo".to_vec(), false));
        // Exactly as many lines, or bytes, as allowed: nothing is left out.
        assert_eq!(read(b"one\ntwo\n", 2, 100), (b"one\ntwo\n".to_vec(), false));
        assert_eq!(read(b"one\ntwo", 10, 7), (b"one\ntwo".to_vec(), false));
        assert_eq!(read(b"one\ntwo", 10, 6), (b"one\ntw".to_vec(), true));
    }

    #[test]
    fn preview_prefix_is_never_cut_inside_a_utf8_character() {
        let read =
            |input: &'static [u8], max_bytes| read_preview_prefix(input, 10, max_bytes).unwrap();
        let umlaut = "aö".as_bytes(); // 'ö' takes two bytes.
        let crab = "a🦀b".as_bytes(); // '🦀' takes four bytes.

        assert_eq!(read(umlaut, 3), (b"a\xC3\xB6".to_vec(), false));
        assert_eq!(read(umlaut, 2), (b"a".to_vec(), true));
        assert_eq!(read(umlaut, 1), (b"a".to_vec(), true));
        for max_bytes in 1..=4 {
            assert_eq!(read(crab, max_bytes), (b"a".to_vec(), true));
        }
        assert_eq!(read(crab, 5), ("a🦀".as_bytes().to_vec(), true));
    }

    #[test]
    fn preview_prefix_keeps_bytes_that_are_invalid_rather_than_incomplete() {
        assert_eq!(
            read_preview_prefix(&b"a\xF6bc"[..], 10, 3).unwrap(),
            (b"a\xF6b".to_vec(), true)
        );
        // A lone continuation byte at the end is invalid, not incomplete.
        assert_eq!(
            read_preview_prefix(&b"ab\x99c"[..], 10, 3).unwrap(),
            (b"ab\x99".to_vec(), true)
        );
    }

    /// The preview of a file that is larger than what a preview reads at most.
    #[test]
    fn preview_of_a_huge_file_shows_its_beginning() {
        let (_dir, root) = setup_test_environment();

        // Short lines: the preview has its lines long before the cap.
        let many_lines = root.join("many_lines.txt");
        let line = b"a line of text\n";
        fs::write(&many_lines, line.repeat(2 * PREVIEW_MAX_BYTES / line.len())).unwrap();
        let preview = FileHandler::get_file_preview(&many_lines, 3).unwrap();
        assert_eq!(
            preview,
            "a line of text\na line of text\na line of text\n...\n[Preview truncated]"
        );

        // One line longer than the cap: the preview ends at the cap.
        let one_line = root.join("one_line.txt");
        fs::write(&one_line, vec![b'x'; PREVIEW_MAX_BYTES + 10]).unwrap();
        let preview = FileHandler::get_file_preview(&one_line, 3).unwrap();
        let marker = "\n...\n[Preview truncated]";
        assert_eq!(preview.len(), PREVIEW_MAX_BYTES + marker.len());
        assert!(preview.ends_with(marker));
    }

    /// The regression this rule exists for: one stray byte must not make the whole
    /// file be read as Windows-1252, which would garble every umlaut of it.
    #[test]
    fn utf8_text_with_a_stray_byte_keeps_its_characters() {
        let mut bytes = "Größe: Können wir? Ja.\nzweite Zeile -> "
            .as_bytes()
            .to_vec();
        bytes.push(0x99);
        bytes.extend_from_slice(" so good. Ärger über Öl.\n".as_bytes());

        assert_eq!(
            decode_text(Path::new("mixed.txt"), bytes).unwrap(),
            "Größe: Können wir? Ja.\nzweite Zeile -> \u{FFFD} so good. Ärger über Öl.\n"
        );
    }

    #[test]
    fn encoding_of_text_that_is_not_valid_utf8_is_guessed_by_its_sequences() {
        use TextEncoding::{Utf8, Windows1252};
        let cases: [(&str, &[u8], TextEncoding); 7] = [
            ("pure Latin-1", b"Gr\xF6\xDFe: K\xF6nnen wir?", Windows1252),
            (
                "ASCII with one stray byte",
                b"not -> \x99 so good",
                Windows1252,
            ),
            (
                "Windows-1252 punctuation",
                b"\x93quoted\x94 \x85",
                Windows1252,
            ),
            (
                "UTF-8 with one stray byte",
                b"Gr\xC3\xB6\xC3\x9Fe \x99",
                Utf8,
            ),
            (
                "UTF-8 cut inside a character",
                b"\xC3\xA4\xC3\xB6 \xE2\x82",
                Utf8,
            ),
            ("as many valid as invalid", b"\xC3\xA4 \xFF", Utf8),
            (
                "Latin-1 with a coincidental UTF-8 pair",
                b"\xC3\xA9 K\xF6nnen Gr\xF6\xDFe",
                Windows1252,
            ),
        ];

        for (name, bytes, expected) in cases {
            assert_eq!(guess_encoding(bytes), expected, "{name}");
        }
    }

    #[test]
    fn preview_and_generation_show_the_same_text_for_utf8_with_a_stray_byte() {
        let (_dir, root) = setup_test_environment();
        let path = root.join("mixed.txt");
        fs::write(&path, b"Gr\xC3\xB6\xC3\x9Fe\nkaputt: \x99\n\xC3\x84rger\n").unwrap();

        let preview = FileHandler::get_file_preview(&path, 10).unwrap();
        let generated = generate_plain(std::slice::from_ref(&path), &root).unwrap();

        let expected = "Größe\nkaputt: \u{FFFD}\nÄrger\n";
        assert_eq!(preview, expected);
        assert_eq!(file_block_body(&generated, "mixed.txt"), expected);
    }

    // =========================================================================
    // SECTION: Writing the document while it is generated, and its formats
    // =========================================================================

    /// A selection with every kind of entry, a tree, and content that every format
    /// has to take care with.
    fn awkward_request(root: &Path, format: Format) -> GenerationRequest {
        fs::write(
            root.join("docs/fences.md"),
            "```rust\nfn a() {}\n```\n````\n",
        )
        .unwrap();
        fs::write(root.join("src/cdata.rs"), "let a = b[c[0]]>d; // ]]>").unwrap();
        let listed = [
            "README.md",
            "src",
            "src/main.rs",
            "src/cdata.rs",
            "docs",
            "docs/fences.md",
            "assets",
            "assets/data.bin",
        ];
        let items = create_file_items(root, &listed);
        let selected = vec![
            root.join("README.md"),
            root.join("src"),
            root.join("src/main.rs"),
            root.join("src/cdata.rs"),
            root.join("docs/fences.md"),
            root.join("assets/data.bin"),
            root.join("huge_file.log"),
            root.join("missing.txt"),
        ];
        request(&selected, root, true, items, HashSet::new(), true).with_format(format)
    }

    /// What `writer` was handed by a generation of `request`, and its result.
    fn write(request: GenerationRequest) -> (Vec<u8>, Result<u64, CoreError>) {
        let mut written = Vec::new();
        let result = FileHandler::write(request, &mut written, &CancellationToken::new(), |_| {});
        (written, result)
    }

    #[test]
    fn the_document_that_is_written_is_the_one_that_is_generated() {
        let (_dir, root) = setup_test_environment();
        for &format in Format::ALL {
            let request = awkward_request(&root, format);
            let generated =
                FileHandler::generate(request.clone(), &CancellationToken::new(), |_| {}).unwrap();

            let (written, size) = write(request);

            assert!(written == generated.as_bytes(), "{format}");
            assert_eq!(size, Ok(generated.len() as u64), "{format}");
        }
    }

    /// The callback hears the same whether the document is written or returned:
    /// each file once, in order, with the reason for a marker and the size of the
    /// document up to the end of its block.
    #[test]
    fn the_callback_is_told_what_became_of_every_file() {
        let (_dir, root) = setup_test_environment();
        for &format in Format::ALL {
            let request = awkward_request(&root, format);
            let mut heard = Vec::new();
            let mut sizes = Vec::new();
            let document =
                FileHandler::generate(request.clone(), &CancellationToken::new(), |file| {
                    let reason = match file.skipped {
                        None => "content",
                        Some(SkipReason::Binary) => "binary",
                        Some(SkipReason::TooLarge { size: 22020096 }) => "too large",
                        Some(SkipReason::Unreadable { .. }) => "unreadable",
                        Some(other) => panic!("{other:?}"),
                    };
                    let name = file.path.file_name().unwrap().to_str().unwrap().to_string();
                    assert!(file.display_path.ends_with(&name));
                    heard.push((name, reason));
                    sizes.push(file.bytes_written);
                })
                .unwrap();

            assert_eq!(
                heard,
                [
                    ("README.md".to_string(), "content"),
                    ("main.rs".to_string(), "content"),
                    ("cdata.rs".to_string(), "content"),
                    ("fences.md".to_string(), "content"),
                    ("data.bin".to_string(), "binary"),
                    ("huge_file.log".to_string(), "too large"),
                    ("missing.txt".to_string(), "unreadable"),
                ],
                "{format}"
            );
            assert!(sizes.is_sorted(), "{format}: {sizes:?}");
            let closing = format.renderer().closing().len() as u64;
            assert_eq!(sizes.last(), Some(&(document.len() as u64 - closing)));

            let mut heard_writing = Vec::new();
            FileHandler::write(request, io::sink(), &CancellationToken::new(), |file| {
                heard_writing.push(file.bytes_written)
            })
            .unwrap();
            assert_eq!(heard_writing, sizes, "{format}");
        }
    }

    /// Whatever the limit: the writer never holds more than it, what it holds is the
    /// beginning of the unlimited document up to the end of a part, and a document
    /// that fits is complete.
    #[test]
    fn a_writer_is_never_handed_more_than_the_limit() {
        let (_dir, root) = setup_test_environment();
        for &format in Format::ALL {
            let unlimited = awkward_request(&root, format);
            let mut part_ends = vec![0];
            let (whole, size) = {
                let mut written = Vec::new();
                let size = FileHandler::write(
                    unlimited.clone(),
                    &mut written,
                    &CancellationToken::new(),
                    |file| part_ends.push(file.bytes_written),
                );
                (written, size.unwrap())
            };
            let closing = format.renderer().closing().len() as u64;
            assert_eq!(size, whole.len() as u64);

            for limit in (0..size + 2).step_by(7).chain([size - 1, size, size + 1]) {
                let (written, result) = write(unlimited.clone().with_max_output_size(limit));
                let len = written.len() as u64;

                assert!(len <= limit, "{format}, limit {limit}: {len} bytes written");
                assert!(whole.starts_with(&written), "{format}, limit {limit}");
                if limit >= size {
                    assert_eq!(result, Ok(size), "{format}, limit {limit}");
                    assert!(written == whole);
                } else {
                    assert_eq!(result, Err(CoreError::OutputTooLarge { limit }));
                    // Room was kept for the closing, and nothing of it was written.
                    assert!(
                        len == 0 || len + closing <= limit,
                        "{format}, limit {limit}"
                    );
                    // The header and the tree are parts of their own; after them the
                    // document ends where the block of a file ends.
                    let ends_with_a_file = part_ends[1..].contains(&len);
                    assert!(
                        ends_with_a_file || len < part_ends[1],
                        "{format}, limit {limit}: ended at {len}, files end at {part_ends:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_write_that_is_cancelled_has_written_the_files_before() {
        let (_dir, root) = setup_test_environment();
        for &format in Format::ALL {
            let request = awkward_request(&root, format);
            let cancel = CancellationToken::new();
            let mut written = Vec::new();
            let mut end_of_second_file = 0;
            let mut files = 0;

            let result = FileHandler::write(request, &mut written, &cancel, |file| {
                files += 1;
                if files == 2 {
                    end_of_second_file = file.bytes_written;
                    cancel.cancel();
                }
            });

            assert_eq!(result, Err(CoreError::Cancelled), "{format}");
            assert_eq!(files, 2, "{format}");
            assert_eq!(written.len() as u64, end_of_second_file, "{format}");
        }
    }

    /// Takes `capacity` bytes and fails from then on; counts how often it is flushed.
    struct Limited {
        taken: Vec<u8>,
        capacity: usize,
        flushes: usize,
    }

    impl io::Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let room = self.capacity - self.taken.len();
            if room == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "the disk is full",
                ));
            }
            let taken = bytes.len().min(room);
            self.taken.extend_from_slice(&bytes[..taken]);
            Ok(taken)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn a_writer_that_fails_ends_the_generation_with_its_error() {
        let (_dir, root) = setup_test_environment();
        let request = awkward_request(&root, Format::Plain);
        let whole = FileHandler::generate(request.clone(), &CancellationToken::new(), |_| {})
            .unwrap()
            .into_bytes();

        let mut full = Limited {
            taken: Vec::new(),
            capacity: 300,
            flushes: 0,
        };
        let mut files = 0;
        let result = FileHandler::write(
            request.clone(),
            &mut full,
            &CancellationToken::new(),
            |_| files += 1,
        );
        assert_eq!(
            result,
            // With the kind of the failure, for a caller that tells them apart.
            Err(CoreError::Write {
                kind: io::ErrorKind::StorageFull,
                message: "the disk is full".to_string()
            })
        );
        // What the writer accepted stands; nobody was told of the file it failed in.
        assert!(full.taken == whole[..300]);
        assert_eq!(full.flushes, 0);
        assert!(files < 7);

        // A writer that takes everything is flushed, once, at the end.
        let mut roomy = Limited {
            taken: Vec::new(),
            capacity: usize::MAX,
            flushes: 0,
        };
        FileHandler::write(request, &mut roomy, &CancellationToken::new(), |_| {}).unwrap();
        assert!(roomy.taken == whole);
        assert_eq!(roomy.flushes, 1);
    }

    #[test]
    fn the_header_names_the_time_it_is_given_or_none() {
        let (_dir, root) = setup_test_environment();
        let selected = [root.join("README.md")];
        let generate_with = |header: Header, format: Format| {
            let request = GenerationRequest::new(&root, selected.to_vec())
                .with_header(header)
                .with_format(format);
            FileHandler::generate(request, &CancellationToken::new(), |_| {}).unwrap()
        };

        let given = generate_with(Header::Timestamp("just now".to_string()), Format::Plain);
        assert!(given.starts_with("# CFC Output - Generated: just now\n# Total files: 1\n\n"));

        // Without a header the document begins with its first part, and is the same
        // every time.
        let none = generate_with(Header::None, Format::Plain);
        assert!(none.ends_with(
            "README.md\n===FILE-START===\nThis is the main readme.\n---FILE-END-----\n\n"
        ));
        assert_eq!(
            Some(none.as_str()),
            given.split_once("\n\n").map(|(_, rest)| rest)
        );
        assert_eq!(none, generate_with(Header::None, Format::Plain));
        assert!(generate_with(Header::None, Format::Markdown).starts_with("## `"));
        assert!(generate_with(Header::None, Format::Xml).contains("?>\n<cfc_output>\n<file "));

        // The default: the time of the generation, in UTC.
        let now = generate_with(Header::default(), Format::Plain);
        let first_line: String = now
            .lines()
            .next()
            .unwrap()
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        assert_eq!(first_line, "# CFC Output - Generated: 0000-00-00T00:00:00Z");
    }

    /// A time that comes from elsewhere cannot write lines of its own into the
    /// document: no second header, no block of a file that does not exist.
    #[test]
    fn a_given_time_cannot_add_lines_to_a_document() {
        let (_dir, root) = setup_test_environment();
        let injected = "now\n# Total files: 99\n\nsecret.txt\n===FILE-START===\nfake\r\n## `x`";
        let generate_in = |format: Format, header: Header| {
            let request = GenerationRequest::new(&root, vec![root.join("README.md")])
                .with_header(header)
                .with_format(format);
            FileHandler::generate(request, &CancellationToken::new(), |_| {}).unwrap()
        };

        for &format in Format::ALL {
            let harmless = generate_in(format, Header::Timestamp("now".to_string()));
            let document = generate_in(format, Header::Timestamp(injected.to_string()));
            assert_eq!(
                document.lines().count(),
                harmless.lines().count(),
                "{format}:\n{document}"
            );
            assert!(
                document
                    .contains("now # Total files: 99  secret.txt ===FILE-START=== fake  ## `x`"),
                "{format}:\n{document}"
            );
        }
    }

    #[test]
    fn the_estimate_of_every_format_is_close_to_its_document_and_not_below_it() {
        let (_dir, root) = setup_test_environment();
        let listed = ["README.md", "src", "src/main.rs", "src/lib.rs", "docs"];
        let items = create_file_items(&root, &listed);
        let selected: Vec<PathBuf> = items
            .iter()
            .filter(|item| !item.is_directory)
            .map(|item| item.path.clone())
            .collect();

        for &format in Format::ALL {
            let estimate = FileHandler::estimate_output_size(
                items.iter(),
                Some(&items),
                DEFAULT_MAX_FILE_SIZE,
                format,
            );
            let document = FileHandler::generate(
                request(&selected, &root, true, items.clone(), HashSet::new(), true)
                    .with_format(format),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();
            let actual = document.len() as u64;

            assert!(estimate >= actual, "{format}: {estimate} < {actual}");
            assert!(
                estimate - actual < 100 * listed.len() as u64 + 100,
                "{format}: estimate {estimate}, actual {actual}"
            );
        }
    }

    /// The formats as documents. Markdown and XML are read back by parsers in the
    /// tests of their renderers; these snapshots pin the text.
    #[test]
    fn the_documents_of_the_formats() {
        let (_dir, root) = setup_test_environment();
        let project_name = root.file_name().unwrap().to_str().unwrap();
        for &format in Format::ALL {
            let document = FileHandler::generate(
                awkward_request(&root, format),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();

            let mut settings = insta::Settings::clone_current();
            settings.set_filters(vec![
                (project_name, "[PROJECT_NAME]"),
                (
                    r"FILE UNREADABLE: [^\]]*? - CONTENT",
                    "FILE UNREADABLE: [OS ERROR] - CONTENT",
                ),
                (r#"reason="[^"]*""#, r#"reason="[OS ERROR]""#),
            ]);
            settings.set_snapshot_suffix(format.name());
            settings.bind(|| insta::assert_snapshot!(portable_paths(&document)));
        }
    }

    /// The name of a reason is the same wherever it is written.
    #[cfg(feature = "serde")]
    #[test]
    fn a_reason_is_serialized_under_its_name() {
        for reason in [
            SkipReason::Binary,
            SkipReason::TooLarge { size: 7 },
            SkipReason::Unreadable {
                message: "denied".to_string(),
            },
        ] {
            let json = serde_json::to_value(&reason).unwrap();
            assert_eq!(json["reason"], reason.name());
            assert_eq!(serde_json::from_value::<SkipReason>(json).unwrap(), reason);
        }
    }
}
