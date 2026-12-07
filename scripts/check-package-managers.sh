#!/usr/bin/env bash
# Plays through, without a build, what a release hands to the package managers, for
# every target a release is built for: scripts/package-cfc.sh packs archives of
# files that stand in for the binaries, and everything that names such an archive or
# what is in it is held against them:
#
#   - the metadata `cargo binstall` reads (scripts/check-binstall-metadata.sh),
#   - the Homebrew formula (scripts/homebrew-formula.sh): its downloads, their
#     checksums, the files it installs,
#   - the winget manifest (scripts/winget-manifest.sh): its download, the checksum,
#     the two commands in the zip.
#
# So the name of an archive and what it holds are decided in one place,
# package-cfc.sh, and a change there that one of the others does not follow fails
# here, in CI (.github/workflows/ci.yml), not in a release.
#
#   scripts/check-package-managers.sh
#
# The archives carry the version of the workspace and are packed in the root of the
# repository, as in a release, and removed again. Needs cargo, jq, tar, unzip and
# 7z (which package-cfc.sh packs the zip with); ruby, if it is there, parses the
# formula.

set -euo pipefail

cd "$(dirname "$0")/.."

# The targets of .github/workflows/release.yml.
targets=(
    aarch64-apple-darwin
    x86_64-apple-darwin
    x86_64-unknown-linux-gnu
    x86_64-unknown-linux-musl
    x86_64-pc-windows-msvc
)
for target in "${targets[@]}"; do
    if ! grep -q -- "$target" .github/workflows/release.yml; then
        echo "release.yml does not build $target: bring the targets of $0 in line with it" >&2
        exit 1
    fi
done

version=$(scripts/crate-version.sh cfc-cli)

for target in "${targets[@]}"; do
    for left in "cfc-$version-$target" "cfc-$version-$target.tar.gz" "cfc-$version-$target.zip"; do
        if [ -e "$left" ]; then
            echo "$left is in the way: this packs an archive of that name. It may be left from a run of this script that was killed (or from packing a release by hand): remove it and run this again." >&2
            exit 1
        fi
    done
done

work=$(mktemp -d)
cleanup() {
    rm -rf "$work"
    for target in "${targets[@]}"; do
        rm -rf "cfc-$version-$target" "cfc-$version-$target.tar.gz" "cfc-$version-$target.zip"
    done
}
trap cleanup EXIT

fail() {
    echo "$*" >&2
    exit 1
}

# What stands in for the binaries.
mkdir "$work/bin"
for binary in cfc cfc-mcp cfc.exe cfc-mcp.exe; do
    echo "stands in for $binary" >"$work/bin/$binary"
done

archives=()
for target in "${targets[@]}"; do
    archives+=("$(CFC_BIN_DIR="$work/bin" scripts/package-cfc.sh "$target" "$version")")
    scripts/check-binstall-metadata.sh "$target" "$version"
done

# The checksums as the release writes them.
if command -v sha256sum >/dev/null; then
    sha256sum -- "${archives[@]}" >"$work/SHA256SUMS"
else
    shasum -a 256 -- "${archives[@]}" >"$work/SHA256SUMS"
fi
checksum() {
    awk -v name="$1" '$2 == name { print $1 }' "$work/SHA256SUMS"
}

# What an archive holds, one path a line.
contents() {
    case "$1" in
    *.zip) unzip -Z1 "$1" ;;
    *) tar -tzf "$1" ;;
    esac
}

if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "The version of the workspace, $version, is that of a prerelease, which reaches no package manager: formula and manifest are not checked."
    exit 0
fi

# --- Homebrew -----------------------------------------------------------------------
formula=$work/cfc.rb
scripts/homebrew-formula.sh "$version" "$work/SHA256SUMS" >"$formula"
grep -q '^class Cfc < Formula$' "$formula" || fail "the formula does not begin a class Cfc"
# What .github/workflows/package-managers.yml asks a tap with before it writes to it.
[ "$(scripts/homebrew-formula.sh --version-of "$formula")" = "$version" ] ||
    fail "scripts/homebrew-formula.sh --version-of does not read the version of the formula it wrote"
if command -v ruby >/dev/null; then
    ruby -c "$formula" >/dev/null
fi

# Every `url` with the `sha256` on the line after it.
downloads=$(awk '$1 == "url" { gsub(/"/, "", $2); url = $2; next }
    $1 == "sha256" && url != "" { gsub(/"/, "", $2); print url, $2; url = "" }' "$formula")
[ "$(wc -l <<<"$downloads" | tr -d ' ')" = 3 ] ||
    fail "the formula has not three downloads (macOS arm64, macOS x86_64, Linux x86_64): $downloads"

# The files `bin.install` and `doc.install` name.
installed=$(grep -E '^ *(bin|doc)\.install ' "$formula" | grep -o '"[^"]*"' | tr -d '"')
[ -n "$installed" ] || fail "the formula installs nothing"

while read -r url sum; do
    archive=${url##*/}
    [ -f "$archive" ] || fail "the formula fetches $archive, which scripts/package-cfc.sh did not pack"
    [ "$url" = "https://github.com/src-dbgr/context-file-concat/releases/download/v$version/$archive" ] ||
        fail "the formula fetches $url, which is no download of the release v$version"
    [ "$sum" = "$(checksum "$archive")" ] || fail "the formula has not the checksum of $archive"
    for file in $installed; do
        contents "$archive" | grep -x -F "${archive%.tar.gz}/$file" >/dev/null ||
            fail "the formula installs $file, which is not in $archive"
    done
done <<<"$downloads"
echo "the Homebrew formula fits the archives: $(wc -l <<<"$downloads" | tr -d ' ') downloads, installs $(tr '\n' ' ' <<<"$installed")"

# --- winget -------------------------------------------------------------------------
scripts/winget-manifest.sh "$version" "$work/SHA256SUMS" "$work/winget" >/dev/null
installer=$work/winget/src-dbgr.cfc.installer.yaml
for file in "$work/winget/src-dbgr.cfc.yaml" "$installer" "$work/winget/src-dbgr.cfc.locale.en-US.yaml"; do
    [ -f "$file" ] || fail "scripts/winget-manifest.sh did not write ${file##*/}"
done

url=$(awk '$1 == "InstallerUrl:" { print $2 }' "$installer")
archive=${url##*/}
[ -f "$archive" ] || fail "the winget manifest fetches $archive, which scripts/package-cfc.sh did not pack"
[ "$url" = "https://github.com/src-dbgr/context-file-concat/releases/download/v$version/$archive" ] ||
    fail "the winget manifest fetches $url, which is no download of the release v$version"
sum=$(awk '$1 == "InstallerSha256:" { print tolower($2) }' "$installer")
[ "$sum" = "$(checksum "$archive")" ] || fail "the winget manifest has not the checksum of $archive"

commands=$(awk '$2 == "RelativeFilePath:" { print $3 }' "$installer" | tr '\\' '/')
[ "$(tr '\n' ' ' <<<"$commands")" = "${archive%.zip}/cfc.exe ${archive%.zip}/cfc-mcp.exe " ] ||
    fail "the winget manifest does not name cfc.exe and cfc-mcp.exe as its commands: $commands"
for path in $commands; do
    contents "$archive" | grep -x -F "$path" >/dev/null ||
        fail "the winget manifest names $path, which is not in $archive"
done
echo "the winget manifest fits $archive: cfc.exe, cfc-mcp.exe"
