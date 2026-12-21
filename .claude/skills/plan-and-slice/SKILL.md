---
name: plan-and-slice
description: One-page plan (PLAN.md) with vertical slices and one check command each. Load when a change is classified risky by core step 2 (core step 4) or when the user asks for a written plan.
---

# Plan and slices

Goal: before production code exists, one page says what is built, in which steps, and how each
step is checked. For *risky* work the user approves the plan (core step 4).

Before writing it, read the titles in `docs/decisions/` and the records touching the affected
area (skill `decide`); a plan that contradicts one says so.

## `PLAN.md`

```markdown
# Plan: <short title>

## Task
<one to three sentences, in the user's words>

## Clarified
<only after skill `clarify`: goal, acceptance with command, limits, user decisions>

## Class
<class> — <which criterion from core step 2 and why>

## Baseline
<check and invariants before the first change: command, exit code, pre-existing errors>

## Assumptions
- Assumption: X; refuted if Y.

## Changes at a glance
- Files new / changed / deleted (tree diff, paths only)
- New or changed types, interfaces, signatures
- If control flow changes: call chain before → after

## Slices
| # | Slice (runs on its own) | Check command | expected |
|---|-------------------------|---------------|----------|
| 1 | … | `…` | exit 0 |

## Way back
Door: one-way | two-way — <how the change is undone; for migrations: down migration or backup>

## Cleanup
<what this change makes obsolete and deletes, or "none">

## Risks
<what can go wrong and how we notice>
```

## Rules for slices

- A slice goes through all affected layers and runs on its own — not "first all types, then all
  handlers".
- Each slice has exactly one check command that can be red before and green after. A command
  that is always green checks nothing.
- The first slice is the smallest one that makes the risk visible (e.g. migration on a copy of
  the data, a lock with two concurrent callers).
- Order them so a commit makes sense after each slice.

## After approval

With the default `"plan_approval": "user"`, `ar next` reports *waiting for plan approval* until
it finds the line. Add `Approved: <date>` as the first line — only now; the template deliberately leaves it out —
and commit `PLAN.md`. If the implementation later deviates, extend the plan (section
"Deviations") instead of silently changing it.

With `"plan_approval": "reviewer"` in `.agent-rules.json` the sub-agent `reviewer` approves
instead of the user. Commit `PLAN.md`, `ar review-prep --plan`, start `reviewer` with the task
text, then act on its verdict:
- `approve` → `ar review-done --plan approve`, put `Approved: YYYY-MM-DD (reviewer)` as the
  first line, commit.
- `change` → change the plan, commit, `ar review-prep --plan` again: a changed plan is reviewed
  again, never approved on an older review.
- `user` → `ar review-done --plan user` and end *waiting for plan approval*, naming the decision.

Only the first line of `PLAN.md` may carry an approval; any later change to the plan voids a
reviewer approval (`ar next` says so).
