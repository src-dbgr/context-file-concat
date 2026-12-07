#!/usr/bin/env bash
# Writes the winget manifest of `cfc` and `cfc-mcp` for a release: the three files
# the Windows Package Manager Community Repository (microsoft/winget-pkgs) holds for
# a version of a package, under manifests/s/src-dbgr/cfc/<version>/. The package is
# the zip of the release for Windows (scripts/package-cfc.sh packs it); winget
# unpacks it and puts `cfc` and `cfc-mcp` on the PATH (a "portable" package: nothing
# is installed beside the two files).
#
#   scripts/winget-manifest.sh <version> <SHA256SUMS> <directory>
#
# <SHA256SUMS> is the file of that name of the release, <directory> where the three
# files go (it is made if it is not there). Nothing is fetched.
#
# .github/workflows/package-managers.yml hands the manifest in after a release, the
# first version like every other (docs/cli.md, "Package managers"). The manifest of
# a version is written here and not derived from that of the version before: the
# paths of the two commands in the zip carry the version, and a tool that analyses
# the zip finds two programs in it and cannot tell which commands they are.
# scripts/check-package-managers.sh holds the manifest against a zip as
# scripts/package-cfc.sh packs it.

set -euo pipefail

if [ $# -ne 3 ]; then
    echo "usage: $0 <version> <SHA256SUMS> <directory>" >&2
    exit 2
fi
version=$1
sums=$2
directory=$3

if ! [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "$version is no version of a release (x.y.z)" >&2
    exit 2
fi
if [ ! -r "$sums" ]; then
    echo "$sums cannot be read" >&2
    exit 1
fi

identifier=src-dbgr.cfc
repository=https://github.com/src-dbgr/context-file-concat
schema=1.10.0
name="cfc-$version-x86_64-pc-windows-msvc"

# `sha256sum` marks a file read as binary with `*` before its name.
sum=$(awk -v name="$name.zip" '{ sub(/\r$/, "") } $2 == name || $2 == "*" name { print $1 }' "$sums")
if ! [[ $sum =~ ^[0-9a-f]{64}$ ]]; then
    echo "$sums holds no SHA-256 for $name.zip" >&2
    exit 1
fi
sum=$(tr '[:lower:]' '[:upper:]' <<<"$sum")

mkdir -p "$directory"

cat >"$directory/$identifier.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.version.$schema.schema.json

PackageIdentifier: $identifier
PackageVersion: $version
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $schema
EOF

# The binaries are linked against the C runtime of Visual C++ (the default of the
# target x86_64-pc-windows-msvc), hence the dependency.
cat >"$directory/$identifier.installer.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.installer.$schema.schema.json

PackageIdentifier: $identifier
PackageVersion: $version
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: $name\\cfc.exe
  PortableCommandAlias: cfc
- RelativeFilePath: $name\\cfc-mcp.exe
  PortableCommandAlias: cfc-mcp
Dependencies:
  PackageDependencies:
  - PackageIdentifier: Microsoft.VCRedist.2015+.x64
Installers:
- Architecture: x64
  InstallerUrl: $repository/releases/download/v$version/$name.zip
  InstallerSha256: $sum
ManifestType: installer
ManifestVersion: $schema
EOF

cat >"$directory/$identifier.locale.en-US.yaml" <<EOF
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.defaultLocale.$schema.schema.json

PackageIdentifier: $identifier
PackageVersion: $version
PackageLocale: en-US
Publisher: src-dbgr
PublisherUrl: https://github.com/src-dbgr
PublisherSupportUrl: $repository/issues
PackageName: cfc
PackageUrl: $repository
License: MIT
LicenseUrl: $repository/blob/v$version/LICENSE
ShortDescription: Concatenate the files of a project into one document for an LLM
Description: |-
  cfc, the command line tool of the Context File Concatenator, concatenates the files of a project into one document for a language model, tells beforehand what such a run would do, and counts tokens.
  cfc-mcp, in the same package, offers the same to an AI agent as a server of the Model Context Protocol.
Moniker: cfc
Tags:
- cli
- context
- llm
- mcp
- prompt
ReleaseNotesUrl: $repository/releases/tag/v$version
Documentations:
- DocumentLabel: Command line
  DocumentUrl: $repository/blob/main/docs/cli.md
- DocumentLabel: MCP server
  DocumentUrl: $repository/blob/main/docs/mcp.md
ManifestType: defaultLocale
ManifestVersion: $schema
EOF

echo "$directory/$identifier.yaml"
echo "$directory/$identifier.installer.yaml"
echo "$directory/$identifier.locale.en-US.yaml"
