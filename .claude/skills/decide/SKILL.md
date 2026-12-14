---
name: decide
description: Present options with a recommendation, and record a decision (especially a rejected approach) in docs/decisions/ so the next agent does not propose it again. Load when the user must choose between approaches, when an approach is rejected after investigation or by the user, or when core "Project knowledge" calls for a decision record.
---

# Decide and record

Goal: a decision is made once. The next agent finds it in `docs/decisions/` instead of
re-proposing what was already rejected.

## Presenting a choice to the user

1. Number the options (at most four). Per option: what it is, effort, and its door:
   *two-way* (easy to undo) or *one-way* (hard to undo: data, public interfaces, deletions).
2. Recommend one and say why in one sentence. Name the right fix even if it is larger.
3. Stop and wait (end state *waiting for answer*). One-way doors are always the user's call.

## When to write a record

- The user rejects an approach, or you rule one out after investigation and the reason is not
  visible in the code.
- The user decides between options (after the choice above).
- A constraint shapes the design and someone would otherwise "simplify" it away.

Do not write records for style choices, for what the code already makes obvious, or for
decisions inside the current task that no later agent would meet.

## Record `docs/decisions/NNNN-<kebab-title>.md`

`NNNN` is the next free number (`ls docs/decisions`); never reuse one. Half a page at most:

```markdown
# NNNN: <decision in one line, e.g. "No ORM for the reporting queries">

Date: <YYYY-MM-DD> · Status: accepted | superseded by NNNN · Door: one-way | two-way

## Decision
<what we do / do not do>

## Why
<the reason that the code does not show; measurements or links if any>

## Rejected
- <option>: <why not>

## Revisit if
<the observable condition that would change this decision>
```

Commit the record with the change it belongs to; it is a file change like any other. Mention
it in the report. When a later decision replaces one, set the old one's status to
`superseded by NNNN` instead of deleting it.

## Reading

Before proposing a design (core step 1, skill `plan-and-slice`), read the titles in
`docs/decisions/` and the records that touch the affected area. If your plan contradicts one,
say so and name its "Revisit if" condition — do not silently override it.
