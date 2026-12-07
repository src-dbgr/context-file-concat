# Benchmarks

How long `cfc` takes to turn a large repository into one document, beside three other tools that do the same: [yek](https://github.com/bodo-run/yek), [code2prompt](https://github.com/mufeedvh/code2prompt) and [repomix](https://github.com/yamadashy/repomix). Everything here is measured with the released command line tools and [`scripts/bench.sh`](../scripts/bench.sh), so it can be repeated; the numbers of the [README](../README.md) are taken from this page.

- [Setup](#setup)
- [Results](#results)
- [What the tools were asked to do](#what-the-tools-were-asked-to-do)
- [Limitations](#limitations)
- [Running it yourself](#running-it-yourself)

## Setup

| | |
| --- | --- |
| Machine | Apple M3 Max (16 cores: 12 performance, 4 efficiency), 64 GiB; the documents were written to the internal SSD (noted by hand, the rest is what the script records) |
| System | macOS 27.2.1 (Darwin 27.2.0, arm64) |
| `cfc` | 0.7.0, `cargo build --release --locked -p cfc-cli` with rustc 1.99.1 (the sources of the tag `v0.7.0`: the commit that was built differs from it in documentation and this script only) |
| yek | 0.26.0 |
| code2prompt | 4.3.0 |
| repomix | 1.19.0, on Node.js 26.13.1 |
| hyperfine | 2.0.0 |
| Date | 2026-12-07 |

The corpora are shallow checkouts of one commit each, without build output:

| Corpus | Commit | Files `cfc` embeds | Document |
| --- | --- | ---: | ---: |
| [VS Code](https://github.com/microsoft/vscode) | `add4101fc4740ca1a23b3177070f53fad1d24526` (2026-12-05) | 21,989 | 330 MB |
| [Linux kernel](https://github.com/torvalds/linux) | `8e5ca834ee396006ec90fb3b9e404bdb5e3357d7` (2026-12-05, after 7.4-rc5) | 97,249 | 1.69 GB |

Every command was run by hyperfine without a shell (`-N`), with the file cache warm: 2 warm-up runs and 10 measured runs for VS Code, 1 and 5 for the Linux kernel. Every tool wrote its document into a file on the same disk.

Numbers in the [CHANGELOG](../CHANGELOG.md) and in other pages of this folder come from earlier measurements, of earlier versions and with other settings; they are not from this series and need not agree with it.

## Results

Wall clock time as the median of the measured runs, ± the standard deviation; peak memory is the largest resident set of a run. "Tokens" is the size of the document each tool wrote, counted by one counter for all of them (`cfc tokens`, `cl100k_base`), to show how far the documents are the same; it is not what the tool itself reports.

### VS Code

| | Counts tokens | Time | Peak memory | Document | Tokens |
| --- | --- | ---: | ---: | ---: | ---: |
| `cfc` | no | 0.46 s ± 0.03 | 60 MiB | 330.4 MB | 84.0 M |
| yek | no | 0.89 s ± 0.01 | 1,353 MiB | 320.4 MB | 81.0 M |
| `cfc --tokens` | `cl100k_base` | 1.05 s ± 0.02 | 154 MiB | 330.4 MB | 84.0 M |
| repomix, no secret scan | `cl100k_base` | 4.37 s ± 0.13 | 4,821 MiB | 319.1 MB | 80.8 M |
| repomix, as installed | `o200k_base` | 6.03 s ± 0.16 | 4,616 MiB | 318.7 MB | 80.7 M |
| code2prompt | `cl100k_base` | 9.54 s ± 0.51 | 1,803 MiB | 325.8 MB | 82.8 M |

### Linux kernel

| | Counts tokens | Time | Peak memory | Document | Tokens |
| --- | --- | ---: | ---: | ---: | ---: |
| `cfc` | no | 1.87 s ± 0.03 | 186 MiB | 1,689 MB | 509.8 M |
| yek | no | 3.43 s ± 0.02 | 6,921 MiB | 1,684 MB | 508.3 M |
| `cfc --tokens` | `cl100k_base` | 3.74 s ± 0.16 | 253 MiB | 1,689 MB | 509.8 M |
| code2prompt | `cl100k_base` | 61.3 s ± 2.2 | 8,494 MiB | 1,685 MB | 508.8 M |
| repomix | | fails | | | |

repomix 1.19.0 does not get through the kernel: both variants end with exit code 1 and `Output size exceeds JavaScript string limit`, after 26 to 47 s, and the same with `--split-output 400mb` (`REPOMIX_EXTRA`). The script keeps the duration and the whole of standard error of a command that fails (`<name>-<variant>.stderr`).

Read side by side:

- Without a token count `cfc` takes about half the time of yek on both corpora.
- yek does not count tokens. Its run without a count is faster than the run of `cfc` with one: by 0.2 s on VS Code, by 0.3 s on the kernel.
- With a token count `cfc` is about 4 times as fast as repomix and 9 times as fast as code2prompt on VS Code, and 16 times as fast as code2prompt on the kernel.
- `cfc` streams the document; the others hold it in memory. That is the difference in the memory column, and it grows with the document.

## What the tools were asked to do

The commands, as `scripts/bench.sh` runs them (`$corpus` is the checkout, `$work` an empty directory):

```sh
cfc "$corpus" -q --max-file-size 1G -o "$work/cfc.txt"
cfc "$corpus" -q --max-file-size 1G --tokens -o "$work/cfc-tokens.txt"
yek "$corpus" --no-config --max-size 100GB --tree-header --output-dir "$work/yek" --output-name yek.txt
code2prompt "$corpus" -q --encoding cl100k -O "$work/code2prompt.md"
repomix "$corpus" --quiet --no-security-check --token-count-encoding cl100k_base -o "$work/repomix.xml"
repomix "$corpus" --quiet -o "$work/repomix-default.xml"      # "as installed"
```

Each tool is asked for the whole project in one document with a directory tree, in its own default format, and otherwise left at its defaults. Where the settings differ from the defaults, it is to make the work the same:

- **`cfc`**: `--max-file-size 1G`. By default `cfc` leaves files above 20 MiB out, which the other tools do not; the kernel has one such file (24.0 MB). VS Code has none.
- **yek**: `--max-size 100GB`, as yek otherwise cuts the document at 10 MB; `--output-name`, as yek otherwise writes to standard output when that is no terminal (under hyperfine: to nowhere).
- **repomix**: measured twice. Once as installed, which counts tokens in `o200k_base` and scans every file for secrets; once with the encoding `cfc` and code2prompt use and without the scan, which is the row to compare with `cfc --tokens`. Its cache of token counts was switched off (`REPOMIX_TOKEN_CACHE=0`), see below.
- **code2prompt**: counts tokens on every run; it has no option to leave that out, so it has no row without a count.

The tools do not select exactly the same files. All of them respect `.gitignore` and leave binary files out, each by its own rules, and yek and repomix have lists of their own of what does not belong in a document; code2prompt and yek leave hidden files out, `cfc` embeds them (apart from `.git`).

| Files in the document | `cfc` | yek | code2prompt | repomix |
| --- | ---: | ---: | ---: | ---: |
| VS Code | 21,989 | 20,770 | 21,324 | 21,001 |
| Linux kernel | 97,249 | 97,116 | 97,252 | - |

(As the script counts them, in a run of its own with `BENCH_RUNS=0`: for `cfc` the number `cfc plan --json` states, for the others the headings of the files in the document. A file that holds a line which looks like such a heading counts twice, so these three numbers may be slightly high. repomix as installed has 20,985: its scan for secrets takes 16 files out.) The documents differ by at most 4 % in size, and `cfc` writes the largest one on both corpora.

## Limitations

- **One machine, one operating system.** The ratios on Linux, on Windows, on a disk that is slower or with fewer cores may be different. Nothing here was measured with a cold file cache; a first run after a boot is slower for every tool.
- **The machine was not idle.** It is a desktop with its usual background processes, and other work ran on it during the measurement. The whole series was run twice; the medians of the two passes differ by at most 7 %, which is the precision to read these numbers with. The tables show the second pass.
- **Two corpora, both large.** For a project of a few hundred files every one of these tools is done in a fraction of a second, and the time to start the process and, with a token count, to load the vocabulary is most of it: for the `crates` directory of this repository (84 files, 1.3 MB) `cfc` took 0.016 s and `cfc --tokens` 0.27 s (median of 20 runs).
- **The token cache of repomix.** repomix keeps the token counts of files it has seen in a cache on disk. It was switched off so that every run does the same work, which is what a first run costs. With the cache, repeated runs over the unchanged VS Code checkout took 3.30 s ± 0.66 instead of 4.37 s.
- **The token counts are not the same number.** `cfc` and code2prompt count the document in `cl100k_base`; repomix counts in `o200k_base` unless told otherwise. The time to count is compared here, not the counts.
- **yek had no history to order by.** yek puts the files it takes for the important ones last, and reads the history of the repository for that. The corpora are shallow checkouts of one commit, so there was next to nothing to read; on a full clone yek has more to do.
- **Peak memory is that of one process.** It is the largest resident set hyperfine reports for the command (`ru_maxrss`), not a sum over processes. `cfc`, yek and code2prompt are one process each. repomix 1.19.0 runs its workers (reading the files, the token count, the scan for secrets) as threads of one process, so its figure includes them; only short-lived helper processes (git) are not in it.
- **Speed is one property.** The tools differ in what they are for: repomix scans for secrets and can compress code, code2prompt has templates, yek orders files by importance. None of that is measured.

## Running it yourself

Needed: `cfc` built from the tag `v0.7.0` of this repository, [hyperfine](https://github.com/sharkdp/hyperfine) and `jq`, and whichever of the other tools are to be measured (one that is not installed is left out). The versions of this page, installed into a directory of their own, with the commands run from the root of this repository (repomix ran on Node.js 26.13.1; `npm install` pins repomix itself, not what it depends on, so those packages may be newer than the ones measured):

```sh
git worktree add ../cfc-0.7.0 v0.7.0
cargo build --release --locked -p cfc-cli --manifest-path ../cfc-0.7.0/Cargo.toml
export CFC="$PWD/../cfc-0.7.0/target/release/cfc"

cargo install --locked --root ../bench-tools hyperfine@2.0.0 yek@0.26.0 code2prompt@4.3.0
npm install --prefix ../bench-tools repomix@1.19.0
export PATH="$PWD/../bench-tools/bin:$PWD/../bench-tools/node_modules/.bin:$PATH"
```

The corpora, as shallow checkouts of the commits of this page, beside the repository and not inside it:

```sh
git init ../vscode
git -C ../vscode fetch --depth 1 https://github.com/microsoft/vscode.git add4101fc4740ca1a23b3177070f53fad1d24526
git -C ../vscode checkout FETCH_HEAD

git init ../linux
git -C ../linux fetch --depth 1 https://github.com/torvalds/linux.git 8e5ca834ee396006ec90fb3b9e404bdb5e3357d7
git -C ../linux checkout FETCH_HEAD
```

The measurement, from the root of this repository:

```sh
BENCH_RUNS=10 BENCH_WARMUP=2 scripts/bench.sh ../vscode
BENCH_RUNS=5 BENCH_WARMUP=1 scripts/bench.sh ../linux
```

The script writes into `./bench-results` (or `$BENCH_OUT`): `<name>-<variant>.json` with every single run as hyperfine measured it, `<name>-env.txt` with the versions, the commits of the corpus and of the repository the script is in, and the machine, and `<name>.md` with the table. `CFC`, `YEK`, `CODE2PROMPT`, `REPOMIX` and `HYPERFINE` name the programs if they are not on the `PATH`; `BENCH_VARIANTS` chooses what is measured, `BENCH_RUNS=0` only counts files, bytes and tokens. The JSON files hold the command lines with the paths of the machine, which is why `bench-results` is not under version control. The head of the script says the rest.
