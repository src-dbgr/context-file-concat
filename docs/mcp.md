# The MCP server `cfc-mcp`

`cfc-mcp` lets an AI agent use the Context File Concatenator through the [Model Context Protocol](https://modelcontextprotocol.io) (MCP): plan a document, generate it, count tokens. It is [`cfc`](./cli.md) as a set of tools instead of a command line. Like `cfc` it is a front end of the core and holds none of its logic, so a document of the server is the document of `cfc` and of the desktop application for the same selection, and what it reports is the JSON of `cfc --json`.

It speaks MCP over standard input and output (the stdio transport). An MCP client starts it as a child process: Claude Code, Claude Desktop, an IDE assistant (the AI Assistant of the JetBrains IDEs, Cursor, ...), or anything else that speaks the protocol.

- [Starting it](#starting-it)
- [Setting it up in a client](#setting-it-up-in-a-client)
- [The tools](#the-tools)
- [Results and failures](#results-and-failures)
- [What the server reads: the security model](#what-the-server-reads-the-security-model)
- [Limits](#limits)
- [Cancellation and progress](#cancellation-and-progress)
- [What is different from `cfc`](#what-is-different-from-cfc)
- [How it is built](#how-it-is-built)

## Starting it

```text
cfc-mcp [--root <DIR>]... [--max-output <SIZE>] [--git]
```

| Option                | Meaning                                                                                                                                                                                                              |
| --------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--root <DIR>`        | A directory the tools may read. May be given several times. A relative path in a tool call is relative to the first one. Default: the working directory the server is started in.                                      |
| `--max-output <SIZE>` | The most `plan` and `concat` answer with, all of the answer counted: bytes, or with `K`, `M`, `G` (powers of 1024). Default: `4M`. See [Limits](#limits).                                                              |
| `--git`               | Let the tools run git, read-only, to tell which files have changed: the argument `changed` of `plan` and `concat`. Without it the server starts no process at all and refuses that argument (`usage`). Needs git 2.32 or newer. Read [Git, for the changed files](#git-for-the-changed-files) before switching it on. |
| `--version`, `--help` | Answered on standard output, without serving.                                                                                                                                                                        |

A root that is not a directory, and a command line that is none, end the server at once with a message on standard error (exit code 1 and 2).

Standard output carries the protocol and nothing else. What the server has to say beside it (that it could not start, that a request was cancelled) goes to standard error, where a client keeps it as a log.

The server comes in the same archive as `cfc` (`cfc-<version>-<target>`, see the [README](../README.md#command-line)); from source it is `cargo build --release --locked -p cfc-mcp`. A package manager installs it with `cfc` or as the crate `cfc-mcp`: see [Package managers](./cli.md#package-managers).

## Setting it up in a client

In every client the server is a command with arguments. Give the command by its full path unless `cfc-mcp` is on the `PATH` the client starts its servers with.

### Claude Code

```sh
# For the project in the current directory: Claude Code starts the server there,
# and the server serves its working directory.
claude mcp add cfc -- cfc-mcp

# For every project (the scope `user`), with a smaller limit for a document.
claude mcp add --scope user cfc -- cfc-mcp --max-output 400K

# For directories that are named, wherever Claude Code is started.
claude mcp add cfc -- cfc-mcp --root ~/src/app --root ~/src/library
```

Or, shared with everybody who works on a project, in `.mcp.json` at its root:

```json
{
  "mcpServers": {
    "cfc": {
      "command": "cfc-mcp",
      "args": ["--max-output", "400K"]
    }
  }
}
```

### Claude Desktop

In `claude_desktop_config.json` (Settings → Developer → Edit Config). The application does not start the server in a project directory, so name the roots, and the command by its full path:

```json
{
  "mcpServers": {
    "cfc": {
      "command": "/usr/local/bin/cfc-mcp",
      "args": ["--root", "/Users/me/src"]
    }
  }
}
```

### Any other client (stdio)

Clients that take a JSON configuration use the same shape: a name, a `command`, its `args` (the AI Assistant of the JetBrains IDEs under Settings → Tools → AI Assistant → Model Context Protocol, Cursor in `.cursor/mcp.json`, others likewise). Where a client asks for the pieces one by one:

| Field             | Value                                                                              |
| ----------------- | ---------------------------------------------------------------------------------- |
| Transport         | stdio                                                                              |
| Command           | the path of `cfc-mcp`                                                              |
| Arguments         | `--root <DIR>` for every directory to serve, optionally `--max-output <SIZE>`       |
| Working directory | only matters without `--root`: it is the directory that is served then             |
| Environment       | none is read                                                                       |

To try the server by hand, [the MCP Inspector](https://github.com/modelcontextprotocol/inspector) is a client with a window: `npx @modelcontextprotocol/inspector cfc-mcp --root .`.

## The tools

All three tools only read (`readOnlyHint`), can be repeated with the same result (`idempotentHint`), and reach nothing beyond the file system inside the roots (`openWorldHint`: false). Each has a `title`, a schema of its arguments and a schema of its result. The descriptions and the schemas a client lists are in `crates/cfc-mcp/tests/snapshots/mcp__tools.snap`, which a test compares with what the server answers.

### `plan`

Tells which files a `concat` call with the same arguments would embed, which it would leave out and why, and how large the document would be, without generating it. The scan looks at the beginning of each file, to tell text from binary; no file is read in full (unless `content_contains` is set, which searches the files). **This is what an agent calls first**: to see what is there, to check the size against what it can take, and to narrow the selection.

### `concat`

Generates the document and returns it: the directory tree of the project (of all of it, not only of the selection, unless `tree_scope` is `selection`), then every selected file under its path, in the order of the paths. Binary files are left out, `.gitignore` is respected.

### The arguments of `plan` and `concat`

Every argument is optional. An argument a tool does not know is refused (a misspelled filter would otherwise select the whole project without a word).

| Argument           | Type            | Default      | Meaning                                                                                                                                                                             |
| ------------------ | --------------- | ------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `root`             | string          | first root   | The project directory: absolute, or relative to the first root of the server. Has to lie inside a root.                                                                            |
| `include`          | array of string | everything   | Take only files these patterns match (gitignore syntax: `src/`, `*.rs`, `/docs/*.md`, `!*_test.rs`).                                                                                |
| `ignore`           | array of string | none         | Leave out what these patterns match, on top of the ignore files: neither embedded nor in the tree.                                                                                  |
| `extensions`       | array of string | any          | Take only files with one of these extensions (`rs` or `.rs`).                                                                                                                       |
| `name_contains`    | string          | -            | Take only files whose name contains the text.                                                                                                                                       |
| `content_contains` | string          | -            | Take only files whose content contains the text (plain text; reads the files).                                                                                                     |
| `case_sensitive`   | boolean         | `false`      | `name_contains` and `content_contains` tell upper case from lower case.                                                                                                             |
| `use_ignore_files` | boolean         | `true`       | Respect the `.gitignore` and `.ignore` files of the project, and those of the directories above it up to the root of its repository, as far as the server serves them (see [the security model](#what-the-server-reads-the-security-model)). With `false` everything on disk is listed, build directories included. The content of `.git` (and of `.hg`, `.svn`, `.jj`) is never listed, with either value. |
| `files`            | array of string | all          | Take only these files and the files below these directories: paths relative to `root` with `/` (the `relative_path` of a plan), or absolute paths below `root`. A named file is taken even if an ignore rule hides it. A named directory stands for the files below it that the scan lists (the ignore rules apply in it); one that is itself hidden stands for none and is reported (`skipped.reason`: `ignored`). See [docs/cli.md](./cli.md#naming-files-and-directories). A path in `.git` (or `.hg`, `.svn`, `.jj`) is not read, named or not: it is reported (`vcs_metadata`), and the rest of the document is produced. |
| `changed`          | boolean         | `false`      | Take only files that have changed, as git tells them: what differs from the last commit in the working tree (staged or not), and new files git does not ignore. Each file of the result says what became of it (`change.kind`: `added`, `modified`, `renamed` with `change.from`, `untracked`, `deleted`), and the document lists the changes after its tree. A deleted file has no content: it is reported (`skipped.reason`: `deleted`). The other filters still apply. Only on a server that was started with `--git`; the `root` has to lie in a git repository that begins inside the roots of the server. See [docs/cli.md](./cli.md#the-changed-files) and [below](#git-for-the-changed-files). |
| `since`            | string          | last commit  | With `changed`: tell the changes from this revision (a tag, a branch, a commit: `v1.2.0`, `main`, `HEAD~3`): what the work has changed since it left that revision, committed or not.                                    |
| `diff`             | boolean         | `false`      | With `changed`: show how the files have changed as well, as a unified diff in the document (after the list of the changes; the files follow as they are now). It has a part for every changed file the document embeds and for every deleted one, and a line for one that was left out. The estimate of a `plan` does not count it.                                                           |
| `max_file_size`    | integer (bytes) | 20 MiB       | Leave out files larger than this.                                                                                                                                                   |
| `format`           | string          | `plain`      | The layout of the document: `plain`, `markdown` or `xml` (see [docs/cli.md](./cli.md#cfc-concat)).                                                                                  |
| `tree`             | boolean         | `true`       | Begin the document with the directory tree.                                                                                                                                         |
| `tree_scope`       | string          | `project`; with `changed` or `token_budget`: `selection` | What the tree shows: `project` (every entry of the project, whatever is selected: as large as the project) or `selection` (only the files of the document and the directories that lead to them). Ask for `selection` when a call names a few files of a large project. |
| `tree_ignore`      | array of string | none         | Hide what these patterns match from the tree, and from the tree only.                                                                                                              |
| `prune_empty_dirs` | boolean         | `false`      | Leave directories without files out of the tree.                                                                                                                                    |
| `binary_markers`   | boolean         | `false`      | Give binary files a block with a marker instead of leaving them out.                                                                                                                |
| `absolute_paths`   | boolean         | `false`      | Head the files by their full paths instead of paths that begin with the name of the project directory.                                                                             |
| `header`           | boolean         | `false`      | Begin the document with a line that names the time of the generation. Off by default: the same project gives the same document.                                                    |

Only `concat`:

| Argument           | Type            | Default          | Meaning                                                                                                             |
| ------------------ | --------------- | ---------------- | ------------------------------------------------------------------------------------------------------------------- |
| `token_budget`     | integer (tokens) | none            | Make the document of the files that fit into this many tokens (`cl100k_base`), with everything else it holds (tree, changes, diff, header). `plan` and `concat` alike. See [A budget of tokens](#a-budget-of-tokens). |
| `count_tokens`     | boolean         | `false`          | Count the tokens of the document (`cl100k_base`) and report them in the summary. A call with `token_budget` reports them without it. |
| `max_output_bytes` | integer (bytes) | the server's limit | Refuse an answer larger than this (see [Limits](#limits)). A call can ask for less than the server allows, not for more. |

The arguments are the options of `cfc` under the names a JSON object gives them; what each of them means in detail is described in [docs/cli.md](./cli.md#cfc-concat).

### A budget of tokens

An agent knows what its context has room for, in tokens. `token_budget` makes that the measure of a call: the document holds as many of the selected files as fit into that many tokens, with everything else it would have had, and never more. It is the `--token-budget` of `cfc`, with the same rules and the same result ([docs/cli.md](./cli.md#a-budget-of-tokens)); in short:

- The selected files are offered a place in a fixed order, and each is taken if the document with it still fits (one that does not fit is passed over, and the next is tried): files named in `files` first; then the README and the manifests of the project (`package.json`, `Cargo.toml`, `pyproject.toml` and the like, on the level nearest to the root that has one); lock files, minified and generated files, snapshots, data and logs last; in between, files nearer to the root before deeper ones, smaller before larger ones, and by path.
- A file that did not fit is listed with `in_document: false` and `skipped.reason: "over_budget"`. The result has `token_budget` and `tokens` (the tokens of the document, counted, not estimated), for `concat` and for `plan`.
- The tree is that of the files in the document unless `tree_scope` says `project`. With `changed`, the list of the changes and the diff are whole and take their part first; the changed files that fit follow.
- `plan` with a budget reads the files, as it must to know which fit: it answers exactly what `concat` would, without the document.
- **Memory.** A call with a budget holds what it has read of the files it takes until the document is built, so about as much text as the budget allows (roughly 4 bytes per token: 4 MB for a million tokens), in `plan` as in `concat`. That is the price of reading every file once and of a count that is exact: a file that was read again later could have changed, and the document would no longer be the one that was counted. A call without a budget holds what it always held.
- While the files are fitted, a client that asked for progress is told so (`Fitting into the token budget: 120 of 900 files, 34 fit`), between the scan and the files of the document.
- If not even the document without a file fits, the call fails with `token_budget_too_small`; `error.tokens_needed` says what that part takes, and the hint what makes it smaller.

The budget is about the document. The output limit of the server ([Limits](#limits)) is about the answer, in bytes, and still holds: the list of the files of a large project counts against it whatever the budget.

### `count_tokens`

Counts the tokens of a text in the `cl100k_base` encoding (the tokenizer of GPT-4 and GPT-3.5; for other models the count is an estimate).

| Argument | Type   | Meaning                 |
| -------- | ------ | ----------------------- |
| `text`   | string | The text to be counted. |

To count the tokens of a document, set `count_tokens` in the `concat` call: the document need not make the way to the client and back.

## Results and failures

A result of a tool is text for the model, and an object of the JSON the front ends share (the schema with its `schema_version`, described in [docs/cli.md](./cli.md#the-json-output)) twice: as the last text block, the one line `cfc --json` writes for it (its fields in the order of the schema), and as the `structuredContent` of the result, for clients that read that (a value, whose fields have no order). Each tool declares the schema of that object (`outputSchema`), which is generated from the types the object is written from and says its shape only: what a field means is in [docs/cli.md](./cli.md#the-json-output), not repeated in a list every session begins with.

| Tool           | `content[0]` (text)                                                        | `content[1]` (text) and `structuredContent`                                                                    |
| -------------- | -------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| `plan`         | `5 files selected (75 bytes), 1 left out, about 1111 bytes (plain). A concat call with the same arguments would answer with about 3830 bytes (the document, and the list of its files twice); this server returns at most 4194304` | The object of [`cfc plan --json`](./cli.md#plan): `files`, `counts`, `estimated_bytes`, `total_bytes`.          |
| `concat`       | The document.                                                              | The object of [`cfc concat --json`](./cli.md#concat) without the document: `files`, `counts`, `bytes`, `tokens`. `document` and `output` are `null`: the document is the text before it, and nothing is written to a file. |
| `count_tokens` | `212 tokens (cl100k_base), 950 bytes`                                      | The object of [`cfc tokens --json`](./cli.md#tokens); `input` is `null`.                                        |

A file a run did not embed is in `files` with the reason (`skipped.reason`: `binary`, `too_large`, `unreadable`, `directory`, `ignored` for a named directory the scan does not list, `deleted` for a file that has changed by being deleted (with `changed`), `vcs_metadata` for a link into `.git` and for what a call names in there, and the two only this server reports, `link_out_of_project` and `special_file`, see [below](#what-the-server-reads-the-security-model)).

**A tool that fails** answers with `isError: true` and the object of a failure, as `cfc --json` writes it, as text:

```json
{ "schema_version": 1, "error": { "kind": "output_too_large", "message": "The output would be larger than the limit of 4 MiB", "path": null, "limit": 4194304 } }
```

A failure has no `structuredContent`: that is what the output schema of the tool describes, the object of a success, and a client that checks one against the other would refuse a failure for not being one. Where there is something the caller can do, a second text block says what (for `output_too_large`: narrow the selection, ask `plan` for the size; for `outside_project`: where the server reads). The kinds are those of `cfc` ([docs/cli.md](./cli.md#errors)):

| `error.kind`       | When                                                                                                                                                  |
| ------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| `usage`            | The arguments of the call cannot be read as arguments of the tool: an unknown argument, a value of the wrong type, a format nobody knows, `since` or `diff` without `changed`, `changed` on a server that was not started with `--git`. |
| `invalid_revision` | `since` names no commit of the repository, or one whose history has nothing in common with that of the working tree, or is nothing that could name a commit (it is empty, or begins with `-`).                                        |
| `git`              | `changed` could not be answered: the `root` lies in no git repository that begins inside the roots of the server and is kept there, git is not installed where the server runs or is older than 2.32, or git failed. `error.message` says which. |
| `outside_project`  | The `root` does not lie inside a root of the server (or leaves the roots on its way), or a path of `files` is not a file of the project (also: it is a link that leads out of it). `error.path` is the path as it was named. |
| `vcs_metadata`     | The `root` is a directory a version control system keeps for itself (`.git`, `.hg`, `.svn`, `.jj`), lies in one or leads into one. The server reads nothing in there, so it is no project. (A path of `files` in there does not fail the call: it is reported, `skipped.reason` `vcs_metadata`.) |
| `not_a_file`       | A path of `files` is neither a file nor a directory (a FIFO, a device). (A directory is taken: it stands for the files below it.)                     |
| `invalid_pattern`  | A pattern is not a valid glob. `error.pattern` names it.                                                                                               |
| `output_too_large` | The answer would be larger than the limit (see [Limits](#limits)). `error.limit` is the limit in bytes.                                                |
| `io`               | The project directory cannot be read: it is not there, or it is no directory.                                                                          |
| `cancelled`        | The run was cancelled. (A client that cancels a request gets no answer to it; this is what a run reports whose client went away.)                      |
| `internal`         | A failure inside the server.                                                                                                                           |

**Arguments that cannot be read are a failure of the tool** (`usage`), not an error of the protocol: that is where the protocol puts what a model can correct by itself, and where a model gets to read it. **What is no call of a tool of this server is an error of the protocol** (a JSON-RPC error, which the protocol layer answers): a tool nobody knows (`-32602`), a `tools/call` without a name, a method that is none.

## What the server reads: the security model

The paths of a tool call are written by a language model, which may have been told anything by what it has read (a file of the project, a web page, the output of another tool). The server is built so that whatever it is asked, it reads nothing but regular files inside the directories it was started with (and, for the ignore rules of the user who runs it, that user's global gitignore: below), tells nothing about what lies outside of them, and changes nothing at all.

**It only reads.** No tool writes, creates, renames or deletes anything, and none opens a connection. No tool starts a process either, unless the server was started with `--git`: then a call that asks for it makes the server run git, to tell which files have changed ([below](#git-for-the-changed-files)). There is no output file: `concat` returns the document. (The core the tools are made of reads the file system and never writes to it, by construction: see [Architecture](./architecture.md).)

**It reads only inside its roots.** The roots are the directories given with `--root` (or the working directory), resolved by the file system when the server starts. For every call, the `root` (relative: to the first root) and every path of `files` are judged by one rule, a boundary around the roots (`cfc_core::Boundary`):

1. **A path is followed step by step**, name by name, links included, and **the first step out of the roots refuses it** (`outside_project`). Nothing beyond that step is looked at. A path that leaves the roots is refused even if it would come back: `../elsewhere/../project` is not a spelling of `project`. (If it were, the answer would tell whether `elsewhere` exists, for any path of the disk.)
2. **A path outside the roots gets one answer, whether it exists or not.** That follows from the first point: what lies outside is not asked. The one thing looked at beside the way from the top of the file system down to a root is the single entry a name names there, because the usual spelling of a directory may differ from the one the file system resolves it to: it may lead through a link (`/tmp` on macOS, a home directory on another volume), which is followed under the same rule, or be another name of the same entry (another case on a file system that does not tell the cases apart, the short `RUNNER~1` Windows keeps for a long name). An entry that is neither is outside, like one that is not there.
3. **A path on a file system nobody serves is refused as it is written.** On Windows a path names its drive or its share: one that names a share of another machine (`\\host\share\...`), a device, or a drive no root is on, is outside before anything is done with it. The server connects to nothing a call names.
4. What the run works on afterwards is the path as it was resolved on the way, every link followed and every name as the disk spells it, not the one that was named. For `files` the core then checks that each is a path of the project (`root` followed by names, nothing behind a linked directory).

**A run keeps to its project.** That is a rule of the core (`Concat::keep_to_project`), which the server switches on for every call. A run that keeps to its project opens nothing but regular files inside the project directory:

- **No link out of the project.** A scan never follows a link to a directory. A link to a *file* is different: its content is that of the file it leads to, and `cfc` (unless it is run with `--keep-to-project`, which is this rule for the command line: [docs/cli.md](./cli.md#keeping-to-the-project)) and the application embed it, wherever it is. The server does not. A link that leads out of the project directory (judged by the same boundary, around the project) is **not read at all**: not to tell text from binary, not by `content_contains` (a search would otherwise be a way to read it bit by bit), not for the document. It is listed in `files` with `in_document: false` and `skipped.reason: "link_out_of_project"`, so that the model sees that something was left aside, and naming it in `files` fails the call with `outside_project`. That is the answer whether the target exists or not. Links that stay inside the project are files of the project as before.
- **Nothing a version control system keeps for itself, also where a call names it.** No scan lists `.git`, `.hg`, `.svn` or `.jj` (at any depth; the `.git` file of a worktree or a submodule as well). `cfc` still embeds a file in there that is named (`cfc . --file .git/config`): whoever types that means it. The names of a tool call are written by a model, and a model can be told by what it has read (a page, an issue, a file of the project) to name `.git/config`, which often holds a token in the address of a remote; for a client without file access of its own this server is the only way to the disk. So a run of the server **does not read** a path of `files` that names such an entry or anything inside it, a file or a directory, in any case of the letters (`.GIT/config`), and it does not follow a link that leads there, named or found by the scan (`notes.txt -> .git/config`). The call does not fail: the entry is listed in `files` with `in_document: false`, `size: null` and `skipped.reason: "vcs_metadata"`, and the rest of the document is produced as usual. Nothing of the entry is opened: not to tell text from binary, not by `content_contains`, not for the document. A path that is named is judged by its names alone, so the answer is the same whether it exists or not. This is the only content the server refuses by its name: `.env` and every other file is embedded if it is named, as before (see "What a root holds" below).
- **And not as the project of a call.** The rule about the entries of a project would be of no use if the project could be `.git` itself (`root: ".git"`, `files: ["config"]`). A `root` that is such a directory, lies in one or leads into one fails the call with `vcs_metadata`: `.git`, `.GIT`, `.git/info`, a link `gdir -> .git`, `gdir/info`. It is judged by its names as they are written and by the path as the file system resolves it, which is also what replaces the short name Windows keeps for a long one (`GIT~1`) by the name on disk; a `root` in there that does not exist gets the same answer as one that does, so the answer is no way to learn what is in there. For the same reason the server does not start on a `--root` that lies in such a directory.
- **Nothing that is no file.** A FIFO, a socket or a device (or a link to one) can hold whoever opens it for as long as it likes, a FIFO nobody writes to forever. The server opens none: such an entry is listed with `skipped.reason: "special_file"`, and naming it in `files` fails the call with `not_a_file`.
- **No rule of a project through a link that leads out.** With `use_ignore_files` the `.gitignore` and `.ignore` files *inside the project* decide what is listed, each of them only if it is a regular file of the project (or a link to one): an ignore file that is a link out of the project is not read, so its lines hide nothing and tell nothing. `.git/info/exclude` decides as well where the repository keeps it in its working tree: a regular file `exclude` in a directory `info` in a directory `.git`, none of them a link (or, on Windows, a junction), for a repository that begins at the project, inside it, or above it inside the roots. A link on that way is not followed, wherever it leads, and neither is the `.git` file of a worktree or a submodule, which names a directory elsewhere: what only such a file would have hidden is listed; hide it with `ignore`.
- **The global gitignore of the user who runs the server decides, as it does for `cfc`.** What that user hides everywhere (`.env`, the files of an editor) is not listed and not embedded unless a call names it, in a project somebody else prepared as in any other: without it the server would hand a model exactly the files its user has said are to stay out of everything. This is the one file outside the roots the server reads, and it reads it as ignore rules only: a rule hides an entry, it never lists or opens one. The file is the user's, and neither a project nor a call has a say in where it is: its place is taken from the configuration of the user alone, read as a file and without running git (`core.excludesFile` in `~/.gitconfig`, else in `$XDG_CONFIG_HOME/git/config`, else `$XDG_CONFIG_HOME/git/ignore`; `~/.config` where the variable is not set), never from the configuration of a repository (`.git/config`), and only as an absolute path (one that is not would be looked for in the directory the server runs in, which may be a served project; a server whose environment names the home directory or `XDG_CONFIG_HOME` by a path that is not absolute has no global gitignore, as the configuration itself would be looked for there). A pattern of a project that takes back (`!.env`) decides before it, as for git; `ignore` is what no file takes back. What a call can learn from it is under "What this does not cover" below. The server finds the file through its environment (`HOME`, `XDG_CONFIG_HOME`; `USERPROFILE` on Windows): a client that starts the server with an emptied environment gets a server without these rules.
- **The ignore files above a project, as far as the roots reach.** Git applies the ignore files of every directory from the root of a repository down, so for a `root` below the root of its repository (`repo/backend`) the `.gitignore` and `.ignore` files of the directories above it decide as well: `.env` in `repo/.gitignore` hides `repo/backend/.env`. The server reads them going up from the project, as long as the directory lies **inside a root of the server** and up to the root of the repository (a directory with a `.git` entry), each of them only if it is a regular file inside the roots or a link to one. They are files a call could read anyway, by naming the directory as its `root`. **Nothing outside the roots is looked at**, not even to learn whether a repository begins there: what a call lists must not depend on what lies out there (it would tell what a file out there says, pattern by pattern). So if the server serves `repo/backend` alone, `repo/.gitignore` is not read and `repo/backend/.env` is listed; serve the repository to have its rules. And where no repository begins inside the roots, the ignore files of every served directory above the project decide, as if the repository began further up: the server cannot know, and hides rather than shows.

If the ignore files above a project hide every entry of it, the answer is empty and says why: `warnings` of the result names the file (`kind`: `ignored_from_above`), for `plan` as for `concat`. Nothing in the project would tell.

The boundary for the files of a run is the *project* of the call, not the roots: a link from one served project into another is left aside as well. What the server embeds, searches and lists for a call is what lies in that project; beside it, it reads the ignore files above the project that lie inside the roots and the global gitignore of its user, and nothing else.

### Git, for the changed files

Which files have changed is something only git can tell, and to ask it the server has to run it: the one process a tool of this server can start. That is **off unless the server is started with `--git`**. Without the option a call with `changed` fails (`usage`) and says what it would take; the server instructions tell the model which kind of server it talks to. Whoever sets the server up decides, knowing the directories it serves.

With `--git`, a call with `changed`, and no other, makes the server run the program `git` it finds on its `PATH` (2.32 or newer: the git of Debian 12 and of Ubuntu 22.04 and later will do), in the project directory of the call. What bounds that:

- **What is run is fixed.** `git version`, `git config` (which filters and which transports the repository configures), `git rev-parse` (the commit a revision names), `git diff` (what differs from it; once more for the diff, when a document with one is built), `git ls-files` (the files git has not been told about), and, only where binary files are listed whose time stamp may be all that has changed, `git hash-object` (what they would be recorded as now). No shell is involved, and the arguments are the server's own words. The one text of a call that reaches git is `since`: it is refused if it begins with `-`, follows `--end-of-options`, and is handed on only as the commit git has resolved it to. A model cannot make git do anything else, write a file or name a path: `--output=...` as a revision is a revision that does not exist (`invalid_revision`).
- **Nothing is written.** The commands are ones that read. `git diff` by itself would bring the index of the repository up to date for files whose time stamp has changed and whose content has not, and write it; it is told not to (`diff.autoRefreshIndex=false`), and a file it then lists although nothing in it differs is left out of the answer. The working tree and the repository are after the call what they were before.
- **Nothing the repository names is run.** A repository can name programs for git to run. Hooks are switched off (`core.hooksPath`), and so are the file system monitor, external diffs, text conversions and the pager; there is no prompt, and no submodule is entered. **Filters** (`filter.<name>.clean` and `.process`, which `.gitattributes` assigns to files and which git would run to compare a file with what it has recorded; git-lfs is one) are switched off one by one: the server asks git which filters the repository configures and overrides each by name, which is what keeps them from running, with every git. (A git that can be told so, 2.40 and newer, is also made to read the attributes of files from the empty tree instead of the working tree, so that no file is assigned a filter in the first place.) A file that a filter would have changed is compared as it is on disk (a file kept by git-lfs is compared with the pointer git has recorded for it, and so shows as changed). A repository with a filter whose name cannot be written as a setting is not asked (`git`).
- **Nothing is fetched.** A repository can say that what it lacks is to be fetched, and can name a program as the place to fetch from. Every transport git knows is refused by name (`protocol.<name>.allow=never` for each, on the command line, which outranks what the repository says about it), and every other is refused as well, including one the repository allows for itself: a transport is a program (`git-remote-<name>`, whatever is found under that name), so the server asks git which transports the repository says anything about, together with the filters, and refuses each of them by name. Git can fetch from nowhere, whatever its version. A git that knows `GIT_NO_LAZY_FETCH` (2.45, and the later maintenance releases of older versions) does not even try.
- **Git 2.32 or newer.** An older git cannot be told to read no configuration of the user, and is refused (`git`).
- **Only a repository inside the roots.** Git, left alone, looks for a repository in every directory above the project. The server does not let it: it finds the repository itself, going up from the project only through directories it serves, and git is kept from searching above the one it found. A project whose repository begins above the roots has, as far as the server can tell, none (`git`), like one that lies in no repository: the answer does not say which. Serve the repository to ask about its changes.
- **Only a repository that is kept there, and its own working tree.** The `.git` of the project has to be a directory. Where it is the file of a worktree or a submodule, the repository is kept in another place, possibly outside the roots, and the server does not follow it there (`git`). And the working tree git compares is the directory of the repository, whatever the repository names as its working tree (`core.worktree`).
- **No rules and no configuration from outside.** Git reads neither the configuration of the user who runs the server nor that of the system, no global ignore file and no global attributes; of the ignore rules only the `.gitignore` files of the working tree decide which new files git lists. (The scan of the call then decides about every file again, by the rules described above.) One consequence: a repository that git accepts only because the user's configuration says so (`safe.directory`, for a repository that belongs to another user) is refused. That refusal is git's own and as old as the git that runs: the check of who a repository belongs to came with 2.35.2, and the one that keeps a directory of the project that merely looks like a repository from being taken for one (`safe.bareRepository`) with 2.38. An older git has neither. Nothing in this list depends on them: what the server switches off, it switches off itself, with every git from 2.32 on.
- **What is no file does not fail the call.** Git gives up on a comparison where a FIFO, a socket or a device lies in the place of a file it tracks. The server then leaves those entries out of what git compares and lists them as `modified`; the scan reports each as `special_file`, unopened, like any other.
- **What git reports is checked again.** A name git writes becomes a path of the project only if it is made of plain names below it, and a file is read by the scan and the generation of the call, under every rule above: git tells which files are of interest, it does not make the server read one.
- **The diff is bounded.** It is read while git writes it; the parts of files the document does not show it for are dropped as they come, and as soon as what is kept outweighs the limit of the answer, git is ended and the call fails (`output_too_large`). A `plan` fetches no diff, and its estimate does not count one.

The diff is the one thing of such a call that the server does not read itself: git writes it, from the objects of the repository and the files of the working tree. It holds lines of files of the project, as the document does, including lines that are gone from the working tree and still in the history since the revision: `since` reaches back as far as the caller names. That is what a diff is; a repository whose history holds what must not reach a model is one to serve without `--git`.

**What this does not cover.** The configuration *inside* the repository (`.git/config`) is followed by git wherever this list does not say otherwise: it can name further object stores (`objects/info/alternates`) and include further files of configuration, from anywhere on the disk. Whoever can write into `.git` can therefore make git read elsewhere; git's own guard against repositories of other users stays in place, and the server gives nobody the right to write. The list above is what was found and closed, tested each with a repository that names a program and a check that the program did not run; it is no proof that git has no other way to be told to run one. Where a served directory may hold a repository that somebody else has prepared (an unpacked archive with a `.git` in it, a directory an agent can write into), do not start the server with `--git`.

All of this is tested in the core and through the server (`crates/cfc-core/src/boundary.rs`, `confinement.rs`, `ignore_files.rs`, `git/tests.rs`; `crates/cfc-mcp/tests/mcp.rs`): `..`, absolute paths, out and back in by way of something that exists and something that does not, a root that is a link, a linked directory, a linked file (named and not named, searched, to nothing), a linked ignore file, a FIFO, the ignore files above a project inside and outside the roots, the global gitignore of the user and a repository that names another, an exclude file in its place and as a link, a named `.git/config`, a named `.git`, the `.git` file of a worktree, a link to `.git/config`, a `root` that is `.git`, in another case, inside it, not there, or a link to it, with `files` and with `content_contains`, a server started on `.git`, and for `changed`: a revision that would be an option, a repository above the roots, a worktree, a repository that names a hook, a filter, another working tree or a program to fetch from (each with a check that nothing was run and the index is as it was), and a server started without `--git`.

**What this does not cover.**

- **A project that is changed while it is read.** The checks say where a path leads when the server looks at it. Somebody who can write to a served directory can replace a file by a link between the scan and the read. Whoever can do that can usually read the target without the server; where that is not so (an agent that may write into a directory but must not read beside it), do not rely on the server alone.
- **Hard links.** A hard link to a file outside the roots is a file inside them, to the server as to every other program. The same goes for the rule about `.git`: it is a rule about names, of a path and of what a symbolic link leads to. A hard link to `.git/config` under another name (`notes.txt`) is a file of that name and nothing else, with nothing about it that says where its content also lives; the server lists and reads it like any file. Making one takes the right to write into the project, which the server gives nobody (it is read-only); whoever has that right by other means can copy the file as well.
- **What a root holds.** Everything inside a root can be read by a tool call: `.env` files, keys. No scan lists what a version control system keeps for itself (`.git`, with the credentials a `.git/config` may hold in the addresses of its remotes; `.hg`, `.svn`, `.jj`), whatever `use_ignore_files` says, and the server does not read it for a call that names it either (above). That is one name the server knows; it has no list of files that are sensitive. A `.env`, a key, a dump are read if a call names them, and listed unless an ignore rule hides them. Serve directories whose content may reach the model, not a home directory.
- **What the global gitignore of the user hides.** A file of a project that the global gitignore hides is not listed, so a model that knows a file is there (the project names it elsewhere, or a call with `use_ignore_files: false` lists it) can tell that a pattern of that file matches its name. That is all it tells: which of the names inside the roots the user hides, nothing of the file's text beyond that, and nothing else about the disk. The exclude file tells the same about itself, and is a file inside the roots.
- **The paths themselves.** The answers of the server name absolute paths (`root`, `files[].path`), and its instructions name the roots, so the model learns where a project lies on the disk.

**What it costs.** A call scans a directory and reads files; it can take long on a large tree, and it is the client that decides how often it is made. A call can be cancelled (below), an answer is bounded (below), and a request line is bounded by the protocol layer (16 MiB).

## Limits

An answer that is too large is of no use to an agent: it does not fit into its context, or it is cut somewhere by the client. So the server returns no answer of `plan` or `concat` larger than `--max-output` (default `4M`), and a `concat` call can ask for less (`max_output_bytes`).

**What the limit covers** is everything such a result holds, in bytes: the first text (the document, or the summary of a plan), the object of the JSON as the second text, and the same object again as `structuredContent`. So a document counts once and the list of its files twice. (Not counted: what the protocol puts around them, such as the escaping of a text inside a JSON string.) An answer beyond the limit **fails** with `output_too_large` instead of being cut; the hint that follows says to narrow the selection and to ask `plan` for the size. That holds for a document that is too large, and equally for a project of very many files whose list is: a `concat` of thousands of files that are not embedded has an empty document and a long answer. Failures, and the answer of `count_tokens` (a few numbers), are not subject to the limit.

`plan` is how an agent stays below the limit. `estimated_bytes` is what the document alone would weigh (slightly on the high side); the summary of a plan (its first text) says what the `concat` of the same call would answer with, all of it, the list of the files included, next to what the server returns, and says to narrow the selection first if that is more. The number is an estimate: the document as `estimated_bytes` has it, and for the list of the files the size of the plan's own list. The list of a large project has to be narrowed (`include`, `extensions`, `ignore`) to be returned at all.

The default is generous: 4 MiB of text are about a million tokens. Clients have limits of their own, usually far lower, and cut or refuse what exceeds them (Claude Code: `MAX_MCP_OUTPUT_TOKENS`, 25,000 tokens unless it is set). Set `--max-output` to what the client and the model take, so that the server refuses with a hint where the client would cut without one.

## Cancellation and progress

**A request that the client cancels** (`notifications/cancelled`) ends the run it started: the scan at its next entry, a content search at its next file, the generation between two files, a token count within milliseconds. As the protocol asks, the request gets no answer then. The server notes the cancellation on standard error (`cfc-mcp: concat (request 7) was cancelled`).

**A client that goes away** takes its runs with it. The end of the server's input is the end of its client: every run that is still going is cancelled at once, and the server exits when they have ended (it waits a few seconds at most for work that does not notice, such as a read from a network drive that hangs). To try the server by hand with a pipe, keep its input open until the answers have arrived (`scripts/check-cfc-mcp.sh` does).

Both are the cancellation of the core (`CancellationToken`), reached through its async facade: a call awaits `Concat::run_async` or `plan_async`, and a call whose future is dropped cancels its blocking work as well.

**Progress.** A request that carries a `progressToken` (in `_meta`) is sent `notifications/progress` while its run goes on: at most four per second, and none after its answer. `progress` counts the entries the scan has visited, then the files of the document on top of them; `total` is known once the document is being built; `message` says which it is (`Scanning: 1200 entries`, `File 14 of 80: project/src/main.rs`); a call with `token_budget` reports the fitting of its files in between, counted on in the same way (`Fitting into the token budget: 120 of 900 files, 34 fit`). A run that is over before the first report would be due may report once or not at all.

## What is different from `cfc`

| `cfc`                                                                 | `cfc-mcp`                                                                                             |
| --------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| Writes the document to standard output or to a file (`-o`).           | Returns the document. Writes nothing.                                                                  |
| Reads any directory it is given.                                      | Reads inside its roots only.                                                                           |
| A link to a file is read wherever it leads.                           | A link that leads out of the project is not read (`link_out_of_project`).                              |
| A FIFO or a device in the project is opened like a file.              | What is no file is not opened (`special_file`).                                                        |
| The ignore files are those git reads, the user's global ones included, and those above the project up to the root of its repository. | The `.gitignore` and `.ignore` files inside the project, and above it inside the roots of the server, none through a link out of them; `.git/info/exclude` where it is a regular file in the `.git` directory of a repository inside the roots; and the global gitignore of the user. |
| The document begins with a header that names the time (`--no-header`). | No header unless `header` is set: the same call gives the same document.                               |
| No limit on the document unless `--max-output` is given.              | Always a limit, on the whole answer (`--max-output` of the server, default `4M`).                      |
| `--files-from`, `--timestamp`, `--include-document`, `--progress`.     | `files` takes the list; the document is always returned; progress is that of the protocol.             |
| `--changed` asks git about the repository `ROOT` lies in, wherever it begins, with the configuration of the user and the filters of the repository. | `changed` only on a server started with `--git`; git is asked only about a repository that begins inside the roots and is kept there, without the configuration and the ignore rules of the user, and runs no filter. |
| A failure is an exit code and, with `--json`, an error object.        | A failure is a result with `isError` and the same error object.                                        |

Everything else is the same, because it is the same code: the scan, the selection, the formats, the report, the token count, the JSON.

## How it is built

`crates/cfc-mcp` is a binary of a few modules, none of which knows anything about files:

| Module          | What it does                                                                                                                                                                                                 |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `main.rs`       | The command line, the runtime, the start of the server.                                                                                                                                                      |
| `connection.rs` | Standard input and output as the transport, and the moment the client closes its end.                                                                                                                        |
| `server.rs`     | The tools: arguments in, the facade in the middle, a result out.                                                                                                                                             |
| `params.rs`     | The arguments of the tools with their descriptions, and how they become the options of a run (`cfc_interface::options::RunOptions`).                                                                          |
| `roots.rs`      | Which paths a call may name: the boundary of the core around the directories the server serves.                                                                                                              |
| `run.rs`        | Awaits the work of the core until it is done or the client does not want it any more, passes on its progress, and does what takes time without awaiting anything off the runtime.                            |
| `progress.rs`   | The reports of the core as the updates a client is sent, throttled.                                                                                                                                          |
| `schema.rs`     | The schemas a client lists: of the arguments (with their descriptions, said plainly) and of the results (their shape only).                                                                                  |
| `reply.rs`      | Results and failures as results of a tool call, and the one rule for the limit.                                                                                                                              |

What it shares with `cfc` is the library `cfc_interface` (`crates/cfc-interface`), which knows no front end: the options of a run and how they become a run of the facade (`options`), the objects of the JSON, their schemas, and how a report or a plan becomes one of them (`json`), the kinds of failure (`error`), the sentence that sums up a result (`summary`). What it needs of the core beyond what `cfc` uses is in the core: the async finishers of the facade (the feature `tokio`), the boundary (`Boundary`), and the run that keeps to its project, which is also what keeps git where the server reads (`Concat::changed`, the feature `git`).

The protocol is the official Rust SDK, [`rmcp`](https://crates.io/crates/rmcp), with the features the server names and none of its defaults. The server answers the protocol versions the SDK knows; the tests speak `2025-06-18`.

The tests (`crates/cfc-mcp/tests/mcp.rs`) start the binary and talk to it as a client does: the handshake, the list of the tools (compared with a committed snapshot), every tool against the facade of the core for the same options, every way out of the roots, the limit, arguments that cannot be read, progress, a cancellation, a client that goes away, a FIFO. That a run which is cancelled in the middle reads no further is tested where it can be held in the middle (`src/run.rs`). `scripts/check-cfc-mcp.sh` is the smoke test CI runs against the packed release binaries.
