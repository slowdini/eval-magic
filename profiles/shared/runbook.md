# Eval run — {{SKILL_NAME}} (iteration {{ITERATION}}, {{HARNESS}})

This runbook is for a human driving the run from a terminal. Work from this iteration directory
and copy-paste each step. The workspace is self-contained — you should not need the surrounding
repo.

> **Requires:** {{POSIX_REQUIREMENT}}

{{SUBJECT_LINE}}
- **Mode:** {{MODE}} — comparing `{{COND_A}}` vs `{{COND_B}}`
- **Dispatches:** {{NUM_TASKS}} (the `tasks[]` array in `{{DISPATCH_JSON}}`)

## 1. Dispatch the eval agents, then ingest

{{HARNESS_DISPATCH_NOTE}}```
{{DISPATCH_CMD}}
```

`dispatch` runs every task in its own private environment, `--jobs` of them at a time, and writes
each task's `conversation.json`. A task that already has one is skipped, so rerunning the same
command retries only what did not finish. A task that exceeds `--timeout` is stopped and recorded as
timed out rather than left to stall the campaign. Dispatch names failed tasks while the rest of the
batch continues. A conversation that stops at a scripted gate is valid eval data, not a failure. A
conversation the responder stopped — because it produced no usable reply, or because it hit
`max_turns` — is recorded too, but it ended with the task unfinished; `dispatch` warns about each
one by name and cause, and `aggregate` counts them per condition in `benchmark.json`'s
`validity_warnings`. Those runs are weaker evidence than a completed one.

```
{{INGEST_CMD}}
```

`ingest` records eligible runs, scans for stray writes, collects guarded-task blocks into
`guard-denials.json`, and grades eligible mechanical assertions. It can retain attributable
`partial-observations.json` for an interrupted task. A partial record does not start grading.
See `eval-magic docs conversations` for retry and overwrite behavior. Inspect any denial warning
before trusting the affected task. It then prints any `llm_judge` or `rubric_judge` tasks it could
not grade itself. Each run's bounded `judge-evidence.md` combines the task, final message, diff,
conversation, tool summary, and source paths; those exact bytes are the primary input shared by
that run's judge tasks. Read `eval-magic docs judging` for its caps, truncation markers, and
retention contract.

## 2. Optional: explore paired evidence before grading

`compare` puts both conditions' evidence for one eval in a single Markdown report and prints its
path. Read that report with the driving agent to identify concrete candidate assertions. A single
comparison is exploratory evidence, not a grade or a statistically reliable result.

```
{{COMPARE_COMMANDS}}
```

The commands cover every eval selected for this iteration. They require no authored assertions,
judge dispatches, or finalized benchmark.

Write assertions in the live suite (`evals/evals.json` or `<evals-dir>/evals.json`), then
re-run the `ingest` command above to test them on the saved evidence. `grade` prints the path
it read them from. Treat these runs as calibration examples. For independent measurement,
freeze the suite and run fresh sessions in both conditions. See `eval-magic docs judging`.

## 3. Dispatch the judge agents, then finalize

```
{{JUDGE_CMD}}
```

Verdicts that are already present are skipped; the summary prints `N/M verdicts present` and exits
nonzero until every task has one, so rerun the same command to fill the gaps.

Then merge the verdicts and aggregate:

```
{{FINALIZE_CMD}}
```

## 4. Read the result

`finalize` writes the cross-condition benchmark to:

```
{{BENCHMARK_PATH}}
```

Read `validity_warnings` first. Check missing runs, denials and skill access before
interpreting the `{{COND_A}}` − `{{COND_B}}` deltas. Review critical checks and rubric
levels alongside each condition's pass rate. See `eval-magic docs evaluation` for what
the comparison supports and when to keep a baseline.

## 5. Tear down

```
{{TEARDOWN_CMD}}
```
