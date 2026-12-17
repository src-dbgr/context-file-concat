---
name: deliver
description: Push the working branch and open a pull request with a rollback note. Load when the task or deliver in .agent-rules.json requires a push or pull request (core step 7).
---

# Deliver

## Preconditions

- Delivery happens in core step 7, before the end state. If something is still open (e.g. a
  check command failed), deliver anyway only if the task or `deliver` requires it, and say so in
  the PR.
- All commits are on the working branch (`agent/<topic>` or the named branch).
- Pushing to a protected branch and merging are "Only when ordered" (core) — this skill does
  neither.

## Steps

`ar next` tells you which of these is still missing (push, pull request).

1. `git push -u origin <working branch>` — no `--force`, no `--no-verify`.
   If a hook blocks: core, "Hooks and permissions".
2. Pull request only when required: first write `tmp/pr.md` from the template below, then
   `gh pr create --base <base> --head <working branch> --title "<title>" --body-file tmp/pr.md`
   (`<base>`: the branch the working branch was created from, usually `main`).
3. In the report: branch, PR link, end state. Do not merge, do not enable auto-merge.

## Template `tmp/pr.md`

```markdown
## What and why
<one to three sentences>

## Checks
<output of `ar report`: commands with exit codes, baseline errors, review>

## Door and cleanup
- Door: two-way (reverting this PR is enough) | one-way (<what cannot simply be reverted>)
- Cleanup: none | done (<what was deleted>) | needed (<what is left to delete, and why not now>)

## Way back
<reverting this PR is enough | extra steps, e.g. down migration>

## Open items
<assumptions, blocked actions, review findings with reasons>
```
