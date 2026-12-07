#!/usr/bin/env bash
# Checks that `cargo binstall` finds what scripts/package-cfc.sh packed: the name of
# the archive and the place of a binary in it are written down twice, in
# package-cfc.sh (which makes them) and in `[package.metadata.binstall]` of
# crates/cfc-cli/Cargo.toml and crates/cfc-mcp/Cargo.toml (which tell binstall where
# to look). This renders the templates of both manifests for a target and a version
# and holds them against the archive and the directory package-cfc.sh left behind.
#
#   scripts/check-binstall-metadata.sh <target> <version>
#
# Run it after scripts/package-cfc.sh with the same arguments. Used by
# .github/workflows/ci.yml and release.yml, so that a change of one side without the
# other fails before a release.
#
# binstall asks for the archive of the version the manifest names, so an archive of
# another version is one it never finds: unless <version> is `ci` (the archives CI
# packs of its own builds), it has to be the version of the two crates, or this
# fails. In a release that is the check that the tag is the version of the workspace.

set -euo pipefail

if [ $# -ne 2 ]; then
    echo "usage: $0 <target> <version>" >&2
    exit 2
fi
target=$1
version=$2

cd "$(dirname "$0")/.."

case "$target" in
*windows*)
    binary_ext=.exe
    archive_suffix=.zip
    pkg_fmt=zip
    ;;
*)
    binary_ext=
    archive_suffix=.tar.gz
    pkg_fmt=tgz
    ;;
esac

# The value of a key of the binstall metadata of a manifest: that of the table of
# the target if the key is there, that of the table of all targets otherwise.
metadata() {
    local manifest=$1 key=$2 table value
    for table in "package.metadata.binstall.overrides.$target" "package.metadata.binstall"; do
        value=$(awk -v table="[$table]" -v key="$key" '
            { sub(/\r$/, "") }
            /^\[/ { inside = ($0 == table) }
            inside && $1 == key && $2 == "=" {
                sub(/^[^=]*= *"/, "")
                sub(/" *$/, "")
                print
                exit
            }' "$manifest")
        if [ -n "$value" ]; then
            echo "$value"
            return
        fi
    done
    echo "$manifest: no $key in [package.metadata.binstall]" >&2
    return 1
}

# A template with the values of this target and version in it; `{ repo }` stays.
render() {
    sed -e "s/{ version }/$version/g" -e "s/{ target }/$target/g" \
        -e "s/{ bin }/$2/g" -e "s/{ binary-ext }/$binary_ext/g" \
        -e "s/{ archive-suffix }/$archive_suffix/g" <<<"$1"
}

failed=0
for crate in cfc-cli:cfc cfc-mcp:cfc-mcp; do
    manifest=crates/${crate%%:*}/Cargo.toml
    bin=${crate##*:}

    if [ "$version" != ci ]; then
        named=$(cargo metadata --no-deps --format-version 1 |
            jq -r --arg name "${crate%%:*}" '.packages[] | select(.name == $name) | .version')
        if [ "$named" != "$version" ]; then
            echo "$manifest: the version is $named, the archive is of $version" >&2
            failed=1
        fi
    fi

    fmt=$(metadata "$manifest" pkg-fmt)
    if [ "$fmt" != "$pkg_fmt" ]; then
        echo "$manifest: pkg-fmt is $fmt for $target, the archive is $pkg_fmt" >&2
        failed=1
    fi

    url=$(render "$(metadata "$manifest" pkg-url)" "$bin")
    case "$url" in
    "{ repo }/releases/download/v$version/"*) ;;
    *)
        echo "$manifest: pkg-url is no download of the release v$version: $url" >&2
        failed=1
        ;;
    esac
    archive=${url##*/}
    if [ ! -f "$archive" ]; then
        echo "$manifest: pkg-url names $archive, which scripts/package-cfc.sh did not pack" >&2
        failed=1
    fi

    path=$(render "$(metadata "$manifest" bin-dir)" "$bin")
    if [ ! -f "$path" ]; then
        echo "$manifest: bin-dir names $path, which scripts/package-cfc.sh did not pack" >&2
        failed=1
    fi
done

if [ "$failed" -ne 0 ]; then
    exit 1
fi
echo "cargo binstall finds cfc and cfc-mcp in cfc-$version-$target$archive_suffix"
