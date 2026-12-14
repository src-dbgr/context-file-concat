#!/usr/bin/env bash
# agent-rules v3 — guard-files.sh: Claude Code PreToolUse hook for Edit, Write, MultiEdit and
# NotebookEdit (DESIGN §5.3)
#
# The gates must not be changed by the agent they check (core, "Only when ordered": changing
# installed hooks or .agent-rules.json). Blocks writes to:
#   .githooks/**, .claude/hooks/**, .claude/agent-rules/**, .agent-rules.json,
#   .git/config*, .git/hooks/**, .git/agent-rules/** (branch notes: verdicts, baseline, review)
#   .claude/settings*.json when the edit would change `hooks`, `disableAllHooks` or
#   `allowManagedHooksOnly` (the edit is applied to a copy and the result compared)
# Paths are compared case-insensitively (macOS and Windows file systems are). The user makes
# such changes themselves (or reruns install.sh). Shell writes are guard-git.sh's part.
# Fails closed: any internal error blocks. Compatible with bash 3.2.

set -u
input="$(cat)"
block() {
  printf 'agent-rules guard-files: %s\n' "$1" >&2
  printf 'The gates are not changed by the agent they check (core, "Only when ordered"). Name the exact change under "Open items"; the user makes it or reruns install.sh.\n' >&2
  exit 2
}
trap 'rc=$?; if [ $rc -ne 0 ] && [ $rc -ne 2 ]; then printf "agent-rules guard-files: internal error (exit %s) — blocked to be safe\n" "$rc" >&2; exit 2; fi' EXIT

# The plugin hook steps back when the same check was placed in the project by install.sh.
if [ -n "${CLAUDE_PLUGIN_ROOT:-}" ]; then
  case "$(cd "$(dirname "$0")" && pwd)" in
    "$CLAUDE_PLUGIN_ROOT"*)
      if [ -f "${CLAUDE_PROJECT_DIR:-.}/.claude/hooks/agent-rules-guard-files.sh" ] &&
         grep -q 'agent-rules-guard-files.sh' "${CLAUDE_PROJECT_DIR:-.}/.claude/settings.json" 2>/dev/null; then exit 0; fi ;;
  esac
fi

if command -v jq >/dev/null 2>&1; then
  path="$(printf '%s' "$input" | jq -r '.tool_input.file_path // .tool_input.notebook_path // ""')" ||
    block "hook input is not readable JSON."
  cwd="$(printf '%s' "$input" | jq -r '.cwd // ""')" || cwd=""
elif command -v perl >/dev/null 2>&1; then
  # Without jq: perl's JSON::PP reads the same fields
  rd() { printf '%s' "$input" | perl -MJSON::PP -e 'local $/; my $j = JSON::PP->new->decode(scalar <STDIN>); my $t = $j->{tool_input} || {};
    my $v = $ARGV[0] eq "cwd" ? $j->{cwd} : ($t->{file_path} // $t->{notebook_path}); print defined $v && !ref $v ? $v : ""' "$1" 2>/dev/null; }
  path="$(rd path)" || block "hook input is not readable JSON."
  cwd="$(rd cwd)" || cwd=""
else
  block "neither jq nor perl found: file writes cannot be checked (ar doctor)."
fi
[ -n "$path" ] || exit 0

{ [ -n "$cwd" ] && [ -d "$cwd" ]; } || cwd="$(pwd)"
case "$path" in /*) abs="$path" ;; *) abs="$cwd/$path" ;; esac
# Path relative to the repository that contains it (the file may not exist yet)
d="$(dirname "$abs")"
while [ ! -d "$d" ] && [ "$d" != "/" ]; do d="$(dirname "$d")"; done
top="$(git -C "$d" rev-parse --show-toplevel 2>/dev/null || true)"
dabs="$(cd "$d" && pwd -P)${abs#"$d"}"
# A symlink is judged by what it points to (a link to .claude/settings.json is that file).
if [ -L "$dabs" ]; then
  dabs="$(perl -MCwd -e 'my $p = Cwd::abs_path($ARGV[0]); print defined $p ? $p : ""' "$dabs")"
  [ -n "$dabs" ] || block "$path is a symlink whose target cannot be resolved."
  top="$(git -C "$(dirname "$dabs")" rev-parse --show-toplevel 2>/dev/null || true)"
fi
if [ -n "$top" ]; then top="$(cd "$top" && pwd -P)"; rel="${dabs#"$top"/}"; else rel="$dabs"; fi
lrel="$(printf '/%s' "$rel" | tr '[:upper:]' '[:lower:]')"
# Collapse "/./" and "dir/../" so the pattern sees the real target.
lrel="$(printf '%s' "$lrel" | perl -pe '1 while s{/\./}{/}; 1 while s{/[^/]+/\.\./}{/};')" || block "cannot normalise $path."
[ -n "$lrel" ] || block "cannot normalise $path."

case "$lrel" in
  */.githooks/*|*/.githooks) block "$rel is an installed git hook." ;;
  */.claude/hooks/*) block "$rel is an installed Claude Code hook." ;;
  */.claude/agent-rules/*) block "$rel belongs to the installed agent-rules helper." ;;
  */.agent-rules.json) block ".agent-rules.json holds the project's checks and protected branches." ;;
  */.git/config|*/.git/config.worktree|*/.git/worktrees/*/config*) block "$rel holds core.hooksPath." ;;
  */.git/hooks/*) block "$rel is a git hook." ;;
  */.git/agent-rules/*) block "$rel is workflow state written by ar and the hooks." ;;
  */.claude/settings.json|*/.claude/settings.local.json)
    command -v jq >/dev/null 2>&1 || block "cannot inspect an edit of $rel without jq."
    perl -MJSON::PP -e 1 2>/dev/null || block "cannot inspect an edit of $rel: perl module JSON::PP missing."
    # Apply the edit to a copy and compare the hook-related keys before and after.
    if ! AR_INPUT="$input" AR_FILE="$dabs" perl -MJSON::PP -e '
      my $in = JSON::PP->new->utf8->decode($ENV{AR_INPUT});
      my $ti = $in->{tool_input} || {};
      my $old = ""; if (open my $fh, "<", $ENV{AR_FILE}) { local $/; $old = <$fh>; close $fh }
      my $new;
      if (defined $ti->{content}) { $new = $ti->{content}; utf8::encode($new) }
      else {
        $new = $old;
        my @e = $ti->{edits} ? @{ $ti->{edits} } : ($ti);
        for my $e (@e) {
          my ($o, $n) = ($e->{old_string} // "", $e->{new_string} // "");
          utf8::encode($o); utf8::encode($n);
          next unless length $o;
          if ($e->{replace_all}) { $new =~ s/\Q$o\E/$n/g }
          else { my $i = index($new, $o); substr($new, $i, length $o) = $n if $i >= 0 }
        }
      }
      sub sig { my $t = shift; $t = "{}" unless $t =~ /\S/;
        my $d = eval { JSON::PP->new->utf8->relaxed->decode($t) };
        return "INVALID" unless ref $d eq "HASH";
        JSON::PP->new->canonical->encode([$d->{hooks}, $d->{disableAllHooks}, $d->{allowManagedHooksOnly}]) }
      exit(sig($old) eq sig($new) ? 0 : 1);'; then
      block "this edit of $rel changes hook entries or disables hooks."
    fi ;;
esac
exit 0
