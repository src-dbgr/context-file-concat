# The command line tool `cfc`

`cfc` is the Context File Concatenator without its window: it concatenates the files of a project into one document for a language model, tells beforehand what such a run would do, and counts tokens. It is made for three kinds of callers:

- **people** at a shell: the document on standard output or in a file, a summary on standard error;
- **scripts and CI**: exit codes that tell the failures apart, output that pipes;
- **tools** that run it as a process (an editor plugin, a script of an agent): `--json` puts everything a caller wants to know into one JSON object with a versioned schema. (For an AI agent that speaks the Model Context Protocol there is a server of its own, [`cfc-mcp`](./mcp.md), with the same JSON.)

The tool holds no logic of its own. It reads its arguments, hands them to the facade of the core (`cfc_core::Concat`, see [`crates/cfc-core`](../crates/cfc-core/README.md)) and writes what comes back; which files are taken, how they are decoded and what a document looks like is decided by the core, for the tool exactly as for the desktop application.

- [Install](#install), with the [package managers](#package-managers)
- [Commands](#commands)
- [Streams](#streams)
- [Exit codes](#exit-codes)
- [The JSON output](#the-json-output) and its [stability](#stability)
- [Progress](#progress)
- [The output file](#the-output-file)
- [Signals and a closed pipe](#signals-and-a-closed-pipe)
- [For tools that run `cfc`](#for-tools-that-run-cfc)
- [For editor integrations: untrusted projects](#for-editor-integrations-untrusted-projects)

## Install

`cfc` is released together with the MCP server [`cfc-mcp`](./mcp.md): one archive for a platform, `cfc-<version>-<target>.tar.gz` (`.zip` for Windows), holds both. The targets are `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl` (linked statically, runs on any distribution), `x86_64-unknown-linux-gnu` and `x86_64-pc-windows-msvc`.

- **Download.** Take the archive for your platform from the [releases](https://github.com/src-dbgr/context-file-concat/releases/latest), unpack it and put `cfc` and `cfc-mcp` on your `PATH`. `SHA256SUMS` on the same page holds the checksums (`sha256sum -c SHA256SUMS --ignore-missing`). On macOS a downloaded binary is quarantined: `xattr -d com.apple.quarantine cfc cfc-mcp`.
- **From source**, with the [Rust toolchain](https://www.rust-lang.org/tools/install) and nothing else: `cargo build --release --locked -p cfc-cli` (and `-p cfc-mcp`); the binaries are in `target/release`.
- **With a package manager**, below.

### Package managers

**`cargo binstall`** ([cargo-binstall](https://github.com/cargo-bins/cargo-binstall)) installs the binaries of a release into `~/.cargo/bin` without compiling them:

```sh
cargo binstall --git https://github.com/src-dbgr/context-file-concat cfc-cli    # cfc
cargo binstall --git https://github.com/src-dbgr/context-file-concat cfc-mcp    # cfc-mcp
```

The crates are not on crates.io, hence `--git`: binstall reads the manifest of the crate on the default branch of the repository, which says where the archives are (the tag of 0.7.0 does not say it yet, its archives are found all the same), and fetches the archive of the version that manifest names. Where there is no archive for that (a platform no release is built for, such as Linux on ARM, or the time between a new version on the branch and its release) it offers to build from source, which is what `cargo install --git` does.

Once set up, **Homebrew** (macOS on Apple Silicon and Intel, Linux on x86_64) and **winget** (Windows on x86_64) each install both binaries:

```sh
brew install src-dbgr/tap/cfc
winget install src-dbgr.cfc
```

> **Not set up yet.** Neither command works today: the first needs the tap `src-dbgr/homebrew-tap`, which does not exist yet, the second a package winget has accepted, which has not been handed in yet. Until this note is gone, use one of the other ways.

How a release reaches them, with nothing done by hand:

- **`cargo binstall`** reads `[package.metadata.binstall]` in the manifests of `cfc-cli` and `cfc-mcp`: the name of the archive and the place of a binary in it. A release has nothing to do for it, the version is that of the manifest (a release whose tag is another version fails before it builds). The name of an archive and what it holds are decided by `scripts/package-cfc.sh` alone; CI packs the archive of every target with it and holds the metadata against each (`scripts/check-binstall-metadata.sh`), and so does the release with the archives it publishes.
- **Homebrew** reads `Formula/cfc.rb` in the tap, with the checksums of the three archives it installs from. A release writes the formula anew from its version and its `SHA256SUMS` (`scripts/homebrew-formula.sh`) and pushes it to the tap, unless the tap has a newer version already.
- **winget** reads the manifest of the version in [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs). A release writes the manifest of its version from its `SHA256SUMS` (`scripts/winget-manifest.sh`) and opens a pull request with it there, unless winget has the version or a pull request for it is open already; the version can be installed once the maintainers of winget have merged it.

The last two are the jobs of [`.github/workflows/package-managers.yml`](../.github/workflows/package-managers.yml), which runs after a release is published. A prerelease reaches neither. CI writes the formula and the manifest for archives it packed itself and holds them against these: the downloads, the checksums, the files they name (`scripts/check-package-managers.sh`).

## Commands

```text
cfc [concat] <ROOT> [OPTIONS]     generate the document
cfc plan     <ROOT> [OPTIONS]     what a run would embed and how large it would be
cfc tokens   [FILE]               the tokens of a file or of standard input
cfc version                       the version, and with --json what this cfc can do
```

`cfc <ROOT>` is `cfc concat <ROOT>`: a command line whose first argument (after `--json`, `--quiet` and `--progress`, which every command takes in any place) is not the name of a command is one of `concat`. A project in a directory called `plan`, `tokens` or `version` is `cfc ./plan` or `cfc concat plan`.

`cfc --help`, `cfc <command> --help` and `cfc --version` say the rest.

### `cfc concat`

Scans `ROOT` the way git sees it (`.gitignore`, `.ignore`, `.git/info/exclude` and the global gitignore are respected), selects every text file that passes the filters and writes the document: a header, the directory tree of the project, and the files in the order of their paths.

"The way git sees it" holds for a `ROOT` below the root of its repository as well: git applies the ignore files of every directory from the root of a repository down, so the `.gitignore` and `.ignore` files of the directories above `ROOT`, and the `.git/info/exclude` of the repository, decide about the files of `ROOT` too. With `.env` and `*.pem` in `repo/.gitignore`, `cfc repo/backend` leaves `repo/backend/.env` out, as `cfc repo` does. The repository is the nearest directory above `ROOT` that has a `.git` entry (a directory, or the file of a worktree or a submodule); no ignore file above it is read, and a `ROOT` in no repository has no rules above it. The exclude file of a repository is read from where git keeps it, whether the repository begins above `ROOT`, at `ROOT` or inside it: `.git/info/exclude`, for a linked worktree the `info/exclude` of the repository it belongs to, for a submodule that of its own directory below `.git/modules`. So `cfc repo` and `cfc repo/backend` list the same files of `backend`. The files decide in the order git has: the ignore files of the directories, then the exclude file, then the global gitignore, so a pattern of the repository that takes something back (`!keep.log`) wins over the global gitignore, whichever directory `ROOT` is. What is not as for git: an anchored pattern of the global gitignore (`/build`) does not apply (unanchored ones, `*.log` or `.DS_Store`, do); `GIT_DIR`, `GIT_COMMON_DIR` and a `core.excludesFile` in the configuration of the repository are not asked; a run goes on into a repository inside `ROOT` (a submodule) with the rules of the directories above it; and the exclude file of a linked worktree or a submodule inside `ROOT` (a `.git` file, not a `.git` directory) is not certain to take back what the global gitignore hides (every other `!` pattern is). These files decide about what lies in `ROOT`, not about `ROOT`: `cfc node_modules/some-package` scans the directory you name, also where the repository ignores it. `--no-ignore-files` switches them off with the others. Where the files above `ROOT` hide every entry of it, so that there is nothing to embed (a home directory that keeps its dotfiles in git, with `*` in its `.gitignore`, does that to every project below it), the run says which file it was: a line on standard error, and `ignored_from_above` in the `warnings` of the JSON.

What a version control system keeps for itself is no part of a project and is never listed, not in the tree and not among the files: `.git` (the directory, or the file a worktree or a submodule has in its place), `.hg`, `.svn` and `.jj`, at any depth. That is no ignore rule: it holds with `--no-ignore-files` as well, and no pattern takes such an entry back. (`.git/config` names the remotes of a repository, with the credentials somebody wrote into their addresses.) A symbolic link that leads into such a directory (`notes.txt -> .git/config`) is the same content under another name: a scan does not list it either, and the result says so (`skipped.reason`: `vcs_metadata`). A file in there that is wanted all the same is named, by its own name or by that of a link to it: `--file .git/config` (unless the run keeps to its project, [below](#keeping-to-the-project)).

```sh
cfc path/to/project > project.txt                 # plain text, to standard output
cfc path/to/project -o project.md -f markdown     # Markdown, into a file
cfc . --ext rs --ext toml --ignore 'tests/' --tokens -o context.txt
cfc . --grep TODO --no-tree --no-header | pbcopy
```

Where the document goes:

| Option               | The document                                                                                         |
| -------------------- | ---------------------------------------------------------------------------------------------------- |
| (none), `-o -`       | standard output                                                                                      |
| `-o, --output FILE`  | the file, which is replaced only by a complete document (see [The output file](#the-output-file))      |
| `--json`             | nowhere, unless `-o FILE` or `--include-document` is given; standard output carries the JSON         |
| `--include-document` | the field `document` of the JSON (needs `--json`, excludes `-o`)                                     |

What it is made of (shared with `cfc plan`, so that a plan is the plan of exactly that run):

| Option                   | Meaning                                                                                                        |
| ------------------------ | -------------------------------------------------------------------------------------------------------------- |
| `-f, --format FORMAT`    | `plain` (default; the layout of the desktop application), `markdown` or `xml`                                   |
| `--ignore PATTERN`       | ignore what the pattern matches (gitignore syntax), on top of the ignore files: not embedded, not in the tree   |
| `--no-ignore-files`      | do not respect `.gitignore` and `.ignore` files: build directories and the like are listed (`.git` is not, see above) |
| `--keep-to-project`      | read nothing but regular files inside `ROOT`, for a project that is not trusted: no link out of it, no FIFO or device, nothing of `.git` even if it is named, no ignore file read through a link that leads out (the global gitignore of the user applies, as ever), and `--changed` without the filters of the repository ([below](#keeping-to-the-project)) |
| `--include PATTERN`      | embed only files the patterns match (gitignore syntax, read as "take"); the tree still shows the project (unless `--tree selection`) |
| `--file PATH`            | embed only this file, or the files below this directory: a path of the project relative to `ROOT` (or absolute, below it). A file is taken as named even if the scan does not list it; a directory stands for the files the scan lists below it ([below](#naming-files-and-directories)) |
| `--files-from FILE`      | embed only the files and directories `FILE` names, one path per line (`-`: standard input); with `-0`, `--null` the paths end with a NUL byte instead. Adds to `--file` |
| `--changed`              | embed only files that have changed, as git tells them: what differs from the last commit in the working tree, staged or not, and the files git has not been told about and does not ignore ([below](#the-changed-files)) |
| `--since REVISION`       | with `--changed`: tell the changes from this revision (a tag, a branch, a commit) instead of the last commit    |
| `--diff`                 | with `--changed`: show how the files have changed as well, as a unified diff in the document                    |
| `--ext EXTENSION`        | embed only files with this extension (`rs` or `.rs`)                                                            |
| `--name TEXT`            | embed only files whose name contains the text                                                                   |
| `--grep TEXT`            | embed only files whose content contains the text                                                                |
| `--case-sensitive`       | `--name` and `--grep` tell upper case from lower case                                                           |
| `--max-file-size SIZE`   | leave out files larger than this (default: 20 MiB)                                                              |
| `--binary-markers`       | give binary files a block with a marker instead of leaving them out                                             |
| `--no-tree`              | no directory tree                                                                                               |
| `--tree SCOPE`           | what the directory tree shows: `project` (every entry of the project, whatever is selected) or `selection` (the files of the document and the directories that lead to them). Default: `project`; with `--changed` or `--token-budget`: `selection` |
| `--tree-ignore PATTERN`  | hide what the pattern matches from the tree, and from the tree only                                             |
| `--prune-empty-dirs`     | leave directories without files out of the tree                                                                 |
| `--absolute`             | head the files by their full paths instead of paths that begin with the name of the project (either way with the separators of the platform, see [Path separators](#path-separators)) |
| `--no-header`            | no header: nothing in the document depends on the time                                                          |
| `--timestamp TEXT`       | the time the header names (default: now, in UTC); with it a document is reproducible                            |
| `--max-output SIZE`      | give up if the document would be larger (exit code 3)                                                           |
| `--token-budget TOKENS`  | make the document of the files that fit into this many tokens (`cl100k_base`), header, tree and changes included; what does not fit is left out and reported (`over_budget`). See [A budget of tokens](#a-budget-of-tokens) |
| `--tokens`               | count the tokens of the document (`cl100k_base`); `concat` only                                                 |

`--ignore`, `--include`, `--file`, `--ext` and `--tree-ignore` may be given several times. A `SIZE` is a number of bytes, optionally followed by `K`, `M` or `G` (powers of 1024: `--max-output 4M`). `TOKENS` is a number of tokens, optionally followed by `k` or `M` (powers of ten, as the windows of the models are named: `--token-budget 100k` is 100,000 tokens).

A list of `--files-from` is for a selection that does not fit on a command line. A line is a path as `--file` takes it and is taken as it is, blanks included; a line end may be `\n` or `\r\n`, empty lines are passed over. With `--null` only a NUL byte ends a path, so a name may hold a line end. The `relative_path` of the JSON is such a path. A list that names no file selects no file (which is not the same as no list).

A pattern that is not a valid glob and a `--file` outside the project or behind a directory that is a symbolic link are refused before a file is read (exit code 2).

#### Naming files and directories

`--file` and `--files-from` take files and directories, in any mix; `cfc version --json` names the ability (`directories_in_files`). The other filters (`--ext`, `--name`, `--grep`, `--include`, `--max-file-size`) apply to what they select.

- **A file** is meant: it is embedded even if the scan does not list it (an ignore file or a pattern hides it, it is larger than `--max-file-size`, it is not there), with a marker in the document where there is no content.
- **A directory** stands for the files the scan lists below it, at any depth: `cfc . --file src` embeds what `cfc .` embeds of `src`. The ignore files and patterns apply in it as everywhere (whoever names `src` does not mean `src/target`), and what is too large or binary below it is left out and reported as ever. A trailing separator is allowed (`src/`); `.` is the whole project.
- **A directory the scan does not list** stands for no file: one that an ignore file or a pattern hides (`--file node_modules`), one inside such a directory, and `.git`. It is not walked because it was named (a hidden directory usually holds what nobody wants in a document), and the run does not fail for it either: it is in `files` with `in_document`: `false` and `skipped.reason`: `ignored`, and `cfc plan` says `left out (ignored)`. To embed what lies in it, name its files, run `cfc` on the directory itself (`cfc node_modules/some-package`), or switch off what hides it (`--no-ignore-files`).
- A path that is not there is taken for a file that is not there (`unreadable`), whatever it was meant to be. A symbolic link to a directory is not followed, named or not (`directory`).

#### The changed files

For a review, or to have the work at hand explained, `--changed` narrows a run down to what has changed (`cfc version --json`: `changed`). Git is asked, so `ROOT` has to lie in a git repository and `git` (2.30 or newer) has to be on the `PATH`.

```sh
cfc . --changed                              # what differs from the last commit, and new files
cfc . --changed --diff                       # the same with the diff
cfc . --changed --tree project               # with the tree of the whole project around them
cfc . --changed --since main -f markdown     # what the branch has changed since it left main
cfc . --changed --since v1.2.0 --ext rs      # the Rust files that have changed since a release
cfc plan . --changed --since HEAD~3 --json   # what such a run would embed
```

- **Without `--since`** the changes are those of the working tree against the last commit (`HEAD`), staged or not, and the untracked files git does not ignore. In a repository without a commit, every file git knows is new.
- **`--since REVISION`** tells the changes from a commit, a tag or a branch, anything git reads as one commit (`v1.2.0`, `main`, `HEAD~3`, `origin/main`): what was committed since is a change as well. They are told from the point where the history of the working tree left that revision (its merge base with `HEAD`). For a tag or a commit the work is based on, that is the revision itself; for a branch that has moved on since the work began, it is what the work has changed, and not what has happened on the branch meanwhile. This is what a review of a branch looks at (`git diff main...`), with what is not committed yet on top. A revision that names no commit is refused (`invalid_revision`, exit code 2), and so are one whose history has nothing in common with that of the working tree (there is no point the changes could be told from) and one that begins with `-`: a revision is never read as an option of git.
- **It is a filter like the others, and adds to them.** A changed file is embedded if the scan lists it and it passes whatever else is set: the ignore files and `--ignore`, `--include`, `--ext`, `--name`, `--grep`, `--max-file-size`, and with `--file` the files that are named and have changed. A changed file that is binary or too large is reported as ever. `--tokens` counts the document, the diff included, and `--token-budget` fits the changed files into what the list and the diff leave of it ([A budget of tokens](#a-budget-of-tokens)).
- **What became of each file** is in the JSON (`change`, [below](#concat)) and in the document, which lists the changes after its tree: `added`, `modified`, `renamed` (with the name it had), `untracked`, `deleted`.
- **A deleted file** has no content: it is named in that list, reported (`in_document`: `false`, `skipped.reason`: `deleted`; `cfc plan` says `left out (deleted)`), and has no block. A file that was moved without a word to git is a deleted one and an untracked one.
- **A renamed file** is embedded under its new name (git decides what is a rename, as for `git diff`).
- **`--diff`** adds the unified diff to the document, after the list and before the files as they are now: as git writes it, with the paths from `ROOT`. It follows the selection: it has a part for every changed file the document has a block for and for every deleted one, and a line in the place of the part of a changed file that was left out (`# no diff for project/dump.sql: left out (too_large)`; a binary file likewise). Such a line, and a line of the list of changes in the plain format, is one line whatever the name of the file holds: a line end or another control character in it is shown escaped, as in the tree. In the diff itself a name is written as git writes it. An untracked file has nothing to be compared with and no part in it; in a repository without a commit that goes for every file. A file that became a link (or the other way round) has two parts, one that takes the old away and one that adds the new. The diff is content like that of a file and is escaped like it, in every format. It is read while git writes it and held to `--max-output`: a diff that alone outweighs the limit ends the run (exit code 3) without being read to its end. `cfc plan` does not fetch it, and `estimated_bytes` does not count it.
- **`ROOT` may be a directory below the root of its repository**: the changes are those below `ROOT`, and a file that was moved there from elsewhere in the repository is a new one. The directories of other repositories inside `ROOT` (submodules) are not entered.
- **The tree** of such a run is that of the changed files (`--tree selection`) unless you ask for another: `--tree project` shows the whole project around them, `--no-tree` none. That is also what keeps such a run cheap: it walks the changed files and the way to them, not the project ([What a run of named files costs](#what-a-run-of-named-files-costs): the same holds here, the changed files being the names).
- **A name git spells otherwise than the disk.** Git records the name of a file as it was added, and on macOS with its characters composed, while the disk has the name as it was created (another case, `ü` as `u` and two dots). Where the file system takes the two for one name the file is one, and it is reported under the name the disk has for it.
- **Submodules.** A submodule that has changed (it is at another commit, or has changes of its own) is not among the changes: it is a repository of its own, and its files are those of a run on it.

```text
$ cfc . --changed --diff --no-tree --no-header
# CHANGES
=====================
deleted   project/docs/old.md
modified  project/src/main.rs
renamed   project/src/library.rs (from project/src/lib.rs)
untracked project/src/new.rs
=====================

# DIFF
=====================
diff --git a/docs/old.md b/docs/old.md
deleted file mode 100644
...
=====================

project/src/library.rs
===FILE-START===
...
```

Markdown has `## Changes` (a list) and `## Diff` (a fenced block, `diff`), XML `<changes>` with one `<change kind="…" path="…"/>` per file (`from` for a renamed one) and `<diff>` (CDATA).

Git is run as a process, a fixed number of times per run whatever the number of files (three, once more for the diff, and once more where binary files may only have been touched), and only to read. `git diff` by itself would bring the index up to date for files whose time stamp has changed and whose content has not, write it, and run a hook then: it is told not to, and a file in which nothing differs is no change (a binary file, which git does not compare line by line, is hashed to tell). Nothing is fetched, and no hook, file system monitor, external diff or text conversion of the repository is run. What is run are the **filters** the repository configures (`filter.<name>.clean` and `.process`, which `.gitattributes` assigns to files; git-lfs is one): git needs them to compare a file of the working tree with what it has recorded, as every `git status` in that repository does, and a diff without them would be wrong. So `cfc --changed` runs what `git status` runs there, and is for repositories you would run git in. (With `--keep-to-project` no filter is run and git is asked the way the MCP server asks it, whose callers are programs: [Keeping to the project](#keeping-to-the-project), [docs/mcp.md](./mcp.md#git-for-the-changed-files).) The repository is the one `ROOT` lies in, whatever `GIT_DIR` says. If git is not installed, `ROOT` lies in no repository, or git fails, the run fails with `git` (exit code 1) and says which.

#### A budget of tokens

`--token-budget TOKENS` (`cfc version --json`: `token_budget`) answers "the most important files, up to 100k tokens": the document holds as many of the selected files as fit into that many tokens, and it never holds more. The tokens are those `--tokens` and `cfc tokens` count (`cl100k_base`), of the document as it is written: the header, the tree, for `--changed` the list of the changes and the diff, the block of every file with its heading, its fences or its tags, and what closes the document.

```sh
cfc . --token-budget 100k -o context.txt     # what fits into 100,000 tokens
cfc plan . --token-budget 100k               # which files that would be, and which not
cfc . --changed --diff --token-budget 20k    # the changes, their diff, and the changed files that fit beside them
```

**Which files fit.** The selection is what it is without a budget (the ignore files, `--include`, `--ext`, `--grep`, `--max-file-size`, `--changed` and so on decide first). The selected files are then offered a place one after the other, and each is taken if the document with it still fits. A file that does not fit is passed over and the next one is tried, so a large file does not keep the small ones behind it out; the run does not end at the first file that does not fit. The order in which they are offered a place is made of six rules, each of which can be checked by looking at a path:

1. A file that was named itself (`--file`, `--files-from`) comes before every file that was not. A named directory does not put its files first: they are ordered like any others.
2. Then what introduces the project: its README (`README` with any ending: `README.md`, `readme.rst`) and its manifests (`Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, `pom.xml`, `build.gradle`, `build.gradle.kts`, `Gemfile`, `composer.json`, `deno.json`, `mix.exs`, `*.csproj`). Only on one level: the one nearest to `ROOT` that has such a file. That level is looked for among the selected files, so a filter can move it: with `--ext json` a README counts for nothing, and with `--include 'packages/'` the level is the one of the first manifest below `packages`. The READMEs and manifests of the packages further down are files like any others (a repository of many packages has hundreds of them, and they would take the budget before a line of code).
3. A file a tool has written comes after every other file: lock files (`*.lock`, `package-lock.json`, `npm-shrinkwrap.json`, `pnpm-lock.yaml`, `packages.lock.json`, `go.sum`), minified and bundled code and its source maps (`*.min.js`, `*.min.mjs`, `*.min.css`, `*.bundle.js`, `*.js.map`, `*.mjs.map`, `*.css.map`), generated code (`*.pb.go`, `*_pb2.py`, `*.g.dart`, `*.designer.cs`), snapshots (`*.snap`), bulk data and logs (`*.csv`, `*.tsv`, `*.jsonl`, `*.ndjson`, `*.log`), and whatever lies in a directory named `vendor`, `third_party`, `node_modules`, `dist`, `generated`, `__generated__` or `__snapshots__`. This is the whole list: nothing is read to decide it, and nothing else is weighed. `build`, `out` and `target` are not on it on purpose: each is also the name of a directory of sources (the build scripts of a project), and where it holds the output of a build it is ignored as a rule, so its files are no candidates at all. A source map is told by what it maps (`*.js.map`), since `.map` alone is also the ending of files people write.
4. A file nearer to `ROOT` comes before one further down (`src/main.rs` before `src/app/view/list.rs`).
5. A smaller file comes before a larger one, by its size on disk. That is the size of the file as it is checked out: a working tree whose line ends git converts (`core.autocrlf`) has other sizes than one without, and can therefore take other files where two are close.
6. What is still equal is ordered by path.

The names of rules 2 and 3 are compared without regard to ASCII case. An example, the sources of VS Code (22,000 files) with `--token-budget 8000`: the document holds `README.md` and `package.json` (rule 2; the two take 6,200 of the 8,000 tokens), and then the smallest files beside them (`.nvmrc`, `.editorconfig`, `.mailmap`, `tsfmt.json` and so on, rules 4 and 5), and none of the 21,000 files further down. With 3,000 it holds `README.md` and the small files, and not `package.json`, which alone takes 4,600 tokens: a file that does not fit is passed over, whatever its rank.

With `--changed` every candidate is a changed file, so the rules order the changed files among themselves. The document itself keeps its order, that of the paths, and for the same project, options and budget it is the same document.

**What does not fit** is left out of the document and reported with the reason `over_budget`: `skipped.reason` in the JSON (`in_document`: `false`), `left out (over_budget): <path>` on standard error for `cfc plan` and for a run (a run names the first 20 and counts the rest), and the summary says what became of the budget (`…, 99812 tokens (cl100k_base) of a budget of 100000, 37 files over the budget`). The JSON of such a run has `token_budget` and, without `--tokens` being asked for, `tokens`: the run has counted them. The other reasons stay what they are: a binary file is `binary`, not `over_budget`.

**The tree** of a document with a budget is that of the files it holds (`--tree selection`) unless another is asked for: a tree of the project takes its tokens from the files, however few of them fit, and the tree of a large project is more than a small budget holds. `--tree project` shows the project all the same, `--no-tree` nothing.

**The list of the changes and the diff are whole.** In a run with `--changed` they stand before the files and take their part of the budget first: every changed file of the run is in the list, and with `--diff` its part of the diff is there, also for a file whose block did not fit. (A line in the place of a part is for the files that are left out for another reason, as without a budget.) So a small budget still shows what has changed, and uses what is left for the files as they are now.

**A budget that is too small.** If the document does not fit without any file (the header, a tree of the project, the list of the changes and the diff take more than the budget), there is nothing to leave out: the run fails with `token_budget_too_small` (exit code 3) and says how many tokens that part takes (`error.tokens_needed`). Raise the budget, or make that part smaller (`--tree selection` or `--no-tree`, no `--diff`). `--max-output` is another limit, in bytes, and holds as well; as the size of a document with a budget is known before it is written, one that is too large is refused before a byte of it is written (exit code 3).

**What it costs.** The count is exact, not an estimate: a block is counted with its file, once, and the sum of the parts is the count of the document (the parts of every format lie apart in the way that makes the counts add up; where one does not, a path that begins with a blank, they are counted together). To know whether a file fits, it has to be read: the files are read once, in the order of the budget, on several threads, and what was read of the files that are taken is kept for the document, which is then written without reading them again. So a run holds about as much text in memory as the budget allows. A file that cannot fit is not opened, where that is known without reading it: any file, once not even the block of an empty file would fit; and a text file whose size alone tells it. A token of `cl100k_base` stands for at most 128 bytes (the longest token of the vocabulary), so a file of `n` bytes has at least `n / 128` tokens whatever it holds, and its block holds no fewer bytes than the file (decoding and escaping never make a text shorter). With 200 tokens left, no text file above 25,600 bytes is read. The rule is for the files the scan has listed as text; a file that gets a marker instead of its content (binary, unreadable), or one that was named without the scan listing it, is looked at as before. It changes nothing about what a run takes: such a file would have been read and found not to fit. Measured on the sources of VS Code (22,000 files, 326 MB, warm cache, the scan alone 0.35 s): a run whose budget is full to the last few tokens takes 0.65 s either way; one that keeps some hundred tokens over, and so went on reading every file before, takes 0.75 to 0.9 s instead of 1.8 to 2.2 s (budgets of 7k, 15k, 30k, 50k, 300k), with the same document. The smaller files are still read, also the ones that turn out not to fit: for a small budget on a large project, narrow the selection (`--include`, `--ext`, `--file`) to save that. A header with the time names the time at which the files were fitted.

#### Keeping to the project

By default a project is whatever its directory leads to, and whoever runs `cfc` on a directory is taken to mean that: a symbolic link to a file is read wherever it leads, a named pipe is opened like a file, a file of `.git` that is named is embedded, and the ignore rules are all those git reads, the ones of the user included. That suits a project of one's own. It does not suit a project somebody else has prepared (a repository that was just cloned, an archive that was unpacked): one that holds `notes.txt -> ~/.aws/credentials` has the credentials embedded in the document of whoever runs `cfc` on it.

`--keep-to-project` (`cfc version --json`: `keep_to_project`) makes the run read **nothing but regular files inside `ROOT`** (and, to hide what the repository and the user ignore, the ignore files of the directories above it and the global gitignore of the user: below). It is the rule of the core the [MCP server](./mcp.md#what-the-server-reads-the-security-model) applies to every call (`Concat::keep_to_project`), with the same code and the same answers; `cfc plan` takes it as `cfc concat` does. What changes with it, and nothing else does:

- **A symbolic link that leads out of `ROOT` is not read**: not to tell text from binary, not by `--grep`, not for the document. It is not in the tree, and it is reported: `in_document`: `false`, `skipped.reason`: `link_out_of_project` (`cfc plan`: `left out (link_out_of_project)`). Where a link leads is followed step by step without looking outside of `ROOT`, so the answer is the same whether there is something at its end or not, and for a link to a file as for a link to a directory. **Named** (`--file`, `--files-from`), such a link fails the run before a file is read: `outside_project`, exit code 2. A link that stays inside `ROOT` is a file of the project, as before.
- **What is neither a file nor a directory is not opened**: a FIFO, a socket, a device, or a link to one. Without the option a FIFO in a project holds the run until somebody writes to it. Reported with `skipped.reason`: `special_file`; named, it fails the run with `not_a_file`, exit code 2.
- **Nothing a version control system keeps for itself is read, also where it is named.** No scan lists `.git`, `.hg`, `.svn` or `.jj`, with or without the option. Without it a file in there that is named is embedded (`--file .git/config`); with it such a path is not read, a file or a directory, in any case of the letters (`.GIT/config`), and neither is a link that leads there, named or found by the scan. The run does not fail: the entry is reported with `skipped.reason`: `vcs_metadata` and `size`: `null`, and the rest of the document is made as usual. A `ROOT` that is such a directory, lies in one or leads into one fails the run with `vcs_metadata` (exit code 2), whether it exists or not.
- **The ignore rules are those of every run, and none is read through a link that leads out.** The `.gitignore` and `.ignore` files inside `ROOT` apply, and so do those of the directories above `ROOT` up to the root of its repository, exactly as without the option: with `.env` in `repo/.gitignore`, `cfc repo/backend --keep-to-project` leaves `repo/backend/.env` out, as `cfc repo/backend` does. Each of these files is read only if it is a regular file, or a link to one, that stays where it belongs: an ignore file inside `ROOT` that is a link out of `ROOT`, and one above `ROOT` that is a link out of the repository, is not read, so it hides nothing and tells nothing about the file it leads to. Nothing above the root of the repository is read, and a `ROOT` in no repository has no rules above it (as for git).
- **`.git/info/exclude` applies where the repository keeps it in its working tree**: a regular file `exclude` in a directory `info` in a directory `.git`, for the repository `ROOT` lies in and for one that begins inside `ROOT`. It is a file of whoever prepared the project, like its `.gitignore` files, and can do what those can: hide an entry. Where `.git`, `info` or the file is a symbolic link (on Windows also a junction), wherever it leads, the file is not read; neither is the one of a linked worktree or a submodule, whose `.git` is a file that names a directory elsewhere. What only such a file would have hidden is listed (a run without the option reads it there).
- **The global gitignore of the user applies**, as in every run: what you hide everywhere (`.env`, the files of an editor) stays out of the document of a project you do not trust, which is where it matters most. The file is yours, not the project's, and the project has no say in where it is. Its place is taken from *your* configuration alone, read as a file and without running git: `core.excludesFile` in `~/.gitconfig`, else in `$XDG_CONFIG_HOME/git/config`, else the file `$XDG_CONFIG_HOME/git/ignore` (`~/.config` where the variable is not set). The configuration of the repository (`.git/config`) is never asked for it, with the option or without. One setting is not followed with the option: a `core.excludesFile` that is not an absolute path (`~/...` is one) would be looked for in the directory `cfc` runs in, which may be the project, so it names no file for such a run. For the same reason such a run has no global gitignore at all where the environment names the home directory or `XDG_CONFIG_HOME` by a path that is not absolute (`HOME=.`): your configuration would then be a file of the project. An ignore rule hides an entry and does nothing else: no rule of any of these files makes `cfc` list or open a file it would not have otherwise. A pattern of the project that takes back (`!.env` in a `.gitignore`) decides before the global gitignore, as for git, so a project can have a file listed that you hide everywhere, as it can without the option; `--ignore` is the rule no file takes back.
- **Where this differs from the MCP server.** The server reads the ignore files above a project only inside the directories it was started with, and does not look above them even to learn where a repository begins: its projects are named by a language model, and what it lists must not depend on what lies outside its roots. The `ROOT` of `cfc` is chosen by whoever runs it, so `cfc` looks for the repository itself: it asks the directories above `ROOT` whether they have a `.git` entry (nothing else of them is looked at) and reads the ignore files up to the nearest that has one. That, and the global gitignore of the user, is what such a run reads outside `ROOT`; the files it embeds, searches and lists are those inside `ROOT`. It is what the server does when it serves the repository.
- **`--changed` asks git the way the MCP server does** ([docs/mcp.md](./mcp.md#git-for-the-changed-files) has the whole list). `ROOT` may be a directory below the root of its repository, as without the option. The repository has to be kept where it begins: its `.git` is a directory, not the file of a linked worktree or a submodule, which names a place elsewhere; such a `ROOT` fails with `git` (exit code 1), as does one in no repository. Git reads no configuration of the user or the system, no global ignore file and no global attributes, and runs **no filter** the repository configures (a file a filter would have changed is compared as it is on disk; one kept by git-lfs shows as changed); every transport the repository says anything about is refused by name; and the working tree git compares is the directory of the repository, whatever the repository names as its working tree (`core.worktree`; git is told so with `GIT_WORK_TREE`). It takes git 2.32 or newer (without the option: 2.30). And git gives up on the whole comparison where something that is no file lies in the place of a file it tracks (a FIFO a project has put there: `unsupported file type`); such a run does not fail for it: the entry is listed as `modified`, left out of what git compares, and reported with `skipped.reason`: `special_file` (without the option the run fails with `git`, as it would otherwise open the entry). A repository git accepts only because the configuration of the user says so (`safe.directory`) is refused.
- **`-o FILE` is not written through a link of the project that leads out of it.** A `FILE` inside `ROOT` that is a link out of `ROOT`, or lies behind one, is refused before anything is created (`outside_project`, exit code 2), and so is one that is there and no file (a FIFO; `not_a_file`). A project is otherwise able to have the document written over a file of its choice (`context.txt -> ~/.profile`). A `FILE` outside `ROOT` is where its caller wants the document and is written as ever, through links as well; so is a `FILE` in `ROOT` that stays there. See [The output file](#the-output-file).

`--token-budget`, `--tree`, `--include`, `--ext`, `--name`, `--grep`, `--max-file-size` and the formats work on what such a run reads, as they work on what any run reads: what is left aside takes no part of a budget and is no line of a tree.

What the option does not change: a run without it, in any byte of its document or its JSON. And where a project holds none of the above (no link out of it, nothing that is no file, no rule from outside that matches), the document with the option is the document without it.

What it does not cover is what the MCP server does not cover either. The checks say where a path leads when the run looks: somebody who can write to the project while it is read can replace a file by a link in between. A **hard link** to a file outside `ROOT` is a file inside it, to `cfc` as to every other program. Everything inside `ROOT` is read if it is listed or named: `.env` files and keys are no exception, unless an ignore file of the project or `--ignore` hides them. And the list of `--files-from FILE` is read from where its caller names it, like the file of `-o`: it is the caller's, not the project's.

#### The directory tree

By default the tree shows the project: every entry the scan lists, whatever the filters select. It tells a reader of the document what else there is, and it is as large as the project, also when one file is embedded. `--tree selection` (`cfc version --json`: `tree_selection`) makes it a table of contents instead: the files the document has a block for and the directories that lead to them, and nothing else, whatever narrowed the selection down (`--file`, `--include`, `--ext`, `--name`, `--grep`).

```text
$ cfc . --file src/app/view/list.rs --tree selection --no-header
# DIRECTORY TREE
=====================
project/
└── 📁 src
    └── 📁 app
        └── 📁 view
            └── 📄 list.rs
=====================
```

`--tree-ignore` hides from either tree; `--prune-empty-dirs` has nothing to prune in the tree of a selection; `--no-tree` leaves the tree out and cannot be combined with `--tree`.

An entry is one line of the tree, in every format, whatever its name holds: a control character in a name (a file name may hold a line feed, or an escape sequence for a terminal) is shown escaped (`new\nline.txt`, `\r`, `\t`, `\u{1b}`), and so are the Unicode line and paragraph separators and the characters that change the direction of the text (`\u{202e}`, which shows `exe.png` as `gnp.exe`). The tree is for a reader; the name of a file as it is comes from `files[].path` and `relative_path` of the JSON. (The path that heads the block of a file is one line in every format as well: the plain format shows a control character in it the way the tree does (`sub/new\nline.txt`), Markdown shows a line break as a space, XML as a character reference. `display_path` in the JSON is the path as it is, unescaped.)

#### What a run of named files costs

A run that is given its files by name (`--file`, `--files-from`) and does not show the project (`--no-tree` or `--tree selection`) does not walk the project. It walks the named directories and the directories that lead to what is named, and nothing else: one file of the Linux kernel (97,000 files) takes 14 ms instead of 1.2 s, a list of 2,400 of its files 0.3 s. What such a run embeds and reports is what it would after a scan of everything, by construction: the ignore files of every directory on the way are read, and a named entry is listed exactly if the scan of the project lists it. Only the tree of the project needs the project: with `--file` and the default tree the whole of `ROOT` is scanned, as before.

The document is streamed: it is written while it is generated and never held in memory as a whole, also with `--tokens` (the tokens are counted while the document passes; the count is exactly the one of `cfc tokens` for the finished file). Only `--include-document` builds it in memory, as the JSON has to carry it.

An output file inside the project is not embedded: `cfc . -o context.txt` leaves `context.txt` out of the document and out of the tree, so the document does not hold the document of the run before. The same goes for a link that is given as the output file (the link and the file it leads to), and for the temporary files beside the output file, those of this run and those another run left there or is writing. If there was a document or a link to leave out, the run says so (a line on standard error, `warnings` in the JSON). Only the file of this run is left out: a document that an earlier run wrote under another name is a file of the project like any other, unless a pattern ignores it.

### `cfc plan`

A dry run: scans and selects as `concat` does with the same options and stops there. Nothing is generated and no file is read for it: the sizes are those of the scan, which looks at the beginning of a file to tell text from binary and at nothing else. Only `--grep` reads the files, as it has to.

```sh
cfc plan . --ext rs               # the files of the document, one per line
cfc plan . --json | jq .estimated_bytes
```

Without `--json` the files the document would have a block for go to standard output, one per line, as the document would name them (the `display_path` of the JSON, so with `\` on Windows: [Path separators](#path-separators)); what is left out and why, and the summary with the estimated size, go to standard error. A file is one line also where its name holds a line feed or another control character: the path is written as the tree writes a name (`sub/new\nline.txt`, see [The directory tree](#the-directory-tree)), so the number of lines is the number of files. Such a line cannot be turned back into the path: the escaping is for a reader, a backslash is written as it is, and so `a\nb` is what a name with a line feed and a name with a backslash and an `n` both look like. The text output is for a person and for pipes over ordinary names; a tool takes the paths from `--json`, which has them as they are.

The estimate is made from the sizes of the files and is slightly on the high side (a few bytes per file) for files that have not changed since. Whether a file can be read shows when it is read: a plan lists a selected file as embedded, the run reports what became of it.

With `--token-budget` a plan is no dry run of a scan any more: which files fit can only be told by reading them, so the plan reads them (and fetches the diff of `--changed --diff`), as the run would. It then says exactly what the run will say: the files of the document, the files that did not fit (`left out (over_budget): …`), the tokens of the document and its size in bytes, which is no estimate then.

### `cfc tokens`

Counts the tokens (`cl100k_base`, special tokens included) of a file, or of standard input without an argument or with `-`. The text has to be UTF-8. Standard output is the number alone:

```sh
cfc tokens project.txt
git diff | cfc tokens
```

The text is counted while it is read, on several threads, and never held as a whole.

### `cfc version`

`cfc version` prints `cfc <version>`, as `cfc --version` does. With `--json` it tells what this `cfc` can do, for a tool to ask before it relies on it: the version of the JSON schema, the commands, the formats, the encodings of the token count, and the names of the abilities that were added after the first version of the interface ([below](#version)).

## Streams

|                  | standard output                                  | standard error                                   |
| ---------------- | ------------------------------------------------ | ------------------------------------------------ |
| `concat`         | the document (unless `-o FILE`)                  | one line of summary; `-q` leaves it out          |
| `plan`           | the files of the document, one per line          | what is left out, and the summary; `-q`          |
| `tokens`         | the number                                       | nothing                                          |
| any, `--json`    | one JSON object on one line, followed by a line feed | nothing                                      |
| any, `--progress` | as without it                                   | one JSON object per line and nothing else ([Progress](#progress)) |
| a failure        | nothing more (with `--json`: the error object)   | `cfc: <message>` (with `--json`: nothing; with `--progress`: an `error` event) |

Standard output never carries anything but the result, so it can be piped; the texts on standard error are for people and may change. Each of them is one line: a control character in a path that a summary, a warning or a failure names is shown escaped, as in the tree (`Cannot read new\nline.txt`), so that a file name cannot write lines of its own or speak to the terminal. The JSON (`--json`, the events of `--progress`) carries the texts as they are. A command line that cannot be parsed is answered with the usage on standard error, or, if `--json` is among its arguments, with an error object on standard output like every other failure.

Standard error has one audience at a time: a person (lines that begin with `cfc:`; `-q` leaves out all of them but a failure and the notice of an interrupt), a tool that follows the run (`--progress`: events only), or nobody (`--json` without `--progress`).

## Exit codes

| Code | Meaning                                                                                              | `error.kind` with `--json`                          |
| ---- | ---------------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| 0    | success (also `--help` and `--version`)                                                              | -                                                   |
| 1    | the run failed: something could not be read or written, a text to count is not UTF-8, git could not tell what has changed | `io`, `write`, `invalid_utf8`, `git`, `internal`    |
| 2    | the arguments are invalid, or name what cannot be: a pattern that is no glob, a `--file` that is not a path of the project, a `--since` that names no commit; with `--keep-to-project` also a `--file` or an `-o` that leads out of the project or is no file, and a `ROOT` in `.git` | `usage`, `invalid_pattern`, `outside_project`, `not_a_file`, `vcs_metadata`, `invalid_revision` |
| 3    | the document would be larger than `--max-output`, or does not fit `--token-budget` even without a file | `output_too_large`, `token_budget_too_small`        |
| 130  | interrupted (Ctrl-C) or told to end (SIGTERM, SIGHUP)                                                | `cancelled`                                         |
| 141  | whoever read standard output closed it before the output was complete (`cfc . \| head`)              | - (nobody is there to read it)                      |

130 is the code for every signal that ends a run, also for SIGTERM (where a shell would report 143 for a process the signal killed): the run was not killed, it was cancelled and has tidied up, which is one outcome whatever asked for it. 141 is what a shell reports for a process that a closed pipe ended; `cfc` ends that way on purpose and without a message, since the reader that left is the one who would have read it. Under `set -o pipefail` a pipeline like `cfc . | head -1` therefore fails with 141, as it does for `cat` and every other well-behaved filter.

A file of the project that cannot be read does not fail a run: the document holds a marker in its place, and the report names it (`skipped.reason`: `unreadable`).

## The JSON output

With `--json` a command writes exactly one JSON object to standard output, on one line, whether it succeeds or fails; the exit code is the one of the table above. An object with the field `error` is a failure, any other a result. Every object has `schema_version` (now `1`).

### `concat`

```sh
cfc path/to/project --json --tokens -o context.txt
```

```json
{
  "schema_version": 1,
  "command": "concat",
  "root": "/home/me/path/to/project",
  "format": "plain",
  "output": "/home/me/context.txt",
  "bytes": 684,
  "tokens": { "encoding": "cl100k_base", "count": 204 },
  "counts": { "embedded": 5, "skipped": 1 },
  "files": [
    {
      "path": "/home/me/path/to/project/docs/guide.md",
      "relative_path": "docs/guide.md",
      "display_path": "project/docs/guide.md",
      "size": 18,
      "in_document": true,
      "skipped": null
    },
    {
      "path": "/home/me/path/to/project/logo.png",
      "relative_path": "logo.png",
      "display_path": "project/logo.png",
      "size": 7,
      "in_document": false,
      "skipped": { "reason": "binary" }
    }
  ],
  "warnings": [],
  "document": null
}
```

| Field             | Type             | Meaning                                                                                                    |
| ----------------- | ---------------- | ---------------------------------------------------------------------------------------------------------- |
| `schema_version`  | number           | the version of this schema                                                                                 |
| `command`         | string           | `concat`                                                                                                   |
| `root`            | string           | the project root, absolute, under the name it was given (a link is not resolved)                           |
| `format`          | string           | `plain`, `markdown` or `xml`                                                                               |
| `output`          | string or `null` | the file the document was written to, absolute; `null` without `-o FILE`                                   |
| `bytes`           | number           | the size of the document in bytes                                                                          |
| `tokens`          | object or `null` | `{ "encoding": "cl100k_base", "count": <number> }`; `null` without `--tokens`, unless the run had a budget (`--token-budget`), which counts them |
| `token_budget`    | number           | only for a run with `--token-budget`: the budget in tokens. No other run writes the field                  |
| `counts.embedded` | number           | files whose content is in the document                                                                     |
| `counts.skipped`  | number           | files whose content is not: left out, or in the document with a marker                                     |
| `files`           | array            | every file that passed the filters, sorted by path                                                         |
| `warnings`        | array            | what the run did that its caller may not expect; empty if nothing                                          |
| `document`        | string or `null` | the document; `null` without `--include-document`                                                          |

A file:

| Field          | Type             | Meaning                                                                                                             |
| -------------- | ---------------- | ------------------------------------------------------------------------------------------------------------------- |
| `path`         | string or `null` | the path of the file, absolute, with the separators of the platform; `null` if it is not valid Unicode and so cannot be written into JSON unchanged |
| `relative_path` | string or `null` | the path from `ROOT`, with `/` between its names on every platform: what `--file` and `--files-from` take; `null` if it is not valid Unicode |
| `display_path` | string           | the path the document shows for the file, **with the separators of the platform** (`project\docs\guide.md` on Windows, `project/docs/guide.md` elsewhere): it begins with the name of the project, or is the full path with `--absolute`. Always text (what is not valid Unicode in it is replaced by U+FFFD). To compare or to name a file, use `relative_path` |
| `size`         | number or `null` | the size of the file on disk in bytes, as the scan found it (not what the document holds of it); `null` if it is not known: a `--file` that is not there |
| `in_document`  | boolean          | `true` if the document has a block for the file: with its content, or with a marker if `skipped` is not `null`      |
| `skipped`      | object or `null` | why the content of the file is not in the document; `null` if it is                                                 |
| `change`       | object           | only for a run with `--changed`: what became of the file. `kind` is `added`, `modified`, `deleted`, `renamed` or `untracked`; a renamed file has `from`, the path it had, written like `relative_path`. No other run writes the field |

#### Path separators

Only `relative_path` is written the same on every platform, with `/`. Every other path has the separators of the platform it was produced on, so `\` on Windows, although the examples of this document show `/`:

| Where                                                                 | Linux, macOS                          | Windows                               |
| --------------------------------------------------------------------- | ------------------------------------- | ------------------------------------- |
| `relative_path`                                                       | `docs/guide.md`                       | `docs/guide.md`                       |
| `display_path` (of a file, and of a `file` event of `--progress`)     | `project/docs/guide.md`               | `project\docs\guide.md`               |
| `display_path` with `--absolute`                                      | `/home/me/project/docs/guide.md`      | `C:\Users\me\project\docs\guide.md`  |
| `path`, `root`, `output`, `error.path`, the `path` of a `scan` event (and of a warning) | `/home/me/project/docs/guide.md` | `C:\Users\me\project\docs\guide.md` |
| the path that heads the block of a file in the document (all formats) | `project/docs/guide.md`               | `project\docs\guide.md`               |
| a line of `cfc plan` without `--json`                                 | `project/docs/guide.md`               | `project\docs\guide.md`               |

The same file on Windows (in JSON a `\` is written `\\`):

```json
{
  "path": "C:\\Users\\me\\project\\docs\\guide.md",
  "relative_path": "docs/guide.md",
  "display_path": "project\\docs\\guide.md",
  "size": 18,
  "in_document": true,
  "skipped": null
}
```

The path that heads a block is `display_path` as it is (in the plain format with control characters escaped, in Markdown and XML by the rules of the format), so a document made on Windows names its files with `\`. The directory tree has no separators to differ in: it shows one name per line, and the `/` after the name of the project in its first line is written on every platform.

A tool that matches the files of a result against its own (a selection in an editor, a file that was just saved) therefore compares `relative_path`, or parses `path` as a path of the platform. It must not split `display_path` at `/` or compare it with a text that was built with `/`: that works everywhere but on Windows.

`skipped.reason` is one of:

| `reason`     | Further fields                         | Meaning                                                                                  |
| ------------ | -------------------------------------- | ---------------------------------------------------------------------------------------- |
| `binary`     | -                                      | the file is binary; left out unless `--binary-markers`                                   |
| `too_large`  | `size`: the size of the file in bytes  | larger than `--max-file-size`; left out, or a marker if it was named with `--file`       |
| `unreadable` | `message`: what the system said        | it could not be read (deleted since the scan, access denied, a `--file` that is not there) |
| `directory`  | -                                      | the entry is a symbolic link to a directory: a scan lists such a link and does not follow it, so it has no content. No block and no marker in the document (`in_document`: `false`) |
| `link_out_of_project` | -                             | the entry is a symbolic link that leads out of the project, and the run keeps to its project: `cfc --keep-to-project` ([Keeping to the project](#keeping-to-the-project)) and the MCP server, always (see [docs/mcp.md](./mcp.md#what-the-server-reads-the-security-model)). `cfc` without the option does not report it: it reads a link to a file wherever it leads. Nothing behind the link was read; no block and no marker (`in_document`: `false`) |
| `special_file` | -                                    | the entry is neither a file nor a directory (a FIFO, a socket, a device, or a link to one), and the run keeps to its project: `cfc --keep-to-project` and the MCP server. `cfc` without the option does not report it: it opens the entry like a file. It was not opened; no block and no marker (`in_document`: `false`) |
| `vcs_metadata` | -                                    | the entry is a symbolic link that leads into what a version control system keeps for itself (`.git`, `.hg`, `.svn`, `.jj`), which no scan lists: the scan found the link and left it out (`cfc` embeds it only if `--file` names it). A run that keeps to its project (`cfc --keep-to-project`, the MCP server) reports the same for an entry in there, or a link to one, that is *named*: it does not read it (see [Keeping to the project](#keeping-to-the-project), [docs/mcp.md](./mcp.md#what-the-server-reads-the-security-model)), and `size` is `null` then. Nothing was opened; no block and no marker (`in_document`: `false`) |
| `ignored`    | -                                      | the entry is a directory that was named with `--file` or `--files-from` and that the scan does not list: an ignore file or a pattern hides it or a directory above it, or it is `.git`. It stands for no file ([Naming files and directories](#naming-files-and-directories)). `size` is `null`; no block and no marker (`in_document`: `false`) |

| `over_budget` | -                                     | the run had a budget of tokens (`--token-budget`, [A budget of tokens](#a-budget-of-tokens)) and the block of the file did not fit into what was left of it. Its `size` is that of the file; no block and no marker (`in_document`: `false`) |
| `deleted`    | -                                      | the file has changed by being deleted, in a run with `--changed` ([The changed files](#the-changed-files)): there is no content. `size` is `null`; the document names it in its list of changes and has no block for it (`in_document`: `false`) |

A warning is `{ "kind": ..., "message": ..., "path": ... }`: `kind` for a program, `message` for a person, `path` the file it is about or `null`. Without `--json` a warning is a line on standard error (`-q` leaves it out), with `--progress` an event. The kinds so far:

| `kind`              | When                                                                                                         |
| ------------------- | ------------------------------------------------------------------------------------------------------------ |
| `output_in_project` | the file of `-o` is a file of the project and was left out of the document (`path`: the file, as it was named) |
| `ignored_from_above` | the run has nothing to embed because ignore files above `ROOT` hide every entry of it (`path`: the ignore file, absolute; one warning per file). Git applies the ignore files of a repository to every directory in it, so a `.gitignore` with `*` in a home directory that is a repository empties every project below it. Reported by `concat` and by `plan`; `--no-ignore-files` lists what they hide |

Without `-o FILE` and `--include-document` the document is written nowhere. The run is a complete one all the same (every file is read): `bytes`, `tokens` and `files` are those of the document, which makes it the exact answer to "how large would it be, and how many tokens".

### `plan`

```sh
cfc plan path/to/project --json
```

```json
{
  "schema_version": 1,
  "command": "plan",
  "root": "/home/me/path/to/project",
  "format": "plain",
  "estimated_bytes": 740,
  "total_bytes": 75,
  "counts": { "selected": 5, "left_out": 1 },
  "files": [
    {
      "path": "/home/me/path/to/project/docs/guide.md",
      "relative_path": "docs/guide.md",
      "display_path": "project/docs/guide.md",
      "size": 18,
      "in_document": true,
      "skipped": null
    }
  ],
  "warnings": []
}
```

`root`, `format`, `files` and `warnings` are those of `concat` (a plan warns about what its run would warn about, as far as a plan can know: `ignored_from_above`). `estimated_bytes` is what the document would weigh, `total_bytes` the sum of the `size` of the selected files: what the selection weighs before it is laid out. `counts.selected` is the number of selected entries (`in_document`: `true`), `counts.left_out` the number of files that pass the filters and would be left out, with their reason. A selected file has `skipped`: `null`, as nothing has been read; what it turns out to be when it is read (unreadable, a link to a directory), the run says. A plan with `--token-budget` has read the files: it also has `tokens` (as `concat` has it) and `token_budget`, its `estimated_bytes` is the size of the document, the files that did not fit are left out with `skipped.reason` `over_budget`, and a selected file says what it turned out to be. No other plan writes the two fields. The entries are the same in both: `files` of a plan and `files` of the run with the same arguments list the same paths, and the `total` of the progress is `counts.selected`.

### `tokens`

```sh
cfc tokens context.txt --json
```

```json
{
  "schema_version": 1,
  "command": "tokens",
  "input": "context.txt",
  "bytes": 684,
  "tokens": { "encoding": "cl100k_base", "count": 204 }
}
```

`input` is the file as it was named, `null` for standard input; `bytes` the size of the text.

### `version`

```sh
cfc version --json
```

```json
{
  "schema_version": 1,
  "command": "version",
  "version": "0.6.0",
  "commands": ["concat", "plan", "tokens", "version"],
  "formats": ["plain", "markdown", "xml"],
  "token_encodings": ["cl100k_base"],
  "features": ["files_from", "progress", "include_document", "directories_in_files", "tree_selection", "ignore_files_above", "changed", "token_budget", "keep_to_project"]
}
```

`schema_version` is the schema this `cfc` writes. `features` names what it can do beyond the first version of this interface: `files_from` (`--files-from`, `relative_path`, `size`, `total_bytes`), `progress` (`--progress`), `include_document` (`--include-document`), `directories_in_files` (`--file` and `--files-from` take directories; `skipped.reason` `ignored`), `tree_selection` (`--tree selection`), `ignore_files_above` (the scan applies the ignore files of the directories above `ROOT`, up to the root of its repository, and never lists what a version control system keeps for itself: a run on a directory of a repository hides what a run on the repository hides there, so a tool may give `cfc` the directory it means as `ROOT`. A `cfc` without the name reads only the ignore files inside `ROOT`, and lists `.git`), `changed` (`--changed`, `--since`, `--diff`; `change` of a file, `skipped.reason` `deleted`, the errors `invalid_revision` and `git`), `token_budget` (`--token-budget`; `token_budget` and the `tokens` of a run and of a plan with a budget, `skipped.reason` `over_budget`, the error `token_budget_too_small`), `keep_to_project` (`--keep-to-project`: a run that reads nothing but regular files inside `ROOT`; the `skipped.reason`s `link_out_of_project` and `special_file`, `vcs_metadata` for what is named, the errors `vcs_metadata` and `not_a_file`). A name is added with the ability and stays. A `cfc` from before the command existed takes `version` for a project and fails: it has none of them.

### Errors

A failure is one object, whatever failed. (The MCP server answers a tool call that fails with the same object and the same kinds: [docs/mcp.md](./mcp.md#results-and-failures).)

```sh
cfc path/to/project --json --file ../elsewhere.txt     # exit code 2
```

```json
{
  "schema_version": 1,
  "error": {
    "kind": "outside_project",
    "message": "Outside the project: /home/me/path/to/project/../elsewhere.txt",
    "path": "/home/me/path/to/project/../elsewhere.txt"
  }
}
```

| Field           | Type             | Meaning                                                                                 |
| --------------- | ---------------- | --------------------------------------------------------------------------------------- |
| `error.kind`    | string           | what went wrong, for a program to act on (see the table of [exit codes](#exit-codes))   |
| `error.message` | string           | the same for a person, one sentence; the wording may change                             |
| `error.path`    | string or `null` | the path the failure is about, absolute (as it was named, links are not resolved); `null` if it is about none or the path is not valid Unicode |
| `error.pattern` | string           | only for `invalid_pattern`: the pattern as it was written                               |
| `error.limit`   | number           | only for `output_too_large`: the limit in bytes                                         |
| `error.token_budget` | number      | only for `token_budget_too_small`: the budget in tokens                                 |
| `error.tokens_needed` | number     | only for `token_budget_too_small`: the tokens the document takes before its first file  |

| `kind`             | Exit code | When                                                                             |
| ------------------ | --------- | -------------------------------------------------------------------------------- |
| `usage`            | 2         | the command line is invalid                                                      |
| `invalid_pattern`  | 2         | a pattern of `--ignore`, `--include` or `--tree-ignore` is not a valid glob      |
| `outside_project`  | 2         | a `--file` is not below `ROOT`, or lies behind a directory that is a symbolic link; with `--keep-to-project` also a `--file` that is a link out of `ROOT`, and an `-o FILE` in `ROOT` that leads out of it |
| `vcs_metadata`     | 2         | the project root lies in what a version control system keeps for itself (`.git`), for a run that keeps to its project: `cfc --keep-to-project`, and the MCP server ([docs/mcp.md](./mcp.md#what-the-server-reads-the-security-model)). Without the option `cfc` does not report it: `cfc .git` scans the directory it is given |
| `invalid_revision` | 2         | the revision of `--since` names no commit of the repository, or one whose history has nothing in common with that of the working tree, or is nothing that could name a commit (it is empty, or begins with `-`) |
| `not_a_file`       | 2         | a named path is neither a file nor a directory (a FIFO, a device), for a run that keeps to its project: `cfc --keep-to-project` (a `--file`, or an `-o FILE` in `ROOT`), and the MCP server. Without the option `cfc` does not report it (before `directories_in_files`: a `--file` that names a directory) |
| `output_too_large` | 3         | the document would exceed `--max-output`                                         |
| `token_budget_too_small` | 3   | the document does not fit `--token-budget` even without a file: its header, its tree, the list of the changes and their diff take more (`error.tokens_needed`) |
| `cancelled`        | 130       | the run was interrupted                                                          |
| `io`               | 1         | something could not be read: `ROOT` is no directory, the file of `tokens` is missing |
| `git`              | 1         | `--changed` could not be answered: git is not installed or not on the `PATH`, `ROOT` lies in no git repository, or git failed (`error.message` says which; `error.path` is `ROOT`) |
| `write`            | 1         | the output file or standard output could not be written                          |
| `invalid_utf8`     | 1         | the text of `tokens` is not UTF-8, or a path of `--files-from` is not valid Unicode where paths are (Windows) |
| `internal`         | 1         | a failure inside the tool                                                        |

### Stability

`schema_version` stands for a promise. As long as it is `1`:

- no field described here is removed or renamed, and none changes its type or its meaning;
- fields may be **added**, to any object: a reader ignores fields it does not know;
- values may be **added** to the enumerations (`error.kind`, `skipped.reason`, `warnings[].kind`, `format`, `tokens.encoding`, `command`, `features`, the `event` of a progress line): a reader treats a value it does not know as "something else" (an unknown `error.kind` is a failure, an unknown `skipped.reason` a file without content, an unknown event is passed over);
- the exit codes keep their meaning, and a new `error.kind` gets one of them;
- the options and commands described here keep their names and meanings; options may be added.

A change that breaks one of these raises `schema_version`. Not covered: the texts for people (`error.message`, everything on standard error, the listing of `plan` without `--json`) and the layout of the document itself, which is the core's (`plain` is the layout of the desktop application; the formats are specified in the documentation of `cfc_core::Format`).

Added since the first version of the schema, all of it within version 1: `relative_path` and `size` of a file, `warnings`, `total_bytes` of a plan, the command `version`, `--files-from`, `--progress`, the exit code 141, the `skipped.reason` `directory`, the `skipped.reason`s `link_out_of_project` and `special_file` (which the MCP server reports, and `cfc` with `--keep-to-project`), `--changed` with `--since` and `--diff`, `change` of a file, the `skipped.reason` `deleted`, the `error.kind`s `invalid_revision` and `git`, `--token-budget` with `token_budget` of a run and of a plan, `tokens` of a plan, the `skipped.reason` `over_budget`, the `error.kind` `token_budget_too_small` with `error.token_budget` and `error.tokens_needed`, the event `fit` of the progress, `--keep-to-project`.

The schema is one of its own (`crates/cfc-interface/src/json.rs`), not the serialized form of the core's types, so the core can change without the readers of this JSON noticing. The types of the schema, how a report or a plan of the core becomes one of them, and the kinds of a failure are a library that knows no front end (`cfc_interface`), so that every front end of the core answers in the same words: `cfc` writes the objects with `--json`, the MCP server `cfc-mcp` returns them as the results of its tools (see [docs/mcp.md](./mcp.md)). The exit codes and the object of `cfc version` are `cfc`'s own (`crates/cfc-cli/src/exit.rs`, `version.rs`). The tests parse the output of the binary and compare one object per command with a committed snapshot (`crates/cfc-cli/tests/`).

## Progress

With `--progress`, `concat` and `plan` report what they are doing on standard error, as one JSON object per line (NDJSON), and write nothing else there: no summary, no text for people. It goes with `--json` (the result on standard output, the progress on standard error) and without it; it excludes `-q`. `tokens` and `version` report no progress.

```sh
cfc path/to/project --progress --json -o context.txt
```

```json
{"event":"scan","entries":1280,"path":"/home/me/path/to/project/src/app"}
{"event":"file","index":1,"total":5,"display_path":"project/.gitignore","bytes":262,"skipped":null}
{"event":"file","index":2,"total":5,"display_path":"project/docs/guide.md","bytes":339,"skipped":null}
```

| `event`      | Fields                                                              | When                                                                                             |
| ------------ | ------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| `scan`       | `entries`: files and directories visited so far; `path`: the entry the scan is at | while the project is scanned, from time to time (not per entry; a small project may report none) |
| `fit`        | `offered`: how many of the `total` selected files have been offered a place in a document with a budget (`--token-budget`); `taken`: how many of them fit so far | while the files are read and fitted, between the scan and the files of the document: from time to time (not per file), and once when the last file has been offered a place (`offered` is `total` then). Only with `--token-budget`; also for `plan` |
| `file`       | `index` (from 1) of `total` selected files; `display_path` (as in `files`, with the separators of the platform); `bytes`: the size of the document so far; `skipped`: the reason (`skipped.reason`) if the document does not hold the content of the file, else `null` | once for every selected file, in the order of the document, when its block has been appended (or, for `directory`, passed over): `index` reaches `total` (`concat` only) |
| `warning`    | `kind`, `message`, `path`: a warning as in `warnings`               | when the run does something its caller may not expect                                            |
| `cancelling` | -                                                                   | the run was told to end (a signal) and is ending                                                 |
| `error`      | `kind`, `message`, `path` (and `pattern`, `limit`): the fields of `error` | the command has failed; the last line. With `--json` the error object on standard output says the same |

A run that succeeds ends without a closing event: the end of the stream and the exit code say so, and the result is on standard output. Progress is written as it happens, a line at a time; a reader that does not keep up slows the run down, it does not lose events. The events belong to the schema ([Stability](#stability)): fields and events may be added. A command line that cannot be parsed is answered as without `--progress`.

## The output file

`cfc concat -o FILE` writes the document to a temporary file beside `FILE` (`.<name>.<pid>.<n>.tmp`) and renames it to `FILE` when the document is complete and on disk. So `FILE` only ever holds a complete document: after a failure, a document beyond `--max-output` or a signal the temporary file is removed, and a document of an earlier run is still there, untouched.

- **Checked first.** Whether `FILE` can be written (its directory exists and takes a new file, it is no directory) is found out before the project is scanned.
- **Links.** A symbolic link at `FILE` is followed, also one that leads to a file that does not exist yet: the file behind it is written, the link stays.
- **Permissions.** If `FILE` exists, the temporary file is created for its owner alone and given the permissions of `FILE` before a byte of the document is written, so at no time can anybody read the new document who could not read the old one. A new `FILE` gets the permissions any new file gets (the umask). On Windows, where the permissions of a file are its read-only attribute, that is taken over when the document is complete.
- **What is no file.** A `FILE` that exists and is no regular file (`/dev/null`, a named pipe) is written to directly.
- **In the project.** A `FILE` below `ROOT`, a link that names it and the temporary files beside it are left out of the document (see [`cfc concat`](#cfc-concat)).
- **In a project that is kept to.** With `--keep-to-project` a `FILE` that is written into `ROOT` has to stay there: one that is a link out of `ROOT`, or lies behind a directory of `ROOT` that is one, is refused with `outside_project` (exit code 2), and one that exists and is no regular file with `not_a_file`. Both are said before anything is created, also beside the file the link leads to. Whether `FILE` leads into `ROOT` is not read off its spelling (a project is spelled through a link, in another case, as `/tmp` or as `/private/tmp`, from the working directory with `..`, and `ROOT` need not be spelled as `FILE` is): every directory `FILE` names on its way is asked of the file system, and where one of them is `ROOT` or lies in it, the path has entered the project and has to end there. Where it leads from there is decided by the rule the run reads by, step by step, the first step out refuses it. (`cd repo && cfc . --keep-to-project -o ../out.txt` names a file beside the project and is written: a `..` that only steps back out of a real directory is taken out of the path first.) The file that was judged is the file that is written: the path is resolved once, and a link that appears at its end afterwards is not followed. What stays open is the time in between for the directories on the way: somebody who can write to the project while `cfc` runs can replace a directory by a link after it was judged. A `FILE` that never enters `ROOT` is not looked at this way: links are followed and a `/dev/null` is written to, as above.

`FILE` is replaced, not rewritten: afterwards the name stands for a new file. What follows from that:

- **A read-only `FILE` is replaced** on Unix where its directory allows it (replacing a file needs the right to write the directory, not the file), and the new file is read-only as well. On Windows the system may refuse to replace a read-only file; the run then fails with `write` and leaves the file as it was.
- **A `FILE` that is open elsewhere.** On Unix it is replaced, and whoever has the old file open keeps reading the old document. On Windows the system may refuse to replace a file that another program holds open (an editor, a viewer): the run fails with `write`, the document of the earlier run stays, the temporary file is removed.
- **Owner and group** of the new file are those of the user who runs `cfc` (and the group new files get in that directory), not those of the file it replaces.
- **Hard links** to the old file keep the old document: the other names are not updated.
- **Extended attributes and ACLs** of the old file are not carried over; what the directory hands down applies.
- **The directory needs room** for both documents for a moment, and has to allow creating a file.
- **A long name.** The name of the temporary file takes at most 200 bytes of the name of `FILE`, so a name at the limit of the file system can be written.
- **After a kill.** A run that is killed outright (SIGKILL, a power cut) leaves its temporary file behind. It is hidden, never mistaken for the document, and safe to delete once no run is writing. A later run with the same `-o FILE` knows it by its name (`.<name>.<pid>.<n>.tmp`, exactly) and does not embed it; it does not delete it either, as it may belong to a run that is still at work. To a run that writes elsewhere it is a file of the project.

## Signals and a closed pipe

The signals that ask a process to end do not kill `concat` or `plan`: they cancel the run. That is Ctrl-C (SIGINT), SIGTERM (what `kill` sends, and what a tool sends that stops its child, such as `Process.destroy()` on the JVM) and SIGHUP (the terminal went away); on Windows the console events Ctrl-C and Ctrl-Break (`CTRL_C_EVENT`, `CTRL_BREAK_EVENT`), either of them, with the same effect. The scan, the content search, the generation and the token count stop at their next step, the temporary file is removed, and the command ends with exit code 130 and the error `cancelled`. A document that was going to standard output ends after a complete file block.

A second signal ends the process at once, for a run that cannot reach its next step (its output is a pipe nobody reads); a temporary file may stay behind then. `cfc tokens` and `cfc version` have nothing to tidy up and are ended by a signal like any other process.

A reader that closes standard output before the output is complete (`cfc . | head -1`) ends the command quietly: no message, exit code 141, for every command and also where the output is JSON. Only standard output is treated this way: an output file that cannot be written (also a named pipe whose reader left) is the failure `write`.

## For tools that run `cfc`

- Always pass `--json`, and read standard output to its end: one object. Decide by the exit code and by the presence of `error`; show `error.message` to the user, act on `error.kind`.
- Pass the same options to `plan` and to `concat`: a plan is then the plan of that run. `plan` is cheap (it is a scan; no file is read without `--grep`), so it can answer "what would this selection weigh" while the user is still choosing.
- For a selection of files and folders, name them (`--file`, `--files-from -`; directories where `features` has `directories_in_files`) and pass `--tree selection` (`tree_selection`) or `--no-tree`: the run then costs what the selection costs, not what the project costs, and its tree is no larger than its selection. Do not plan the whole project to filter it by prefix.
- For "what have I changed", pass `--changed` (`features`: `changed`) instead of asking git for a list yourself: the run knows the untracked and the deleted files, tells what became of each (`change`), and costs what the changes cost (its tree is that of the changed files unless `--tree project` is passed). `ROOT` may be the directory the user works in, below the root of the repository.
- To fill a context window, pass `--token-budget` (`features`: `token_budget`) with what the window has room for instead of planning, adding up sizes and choosing files yourself: the run counts tokens, not bytes, takes the files in a documented order and tells which ones it left out (`skipped.reason`: `over_budget`). Name the files the user cares about most with `--file` (beside the directories they lie in): they are taken first.
- To get the document, let `cfc` write it to a file (`-o`, atomically) and read `output` from the JSON, or ask for it in the JSON (`--include-document`) if it is small enough to be held twice. To learn only its size and token count, pass neither.
- To cancel, send SIGTERM or SIGINT and wait for the process: it ends with 130 and leaves no partial file. Killing it outright (SIGKILL, `destroyForcibly`) may leave a temporary file beside the output file.
- On Windows, to cancel is to send a console event, **Ctrl-C or Ctrl-Break: `cfc` handles both alike**. Which of the two a tool can send depends on how it started the process, not on `cfc`. Ctrl-C (`CTRL_C_EVENT`) goes to every process attached to a console; it is what the usual graceful stop of JVM tooling sends (that of the IntelliJ Platform among them), and it cancels the run. Ctrl-Break (`CTRL_BREAK_EVENT`) is the event that can be sent to one process group, so it is the one to use for a child that was started in a group of its own (`CREATE_NEW_PROCESS_GROUP`): Windows starts such a process with Ctrl-C switched off. `Process.destroy()` of the JVM sends neither on Windows: it ends the process outright, like `destroyForcibly`, and a temporary file may stay beside the output file.
- Ask `cfc version --json` once, and rely on what `features` names. Hand over a long selection with `--files-from -` (the `relative_path` of a plan is what it takes), and follow a long run with `--progress`.
- Pass `--timestamp` or `--no-header` where the document is compared or cached: everything else in it follows from the project.
- Paths in the JSON have the separators of the platform, `display_path` included (`project\src\main.rs` on Windows); `path`, `root` and `output` are absolute. The one exception is `relative_path`, which has `/` everywhere: use it to tell which file an entry is, and `display_path` only to show it ([Path separators](#path-separators)). A file whose `path` is `null` has a name that is not valid Unicode; `display_path` still tells the user which one it is.

## For editor integrations: untrusted projects

A plugin runs `cfc` on whatever project its user has open, and that may be a repository cloned a minute ago. Everything in such a project is somebody else's input: its links, its special files, the names in its selection, its git configuration. A document made from it usually goes to a language model, or to the clipboard.

- **Pass `--keep-to-project`** (`features`: `keep_to_project`) for a project the user has not said they trust: where the editor has such a notion (the trusted projects of the IntelliJ Platform, Workspace Trust of VS Code), for every project that is not trusted; where it has none, always. Pass it to `plan` and to `concat` alike. A `cfc` without the feature does not know the option and ends with exit code 2: ask `cfc version --json` first, and do not run an older `cfc` on such a project.
- **`ROOT` may be the folder the user means**, as without the option: the ignore files above it apply up to the root of the repository, so what the `.gitignore` of the repository hides (`.env`, build output) stays out of the document of a folder, and `--changed` tells the changes below it. Files and folders of a selection are named with `--file` or `--files-from -`, as ever.
- **Show what was left aside.** A link out of the project, a special file and anything of `.git` are in `files` with `in_document`: `false` and a `skipped.reason` (`link_out_of_project`, `special_file`, `vcs_metadata`): tell the user that the document is not all of the selection, and why. A selection that *names* a link out of the project or a special file fails the run (`outside_project`, `not_a_file`, exit code 2) with the path in `error.path`: say which entry it was, or leave it out of the list and run again. Decide which up front; do not retry without the option.
- **The rules of the user apply**: the global gitignore of the user hides in such a project what it hides everywhere, and nothing has to be passed for it. `cfc` finds the file from the configuration of the user, so run it with the environment of the user (`HOME`, `XDG_CONFIG_HOME`; `USERPROFILE` on Windows), not with an emptied one. `.git/info/exclude` applies where it is a regular file in the `.git` directory of the repository, not through a link and not for a linked worktree or a submodule. A pattern of the project can take back what the global gitignore hides (`!.env`): what must stay out whatever the project says is passed with `--ignore`.
- **`--changed` is the restricted one**: no filter of the repository is run (a file kept by git-lfs shows as changed), no configuration of the user is read, git has to be 2.32 or newer, and a linked worktree or a submodule is answered with `git` (exit code 1). Show `error.message`, and offer the run without `--changed`.
- **Write the document outside the project** (a temporary file of the plugin, or `--include-document`), not to a name inside it: a name inside an untrusted project may be a link. With the option such a link is refused (`outside_project`); a file of your own outside `ROOT` is never refused.
- **What it reads outside `ROOT`.** The `.gitignore` and `.ignore` files of the directories above `ROOT`, up to the root of the repository `ROOT` lies in, with the `.git/info/exclude` of that repository, none of them through a link out of that repository; and the global gitignore of the user, with the configuration of the user that names it. All of them as ignore rules, none as content. A project that is not a repository of its own but lies in one of the user's (an archive unpacked into a checkout) is listed by the rules of that repository, as git would list it.
- **A `.git` somebody else has prepared.** `--changed` makes `cfc` run git in the project, and git follows the configuration *inside* the repository (`.git/config`) wherever the option does not say otherwise: it can name further object stores (`objects/info/alternates`) and include further files of configuration, from anywhere on the disk. A clone made by git holds none of that, as a clone does not copy the configuration of its origin; a `.git` that came with the project (an unpacked archive, a directory another program wrote) may. For such a project do not pass `--changed`; the run without it starts no process. See [docs/mcp.md](./mcp.md#git-for-the-changed-files), "What this does not cover".
- **What it is not.** The option bounds what `cfc` *reads and writes*. It does not make the content of a project harmless (a file may hold text that instructs the model that reads the document), it does not hide `.env` or keys inside the project, and it is no protection against a project that is changed while it is read. The whole list is in [Keeping to the project](#keeping-to-the-project).
