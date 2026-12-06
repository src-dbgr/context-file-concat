# cfc

The command line tool of the [Context File Concatenator](https://github.com/src-dbgr/context-file-concat): concatenates the files of a project into one document for a language model, tells beforehand what such a run would do, and counts tokens.

```sh
cfc path/to/project > project.txt                    # the document on standard output
cfc path/to/project -o project.md -f markdown        # Markdown (or xml), into a file
cfc . --ext rs --ext toml --ignore 'tests/' --tokens -o context.txt
cfc plan . --ext rs                                  # which files, how large; nothing is generated
cfc tokens context.txt                               # the tokens (cl100k_base) of a file
git diff | cfc tokens                                # ... or of standard input
cfc . --json --tokens -o context.txt                 # the result as one JSON object, for tools
```

The project is scanned the way git sees it (`.gitignore` is respected), binary files are left out, the files are embedded in the order of their paths below a directory tree. `cfc --help` and `cfc concat --help` list the options.

- **Streams.** The document (or the JSON) goes to standard output, a one-line summary to standard error (`-q` leaves it out).
- **Files.** `-o FILE` replaces `FILE` only by a complete document: after a failure or Ctrl-C there is no partial file, and a document of an earlier run is untouched.
- **Memory.** The document is streamed, also with `--tokens`; it is never held in memory as a whole.
- **Exit codes.** 0 success, 1 failure at run time, 2 invalid arguments, 3 the document would exceed `--max-output`, 130 interrupted.
- **JSON.** `--json` writes exactly one object with a versioned schema (`schema_version`), a failure as `{"schema_version":1,"error":{"kind":...,"message":...,"path":...}}`.

The full description, with the JSON schema and what is promised to stay stable: [docs/cli.md](https://github.com/src-dbgr/context-file-concat/blob/main/docs/cli.md).

## Install

Download `cfc-<version>-<target>` for your platform from the [releases](https://github.com/src-dbgr/context-file-concat/releases/latest), unpack it and put `cfc` (`cfc.exe`) on your `PATH`. On macOS a downloaded binary is quarantined: `xattr -d com.apple.quarantine cfc`.

From source, with the [Rust toolchain](https://www.rust-lang.org/tools/install) (no Node.js needed):

```sh
cargo build --release --locked -p cfc-cli      # target/release/cfc
```

## How it is built

`cfc` holds no logic of its own: it reads the arguments (`src/cli.rs`), hands them to the facade of the core (`cfc_core::Concat`, [`crates/cfc-core`](../cfc-core/README.md)) and writes what comes back (`src/commands.rs`, `src/json.rs`, `src/output.rs`). The desktop application is another caller of the same core, so a document of the tool is the document of the application for the same selection.

MIT licensed.
