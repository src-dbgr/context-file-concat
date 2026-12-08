<div align="center">
  <img src="assets/text_flash_logo.svg" alt="Project Logo" width="200"/>
</div>

# Context File Concatenator (CFC)

<div align="center">

[![Release](https://img.shields.io/github/v/release/src-dbgr/context-file-concat?label=release)](https://github.com/src-dbgr/context-file-concat/releases/latest)
[![JetBrains Marketplace](https://img.shields.io/jetbrains/plugin/v/37120-cfc-llm-context?label=JetBrains%20Marketplace)](https://plugins.jetbrains.com/plugin/37120-cfc-llm-context)
[![VS Code Marketplace](https://vsmarketplacebadges.dev/version/src-dbgr.cfc-llm-context.svg)](https://marketplace.visualstudio.com/items?itemName=src-dbgr.cfc-llm-context)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](./LICENSE)

</div>

CFC turns the files of a project into **one document for a language model**: a header, the directory tree and the files you select, as plain text, Markdown or XML, with its token count. It reads a project the way git sees it, never puts `.git` into a document, leaves binary files out, and is fast on large repositories.

## Five ways to use it

All five are the same core, so the same selection gives the same document everywhere.

| | For | Get it |
| --- | --- | --- |
| **Desktop app** | Picking files in a tree, filtering, previewing the document | [Installation](#installation) |
| **`cfc`, command line** | Shells, scripts and CI; tools that read JSON | [Command line](#command-line) |
| **`cfc-mcp`, MCP server** | AI agents (Claude Code, Claude Desktop, Cursor, …) that put files into their context | [MCP server](#mcp-server-for-ai-agents) |
| **CFC LLM Context, JetBrains plugin** | Copying a selection from the Project view of IntelliJ IDEA, PyCharm and every other JetBrains IDE | [JetBrains Marketplace](https://plugins.jetbrains.com/plugin/37120-cfc-llm-context) |
| **CFC LLM Context, VS Code extension** | Copying a selection, or the files git reports as changed, from the Explorer of VS Code | [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=src-dbgr.cfc-llm-context) |

## What the core does, everywhere

- **Fast**: scanning, reading and token counting run in parallel and stream the document, also for a repository of the size of the Linux kernel ([measured](#speed)).
- **The way git sees it**: `.gitignore` and `.ignore` files apply, also those above the folder up to the root of its repository, together with `.git/info/exclude` and the global gitignore.
- **Nothing that does not belong in a prompt**: `.git` and other version control metadata are never part of a document; binary and oversized files are left out and reported.
- **Formats**: plain text, Markdown (fenced code blocks) or XML (CDATA), with or without the directory tree, and the token count in `cl100k_base`.
- **Selections**: whole folders, single files, or a list of files and folders; filters by extension, name, content and glob patterns.
- **What has changed** (the app, `cfc`, the MCP server, the VS Code extension): only the files git reports as changed, in the working tree or since a tag, a branch or a commit, with what became of each and, on request, their diff. For a review, or to have the work at hand explained.
- **A budget of tokens** (the app, `cfc`, the MCP server, the VS Code extension): `--token-budget 100k` makes the document of the files that fit into 100,000 tokens, in a documented order (named files first, then the README and the manifests of the project; lock files and generated files last; in between, near the root and small first), and reports what it left out.

### Speed

One document of the whole repository, written to a file; median of the runs on an Apple M3 Max, with `cfc` 0.7.0, yek 0.26.0, repomix 1.19.0 and code2prompt 4.3.0:

| | Counts tokens | VS Code (22k files, 330 MB) | Linux kernel (97k files, 1.7 GB) |
| --- | --- | ---: | ---: |
| `cfc` | no | 0.46 s | 1.87 s |
| yek | no | 0.89 s | 3.43 s |
| `cfc --tokens` | yes | 1.05 s | 3.74 s |
| repomix (no secret scan) | yes | 4.37 s | fails |
| code2prompt | yes | 9.54 s | 61.3 s |

yek does not count tokens, and without a count it is a little faster than `cfc` is with one. `cfc` streams the document and needs 0.25 GiB of memory for the kernel, where yek and code2prompt need 6.8 to 8.3 GiB. repomix as installed, with its scan for secrets, takes 6.0 s for VS Code. Commands, settings, what differs between the tools and the limits of the comparison: **[docs/benchmarks.md](./docs/benchmarks.md)**; `scripts/bench.sh` repeats the measurement.

## The desktop app

- **High-Performance Scanning**: Engineered for speed, CFC handles large repositories with ease.
  - **Proactive Scanning**: An initial, shallow scan provides immediate UI feedback, while a full scan continues indexing in the background and fills the tree as it goes.
  - **Lazy Loading**: Directory contents are loaded on-demand as you expand them, also while the full scan is still running, eliminating long initial wait times.
  - **UI Virtualization**: The file tree uses virtual scrolling to ensure the UI remains smooth and responsive, even with tens of thousands of files.
- **Directory Selection**: Easily select a project directory using a native file dialog or by dragging and dropping it into the application.
- **Interactive File Tree**: View your project structure in a familiar tree view. Select or deselect individual files or entire directories.
- **Flexible Filtering**:
  - Filter files by name (case-sensitive or insensitive).
  - Filter by file extension (e.g., show only `.rs` or `.py` files).
  - Search for text content within files.
- **Powerful Ignore System**:
  - Powered by the `ignore` crate, it automatically respects rules from `.gitignore`, `.git/info/exclude`, and global git config files.
  - Add and remove custom patterns dynamically.
  - Click the ignore button next to any file or folder in the tree to ignore it instantly.
- **Syntax Highlighting**: Preview individual files or the final concatenated output with syntax highlighting in a built-in Monaco editor.
- **Configuration Management**:
  - Import and export your settings (including ignore patterns) as a JSON file to share configurations across projects or teams. An exported file holds settings only: no directory of your machine and no window geometry.
  - Window size, position, and other settings are automatically saved between sessions.
  - Set the environment variable `CFC_CONFIG_DIR` to use a different directory for `config.json` (and `window.json`, the window geometry) instead of the platform default (useful for separate profiles; the test suite only ever writes config files in temporary directories).
- **Customizable Output**:
  - Choose to include an ASCII directory tree at the start of the output file.
  - Use relative or absolute file paths in the output headers.

---

## Installation

### Download

Download the latest version for your platform from the [**GitHub Releases page**](https://github.com/src-dbgr/context-file-concat/releases/latest).

- **macOS**: Choose the appropriate DMG file for your Mac:
  - `context-file-concat-x.x.x-macos-aarch64.dmg` for Apple Silicon Macs (M1/M2/M3/M4)
  - `context-file-concat-x.x.x-macos-x86_64.dmg` for Intel-based Macs
- **Windows**: Download `context-file-concat-x.x.x-windows-x86_64.zip`
- **Linux**: Download `context-file-concat-x.x.x-linux-x86_64.tar.gz`

> **Note**: Not sure which Mac version you have? Open Terminal and run `uname -m`. If it shows `arm64`, use the `aarch64` version. If it shows `x86_64`, use the `x86_64` version.

The command line tool and the MCP server are a download of their own on the same page, see [Command line](#command-line) and [MCP server](#mcp-server-for-ai-agents).

### macOS Installation

1. **Download and open the DMG file** from the releases page
2. **Drag the app** to your `Applications` folder (or any location you prefer)
3. **Eject the DMG** by clicking the eject button or pressing `Cmd+E`
4. **Bypass Gatekeeper** (required for unsigned apps):
   ```bash
   sudo xattr -rd com.apple.quarantine /Applications/Context\ File\ Concatenator.app
   ```
   Enter your admin password when prompted.
5. **Launch the app** from Applications or Spotlight

> **Why the terminal command?** macOS Gatekeeper blocks unsigned applications for security. This one-time command tells macOS that you trust this app.

**Alternative method**: Right-click the app and select "Open", then click "Open" in the security dialog.

### Windows Installation

1. **Download the ZIP file** from the releases page
2. **Extract the contents** to a folder of your choice (e.g., `C:\Program Files\Context File Concatenator\`)
3. **Run** `context-file-concat.exe` from the extracted folder
4. **Optional**: Create a desktop shortcut or pin to Start Menu for easier access

> **Security warning?** Windows Defender SmartScreen might warn about the unsigned executable. Click "More info" and then "Run anyway" to proceed.

### Linux Installation

1. **Download the tar.gz file** from the releases page
2. **Extract to your preferred location**:
   ```bash
   tar -xzf context-file-concat-x.x.x-linux-x86_64.tar.gz -C ~/.local/bin/
   # Or to /usr/local/bin/ for system-wide installation:
   sudo tar -xzf context-file-concat-x.x.x-linux-x86_64.tar.gz -C /usr/local/bin/
   ```
3. **Make executable** (if needed):
   ```bash
   chmod +x ~/.local/bin/context-file-concat
   ```
4. **Run the application**:
   ```bash
   context-file-concat
   # Or launch from your applications menu if using desktop environment
   ```

**System Requirements**: Most modern Linux distributions with GTK3 and WebKit2GTK. Install dependencies if needed:

```bash
# Ubuntu/Debian:
sudo apt-get install libwebkit2gtk-4.1-0 libgtk-3-0

# Fedora:
sudo dnf install webkit2gtk4.1 gtk3

# Arch Linux:
sudo pacman -S webkit2gtk-4.1 gtk3
```

### Troubleshooting

**macOS**: If you get "damaged and can't be opened" errors, ensure you've run the `xattr` command after copying the app to Applications.

**Windows**: If the app doesn't start, ensure you have the [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist) installed.

**Linux**: If you encounter missing library errors, install the system dependencies listed above for your distribution.

---

## Command line

`cfc` is the same core without the window: for a shell, for scripts and CI, and for tools that run it as a process and read JSON (an editor plugin, a script). For AI agents there is an [MCP server](#mcp-server-for-ai-agents) beside it. A document of `cfc` is the document of the application for the same selection.

```sh
cfc path/to/project > project.txt                    # the document on standard output
cfc path/to/project -o project.md -f markdown        # plain (default), markdown or xml, into a file
cfc . --ext rs --ext toml --ignore 'tests/' --tokens -o context.txt
cfc . --grep TODO --no-tree --no-header              # only files that contain "TODO"
cfc plan . --ext rs                                  # a dry run: which files, how large
cfc tokens context.txt                               # the tokens (cl100k_base) of a file
git diff | cfc tokens                                # ... or of standard input
git diff --name-only main | cfc . --files-from -     # the files a list names
cfc . --changed --diff                               # what has changed since the last commit, with the diff
cfc . --changed --since main -f markdown             # what the branch has changed since it left main
cfc . --token-budget 100k -o context.txt             # the files that fit into 100,000 tokens
```

- **Selection**: `.gitignore` is respected, also the ones above `ROOT` up to the root of its repository (`--no-ignore-files` to see everything but `.git`); `--file` and `--files-from` take files and directories; `--ignore`, `--include`, `--file`, `--files-from`, `--ext`, `--name`, `--grep`, `--case-sensitive`, `--max-file-size`; `--changed` (with `--since REVISION` and `--diff`) for the files git reports as changed. `--keep-to-project` for a project that is not trusted: nothing but regular files inside `ROOT` is read, no link out of it, and no ignore rules but the files of the repository ([docs/cli.md](./docs/cli.md#keeping-to-the-project)).
- **Document**: `--format`, `--no-tree` or `--tree selection` (a tree of the selected files only), `--absolute`, `--no-header` or `--timestamp` (for a document that is the same on every run), `--max-output`, `--token-budget` (the files that fit into so many tokens; the rest is reported).
- **Streams**: the document goes to standard output or to `-o FILE`, a one-line summary to standard error (`-q` leaves it out). The document is streamed, also with `--tokens`: memory stays small however large it is (see [Speed](#speed)).
- **`-o FILE` is atomic**: the file is replaced only by a complete document. After a failure, Ctrl-C or SIGTERM there is no partial file. A `FILE` inside the project is left out of the document, so `cfc . -o context.txt` can be run again and again.
- **Exit codes**: `0` success, `1` failure at run time, `2` invalid arguments, `3` the document would exceed `--max-output`, or does not fit `--token-budget` even without a file, `130` interrupted or told to end, `141` the reader of standard output went away (`cfc . | head`, no message).

For tools, `--json` writes exactly one JSON object to standard output, for every command:

```sh
cfc . --json --tokens -o ~/context.txt
```

```json
{
  "schema_version": 1,
  "command": "concat",
  "root": "/home/me/project",
  "format": "plain",
  "output": "/home/me/context.txt",
  "bytes": 684,
  "tokens": { "encoding": "cl100k_base", "count": 204 },
  "counts": { "embedded": 5, "skipped": 1 },
  "files": [
    { "path": "/home/me/project/src/main.rs", "relative_path": "src/main.rs", "display_path": "project/src/main.rs", "size": 21, "in_document": true, "skipped": null },
    { "path": "/home/me/project/logo.png", "relative_path": "logo.png", "display_path": "project/logo.png", "size": 7, "in_document": false, "skipped": { "reason": "binary" } }
  ],
  "warnings": [],
  "document": null
}
```

`files` lists every file that passed the filters, with its size and with the reason if its content is not in the document (`binary`, `too_large`, `unreadable`). `cfc plan --json` reports the same list with `estimated_bytes` and `total_bytes` before anything is generated, `cfc tokens --json` a count, `cfc version --json` what this `cfc` can do. `--progress` follows a run on standard error, one JSON object per line. A failure is `{"schema_version":1,"error":{"kind":"...","message":"...","path":...}}` with a non-zero exit code; `kind` is what a program acts on (`usage`, `invalid_pattern`, `outside_project`, `not_a_file`, `vcs_metadata`, `output_too_large`, `cancelled`, `io`, `write`, `invalid_utf8`, `internal`). Within `schema_version` 1 fields and values are only ever added. The whole interface, with every field and the stability promise: **[docs/cli.md](./docs/cli.md)**.

**Install**: download `cfc-x.x.x-<target>.tar.gz` (`.zip` for Windows) for your platform from the [releases page](https://github.com/src-dbgr/context-file-concat/releases/latest) (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl` (static, runs on any distribution), `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`), unpack it and put `cfc` (and `cfc-mcp`, the [MCP server](#mcp-server-for-ai-agents) in the same archive) on your `PATH`. `SHA256SUMS` holds the checksums of all downloads (`sha256sum -c SHA256SUMS --ignore-missing`). On macOS remove the quarantine of the download first: `xattr -d com.apple.quarantine cfc`. Or build it, which needs the Rust toolchain only: `cargo build --release --locked -p cfc-cli` (the binary is `target/release/cfc`).

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall) the download is one line, without compiling (`cfc-mcp` likewise, as the crate `cfc-mcp`):

```sh
cargo binstall --git https://github.com/src-dbgr/context-file-concat cfc-cli
```

Once set up, Homebrew (`brew install src-dbgr/tap/cfc`) and winget (`winget install src-dbgr.cfc`) install `cfc` and `cfc-mcp` as well; **neither is set up yet**, so neither command works today. See [docs/cli.md](./docs/cli.md#package-managers).

## MCP server (for AI agents)

`cfc-mcp` is `cfc` as a server of the [Model Context Protocol](https://modelcontextprotocol.io): an AI agent (Claude Code, Claude Desktop, the AI Assistant of the JetBrains IDEs, Cursor, ...) calls it as a set of tools to put the files of a project into its context.

| Tool           | What it does                                                                                                          |
| -------------- | --------------------------------------------------------------------------------------------------------------------- |
| `plan`         | Which files a document would hold, which it would leave out and why, and how large it would be. Nothing is generated. |
| `concat`       | The document (plain, Markdown or XML), with a summary of the run and, on request, its token count.                    |
| `count_tokens` | The tokens (`cl100k_base`) of a text.                                                                                  |

```sh
claude mcp add cfc -- cfc-mcp                         # Claude Code, for the project it is started in
claude mcp add cfc -- cfc-mcp --root ~/src/app        # ... or for a directory that is named
```

```json
{ "mcpServers": { "cfc": { "command": "/usr/local/bin/cfc-mcp", "args": ["--root", "/Users/me/src"] } } }
```

(The second form is what Claude Desktop, Cursor and other clients take as their configuration.)

- **Read-only**: no tool writes, changes or deletes anything; the document is returned, not written to a file.
- **What has changed**: on a server started with `--git`, `changed` (with `since` and `diff`) narrows `plan` and `concat` down to the files git reports as changed. For that, and for nothing else, the server runs git: read-only, in a repository inside its roots, without the configuration of the user and without the filters of the repository. Without `--git` the server starts no process.
- **A budget of tokens**: `token_budget` makes `plan` and `concat` work on the document that fits into that many tokens, so an agent passes what its context has room for and reads which files were left out.
- **Scoped**: the tools read only inside the directories given with `--root` (default: the working directory). A path is followed step by step and refused at the first step out of them, so a path outside gets the same answer whether it exists or not. Inside a project no symbolic link is followed out of it, nothing but regular files is opened, and no ignore rules are read from outside.
- **Bounded**: an answer larger than `--max-output` (default `4M`; the document and the list of its files count) is refused with a hint to narrow the selection, instead of flooding the context of the agent.
- **Cancellable**: a request the client cancels, and a client that goes away, end the run they started. A client that asks for it is sent the progress of a run.
- **The same answers as `cfc`**: the results of the tools are the JSON objects of `cfc --json`, a failure is the same error object (`error.kind`).

`cfc-mcp` comes in the same download as `cfc` (above); from source it is `cargo build --release --locked -p cfc-mcp`. The tools and their arguments, the configuration of the clients and the security model: **[docs/mcp.md](./docs/mcp.md)**.

---

## JetBrains IDEs

[**CFC LLM Context**](https://plugins.jetbrains.com/plugin/37120-cfc-llm-context) brings `cfc` into IntelliJ IDEA, PyCharm, WebStorm and every other JetBrains IDE: select files and folders in the Project view and choose **Copy as LLM Context** (⌥⇧⌘Z on macOS, Ctrl+Alt+Shift+Z elsewhere) or **Save LLM Context As…**; the **LLM Context** tool window filters, previews and counts tokens first. The plugin ships `cfc` for macOS, Windows and Linux, so nothing else has to be installed. Install it from **Settings | Plugins | Marketplace** (search for "CFC LLM Context"); the source is at [src-dbgr/cfc-intellij](https://github.com/src-dbgr/cfc-intellij).

## VS Code

[**CFC LLM Context**](https://marketplace.visualstudio.com/items?itemName=src-dbgr.cfc-llm-context) brings `cfc` into VS Code: select files and folders in the Explorer and choose **Copy as LLM Context** or **Save LLM Context As…** from the context menu; **Copy Changed Files as LLM Context** and **Copy Changes Since… as LLM Context** copy the files git reports as changed, in the working tree or since a branch, a tag or a commit. The same commands are in the Command Palette (category **CFC**). In a workspace that is not trusted (Restricted Mode) every run keeps to its project (`cfc --keep-to-project`) and the two commands on changed files are disabled. The extension ships `cfc` for macOS (arm64, x64), Windows (x64, and arm64 through the x64 binary) and Linux on x64 (Alpine included), so nothing else has to be installed there (the commands on changed files need git); on any other platform (Linux on arm64, for one) it runs a `cfc` you install yourself. Install it from the **Extensions** view (search for "CFC LLM Context"); the source is at [src-dbgr/cfc-vscode](https://github.com/src-dbgr/cfc-vscode).

## Architecture & Design

CFC is built on a modern hybrid architecture, combining a high-performance **Rust** backend with a reactive **Svelte** and **TypeScript** frontend running in a WebView. This approach delivers a native feel with the flexibility of web technologies.

The design emphasizes key principles like **Separation of Concerns**, **Unidirectional Data Flow**, and **Performance by Design**. Heavy I/O operations are handled asynchronously in Rust to ensure a non-blocking UI, while the frontend uses virtualization to render tens of thousands of files with ease.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/assets/architecture-dark.svg">
  <img src="./docs/assets/architecture-light.svg" width="880" alt="Architecture of CFC: the Svelte UI in the system WebView sends typed commands over IPC to the Rust host. Command dispatch updates the central app state and starts background tasks for scanning, search and output generation; the tasks call the core (scanner, ignore rules, search, output, token count), which reads the project folder, and write their results into the app state. The host answers with full state snapshots that the UI renders. Settings are kept in config.json.">
</picture>

The UI never asks the host a question and waits for the answer: it sends a command, and the host replies with a complete snapshot of its state, which the UI renders. Commands update the app state directly or start a background task that calls the core and writes its results back. Solid arrows are commands, calls and data, the dashed arrow is the snapshot on its way to the UI.

Everything that decides which files are taken and what a document looks like lives in one Rust library, [`cfc-core`](./crates/cfc-core/README.md): the app, `cfc`, `cfc-mcp` and, through `cfc`, the JetBrains plugin and the VS Code extension are thin front ends over it. The library is part of this workspace and is not published on crates.io yet.

For a deep dive into the system's structure, data flows, IPC contracts, and development patterns, please see our comprehensive **[Developer Documentation](./docs/README.md)**.

---

## Quality Assurance & Testing

- **Unit Tests**: The `core` logic (the crate `cfc-core`, see [`crates/cfc-core`](./crates/cfc-core/README.md)) is tested with unit tests to ensure the correctness of individual components.
- **Integration Tests**: Key application workflows are covered by integration tests that validate the interaction between the `app` and `core` layers without requiring a live UI.
- **Continuous Integration (CI)**: GitHub Actions run on every push and pull request to `main`. The Rust job (`cargo fmt --all`, `cargo clippy --workspace --all-targets`, `cargo test --workspace`) runs on Linux, macOS and Windows; the UI job runs Prettier, ESLint, the type check, the unit and IPC contract tests, the build, the bundle budgets and the Playwright end-to-end tests in Chromium and WebKit; one release build embeds the fresh bundle, and a `cargo check` with the minimum supported Rust version (1.88) keeps `rust-version` honest. A separate workflow checks the dependencies against the RustSec and npm advisory databases (`cargo audit`, `npm run audit:deps`).

---

## Building from Source

To build and run the application locally, you need [Node.js/npm](https://nodejs.org/) and the [Rust toolchain](https://www.rust-lang.org/tools/install).

1.  **Prepare the Frontend Dependencies:**
    Navigate to the `src/ui` directory and install the necessary JavaScript packages.

    ```bash
    cd src/ui
    npm install
    ```

2.  **Build the Frontend Bundle:**
    This command uses Vite to bundle the UI into `src/ui/dist`, which release builds embed into the binary.

    ```bash
    npm run build
    ```

    For development, `npm run dev` starts the Vite dev server together with a debug build of the app, which loads the UI from it (hot reload).

3.  **Run the Rust Application:**
    Navigate back to the project root and use Cargo to build and run the app. A release build serves the embedded bundle; a debug build (`cargo run`) expects the Vite dev server instead.

    ```bash
    cd ../..
    cargo run --release
    ```

4.  **Run Tests:** To run the Rust unit and integration tests, use:

    ```bash
    cargo test
    ```

The command line tool and the MCP server need none of the frontend steps: `cargo build --release -p cfc-cli` builds `target/release/cfc`, `cargo run -p cfc-cli -- --help` runs it; `cargo build --release -p cfc-mcp` builds `target/release/cfc-mcp`. (`cargo run` without `-p` starts the application.)

    The UI tests live in `src/ui` (`npm test`, `npm run test:contracts`, `npm run test:e2e`). The end-to-end tests run in Chromium and WebKit; install both once with `npx playwright install chromium webkit`, or run a single engine with `npm run test:e2e -- --project=chromium`. The suite starts its own preview server on port 4173; set `E2E_PORT` to use another port, e.g. when two checkouts run the suite at the same time.

---

## Contributing

Bug reports, ideas and pull requests are welcome. **[CONTRIBUTING.md](./CONTRIBUTING.md)** says how to build, which checks CI runs and what a pull request should bring along. A vulnerability is reported privately, not in an issue: see **[SECURITY.md](./SECURITY.md)**. Issues of the JetBrains plugin and of the VS Code extension belong to [src-dbgr/cfc-intellij](https://github.com/src-dbgr/cfc-intellij/issues) and [src-dbgr/cfc-vscode](https://github.com/src-dbgr/cfc-vscode/issues).
