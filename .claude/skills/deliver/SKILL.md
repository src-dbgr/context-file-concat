---
name: deliver
description: Push the working branch and open a pull request with a rollback note. Load when the task or deliver in .agent-rules.json requires a push or pull request (core step 7), or when ar next asks to bring the branch up to date with its base.
---

# Deliver

## Preconditions

- Delivery happens in core step 7, before the end state. If something is still open (e.g. a
  check command failed), deliver anyway only if the task or `deliver` requires it, and say so in
  the PR.
- All commits are on the working branch (`agent/<topic>` or the named branch).
- Pushing to a protected branch and merging are "Only when ordered" (core) — this skill does
  neither.

## Up to date with the base

Before a branch finishes it builds on the newest base branch, so conflicts are resolved and
checked by you, not at merge time. `ar next` asks for it whenever the branch is behind, also
without `deliver`:

- **Nothing pushed yet:** `git rebase <base>`. Rewriting unpublished commits needs no force push.
- **Already pushed:** `git merge <base>` into the working branch. A rebase would need a force push
  (core, "Only when ordered").
- Resolve conflicts in the sense of both sides; if a conflict needs a decision about the other
  change, ask (core step 1). Then `ar verify`: a rebase without conflicts can still break the
  build. `ar` moves the start commit to the new fork point, so diff and review cover your work only.

The base is the branch the work was cut from: the default branch, `main`, `master` or another
protected branch that contains the start commit (if several do: the default branch, else the one
the branch was created from); its `origin` ref when that is newer. If `ar` says it kept the start
commit, the base's changes stay in your diff and review: name that in the report. A branch stacked on another agent branch is not synced. `ar` does not fetch: run
`git fetch` first if others push to the base.

## Steps

`ar next` tells you which of these is still missing (push, pull request).

1. `git push -u origin <working branch>` — no `--force`, no `--no-verify`.
   If a hook blocks: core, "Hooks and permissions".
2. Pull request only when required: first write `tmp/pr.md` from the template below, then
   `gh pr create --base <base> --head <working branch> --title "<title>" --body-file tmp/pr.md`
   (`<base>`: the branch the working branch was created from, usually `main`).
3. In the report: branch, PR link, end state. Merge only when ordered (core; a standing order
   counts), as the last step after `ar next` says `finish:`, with the checks this
   project requires for a merge finished and green. Never enable auto-merge.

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
