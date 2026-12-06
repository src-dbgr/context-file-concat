#!/usr/bin/env bash
# Checks that a built `cfc-mcp` runs and serves: it tells its version, and it
# answers a client that shakes hands, lists the tools and plans a document of this
# repository's own crate. For the builds nobody runs tests against (the release
# profile, a packed archive, another target).
#
#   scripts/check-cfc-mcp.sh <path to cfc-mcp>
#
# Used by .github/workflows/ci.yml and release.yml. What the server has to answer
# in detail is tested in crates/cfc-mcp/tests; this is a smoke test.

set -euo pipefail

if [ $# -ne 1 ]; then
    echo "usage: $0 <path to cfc-mcp>" >&2
    exit 2
fi
server=$1
cd "$(dirname "$0")/.."

"$server" --version

# How long the client waits for the last answer, in seconds.
patience=120

answers=$(mktemp)
trap 'rm -f "$answers"' EXIT

# A client says this much, waits for the answer to its last request and closes its
# end; the server ends with it. (To the server the end of its input is the end of
# its client: a call that is still running then is cancelled. So the client keeps
# its end open until the answer is there, however long the machine takes.)
{
    printf '%s\n' \
        '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"check-cfc-mcp","version":"0"}}}' \
        '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
        '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"plan","arguments":{"root":"crates/cfc-mcp","extensions":["toml"]}}}'
    waited=0
    until grep -q '"id":3' "$answers"; do
        if [ "$waited" -ge $((patience * 5)) ]; then
            echo "cfc-mcp has not answered within $patience seconds" >&2
            break
        fi
        sleep 0.2
        waited=$((waited + 1))
    done
} | "$server" --root . >"$answers"

expect() {
    if ! grep -qF -- "$2" "$answers"; then
        echo "cfc-mcp did not answer with $1: $2 is missing from" >&2
        cat "$answers" >&2
        exit 1
    fi
}
expect "its name" '"serverInfo":{"name":"cfc-mcp"'
expect "the tool concat" '"name":"concat"'
expect "the tool count_tokens" '"name":"count_tokens"'
expect "the tool plan" '"name":"plan"'
expect "a plan" 'relative_path\":\"Cargo.toml'
echo "cfc-mcp answers: the handshake, the tools, a plan"
