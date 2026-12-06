# The command line tool `cfc`

`cfc` is the Context File Concatenator without its window: it concatenates the files of a project into one document for a language model, tells beforehand what such a run would do, and counts tokens. It is made for three kinds of callers:

- **people** at a shell: the document on standard output or in a file, a summary on standard error;
- **scripts and CI**: exit codes that tell the failures apart, output that pipes;
- **tools** that run it as a process (an editor plugin, an MCP server): `--json` puts everything a caller wants to know into one JSON object with a versioned schema.

The tool holds no logic of its own. It reads its arguments, hands them to the facade of the core (`cfc_core::Concat`, see [`crates/cfc-core`](../crates/cfc-core/README.md)) and writes what comes back; which files are taken, how they are decoded and what a document looks like is decided by the core, for the tool exactly as for the desktop application.

- [Commands](#commands)
- [Streams](#streams)
- [Exit codes](#exit-codes)
- [The JSON output](#the-json-output) and its [stability](#stability)
- [Interrupts and the output file](#interrupts-and-the-output-file)
- [For tools that run `cfc`](#for-tools-that-run-cfc)

## Commands

```text
cfc [concat] <ROOT> [OPTIONS]     generate the document
cfc plan     <ROOT> [OPTIONS]     what a run would embed and how large it would be
cfc tokens   [FILE]               the tokens of a file or of standard input
```

`cfc <ROOT>` is `cfc concat <ROOT>`: a command line whose first argument (after `--json` and `--quiet`, which every command takes in any place) is not the name of a command is one of `concat`. A project in a directory called `plan` or `tokens` is `cfc ./plan` or `cfc concat plan`.

`cfc --help`, `cfc <command> --help` and `cfc --version` say the rest.

### `cfc concat`

Scans `ROOT` the way git sees it (`.gitignore`, `.ignore`, `.git/info/exclude` and the global gitignore are respected), selects every text file that passes the filters and writes the document: a header, the directory tree of the project, and the files in the order of their paths.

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
| `-o, --output FILE`  | the file, which is replaced only by a complete document (see [below](#interrupts-and-the-output-file)) |
| `--json`             | nowhere, unless `-o FILE` or `--include-document` is given; standard output carries the JSON         |
| `--include-document` | the field `document` of the JSON (needs `--json`, excludes `-o`)                                     |

What it is made of (shared with `cfc plan`, so that a plan is the plan of exactly that run):

| Option                   | Meaning                                                                                                        |
| ------------------------ | -------------------------------------------------------------------------------------------------------------- |
| `-f, --format FORMAT`    | `plain` (default; the layout of the desktop application), `markdown` or `xml`                                   |
| `--ignore PATTERN`       | ignore what the pattern matches (gitignore syntax), on top of the ignore files: not embedded, not in the tree   |
| `--no-ignore-files`      | do not respect `.gitignore` and `.ignore` files                                                                 |
| `--include PATTERN`      | embed only files the patterns match (gitignore syntax, read as "take"); the tree still shows the project        |
| `--file PATH`            | embed only this file, a path of the project relative to `ROOT`; taken as named even if the scan does not list it |
| `--ext EXTENSION`        | embed only files with this extension (`rs` or `.rs`)                                                            |
| `--name TEXT`            | embed only files whose name contains the text                                                                   |
| `--grep TEXT`            | embed only files whose content contains the text                                                                |
| `--case-sensitive`       | `--name` and `--grep` tell upper case from lower case                                                           |
| `--max-file-size SIZE`   | leave out files larger than this (default: 20 MiB)                                                              |
| `--binary-markers`       | give binary files a block with a marker instead of leaving them out                                             |
| `--no-tree`              | no directory tree                                                                                               |
| `--tree-ignore PATTERN`  | hide what the pattern matches from the tree, and from the tree only                                             |
| `--prune-empty-dirs`     | leave directories without files out of the tree                                                                 |
| `--absolute`             | head the files by their full paths instead of paths that begin with the name of the project                    |
| `--no-header`            | no header: nothing in the document depends on the time                                                          |
| `--timestamp TEXT`       | the time the header names (default: now, in UTC); with it a document is reproducible                            |
| `--max-output SIZE`      | give up if the document would be larger (exit code 3)                                                           |
| `--tokens`               | count the tokens of the document (`cl100k_base`); `concat` only                                                 |

`--ignore`, `--include`, `--file`, `--ext` and `--tree-ignore` may be given several times. A `SIZE` is a number of bytes, optionally followed by `K`, `M` or `G` (powers of 1024: `--max-output 4M`).

A pattern that is not a valid glob, a `--file` outside the project or behind a directory that is a symbolic link, and a `--file` that names a directory are refused before a file is read (exit code 2).

The document is streamed: it is written while it is generated and never held in memory as a whole, also with `--tokens` (the tokens are counted while the document passes; the count is exactly the one of `cfc tokens` for the finished file). Only `--include-document` builds it in memory, as the JSON has to carry it.

An output file inside the project is a file of the project: unless a pattern ignores it, the next run embeds the document of the run before.

### `cfc plan`

A dry run: scans and selects as `concat` does with the same options and stops there. Nothing is generated and no file is read for it: the sizes are those of the scan, which looks at the beginning of a file to tell text from binary and at nothing else. Only `--grep` reads the files, as it has to.

```sh
cfc plan . --ext rs               # the files of the document, one per line
cfc plan . --json | jq .estimated_bytes
```

Without `--json` the files the document would have a block for go to standard output, one per line, as the document would name them; what is left out and why, and the summary with the estimated size, go to standard error.

The estimate is made from the sizes of the files and is slightly on the high side (a few bytes per file) for files that have not changed since. Whether a file can be read shows when it is read: a plan lists a selected file as embedded, the run reports what became of it.

### `cfc tokens`

Counts the tokens (`cl100k_base`, special tokens included) of a file, or of standard input without an argument or with `-`. The text has to be UTF-8. Standard output is the number alone:

```sh
cfc tokens project.txt
git diff | cfc tokens
```

The text is counted while it is read, on several threads, and never held as a whole.

## Streams

|                  | standard output                                  | standard error                                   |
| ---------------- | ------------------------------------------------ | ------------------------------------------------ |
| `concat`         | the document (unless `-o FILE`)                  | one line of summary; `-q` leaves it out          |
| `plan`           | the files of the document, one per line          | what is left out, and the summary; `-q`          |
| `tokens`         | the number                                       | nothing                                          |
| any, `--json`    | one JSON object on one line, followed by a line feed | nothing                                      |
| a failure        | nothing more (with `--json`: the error object)   | `cfc: <message>` (with `--json`: nothing)        |

Standard output never carries anything but the result, so it can be piped; the texts on standard error are for people and may change. A command line that cannot be parsed is answered with the usage on standard error, or, if `--json` is among its arguments, with an error object on standard output like every other failure.

## Exit codes

| Code | Meaning                                                                                              | `error.kind` with `--json`                          |
| ---- | ---------------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| 0    | success (also `--help` and `--version`)                                                              | -                                                   |
| 1    | the run failed: something could not be read or written, a text to count is not UTF-8                 | `io`, `write`, `invalid_utf8`, `internal`           |
| 2    | the arguments are invalid, or name what cannot be: a pattern that is no glob, a `--file` that is not a file of the project | `usage`, `invalid_pattern`, `outside_project`, `not_a_file` |
| 3    | the document would be larger than `--max-output`                                                     | `output_too_large`                                  |
| 130  | interrupted (Ctrl-C)                                                                                 | `cancelled`                                         |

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
      "display_path": "project/docs/guide.md",
      "in_document": true,
      "skipped": null
    },
    {
      "path": "/home/me/path/to/project/logo.png",
      "display_path": "project/logo.png",
      "in_document": false,
      "skipped": { "reason": "binary" }
    }
  ],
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
| `tokens`          | object or `null` | `{ "encoding": "cl100k_base", "count": <number> }`; `null` without `--tokens`                              |
| `counts.embedded` | number           | files whose content is in the document                                                                     |
| `counts.skipped`  | number           | files whose content is not: left out, or in the document with a marker                                     |
| `files`           | array            | every file that passed the filters, sorted by path                                                         |
| `document`        | string or `null` | the document; `null` without `--include-document`                                                          |

A file:

| Field          | Type             | Meaning                                                                                                             |
| -------------- | ---------------- | ------------------------------------------------------------------------------------------------------------------- |
| `path`         | string or `null` | the path of the file, absolute, with the separators of the platform; `null` if it is not valid Unicode and so cannot be written into JSON unchanged |
| `display_path` | string           | the path the document shows for the file; always text (what is not valid Unicode in it is replaced by U+FFFD)       |
| `in_document`  | boolean          | `true` if the document has a block for the file: with its content, or with a marker if `skipped` is not `null`      |
| `skipped`      | object or `null` | why the content of the file is not in the document; `null` if it is                                                 |

`skipped.reason` is one of:

| `reason`     | Further fields                         | Meaning                                                                                  |
| ------------ | -------------------------------------- | ---------------------------------------------------------------------------------------- |
| `binary`     | -                                      | the file is binary; left out unless `--binary-markers`                                   |
| `too_large`  | `size`: the size of the file in bytes  | larger than `--max-file-size`; left out, or a marker if it was named with `--file`       |
| `unreadable` | `message`: what the system said        | it could not be read (deleted since the scan, access denied, a `--file` that is not there) |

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
  "counts": { "selected": 5, "left_out": 1 },
  "files": [
    {
      "path": "/home/me/path/to/project/docs/guide.md",
      "display_path": "project/docs/guide.md",
      "in_document": true,
      "skipped": null
    }
  ]
}
```

`root`, `format` and `files` are those of `concat`. `estimated_bytes` is what the document would weigh. `counts.selected` is the number of files the document would have a block for (`in_document`: `true`), `counts.left_out` the number of files that pass the filters and would be left out, with their reason. A selected file has `skipped`: `null`, as nothing has been read; if it turns out to be unreadable, the run says so.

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

### Errors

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
| `error.message` | string           | the same for a person; the wording may change                                           |
| `error.path`    | string or `null` | the path the failure is about; `null` if it is about none or the path is not valid Unicode |
| `error.pattern` | string           | only for `invalid_pattern`: the pattern as it was written                               |
| `error.limit`   | number           | only for `output_too_large`: the limit in bytes                                         |

| `kind`             | Exit code | When                                                                             |
| ------------------ | --------- | -------------------------------------------------------------------------------- |
| `usage`            | 2         | the command line is invalid                                                      |
| `invalid_pattern`  | 2         | a pattern of `--ignore`, `--include` or `--tree-ignore` is not a valid glob      |
| `outside_project`  | 2         | a `--file` is not below `ROOT`, or lies behind a directory that is a symbolic link |
| `not_a_file`       | 2         | a `--file` names a directory                                                     |
| `output_too_large` | 3         | the document would exceed `--max-output`                                         |
| `cancelled`        | 130       | the run was interrupted                                                          |
| `io`               | 1         | something could not be read: `ROOT` is no directory, the file of `tokens` is missing |
| `write`            | 1         | the output file or standard output could not be written                          |
| `invalid_utf8`     | 1         | the text of `tokens` is not UTF-8                                                |
| `internal`         | 1         | a failure inside the tool                                                        |

### Stability

`schema_version` stands for a promise. As long as it is `1`:

- no field described here is removed or renamed, and none changes its type or its meaning;
- fields may be **added**, to any object: a reader ignores fields it does not know;
- values may be **added** to the enumerations (`error.kind`, `skipped.reason`, `format`, `tokens.encoding`, `command`): a reader treats a value it does not know as "something else" (an unknown `error.kind` is a failure, an unknown `skipped.reason` a file without content);
- the exit codes keep their meaning, and a new `error.kind` gets one of them;
- the options and commands described here keep their names and meanings; options may be added.

A change that breaks one of these raises `schema_version`. Not covered: the texts for people (`error.message`, everything on standard error, the listing of `plan` without `--json`) and the layout of the document itself, which is the core's (`plain` is the layout of the desktop application; the formats are specified in the documentation of `cfc_core::Format`).

The schema is the tool's own (`crates/cfc-cli/src/json.rs`), not the serialized form of the core's types, so the core can change without the readers of this JSON noticing. Its tests parse the output of the binary and compare one object per command with a committed snapshot (`crates/cfc-cli/tests/`).

## Interrupts and the output file

`cfc concat -o FILE` writes the document to a temporary file beside `FILE` (`.<name>.<pid>.<n>.tmp`) and renames it to `FILE` when the document is complete and on disk. So `FILE` only ever holds a complete document: after a failure, a document beyond `--max-output` or an interrupt the temporary file is removed, and a document of an earlier run is still there, untouched. A link at `FILE` is followed (the file behind it is replaced), an existing file keeps its permissions, and a `FILE` that is no regular file (`/dev/null`, a named pipe) is written to directly.

Ctrl-C (SIGINT; on Windows also Ctrl-Break) does not kill `concat` or `plan`: it cancels the run. The scan, the content search, the generation and the token count stop at their next step, the temporary file is removed, and the command ends with exit code 130 and the error `cancelled`. A document that was going to standard output ends after a complete file block. A second Ctrl-C ends the process at once, for a run that cannot reach its next step (its output is a pipe nobody reads); a temporary file may stay behind then. `cfc tokens` has nothing to tidy up and is ended by an interrupt like any other process.

## For tools that run `cfc`

- Always pass `--json`, and read standard output to its end: one object. Decide by the exit code and by the presence of `error`; show `error.message` to the user, act on `error.kind`.
- Pass the same options to `plan` and to `concat`: a plan is then the plan of that run. `plan` is cheap (it is a scan; no file is read without `--grep`), so it can answer "what would this selection weigh" while the user is still choosing.
- To get the document, let `cfc` write it to a file (`-o`, atomically) and read `output` from the JSON, or ask for it in the JSON (`--include-document`) if it is small enough to be held twice. To learn only its size and token count, pass neither.
- To cancel, send the interrupt (SIGINT, or Ctrl-Break on Windows) and wait for the process: it ends with 130 and leaves no partial file. Killing it outright may leave a temporary file beside the output file.
- Pass `--timestamp` or `--no-header` where the document is compared or cached: everything else in it follows from the project.
- Paths in the JSON are absolute and have the separators of the platform. A file whose `path` is `null` has a name that is not valid Unicode; `display_path` still tells the user which one it is.
