# Architecture

> **TL;DR:** This is a hybrid desktop application using a Rust host to power a web-based UI built with Svelte and TypeScript. The system is layered, featuring a core logic layer that is a crate of its own (`cfc-core`) and a dedicated application layer in Rust. Communication between the host and the UI is managed through a strictly-typed, asynchronous IPC bridge. The architecture prioritizes performance, testability, and clear separation of concerns.

## Architectural Principles

This system is designed around several key principles:

- **Separation of Concerns:** The Rust backend is split into two distinct layers, and the split is a crate boundary (see [Crates](#crates)):
  1.  **Core Services (`crates/cfc-core`):** A stateless layer holding the domain rules and the work on the file system: scanning, ignore rules, search, reading and decoding files, content generation. It reads the file system (it never writes to it) and has no knowledge of the application's state or the UI: it cannot name either, because it does not depend on them.
  2.  **Application Layer (`src/app`, in the root package):** Orchestrates core services, manages the central `AppState`, handles asynchronous tasks, and communicates with the UI.
- **Unidirectional Data Flow:** User interactions in the UI trigger commands to the Rust host. The host mutates its state and then pushes a new, complete `UiState` snapshot back to the UI. The snapshot is self-contained and bounded: of the file tree it carries the rows the UI has on screen (a window of the list of all rows), and the host owns the expansion state and the list (see [IPC Contracts](./ipc.md)). The UI is a reactive reflection of the backend state, preventing inconsistencies.
- **Performance by Design:** Heavy lifting (I/O, search) is offloaded to background threads in Rust to keep the UI responsive. The file tree is windowed on both sides: the host sends only the rows around the viewport, the UI renders only the rows inside it, so neither the payload nor the DOM grows with the project. Performance budgets are enforced by CI.
- **Type Safety Across Boundaries:** The IPC bridge is defined by a strict contract using Rust structs (Serde) on the backend and Zod schemas on the frontend, eliminating an entire class of runtime errors.

## System Overview

The diagram below illustrates the main components and the two primary data flow paths: the **Command Flow** (from UI to Host) and the **State Update Flow** (from Host to UI).

```mermaid
graph TD
    %%{init: {'flowchart': {'curve': 'catmullRom'}} }%%

    subgraph FE["Frontend (Svelte + TypeScript)"]
        direction TB
        C5["Components (e.g., FileTree.svelte)"] -- "User Interaction" --> C3["Services (backend.ts)"]
        C3 -. "[1] post('command', payload)" .-> IPC
        C4["Stores (app.ts)"] -- "Reactive State Mirror" --> C5

        subgraph F_IPC ["IPC Contract"]
           C1["Schema (schema.ts)"]
        end
        C3 -- "Validates w/" --> C1
    end

    IPC["IPC Bridge (Wry)"]
    IPC -- "[2] Delivers Message" --> B1

    subgraph HOST["Rust Host"]
        direction TB
        B1["IPC Handler (app/mod.rs)"] -- "Dispatches to" --> B2["Command Handlers (app/commands.rs)"]

        subgraph APP ["Application Layer (app)"]
            B2 -- "[3] Mutates State / Spawns Task" --> B3["State (AppState)"]
            TASKS["Task Runner (app/tasks.rs)"] -- "Runs in background" --> CORE
            B2 -- "Spawns" --> TASKS
            B3 -- "Generates" --> VM["ViewModel (UiState)"]
        end

        subgraph CORE ["Core Services Layer (crate cfc-core)"]
            A1["Scanner"]
            A2["FileHandler"]
            A3["SearchEngine"]
        end

        B2 -- "Uses" --> CORE
        VM -- "[4] UserEvent: StateUpdate" --> EV["Event Proxy (coalescing transport)"]
        EV -- "[5] Pushes to WebView" --> IPC
    end

    IPC -. "[6] window.render(newState)" .-> C4

    %% Style the two primary IPC flows for visual distinction
    %% Command Flow (UI -> Host) is blue
    linkStyle 1 stroke:#007acc,stroke-width:2px,stroke-dasharray:5 5
    linkStyle 4 stroke:#007acc,stroke-width:2px,stroke-dasharray:5 5

    %% State Update Flow (Host -> UI) is green
    linkStyle 13 stroke:#2ecc71,stroke-width:2px,stroke-dasharray:5 5

    classDef fe fill:#f3f9ff,stroke:#b3d1ff,stroke-width:2px;
    classDef host fill:#f0fff4,stroke:#a3e9a4,stroke-width:2px;
    classDef ipc fill:#fffbe6,stroke:#ffeaa7,stroke-width:2px;

    class FE fe;
    class HOST host;
    class IPC ipc;
```

---

## Architectural Layers

### Host (Rust Backend)

The backend is written in Rust and is responsible for all business logic and system interactions.

#### Crates

The repository is one Cargo workspace. Its root package is the application; the layers below it that have to stay independent of it are crates of their own, so the compiler holds the line that used to be a convention.

| Package                                    | Where                      | What                                                                                                                                                                            | Depends on                                   |
| ------------------------------------------ | -------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------- |
| `context-file-concat` (library and binary) | the root: `src/`, `tests/` | The application: `app`, `config`, `utils` (library), `platform`, `web_assets.rs` and `main.rs` (binary). Owns the window, the WebView, the dialogs, the state and the settings. | `cfc-core`, tao, wry, rfd, ...               |
| `cfc-core` (library `cfc_core`)            | `crates/cfc-core`          | The core services: scan, ignore rules, text or binary, search, generation, token count.                                                                                         | No UI toolkit and nothing of the application |
| `cfc-interface` (library `cfc_interface`)  | `crates/cfc-interface`     | What the front ends say in the same words: the options of a run and how they become a run of the facade, the objects of the JSON (with their schemas), a failure and its kinds, the summary sentence. Knows no front end. | `cfc-core`, serde (schemars on request)      |
| `cfc-cli` (binary `cfc`)                   | `crates/cfc-cli`           | The command line tool: arguments (clap) → the facade of the core → the document, a summary or JSON. See [Command line](./cli.md).                                               | `cfc-core`, `cfc-interface`, clap, ctrlc, serde_json |
| `cfc-mcp` (binary `cfc-mcp`)               | `crates/cfc-mcp`           | The MCP server: the arguments of a tool call → the facade of the core (awaited) → the document, a plan or a count as the result of the tool, in the same JSON. See [MCP server](./mcp.md).                                      | `cfc-core` (`tokio`), `cfc-interface` (`schema`), rmcp, tokio, clap |
| `cfc-test-support`                         | `crates/cfc-test-support`  | What the tests of the two share (logging for tests, `running_as_root`). A dev-dependency only.                                                                                  | -                                            |

- **The direction is one way.** The application depends on `cfc-core`; `cfc-core` depends on neither the application nor on tao, wry or rfd (`cargo tree -p cfc-core` shows what it does depend on). It depends on no async runtime either: its operations block, and the futures the application awaits are an optional layer on top (the feature `tokio`, see [Layers](#layers)). What only some callers need is a feature that is off by default (`tokio`, `serde`, `local-time`); the application switches all three on. A type of the application (`AppState`, `AppConfig`, a command) cannot appear in the core, and a limit the application configures reaches the core as a parameter.
- **One path per item.** The modules of `cfc-core` are private apart from `file_detection` and `token_counter`; what callers use is exported from the crate root (`cfc_core::DirectoryScanner`, `cfc_core::FileItem`, ...), so the file layout below is no part of its API. The application library does not export the core again: code that needs it names `cfc_core`.
- **One source for versions.** `[workspace.package]` holds the version, edition, `rust-version` and licence of all packages, `[workspace.dependencies]` the version of every dependency; a package names what it uses and the features it needs. The bundle metadata (`[package.metadata.bundle]`) and the release profile stay with the root package.
- **Commands.** A plain `cargo build`, `cargo test` or `cargo clippy` in the root works on the application, the core, the command line tool and the MCP server (`default-members`); CI passes `--workspace`. `cargo run` starts the application (`default-run` of the root package; the tool is `cargo run -p cfc-cli`, the server `cargo run -p cfc-mcp`). `cargo build --release` builds the application, `cfc` and `cfc-mcp`, `cargo bundle --release` bundles the application as before. What a release ships of `cfc` and `cfc-mcp` is built with `-p cfc-cli` and `-p cfc-mcp`, one after the other: Cargo gives a crate the features of everything that is built with it, so built together (or with the application) `cfc` would be linked against a core with the Tokio variants it does not use.
- **Three callers of the core.** The application, `cfc` and `cfc-mcp` depend on `cfc-core`, and none of the three on another. `cfc` is a thin layer by design: `cli.rs` defines the arguments and turns them into the options of a run (`ProjectArgs::run_options`), `commands.rs` runs it and writes the result, `diagnostics.rs` is standard error (lines for a person, or the events of `--progress`, which are the progress callback of the facade), `files_from.rs` reads the list of `--files-from`, `output.rs` is the output file that appears only when it is complete, `exit.rs` the exit codes, `version.rs` the object of `cfc version`. What looks like a rule of the tool is one of the core: the output file is kept out of its own document by `Concat::exclude_files`, the size of a file in the JSON is the one of the report. It decides nothing about files, selections or layouts: its tests compare its documents with those of the facade for the same options.
- **What the front ends say in the same words is a library of its own.** `cfc` and `cfc-mcp` both answer through `cfc-interface`, which depends on the core and on nothing a front end brings along (no clap, no ctrlc, no rmcp, no Tokio: CI checks it), and whose documentation names no front end: `options.rs` is the options of a run (`RunOptions`) and the one place where they become a run of the facade (each option is the builder method it names), `json.rs` is the objects of the JSON (types of its own with a `schema_version`, made from the types of the core rather than their serialized form, so the core can change without the tools that read the JSON noticing), how a report or a plan of the core becomes one of them, and on request their JSON schemas (the feature `schema`, for the output schemas of the MCP tools), `error.rs` is a failure and maps a `CoreError` to its kind, `summary.rs` is the sentence that sums up a run or a plan, `size.rs` how a size is written by a person.
- **The MCP server is the same thin layer for another caller.** `cfc-mcp` serves the Model Context Protocol on standard input and output (the official Rust SDK, `rmcp`) and offers the facade as three tools that only read: `plan`, `concat`, `count_tokens`. A tool call becomes `RunOptions` (`params.rs`, whose doc comments are the descriptions and whose types are the schema a client lists), the run is the async facade of the core, and the answer is the object `cfc --json` would write (`reply.rs`), as text and as structured content; a failure is the object of a failure with `isError`. What is its own is what only a server needs. **Scoping** (`roots.rs`): the paths of a call are written by a language model, so each has to lie inside a directory the server was started with (`--root`), which the boundary of the core decides (`cfc_core::Boundary`: step by step, nothing outside is looked at); and a run of the server keeps to its project (`Concat::keep_to_project`, a rule of the core). **Cancellation** (`run.rs`, `connection.rs`): `notifications/cancelled` and the end of the input cancel the `CancellationToken` of the runs they concern, and a call whose future is dropped cancels its work through the futures of the core. **Progress** (`progress.rs`): the progress callback of the facade, throttled, as `notifications/progress`. **A limit** (`--max-output`, one rule in `reply.rs`): an answer beyond it, document and list of files counted, is refused, not cut. Its tests start the binary and talk to it as a client does. See [MCP server](./mcp.md).

- **Two levels of API.** The core is a library for other callers as well (the command line tool, the MCP server), so it has an entry for the common case and keeps the parts public: the facade `cfc_core::Concat` goes from a directory to a document in one call, and is nothing but a composition of the building blocks the application uses directly (scanner, name filter, content search, generation). A rule lives in a building block, never in the facade, so the application and the facade cannot drift apart. What callers receive or match on is `#[non_exhaustive]` and made through constructors, so that it can grow.

The crate documentation of `cfc-core` (`cargo doc -p cfc-core --no-deps --all-features --open`) describes its API with examples for the facade and for the building blocks, which use it without the application; `crates/cfc-core/examples/concat.rs` is the facade in a few lines, `crates/cfc-cli` the facade as a command line tool. `crates/cfc-core/README.md` is the quickstart.

#### Layers

- **`crates/cfc-core/src/*` (Core Services Layer, crate `cfc-core`)**

  - **Responsibilities:** Provides stateless services for the core operations. "Stateless" does not mean free of IO: scanning, the content search, the preview and the generation read the file system. Every operation is a blocking function that has ended all of its work, on whatever threads of its own, when it returns; a caller on an async runtime runs it off its executor threads. The rules themselves (which path is ignored, how bytes become text, how the output is laid out) are pure functions and types inside these modules, tested without IO where possible.
  - **Key Modules:**
    - `scanner.rs`: High-performance, cancellable directory traversal using the `ignore` crate. The walk is sequential and opens no file; whether the listed files are binary is found out meanwhile, on a small thread pool of its own that the walk hands the entries to in batches (opening a file is the expensive part of a scan). A scan delivers its result while it runs (`scan_in_batches`): a batch is closed after 256 entries or 100 ms (watched by a thread of its own, so a walk that is stuck in one slow directory listing still delivers what it has) and passed on, in the order of the walk, as soon as its files have been looked at. `scan` is the same with the batches collected. The walk and the progress reports run on the thread of the caller. A cancellation stops the walk and the look at the contents; what has been delivered by then is a correct, partial listing. The scanner knows nothing about where the batches go. A symbolic link is an entry of its own and is never followed into a directory; the content of a link to a file is that of the file it leads to, wherever that is. For a caller that must not read beyond its project (the MCP server), `with_keep_to_project(true)` makes the scan open nothing but regular files inside the project directory (`confinement.rs`): a link that leads out of the project and an entry that is no file (a FIFO, a device) are not listed and not opened, and the result names them (`links_out_of_project`, `special_files`); and the walk of the `ignore` crate, which opens ignore files by path whatever they are, is told to read none: the scan reads the `.gitignore` and `.ignore` files inside the project itself (`ignore_files.rs`), the ones that are regular files of the project, and adds them up the way the walk does (a test holds the two against each other). Where a path leads is one rule, `Boundary` (`boundary.rs`, public): a path is followed step by step, links included, and the first step out of the directories of the boundary ends it, so nothing outside is looked at and a path outside is one whether there is something at its end or not. A name is added to a directory as one entry and never read as a path (on Windows `D:` or a name with a separator in it would lead elsewhere), an entry on the way to a directory is known by its other names as well (another case, the short name of Windows), and what is inside is answered as the disk spells it. The MCP server decides by the same type which paths lie inside the directories it serves.
    - `ignore_files.rs`: `IgnoreFiles`, the ignore files a scan reads itself beside its walk. (1) Those of the directories *above* the project, up to the root of its Git repository and not beyond, so that a project below the root of a repository is listed as git sees it; the walk is not asked to read them (`parents` of the `ignore` crate), because it would not stop at the repository. The walk reads the files inside the project and passes on what they do not hide; an entry a file above hides is then judged by the whole chain, read here (the files of that directory a second time), so that a file inside the project can take it back. (2) The exclude files (`info/exclude`) of the repositories that begin at the project or inside it, found where `vcs.rs` says a repository keeps them: those of a linked worktree and of a submodule, which the walk does not find (it looks into a `.git` directory, and goes on doing so), and all of them where the global gitignore is read here. (3) The global gitignore, but only where a file that is read here and decides before it has a pattern that takes back (`!`): the walk would drop what the global file hides before that pattern is asked. Everywhere else the walk reads it. (4) All of them for a scan that keeps to its project, which reads only regular files inside the project, and above it only inside the directories its caller names (`with_parent_ignore_files_within`; the MCP server names its roots): nothing outside of those is looked at, not even to find the repository.
    - `vcs.rs`: The one place that knows what a version control system keeps inside a working tree for itself (`.git`, as a directory or as the file of a worktree or a submodule, `.hg`, `.svn`, `.jj`). It also says where a Git repository begins (a directory with a `.git` entry), which is where the ignore files above a project end. And it says where a repository keeps its exclude file (`exclude_file`): in `.git`, or, where `.git` is a file, in the common directory of a linked worktree and in the directory of a submodule, as git finds them. The scanner asks it about every entry: such an entry is never listed, whatever the ignore files and the patterns say and whether or not they are read. That is no ignore rule (those are preferences of a project and can be switched off) but what a project is not, so it lives in the core and holds for the application, `cfc`, the MCP server and the facade alike. A file in there that a caller names is read all the same, unless the run keeps to its project (`confinement.rs`, the facade): then neither a named path with one of these names in it nor a link that leads there is looked at, and the report names it (`SkipReason::VcsMetadata`). That belongs to keeping to the project, not to a switch of its own: both are for a caller whose paths are written by a program, and a server that asked for the one and forgot the other would be the hole.
    - `ignore_rules.rs`: `IgnoreRules`, the one definition of what the ignore patterns hide (gitignore syntax including negation, see [IPC Contracts](./ipc.md#ignore-pattern-semantics)). Used by the scanner, by the application layer when a pattern is added to a loaded list, and by the tree generator.
    - `concat.rs`: `Concat`, the facade for the common case "directory → document", with `ConcatPlan` (what a run would embed and how large the document would be, before a file is read) and `Report` (what the document is made of: the files in it, the files left out and why; serializable with the feature `serde`, which is the way to structured output). It holds no rule of its own: it scans with `DirectoryScanner`, selects with `FileNameMatcher`, `IgnoreRules` (the patterns to include are ignore rules asked the other way round), `ContentSearch` and `select_files`, checks the patterns it is given (`IgnoreRules::try_new`: a pattern that is no glob is an error for a caller who has just written it, where the application leaves a stored one without effect) and the files it is given by name (the rule of `ScanRequest::directory_level` for a path of the project, and, for a file the scan has not listed, what the scan guarantees for its listing: not behind a linked directory, not a directory, and, where the run keeps to its project (`keep_to_project`), no link out of it and nothing that is no file), and generates with `FileHandler`, in the order the application does.
    - `file_handler.rs`: Reads files for the preview (a bounded prefix only) and the generated output, decodes them (`decode_text`: UTF-8, else Windows-1252, see [IPC Contracts](./ipc.md#file-content)) and generates the output document, including the markers for files that cannot be embedded (`SkipReason`). The generation is written once, against a sink: `FileHandler::generate` builds a `String`, `FileHandler::write` hands the same bytes to an `io::Write` while they are produced, so that a document is never in memory as a whole. Either way a document never grows beyond the limit it is given: a part (header, tree, the block of a file) is checked before its first byte goes out, and room for what closes the document is kept from the start, so a writer holds at most the limit and, after a refusal or a cancellation, the document up to the end of a part. The size of a document can be told beforehand, from the sizes of the scan (`estimate_output_size`).
    - `format.rs`, `format/*.rs`: The layouts of a document. `Format` (`Plain`, `Markdown`, `Xml`; `#[non_exhaustive]`) is the public choice, a `Renderer` per format lays out the parts (opening, tree, file block, closing) and knows the escaping of its format; the generation knows no layout. A new format is a renderer in a file of its own, a variant, and the two lines that make it known (open for extension, closed for modification: neither the generation nor the other renderers change). `Plain` is the layout of the application, byte for byte. `Markdown` fences content with more backticks than the content has in a row; `Xml` puts content into CDATA sections, splits `]]>`, escapes attribute values and replaces what XML 1.0 cannot hold. Both are read back by parsers in the tests.
    - `header.rs`: `Header`, what a document says about itself at its beginning: the time of the generation in UTC (`Now`, the default, computed without a time zone library), a given text (`Timestamp`) or nothing (`None`), which makes documents reproducible. The local time the application shows is `Header::local_now()` (feature `local-time`, the only use of `chrono` in the core).
    - `read_ahead.rs`: `read_ahead`, the concurrency behind the generation, apart from what is read: it loads the entries of a list on a few threads that live as long as its call (scoped threads: when it returns, none of them runs any more) and hands them out to the calling thread in the order of the list, starting only a bounded number of entries and bytes ahead of what has been taken (so memory stays bounded and a cancelled or refused generation has read little in vain). `file_handler.rs` supplies the source (stat, read, decode) and the limits; the document, the size limit and the progress callback see the files one after the other, as before.
    - `cancellation.rs`: `CancellationToken`, the public, cloneable handle every long operation is cancelled through (scan, generation, content search, token count; one type instead of an `AtomicBool` here and an `Arc<AtomicBool>` there, and room to grow without breaking callers), and `Cancellation`, the one question a scan or a generation asks to know whether it is to end early: the token it was handed. The token the async variants hand to their work is one that is cancelled with the token of the caller and also when nobody waits for the result any more (`CancellationToken::or_abandoned`, private to the crate), so every operation that takes a token ends when its future is dropped, the content search and the token count included.
    - `tokio_api.rs` (feature `tokio`, off by default, switched on by the application and by the MCP server): the async finishers of the facade (`Concat::run_async`, `write_to_async`, `plan_async`, and `run_async` and `write_to_async` of a `ConcatPlan`), `scan_async`, `scan_in_batches_async`, `generate_async` and `count_tokens_async`. It is the only file that names Tokio and holds no logic of a scan, a generation or a count: each function runs its blocking counterpart on Tokio's blocking pool (`run_blocking`, the one place that does), turns a panic into `CoreError::WorkerFailed`, and cancels the work when its future is dropped (work that is still queued is not started; work that runs ends at its next cancellation point, as if the caller had cancelled its token).
    - `token_counter.rs`: Counts the tokens of a text (`cl100k_base`): the encoder is built once, the text is borrowed, a long text is counted on several threads, and the count is cancellable. The encoding itself (special tokens, words, byte pair encoding) is `token_counter/cl100k.rs` (see [IPC Contracts](./ipc.md#the-generated-output)). `token_counter/writer.rs` is the same count for a text that is never in memory as a whole: `TokenCountingWriter`, an `io::Write` that passes the bytes on and counts them on the way. It defines no rule: it cuts the text with the function a whole text is cut with (`split_point`, the same piece size), so the pieces and with them the count are the same however the text is divided among the writes (a write may end inside a character), counts each piece with the same counter on a few threads of its own, and holds a bounded number of pieces (a full queue makes the writer wait).
    - `search.rs`: `SearchEngine` / `FileNameMatcher` filter the file list in memory (name, extension); `ContentSearch` reads the files to search their content, decoded by the same rule and within the configured size limit. `select_files` is the one definition of which files a document embeds in which order (sorted by path); the application and the facade both select with it.
    - `tree_generator.rs`: Generation of ASCII directory trees.
    - `one_line.rs`: The one place that knows which characters do not belong into a line that stands for something (control characters, the Unicode line and paragraph separators, the characters that change the direction of the text) and how they are shown instead: escaped (`on_one_line`, public) for names and paths, which the tree applies to a name, the plain format to the path that heads a block and `cfc` to the lines it writes for a person; as a space for the time of a header.
    - `file_detection.rs`: Tells text files from binary ones: `is_binary`, the one rule that the scan, the preview, the content search and the generation apply (see [IPC Contracts](./ipc.md#file-content)).
  - **Characteristics:** Fully decoupled from the application. It receives its input as parameters (paths, patterns, limits such as the configured file size limit), and returns a result or an error (`CoreError`). It has no concept of application state and keeps none of its own.

- **`src/app/*` (Application Layer)**

  - **Responsibilities:** Acts as the central nervous system. It orchestrates Core services, manages state, and serves as the bridge to the UI.
  - **Key Modules:**
    - `state.rs`: Defines the single source of truth, `AppState`. It also owns the lifecycle of the running scan and generation: `begin_scan()` / `begin_open()` / `begin_generation()` hand out a `ScanToken` / `GenerationToken`, and a task may only publish results while its token is still the current one. A finished generation leaves its document here (`GeneratedDocument`), so that it can be saved without the UI sending it back. It is also where the results of a scan become the file list: the first level (`replace_with_shallow_file_list`), the batches of the walk (`merge_scanned_items`), levels loaded on demand (`merge_directory_level`) and the completion (`complete_scanned_file_list`), each guarded by the token of the work it belongs to and free of duplicates (see [Scanning](#scanning)). The file list and the filtered list are private and held as `Arc`s: they are read through getters, and every change of the file list goes through a method that gives it a new revision (`file_list_revision`), so that work that was prepared for one list without the lock can tell whether the list is still that one (`install_file_lists`, see `staged.rs`). Where the filters let everything through, the filtered list is the file list itself, the same allocation. `AppState::default()` is pure (default configuration, bound to no file); the application builds its state with `AppState::new(config, config_store)` in `main.rs`.
    - `shared_state.rs`: `SharedState`, the handle through which threads share the `AppState`, and the only place that locks it. Its `lock()` cannot fail: a lock poisoned by a panic is taken over (see [Panics](#panics)).
    - `ipc.rs`: What the UI posts. `Command` is the contract: one enum with a variant per command that carries its payload, so reading a message into it validates the message and decides what runs with which payload. `IpcMessage::parse` takes the number off the envelope and tells a command from a message that is refused (see [IPC Contracts](./ipc.md#messages-that-are-refused)).
    - `mod.rs`: `dispatch_ipc_message` / `dispatch_dropped_path`, `Command::into_work` (the one place that binds a command to its handler and its lane), and `handle_user_event`, which turns a `UserEvent` into its `window.*` call.
    - `dispatch.rs`: `CommandDispatcher`, which decides _when_ a command runs: in arrival order on the ordered lane, dialog commands on the blocking lane (see [Command ordering](./ipc.md#command-ordering)). It knows nothing about individual commands.
    - `correlation.rs`: Which snapshot answers which command. The UI names its commands (a session and a running number); `CommandProgress` is told by the ordered lane how far it has got, and `Correlated`, the proxy the commands send their events through, writes that name into every snapshot (`last_processed_session`, `last_processed_seq`, see [Commands and their snapshots](./ipc.md#commands-and-their-snapshots)). A concern of the transport: neither the commands nor the view model know about it.
    - `snapshot.rs`: `Snapshot`, what `UserEvent::StateUpdate` carries, and `send_snapshot`, the only way to build and send one: from the locked state, in one step. So snapshots are sent in the order they are made, which the coalescing of the transport and the correlation rely on.
    - `commands.rs`: Contains all functions callable by the UI via IPC, each taking its payload as the type its command carries. Together with the tasks they start, these are the functions that mutate `AppState`.
    - `filtering.rs`: Applies the filters to the file list and expands the directories of matches. State changes that go with filtering live here, not in the view model. `FilterInputs` is everything the filters make their result of apart from the list, taken out of the state: with it the filters run without the state (and without the lock on it), and it tells afterwards whether a result still belongs to the state. `apply_filters` goes the same way, so there is one definition of what the filters do.
    - `staged.rs`: The events that change the file list of a large project while the user works in it (the items of a scan's walk, the end of the walk, a level loaded on demand, the matches of a content search), each in three steps of which the expensive one holds no lock, see [Scanning](#scanning).
    - `selection.rs`: The one definition of how selected files add up to the selection state of the directories above them, and of the order in which selected files are processed. Used by the view model, the commands and the generation. `SelectedFiles` is the set of selected paths with a journal of its single changes; `SelectionCountsCache` keeps the number of selected files below every directory and follows that journal, so a click on a checkbox costs the directories above the file, not a count of the tree. The counts of a list that only grew are made from the ones before (`DirectorySelection::extended`), at the cost of what was appended.
    - `tree_index.rs`: The hierarchy of the filtered file list (children, names, counters, the number of files below each directory, a lookup of an item by its path), built once per filtered list and cached by `AppState`. Shared by the view model, the selection and the commands that act on a subtree. `IndexedList` is a list together with its hierarchy, for building the two outside the state.
    - `tracked.rs`: `Tracked<T>`, a value with a revision that changes whenever it is borrowed mutably. `AppState::expanded_dirs` is one, which is how the row list knows when it is outdated.
    - `tasks.rs`: Encapsulates long-running, asynchronous operations (like scanning or file search) that are spawned into background threads to avoid blocking. It uses traits for dependency injection, making it highly testable. It does not depend on the view model beyond producing the snapshot it sends.
    - `view_model/`: Transforms the internal `AppState` into the serializable `UiState` that is sent to the frontend. It only reads the state. `rows.rs` owns the view of the tree: the list of all rows (`VisibleRows`: every item whose ancestors are expanded, in display order, built on top of the cached `tree_index.rs` and cached until the file list or the expansion changes), the window of it the UI looks at (`Viewport`), the rows of that window as they are sent (`TreeRow`), and the lookup of a row the UI does not hold (`locateRow`). The little state this needs (`TreeViewState`: viewport, last lookup, the cached list) is hosted by `AppState`. `status.rs` words the status line; `ui_config.rs` is the view of the configuration; `lossy_path.rs` writes paths so that a file name that is not valid Unicode cannot make a snapshot unserializable.
    - `proxy.rs` & `transport.rs`: `EventProxy` is the only thing business code knows about event delivery. The production implementation in `transport.rs` queues events for the tao event loop in order and coalesces back-to-back state snapshots (latest wins), so a slow UI thread never has to serialize stale snapshots.
    - `events.rs`: Defines the `UserEvent` enum (Host → UI) and `IpcMessage` struct (UI → Host), which form the IPC contract.
    - `file_dialog.rs`: `DialogService`, the native dialogs behind a trait, so that the dialog commands can be tested. The production implementation parents the dialogs to the application window (it is handed the window's raw handles by `main.rs`; the trait knows no window types).
    - `window_geometry.rs`: The geometry of the window, a concern of the composition root (`main.rs`) and of nothing else: `WindowGeometry` tracks size and position in logical units (the event loop owns it), `GeometryStore` keeps it in `window.json` beside the configuration file and takes over, once, the geometry an older version kept in the configuration file (converting what was stored in physical pixels). Neither `AppState` nor `AppConfig` knows about it.

- **`src/utils/*` (Helpers of the application, without state)**

  - `language.rs`: Maps a file to the language its preview is highlighted as.

- **`src/config/*` (Configuration)**

  - `mod.rs`: `AppConfig`, the persisted settings, and the rules a stored value has to meet when it is read (the file size limit is at least 1 MiB). A field that a file does not name has its default (`#[serde(default)]`), so files of older versions keep loading without a list of fields to maintain.
  - `shared.rs`: `SharedConfig`, the view of the configuration that is meant to be passed on (settings, no directories) and the format of an exported file; `ImportedConfig`, what an import reads (an exported file or a complete configuration file).
  - `settings.rs`: Reading and writing a configuration file at a given path (written atomically: temporary file, then rename), import/export, and `default_config_path()`, the one function that decides where the application's own file lies (called by `main.rs` only).
  - `store.rs`: `ConfigStore`, the one way the configuration file is written while the application runs, see [Configuration persistence](#configuration-persistence).

- **`src/platform/*` (Platform and WebView policy, part of the binary)**

  - `ipc.rs`: `accepted_message`, the gate every IPC message passes before it is parsed.
  - `origin.rs`: `AppOrigin`, the origin the UI is served from in the form the web engine reports it, and `is_own_page`, which tells the UI's own documents from everything else.
  - `navigation.rs`: What happens with a navigation: the UI itself is loaded, web links go to the system browser, everything else is blocked.
  - `csp.rs`: The content security policy of the embedded UI.
  - `asset_protocol.rs`: The responses of the custom protocol, which carry that policy.
  - `macos/`: The native menu.

  All of these are pure functions of a URL or an origin, tested without a WebView; `main.rs` only wires them to wry. See [Security of the WebView](#security-of-the-webview).

---

### Frontend (Svelte + TypeScript)

The frontend is a Single Page Application (SPA) responsible for all rendering and user interaction.

- **`src/ui/src/lib/ipc` & `src/ui/src/lib/services` (IPC & Services Layer)**

  - **Responsibilities:** Manages all communication with the Rust host.
  - `schema.ts`: Uses **Zod** to define runtime-validated schemas for all incoming and outgoing IPC messages. This creates a robust, self-documenting contract that prevents malformed data from crossing the boundary.
  - `handlers.ts`: Defines global `window.*` functions that are called by the Rust host to deliver events (e.g., `window.render(newState)`). These handlers validate incoming data against the Zod schemas before processing.
  - `backend.ts`: Provides a strongly-typed `post(command, payload)` function for sending commands to the host. It names the commands (the session of this load of the UI and a running number) and returns the name; a snapshot that names the session and has reached the number accounts for the command. In development mode, it validates outgoing payloads against the Zod schemas.

- **`src/ui/src/lib/stores` (State Management Layer)**

  - **Responsibilities:** Holds the client-side state.
  - `app.ts`: Contains the main `appState` Svelte store, which acts as a reactive mirror of the `UiState` from the backend.
  - `uiStores.ts`: Contains derived stores that compute UI-specific flags (e.g., `canGenerate`, `isBusy`) from the base `appState`. This simplifies component logic.

- **`src/ui/src/lib/components` (Presentation Layer)**

  - **Responsibilities:** A collection of reusable Svelte components that render the application state.
  - `FileTree.svelte`: Renders the rows of the tree the host has sent for the current viewport, reports the viewport to the host when it moves (`setViewport`), and handles the keyboard. It holds a window of the rows, never the tree; see [Virtualization Patterns](./virtualization.md). The arithmetic of the window (`$lib/modules/treeWindow.ts`) is separate and has no state.

---

## Key Architectural Patterns

- **State Management:** The application employs a robust, centralized state management pattern.

  1.  The Rust host owns the canonical `AppState`.
  2.  UI actions dispatch commands that mutate this `AppState`.
  3.  After mutation, a new `UiState` view model is generated and pushed to the UI.
  4.  The UI's Svelte store is updated, causing the Svelte components to reactively re-render.
      This unidirectional flow makes the system predictable and easier to debug.

- **Asynchronous Task Handling:** Long-running operations are defined in `app/tasks.rs` and executed via `tokio::spawn` (blocking work via `spawn_blocking`; the scan and the generation through the async variants of the core, which do the same). This prevents the main thread from blocking. Aborting such a task also ends its blocking work: the future of the core that the task was awaiting is dropped with it, and that cancels the work. Each run is identified by a token (`ScanToken`, `GenerationToken`, see `state.rs`) that carries its cancellation token (`cfc_core::CancellationToken`); cancelling or starting a new run invalidates the old token, so a superseded task can neither be mistaken for the current one nor overwrite newer state.

- **Configuration persistence:** <a id="configuration-persistence"></a>The configuration is edited in memory, under the state lock, and written outside of it. Every save goes the same way: the configuration of the state is private and changed through `AppState::edit_config` only, which hands the code that changed it a numbered snapshot taken while it still holds the lock, and the snapshot is written later, normally on the blocking thread pool (`tasks::save_config_in_background`). `ConfigStore` serializes the writes and skips a snapshot once a newer one has been written, so saves that overtake each other cannot leave older content on disk. The save at exit (`ConfigStore::close`, called by `main.rs` when the event loop ends) writes the most recent snapshot itself if it is not on disk yet, and closes the store: a save that is still queued can neither overtake it nor run after it. It does not ask for the application state (every change has taken its snapshot, by construction), so quitting never waits behind a worker that holds the state lock. Nothing else writes the file. The geometry of the window is not part of the configuration: the composition root keeps it in a file of its own (`window_geometry::GeometryStore`, `window.json`), so the two saves have nothing to do with each other. The geometry is written when the application quits and, so that a crash does not cost it, a moment after the window has come to rest (`SaveDebounce`, a pure value the event loop feeds the time; the write runs on the blocking pool). The store serializes its writes and always writes the geometry it was handed last. Unit tests work with a state that is bound to no file (`ConfigStore::detached`), or with a store on a file in a temporary directory.

- **Scanning:** <a id="scanning"></a>A scan (`tasks::scan_phases`) shows a usable tree at once and fills it while it runs. The division of labour: the scanner streams domain results, the task decides when they are published, the state merges them, the view model only reads.
  1. **First level.** One directory listing of the root (`ScanRequest::project(root, Some(1))`), published as soon as it is there. The walk of the `ignore` crate is depth-first, so a single walk could only show the first level after it has been through the whole first subtree; the price of the extra phase is one directory read.
  2. **The walk of the whole project**, once. Its batches arrive through a channel and are published by `BatchPublisher`: merged into the file list, the filters applied, a snapshot sent. The walk lists the first level again; those items (and levels the user loaded meanwhile) are known as being ahead of the walk and are not added twice.
  3. **Completion.** When the walk has ended, the list is declared complete (`is_fully_scanned`, all directories loaded, the active ignore patterns of the walk); an item that was listed ahead of the walk and that the walk did not find is removed, so the complete list is exactly what the walk saw. Then the content search is repeated and the scan reported as finished.

  **Exploring during the scan.** A directory the walk has not completed is not marked as loaded (`children_loaded: false`), and expanding it loads its level right away (`loadDirectoryLevel`, one directory listing), whether or not a scan is running. A level that is loaded right after a re-scan was started, before its first level is there, is kept when that first level replaces the list. A scan that is cancelled keeps what it has published.

  **Bounded cost of publishing.** Publishing works on the whole list (the filtered list, the tree index), so its cost grows with the list. Two things keep that from being felt.

  _The pace._ Batches are published together, at most every 150 ms and only after nine times the duration of the previous publication has passed: publishing takes about a tenth of the scan's time, whatever the size of the project. Measured on macOS (16 cores, warm cache) with 200,000 files in 8,040 directories, half of them without a telling extension: first level after 3 ms (before and after); first entries below it after 0.16 s (before: 2.26 s, at the end of the scan); scan complete after 2.2 s (before: 2.26 s); 6 publications of 9 to 120 ms each, 0.28 s in total. The walk is not parallel (`build_parallel`): on that tree it accounts for 0.55 s of the 2.2 s and already overlaps with the look at the contents, which decides the total.

  _The lock._ Every command waits while the state is locked, and so does the walk, which reports its progress every 100 ms. The events that change the list of a large project are therefore brought into the state in three steps (`staged.rs`, driven by `tasks::in_three_steps`), of which only the first and the last hold the lock:
  1. _Stage (locked):_ what the work needs is taken out of the state: the file list (a shared handle, no copy), its revision and the inputs of the filters (`FilterInputs`), and what the event brings. For a batch of the walk, the items that are not listed yet are told from the ones that are. Nothing else changes.
  2. _Prepare (not locked):_ the new file list, the filtered list and its tree index are built (`IndexedList`). Without an active filter the filtered list is the file list itself, so there is one list to build. An event that leaves the file list and the filters as they are (a batch whose items are all listed already, a walk that ends with nothing to remove, a level that brings nothing new) builds nothing, with a filter as without one: the lists stay, with their revisions, the tree index and the selection counts. That is not assumed either: the state records which filters its filtered list was made with, out of which revision of the file list (`AppState::filters_of_filtered_list`), and nothing is built only if the filters of the event make the same of a list as those (`FilterInputs::filters_like`). A filtered list that was set in any other way, or whose filters have changed since without being applied, is made anew.
  3. _Commit (locked):_ the lists are installed together with the index, and the snapshot is made, under the same lock, from the state as it is then: a snapshot shows exactly the state.

  Four events go this way: a publication of the walk's items, the end of the walk (completion), a level loaded on demand, and the matches of a content search.

  Between steps 1 and 3 the state is consistent (the event has not happened yet) and anything may happen to it. What was prepared is therefore installed only if the state is still the one it was prepared for, and none of that is assumed:
  - **The token.** The scan, the lazy load or the content search has to be the current one, in step 1 and again in step 3. If it is not, nothing is changed and nothing sent, as before.
  - **The file list.** It has to have the revision it had in step 1. The list is private to `AppState`, and every method that changes it gives it a new revision, whatever the change is: a list of the same length, or an equal one, is another list.
  - **The filtered list.** It has to have the revision it had, and to be (or not to be) the file list as it was. "Is the file list" is the identity of the two `Arc`s, not a comparison.
  - **The filters.** Their inputs have to be the ones of step 1: the root path, the filter texts, case sensitivity, the removal of empty directories, whether the list is complete, the directories that are loaded (where empty directories are removed from a complete list), and the matches of the content filter, which are the same only if they are the same set (the state gets a new one whenever they are replaced). Every input is compared, because none of them is tied to a revision of the lists: the path changes when a re-scan is started, case sensitivity with the configuration, and the list stops being complete when the walk of a scan begins, each while the lists stay as they are. The loaded directories are the one input that nothing changes on its own today where they are compared (a level that is merged gives the file list a new revision, the end of a walk is followed by the filters under the same lock); they are compared all the same, because `loaded_dirs` is a public field and only those call sequences tie it to a revision.

  If any of the last three does not hold, what was prepared is dropped, and nothing has happened. The event is not made under the lock then: step 3 stages it again, for the state as it is (`Committed::Again`; for a batch, the items that have been listed meanwhile are told from the others once more), and steps 2 and 3 are repeated. Only an event that finds the state changed a second time takes the plain way under the lock (the methods of `AppState`, then `apply_filters`), as every event used to; the result is the same. It is one more attempt and not a loop, so that a state that keeps changing cannot keep an event from happening. A test plays 20,000 random sequences of events and commands against that plain way, with commands between the steps of an event and again while it is prepared the second time (`events_in_steps_end_like_events_under_one_lock`); removing any one of the comparisons above makes it fail. Lists and indexes that have been replaced are dropped after the lock has been released (`Discarded`); that also goes for the lists a re-scan replaces with its first level.

  What is left under the lock, exactly:
  - In step 1: a hash lookup per item of a batch (is it listed ahead of the walk?); for the other events nothing that grows. If empty directories are removed, the set of loaded directories is copied (in step 1) and compared (in step 3).
  - In step 3: moving the handles; for a completion, deselecting what is no longer listed, which costs what was selected since step 1 (the selection of step 1 is checked against the list in step 2, on a snapshot of it). If the state has changed, what step 1 does, once more.
  - The snapshot: the list of rows is built anew (in proportion to the rows, i.e. to what is expanded), and the selection counts are brought up to date. For a list that only grew (a batch or a level without an active filter) they are extended by the appended files that are selected; otherwise they are counted anew (in proportion to the selected files, or to the filtered list if most of it is selected).

  Measured on the same machine with a synthetic list, release build (`cargo test --release --lib perf_lock_hold -- --ignored --nocapture`). The longest lock of the event, snapshot included; in brackets the same event under one lock (the change, the filters, the snapshot), which is what it used to be:

  | Longest lock                                      | 200,000 listed          | 1,000,000 listed        |
  | ------------------------------------------------- | ----------------------- | ----------------------- |
  | **No filter**                                     |                         |                         |
  | Publication of 4,096 items                        | 0.2 ms (46–53 ms)       | 0.2 ms (241–261 ms)     |
  | Publication of a tenth of the list                | 1.1–1.2 ms (48–73 ms)   | 4.1–4.5 ms (296–402 ms) |
  | Level loaded on demand                            | ≤ 0.1 ms (52–54 ms)     | 0.1 ms (265–294 ms)     |
  | Matches of a content search                       | 0.8–0.9 ms (39–43 ms)   | 5.9–6.6 ms (213–227 ms) |
  | Completion                                        | < 0.1 ms (0.9 ms)       | < 0.1 ms (4.2 ms)       |
  | **File name filter** (a fifth of the files)       |                         |                         |
  | Publication of 4,096 items                        | 0.2 ms (93–105 ms)      | 0.2 ms (472–552 ms)     |
  | Publication of a tenth of the list                | 0.9–1.1 ms (100–133 ms) | 4.0–4.6 ms (511–739 ms) |
  | Level loaded on demand                            | ≤ 0.1 ms (97–100 ms)    | 0.1 ms (511–514 ms)     |
  | Matches of a content search                       | 0.6–0.7 ms (49–53 ms)   | 2.8–3.8 ms (249–283 ms) |
  | Completion                                        | < 0.1 ms (96 ms)        | < 0.1 ms (494–508 ms)   |
  | **Every directory expanded, every file selected** |                         |                         |
  | Publication of 4,096 items                        | 2.1–2.4 ms (61–75 ms)   | 7.5–9.1 ms (390–443 ms) |
  | Publication of a tenth of the list                | 6.3–7.7 ms (71–111 ms)  | 37–43 ms (462–722 ms)   |
  | Level loaded on demand                            | 1.2 ms (72–79 ms)       | 6.0–6.5 ms (436–474 ms) |
  | Matches of a content search                       | 4.6 ms (41–47 ms)       | 28–29 ms (259–262 ms)   |
  | Completion                                        | 0.1 ms (56–75 ms)       | 0.1 ms (573–601 ms)     |
  | **Empty directories removed**                     |                         |                         |
  | Completion                                        | 0.1 ms (90 ms)          | 0.3 ms (631–673 ms)     |
  | **First level of a re-scan** (any of the above)   | ≤ 0.1 ms (4–6 ms)       | ≤ 0.2 ms (21–33 ms)     |

  The work itself has not become less: a publication as a whole takes 47–67 ms at 200,000 and 240–450 ms at 1,000,000 entries without a filter (twice that with one), which is what the pace follows. It runs on the task of the event, beside the commands. The exception is the event that brings nothing: the completion of a walk under a file name filter, which used to build the filtered list and its index once more beside the commands (about 95 ms and 500 ms), builds nothing.

  Not covered by the steps, i.e. still under one lock for work on the whole list:
  - Commands that filter (`updateFilters`, a changed ignore pattern or option, clearing a filter): they run on the ordered lane and hold the lock for the filtering and the snapshot, about the bracketed times of "Level loaded on demand" above. The user who typed waits for exactly that; nothing else does that could not wait.
  - An event whose state changed between its steps and again while it was prepared the second time (the plain way, see above): that takes two commands that change the lists or the filters within one event, and is then as before.
  - Starting a generation copies the file list for the plan (`GenerationPlan::of`).

- **Panics:** <a id="panics"></a>A panic in a command or a background task is isolated, in debug and in release builds alike (the release profile uses `panic = "unwind"`; with `abort` none of the following would exist at run time). The dispatcher catches a panicking command (`dispatch.rs`), Tokio catches a panicking task, and the guards in `tasks.rs` release the scanning/generating state of a task that ended that way (the guard of a scan covers its whole task, from the first look at the path). A content search whose worker panics is reported with `showError` and leaves the previous matches in place. A panic while the state lock is held poisons the mutex; `SharedState::lock()` takes such a lock over, logs the incident once and clears the mark, so one failed command does not make every later one fail. The state is plain data, so this is sound; the command that panicked may have left its own change incomplete. A panic on the UI thread itself (the event loop) still ends the application.

- **Testing and Quality Gates:**

  - **Unit Tests:** `cargo test` runs the Rust tests (`#[cfg(test)]`), Vitest the TypeScript tests (`*.test.ts`). The backend's use of traits (`Scanner`, `FileSearcher`, etc.) allows for mocking dependencies and deterministic testing of task logic. The tests of the large modules of the application layer are files of their own, grouped by topic: `src/app/tasks/tests/`, `src/app/commands/tests/`, `src/app/state/tests/` and `src/app/tests/` (dispatch); `mod.rs` of each holds what its topics share. What the tests of the application layer are built from is one module, `src/app/test_support.rs` (compiled for tests only): a mock `EventProxy` with the stream of its events (`event_channel`, `EventStream`), a project in a temporary directory (`TempProject`), dialogs that answer what a test tells them to (`MockDialogService`), and `TestHarness`, which puts them together around a shared state. The integration tests (`tests/`) see the public API only and keep a small harness of their own. The tests of the core live in `crates/cfc-core` (unit tests beside the code, snapshots in `src/snapshots/`, the example of the crate documentation as a doctest).
  - **Contract Tests (`src/ui/src/tests/contracts`):** These tests validate the Zod schemas against expected valid and invalid payloads, pin their JSON-schema form with committed snapshots, and parse a `UiState` fixture written by the Rust contract test (`src/app/view_model/contract_tests.rs`) as well as the command fixture written from the host's routing table, ensuring both sides of the IPC contract stay in sync in both directions. A third fixture is a scenario of the row windowing recorded from the host's commands; it is replayed against the model of the host that the UI's tests use where there is no host (`$lib/dev/treeHostModel.ts`).
  - **E2E Tests (`src/ui/e2e`):** Playwright tests cover critical user flows, accessibility (`a11y`), and performance.
  - **Performance Budgets:** The project enforces strict budgets for both bundle size (Brotli-compressed assets) and interaction performance (e.g., rendering a 25k-node tree), which are checked in CI. On the host, `snapshot_of_a_huge_expanded_project_is_bounded_by_the_window` (`src/app/view_model/windowing_tests.rs`) holds the size of a snapshot and the cost of a click and of scrolling for 500,000 expanded files.

## Security of the WebView

The WebView shows the application's own UI and nothing else. Four policies in `src/platform` keep it that way; each is a pure function, and `main.rs` is the only place that connects them to wry.

| Policy                  | Where                                 | What it does                                                                                                                                                                                                          |
| ----------------------- | ------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Content security policy | `csp.rs`, sent by `asset_protocol.rs` | A `Content-Security-Policy` header on every response of the `cfc` protocol (the document, the scripts, the workers; a 404 too). The header is the single source of truth: there is no `<meta>` policy in `index.html` |
| IPC origin              | `ipc.rs`, `origin.rs` (`is_own_page`) | A command is only taken from a document of the UI's own origin; anything else is logged and dropped                                                                                                                   |
| Navigation              | `navigation.rs`                       | Only the UI's origin and `about:` are loaded; `http(s)` links open in the system browser; `data:`, `blob:`, `file:` and everything else are blocked                                                                   |
| Downloads               | `main.rs`                             | Denied                                                                                                                                                                                                                |

The policy of a release build (macOS and Linux; on Windows, where the origin is `http://cfc.index.html`, the `cfc:` sources are left out):

```text
default-src 'none'; script-src 'self' cfc:; style-src 'self' cfc: 'unsafe-inline'; img-src 'self' cfc: data:; font-src 'self' cfc:; connect-src 'self' cfc:; worker-src 'self' cfc:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'
```

- Scripts and workers come from the bundle only: no inline script, no `eval`, no `blob:` worker (the Monaco workers are files of the bundle, handed to Monaco through `getWorker`). This is why the early theme script is a file (`src/ui/public/theme-init.js`) and not an inline script of `index.html`; a test in `csp.rs` fails if an inline script is added.
- `style-src` allows inline styles because Monaco creates `<style>` elements and style attributes at run time.
- `img-src` allows `data:` for the icons embedded into the style sheets. `connect-src` is limited to the UI's own files (Vite's preload helper fetches chunks); the UI talks to the host through IPC, not through the network.
- The dev build loads the UI from the Vite dev server, which needs inline scripts and a WebSocket for hot reloading, and carries no policy. The IPC origin check applies there as well (origin `http://localhost:1420`).

What the UI may ask the host for is limited on the host side too: `loadFilePreview` reads entries of the loaded list only, `loadDirectoryLevel` scans listed directories only, and no path of a command is trusted to lie inside the loaded directory because it starts with it (see [IPC Contracts](./ipc.md#paths-the-ui-sends)).

---

## Extending the System

Adding a new feature typically follows this sequence:

1.  **Core Logic:** Add or extend a function in a module of `crates/cfc-core` if new domain logic is required, and export it from the crate root if the application is to call it. A rule that more than one place needs (as the ignore rules or the text decoding) is defined there once.
2.  **Host Command:** Add the command with the type of its payload to `Command` in `src/app/ipc.rs` and its handler to `src/app/commands.rs`, which calls the core logic and mutates the `AppState`; the compiler asks for the rest (see [Changing the contract](./ipc.md#changing-the-contract)).
3.  **IPC Contract:** Describe the command's name and payload shape in `$lib/ipc/schema.ts`.
4.  **UI Action:** Call the new command from the UI using the `post()` service in `$lib/services/backend.ts`.
5.  **State & UI:** Update Svelte stores and components to handle any new state information pushed from the backend.
6.  **Testing:** Cover the new logic with Rust unit tests, TypeScript unit tests, and potentially a Playwright E2E test.
