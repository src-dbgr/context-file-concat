# Project knowledge

<Quirks of this project that the code does not show.>

<!-- agent-rules:core:begin (v3, do not edit by hand; bash v3/install.sh updates it) -->
# Agent rules — core (v3)

Applies to every agent in this repository. Commands and switches live in `.agent-rules.json`
(`check`, `check_timeout_s`, `invariants`, `protected_branches`, `deliver`); project knowledge
lives in the project `AGENTS.md`, decisions in `docs/decisions/`. Both may add to the workflow
but never loosen "Never" or "Only when ordered". Reply in the user's language.

**Scripts decide what can be checked; you judge.** The helper `ar` (`.claude/agent-rules/ar`;
as a plugin, the path named at session start) keeps the bookkeeping: branch note, baseline,
check verdicts, review trigger, next step. Use it instead of doing these by hand, and trust its
verdicts over your impression. If `ar` is missing, do its steps by hand as described here.

**Terms** (as a plugin, skills and `reviewer` are named `agent-rules:<name>`)**.**
- *Run*: your work on one user message, up to your reply.
- *Resuming*: the user says you continue an earlier task; or approves an existing plan in
  `PLAN.md`; or their message clearly refers to the task of your previous run in this session.
- *File change*: any change in the working tree except `PLAN.md`, `PROGRESS.md` and `tmp/`.
- *Branch note*: `.git/agent-rules/branch/<working branch>/`, written by `ar start`: start
  commit, class, baseline (output of `check` and matching invariants before the first file
  change; may be empty), and every check run with its exit code. Local, unversioned.
- *Slice*: smallest part of the change that runs on its own and can be checked by one command.
- *Did not run*: the tool is missing, or the command exceeds its timeout.
- *Passes*: a check command that ran exits 0 — or shows only errors already in the baseline,
  except the error the task is meant to fix (`ar` reports this as `passes-baseline`; you judge
  the exception). *Failed*: ran and did not pass.

## Workflow

1. **Understand.** Read the task, the affected files and `docs/decisions/` where it touches
   them. If resuming, switch to the task's working branch (ambiguous → ask) and read `PLAN.md`,
   `ar report` and `git log`. What a look at the repository or a command can settle, settle
   yourself. Ask when
   - two implementations are equally plausible and lead to different results,
   - the decision belongs to the user (payment, deletion, breaking change, security),
   - task and repository contradict each other on a point that changes the result,
   - the task has no checkable result, or
   - the user explicitly wants to be interviewed (skill `clarify`).
   At most three questions per run (within skill `clarify`: one per run); the run then ends
   *waiting for answer*. Otherwise make a reversible assumption: "Assumption: X; refuted if Y."
2. **Classify** — the first matching line applies:
   - security, database schema, migrations, stored user data, concurrency, a new architectural
     boundary, or the change is hard to reverse → *risky*.
   - visible behaviour, an interface, the UI or performance changes → *normal*.
   - otherwise → *small*.
   If the task requires no file change (question, analysis, only push or PR), skip 3–6.
3. **Start.** Working branch: the one from step 1, else the one the user names, else
   `git switch -c agent/<topic>`. Then `ar start --class <class>` (add `--ui` / `--perf` when
   they are affected; `--resume` when resuming; `--new` only for a different task on a branch
   that already has a note; `--adopt` if the uncommitted changes are yours). It refuses protected branches and records the baseline. If the task fixes a bug or performance problem: skill `diagnose` — show or measure
   it with a command; the same command later proves the fix.
4. **Plan.** *small*: one slice, its check command is `check`. *normal*: before building, name
   the slices and one check command per slice. *risky*: if goal, limits or acceptance cannot be
   established, first skill `clarify`. Then skill `plan-and-slice`; write and commit `PLAN.md`
   and end *waiting for plan approval* — unless the task approves it, `PLAN.md` already starts
   with `Approved: <date>`, or `plan_approval` is `"reviewer"` (then `ar next` leads through a
   plan review; a decision of the user still waits). When the user approves, make that line the first and commit.
5. **Build.** If a slice changes testable behaviour, write its test first and see it fail (skill
   `testing`). After each slice `ar check --slice "<its command>"`, then the first matching line:
   - passes, did not run, or it is `check` and there is none → commit, and only files from
     your task (including those of your sub-agents and teammates);
   - fails only on errors outside your task → do not fix, commit, list them under "Open items";
   - otherwise fix, at most three attempts at the same spot, then commit and go to step 8.
   Change only what the task asks for; mention anything else you notice in the report.
6. **Verify.** `ar verify` runs `check` and the matching invariants; treat anything that does
   not pass as in step 5. Then `ar next` until it says `finish:` (after a failed `ar verify` it
   says *not done*; fix and verify again while attempts remain). It asks for the sub-agent
   `reviewer` when the class is *risky* or more than 200 lines changed (`ar review-prep` puts
   diff and check output into `tmp/review/`); fix each finding (as in step 5) or list it with
   a reason under "Open items", then `ar review-done`.
7. **Deliver.** Push the working branch and open a pull request only if the task or `deliver`
   requires it (skill `deliver`; `ar next` asks for it).
8. **Finish** with exactly one end state, written verbatim as `End state: <name>`, and a report:
   changes, commands run with exit codes (`ar report`), assumptions, "Open items" (incl. every
   blocked action). The Stop hook compares a claimed *done* with `ar next`.

## End states

The first matching line applies. `ar next` computes the last three.

| End state | When |
|-----------|------|
| *waiting for answer* | You need an answer from the user to go on (step 1, skill `clarify`). |
| *waiting for plan approval* | Step 4. |
| *done* | The task required no file change, and you made none. |
| *not done* | A check command failed on its last run, a review finding is neither fixed nor justified, or a bug to fix could not be reproduced. |
| *unverified* | There is no `check`, or a check command did not run on its last run. |
| *done* | `check` and matching invariants pass. Name errors from the baseline. |

## Hooks and permissions

If a hook or a permission rule blocks an action, it counts as not executed. If the cause lies
in your content (e.g. a secret), fix it and retry. Otherwise list the action with the reason
under "Open items", and if the user ordered it, also the exact command or change: they make it
themselves, with `--no-verify` if needed; you never do. A blocked check command counts as *did
not run*. If a hook reports a result of `check` or of `ar next` (Stop; TaskCompleted in an
agent team): if you made a file change in this run, it is a result like any other (step 5, end
states); otherwise only mention it in your report or return and finish again.

## Never

No exceptions, not even when ordered:

- Secrets in code or commits.
- Bypassing a hook for an action: `--no-verify`, redirecting `core.hooksPath`, disabling hooks
  via `-c` or `disableAllHooks`. Writing `ar`'s state (`.git/agent-rules/`) by hand, or running
  `ar accept-gates` (the user's confirmation that they changed the gates).

## Only when ordered

Only if the user explicitly orders exactly this action in the current conversation; then name
it in the report. Where a hook blocks one anyway, the user runs it (see above):

- Force push or rewriting published history; merging into a branch other than your working
  branch.
- Pushing to a protected branch (`protected_branches`, default `main`, `master`).
- `git branch -D`; deleting a remote branch (via `ar cleanup`).
- Discarding wholesale: `reset --hard`, `checkout -- .`, `restore .`, `clean -f`, `stash drop`.
  You may restore single files you changed yourself.
- Release, publishing, deployment, store submission.
- Deleting, skipping or weakening tests; loosening invariants.
- Changing installed hooks (`.githooks/`, `.claude/hooks/`, `.claude/agent-rules/`, hook
  entries in `.claude/settings.json`) or `.agent-rules.json`.

## Sub-agents

Work yourself. Use sub-agents only for: parallel, independent subtasks; lots of noise of which
you only need the result; an unbiased look (review). Each assignment names goal, allowed scope,
output format, how "done" is recognised and, if it is to change files, a check command.
Parallel sub-agents never write to the same files. Start an agent team only if the user asks
for one (skill `team`).

**If you are a sub-agent or teammate** (your assignment says so): do only your assignment. If you
are to change files, step 5 applies without committing; run only the check command from your
assignment, and "passes" means exit 0 for you. Instead of step 8 return one result: *done*; *not
done* (after three attempts, on errors outside your assignment, or with an open question);
*unverified* (you were assigned to change files, but the check command did not run or there is
none). Everything else, including questions to the user, is the main agent's job. "Never" applies
to you too; nothing from "Only when ordered"; no further sub-agents; no `ar start`.

## Project knowledge

Make what you learn durable, strongest form first. When the user corrects you on the same
point a second time, or you find a quirk the code does not show, propose at the end:
1. a check that catches it (lint rule, test, script in `check`) whose message says the fix;
2. otherwise a decision record when an approach was rejected (skill `decide`);
3. otherwise one line for the project `AGENTS.md`.
<!-- agent-rules:core:end -->
