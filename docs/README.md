# Developer Documentation

Welcome! This folder is the entry point for anyone touching the codebase. Start here:

- **[Architecture](./architecture.md)** — high-level system, module map, build & test pipeline, performance posture.
- **[IPC Contracts](./ipc.md)** — commands (UI → host), host calls and the state snapshot (host → UI), the rows of the tree and their window, and how to add a new command.
- **[Virtualization Patterns](./virtualization.md)** — the list of rows and its window on the host, rendering and viewport reporting in the UI, measurements, performance knobs.

- **[Command line](./cli.md)** — the tool `cfc`: commands and options, streams, exit codes, the JSON output with its schema and what is promised to stay stable.

For CI budgets see **[ci-budgets.md](./ci-budgets.md)**.
