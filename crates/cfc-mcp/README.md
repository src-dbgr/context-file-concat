# cfc-mcp

The MCP server of the [Context File Concatenator](https://github.com/src-dbgr/context-file-concat): lets an AI agent (Claude Code, Claude Desktop, an IDE assistant, any client of the [Model Context Protocol](https://modelcontextprotocol.io)) turn the files of a project into one document for a language model, see beforehand what such a document would hold, and count tokens.

It is [`cfc`](../cfc-cli/README.md) as a set of tools instead of a command line: the same core, the same documents, the same JSON.

| Tool           | What it does                                                                                                           |
| -------------- | ---------------------------------------------------------------------------------------------------------------------- |
| `plan`         | Which files a document would hold, which it would leave out and why, and how large it would be. Nothing is generated.  |
| `concat`       | The document: the directory tree of the project, then every selected file under its path. With a summary of the run.   |
| `count_tokens` | The tokens (`cl100k_base`) of a text.                                                                                  |

```sh
cfc-mcp --root /path/to/projects     # started by an MCP client, not by hand: it speaks JSON-RPC on stdin and stdout
```

- **Read-only.** No tool writes, changes or deletes anything.
- **A budget of tokens.** `token_budget` makes `plan` and `concat` work on the document that fits into that many tokens: the files are taken in a documented order, and what did not fit is reported (`over_budget`).
- **What has changed.** On a server started with `--git`, `changed` (and `since`, `diff`) makes `plan` and `concat` work on the files git reports as changed. For that the server runs git, read-only, in a repository inside its roots. Without `--git` it starts no process and refuses the argument.
- **Scoped.** The tools read only inside the directories given with `--root` (repeatable; default: the working directory). A path is followed step by step and refused at the first step out of them; no link is followed out of a project, nothing but regular files is opened, and no ignore rules are read from outside.
- **Bounded.** An answer larger than `--max-output` (default `4M`; the document and the list of its files count) is not returned: the call fails with the kind `output_too_large` and says how to narrow the selection.
- **Cancellable.** A request that the client cancels, and a client that goes away, end the run they started.

Set up in Claude Code:

```sh
claude mcp add cfc -- cfc-mcp
```

The full description, with the arguments of the tools, the configuration of other clients and the security model: [docs/mcp.md](https://github.com/src-dbgr/context-file-concat/blob/main/docs/mcp.md).

## Install

`cfc-mcp` comes in the same archive as `cfc`: download `cfc-<version>-<target>` for your platform from the [releases](https://github.com/src-dbgr/context-file-concat/releases/latest), unpack it and put `cfc-mcp` (`cfc-mcp.exe`) on your `PATH`, or name it by its full path in the configuration of the client. On macOS a downloaded binary is quarantined: `xattr -d com.apple.quarantine cfc-mcp`.

From source, with the [Rust toolchain](https://www.rust-lang.org/tools/install):

```sh
cargo build --release --locked -p cfc-mcp      # target/release/cfc-mcp
```

## How it is built

`cfc-mcp` holds no logic of its own. A tool reads its arguments (`src/params.rs`), lets the paths among them pass the directories the server serves (`src/roots.rs`, the boundary of the core), awaits the run of the facade of the core (`cfc_core::Concat`, its async finishers, keeping to its project) until it is done or the client does not want it any more (`src/run.rs`), and answers with the object `cfc --json` writes for the same run (`src/reply.rs`; the types are those of the library `cfc_interface`, which `cfc` answers with as well). The protocol is the official Rust SDK, [`rmcp`](https://crates.io/crates/rmcp).

MIT licensed.
