---
name: team
description: Set up and lead a Claude Code agent team for parallel reviews, competing bug hypotheses or independent tasks. Load only when the user explicitly wants a team; plain parallel sub-agents do not need it. Not suited for routine or sequential work.
---

# Agent team

Agent teams (Claude Code, experimental) are several instances with their own context, a shared
task list and messages between them. They cost considerably more tokens than one session.
Docs: https://code.claude.com/docs/en/agent-teams

## When

Only when the user explicitly asks (core, sub-agents), and only for:

- **review from several angles** (e.g. security, performance, tests) of the same diff;
- **diagnosis with competing hypotheses**, one per teammate (skill `diagnose`);
- **independent tasks**, each with its own files and its own check (e.g. one bug fix, one
  endpoint). Split by task, not by layer: frontend, backend and tests of one feature depend on
  each other.

Not for sequential work, not for changes to the same files, not for routine.

Note: with agent teams enabled, Claude Code may start any *named* sub-agent (e.g. `reviewer`) as
a teammate. That counts as a team: only when the user asks.

## Prerequisite

`CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1` must be set. If it is not, tell the user and continue
without a team; the user changes that setting themselves. In headless mode (`-p`) there are no
teams.

## Set up

1. Three to five teammates, at most three of them writing. One spawn assignment per teammate that starts with "You are a
   teammate." (core, sub-agents), with goal, allowed scope (files), check command, output
   format, done criterion. Teammates do not inherit your context — everything needed is in the
   assignment.
2. Writing teammates get disjoint files, a check command compatible with `check`, and their own
   worktree: `git worktree add <path> -b agent/<topic>-<part> <your working branch>`. Review
   teammates change nothing; the agent type `reviewer` suits them — `ar review-prep` puts the diff and
   `check` output into `tmp/review/` first (core step 6).
3. Cut tasks in the shared list so each can be checked on its own.

## Lead and finish

- You remain the main agent in the core's sense: classify, plan, commit, deliver, report.
- Wait for the teammates' returns before combining results; do not start the same work in parallel
  yourself.
- A team task counts as done only when its check command passes. The `TaskCompleted` hook also
  runs `check` when the working tree it runs in has uncommitted changes (at most two reports per task);
  teammates react to that per core, "Hooks and permissions".
- Writing teammates commit only on the branch of their own worktree. You merge these branches into
  your working branch one at a time and run `check` after each (core, sub-agents).
- Teammates run nothing from "Only when ordered"; their permissions are yours.
- At the end: shut teammates down, combine results, run `check` and invariants yourself, end state
  per core, "End states".
