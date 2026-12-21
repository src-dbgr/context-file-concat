---
name: diagnose
description: Narrow down bugs, regressions, crashes, flaky failures and performance problems systematically — fast reproduction, hypotheses, proven cause, then the fix. Load when the task fixes a bug or a performance problem (core step 3).
---

# Diagnose

Goal: **prove** the cause before fixing it. A green test after a guess proves nothing if it was
never red.

If the cause is obvious after reading (e.g. a typo, a wrong comparison), steps 1, 3 and 4 are
enough; the hypotheses of step 2 can be skipped.

## 1. Reproduce

- First goal is **fast** feedback: the smallest command that shows the bug within seconds (test,
  script, measurement). It must be red now or show the bad value.
- Flaky failures: run the command in a loop (e.g. 50 times) and record the failure rate; raise
  the rate with more load, less time, parallel runs.
- If you cannot reproduce: record what you tried and which conditions are missing (data,
  environment, steps). No reproduction, no fix — end state *not done*, missing conditions under
  "Open items" (core, end states).
- Performance: several runs, median, fresh state per run; measure what the user feels (skill
  `testing`, section performance).

## 2. Narrow down

- Write down two to four hypotheses, each with an observation that would refute it.
- Test the cheapest first: logs, targeted output, a breakpoint, a test with less data.
- Instrument at component boundaries (input/output per layer) to find where correct data turns
  wrong. Remove the instrumentation afterwards.
- Regressions: `git bisect run <repro command>` between the last good and first bad state, if
  the command is fast enough.
- Record every refuted hypothesis; it belongs in the report (dead ends).

## 3. Prove the cause

The cause is proven when a targeted change exactly there turns the repro command from red to
green — and reverting that change turns it red again.

## 4. Fix

- Fix the cause, not the symptom. No `try/catch` around the error, no longer timeout, no weaker
  assertion (core, "Only when ordered").
- The repro command becomes the regression test. If it fits better as an invariant, propose that
  in the report; change `.agent-rules.json` only when the user orders it (core, "Only when
  ordered").
- Look for the same pattern elsewhere; report findings instead of changing them unasked (core
  step 5).

## Report

Reproduction (command, before/after), proven cause, refuted hypotheses, fix, similar spots.
