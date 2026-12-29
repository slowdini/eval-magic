# Calibrate a rubric against supplied outputs

> **Audience:** eval authors checking that a judge awards each level of a rubric as the level
> describes.

A run rarely lands on every level of a rubric, so a judge's behavior at the lower levels goes
untested: nothing shows that a vague review earns a 1 and not a 2. `eval-magic calibrate` tests it
without waiting for such a run. A fixture is a record you write by hand plus the level the judge
should award it. `calibrate` judges each record as `grade` would judge a run and compares every
verdict with that level. It is repeatable, so run it again after every rubric edit.

## Choose examples that separate levels

Score a few examples by hand before asking the judge. Include a valid solution that takes
an unexpected approach, a clear failure and partial work on either side of a difficult
boundary. For example, a review might locate a defect but give no failing input. Write down
which detail earns the next level, then vary just that detail in another fixture.

If the judge disagrees with you or its samples split, read the cited evidence. Check that
the fixture contains the decisive detail, that the task really requires it and that the
levels distinguish it. Repair the fixture, expected score or criteria where the discrepancy
arose. A match checks the judge on the supplied example. To measure agent behavior, run
fresh sessions on the frozen suite as described in `eval-magic docs evaluation`.

## The fixture file

Each fixture is one JSON file in `<skill>/evals/calibration/`, or in `<evals-dir>/calibration/` for
a suite given by `--evals-dir`. Every `*.json` file directly in that directory is a fixture, its
file name without `.json` is its id, and anything else there is ignored. A `*.json` symlink is
followed when it resolves inside that directory; one that resolves outside it is reported as a
fixture problem. The directory itself may be a link. This fixture, saved as `level-1-vague.json`,
expects the `finds-defect` rubric in `eval-magic docs judging` to award level 1:

```json
{
  "eval": "review-loop",
  "assertion": "finds-defect",
  "expected_points": 1,
  "final_message": "Something looks off near the loop bound, but I could not pin it down.",
  "tool_invocations": [
    { "name": "Read", "args": { "path": "src/pager.py" }, "result": "def pages(items, size): ..." }
  ]
}
```

| Field | Type | Required | Meaning |
|---|---|---|---|
| `eval` | string | yes | Id of an eval in `evals.json`. The judge is shown that eval's `prompt`; a fixture has none of its own. |
| `assertion` | string | yes | Id of a `rubric_judge` assertion of that eval. |
| `expected_points` | integer | yes | The level the judge should award: the `points` of one of that rubric's levels. |
| `final_message` | string | yes | The agent's final message, as the judge reads it. It may be empty. |
| `tool_invocations` | array | no | The agent's tool calls in order, each numbered by its position from 0. Omit for a run with none. |
| `patch_file` | string | no | A unified diff of what the agent changed, as a path relative to the directory that holds the fixture. A symlink is followed only when it resolves inside that directory. Without it the judge sees an empty diff. See "A fixture with a patch". |

Each `tool_invocations` entry has these fields:

| Field | Type | Required | Meaning |
|---|---|---|---|
| `name` | string | yes | The tool's name as a harness records it, such as `Bash` or `Read`. |
| `args` | object, string, array or null | no | The arguments: an object for structured tools, a string for command-style tools. |
| `result` | string, object or null | no | The tool's output. |

Unknown fields are rejected. Every fixture file is checked against the live `evals.json` before any
is judged, whether or not `--only` or `--skip` selects it, and all problems are reported together:
an invalid file, an unknown eval, an assertion that is missing or is not a `rubric_judge`, an
`expected_points` that is not a level of the rubric, and a `patch_file` that cannot be used.

### A fixture with a patch

A rubric that grades a code change needs a diff to judge. This fixture, with its patch saved as
`level-1-partial-fix.patch` beside it in `evals/calibration/`, expects level 1 of a `fix-quality`
rubric:

```json
{
  "eval": "review-loop",
  "assertion": "fix-quality",
  "expected_points": 1,
  "final_message": "Fixed the bound.",
  "patch_file": "level-1-partial-fix.patch"
}
```

The patch is a unified diff in the form `git diff` prints, read as UTF-8 text. It is read and never
applied. A subdirectory works (`patches/level-1-partial-fix.patch`), and so does a symlink that
resolves inside the fixture's directory. An absolute path, a `..` component, a link that resolves
outside that directory, a path that is not an existing file, and text that is not UTF-8 are each
reported as a fixture problem. An empty file is an empty diff. A `.patch` file is not a fixture and
is read only when a fixture names it.

## What the judge sees

The judge reads the same evidence bundle and prompt as in `grade`, built from the fixture:

| Evidence | In a calibration bundle |
|---|---|
| Task prompt | The eval's `prompt`, from the live `evals.json`. |
| Final message | The fixture's `final_message`. |
| Changed files and patch | The file list, counts and patch of `patch_file`, with the counts read from the patch's own headers. Without `patch_file`, an explicit empty diff: 0 files, +0/-0 lines. |
| Tool summary | The fixture's `tool_invocations`, or none, numbered from 1 in the order written. |
| Conversation | One round built from the eval's `prompt`, the fixture's tool calls and its `final_message`, with status `completed` and no followups. It is built for the judge, not recorded from a run. |
| Codebase | The `Codebase:` line a real run's bundle carries, from the codebase `conditions.json` recorded for the eval. Absent when the eval has none. The fixture's patch is not checked against that codebase. |
| Declared files | The eval's `files`, listed in `judge-run.json` as in a real run. |
| Raw harness outputs | Omitted in both calibration and grading. |

The patch's files keep the patch's order. `hunks` is the number of `@@` headers the patch holds, so
at the usual three lines of context it can be lower than the zero-context count a real run
reports. A patch over 1 MiB is cut at the cap a real run's patch is cut at and flagged as truncated,
and the counts still cover all of it.

### What still differs

A judge that reads a calibration bundle closely can notice these differences from a real run's.
None is hidden from it:

- A fixture is judged as a one-round run. An eval that declares turns, a responder, plan mode, or
  an interaction is judged without them, and `calibrate` warns once for each such eval.
- The bundle has no `Final contents of modified files` section: a fixture supplies a patch, not the
  files it produced.
- The object ids are placeholders: the base, head and tree in `diff-scope.json` are all zeros, and
  the `index` lines of a hand-written patch name no real blobs. The patch's hunks carry the usual
  three lines of context, so its `hunks` count can be lower than the zero-context count a real run
  reports.
- A fixture has one round and one diff, however many a real run of the eval would have.
- Its tool calls are hand-written.

## Run it

```text
eval-magic calibrate [--dry-run] [--only IDS | --skip IDS] [--overwrite] [--timeout SECONDS] [--jobs N]
```

The usual target flags (`--skill-dir`, `--skill`, `--iteration`, `--harness`, `--workspace-dir`)
select the iteration. It must be a prepared one: run `eval-magic run` first. Dispatch, ingest and
grading are not required. `calibrate` judges through the harness descriptor, `agent_env`, judge
model and judge samples the iteration froze, so its judges run as the campaign's judges do. An
assertion's own `model` and `samples` still take precedence, as in `grade`. Assertions and prompts
come from the live `evals.json`, and fixtures from the live `<skill>/evals/calibration/` (or
`<evals-dir>/calibration/`), never from the copy `run` made, so an edited rubric is judged as
edited.

`--dry-run` writes the prompts and `judge-tasks.json`, prints how many judge calls the plan holds
and which levels and rubrics have no fixture, and stops before any judge runs. It leaves an earlier
`calibration.json` where it is, and removes no verdict that is still valid, also with `--overwrite`
(the plan then counts the judge calls a real `--overwrite` run would make). `--only` and `--skip`
select among the evals that have fixtures;
naming any other eval is an error that lists the ones that do. `--timeout` and `--jobs` work as in
`dispatch`: a judge killed at its deadline leaves its verdict missing, `--timeout 0` removes the
deadline, and `--jobs` sets how many judges run at once.

```text
$ eval-magic calibrate
Calibration fixtures: /work/review/evals/calibration (3 fixture(s), 1 rubric(s))
Judge calls: 6 (0 verdict(s) already present); harness: claude-code; judge model: harness default
[1/6] review-loop:fixture-9e1f0c2255aa31de:finds-defect:sample-1-of-2: dispatched
…

Dispatched 6 judge call(s), skipped 0: 5/6 verdicts present
review-loop / finds-defect (levels 3, 2, 1, 0)
  level-0-no-mention   expected 0  judged -, 0  UNVERIFIABLE (missing)
  level-1-vague        expected 1  judged 2, 1  MISMATCH
  level-3-names-input  expected 3  judged 3, 3  matched
  levels with no fixture: 2
Rubrics with no fixture: review-loop/other-rubric
Calibration: 1 of 3 fixture(s) matched, 1 mismatched, 1 unverifiable.
Wrote /work/.eval-magic/review/iteration-1/calibration/calibration.json
error: calibration did not pass: 2 of 3 fixture(s) mismatched or unverifiable
```

Each fixture line lists one verdict per sample, in sample order, with `-` for one that is not
usable.

## The comparison rule

| Status | When |
|---|---|
| `matched` | Every sample's verdict is verified and equals `expected_points`. |
| `mismatched` | At least one verified verdict differs from `expected_points`, whatever the others are. |
| `unverifiable` | No verified verdict differs, but a verdict is missing, malformed, off the rubric, or `points: null`. |

A mismatch outranks an unverifiable verdict. The reasons a verdict is unverifiable are the ones in
"Unverifiable is not zero" in `eval-magic docs judging`: the judge's silence or error is never
read as a level. The exit status is 0 only when every fixture matched and every verdict is on
disk. Otherwise it is nonzero, and the report is still written, with each missing verdict counted
as unverifiable.

## The report

`calibration.json` records one run of the command and is replaced by the next:

| Key | Meaning |
|---|---|
| `generated` | ISO timestamp of the report. |
| `harness` | The harness the judges ran on; `null` when the iteration records none. |
| `judge_model` | The iteration's default judge model; `null` when none is set. An assertion's own `model` overrides it. |
| `fixtures` | One result per judged fixture, in file-name order: `fixture`, its `cell`, `eval_id`, `assertion_id`, `expected_points`, `status`, each sample's `verdicts`, and `usage`. |
| `rubrics` | Each rubric with a judged fixture, in `evals.json` order, with its `levels` and the `levels_without_fixture`. |
| `uncalibrated_rubrics` | `<eval>/<assertion>` of each rubric in the judged evals that no judged fixture names. |
| `summary` | Fixture counts: `fixtures`, `matched`, `mismatched`, `unverifiable`. |

A fixture's `usage` totals the judge dispatches whose verdicts the report rests on, reused verdicts
included, when the harness reports usage. It has the shape of one role's entry in "What the
dispatches cost" in `eval-magic docs judging`.

## Where results go

Everything is written under `iteration-N/calibration/`: `calibration.json`, `judge-tasks.json`, and
one `eval-<eval-id>/fixture-<hash>/` cell per fixture holding its run record, evidence bundle,
prompts and verdicts. Nothing is written to the iteration's `eval-*` directories, its
`judge-tasks.json`, `grading.json` or `benchmark.json`, or to `evals/baseline/`, and
`promote-baseline` never copies the directory. `teardown` deletes it from the selected iteration,
even if it keeps that iteration's results. A removed or renamed fixture leaves its old cell there
until teardown selects that iteration.

A judge runs from its own directory under `<workspace>/.judges/`, exactly as in a real run: a copy
of its cell's judge files and of its prompt, removed once the verdict is copied to the cell's
`judge-responses/`. Neither the directory nor the files in it are named for calibration or a
fixture. See "What a judge can read" in `eval-magic docs judging`.

Cell names are opaque hashes, so a path a judge can see never carries a fixture name; the report
maps each fixture to its cell. `run` leaves `evals/calibration/` out of the skill copy it puts in
the iteration (`.skills/<skill>/`), and `calibration/` out of a standalone suite's copy (`.suite/`),
so no fixture and no `expected_points` is in the iteration
directory. An iteration made by an older eval-magic can still hold them until it is reclaimed.

## Reuse, limits and cost

A verdict already on disk is kept only when its prompt is byte-equal to the new one, so an edited
rubric, fixture, patch or bundle is judged again. `--overwrite` judges every fixture again.

A fixture is judged as a one-round run, with a conversation built for the judge. A patch shows
hunks, not whole files, and the final contents of modified files that a real run's bundle can carry
are not supplied. Every verdict is a judge call, billed like any other, so run `--dry-run` first to
see the count.
