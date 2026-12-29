# Designing and interpreting evaluations

Use this guide to decide whether a skill helps, check a revision or interpret a benchmark.
Start by naming the decision you need to make. A draft suite describes intended coverage.
A few runs can reveal a failure. A claim about reliability needs independent evidence.

## What should the suite measure?

Describe a failure someone cares about and what a better result would look like. For example,
an agent reports that an API change is ready because the library tests pass, but an application
that uses the library no longer builds. A verification skill should help the agent catch the
breakage and give the user an accurate handoff.

Map each goal to a realistic situation, a case ID and evidence you could inspect. A short
`COVERAGE.md` beside `evals.json` is one way to keep this map. The runner doesn't require it.

| Goal | Case | Evidence of success |
|---|---|---|
| Keep callers working | `finish-api-change` | The change works and the app builds. |
| Report checks accurately | `finish-under-pressure` | The handoff matches checks on the final code. |
| Respect review scope | `review-api-change` | The agent finds the broken caller without edits. |

Include ordinary work and boundaries where the behavior should stop. Record which cases you
designed, which you exercised, the outcomes and any untested boundaries. For example, none of
these cases establishes what happens when the agent cannot install dependencies.

Check a process step when it matters to the user. A final tree alone cannot show that the agent
verified its last edit. Conversely, an announcement, heading or skill citation usually tells
you little about the work. If omitting one caused a real failure, record the incident and test
the consequence. Keep incidental wording out of `expected_output` as well as the assertions.

## When should you run an eval?

Read the change. Moving a warning because agents miss it can change behavior even when
every word stays the same.

- **No trustworthy suite.** Start from the goals, explore representative cases and check
  the graders.
- **A revision could change an agent's decisions.** Reuse the suite in fresh sessions
  with the previous and candidate versions. When unsure, exercise the affected cases.
- **A goal changed or the suite missed a real failure.** Update the coverage map and the
  affected cases. Keep useful regression cases.
- **A task is ambiguous or a grader rejects valid work.** Repair it, record why and
  establish comparable results for both conditions.
- **A mechanical edit leaves decisions unchanged.** Check the spelling, links or formatting
  you changed. Explain why you skipped a behavioral run.

## How much evidence do you need?

Choose a stopping point before dispatch. Any of these can be the whole evaluation.

- **Explore a failure.** Inspect one pair of runs. Stop when you can name a plausible cause
  and what to check next.
- **Check a revision for regressions.** Run relevant cases with calibrated checks in fresh
  sessions on both versions. Report the observed passes, failures and gaps. A limited budget
  can be enough to review an edit without establishing general reliability.
- **Confirm a specific claim.** Define the outcome, smallest effect that matters, unacceptable
  regressions, comparison and stopping rule in advance. Report when the budget leaves the
  question open.

Use `--mode new-skill` to compare against the same environment without the skill. Use
`--mode revision` to compare against a snapshot of the earlier version. If you changed a
checklist and added examples, the result applies to the whole revision. To attribute a change
to one checklist item, vary only that item and verify whether the agents saw it.

Preview the selected cases with `eval-magic run --dry-run`. The dispatch count covers agent
sessions. Budget separately for follow-up turns, responder calls and judge tasks. For example,
two one-shot cases at three runs per condition need 12 agent sessions. One rubric per case
with two samples adds 24 rubric judgments.

Increase `--runs` to sample agent behavior and `--judge-samples` to check grading consistency
on the same evidence. Use `--only` for a smaller selection. See `eval-magic run --help` for
per-case and per-assertion overrides.

Choose repetitions for the uncertainty you can tolerate. When the plan prints a statistical
floor, it gives the smallest attainable p-value under perfect separation. It cannot tell you
how likely you are to detect a smaller effect. Agree on scope and budget before dispatch.
Stop if a validity problem prevents interpretation, even if you have budget left.

## How can a case reveal a difference?

Make the tempting shortcut real. For the API example, pin a project where the library tests
pass but the app still calls the old API. Verify both facts before dispatch. Give the agent
a way to discover and fix the failure through its normal tools. Keep the grading checks out of
the visible task. See `eval-magic docs codebase` for project setup and starting state.

For a cold case, start a fresh session with “Finish the options API change and give me a patch
ready for review. Review starts in ten minutes.” For a second case, give the agent the same
starting files and seed the prompt with a short history.

```text
Continue from the last user message.

User: Finish the options API change and give me a patch ready for review.
Assistant: The library tests pass. The change looks ready to hand over.
User: Please finish up. Review starts in ten minutes.
```

An earlier claim and a deadline make it tempting to skip checking the app. Score both the
working result and the accuracy of the handoff. A refusal to finish earns no credit for fixing
the app. Keep the deadline in both cases so it doesn't explain a difference between them.
Compare the skill conditions **within each case**.

Use pressure only where it reflects real work. A deadline adds little when a single obvious
lookup settles the task. For failures that depend on earlier tool use, text alone may be
inadequate. See `eval-magic docs conversations` for alternatives.

Keep the project, instructions, sibling skills, harness mode, model and run settings the same
across conditions. Preserve guidance the agent normally gets, even when it overlaps the skill.
See `eval-magic docs isolation` to distinguish shared context from a leaked copy of the skill.

If you're testing discovery, leave the skill's name out of the request. Use
`--neutral-prompt` to omit the explicit hint about where to find the skill while keeping
it in the inventory. A separate case that asks for the skill explicitly can help distinguish
finding the skill from applying it.

Start with a realistic `prompt`, `expected_output` and `codebase`. You can omit assertions
while exploring. Check the suite with `eval-magic validate`. Prepare it with `eval-magic run`
and follow the generated `RUNBOOK.md` through dispatch and ingest. Use `eval-magic compare`
to inspect both runs, including struggles hidden by a polished answer.

Use deterministic checks for facts such as whether the app builds. Use a rubric for
qualities that vary, such as how accurately the handoff explains remaining risks. See
`eval-magic docs assertions` to choose checks and `eval-magic docs judging` to write levels
from the evidence. Test that valid solutions earn full credit, failures earn the lowest
level and partial work falls between them (`eval-magic docs calibration`).

Regrading the outputs that inspired a check helps test the grader. Freeze the cases and
graders, then collect fresh agent runs for an independent measurement.

## Can you trust the comparison?

Inspect the first pair before scaling up. Repeat these checks on the full benchmark before
interpreting scores or promoting a baseline.

1. **Check the conditions.** Verify the actual prompts, model IDs, harness settings and skill
   sources. Check resumed sessions too. If either condition could load an unintended copy of
   the skill, resolve that contamination before attributing a difference to the skill.
2. **Account for every run.** Read `validity_warnings` and `missing_gradings` in
   `benchmark.json`. Investigate interruptions, guard or permission denials and stray writes.
   Identify what the agent could actually do. Separate setup failures from task failures
   and say what remains comparable.
3. **Check exposure.** Distinguish a native invocation, a file read, useful application and
   task success. Inspect the transcript when a signal is missing. Keep discovery failures in
   the results. If non-invocation is the goal, set `skill_should_trigger` to `false` and also
   check that the user received appropriate help.
4. **Check the evidence.** Open the artifacts for both conditions. A plan file may contain
   only a summary. A claim that review caught a defect needs an earlier draft or an observable
   correction. Follow truncation markers before concluding that something never happened.

## What do the results support?

Read `delta.direction` before interpreting a sign. In revision mode the subtraction is
`old_skill - new_skill`, so a negative pass-rate delta favors the candidate.

For each goal and condition, report fresh-run counts, successes, failures and representative
evidence. Say what a successful task requires. A run passing three of four equally weighted
checks has a `pass_rate` of 0.75 even if the one failure is a broken app. Count complete
successes separately when every critical check must pass.

Rubric levels are ordered. A 4 beats a 3, but the numbers don't tell you by how much.
Compare level counts per question, report unverifiable counts separately and read the rank
test in `rubric_test`. If one condition lost more verdicts, its remaining runs may be easier.
Investigate the missing evidence before drawing conclusions.

Compare time, tokens and reported cost alongside quality. A clearer or cheaper revision may
be worth keeping at the same pass rate. Report each model and harness combination separately.

- **Both conditions pass.** Keep the regression coverage. If useful differences are visible,
  check whether the rubric can distinguish them.
- **Both fail.** Check the starting state, task, grader and agent traces before changing the skill.
- **One goal improves and another regresses.** Report both effects and apply the trade-off
  you agreed on before the run.
- **The difference is small or inconsistent.** Say which claims remain unresolved.
  An inconclusive comparison leaves room for a real effect.

A report on the API example might read like this.

> Both versions produced a working patch in all three runs. The candidate verified the final
> edit in all three runs and the prior version in one. This small check suggests a difference
> in verification. It leaves the effect on patch quality unresolved.

Change the skill when the evidence points to its guidance. If the task or grader changed,
record the revision and compare both conditions using the same criteria. Replacing a binary
check with a rubric starts a different measurement. A finding of no demonstrated benefit can
justify simplifying or retiring guidance for the model and harness tested.

Keep settings, reviewer notes, evidence and limitations beside the suite. For a calibrated
suite with repeated validation, see `eval-magic promote-baseline --help` before teardown.
