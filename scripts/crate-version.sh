#!/usr/bin/env bash
# Prints the version of a crate of the workspace as Cargo sees it, or checks that it
# is the one expected.
#
#   scripts/crate-version.sh <crate>              prints the version
#   scripts/crate-version.sh <crate> <expected>   fails unless it is <expected>
#
# A release is of the version of the workspace: the binaries say that version, the
# archives carry that of the tag, and `cargo binstall` asks for the archive of the
# version a manifest names. .github/workflows/release.yml holds its tag against the
# version with this before it builds, scripts/check-binstall-metadata.sh every
# archive; CI runs it on every system a release is built on, so that a release is
# not the first to read the version there.
#
# The one place the version is read at, because reading it has a trap: `jq` for
# Windows ends its lines with CR LF, and the CR stays in what a shell takes from it.
# Needs cargo and jq.

set -euo pipefail

if [ $# -lt 1 ] || [ $# -gt 2 ]; then
    echo "usage: $0 <crate> [<expected version>]" >&2
    exit 2
fi
crate=$1

cd "$(dirname "$0")/.."

version=$(cargo metadata --no-deps --format-version 1 |
    jq -r --arg name "$crate" '.packages[] | select(.name == $name) | .version' |
    tr -d '\r')

# What is not a version here is a mistake in reading it (no such crate, a character
# that does not belong), and nothing to compare or to name an archive with.
if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    printf 'the version of %s could not be read: got %q\n' "$crate" "$version" >&2
    exit 1
fi

if [ $# -eq 2 ] && [ "$version" != "$2" ]; then
    echo "the version of $crate is $version, not $2" >&2
    exit 1
fi
if [ $# -eq 1 ]; then
    echo "$version"
fi
