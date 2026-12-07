#!/usr/bin/env bash
# Measures how long `cfc` and three other tools of its kind (yek, code2prompt,
# repomix) take to turn one directory into one document, with hyperfine. The
# numbers of docs/benchmarks.md were made with it.
#
#   scripts/bench.sh <corpus-dir> [<name>]
#
# <corpus-dir> is the project to concatenate (a checkout of VS Code, of the Linux
# kernel, ...), <name> what the result files are called (default: the name of the
# directory). Every tool writes its document into a file below the output
# directory; a tool that is not installed, or that fails on the corpus, is left
# out and named.
#
# Environment:
#   CFC, YEK, CODE2PROMPT, REPOMIX, HYPERFINE
#                   the programs (default: target/release/cfc of this repository,
#                   the others from PATH)
#   BENCH_OUT       where the results go (default: ./bench-results)
#   BENCH_RUNS      measured runs per command (default: 10)
#   BENCH_WARMUP    runs before them that are not measured (default: 1)
#   BENCH_VARIANTS  what to measure, in this order (default: all of
#                   "cfc cfc-tokens yek code2prompt repomix repomix-default")
#   REPOMIX_TOKEN_CACHE
#                   repomix keeps the token counts of files it has seen in a cache
#                   on disk; 0 (default here) switches it off, so that every run
#                   does the same work
#
# Results, in $BENCH_OUT:
#   <name>-<variant>.json   what hyperfine measured (every single run)
#   <name>-env.txt          versions, the commit of the corpus, the machine
#   <name>.md               the table: median, standard deviation, range, peak
#                           memory, size of the document and its tokens
#                           (cl100k_base, every document counted by `cfc tokens`)
#
# Needs hyperfine and jq. Build cfc first: cargo build --release --locked -p cfc-cli

set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
    echo "usage: $0 <corpus-dir> [<name>]" >&2
    exit 2
fi
if [ ! -d "$1" ]; then
    echo "$1 is not a directory" >&2
    exit 2
fi
corpus=$(cd "$1" && pwd)
name=${2:-$(basename "$corpus")}
repo=$(cd "$(dirname "$0")/.." && pwd)

cfc=${CFC:-$repo/target/release/cfc}
yek=${YEK:-yek}
code2prompt=${CODE2PROMPT:-code2prompt}
repomix=${REPOMIX:-repomix}
hyperfine=${HYPERFINE:-hyperfine}
runs=${BENCH_RUNS:-10}
warmup=${BENCH_WARMUP:-1}
variants=${BENCH_VARIANTS:-cfc cfc-tokens yek code2prompt repomix repomix-default}
export REPOMIX_TOKEN_CACHE=${REPOMIX_TOKEN_CACHE:-0}

for tool in "$cfc" "$hyperfine" jq; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "$tool is not there (cfc: cargo build --release --locked -p cfc-cli)" >&2
        exit 1
    fi
done

mkdir -p "${BENCH_OUT:-bench-results}"
out=$(cd "${BENCH_OUT:-bench-results}" && pwd)
# The documents are written here and removed again. Spotlight of macOS does not
# index a directory of this name, so it does not read them while the next run is
# measured.
work=$out/work-$$.noindex
mkdir "$work"
trap 'rm -rf "$work"' EXIT
# The tools run in an empty directory, so that none of them finds a configuration
# file of its own in the current one.
cd "$work"

# Sets `cmd` (the command line), `doc` (the document it writes) and `tool` (the
# program) for a variant.
variant() {
    case "$1" in
    cfc)
        # cfc leaves files above 20 MiB out unless told otherwise; the other tools
        # have no such limit (the Linux kernel has one such file).
        tool=$cfc doc=$work/cfc.txt
        cmd=("$cfc" "$corpus" -q --max-file-size 1G -o "$doc")
        ;;
    cfc-tokens)
        tool=$cfc doc=$work/cfc-tokens.txt
        cmd=("$cfc" "$corpus" -q --max-file-size 1G --tokens -o "$doc")
        ;;
    yek)
        # Without --output-name yek writes to standard output when that is not a
        # terminal; --max-size keeps it from cutting the document at 10 MB.
        tool=$yek doc=$work/yek/yek.txt
        mkdir -p "$work/yek"
        cmd=("$yek" "$corpus" --no-config --max-size 100GB --tree-header
            --output-dir "$work/yek" --output-name yek.txt)
        ;;
    code2prompt)
        # Counts tokens on every run; there is no option to leave that out.
        tool=$code2prompt doc=$work/code2prompt.md
        cmd=("$code2prompt" "$corpus" -q --encoding cl100k -O "$doc")
        ;;
    repomix)
        # The same work as `cfc --tokens`: the same encoding, no scan for secrets.
        tool=$repomix doc=$work/repomix.xml
        cmd=("$repomix" "$corpus" --quiet --no-security-check
            --token-count-encoding cl100k_base -o "$doc")
        ;;
    repomix-default)
        # As it is installed: tokens in o200k_base and a scan for secrets.
        tool=$repomix doc=$work/repomix-default.xml
        cmd=("$repomix" "$corpus" --quiet -o "$doc")
        ;;
    *)
        echo "unknown variant: $1" >&2
        exit 2
        ;;
    esac
}

first_line() {
    "$@" 2>&1 | head -n 1 || true
}

{
    echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "corpus: $name"
    if git -C "$corpus" rev-parse HEAD >/dev/null 2>&1; then
        echo "corpus commit: $(git -C "$corpus" rev-parse HEAD) ($(git -C "$corpus" log -1 --format=%cI))"
    fi
    echo "cfc: $(first_line "$cfc" --version)"
    echo "hyperfine: $(first_line "$hyperfine" --version)"
    for other in "$yek" "$code2prompt" "$repomix"; do
        if command -v "$other" >/dev/null 2>&1; then
            echo "$(basename "$other"): $(first_line "$other" --version)"
        fi
    done
    echo "runs: $runs, warmup: $warmup, REPOMIX_TOKEN_CACHE=$REPOMIX_TOKEN_CACHE"
    echo "system: $(uname -srm)"
    if [ "$(uname -s)" = Darwin ]; then
        echo "os: $(sw_vers -productName) $(sw_vers -productVersion)"
        echo "cpu: $(sysctl -n machdep.cpu.brand_string), $(sysctl -n hw.ncpu) cores"
        echo "memory: $(($(sysctl -n hw.memsize) / 1073741824)) GiB"
    else
        echo "cpu: $(grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^ *//'), $(getconf _NPROCESSORS_ONLN) cores"
        echo "memory: $(awk '/MemTotal/ { printf "%.0f GiB", $2 / 1048576 }' /proc/meminfo 2>/dev/null)"
    fi
} | tee "$out/$name-env.txt" >&2

# One row of the table from a result of hyperfine: 2.x keeps a summary per metric,
# 1.x the figures of the wall clock at the top of a result.
row='
def s: . * 1000 | round / 1000 | tostring;
.results[0]
| (if .summary then
      { median: .summary.time_wall_clock.median, stddev: .summary.time_wall_clock.stddev,
        min: .summary.time_wall_clock.min, max: .summary.time_wall_clock.max,
        memory: (.summary.memory_peak_resident.max // null) }
   else
      { median, stddev, min, max, memory: ((.memory_usage_byte // []) | max) }
   end) as $r
| "| `\($variant)` | \($r.median | s) | \($r.stddev // 0 | s) | \($r.min | s) – \($r.max | s) | "
  + (if $r.memory then ($r.memory / 1048576 | round | tostring) else "-" end)
  + " | \($bytes) | \($tokens) |"
'

table=$out/$name.md
{
    echo "| Variant | Median (s) | ± σ (s) | Range (s) | Peak memory (MiB) | Document (bytes) | Tokens (cl100k_base) |"
    echo "| --- | ---: | ---: | ---: | ---: | ---: | ---: |"
} >"$table"

for v in $variants; do
    variant "$v"
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "== $v: $tool is not installed, left out" >&2
        continue
    fi
    echo "== $v: ${cmd[*]}" >&2
    # A run that is not measured: it shows whether the tool gets through the
    # corpus at all.
    if ! "${cmd[@]}" >/dev/null 2>"$work/stderr"; then
        echo "== $v: failed on this corpus:" >&2
        tail -n 5 "$work/stderr" >&2
        echo "| \`$v\` | failed | | | | | |" >>"$table"
        continue
    fi
    "$hyperfine" -N --warmup "$warmup" --runs "$runs" \
        --export-json "$out/$name-$v.json" -n "$v" "$(printf '%q ' "${cmd[@]}")" >&2
    bytes=$(wc -c <"$doc" | tr -d ' ')
    # The same counter for every document; one that is not UTF-8 has no count.
    tokens=$("$cfc" tokens "$doc" 2>/dev/null || echo "-")
    jq -r --arg variant "$v" --arg bytes "$bytes" --arg tokens "$tokens" "$row" \
        "$out/$name-$v.json" >>"$table"
    rm -rf "$doc"
done

cat "$table"
