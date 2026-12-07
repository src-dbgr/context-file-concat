#!/usr/bin/env bash
# Prints the addresses of the pull requests that are open at microsoft/winget-pkgs
# for a version of a package, one a line, and nothing if there is none.
#
#   scripts/winget-open-pull-requests.sh <package> <version>
#
# A pull request for a version is titled "... <package> version <version>" (so the
# tool that opens them, komac, and so the repository asks for it); the search finds
# the candidates, and of these only a title that ends that way counts, so that
# 0.7.0 is not taken for 0.7.01 nor for a package whose name contains this one.
#
# .github/workflows/package-managers.yml asks with it twice: before it hands a
# manifest in (a version with an open pull request is left alone) and after (the
# pull request has to be there). Needs gh and a token for it (GH_TOKEN); what it
# asks for is public.

set -euo pipefail

if [ $# -ne 2 ]; then
    echo "usage: $0 <package> <version>" >&2
    exit 2
fi

TITLE_END="$1 version $2" gh pr list --repo microsoft/winget-pkgs --state open \
    --search "$1 $2 in:title" --json url,title \
    --jq '.[] | select(.title | endswith(env.TITLE_END)) | .url'
