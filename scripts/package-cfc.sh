#!/usr/bin/env bash
# Packs the command line tool `cfc` for a release: the binary with its README, the
# licence and the licence of the vocabulary of the token count (which the binary
# embeds), as cfc-<version>-<target>.tar.gz (.zip for Windows).
#
#   scripts/package-cfc.sh <target> <version>
#
# The binary is taken from target/<target>/release (set CFC_BIN_DIR for another
# place); build it first: cargo build --locked --release --target <target> -p cfc-cli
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
*windows*) binary=cfc.exe ;;
*) binary=cfc ;;
esac
if [ ! -f "$bin_dir/$binary" ]; then
    echo "$bin_dir/$binary is not there: build it first" >&2
    exit 1
fi

rm -rf "$name"
mkdir "$name"
cp "$bin_dir/$binary" "$name/"
cp crates/cfc-cli/README.md LICENSE \
    crates/cfc-core/src/token_counter/cl100k_base.vocab.LICENSE "$name/"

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
