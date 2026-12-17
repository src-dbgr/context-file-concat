---
name: clarify
description: Interview before building ("grill me") — question the user, one question per answer, until goal, limits and acceptance are established. Load for risky tasks with unclear requirements, or when the user explicitly wants to be interviewed or grilled.
---

# Clarify

An unclear task costs more later than three good questions now. This skill turns "ask when
blocked" (core step 1) into an orderly conversation — without pseudo-questions.

## Settle what you can first

Read the task, affected files, `AGENTS.md`, existing specs and issues. Do not ask anything they
or a command already answer. Note what you read; it goes into the result.

## Open points, in this order

1. **Goal:** what observable result does the user want? Who notices the difference?
2. **Acceptance:** how is "done" checkable — which command, which measurement, which threshold?
3. **Limits:** what explicitly not? Which interfaces, data, users must not change?
4. **User decisions:** deletion, breaking change, cost, security.
5. **Risks:** what would be the most expensive mistake, and how early would we see it?

Skip every point that is already established.

## How to ask

- **One question per answer.** Ask the most important open question, end the run *waiting for
  answer*, and continue with the next one once the answer is in.
- Each question offers two to four concrete options and your recommendation with one sentence of
  reasoning.
- No questions the task or repository answer; no matters of taste without effect on acceptance —
  make an assumption there ("Assumption: X; refuted if Y").
- At most five questions in total — unless the user explicitly wants to be interviewed: then walk
  the decision tree branch by branch until you share an understanding or they stop. Summarise
  each settled branch in one sentence before moving on.
- If the user says "you decide", take the recommended option and record it as an assumption.

## Result

Goal, acceptance with command, limits, user decisions, assumptions — for *risky* work as a
"Clarified" section at the top of `PLAN.md` (skill `plan-and-slice`), otherwise before the slice
list from core step 4 and in the report. Only then come the slices.
