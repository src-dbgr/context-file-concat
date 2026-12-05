# cfc-core

The core of the [Context File Concatenator](../../README.md), without its user interface: scan a project the way git sees it, tell text from binary, filter and search the listing, concatenate selected files into one document for a language model, and count the tokens of that document (`cl100k_base`).

The crate reads the file system and never writes to it. It keeps no state and knows neither the desktop application nor any UI toolkit; the application (the root package of this workspace) is one caller of it. It is not published (`publish = false`) and its API is not stable yet.

## What is in it

| Step           | API                                                                       |
| -------------- | ------------------------------------------------------------------------- |
| Scan           | `DirectoryScanner`, `ScanRequest`, `ScanProgress`, `ScanListing`, `FileItem` |
| Ignore         | `IgnoreRules` (gitignore syntax, negations win)                           |
| Filter         | `FileNameMatcher`, `SearchEngine`, `ContentSearch`, `is_blank`            |
| Generate       | `FileHandler`, `GenerationRequest`, `GenerationObserver`, `TreeGenerator` |
| Count          | `token_counter::{prepare, count_tokens}`                                  |
| Text or binary | `file_detection::is_binary`, the one rule all of the above apply          |

Errors are `CoreError`. Every operation is a plain function that blocks until it is done: the crate needs no async runtime. The long ones (scan, generation, content search, token count) use threads of their own, have ended all of their work when they return, and are cancelled through an `AtomicBool` the caller raises.

## Features

| Feature | Default | What it adds                                                                                             |
| ------- | ------- | -------------------------------------------------------------------------------------------------------- |
| `tokio` | off     | `DirectoryScanner::scan_async`, `DirectoryScanner::scan_in_batches_async`, `FileHandler::generate_async` |

The async variants run the blocking functions on Tokio's blocking pool and hold no logic of their own. On top of them a panic of the work is an error (`CoreError::WorkerFailed`) instead of a panic of the caller, and a future that is dropped (its task was aborted, a `select!` went another way) cancels its work: what has not begun is not started, what runs ends at its next cancellation point. Without the feature the crate does not depend on Tokio (`cargo tree -p cfc-core -e normal`).

```toml
cfc-core = { path = "crates/cfc-core" }                       # blocking only
cfc-core = { path = "crates/cfc-core", features = ["tokio"] } # with the async variants
```

## Use

The crate documentation has a complete example (scan, select, generate, count), which is compiled and run with the tests:

```sh
cargo doc -p cfc-core --no-deps --open
```

The same as a command line tool:

```sh
cargo run --release -p cfc-core --example concat -- path/to/project output.txt --tokens
```

## Tests

```sh
cargo test -p cfc-core                    # the core, without an async runtime
cargo test -p cfc-core --features tokio   # and the async variants
```

In the workspace the application switches the feature on, so `cargo test` in the root and `cargo test --workspace` run both.

The vocabulary of the token count is a file of this crate (`src/token_counter/cl100k_base.vocab`, from OpenAI's `tiktoken`, MIT, see `cl100k_base.vocab.LICENSE` beside it). The tests compare it with the reference token by token. To write it anew from the reference, from the workspace root:

```sh
CL100K_VOCAB_OUT="$PWD/crates/cfc-core/src/token_counter/cl100k_base.vocab" \
    cargo test -p cfc-core --lib regenerate_the_vocabulary -- --ignored
```
