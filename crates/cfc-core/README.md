# cfc-core

The core of the [Context File Concatenator](../../README.md), without its user interface: scan a project the way git sees it, tell text from binary, filter and search the listing, concatenate selected files into one document for a language model, and count the tokens of that document (`cl100k_base`).

The crate reads the file system and never writes to it. It keeps no state and knows neither the desktop application nor any UI toolkit; the application (the root package of this workspace) is one caller of it. It is not published (`publish = false`) and its API is not stable yet.

## What is in it

| Step           | API                                                                       |
| -------------- | ------------------------------------------------------------------------- |
| Scan           | `DirectoryScanner`, `ScanRequest`, `ScanProgress`, `FileItem`             |
| Ignore         | `IgnoreRules` (gitignore syntax, negations win)                           |
| Filter         | `FileNameMatcher`, `SearchEngine`, `ContentSearch`, `is_blank`            |
| Generate       | `FileHandler`, `GenerationRequest`, `GenerationObserver`, `TreeGenerator` |
| Count          | `token_counter::{prepare, count_tokens}`                                  |
| Text or binary | `file_detection::is_binary`, the one rule all of the above apply          |

Errors are `CoreError`. The scan and the generation are `async` and need a Tokio runtime (their file IO runs on its blocking pool); everything else is synchronous. Long operations are cancelled through an `AtomicBool` the caller raises.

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
cargo test -p cfc-core
```

The vocabulary of the token count is a file of this crate (`src/token_counter/cl100k_base.vocab`, from OpenAI's `tiktoken`, MIT, see `cl100k_base.vocab.LICENSE` beside it). The tests compare it with the reference token by token. To write it anew from the reference, from the workspace root:

```sh
CL100K_VOCAB_OUT="$PWD/crates/cfc-core/src/token_counter/cl100k_base.vocab" \
    cargo test -p cfc-core --lib regenerate_the_vocabulary -- --ignored
```
