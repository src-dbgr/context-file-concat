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
#   BENCH_RUNS      measured runs per command (default: 10); 0 measures nothing
#                   and only runs every command once, for the sizes and the
#                   numbers of files (hyperfine is not needed then)
#   BENCH_WARMUP    runs before them that are not measured (default: 1)
#   BENCH_VARIANTS  what to measure, in this order (default: all of
#                   "cfc cfc-tokens yek code2prompt repomix repomix-default")
#   REPOMIX_EXTRA   further arguments for both variants of repomix, split at
#                   blanks (for example "--split-output 400mb")
#   REPOMIX_TOKEN_CACHE
#                   repomix keeps the token counts of files it has seen in a cache
#                   on disk; 0 (default here) switches it off, so that every run
#                   does the same work
#
# Results, in $BENCH_OUT:
#   <name>-<variant>.json   what hyperfine measured (every single run)
#   <name>-<variant>.stderr only for a command that failed: how long it ran, its
#                           exit code and all it wrote to standard error
#   <name>-env.txt          versions, the commits of the corpus and of the
#                           repository this script is in (which is not
#                           necessarily what $CFC was built from), the machine
#   <name>.md               the table: median, standard deviation, range, peak
#                           memory, the files in the document, its size and its
#                           tokens (cl100k_base, every document counted by
#                           `cfc tokens`)
#
# The files in a document are the blocks it has: for cfc the number its plan
# states, for the others the headings of the files, counted in the document (a
# file that holds a line which looks like such a heading counts twice).
#
# The JSON of hyperfine and the .stderr files hold the command lines, and with
# them the paths of this machine.
#
# Before a command is measured it is run once, to see whether the tool gets
# through the corpus at all. That costs the time of one run more: about a minute
# for code2prompt on the Linux kernel.
#
# Needs jq, and hyperfine unless BENCH_RUNS is 0. Build cfc first:
#   cargo build --release --locked -p cfc-cli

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
repomix_extra=()
read -r -a repomix_extra <<<"${REPOMIX_EXTRA:-}" || true

for number in "$runs" "$warmup"; do
    case "$number" in
    '' | *[!0-9]*)
        echo "BENCH_RUNS and BENCH_WARMUP are numbers of runs (0, 1, 2, ...)" >&2
        exit 2
        ;;
    esac
done
export REPOMIX_TOKEN_CACHE=${REPOMIX_TOKEN_CACHE:-0}

needed=("$cfc" jq)
if [ "$runs" -ne 0 ]; then
    needed+=("$hyperfine")
fi
for tool in "${needed[@]}"; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "$tool is not there (cfc: cargo build --release --locked -p cfc-cli)" >&2
        exit 1
    fi
done

mkdir -p "${BENCH_OUT:-bench-results}"
out=$(cd "${BENCH_OUT:-bench-results}" && pwd)

# hyperfine is given a command as one line, which it splits the way a shell does.
# A path with a control character in it (a line feed, say) does not get through
# that as what it is, so there is none; and where the locale is not UTF-8, bash
# writes the bytes of other than ASCII characters in a way hyperfine does not
# read, so there such a path is refused as well.
only_ascii() {
    local LC_ALL=C
    case "$1" in
    *[!\ -~]*) return 1 ;;
    esac
}
charmap=$(locale charmap 2>/dev/null || true)
for path in "$corpus" "$out" "$name" "$cfc" "$yek" "$code2prompt" "$repomix" "${REPOMIX_EXTRA:-}"; do
    case "$path" in
    *[[:cntrl:]]*)
        echo "a path or name with a control character in it cannot be measured" >&2
        exit 2
        ;;
    esac
    if [ "$charmap" != UTF-8 ] && ! only_ascii "$path"; then
        echo "a path or name with other than ASCII characters needs a UTF-8 locale (this one: ${charmap:-unknown})" >&2
        exit 2
    fi
done

# The documents are written here and removed again. Spotlight of macOS does not
# index a directory of this name, so it does not read them while the next run is
# measured.
work=$out/work-$$.noindex
mkdir "$work"
trap 'rm -rf "$work"' EXIT
# The tools run in an empty directory, so that none of them finds a configuration
# file of its own in the current one.
cd "$work"

# Sets `cmd` (the command line), `doc` (the document it writes), `tool` (the
# program) and `heading` (what the line that heads a file in the document looks
# like, for grep; empty for cfc, which is asked) for a variant.
variant() {
    case "$1" in
    cfc)
        # cfc leaves files above 20 MiB out unless told otherwise; the other tools
        # have no such limit (the Linux kernel has one such file).
        tool=$cfc doc=$work/cfc.txt heading=
        cmd=("$cfc" "$corpus" -q --max-file-size 1G -o "$doc")
        ;;
    cfc-tokens)
        tool=$cfc doc=$work/cfc-tokens.txt heading=
        cmd=("$cfc" "$corpus" -q --max-file-size 1G --tokens -o "$doc")
        ;;
    yek)
        # Without --output-name yek writes to standard output when that is not a
        # terminal; --max-size keeps it from cutting the document at 10 MB.
        tool=$yek doc=$work/yek/yek.txt heading='^>>>> '
        mkdir -p "$work/yek"
        cmd=("$yek" "$corpus" --no-config --max-size 100GB --tree-header
            --output-dir "$work/yek" --output-name yek.txt)
        ;;
    code2prompt)
        # Counts tokens on every run; there is no option to leave that out.
        tool=$code2prompt doc=$work/code2prompt.md heading='^`.*`:$'
        cmd=("$code2prompt" "$corpus" -q --encoding cl100k -O "$doc")
        ;;
    repomix)
        # The same work as `cfc --tokens`: the same encoding, no scan for secrets.
        tool=$repomix doc=$work/repomix.xml heading='^<file path="'
        cmd=("$repomix" "$corpus" --quiet --no-security-check
            --token-count-encoding cl100k_base -o "$doc"
            ${repomix_extra[@]+"${repomix_extra[@]}"})
        ;;
    repomix-default)
        # As it is installed: tokens in o200k_base and a scan for secrets.
        tool=$repomix doc=$work/repomix-default.xml heading='^<file path="'
        cmd=("$repomix" "$corpus" --quiet -o "$doc"
            ${repomix_extra[@]+"${repomix_extra[@]}"})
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
    if git -C "$repo" rev-parse HEAD >/dev/null 2>&1; then
        echo "script repository: $(git -C "$repo" rev-parse HEAD)"
    fi
    for other in rustc node "$hyperfine"; do
        if command -v "$other" >/dev/null 2>&1; then
            echo "$(basename "$other"): $(first_line "$other" --version)"
        fi
    done
    for other in "$yek" "$code2prompt" "$repomix"; do
        if command -v "$other" >/dev/null 2>&1; then
            echo "$(basename "$other"): $(first_line "$other" --version)"
        fi
    done
    echo "runs: $runs, warmup: $warmup, REPOMIX_TOKEN_CACHE=$REPOMIX_TOKEN_CACHE, REPOMIX_EXTRA=${REPOMIX_EXTRA:-}"
    echo "system: $(uname -srm)"
    if [ "$(uname -s)" = Darwin ]; then
        echo "os: $(sw_vers -productName) $(sw_vers -productVersion)"
        echo "cpu: $(sysctl -n machdep.cpu.brand_string), $(sysctl -n hw.ncpu) cores"
        if sysctl -n hw.perflevel1.physicalcpu >/dev/null 2>&1; then
            echo "cores: $(sysctl -n hw.perflevel0.physicalcpu) performance, $(sysctl -n hw.perflevel1.physicalcpu) efficiency"
        fi
        echo "memory: $(($(sysctl -n hw.memsize) / 1073741824)) GiB"
    else
        echo "cpu: $(grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^ *//'), $(getconf _NPROCESSORS_ONLN) cores"
        echo "memory: $(awk '/MemTotal/ { printf "%.0f GiB", $2 / 1048576 }' /proc/meminfo 2>/dev/null)"
    fi
} | tee "$out/$name-env.txt" >&2

# The figures of a result of hyperfine as cells of the table: 2.x keeps a summary
# per metric, 1.x the figures of the wall clock at the top of a result.
cells='
def s: . * 1000 | round / 1000 | tostring;
.results[0]
| (if .summary then
      { median: .summary.time_wall_clock.median, stddev: .summary.time_wall_clock.stddev,
        min: .summary.time_wall_clock.min, max: .summary.time_wall_clock.max,
        memory: (.summary.memory_peak_resident.max // null) }
   else
      { median, stddev, min, max, memory: ((.memory_usage_byte // []) | max) }
   end) as $r
| "\($r.median | s) | \($r.stddev // 0 | s) | \($r.min | s) – \($r.max | s) | "
  + (if $r.memory then ($r.memory / 1048576 | round | tostring) else "-" end)
'

table=$out/$name.md
{
    echo "| Variant | Median (s) | ± σ (s) | Range (s) | Peak memory (MiB) | Files | Document (bytes) | Tokens (cl100k_base) |"
    echo "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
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
    rm -f "$out/$name-$v.stderr"
    status=0
    SECONDS=0
    "${cmd[@]}" >/dev/null 2>"$work/stderr" || status=$?
    if [ "$status" -ne 0 ]; then
        {
            echo "command: ${cmd[*]}"
            echo "exit code: $status, after $SECONDS s"
            echo "standard error:"
            cat "$work/stderr"
        } >"$out/$name-$v.stderr"
        echo "== $v: failed on this corpus (exit code $status, after $SECONDS s), see $name-$v.stderr" >&2
        echo "| \`$v\` | failed (exit code $status, after $SECONDS s) | | | | | | |" >>"$table"
        continue
    fi
    if [ "$runs" -ne 0 ]; then
        "$hyperfine" -N --warmup "$warmup" --runs "$runs" \
            --export-json "$out/$name-$v.json" -n "$v" "$(printf '%q ' "${cmd[@]}")" >&2
        measured=$(jq -r "$cells" "$out/$name-$v.json")
    else
        measured="- | - | - | -"
    fi
    files=- bytes=- tokens=-
    if [ -f "$doc" ]; then
        if [ -n "$heading" ]; then
            files=$(LC_ALL=C grep -a -c -- "$heading" "$doc" || true)
        else
            files=$("$cfc" plan "$corpus" --json --max-file-size 1G | jq .counts.selected)
        fi
        bytes=$(wc -c <"$doc" | tr -d ' ')
        # The same counter for every document; one that is not UTF-8 has no count.
        tokens=$("$cfc" tokens "$doc" 2>/dev/null || echo "-")
    fi
    echo "| \`$v\` | $measured | $files | $bytes | $tokens |" >>"$table"
    rm -rf "$doc"
done

cat "$table"
