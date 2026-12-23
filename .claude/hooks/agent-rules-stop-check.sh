#!/usr/bin/env bash
# agent-rules v3 — Stop and TaskCompleted hook (DESIGN §5.2)
#
# TaskCompleted: only in agent teams (teammate_name) and only when the working tree changed;
# at most two blocks per session and task, the counter is dropped on green.
#
# The first matching line applies:
#   stop_hook_active set                             → let through
#   no record from session-start.sh                  → let through (log)
#   content hash unchanged since start               → let through
#   no .agent-rules.json or no check                 → claim check (below)
#   same tree already passed `check` in this session → let through (no re-run)
#   check green within check_timeout_s               → claim check (below)
#   check red, but only with errors from the branch
#     note's baseline                                → claim check (below)
#   check red, timeout, tool missing                 → exit 2 with output (once)
#   claim check: the reply says "End state: done", a branch note exists, and `ar next`
#     does not finish with done                      → exit 2 with the next step (once)
#   error in the hook itself                         → let through (log), never hold
#
# How the agent reacts to the block is governed by core "Hooks and permissions".
# This is an obstacle, not proof; CI provides the proof.

set -u
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=agent-rules-lib.sh
. "$here/agent-rules-lib.sh" || exit 0

log() {
  local d; d="$(ar_state_dir 2>/dev/null)" || return 0
  mkdir -p "$d" 2>/dev/null && printf '%s stop-check: %s\n' "$(date -u +%FT%TZ)" "$*" >> "$d/stop-check.log" 2>/dev/null
  return 0
}
trap 'log "internal error at line $LINENO — let through"; exit 0' ERR

input="$(cat)"
command -v jq >/dev/null 2>&1 || { log "jq missing — hook inactive"; exit 0; }
# Judge the worktree the session works in (input "cwd"), not where the hook process started.
in_cwd="$(ar_json_field "$input" '.cwd // empty')"
[ -n "$in_cwd" ] && [ -d "$in_cwd" ] && cd "$in_cwd" 2>/dev/null
git rev-parse --show-toplevel >/dev/null 2>&1 || exit 0
ar_plugin_shadowed && exit 0
dir="$(ar_state_dir)" || exit 0
mkdir -p "$dir"
event="$(ar_json_field "$input" '.hook_event_name // "Stop"')"
sid="$(ar_json_field "$input" '.session_id // empty' | tr -cd 'A-Za-z0-9_.-')"

if [ "$event" = "TaskCompleted" ]; then
  # Only in agent teams (teammate_name set); ordinary task lists stay untouched.
  [ -n "$(ar_json_field "$input" '.teammate_name // empty')" ] || exit 0
  tid="$(ar_json_field "$input" '.task_id // empty' | tr -cd 'A-Za-z0-9_.-')"
  [ -n "$tid" ] || exit 0
  key="${sid:-none}-$tid"
  # Only when the working tree has uncommitted changes; committed work of a teammate in its own
  # worktree is checked when the main agent merges it (core, sub-agents).
  [ -n "$(git -C "$(git rev-parse --show-toplevel)" status --porcelain -- . ':(exclude)PLAN.md' ':(exclude)PROGRESS.md' ':(exclude)tmp')" ] || exit 0
  n="$(cat "$dir/task-$key" 2>/dev/null || echo 0)"
  if [ "$n" -ge 2 ]; then log "task $key let through after two blocks"; exit 0; fi
  out="$dir/check-output-task-$key.txt"
else
  [ "$(ar_json_field "$input" '.stop_hook_active // false')" = "true" ] && exit 0
  rec="$dir/${sid:-none}"
  if [ -z "$sid" ] || [ ! -f "$rec" ]; then log "no start record for session ${sid:-?}"; exit 0; fi
  start_head="$(sed -n 1p "$rec")"; start_hash="$(sed -n 2p "$rec")"
  git cat-file -e "$start_head^{commit}" 2>/dev/null || { log "start HEAD unknown"; exit 0; }
  now_hash="$(ar_content_hash "$start_head")"
  [ "$now_hash" = "$start_hash" ] && exit 0
  out="$dir/check-output-$sid.txt"
fi

root="$(git rev-parse --show-toplevel)"
cfg="$root/.agent-rules.json"

# Claim check: a reply that says "done" while `ar next` has a step left is blocked once.
# Runs only where the workflow is in use (a branch note exists), also without a `check`.
claim_check() {
  [ "$event" = "Stop" ] || exit 0
  local claim ar note nx nrc=0
  claim="$(ar_last_claim "$input")"
  ar_claims_done "$claim" || exit 0
  note="$(ar_note_dir 2>/dev/null)" && [ -f "$note/start-commit" ] || exit 0
  ar="$here/../bin/ar"; [ -x "$ar" ] || ar="$root/.claude/agent-rules/ar"
  [ -x "$ar" ] || exit 0
  nx="$("$ar" next 2>&1)" || nrc=$?
  if [ $nrc -eq 0 ] && printf '%s' "$nx" | grep -q 'End state: done'; then exit 0; fi
  {
    printf 'agent-rules stop-check: your reply says "End state: done", but the workflow state disagrees.\n'
    printf 'ar next says:\n%s\n' "$nx"
    printf 'Do that step, or correct the end state in your reply (core, end states).\n'
  } >&2
  exit 2
}

[ -f "$cfg" ] || claim_check
jq -e . "$cfg" >/dev/null 2>&1 || { log ".agent-rules.json is not valid JSON"; claim_check; }
check="$(jq -r '.check // empty' "$cfg")"
[ -n "$check" ] || claim_check
timeout_s="$(jq -r '.check_timeout_s // 300' "$cfg")"
case "$timeout_s" in ''|*[!0-9]*) timeout_s=300 ;; esac

key_green="$dir/green-${sid:-none}"
if [ "$event" = "Stop" ] && [ "$(cat "$key_green" 2>/dev/null)" = "$now_hash $check" ]; then
  claim_check
fi

rc=0
(cd "$root" && ar_timeout "$timeout_s" bash -c "$check") > "$out" 2>&1 || rc=$?

if [ $rc -ne 0 ] && [ "$event" = "Stop" ] && [ $rc -ne 142 ] && [ $rc -ne 126 ] && [ $rc -ne 127 ]; then
  # Only errors that the branch note's baseline already shows → counts as passing (core, terms)
  bnote="$(ar_note_dir 2>/dev/null || true)"
  if [ -n "$bnote" ] && [ -f "$bnote/baseline/check.rc" ] && [ "$(cat "$bnote/baseline/check.rc")" != 0 ] &&
     [ -s "$bnote/baseline/check.out" ] && [ -z "$(ar_new_lines "$out" "$bnote/baseline/check.out")" ]; then
    log "check red only with baseline errors — let through"
    rc=0
  fi
fi

if [ $rc -eq 0 ]; then
  if [ "$event" = "TaskCompleted" ]; then rm -f "$dir/task-$key"; exit 0; fi
  printf '%s %s\n' "$now_hash" "$check" > "$key_green"
  claim_check
fi
if [ "$event" = "TaskCompleted" ]; then echo $(( n + 1 )) > "$dir/task-$key"; fi

case $rc in
  142) reason="did not run: timed out after ${timeout_s} s" ;;
  126|127) reason="did not run: command or tool missing (exit $rc)" ;;
  *) reason="exited with $rc" ;;
esac
{
  if [ "$event" = "TaskCompleted" ]; then
    printf 'agent-rules task-check: the working tree has uncommitted changes, and `check` %s (at most two such reports per task).\n' "$reason"
  else
    printf 'agent-rules stop-check: files were changed in this session, and `check` %s.\n' "$reason"
  fi
  printf 'Command: %s\n' "$check"
  printf -- '--- last lines of output ---\n'
  tail -n 40 "$out"
  printf -- '---\nContinue per core, "Hooks and permissions": if you changed files in this run, this is a check result — judge it by the core terms (*passes* against the baseline), then step 5 and end states; otherwise only report it and finish again.\n'
} >&2
exit 2
