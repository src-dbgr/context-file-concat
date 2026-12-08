# Security Policy

## Supported versions

Fixes go into the [latest release](https://github.com/src-dbgr/context-file-concat/releases/latest) of the desktop application, `cfc` and `cfc-mcp`, which are released together under one version. Older releases get no fixes: update to the latest one.

## Reporting a vulnerability

Report a vulnerability **privately**, through GitHub: [Report a vulnerability](https://github.com/src-dbgr/context-file-concat/security/advisories/new) (the tab **Security** of the repository, then **Report a vulnerability**). Do not open a public issue or a pull request for it.

A report is most useful with:

- the component (the desktop application, `cfc` or `cfc-mcp`), its version and the operating system,
- what an attacker has to control (a repository that is opened, the arguments of a run, a request of an MCP client) and what they gain by it,
- the steps, or a small project, that show it.

The answer comes in the advisory. A confirmed vulnerability is fixed in a new release and the advisory is published with it, with credit to the reporter unless they prefer not to be named.

## What counts

CFC reads projects that somebody else may have written. These are vulnerabilities:

- `cfc-mcp` reads outside the directories it was started for, or starts a process without `--git`, beyond what [docs/mcp.md](./docs/mcp.md#what-the-server-reads-the-security-model) lists as not covered,
- `cfc --keep-to-project` embeds, searches or lists anything but regular files inside its project, or writes its document through a link of the project that leads out of it ([docs/cli.md](./docs/cli.md#keeping-to-the-project)),
- the content of a project gets code to run, in the WebView of the application ([docs/architecture.md](./docs/architecture.md#security-of-the-webview)) or anywhere else, other than through git, where the documentation says so,
- a document is written where the user named no file.

Documented behaviour is not one, for example:

- without `--keep-to-project`, `cfc` follows a symbolic link to a file wherever it leads and opens a named pipe like a file, which holds the run until somebody writes to it,
- `cfc --changed` without `--keep-to-project`, and the changed files of the application, have git run the filters the repository configures ([docs/cli.md](./docs/cli.md#the-changed-files)),
- a document holds the selected files as they are, also a secret that no ignore file hides,
- what the paragraphs "does not cover" name, for `--keep-to-project` ([docs/cli.md](./docs/cli.md#keeping-to-the-project)) and for the MCP server ([docs/mcp.md](./docs/mcp.md#what-the-server-reads-the-security-model)).

The JetBrains plugin and the VS Code extension have repositories of their own, [src-dbgr/cfc-intellij](https://github.com/src-dbgr/cfc-intellij) and [src-dbgr/cfc-vscode](https://github.com/src-dbgr/cfc-vscode). What lies in the `cfc` they run is reported here.
