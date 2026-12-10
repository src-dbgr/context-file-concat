# cfc-core

The core of the [Context File Concatenator](../../README.md), without its user interface: scan a project the way git sees it, tell text from binary, filter and search the listing, concatenate selected files into one document for a language model (plain text, Markdown or XML), and count the tokens of that document (`cl100k_base`).

The crate reads the file system and never writes to it. It keeps no state and knows neither the desktop application nor any UI toolkit; the application (the root package of this workspace) is one caller of it. It is not published (`publish = false`) and its API may still change.

## Quickstart

```toml
[dependencies]
cfc-core = { path = "crates/cfc-core" }
```

```rust
use cfc_core::{Concat, Format, Header};

fn main() -> Result<(), cfc_core::CoreError> {
    let output = Concat::new("path/to/project")
        .ignore(["target/", "*.log"]) // on top of the .gitignore files
        .extension("rs")              // only Rust files
        .format(Format::Markdown)     // Plain (default), Markdown or Xml
        .header(Header::None)         // nothing in the document depends on the clock
        .run()?;

    println!("{}", output.document);
    eprintln!(
        "{} files, {} skipped, {} bytes",
        output.report.embedded().count(),
        output.report.skipped().count(),
        output.report.bytes,
    );
    Ok(())
}
```

`Concat` scans the directory, selects the files that pass the filters (binary files are not embedded) and generates the document: a header, the directory tree of the project, and the files in the order of their paths.

| To                                   | Use                                                                          |
| ------------------------------------ | ---------------------------------------------------------------------------- |
| decide what the scan sees            | `ignore` (patterns on top of the ignore files), `ignore_files(false)` (do not respect `.gitignore`/`.ignore`). The ignore files are those git reads, also above a root that lies below the root of its repository; what a version control system keeps for itself (`.git`) is never listed |
| narrow the selection down            | `include` (patterns, gitignore syntax), `only_files` (an explicit list of files and directories; such a run scans what is named, not the project), `extension`/`extensions`, `name_contains`, `content_contains`, `case_sensitive` |
| keep what the run writes out of it   | `exclude_files` (the file the document goes to, if it lies in the project)   |
| shape the document                   | `format`, `header`, `tree`, `tree_scope` (the tree of the project, or of the selection), `tree_ignore`, `prune_empty_directories`, `relative_paths`, `binary_markers` |
| limit it                             | `max_file_size`, `max_output_size` (bytes), `token_budget` (tokens: the document holds the files that fit, in a documented order; the others are reported with `SkipReason::OverBudget`, and `Report::tokens` is the count) |
| cancel a run, follow its progress    | `cancel_with(CancellationToken)`, `on_progress(\|progress\| ...)`             |
| get the document as a `String`       | `run()` → `Concatenation { document, report }`                               |
| stream it into a file, a socket, ... | `write_to(impl io::Write)` → `Report`; the document is never in memory as a whole |
| know beforehand what a run would do  | `plan()` → `ConcatPlan`: `files()`, `left_out()`, `expected_files()`, `estimated_size()`, then `run()` or `write_to()` |
| count tokens                         | `token_counter::count_tokens(&output.document, &token)`; while streaming: `write_to(TokenCountingWriter::new(file, &token))` |

### Formats

| `Format`   | Layout                                                                                          | Escaping                                                                 |
| ---------- | ----------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| `Plain`    | The layout of the desktop application: `# DIRECTORY TREE`, `===FILE-START===`, `---FILE-END-----` | none of the content; a control character in the path of a file is shown escaped, as in the tree |
| `Markdown` | `## path` (a code span) and a fenced code block per file                                        | the fence is longer than every run of backticks in the content           |
| `Xml`      | `<cfc_output>` with `<directory_tree>` and `<file path="…">`, content in CDATA; a file without content is `<file path="…" skipped="binary\|too_large\|unreadable"/>` | `]]>` is split over two sections, attribute values are escaped, characters XML cannot hold become U+FFFD |

A file whose content is not embedded (binary, too large, unreadable) gets a marker line in `Plain` and `Markdown` and attributes in `Xml`. The details, with the schema of the XML, are in the documentation of `Format`. There is no JSON format: for structured output, serialize the `Report` of a run (feature `serde`).

### Reproducible documents

The only thing in a document that does not follow from the project is the time in its header. `Header::Now` (the default) names the time of the generation in UTC, `Header::Timestamp(text)` names what it is given, `Header::None` leaves the header out. `Header::local_now()` (feature `local-time`) is the local time as the desktop application shows it.

### Limits, cancellation and streaming

A document never grows beyond `max_output_size`: the run ends with `CoreError::OutputTooLarge` before the part that would exceed it. `run()` then returns nothing. `write_to()` has written the beginning of the document by then, up to the end of the last part that fitted (header, tree, complete file blocks; never more than the limit, without what closes the document), and the same holds for a run that is cancelled. A caller that must not leave a partial document behind writes to a temporary file, or asks `plan()` for `estimated_size()` first.

A streamed document does not have to be read again to count its tokens: `token_counter::TokenCountingWriter` wraps the writer the document goes to and counts what passes through it, on threads of its own. It cuts the text where `count_tokens` cuts a whole text (the same rule, not a copy of it), so the count is exactly the same however the text is divided among the writes; it holds a bounded number of pieces of about a megabyte, never the document.

```rust
use cfc_core::token_counter::TokenCountingWriter;
use cfc_core::{CancellationToken, Concat};
use std::io::{BufWriter, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cancel = CancellationToken::new();
    let file = BufWriter::new(std::fs::File::create("document.txt")?);
    let mut output = TokenCountingWriter::new(file, &cancel);
    let report = Concat::new("path/to/project")
        .cancel_with(cancel.clone())
        .write_to(&mut output)?;
    output.flush()?;
    let tokens = output.finish()?; // `None` if `cancel` was cancelled
    println!("{} bytes, {tokens:?} tokens", report.bytes);
    Ok(())
}
```

## The building blocks

The facade composes these and holds no logic of its own; they are public for whatever it does not offer (a selection of your own, a listing that is kept and filtered several times, a scan that delivers its results while it runs).

| Step           | API                                                                                        |
| -------------- | ------------------------------------------------------------------------------------------ |
| Scan           | `DirectoryScanner`, `ScanRequest`, `ScanProgress`, `ScanListing`, `ScanSummary`, `FileItem` |
| Ignore         | `IgnoreRules` (gitignore syntax, negations win)                                            |
| Filter         | `FileNameMatcher`, `SearchEngine`, `ContentSearch`, `is_blank`, `select_files`             |
| Generate       | `FileHandler::{generate, write, estimate_output_size}`, `GenerationRequest`, `Format`, `Header`, `AppendedFile`, `SkipReason`, `TreeGenerator` |
| Count          | `token_counter::{prepare, count_tokens, TokenCountingWriter}`                              |
| Text or binary | `file_detection::is_binary`, the one rule all of the above apply                           |
| Paths          | `Boundary`, `Place`: whether a path lies inside a set of directories, decided step by step and without looking outside of them |

Errors are `CoreError`. Its messages say what went wrong and leave to the caller what the caller knows better (what a path outside the project was meant to be, what to do about a document that is too large). The facade is strict with what it is handed: a pattern that is not a valid glob, a named file outside the project or behind a linked directory, and a directory named as a file are errors before the scan begins or a file is read. Every operation is a plain function that blocks until it is done: the crate needs no async runtime. The long ones (scan, generation, content search, token count) use threads of their own, have ended all of their work when they return, and are cancelled through a `CancellationToken` (clone it, hand one to the operation, call `cancel()` on the other).

By default a project is whatever its directory leads to: a link to a file is a file of the project wherever it leads (links to directories are never followed), a FIFO is opened like a file, and the ignore files are those git reads. A caller that reads a project on behalf of somebody who must not read anything else, and must not be held up by what the project holds (a server that answers the requests of a program), asks for a run that keeps to its project: `Concat::keep_to_project(true)`. Such a run opens nothing but regular files inside the project directory. A link out of the project is not listed and nothing behind it is opened, not even to tell text from binary; the report names it (`SkipReason::LinkOutOfProject`), and naming it as a file fails the run (`CoreError::OutsideProject`). What is neither a file nor a directory is not opened either (`SkipReason::SpecialFile`). Nor is what a version control system keeps for itself (`.git`), which no scan lists and another run reads if it is named: this one reports it (`SkipReason::VcsMetadata`), named or reached through a link, and goes on. Of the ignore files of the project the `.gitignore` and `.ignore` files inside it are read, none through a link out of it, and the `.git/info/exclude` of a repository that begins in it where that is a regular file with no link on the way (not the one of a linked worktree or a submodule, which is kept elsewhere). The global gitignore of the user is read as in every run, so that what the user hides everywhere stays out of the document of a project they do not trust: its place is taken from the configuration of the user alone, never from that of a repository, and git is not run to find it. Those of the directories above the project (which git applies to a project below the root of its repository, and a run reads by default) are read only where the caller says the run may read them (`Concat::parent_ignore_files_within`), and nothing outside of that is looked at. Where a link leads is decided by a `Boundary` around the project, which is public for a caller with directories of its own to keep to: a path is followed step by step, and the first step out ends it, so that nothing outside is looked at and the answer is the same whether there is something out there or not. All of it says what is so when the run looks: it is no protection against a project that is changed while it is read.

The types a caller receives or matches on are `#[non_exhaustive]` and made through constructors (`GenerationRequest::new(root, files).with_tree(...)`), so that fields, variants and formats can be added.

## Features

None is on by default.

| Feature      | What it adds                                                                                             |
| ------------ | -------------------------------------------------------------------------------------------------------- |
| `tokio`      | The async variants: `Concat::run_async`, `write_to_async` and `plan_async` (and `run_async`, `write_to_async` of a `ConcatPlan`), `DirectoryScanner::scan_async` and `scan_in_batches_async`, `FileHandler::generate_async`, `token_counter::count_tokens_async` |
| `serde`      | `Serialize`/`Deserialize` for `Report`, `ReportedFile`, `SkipReason`, `Format`, `FileItem`, `ScanProgress` |
| `local-time` | `Header::local_now()`: the header with the local time (through `chrono`)                                 |
| `git`        | `Concat::changed(ChangedFiles)`: a run over the files that have changed in the working tree or since a revision, with what became of each (`ReportedFile::change`) and, on request, their diff in the document. Git is asked as a process (`git` has to be on the `PATH`); no library is linked |

The async variants run the blocking functions on Tokio's blocking pool and hold no logic of their own. On top of them a panic of the work is an error (`CoreError::WorkerFailed`) instead of a panic of the caller, and a future that is dropped (its task was aborted, a `select!` went another way) cancels its work: what has not begun is not started, what runs ends at its next cancellation point. Without features the crate depends on neither Tokio nor chrono, and on serde not by itself (the tokenizer `bpe` brings it along): `cargo tree -p cfc-core -e normal --depth 1`. And it starts no process: the one file that does (`src/git.rs`) is the feature `git`.

```toml
cfc-core = { path = "crates/cfc-core" }                                # blocking only
cfc-core = { path = "crates/cfc-core", features = ["tokio", "serde"] } # async variants, serializable report
```

## Documentation and example

The crate documentation has complete examples for the facade and for the building blocks, which are compiled and run with the tests:

```sh
cargo doc -p cfc-core --no-deps --all-features --open
```

`examples/concat.rs` is the facade in a few lines (plan, stream, count):

```sh
cargo run --release -p cfc-core --example concat -- path/to/project > project.md
```

The command line tool with all of the options is [`cfc`](../cfc-cli/README.md) (`crates/cfc-cli`), a caller of this crate:

```sh
cargo run --release -p cfc-cli -- path/to/project -o project.md --format markdown --tokens
```

## Tests

```sh
cargo test -p cfc-core                  # the core, without any feature
cargo test -p cfc-core --all-features   # and the async variants, the serialized report, the local time
```

In the workspace the application switches the features on, so `cargo test` in the root and `cargo test --workspace` run all of them.

The Markdown and XML output is read back in the tests by parsers (`pulldown-cmark`, `roxmltree`; development dependencies only).

The vocabulary of the token count is a file of this crate (`src/token_counter/cl100k_base.vocab`, from OpenAI's `tiktoken`, MIT, see `cl100k_base.vocab.LICENSE` beside it). The tests compare it with the reference token by token. To write it anew from the reference, from the workspace root:

```sh
CL100K_VOCAB_OUT="$PWD/crates/cfc-core/src/token_counter/cl100k_base.vocab" \
    cargo test -p cfc-core --lib regenerate_the_vocabulary -- --ignored
```
