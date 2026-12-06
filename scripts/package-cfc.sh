#!/usr/bin/env bash
# Packs the command line tool `cfc` and the MCP server `cfc-mcp` for a release: the
# two binaries with their READMEs (README.md is that of `cfc`, README-mcp.md that
# of `cfc-mcp`), the licence and the licence of the vocabulary of the token count
# (which both binaries embed), as cfc-<version>-<target>.tar.gz (.zip for Windows).
#
#   scripts/package-cfc.sh <target> <version>
#
# The binaries are taken from target/<target>/release (set CFC_BIN_DIR for another
# place); build them first, each by itself, so that each has the core with the
# features it asks for and no others:
#   cargo build --locked --release --target <target> -p cfc-cli
#   cargo build --locked --release --target <target> -p cfc-mcp
#
# Leaves the directory cfc-<version>-<target>/ beside the archive (to run what was
# packed) and prints the name of the archive, and nothing else, to standard output.
# Used by .github/workflows/release.yml, which is why it lives in a file: every
# target is packed the same way.

set -euo pipefail

if [ $# -ne 2 ]; then
    echo "usage: $0 <target> <version>" >&2
    exit 2
fi
target=$1
version=$2

cd "$(dirname "$0")/.."
bin_dir=${CFC_BIN_DIR:-target/$target/release}
name="cfc-$version-$target"

case "$target" in
*windows*) binaries=(cfc.exe cfc-mcp.exe) ;;
*) binaries=(cfc cfc-mcp) ;;
esac
for binary in "${binaries[@]}"; do
    if [ ! -f "$bin_dir/$binary" ]; then
        echo "$bin_dir/$binary is not there: build it first" >&2
        exit 1
    fi
done

rm -rf "$name"
mkdir "$name"
for binary in "${binaries[@]}"; do
    cp "$bin_dir/$binary" "$name/"
done
cp crates/cfc-cli/README.md LICENSE \
    crates/cfc-core/src/token_counter/cl100k_base.vocab.LICENSE "$name/"
cp crates/cfc-mcp/README.md "$name/README-mcp.md"

case "$target" in
*windows*)
    archive="$name.zip"
    rm -f "$archive"
    7z a "$archive" "$name" >&2
    ;;
*)
    archive="$name.tar.gz"
    tar -czf "$archive" "$name"
    ;;
esac
echo "$archive"
