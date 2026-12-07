# Developer Documentation

Welcome! This folder is the entry point for anyone touching the codebase. Start here:

- **[Architecture](./architecture.md)** — high-level system, module map, build & test pipeline, performance posture.
- **[IPC Contracts](./ipc.md)** — commands (UI → host), host calls and the state snapshot (host → UI), the rows of the tree and their window, and how to add a new command.
- **[Virtualization Patterns](./virtualization.md)** — the list of rows and its window on the host, rendering and viewport reporting in the UI, measurements, performance knobs.

- **[Command line](./cli.md)** — the tool `cfc`: commands and options, streams, exit codes, the JSON output with its schema and what is promised to stay stable.
- **[MCP server](./mcp.md)** — `cfc-mcp`, the same for an AI agent: the tools, how to set it up in a client, what it reads and what it does not (the security model), limits, cancellation.

- **[Benchmarks](./benchmarks.md)** — `cfc` beside yek, code2prompt and repomix on VS Code and the Linux kernel: versions, commands, results, limitations, and how to repeat the measurement (`scripts/bench.sh`).

For CI budgets see **[ci-budgets.md](./ci-budgets.md)**.
