---
name: long-task
description: Record a task's state in PROGRESS.md so a later session can resume it. Load only when the user explicitly wants a task to span several sessions.
---

# Long tasks

A task's state lives in Git (working branch, commits, `PLAN.md`) and in the branch note (start
commit, baseline). `PROGRESS.md` adds what Git does not know: what comes next and why.

## When

- The user says the task should span several sessions, or
- asks you to record the state for later.

## `PROGRESS.md` (on the working branch, committed)

```markdown
# Progress: <task>

As of: <date> · end state of the last run: <done | not done | unverified | waiting for …>

## Done
- <slice> — commit <sha>, check command <command> exit 0

## Next
1. <smallest next step with check command>

## Open items and assumptions
- …

## Dead ends
- <what was tried and why it did not work — so nobody repeats it>
```

## When resuming

1. Switch to the working branch, `ar start --resume`, read `PROGRESS.md`, `PLAN.md`,
   `ar report` and `git log <start commit>..HEAD`. In a fresh clone the branch note is gone:
   `ar start --resume` creates one with an empty baseline.
2. `ar verify` and compare with the state in `PROGRESS.md`.
3. Continue with "Next".

When the task is *done*, delete `PROGRESS.md` and commit that.
