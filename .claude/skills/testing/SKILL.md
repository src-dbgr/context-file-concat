---
name: testing
description: Red-then-green, which tests add value, and how UI and performance are checked. Load before a slice changes behaviour (core step 5), when writing or reviewing tests, or when UI or performance are affected.
---

# Testing with value

Guiding idea: make classes of bugs impossible through structure and contracts where you can;
tests are the net underneath — sharp, not bloated. Carried over from v2 `modules/quality.md`.

## Prevent regressions by design

- **Dependency rule:** inner layers know no outer details. No cycles.
- **Narrow, stable contracts:** version public interfaces, events and schemas; breaking changes
  are *risky* (core step 2).
- **One writer per datum.** Parallel work gets separate files.
- **Idempotent boundaries:** repeating yields the same state.
- **Risky cutovers** behind a flag or adapter, so the way back is not a hotfix.
- **Characterise before rebuilding:** for legacy code pin the behaviour with a few tests first.

## Red, then green

For every behaviour change and every bug:

1. Write the test that requires the new behaviour or shows the bug first.
2. Run it and see it **fail** — for the expected reason, not because of a typo.
3. Write the smallest code that makes it pass. Then clean up; the test stays green.
4. A test you never saw fail proves nothing.
5. One test, then the code — not all tests up front. Test through the unit's public interface,
   not its internals.

Where this is not possible (UI without testability, prototype), say so in the report and name
how you checked instead.

## What must be tested

| Level | Purpose | When |
|-------|---------|------|
| Contract / schema | see broken interfaces at once | public APIs, events, persistence |
| Unit at the domain core | invariants of the logic | pure logic without I/O |
| Integration at boundaries | adapters, DB, queue | where real boundaries exist |
| Characterisation | keep legacy behaviour | before a risky rebuild |
| Targeted regression | exactly the bug that was fixed | after every fix — mandatory |
| E2E / visual | a few critical user paths | not every click |

## What is not tested

- getters, setters, framework glue without logic
- private helpers that change with every refactoring
- mirrors of production code ("everything mocked, assert true")
- snapshot walls without meaning
- the same invariant on three levels
- tests only because a coverage tool was red

Rule of thumb: if the test fails — would a user or a contract break? If not, do not write it or
move it to the right level. Deleting or weakening existing tests only when ordered (core).

## UI (`when: ui`)

1. A few critical paths automated with the project's tool (typically Playwright): normal case
   plus relevant empty and error states.
2. Visual regression only where layout is prone to regress; narrow crops.
3. For complex UI also look at screenshots and check them against the task.
4. Verification screenshots are stored under `tmp/`, never in a commit. Baselines of the product suite are
   managed by the project's convention.

## Prove it in the running app

Green unit tests do not show that a user can use the change. When behaviour visible from
outside changes (a page, an endpoint, a CLI), prove it against the running program:

1. Prefer one project command that does it deterministically, e.g. `npm run verify:<area>`:
   start or reuse the dev server, sign in with seed data, request the page or endpoint and
   assert on its content (`curl -fsS … | grep -q "<expected text>"`), take a screenshot into
   `tmp/`. Exit 0 = proven. Print the fix for each failure ("dev server not running: npm run
   dev") — the message is the instruction for the next agent.
2. Long or environment-heavy proofs belong in `invariants` with `when: ui`, so `ar verify` runs
   them when the UI is affected. Propose such a command if the project has none; changing
   `.agent-rules.json` is the user's (core, "Only when ordered").
3. Without such a command, do it by hand once and write in the report exactly what you ran and
   what you saw. A proof you did not run is *unverified*, not *done*.

## Performance (`when: perf`)

1. Measure first, then change: the same command shows the problem before and the fix after.
2. Measure what the user feels (e.g. time until the list is ready), not a proxy value.
3. Several runs, median; fresh state per run if the first start is the problem.
4. The threshold lives in the invariant's command; exit 0 means passed.
5. Slow or noisy measurements belong in `invariants`, not in `check` — propose them; change
   `.agent-rules.json` only when the user orders it (core, "Only when ordered").

## Finish

In the report: which tests are new and why, which you deliberately did not write.
