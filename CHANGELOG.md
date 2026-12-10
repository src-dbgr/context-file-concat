# Changelog

## [Unreleased]

## [0.10.0] - 2026-12-10

### Highlights

- **A run that keeps to its project applies the user's global gitignore and `.git/info/exclude`.** `cfc --keep-to-project`, every call of `cfc-mcp` and the editor plugins on a project that is not trusted read neither until now, so what a user hides everywhere (`.env`, the files of an editor) was listed and embedded in the document of exactly the projects they trust least. Both are read now. The project has no say in where the global gitignore is: its place is taken from the configuration of the user alone, and `.git/info/exclude` is read only as a regular file where the repository keeps it, through no link.
- **A document of such a run can only get smaller**: an ignore rule hides an entry and does nothing else, so a run lists and opens nothing it would not have before. `--ignore` patterns passed to make up for the missing rules still work and are no longer needed.
- **Documentation**: the README names the extension CFC LLM Context for VS Code as the fifth way to use CFC, and the repository has a `CONTRIBUTING.md`, a `SECURITY.md`, forms for issues and a template for pull requests.

### Changed

- **`cfc --keep-to-project` and the MCP server apply the global gitignore of the user, and `.git/info/exclude`.** A run that keeps to its project (`cfc --keep-to-project`, every call of `cfc-mcp`, the editor plugins on a project that is not trusted; `Concat::keep_to_project` in the core) read neither, so what a user hides everywhere (`.env`, the files of an editor) was listed and embedded in the document of exactly the projects they trust least, unless it was passed with `--ignore`. Both are read now, by one rule of the core:
  - **The global gitignore is the user's file, and the project has no say in where it is.** Its place is taken from the configuration of the user alone, read as a file and without running git: `core.excludesFile` in `~/.gitconfig`, else in `$XDG_CONFIG_HOME/git/config`, else `$XDG_CONFIG_HOME/git/ignore` (`~/.config` where the variable is not set). That is where every other run has taken it from all along; the configuration of a repository (`.git/config`) is not asked for it, in any run. For a run that keeps to its project the path also has to be absolute (`~/...` is): one that is not would be looked for in the directory `cfc` runs in, which may be the project. For the same reason such a run has no global gitignore where the environment names the home directory or `XDG_CONFIG_HOME` by a path that is not absolute (`HOME=.`). The `ignore` crate, which finds the file, is pinned (`=0.4.23`): what it reads is what this rule covers.
  - **`.git/info/exclude` is read where the repository keeps it in its working tree**: a regular file in a directory `info` in a directory `.git`, for the repository the project lies in (inside the roots, for the server) and for one that begins inside the project. A symbolic link anywhere on that way (on Windows also a junction) is not followed, wherever it leads, and the `.git` file of a linked worktree or a submodule is not followed to the directory it names: what only such a file would have hidden is listed, as before.
  - Why this is safe to read: an ignore rule hides an entry and does nothing else, so no rule of either file makes a run list or open what it would not have otherwise. What a run tells about the global gitignore is which names inside the project it hides; docs/mcp.md says so under "What this does not cover". A pattern of the project that takes back (`!.env`) decides before the global gitignore, as for git and as without the option; `--ignore` (`ignore` of the server) is what no file takes back.
  - What changes for a caller: a document of such a run can hold fewer files than before, never more. `--ignore` patterns passed to make up for the missing rules still work and are no longer needed. A caller that starts `cfc` or `cfc-mcp` with an emptied environment (no `HOME`, `XDG_CONFIG_HOME` or, on Windows, `USERPROFILE`) gets a run without the rules of the user. `--changed` asks git as before (without the configuration and the ignore rules of the user); the scan that follows decides about each file by the rules above. A run without the option is what it was.
  - docs/cli.md ("Keeping to the project", "For editor integrations: untrusted projects"), docs/mcp.md (the security model) and docs/architecture.md have the rule and the reasons.

### Documentation

- The README names the fifth way to use CFC: the extension [CFC LLM Context for VS Code](https://marketplace.visualstudio.com/items?itemName=src-dbgr.cfc-llm-context), which runs `cfc` from the Explorer as the JetBrains plugin does from the Project view.
- New: `CONTRIBUTING.md` (how to build, the checks CI runs, commits and pull requests), `SECURITY.md` (a vulnerability is reported privately through GitHub), forms for bug reports, feature requests and questions, and a template for pull requests.

## [0.9.0] - 2026-12-08

### Highlights

- **`cfc --keep-to-project`: a run for a project that is not trusted.** A plugin or an extension runs `cfc` on whatever project is open, also on a repository that was cloned a minute ago, and such a project could have `cfc` read what lies outside it: a link to `~/.aws/credentials`, a FIFO, a named file of `.git`. With the option a run reads nothing but regular files inside `ROOT`, by the rule the MCP server applies to every call; what it leaves out is reported (`link_out_of_project`, `special_file`, `vcs_metadata`), `-o` is not written through a link of the project that leads out of it, and `--changed` asks git without the configuration of the user and without the filters of the repository. Without the option nothing changes. See [docs/cli.md](./docs/cli.md) ("Keeping to the project", "For editor integrations: untrusted projects").
- **The desktop application offers "Only changed files" and a token budget**, the two things `cfc` and the MCP server have had since 0.8.0: a switch that narrows the tree down to the files git tells as changed (in the working tree, or since a branch, a tag or a commit, with the diff on request), and a budget (`100k`, `1.5M`) that makes the document of as many of the selected files as fit and says what was left out. The tree of such a document is that of the files it embeds; any other generation is what it was, byte for byte.
- **Fixed in the application**: a cancel that finds the list of a scan complete no longer says "Scan cancelled." beside a complete list.
- Built for editor integrations: `cfc version --json` announces `keep_to_project`, and what is new in the JSON is added within `schema_version` 1. The desktop application and the JetBrains plugin do not pass the option yet.

### Added

- **`cfc --keep-to-project`: a run for a project that is not trusted.** An editor integration runs `cfc` on whatever project is open, also on a repository that was cloned a minute ago, and `cfc` read whatever such a project led to: a link to a file wherever it leads (`notes.txt -> ~/.aws/credentials` was embedded with a folder that was copied), a FIFO until somebody wrote to it, a named file of `.git`. With the option a run reads nothing but regular files inside `ROOT`, by the rule of the core the MCP server applies to every call (`Concat::keep_to_project`; the option is `RunOptions::keep_to_project` of `cfc-interface`, which both front ends hand to the facade, and the tests hold `cfc` against the run the server is held against). `cfc plan` takes it as `cfc concat` does. What it changes:
  - A symbolic link that leads out of `ROOT` is not read, not for the document and not by `--grep`, and is reported with `skipped.reason` `link_out_of_project`; named with `--file` or `--files-from` it fails the run (`outside_project`, exit code 2). The answer is the same whether the link leads to something or not. A link that stays inside `ROOT` is a file of the project, as before.
  - A FIFO, a socket or a device (or a link to one) is not opened: `skipped.reason` `special_file`, and `not_a_file` (exit code 2) where it is named.
  - Nothing of `.git`, `.hg`, `.svn` or `.jj` is read, also where it is named (`--file .git/config`) or a named link leads there: reported with `skipped.reason` `vcs_metadata`, the run goes on. A `ROOT` in such a directory fails with `vcs_metadata` (exit code 2).
  - The ignore files of the repository decide what is listed, as without the option: those inside `ROOT` and those of the directories above it up to the root of its repository, so `cfc repo/backend --keep-to-project` leaves out the `repo/backend/.env` that `repo/.gitignore` hides. None of them is read through a link that leads out (of `ROOT` for a file inside it, of the repository for one above it). The global gitignore of the user and `.git/info/exclude` are not read, and what only they would have hidden is listed: pass it with `--ignore`. This is where `cfc` differs from the MCP server, which reads ignore files above a project only inside the directories it serves and never looks for a repository above them: `cfc`, whose `ROOT` is chosen by whoever runs it, finds the repository itself (`cfc_core::repository_root`, `cfc_interface::options::within_repository`) and hands it to the facade as the place to read them in (`Concat::parent_ignore_files_within`).
  - `--changed` asks git as the MCP server does: only a repository that is kept where it begins (a linked worktree and a submodule are answered with `git`, exit code 1; a `ROOT` below the root of its repository is fine), with no configuration, ignore file or attributes of the user, no filter of the repository run (a file kept by git-lfs shows as changed), the directory of the repository as the working tree whatever the repository names as one (`core.worktree`), and git 2.32 or newer.
  - `-o FILE` is not written through a link of the project that leads out of it: a `FILE` in `ROOT` that is such a link or lies behind one is refused before anything is created (`outside_project`, exit code 2), and one that is there and no file as well (`not_a_file`). A project could otherwise have the document written over a file of its choice. Whether `FILE` leads into `ROOT` is asked of the file system for every directory on its way, not read off its spelling (`ROOT` through a link, in another case, `/tmp` and `/private/tmp`, relative with `..`), where it leads from there is decided by `cfc_core::Boundary`, and the file that was judged is the one that is written. A `FILE` that never enters `ROOT` is the caller's and is written as ever.
  - A FIFO, a socket or a device in the place of a file git tracks no longer fails `--changed` of such a run (git gives up on the comparison: `unsupported file type`): the entry is listed as `modified`, left out of what git compares and reported as `special_file`. In the core, so for the MCP server as well.
  - `--token-budget`, the tree and the other filters work on what such a run reads. `cfc version --json` announces `keep_to_project`. docs/cli.md has the whole list ("Keeping to the project") and what a plugin does with it ("For editor integrations: untrusted projects").
  - Without the option nothing changes: the documents and the JSON of every run without it are what they were, byte for byte, and so is a run with it on a project that holds none of the above. The desktop application and the JetBrains plugin do not pass it yet.
- **The desktop application offers "Only changed files" and a token budget**, the two things the core has had since 0.8.0 and `cfc`, the MCP server and the JetBrains plugin already use.
  - **Only changed files** (sidebar, below the filters): the switch narrows the tree down to the files git tells as changed in the working tree, staged or not, and the new ones git does not ignore; "since" takes a branch, a tag or a commit to tell the changes from instead (what the work has changed since it left that revision), and "Include diff in the output" adds the unified diff to the generated document. Each row says what became of its file (M, A, R, U, with the old path of a renamed file), the files that were deleted are counted and listed beside the switch, since a tree of what is on disk has no row for them, and the selection follows: the changed files are selected, what has not changed is deselected, a file that is deselected by hand stays so, and what was selected before is selected again when the switch goes off. The deleted files are always part of the document (there is no row to deselect them with, and the filters of the tree say nothing about them), so a document can be generated of nothing but deletions. A changed file beyond the size limit has no row either and is counted apart. A generated document lists the changes after its tree and names the deleted files, as `cfc --changed` does. No repository, no git, a revision that names no commit: the reason stands beside the switch and in the status line, and the tree stays the whole list. Git is asked when a setting changes, when a scan has completed and when an ignore pattern changes, not per keystroke; nothing is generated while it is being asked; and a question that is superseded (another revision, the switch off, another directory) ends its git processes.
  - **Token budget** (output settings): a number of tokens, written as `100k`, `1.5M`, `100000` or in groups of three (`100'000`, `100,000`, `100.000`); empty for none. A point or a comma begins a fraction only before `k` or `M`; `1.5` without one is refused, not rounded, and so is a fraction of exactly three digits (`1.500k`), which could as well be a group of thousands. The document is made of as many of the selected files as fit, in the order of the core (`Concat::token_budget`), and the application says what was left out: in the status line (`Token budget 100k: 28 of 40 selected files left out.`) and above the document, with the list of the files and their sizes. The tokens shown are those the budget was counted with. A budget not even the frame of the document fits is said with what to do about it. The budget is a setting: it is stored, exported and imported with the others.
  - Both are rules of the core, and the application adds none: it asks the facade which files have changed and generates such documents through it (`Concat::changed`, `Concat::token_budget`, with the selected files as named files); any other generation is what it was, byte for byte. **The tree of a document of the changed files or within a budget is that of the files it embeds, not that of the project**, as in the other front ends: this is the one difference to a document of the same selection without the two options (a tree of everything would take the budget before the first file), and the application says so above such a document and at the field of the budget.
  - The application now builds the core with its feature `git`, so it can start git: for the directory the user has opened, and only while the switch is on or such a document is generated. Like `cfc`, it lets git read the configuration of the user and run the filters the repository configures (git-lfs among them); hooks, external diffs, text conversions and transports stay off, and nothing is written (docs/architecture.md, "The changed files").
  - IPC: the command `setChangedFiles` (an edit: it names what has changed, the host keeps the rest; a revision is at most 256 characters without control characters), the option `token_budget` of `setConfigOption`, `changed_files` and `config.token_budget` in the snapshot, `change` on a row (left out where there is nothing to say, so every other snapshot is as small as it was), and a fourth argument of `showGeneratedContent` (docs/ipc.md).

### Changed

- **A job of CI that hangs ends after 45 minutes**, not after the six hours a job is given by default (`timeout-minutes` of the jobs `rust`, `msrv` and `release-build` in `ci.yml`). The tests of the application wait for what they wait for as long as it takes on the machine, and a test that waits in vain still fails at once; the time of an update of a huge project is no longer asserted in CI, where a busy runner failed it, but has a budget of its own that is run on request (docs/ci-budgets.md).

### Fixed

- **A cancel that finds the list of a scan complete ends the scan as complete, not as cancelled** (the desktop application). A scan counts as running until the content search has been repeated on its complete list; a cancel in that time left the complete list beside the status "Scan cancelled.", which sent the user to scan again for nothing. Such a scan now ends as what it is ("Indexing complete. Found N visible items."), and the search is not cut short. docs/ipc.md describes the outcome of `cancelScan` in both phases.

## [0.8.0] - 2026-12-07

### Highlights

- **`cfc --changed`: a document of the files that have changed.** The files that differ from the last commit, staged or not, and the new ones git does not ignore; `--since <REVISION>` for what the work has changed since it left a tag, a branch or a commit, `--diff` to add the unified diff. Every file says what became of it, and the tree is that of the changed files. Over MCP as `changed`, `since` and `diff`, and only on a server started with `cfc-mcp --git`: without it the server starts no process, as before. Needs git 2.30 or newer (2.32 for the MCP server).
- **`--token-budget`: a document that fits a context window.** `cfc --token-budget 100k` (over MCP `token_budget`) makes the document of as many of the selected files as fit into that many tokens, counted exactly and with everything the document holds, in a documented order (named files first, then the README and the manifests of the project; lock files and generated files last), and reports what it left out. A document never exceeds its budget.
- **Installed without compiling**: `cargo binstall --git https://github.com/src-dbgr/context-file-concat cfc-cli` (and `cfc-mcp`) fetches the binaries of a release. Homebrew and winget are prepared, a release brings both up to date, but **neither is set up yet**: `brew install src-dbgr/tap/cfc` and `winget install src-dbgr.cfc` do not work today.
- **Ignore rules as git has them, in linked worktrees and submodules too**: their `info/exclude` is read, and a pattern above `ROOT` that takes a file back also takes back what the global gitignore hides. **A path is one line** wherever `cfc` writes it for a reader: a file name with a line feed no longer breaks the plain format or the list of `cfc plan`.
- **`serde_json` 1.0.157** for two advisories that affected no release (see Security).
- Built for editor integrations: `cfc version --json` announces `changed` and `token_budget`, and what is new in the JSON is added within `schema_version` 1. What a caller may notice: with `--changed` or `--token-budget` the tree is that of the selection unless another is asked for, exit code 3 also says that a budget is too small, and the corrected ignore rules can change which files are selected in worktrees and submodules (to what git lists). The desktop application and the JetBrains plugin do not offer the two options yet. See [docs/cli.md](./docs/cli.md) and [docs/mcp.md](./docs/mcp.md).

### Security

- `serde_json` 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650). Both advisories need the `raw_value` feature of `serde_json`, which no build of the application, of `cfc` or of `cfc-mcp` enables, so no release was affected.

### Added

- **A document that fits a budget of tokens.** A context window is measured in tokens, a selection in files: to fill a window without overfilling it one had to plan, add up sizes, guess at tokens and choose. `cfc --token-budget N` (a number, or `100k`, `1M`) makes the document of as many of the selected files as fit into `N` tokens, counted with the tokenizer of `--tokens` (`cl100k_base`) and with everything the document holds: the header, the tree, for `--changed` the list of the changes and the diff, the heading, fences and tags of every block. The same over MCP (`token_budget` of `plan` and `concat`) and in the facade (`Concat::token_budget`, `RunOptions::token_budget`).
  - The files are offered a place in an order of six rules that can be checked by looking at a path, and each is taken if the document with it still fits (a file that does not fit is passed over and the next is tried, so a large file does not keep the small ones behind it out): files that were named themselves (`--file`) first; then what introduces the project, its README and its manifests (`Cargo.toml`, `package.json`, `pyproject.toml` and the like) on the level nearest to the root that has one; files a tool has written last (lock files, `*.min.js`, `*.js.map`, `*.pb.go`, `*.snap`, `*.csv`, `*.log` and the like, and what lies in `vendor`, `node_modules`, `dist`, `generated`: the lists are in [docs/cli.md](./docs/cli.md#a-budget-of-tokens)); in between, nearer to the root before deeper, smaller before larger, and by path. The document keeps the order of the paths and is the same for the same input.
  - What does not fit is left out and reported: the new `skipped.reason` `over_budget` (`SkipReason::OverBudget`) in the JSON of a run and of a plan, `left out (over_budget): …` on standard error, and the summary says what became of the budget. A run with a budget reports `token_budget` and the `tokens` of its document without `--tokens`; `Report::tokens` and `Report::token_budget` in the facade.
  - The count is exact, and nothing is counted or read twice: a block is counted with its file, the count of the document is the sum of its parts (which lie apart in every format in the way that makes the counts add up), and what was read of the files that are taken is kept for the document. A file that cannot fit is not opened where its size tells that: a token stands for at most 128 bytes (the longest token of the vocabulary, held against it by a test), so a text file of `n` bytes has at least `n / 128` tokens whatever it holds; on the sources of VS Code a run with a small budget that keeps a few hundred tokens over takes 0.75 to 0.9 s instead of 1.8 to 2.2 s, with the same document. A document never exceeds its budget, and a file that was left out would not have fitted beside the ones that are in it; tests hold both for every format, with and without a tree, a header and markers for binary files. The tree of a large selection is counted a few times, not once per file that does not fit: a budget of 200M tokens on the Linux kernel (97,000 files, with the tree of the selection) takes 7 s.
  - `cfc plan --token-budget` (and the MCP tool `plan`) reads the files, as it must to say which fit, and then says exactly what the run will: the files, `tokens`, and `estimated_bytes` as the size of the document (`ConcatPlan::tokens`, `ConcatPlan::token_budget`). A plan without a budget reads no file, as before.
  - The tree of such a document is that of the files it holds unless another is asked for (`--tree project`), by the one rule the front ends share (`cfc_interface::options::tree_scope`, which now knows the budget beside the changed files). In a run with `--changed` the list of the changes and the diff are whole, also for a file whose block did not fit, and take their part of the budget first.
  - While the files are read and fitted, `--progress` reports the event `fit` (`offered` of `total` files, `taken` of them) from time to time, between the scan and the files of the document, and the MCP server the same as its progress (`Progress::Fitting` in the facade). The size of such a document is known before it is written: one beyond `--max-output` is refused before a byte of it is written.
  - If the document does not fit without any file, the run fails: `error.kind` `token_budget_too_small` with `error.token_budget` and `error.tokens_needed` (exit code 3, as for `--max-output`; `CoreError::TokenBudgetTooSmall`).
  - `cfc version --json` announces `token_budget`. Without the option nothing changes: the documents and the JSON of every run without a budget are what they were, byte for byte. The desktop application and the JetBrains plugin do not offer it yet.
- **A run over the files that have changed.** For a review, or to have the work at hand explained, a document of the whole project is too much and a list of files has to be made by hand (`git diff --name-only main | cfc . --files-from -`, which knows neither the files git has not been told about nor the ones that were deleted). `cfc --changed` selects the files that differ from the last commit in the working tree, staged or not, and the new files git does not ignore; `--since <REVISION>` tells the changes from a tag, a branch or a commit instead: what the work has changed since it left that revision (the merge base with `HEAD`, as `git diff main...` has it, plus what is not committed), so a branch that has moved on since does not show up as a change. `--diff` adds the unified diff of these files to the document. The same over MCP (`changed`, `since`, `diff` of `plan` and `concat`) and in the facade (`Concat::changed(ChangedFiles)`, `RunOptions::changed`).
  - It is a filter like the others and adds to them: the ignore files and patterns, `--ext`, `--name`, `--grep`, `--include`, `--file`, the size limit and the rule about binary files decide about a changed file as about any file, and the token count is that of the document.
  - Every file of such a run says what became of it: `change` in the JSON (`kind`: `added`, `modified`, `renamed` with `from`, `untracked`, `deleted`; `ReportedFile::change`), and the document lists the changes after its tree, in every format (`# CHANGES`, `## Changes`, `<changes>`). A deleted file has no block: it is in the list (and in the diff) and reported with the new `skipped.reason` `deleted` (`SkipReason::Deleted`). A renamed file is embedded under its new name.
  - The diff is content like that of a file and is escaped like it: a fence longer than every run of backticks in it (Markdown), a CDATA section that is split at `]]>` (XML). It follows the selection: a part for every changed file the document has a block for and for every deleted one, and a line in the place of the part of a changed file that was left out (too large, binary). It is fetched when the document is built, not for a plan (whose estimate does not count it; a plan with `--token-budget` fetches it, as it says what the run will), read while git writes it, and refused as soon as it outweighs `--max-output`. A file whose name git has recorded in another spelling than the disk has (case, composed characters on macOS) is found under the name on disk.
  - The tree of such a run is that of the changed files unless another is asked for (`--tree project`), in `cfc` as in the MCP tools (one rule, `cfc_interface::options::tree_scope`); the facade keeps its default. So such a run walks the changed files and the directories that lead to them, not the project. `ROOT` may be a directory below the root of its repository: the changes are those below it.
  - Git is asked as a process (the program `git` of the `PATH`; no library is linked): a fixed number of processes per run whatever the number of files (three, one more for the diff, and one more where binary files may only have been touched), without a shell, with names read as bytes (`-z`). Nothing is written: `git diff` would bring the index up to date for files whose time stamp alone has changed, write it and run a hook, so it is told not to (`diff.autoRefreshIndex`, `core.hooksPath`), and such files are told from changed ones by what git counts for them (binary ones by their hash). Nothing is fetched (every transport is refused by name, which outranks what a repository says). Of the programs a repository can name for git to run, hooks, the file system monitor, external diffs and text conversions are switched off; the filters of the repository (`filter.<name>.clean`, git-lfs among them) are run by `cfc`, as by every `git status` there, because a diff without them would be wrong. A revision is never an option of git: one that begins with `-` is refused, the others follow `--end-of-options`. New failures: `error.kind` `invalid_revision` (exit code 2: the revision names no commit, or one without a common history) and `git` (exit code 1: git is not installed, `ROOT` lies in no repository, git failed); in the core `CoreError::InvalidRevision` and `CoreError::Git`. This is the core's feature `git`, off by default (`cfc-interface` passes it on, `cfc` and `cfc-mcp` switch it on); without it the core starts no process. Needs git 2.30 or newer.
  - **In the MCP server the argument is off unless the server is started with `cfc-mcp --git`**: without it the server starts no process, as before, and a call with `changed` is told so. With it the server asks git only about a repository that begins inside its roots and is kept there (no worktree or submodule is followed elsewhere, and the working tree is that directory whatever `core.worktree` says), lets git read no configuration and no ignore rules of the user, and runs no filter of the repository (each is switched off by name) and no transport the repository allows for itself. It needs git 2.32 or newer for that, the first that can be told to read no configuration of the user. See docs/mcp.md.
  - `cfc version --json` announces `changed`. The desktop application and the JetBrains plugin do not offer it yet.
- **`cargo binstall` installs `cfc` and `cfc-mcp` from the archives of a release**, without compiling: `cargo binstall --git https://github.com/src-dbgr/context-file-concat cfc-cli` (and `cfc-mcp`). The manifests of the two crates say where the archive of a version and target is and where a binary lies in it (`[package.metadata.binstall]`); the crates are not on crates.io, hence `--git`, which reads the manifest on the default branch. The archives are unchanged, so those of 0.7.0 are found as well. The name of an archive and what it holds are decided by `scripts/package-cfc.sh`; CI packs the archive of every target of a release with it (of files that stand in for the binaries) and holds the metadata against each, and the release does the same with the archives it publishes (`scripts/check-binstall-metadata.sh`).
- **A release brings Homebrew and winget up to date** (`.github/workflows/package-managers.yml`, called by the release once it is published, or started by hand for the tag of a published release). The formula of the tap `src-dbgr/homebrew-tap` is written from the version and `SHA256SUMS` alone (`scripts/homebrew-formula.sh`): it installs `cfc` and `cfc-mcp` from the archives for macOS (Apple Silicon and Intel) and Linux (x86_64, the static build), and a tap that has a newer version is left alone. winget gets a pull request at microsoft/winget-pkgs with the manifest of the version, written the same way (`scripts/winget-manifest.sh`): the package `src-dbgr.cfc`, the zip with the two binaries as portable commands; a version winget has, or one a pull request is open for, is left alone. Each job needs a secret (`HOMEBREW_TAP_TOKEN`, `WINGET_TOKEN`) and without it shows what it would have handed over and does nothing more; the release is published before either starts, and a prerelease reaches neither. CI writes formula and manifest for archives it packed itself and holds them against these (`scripts/check-package-managers.sh`). **The tap and the winget package themselves are not set up yet**: `brew install src-dbgr/tap/cfc` and `winget install src-dbgr.cfc` work once they are ([docs/cli.md](./docs/cli.md#package-managers)).

### Changed

- **A release whose tag is not the version of the workspace fails before it builds.** The binaries say the version of the workspace and the archives carry that of the tag, so the two were only the same as long as nobody tagged a commit with another version; `cargo binstall` asks for the archive of the version a manifest names. CI reads the version the same way on every system a release is built on (`scripts/crate-version.sh`).

### Fixed

- **A file name with a line feed no longer breaks the plain format or the list of `cfc plan`.** 0.7.0 escaped control characters in the names of the directory tree; the path that heads the block of a file in the plain format, and the lines `cfc` writes for a person (the files of `cfc plan` on standard output; on standard error what is left out, the warnings and the failures that name a path), still wrote a path with a line feed in it on two lines, the second of which read like a path of its own. Both now write the path by the rule of the tree (`sub/new\nline.txt` for a name with a line feed; `\r`, `\t`, `\u{1b}`, the Unicode line and paragraph separators), so a file is one heading line and one line of a plan. The rule is one function of the core, now public (`cfc_core::on_one_line`, in a module of its own), which the tree, the plain format and `cfc` share; the time of a header, which shows such a character as a space, goes by the same definition of the characters. The rule now also covers the characters that change the direction of the text (U+202A to U+202E, U+2066 to U+2069: `\u{202e}` in a name shows `exe.png` as `gnp.exe`), in the tree as well. Paths without such characters are unchanged, byte for byte; Markdown and XML were safe already and are unchanged; the JSON (`path`, `relative_path`, `display_path`) keeps the paths as they are.
- **Differences from git in the ignore files a scan reads beside the files of the project are gone.** They concern the ignore files above a `ROOT` below the root of its repository, which are read since 0.7.0, and the exclude file of a repository:
  - A pattern above `ROOT` that takes something back (`!keep.log` in `repo/.gitignore`) now also takes back what the global gitignore of the user hides, as it does for git, where the global file is the last to decide. `cfc repo/backend` left such a file out while `cfc repo` and git listed it. The global gitignore is still read once per scan: by the scan itself where a file above `ROOT` or the exclude file of its repository has a pattern that takes back, by its walk everywhere else, so that a run on a machine whose global gitignore hides `.DS_Store` costs what it did.
  - The exclude file of a repository whose `.git` is a file is read: for a linked worktree (`git worktree add`) the `info/exclude` of the repository it belongs to (its common directory), for a submodule the `info/exclude` of its own directory. Only a `.git` directory was looked into before, so `cfc worktree/backend` embedded what `info/exclude` hides. `ignored_from_above` names such a file by its own path.
  - The exclude file is found the same way wherever the repository begins: above `ROOT`, at `ROOT` (`cfc worktree`, `cfc repo/submodule`) or inside it (`cfc repo` with a submodule), so a run on a repository and a run on a directory of it list the same files. The scan reads the exclude file of a linked worktree and of a submodule itself (its walk finds the file only in a `.git` directory, where it goes on reading it); for that it asks each directory it goes on into for a `.git` entry, one `stat` per directory (about 2 % of a scan of 15,500 directories and 94,000 files, 25 ms of 1.25 s). A `.git` file or a `commondir` that is no regular file, or larger than a megabyte, names nothing and is not read.

  What this costs, where it applies: the global gitignore is read once, and so is the exclude file of a worktree or a submodule; the one in a `.git` directory is read by the walk and, for the repository that begins at `ROOT` and wherever the scan reads the global gitignore itself, a second time by the scan. The `.ignore` and `.gitignore` files of a directory of the project are read a second time (the walk has read them, and does not say whether they took an entry back) in a directory with an entry that a file above `ROOT`, an exclude file or the global gitignore read by the scan hides, once per such directory. A scan in which none of these hides anything reads no file twice.

  Still different from git: an anchored pattern of the global gitignore (`/build`) does not apply; `GIT_DIR`, `GIT_COMMON_DIR` and a `core.excludesFile` of the repository's configuration are not asked; and the exclude file of a linked worktree or a submodule *inside* `ROOT` (a `.git` file) takes back what the global gitignore hides only where the scan reads the global file itself; that of a `.git` directory inside `ROOT` does, as in 0.7.0.

  Tests hold this against `git ls-files --others --exclude-standard` in repositories git has made (where git is installed), with a home directory of their own for git and for the scan. Unchanged: a run that keeps to its project (the MCP server) reads neither the exclude file nor the global gitignore.

### Documentation

- `docs/cli.md` says which paths have the separators of the platform. It said so for `path` and that `relative_path` always has `/`, and nothing about `display_path`, while every example shows `/`: an editor plugin that compared `display_path` with a text built with `/` worked everywhere but on Windows, where it is `project\src\main.rs`. A new section, Path separators, lists every path of the JSON, of the progress events, of the document (the path that heads the block of a file is `display_path`) and of the lines of `cfc plan` for both kinds of platform, with a Windows example, and says what to compare (`relative_path`). Nothing in the output changes.

## [0.7.0] - 2026-12-06

### Highlights

- **`.git` is never part of a document any more.** A default run of `cfc`, of the MCP server and of the facade on a repository embedded the content of `.git`, including `.git/config`, which can hold credentials in the address of a remote. VCS metadata (`.git`, `.hg`, `.svn`, `.jj`) is now never listed; the MCP server also refuses to read it when a model names it, and refuses a root inside it.
- **A project below the root of its repository is scanned the way git sees it**: the ignore files of its parent directories apply up to the repository root, so `.env` or `*.pem` ignored in `repo/.gitignore` no longer reach a document of `repo/backend`.
- **Directories where files are named, and a tree of the selection**: `--file` and `--files-from` (and the MCP `files`) take folders, and `--tree selection` shows only what is embedded. A run of named entries scans only what is named: one file of the Linux kernel takes 14 ms instead of 1.2 s.
- Built for editor integrations: `cfc version --json` announces `directories_in_files`, `tree_selection` and `ignore_files_above`. Documents are those of 0.6.0 byte for byte apart from the VCS metadata, the parent ignore files and escaped control characters in tree names.

### Security

- **The content of `.git` is no longer scanned and embedded.** A scan listed `.git` like any other directory unless an ignore file named it, so a default run of `cfc`, of the MCP server (`plan`, `concat`) and of the facade (`Concat`) on a repository embedded its `.git/config` (which names the remotes, with the credentials somebody wrote into their addresses), its hooks and its `info/exclude`, and showed them in the tree. No scan lists what a version control system keeps for itself any more: `.git` (the directory, or the file a worktree or a submodule has in its place), `.hg`, `.svn` and `.jj`, at any depth, and what lies below them. This is decided in the core (`DirectoryScanner`), for every front end, and it is no ignore rule: it holds with `--no-ignore-files` (`use_ignore_files: false`, `Concat::ignore_files(false)`) as well, and no pattern takes such an entry back. A symbolic link that a scan finds and that leads into such a directory (`notes.txt -> .git/config`, which a cloned repository can bring along) is the same content under another name: no scan lists it either, in any mode, and the result names it (`skipped.reason` `vcs_metadata`, `ScanListing::links_into_vcs_metadata`). What is in there is embedded only if somebody names it, the file or a link to it (`cfc . --file .git/config`), like any file a scan does not list; the MCP server does not read it even then (next entry). **The default output changes** for a project that has such a directory and no ignore rule for it: the entries are gone from the tree and from the files. Beyond that the documents of this version are those of 0.6.0, byte for byte, where no ignore file above the root applies (measured on VS Code and the Linux kernel, in all three formats), with one exception that follows from the same rule: a symbolic link into such a directory that a scan finds was embedded and listed in the tree, and is now left out and reported. The application is unchanged as long as its ignore pattern `.git` (a default) is in place; with the pattern removed it does not show the directory any more either.

- **The MCP server does not read `.git` on the word of a model.** A file a call names is embedded even if no scan lists it, so `files: [".git/config"]` returned the configuration of the repository, with the token somebody wrote into the address of a remote. The names of a tool call are written by a model, which can be told by what it has read to name that file, and for a client without file access of its own the server is the only way to the disk. A run that keeps to its project (`Concat::keep_to_project`, which the server switches on for every call) now does not read what a version control system keeps for itself, whoever names it: a path of `files` that names `.git`, `.hg`, `.svn` or `.jj` or anything inside (at any depth, in any case of the letters, a file or a directory, the `.git` file of a worktree as well), and a link that leads there, named or found by the scan. The call does not fail: the entry is in `files` with `in_document: false`, `size: null` and the new `skipped.reason` `vcs_metadata` (`SkipReason::VcsMetadata`; a scan names such links in `ScanListing::links_into_vcs_metadata`), and the rest of the document is produced. Nothing of the entry is opened, and a named path is judged by its names alone. `cfc` and the application are unchanged: `cfc . --file .git/config` embeds the file, as a person asked for it. No other file is refused by its name: a `.env` that is named is embedded, by the server as by `cfc`.
  - The root of a call is no way around it. A `root` that is such a directory, lies in one or leads into one (`.git`, `.GIT`, `.git/info`, a link to `.git`) fails with the new `error.kind` `vcs_metadata` (`CoreError::VcsMetadata`, for every run that keeps to its project), whether it exists or not, so neither `files: ["config"]` nor `content_contains` reads what is in there. The path is judged by its names and by what the file system resolves it to (`cfc_core::lies_in_vcs_metadata`). The server does not start on a `--root` in such a directory. `cfc .git` still scans the directory it is given.

### Added

- `cfc version --json` names `ignore_files_above` among its `features`: this `cfc` applies the ignore files above `ROOT` up to the root of its repository and never lists what a version control system keeps for itself (the two entries under Security and Fixed). A tool that runs `cfc` can tell by the name whether a run on a directory of a repository hides what a run on the repository hides there.
- **A directory tree of the selection.** The tree of a document shows the whole project, whatever is selected, so a document of one file of a large project began with a tree of all of it. `cfc --tree selection`, `Concat::tree_scope(TreeScope::Selection)`, `RunOptions::tree_scope` and the argument `tree_scope` of the MCP tools make it a table of contents instead: the files the document has a block for and the directories that lead to them, whatever narrowed the selection down (a list of files, patterns, an extension, a search). The default stays the project (`--tree project`), also when files are named: a caller that asks for a few files with the tree of the project around them keeps getting it. `--tree` cannot be combined with `--no-tree`. `cfc version --json` announces `tree_selection`.
- **Directories where files are named.** `cfc --file` and `--files-from`, `Concat::only_files` and the `files` of the MCP tools take directories beside files, so a caller names the folders and files it wants in one run instead of planning the whole project and filtering by prefix. A named directory stands for the files the scan lists below it: the ignore files and patterns apply in it (naming `src` does not embed `src/target`), and the other filters apply to what it selects. A named file is still embedded even if the scan does not list it. A named directory the scan does not list (hidden by an ignore file or a pattern, inside a hidden directory, or `.git`) stands for no file: it is not walked on the word of the caller, the run does not fail, and the result names it with the new `skipped.reason` `ignored` (`SkipReason::Ignored`). `cfc version --json` announces the ability as `directories_in_files`. Naming a directory failed the run before (`not_a_file`, exit code 2); that kind is now only reported for what is neither a file nor a directory, by a run that keeps to its project.
- `ScanRequest::entries(root, paths)`: a scan of named files and directories of a project. It lists what a scan of the whole project lists of them and below them (the same items, by the same ignore rules, anchored at the root) and visits nothing else but the directories that lead to them, so its cost is that of what is named, not that of the project.

### Changed

- **A run of named files does not walk the project.** A run that is given its entries by name (`cfc --file`, `--files-from`, `Concat::only_files`, `files` of the MCP tools) scanned the whole project to embed one file of it. It now scans what is named (`ScanRequest::entries`): the named directories and the directories that lead to what is named, unless the document shows the project (a tree that is not left out and not that of the selection), which still takes a scan of all of it. One file of the Linux kernel (97,000 files) with `--no-tree`: 1.2 s → 14 ms; a list of 2,400 of its files: 1.23 s → 0.32 s; one file of VS Code: 311 ms → 15 ms. What such a run embeds, reports, leaves out and leaves aside is what it made of a scan of the whole project, byte for byte (a test holds the two against each other for selections and options of every kind). A run without named files, and the scan of the application, are untouched by this.

### Fixed

- **A project below the root of its repository is scanned the way git sees it.** Git applies the ignore files of every directory from the root of a repository down; a scan read only those inside the project, so with `.env` and `*.pem` in `repo/.gitignore`, `cfc repo/backend` embedded `repo/backend/.env`. A scan now also reads the `.gitignore` and `.ignore` files of the directories above the project, up to the root of its Git repository (the nearest directory above it with a `.git` entry, a directory or the file of a worktree or a submodule), and the `.git/info/exclude` of that repository. No ignore file above the repository is read, and a project in no repository has no rules above it. The files above decide about the entries of the project, not about the project: a directory that is named as the root is scanned also where the repository ignores it (`cfc node_modules/some-package`). `--no-ignore-files` (`Concat::ignore_files(false)`) switches them off with the others. **The default output changes** for a root below the root of a repository whose ignore files above it name something in it. This holds for `cfc`, the facade and the application (which opens a subdirectory of a repository with the rules of the repository now).
  - A run that has nothing to embed because the ignore files above the project hide every entry of it says so, and names the file. A home directory that is a repository with `*` in its `.gitignore` (dotfiles kept in git) empties every project below it, which is what git does and what 0.6.0 did not do: `cfc plan ~/dev/notes` listed the notes and now lists nothing. `cfc` writes a line to standard error, and the JSON of `concat` and of `plan` carries the new warning kind `ignored_from_above` (`path`: the ignore file); `plan --json` has the field `warnings` for it, as `concat --json` has; the MCP tools answer with the same objects. In the core: `ConcatPlan::hidden_by_ignore_files_above`, `Report::hidden_by_ignore_files_above`, and for every scan `ScanListing::hidden_from_above` (each ignore file above the project that hid entries, with their number). The file is named the way the project was named, as far as that spelling leads to it, and never in the verbatim form of Windows (`\\?\C:\...`): what the file system resolves a path to is for finding the repository, not for showing. The warning is given only for a run that is left with nothing; rules above that hide a part of a project are the rules of its repository at work. `--no-ignore-files` lists what they hide. The application does not show the hint yet.
  - A run that keeps to its project (`Concat::keep_to_project`, the MCP server) reads no ignore file above its project unless it is told where it may: `Concat::parent_ignore_files_within(Boundary)` (`DirectoryScanner::with_parent_ignore_files_within`, `RunOptions::parent_ignore_files_within`). The MCP server passes its roots, so a `root` below the root of its repository is seen as git sees it as far as the repository is served. The files are read going up from the project as long as the directory lies inside those directories and up to the root of the repository, each only if it is a regular file inside them (or a link to one); `.git/info/exclude` and the global gitignore stay unread. Nothing outside of them is looked at, not even to find the repository, so what a call lists does not depend on what lies outside the roots; where no repository begins inside them, the ignore files of every served directory above the project decide.
- **A file name with a line feed no longer breaks the directory tree.** A name may hold any character but `/` and NUL; written into the tree as it was, `sub/new\nline.txt` became two lines, the second of which looked like an entry of its own, in the plain format as in the code block of Markdown and the CDATA section of XML. A control character in a name is now shown escaped in the tree (`new\nline.txt`, `\r`, `\t`, `\u{1b}` for an escape character that would speak to a terminal), and so are the Unicode line and paragraph separators, so that every entry is one line. The estimate of a plan counts a name as the tree shows it. Trees of names without such characters are unchanged, byte for byte; the paths of the files (the headings of their blocks, the JSON) are untouched.

### Documentation

- docs/cli.md, for tools on Windows: a run is cancelled by Ctrl-C or by Ctrl-Break, and `cfc` handles both alike. The section named Ctrl-Break alone; the graceful stop of JVM tooling (the IntelliJ Platform) sends Ctrl-C. It now says which of the two a tool can send (Ctrl-Break for a child in a process group of its own), and that `Process.destroy()` on Windows sends neither.

## [0.6.0] - 2026-12-06

### Highlights

- **`cfc`, the core on the command line**: concatenate, plan and count tokens from the shell, from scripts and CI, with a JSON interface for tools (`--json`, `schema_version` 1) and documented exit codes. Streamed: the Linux kernel with token count in 3.5 s and 0.3 GiB. See [docs/cli.md](./docs/cli.md).
- **`cfc-mcp`, an MCP server**: the tools `plan`, `concat` and `count_tokens` for AI agents (Claude Code, Claude Desktop, JetBrains AI Assistant, Cursor, any MCP client), read-only and confined to the directories it is started with. See [docs/mcp.md](./docs/mcp.md).
- **`cfc-core` as a library**: a facade (`Concat`) from a directory to the document, formats Plain, Markdown and XML, streaming, cancellation, optional `serde`, `local-time` and `tokio` features with an awaitable facade.
- Both tools ship as archives per platform (`cfc-0.6.0-<target>`, with `cfc` and `cfc-mcp`; Linux also statically linked) with a `SHA256SUMS` file. The application and its output are unchanged.

### Added

- **`cfc-mcp`, an MCP server** (`crates/cfc-mcp`): `cfc` for AI agents, as tools of the Model Context Protocol over standard input and output (Claude Code, Claude Desktop, the AI Assistant of the JetBrains IDEs, Cursor, any MCP client). It holds no logic of the core and answers in the JSON of `cfc`. See [docs/mcp.md](./docs/mcp.md).
  - Three tools, all of them read-only: `plan` (which files a document would hold, which it would leave out and why, and how large it would be), `concat` (the document, with the summary of the run and on request its token count) and `count_tokens`. The arguments are the options of `cfc`; an argument a tool does not know is refused. The result of a tool is text for the model followed by the object `cfc --json` writes, which is its structured content as well; a failure is the error object of `cfc` as text, with `isError` (`error.kind`: `usage` for arguments that cannot be read, `outside_project`, `output_too_large`, ...), followed by a hint where the caller can do something about it. Each tool declares a `title` and the schema of its result (`outputSchema`).
  - It reads only inside the directories it is started with (`--root`, repeatable; default: the working directory). The root and the files of a call are followed step by step, links and `..` included, and refused at the first step out of those directories: nothing outside is looked at, so a path outside gets the same answer whether it exists or not, also where it would lead back in, and a path to a share of another machine is refused as it is written. A run keeps to its project: no symbolic link is followed out of it (`skipped.reason` `link_out_of_project`), nothing that is no file is opened (`special_file`), and of the ignore files only the `.gitignore` and `.ignore` files inside the project are read.
  - An answer larger than `--max-output` (default `4M`; a `concat` call can ask for less with `max_output_bytes`) is refused, not cut. The limit covers everything a result holds: the document or the summary, and the list of the files, as text and as structured content. The summary of a plan says what the `concat` of the same call would answer with.
  - A request the client cancels (`notifications/cancelled`) and a client that closes the connection cancel the run of the core; a request with a `progressToken` is sent the progress of its run.
  - Releases carry it in the archives of `cfc` (`cfc-<version>-<target>`), for the same platforms, for Linux also linked statically.
- The facade of `cfc-core` can be awaited (feature `tokio`): `Concat::run_async`, `write_to_async` and `plan_async`, `run_async` and `write_to_async` of a `ConcatPlan`, and `token_counter::count_tokens_async`. Like the async scan and generation they run the blocking functions on Tokio's blocking pool, turn a panic into `CoreError::WorkerFailed`, and cancel their work when the future is dropped. That now holds for everything a run does: a content search and a token count end with a future that is dropped as well.
- A run can keep to its project: with `Concat::keep_to_project(true)` (`DirectoryScanner::with_keep_to_project`) it opens nothing but regular files inside the project directory. A symbolic link that leads out of the project is not listed and nothing behind it is opened (not to tell text from binary, not by the content search, not for the document); the scan names it (`ScanListing::links_out_of_project`), the report and the plan list it with `SkipReason::LinkOutOfProject`, and naming it with `only_files` fails the run with `CoreError::OutsideProject`. An entry that is neither a file nor a directory (a FIFO, a socket, a device), which can hold its reader forever, is not opened either (`ScanListing::special_files`, `SkipReason::SpecialFile`; `CoreError::NotAFile` if it is named). Of the ignore files only the `.gitignore` and `.ignore` files inside the project are read, none through a link out of it, and neither the global gitignore of the user nor `.git/info/exclude`. The default is unchanged: `cfc` and the application read a link to a file wherever it leads, and the ignore files git reads.
- A file that is named for a run in several spellings the file system takes for the same (`src/main.rs` and `SRC/Main.rs` where the cases are not told apart) is embedded once, under the name the disk has for it (`Concat::only_files`, `cfc --file`, the `files` of the MCP tools).
- `cfc_core::Boundary`: whether a path lies inside a set of directories, for whoever has to decide that before anything is read. A path is followed step by step, links included, and the first step out ends it (`Place::Outside`), so nothing outside the directories is looked at, the answer is the same whether there is something out there or not, and a path on another file system (a share of another machine, a device) is outside as it is written. What is inside is answered as the disk spells it, whatever case or short name the path used. The run that keeps to its project and the MCP server decide by it.
- `cfc-interface` (`crates/cfc-interface`, lib `cfc_interface`), a library of what the front ends of the core say in the same words, used by `cfc` and by `cfc-mcp` and knowing neither: `options::RunOptions` (the options of a run, and the one place where they become a run of the facade), the objects of the JSON with constructors that make them from a report or a plan (`ConcatOutput::new`, `PlanOutput::new`, `TokensOutput::new`) and, on request, their JSON schemas, a failure and its kinds (`error`), `summary` (the sentence that sums up a run or a plan) and `size::parse_size`. `cfc-cli` is a binary only; the exit codes and the object of `cfc version` stay with it. The output of `cfc` is unchanged.
- **`cfc`, a command line tool** (`crates/cfc-cli`), for the shell, for scripts and CI, and for tools that run it as a process (an editor plugin, a script). It is the core without the window, so its document is the document of the application for the same selection. See [docs/cli.md](./docs/cli.md).
  - `cfc [concat] <ROOT>` writes the document to standard output or to `-o FILE`, with the options of the facade: `--format plain|markdown|xml`, `--ignore`, `--no-ignore-files`, `--include`, `--file`, `--ext`, `--name`, `--grep`, `--case-sensitive`, `--max-file-size`, `--binary-markers`, `--no-tree`, `--tree-ignore`, `--prune-empty-dirs`, `--absolute`, `--no-header` or `--timestamp`, `--max-output`, `--tokens`. `cfc plan <ROOT>` takes the same options and tells which files a run would embed, which it would leave out and why, and how large the document would be, without generating it. `cfc tokens [FILE]` counts the tokens (`cl100k_base`) of a file or of standard input.
  - The document is streamed, also with `--tokens`: VS Code (330 MB) with token count takes 1.0 s and 0.16 GiB, the Linux kernel (1.7 GB) 3.5 s and 0.3 GiB (in memory: 1.2 s and 0.4 GiB, 4.2 s and 1.8 GiB).
  - `-o FILE` is replaced only by a complete document (a temporary file beside it, then a rename): a failure, a document beyond `--max-output` or a signal leaves no partial file and does not touch the document of an earlier run. Ctrl-C, SIGTERM and SIGHUP cancel the run instead of killing the process. The temporary file is never readable by more than the file it replaces, a link is followed also to a file that does not exist yet, and whether `FILE` can be written is checked before the scan.
  - A `FILE` inside the project is left out of the document, so `cfc . -o context.txt` does not embed the document of the run before and grow with every run; the run says so (`warnings` in the JSON). The same holds for a link that is given as `FILE` and for the temporary files beside it, also those a killed run left behind.
  - A plan, the result of a run and its progress speak of the same entries: a symbolic link to a directory, which a scan lists and a document passes over, is reported as skipped (`directory`) instead of going missing from the result and the count.
  - `--files-from FILE|-` takes the files of a run as a list (one path per line, or NUL-separated with `-0`), for selections that do not fit on a command line.
  - `--json`, for every command: exactly one JSON object on standard output with `schema_version` (1), the files with what became of each (`relative_path`, `size`, `in_document`, `skipped.reason`: `binary`, `too_large`, `unreadable`), the size, the token count if asked for, the estimate and the sum of the file sizes of a plan, and on request the document itself (`--include-document`). A failure is `{"schema_version":1,"error":{"kind":...,"message":...,"path":...}}`. Within a schema version fields and values are only added.
  - `--progress` reports a run on standard error as one JSON object per line (`scan`, `file`, `warning`, `cancelling`, `error`), with or without `--json`. `cfc version --json` tells what a `cfc` can do (schema version, commands, formats, encodings, features).
  - Exit codes: 0 success, 1 failure at run time, 2 invalid arguments (also a pattern that is no glob, a `--file` outside the project), 3 the document would exceed `--max-output`, 130 interrupted or told to end, 141 the reader of standard output went away (`cfc . | head`: no message).
  - The types of the JSON and the mapping of failures to kinds are a library (`cfc_interface::json`, `cfc_interface::error`, see above), for other front ends of the core.
  - Releases carry it as an archive of its own per platform, `cfc-<version>-<target>.tar.gz` (`.zip` for Windows), beside the application; for Linux also linked statically (`x86_64-unknown-linux-musl`). A release has a `SHA256SUMS` file for all of its assets.
- `cfc_core::token_counter::TokenCountingWriter`: an `io::Write` that counts the tokens of the text written through it and passes the bytes on, so a document that is streamed (`Concat::write_to`) is counted without ever being in memory. The count is exactly that of `count_tokens` for the whole text, however the text is divided among the writes (a write may end inside a character): the text is cut by the same rule, with the same piece size. It counts on threads of its own, holds a bounded number of pieces, and is cancelled through a `CancellationToken`.
- `ConcatPlan::expected_files()`: what the report of a run is expected to list (every file that passes the filters, with the path the document shows for it), before a file is read.
- A run of the facade accounts for every selected entry: one that turns out to be a directory (a link to one) is in the `Report` with `SkipReason::Directory` and `in_document: false`, and the progress names it (`Progress::PassedOver`), so the count of a progress reaches the number of selected files and a report lists what its plan listed. The document, the generation and what the application shows are unchanged.
- `Concat::exclude_files`: files that are no part of a run (not embedded, not in the tree, not in the report), for what a run writes itself; `ConcatPlan::excluded()` names those that were left aside. `ReportedFile::size` is the size of a file as the scan found it, `ConcatPlan::selected_bytes()` the sum for the files of the document.
- `CoreError::Write` carries the `io::ErrorKind` of the failure (`kind`), so that a caller can tell a reader that closed its pipe from a disk that is full without reading the message.
- `cfc-core` has a facade for the common case: `cfc_core::Concat::new(root)` goes from a directory to the document, with builder methods for ignore patterns and whether the ignore files are respected, patterns to include, an explicit list of files, name, extension and content filters, the tree, relative or absolute paths, the size limits, the format, the header, cancellation and progress. `run()` returns the document with a `Report` (the files in it, the files left out and why, its size), `write_to(impl io::Write)` streams it, `plan()` tells what a run would embed and how large the document would be before a file is read. The facade is a composition of the building blocks, which stay public.
- Output formats besides the plain one: `Format::Markdown` (fenced code blocks; the fence is longer than every run of backticks in the content) and `Format::Xml` (CDATA sections; `]]>` is split, attribute values are escaped, characters XML cannot hold are replaced; a file without content is an empty element with `skipped="binary|too_large|unreadable"`). `Format::Plain` is the layout of the application, byte for byte, and the default. The application generates `Plain` as before.
- Streaming generation: `FileHandler::write` writes the document to an `io::Write` while it is generated (Linux kernel, 1.7 GB: peak memory 1.7 GiB → 0.2 GiB). `FileHandler::generate` is the same code into a `String`. The writer is never handed more than `max_output_size`, and after a refusal or a cancellation it holds the document up to the end of a complete part.
- Reproducible documents: `Header::Timestamp(text)` names the time of the header (kept on one line), `Header::None` leaves the header out. The default of the core is the time in UTC (`Header::Now`); the application keeps showing the local time (`Header::local_now()`).
- `CancellationToken`, a cloneable token that cancels a scan, a generation, a content search and a token count.
- Optional features of `cfc-core`, off by default: `serde` (the report of a run, `FileItem`, `ScanProgress`, `Format` and `SkipReason` can be serialized: the way to structured output) and `local-time` (the local time for the header, through `chrono`). Without features the core names neither Tokio, serde nor chrono among its dependencies (serde stays in the tree through the tokenizer `bpe`).
- `IgnoreRules::try_new` refuses a pattern that is not a valid glob (`IgnoreRules::new` keeps leaving it without effect, as the application relies on). The facade checks every pattern it is given this way, and checks the files it is given by name: inside the project, not behind a linked directory, not a directory.
- A scan names the files it left out for their size (`ScanListing::too_large`, `ScanSummary::too_large`), and can leave the ignore files out of its decision (`DirectoryScanner::with_ignore_files(false)`).

### Changed

- Breaking changes to the building blocks of `cfc-core` (the application is adapted; its behaviour, its output and its speed are unchanged):
  - Cancellation is a `&CancellationToken` (blocking) or a `CancellationToken` (async variants, `ContentSearchRequest::cancellation`, `ContentSearch::with_cancellation`) instead of an `AtomicBool`.
  - `CoreError` is `#[non_exhaustive]` and its variants have named fields (`Io { path, message }`, `WorkerFailed { message }`, `PathStrip { message }`, `OutsideProject { path }`); `CoreError::Write`, `CoreError::InvalidPattern { pattern, message }` and `CoreError::NotAFile { path }` are new. The messages are the same, except that of `OutputTooLarge`: the core names the limit in a fitting unit ("larger than the limit of 1.5 KiB") and leaves the advice to its caller; the application words its message itself, and what its user reads is unchanged.
  - `GenerationRequest` is `#[non_exhaustive]`: `GenerationRequest::new(root, files)` with defaults, `with_tree`, `with_format`, `with_header` and so on. `ScanListing` is `#[non_exhaustive]` as well.
  - The `GenerationObserver` trait is gone: `FileHandler::generate` takes a closure (`FnMut(&AppendedFile)`), which is also told why a file got a marker (`SkipReason`) and how large the document is. The progress callback of a scan is an `FnMut`.
  - `FileHandler::estimate_output_size` takes the format; `scan_in_batches` returns a `ScanSummary`.
  - `serde` and `chrono` are optional dependencies of the core (features `serde`, `local-time`).
- The order in which a document embeds its files (sorted by path) is defined once, in `cfc_core::select_files`, which the application and the facade both use.
- The example `concat` of `cfc-core` is a short example of the facade (plan, stream, count). What it had of a command line tool is `cfc` now.
- The message of `CoreError::OutsideProject` is neutral ("Outside the project: <path>"; it used to say "Not a directory of the project" also for a file). The application words its own text, as it does for a document that is too large, and what its user reads is unchanged.
- `cargo build` and `cargo test` in the root include the command line tool (a default member of the workspace); `cargo run` still starts the application (`default-run`).
- `cfc-core` no longer needs an async runtime: scan and generation are blocking functions (`DirectoryScanner::scan`, `scan_in_batches`, `FileHandler::generate`) that read ahead on threads of their own and have ended all of their work when they return. The async variants (`scan_async`, `scan_in_batches_async`, `generate_async`) are a thin layer behind the new feature `tokio`, which is off by default and which the application switches on. Output, token count and speed are unchanged.
- `FileHandler::generate_concatenated_content_simple` is now `FileHandler::generate`; `GenerationRequest` owns its paths; a scan returns a `ScanListing` (`items`, `active_ignore_patterns`) instead of a tuple; `CoreError::Join` is now `CoreError::WorkerFailed` and no longer tied to Tokio.
- A scan whose task is aborted now stops its walk as well: dropping the future of an async scan or generation cancels the blocking work behind it, also without the cancellation flag.

## [0.5.0] - 2026-12-05

### Highlights

- **Much faster on large projects**: scanning and generating the output of VS Code (22k files, 330 MB) takes 0.56 s instead of 1.18 s, of the Linux kernel (97k files, 1.7 GB) 2.4 s instead of 5.2 s; with the token count 1.2 s instead of 9.2 s and 4.5 s instead of 49 s. The output and the token count are exactly those of 0.4.0, the memory use is unchanged.

### Changed

- Generation reads the selected files ahead on a few threads (bounded by files and bytes) instead of one after the other; the output is byte for byte the same. VS Code (22k files, 330 MB): 1.18 s → 0.56 s for scan and generation; Linux kernel (97k files, 1.7 GB): 5.2 s → 2.4 s (M3 Max).
- Token counting uses a dedicated `cl100k_base` counter built on the `bpe` crate instead of `tiktoken-rs`; the count is exactly the same. VS Code output: 6.8 s → 0.5 s; Linux kernel output: 39 s → 2 s (M3 Max, up to 8 threads).
- The core (scanning, ignore rules, search, generation, token counting, file detection) is its own crate, `cfc-core`, in a Cargo workspace; the compiler now keeps it free of the UI and the application.
- A token count can also be cancelled inside a long line (only a single word that long is counted to its end).

### Fixed

- `scripts/release.sh` commits `Cargo.lock` together with the version.

### Security

- `cross-spawn` 7.1.2 in the UI tooling (GHSA-ghv9-86vm-4v8m, GHSA-m6qr-m48x-3xhh, GHSA-w3gc-668g-rf8f; development dependency only).

## [0.4.0] - 2026-11-23

### Highlights

- **Large projects stay fast**: the host sends only the visible window of the tree (about 55 kB per update instead of up to 130 MB at 500k files); a click costs well under a millisecond on the host. The scan publishes its results while it runs, and background events never hold the state lock for work on the whole list.
- **Deterministic IPC**: every command carries a session id and sequence number, every snapshot reports the last processed one; commands are one typed enum, malformed messages are refused uniformly, and snapshots can only be built under the state lock (enforced by the compiler).
- **Security**: strict Content Security Policy and `nosniff` on the app protocol, IPC accepted only from the app's own origin, `data:`/`blob:` navigation blocked, every path from the UI checked against the loaded project, config export without personal paths.
- **Accessibility**: WCAG AA contrast in both themes, accessible names, one tab stop for the tree (roving tabindex), Tab no longer swallowed.

### Added

- Incremental, explorable scan: the tree fills in while the deep scan runs; directories can be expanded and loaded during a scan.
- Output size estimate with a warning above 20 MiB and a refusal above 200 MiB.
- Typed save result (saved / cancelled / failed) and error toasts with the host's message.
- `Delete` on a tree row ignores it (macOS: `fn+⌫`); a notice when an entry cannot be ignored.
- `CFC_CONFIG_DIR` to use another configuration directory.
- A scan can be cancelled until it ends: once the first rows are listed, a compact bar above the tree shows the progress and the Cancel button.
- CI on Linux, macOS and Windows, MSRV check (Rust 1.88), dependency audits, WebKit E2E, initial-load bundle budget.

### Changed

- Ignore patterns follow `.gitignore` semantics everywhere (negation included) through one rule set; patterns from the ignore button are anchored at the project root and escaped.
- Content search, preview, generation and scan share one binary/text rule and one decoding rule (UTF-8, else Windows-1252 for legacy text).
- Expansion is owned by the host; expand/collapse is idempotent; "Expand all" only affects the directories the filters show.
- An unedited generated output is saved and copied from the host's bytes; save no longer sends the content back.
- Importing a configuration that names no directory (every exported file) keeps the loaded project and re-scans it with the imported settings; a file that names an existing directory opens it as before.
- Window geometry is stored in its own `window.json` (migrated once from `config.json`), in logical units.
- Monaco is loaded with the first preview and only its base editor worker is shipped (dist 12.6 MB → 4.6 MB).
- Upgraded wry 0.57, tao 0.37; the macOS menu uses objc2.

### Fixed

- Scans, generations, searches, previews and lazy loads that were superseded could overwrite newer state.
- A failed or cancelled rescan, a nonexistent dropped path or a directory change no longer loses the loaded project or the generated output.
- Lazy loading showed ignored files; ignore patterns added during a scan were re-added by its result.
- The window grew on every restart on HiDPI displays; geometry was not saved on Cmd+Q.
- `cargo test` wrote the developer's real configuration file.
- Path traversal through `loadDirectoryLevel`; unlisted paths could be selected or expanded.
- Text files with an extension that binary formats share (`.obj` Wavefront models, `.pdb`, `.bin`, `.db`, `.dat`, `.lib`) are embedded, previewed and searched again; their content decides.
- Adding a negation pattern (`!keep.log`) now asks for a re-scan instead of silently showing nothing.
- "Save to File" pressed in the moment a new output or a file preview replaced the shown output reported "no longer available"; the shown output is saved.
- Redo in text fields was lost half a second after an undo.
- A directory expanded while an ignore pattern was added stayed empty until it was collapsed and expanded again.
- Native file dialogs are attached to the window and no longer abort the process on macOS ("NSView to be inside a NSWindow").
- A content search that failed on its first run looked like "no matches"; the list now stays unfiltered and the error is shown.
- A failed load of the editor is reported with a toast; clipboard feedback is translated.

## [0.3.1] - 2025-09-28

### Changed

- Replaced Icons to match squircle shape

## [0.3.0] — 2025-09-07

### Highlights

- **GUI migration to Svelte 5 (Runes) + Vite**: declarative components, strict TypeScript, and a single source of truth in Svelte stores.
- **25k node scalability**: virtualized file tree and deterministic E2E benchmarks gate performance (flatten/apply, filtered view, jump-to-end).
- **Typed IPC contracts**: runtime-validated boundaries with precise request/response schemas; safer error mapping from Rust.
- **Security**: production-only Content Security Policy injected at build time.
- **Developer docs**: Architecture, IPC, Virtualization Patterns, and Svelte Runes guidelines.

### Added

- Svelte 5 component suite (Header, Sidebar, FileTree, PreviewPanel, StatusBar, Footer, Toasts) with a11y roles and full keyboard navigation.
- Virtualization layer for large trees (windowed rendering, overscan, stable keys).
- **Benchmarks (Playwright)** up to ~25k nodes with env thresholds:
  - `BMARK_FLATTEN_MS` (default 1500)
  - `BMARK_FILTER_MS` (default 500)
  - `BMARK_SCROLL_MS` (default 200)
- **Bundle budgets** (Brotli) with category breakdown and CI failure on breach (`src/ui/scripts/check-budgets.mjs`).
- **E2E bridge** for deterministic UI tests (`$lib/dev/e2eBridge.ts`, `$lib/dev/e2eShim.ts`) and performance hooks (`$lib/dev/budget.ts`).
- **Idle helper** (`$lib/dev/idle.ts`) for low-priority chores via `requestIdleCallback` (no speculative prewarm).
- Developer documentation:
  - `docs/architecture.md`
  - `docs/ipc.md`
  - `docs/virtualization.md`
  - `docs/svelte-runes-guidelines.md`
  - `docs/README.md` (entry point)

### Changed

- Build outputs: stable chunk names (`entryFileNames`, `chunkFileNames`, `assetFileNames`) and explicit `manualChunks` for `monaco`.
- Web worker format set to `iife` for improved WebKit/WKWebView stability.
- UI state refactored into strict, typed stores; components consume state declaratively (Runes), removing imperative DOM updates.
- IPC error propagation normalized (`src/core/error.rs` → typed errors in UI).

### Performance

- Virtualized list renders **O(visible)** rows with bounded overscan.
- Benchmarks pass on CI and local runs (see `src/ui/e2e/benchmarks.spec.ts`); no artificial sleeps, only deterministic barriers.
- No “idle prewarm”: avoided speculative work; only backgrounding non-critical tasks.

### Security

- **CSP (production only)** injected by a Vite HTML transformer plugin:
  - `default-src 'none'; script-src 'self'; worker-src 'self' blob:; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'none'; upgrade-insecure-requests`
  - Not applied in `vite dev` to keep HMR working.

### Tests

- Unit tests for utilities, tree expansion memory, and components (Vitest).
- E2E flows (Playwright): directory selection → filter → preview → generate → save.
- Accessibility sanity checks with Axe; configurable strictness via `E2E_A11Y_STRICT`.

### Docs

- Architecture diagram (Mermaid) and detailed patterns for IPC, virtualization, and Svelte Runes usage.
- CI budgets doc (`docs/ci-budgets.md`) references the budget checker and thresholds.

### Build / CI

- `npm ci` + reproducible installs; strict ESLint 9 flat config and `svelte-check --fail-on-warnings` wired into checks.
- Budget checker prints app/workers/entry Brotli sizes and fails on violations.
- Release pipeline unchanged; Vite injects CSP only on `build`.

### Migration Notes

- **No breaking changes** expected for end users; behavior and shortcuts retained.
- If you develop locally: run `npm run dev` inside `src/ui` for HMR; CSP is not enforced in dev.
- If you embed UI into the Rust binary: `npm run build` first, then `cargo build --release`.

## [0.2.0] - 2025-08-04

### Added

- **Architecture Improvements** for large directories:
  - **Proactive Scanning**: Implemented a two-phase scan (shallow scan for instant UI, deep scan in the background) for a highly responsive experience.
  - **Lazy Loading**: Directory contents are now loaded on-demand when a folder is expanded, drastically reducing initial load times.
  - **UI Virtualization**: The file tree now uses virtual scrolling, allowing it to render tens of thousands of files smoothly without lagging.
- **Undo/Redo Support**: Added undo (`Ctrl/Cmd+Z`) and redo (`Ctrl/Cmd+Shift+Z`) functionality for all text input fields.
- **Background Indexing Indicator**: A subtle status indicator is now shown in the status bar while the deep scan is running in the background.

### Changed

- **Core Scanning Engine**: Replaced `walkdir` and `globset` with the highly optimized `ignore` crate. This provides native `.gitignore` support out-of-the-box and significantly improves scanning speed.
- **Keyboard Handling**: Refactored all frontend keyboard shortcuts into a robust command pattern, improving reliability and maintainability.

### Fixed

- **UI Performance**: Resolved major UI freezes and slowdowns that occurred when loading large or complex directories.
- **Application Stability**: Prevented potential application crashes caused by unhandled global keyboard shortcuts (e.g., `Escape`).
- **CI Build**: Corrected a Clippy warning (`too_many_arguments`) and added missing system dependencies to the GitHub Actions workflow to ensure successful builds.

### Removed

- Removed `walkdir` and `globset` dependencies from `Cargo.toml`.

## [0.1.1] - 2025-07-30

### Fixed

- Major performance optimization to prevent UI freezes on large directories.
- Instant UI feedback for newly added ignore patterns.
- Consistent file and folder counts in the UI status panel.

### Technical

- Improved code quality by resolving all clippy lints for a cleaner CI build.

## [0.1.0] - 2025-07-28

### Added

- Initial release of Context File Concatenator
- Directory selection with native file dialog and drag & drop
- Interactive file tree with selection capabilities
- File filtering by name, extension, and content search
- Gitignore-style pattern matching for file exclusion
- Syntax highlighting with Monaco editor integration
- Configuration import/export functionality
- ASCII directory tree generation in output
- Support for relative and absolute file paths
- Cross-platform desktop application (Windows, macOS, Linux)
- Professional release pipeline with automated builds
- Platform-specific icons (ICO, ICNS, PNG)

[Unreleased]: https://github.com/src-dbgr/context-file-concat/compare/v0.10.0...HEAD
[0.10.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/src-dbgr/context-file-concat/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/src-dbgr/context-file-concat/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/src-dbgr/context-file-concat/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/src-dbgr/context-file-concat/releases/tag/v0.1.0
