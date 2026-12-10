# Contributing

Bug reports, ideas, questions and pull requests are welcome. This page says how to build the project, which checks CI runs, and what a pull request should bring along.

- A **bug**, a **feature request** or a **question**: open an [issue](https://github.com/src-dbgr/context-file-concat/issues/new/choose) and choose the form for it.
- A **vulnerability**: not in an issue, see [SECURITY.md](./SECURITY.md).
- The **JetBrains plugin** and the **VS Code extension** have repositories of their own: [src-dbgr/cfc-intellij](https://github.com/src-dbgr/cfc-intellij) and [src-dbgr/cfc-vscode](https://github.com/src-dbgr/cfc-vscode). What `cfc` itself does wrong belongs here, whichever of them ran it.

## What is where

One Cargo workspace (Rust 1.88 or newer, see `rust-version` in `Cargo.toml`) and one npm project:

| Path | What |
| --- | --- |
| `src/` | The desktop application (the root package, `context-file-concat`) |
| `src/ui/` | Its frontend: Svelte 5, TypeScript, Vite (Node.js 24, npm 11) |
| `crates/cfc-core/` | The core: scanning, ignore rules, search, generation, token count |
| `crates/cfc-interface/` | What the command line tool and the MCP server share |
| `crates/cfc-cli/` | `cfc`, the command line tool |
| `crates/cfc-mcp/` | `cfc-mcp`, the MCP server |
| `crates/cfc-test-support/` | Helpers of the tests |
| `docs/` | The developer documentation, start at [docs/README.md](./docs/README.md) |

[docs/architecture.md](./docs/architecture.md) describes the layers and how they depend on each other.

## Building

`cfc` and `cfc-mcp` need the Rust toolchain and nothing else:

```sh
cargo build --release --locked -p cfc-cli    # target/release/cfc
cargo build --release --locked -p cfc-mcp    # target/release/cfc-mcp
cargo run -p cfc-cli -- --help
```

The application needs Node.js as well, and on Linux the development packages of GTK 3 and WebKitGTK 4.1 (the list for Ubuntu is in [`.github/actions/linux-deps`](./.github/actions/linux-deps/action.yml)):

```sh
cd src/ui
npm ci
npm run dev        # the Vite dev server and a debug build of the application, with hot reload
```

A release build embeds the bundle, so build that first:

```sh
cd src/ui && npm run build && cd ../..
cargo run --release
```

A debug build (`cargo run`) does not embed `src/ui/dist`; it loads the UI from the Vite dev server.

## The checks CI runs

CI ([`.github/workflows/ci.yml`](./.github/workflows/ci.yml)) runs on every pull request against `main`, the Rust job on Linux, macOS and Windows. Run locally what your change touches.

Rust, in the root:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
INSTA_UPDATE=no cargo test --locked --workspace --no-fail-fast
```

Clippy and the tests run on all three systems, the check of the formatting on Linux only. So do the next steps: a change to `cfc-core` also has to hold without its features and with all of them, and the documentation of the crates has to build without warnings:

```sh
cargo clippy -p cfc-core --no-default-features --all-targets --locked -- -D warnings
cargo test -p cfc-core --no-default-features --locked --no-fail-fast
cargo clippy -p cfc-core --all-features --all-targets --locked -- -D warnings
cargo test -p cfc-core --all-features --locked --no-fail-fast
RUSTDOCFLAGS="-D warnings" cargo doc -p cfc-core -p cfc-interface -p cfc-cli -p cfc-mcp --no-deps --locked --all-features
```

The tests run with `--no-fail-fast`: Cargo otherwise stops at the first test binary with a failure, and what the binaries after it would have found stays unseen.

Some tests compare against snapshots ([insta](https://insta.rs)). CI refuses a snapshot that differs (`INSTA_UPDATE=no`). If the difference is intended, accept it with `cargo insta review` (`cargo install cargo-insta`) and commit the snapshot.

The frontend, in `src/ui`:

```sh
npm run format:check       # Prettier
npm run lint               # ESLint, warnings are errors
npm run typecheck          # svelte-check, warnings are errors
npm test                   # unit tests
npm run test:contracts     # the IPC schema against the fixtures of the Rust side
npm run build
npm run test:e2e           # Playwright, in Chromium and WebKit
BUDGET_INIT_MS=1500 BUDGET_VTREE_MS=4000 npm run test:e2e:budgets   # runtime budgets, Chromium only, with the limits CI sets
npm run budget:bundle      # the size of the bundle, see docs/ci-budgets.md
```

The end-to-end tests need their browsers once: `npx playwright install chromium webkit`. A single engine is `npm run test:e2e -- --project=chromium`.

CI also builds with Rust 1.88 (`cargo check --locked --workspace --all-targets`), so do not use what only a newer toolchain has. A second workflow checks the dependencies against the advisory databases (`cargo audit` in the root, after `cargo install cargo-audit`; `npm run audit:deps` in `src/ui`).

## Commits

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org): a type, the part of the project in parentheses where one applies, and a sentence that says what is true after the commit.

```
fix(core): a special file in the place of a tracked one does not fail the changed files of a run that keeps to its project
feat(cli): --keep-to-project, a run that reads nothing but regular files inside the project
docs: only changed files and the token budget of the application, and what it runs git for
```

Types in use: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `ci`, `chore`. Scopes: `core`, `interface`, `cli`, `mcp`, `app`, `ui`, `e2e`, `deps`; several are separated by a comma (`feat(cli, mcp)`). A breaking change is marked with `!` (`refactor(core)!`). Commits of the type `release:` are the maintainer's: a pull request does not change the version.

## Pull requests

1. Branch from `main`. Branches are named like commits: `feat/token-budget`, `fix/app-robustness`, `docs/readme-overview`.
2. Keep a pull request to one subject, with tests for what it changes.
3. Update the documentation the change makes wrong: `README.md`, the page under `docs/` ([docs/cli.md](./docs/cli.md) for `cfc`, [docs/mcp.md](./docs/mcp.md) for `cfc-mcp`, [docs/ipc.md](./docs/ipc.md) for a command of the application), the README of the crate.
4. If a user can notice the change, add an entry under `## [Unreleased]` in [CHANGELOG.md](./CHANGELOG.md), in the section it belongs to (Added, Changed, Fixed, Security, Documentation).
5. Open the pull request against `main`. It is merged, with a merge commit, once it is reviewed and CI is green; the commits stay as they are, so each should stand alone.

The JSON of `cfc --json` and the results of the MCP tools are an interface other programs are built on. [docs/cli.md](./docs/cli.md#stability) says what is promised to stay stable within `schema_version` 1: add to it, do not change or remove what is there.

## License

By contributing you agree that your contribution is licensed under the [MIT License](./LICENSE) of the project.
