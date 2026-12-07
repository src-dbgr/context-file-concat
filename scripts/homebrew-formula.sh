#!/usr/bin/env bash
# Writes the Homebrew formula of `cfc` and `cfc-mcp` for a release to standard
# output: the formula installs the two binaries from the archives of the release
# (scripts/package-cfc.sh packs them), for macOS on Apple Silicon and Intel and for
# Linux on x86_64 (the build linked statically against musl, which asks nothing of
# the glibc Homebrew brings along).
#
#   scripts/homebrew-formula.sh <version> <SHA256SUMS>
#   scripts/homebrew-formula.sh --version-of <formula>
#
# The second form prints the version a formula written by this script is of (and
# nothing for a file that names none): the workflow asks the tap with it, so as
# not to put an older version over a newer one.
#
# <SHA256SUMS> is the file of that name of the release (the checksums of its
# downloads, as `sha256sum` writes them). Nothing is fetched: the formula is made of
# the version and the checksums alone, so
#   scripts/homebrew-formula.sh 0.7.0 SHA256SUMS > Formula/cfc.rb
# is the whole update of a tap. .github/workflows/package-managers.yml does that
# after a release; scripts/check-package-managers.sh holds the formula against
# archives as scripts/package-cfc.sh packs them.

set -euo pipefail

if [ $# -ne 2 ]; then
    echo "usage: $0 <version> <SHA256SUMS>" >&2
    echo "       $0 --version-of <formula>" >&2
    exit 2
fi
if [ "$1" = --version-of ]; then
    if [ ! -r "$2" ]; then
        echo "$2 cannot be read" >&2
        exit 1
    fi
    # The line `version "..."` of the formula below.
    sed -n 's/^  version "\(.*\)"$/\1/p' "$2"
    exit 0
fi
version=$1
sums=$2

if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "$version is no version of a release (x.y.z)" >&2
    exit 2
fi
if [ ! -r "$sums" ]; then
    echo "$sums cannot be read" >&2
    exit 1
fi

repository=https://github.com/src-dbgr/context-file-concat

# The checksum SHA256SUMS holds for the archive of a target.
checksum() {
    local archive="cfc-$version-$1.tar.gz" sum
    # `sha256sum` marks a file read as binary with `*` before its name.
    sum=$(awk -v name="$archive" '{ sub(/\r$/, "") } $2 == name || $2 == "*" name { print $1 }' "$sums")
    if ! [[ $sum =~ ^[0-9a-f]{64}$ ]]; then
        echo "$sums holds no SHA-256 for $archive" >&2
        return 1
    fi
    echo "$sum"
}

macos_arm=$(checksum aarch64-apple-darwin)
macos_intel=$(checksum x86_64-apple-darwin)
linux_intel=$(checksum x86_64-unknown-linux-musl)

url() {
    echo "$repository/releases/download/v$version/cfc-$version-$1.tar.gz"
}

cat <<EOF
# Written by scripts/homebrew-formula.sh of $repository
# for every release. Do not edit: the next release overwrites this file.
class Cfc < Formula
  desc "Concatenate the files of a project into one document for an LLM"
  homepage "$repository"
  # The download for Linux, and that of every system that has none of its own
  # below: there Homebrew says what the formula needs (x86_64), not that it has no
  # URL.
  url "$(url x86_64-unknown-linux-musl)"
  version "$version"
  sha256 "$linux_intel"
  license "MIT"

  on_macos do
    on_arm do
      url "$(url aarch64-apple-darwin)"
      sha256 "$macos_arm"
    end
    on_intel do
      url "$(url x86_64-apple-darwin)"
      sha256 "$macos_intel"
    end
  end

  on_linux do
    depends_on arch: :x86_64
  end

  def install
    bin.install "cfc", "cfc-mcp"
    doc.install "README-mcp.md", "cl100k_base.vocab.LICENSE"
  end

  test do
    assert_match "\"version\":\"#{version}\"", shell_output("#{bin}/cfc version --json")
    assert_match version.to_s, shell_output("#{bin}/cfc-mcp --version")

    (testpath/"project/hello.txt").write("hello from the test\n")
    assert_match "hello from the test", shell_output("#{bin}/cfc #{testpath}/project -q")
  end
end
EOF
