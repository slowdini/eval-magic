# Sourcing a codebase into a task environment

> **Audience:** Eval authors choosing, pinning, and verifying a project for coding tasks.

Every eval runs against a project codebase. Declare a `codebase` in `evals.json` and every
`(eval, condition, run)` environment is built from a checkout of it — with history, on a branch,
ready for the agent under test to work in.

Before choosing a project, name a plausible failure or quality difference and find the part
of the project that could expose it. For example, if a skill helps agents check callers before
changing an API, look for a caller outside the library's own tests. Confirm that the agent
can find it and that the available tools can run the relevant check.

If one obvious lookup settles the task, both conditions may already perform as well as the
check can measure. Keep the case if it protects against a regression. To explore a harder
decision, choose a project where the extra work matters. See `eval-magic docs evaluation`
for a worked example.

## Choose a source during `init`

With no codebase option, `eval-magic init` uses the Weeknight example project at its pinned
baseline:

```sh
eval-magic init
```

The generated `evals/evals.json` contains this `codebase` value:

```json
{
  "url": "https://github.com/slowdini/eval-magic-fixture",
  "ref": "b6d269c1cdedf7cadb53bacc41acaf5f2cdbe03f"
}
```

Choose another Git source by providing its URL and ref together:

```sh
eval-magic init \
  --codebase-url https://github.com/slowdini/eval-magic-fixture \
  --codebase-ref b6d269c1cdedf7cadb53bacc41acaf5f2cdbe03f
```

`init` records those values without contacting the remote. `run` resolves the source and fails
before provisioning environments if the repository or ref is unavailable.

For local work, name a directory already on disk or use the invocation directory itself:

```sh
eval-magic init --codebase-path .
eval-magic init --codebase-cwd
```

A relative `--codebase-path` resolves from the directory where you invoke `init`. Relative path
inputs and `--codebase-cwd` are written relative to the generated `evals/` directory. An absolute
`--codebase-path` remains absolute. Local sources are convenient for iteration but carry the
portability limits described under "A `path` source is not reproducible elsewhere."

The URL/ref, local path, and current-directory modes are mutually exclusive. The chosen source is
written into the eval file, so the committed configuration records which project the suite uses.

## Choose the project scale

### Start with Weeknight

[Weeknight](https://github.com/slowdini/eval-magic-fixture) is a React and TypeScript meal-planning
web app. It has multiple routes, browser persistence, ingredient aggregation, tests, linting, and a
production build without a backend or external service. Use it for a first full-codebase eval or for
tasks where a compact project makes the agent's decisions easy to inspect.

Suitable tasks include changing planner validation, extending the recipe filters, migrating stored
state, fixing shopping-list aggregation, or improving an interaction with focused tests. Pin the
project commit in the eval file even when a later revision exists; change the ref as a
deliberate eval-suite revision.

### Use eval-magic as a complex project

Use [eval-magic](https://github.com/slowdini/eval-magic) when the skill needs a larger codebase with
cross-module Rust behavior, schemas, generated artifacts, integration tests, and repository-level
contributor instructions. This project is appropriate when navigating and preserving those
contracts is part of what the eval should measure.

This command scaffolds a pinned eval-magic source:

```sh
eval-magic init \
  --codebase-url https://github.com/slowdini/eval-magic \
  --codebase-ref e30a5091c844e07f3aa664413aa7735a11b0a52a
```

The larger repository increases preparation, dispatch, and review work. Prefer Weeknight unless the
task genuinely needs the extra architectural surface. Project instructions and project-local skill
sources remain part of either project unless the eval opts out as described below.

## Declare one

A git repository, with an explicit ref:

```json
{
  "skill_name": "implement-feature",
  "codebase": { "url": "https://github.com/slowdini/example-project", "ref": "v1.4.0" },
  "evals": [
    { "id": "add-a-feature", "prompt": "...", "expected_output": "..." }
  ]
}
```

Or a directory on this machine:

```json
{ "codebase": { "path": "../../projects/legacy-service" } }
```

A relative `path` resolves against the directory holding `evals.json`, so a committed config means
the same thing in every clone of the skill. Unlike `files_root`, it may be absolute or point
outside the skill tree — that is the point of it.

The config-level `codebase` is a default. Any eval can override it:

```json
{
  "codebase": { "url": "https://github.com/slowdini/example-project", "ref": "main" },
  "evals": [
    { "id": "small-fix", "prompt": "...", "expected_output": "..." },
    { "id": "big-refactor", "prompt": "...", "expected_output": "...",
      "codebase": { "path": "/srv/projects/monolith" } }
  ]
}
```

## Where suite-relative paths resolve

The directory holding `evals.json` is the suite directory: a skill's `evals/`, or the directory
`--evals-dir` names for a suite that lives outside every skill (see `eval-magic docs isolation`).
Every relative path the suite declares resolves against it:

| Field | Source |
| --- | --- |
| `codebase.path` | `<suite>/<path>`. It may also be absolute or point outside the suite. |
| `files`, `starting_state.uncommitted_files`, `plan_source` | `<suite>/<files_root>/<path>` when the eval sets `files_root`, otherwise `<suite>/<path>` |
| `command_check` `setup_files` | `<suite>/<path>` |
| `mutation_check` `replace` sources and `patch` | `<suite>/<path>` |

`setup` and `baseline_check` commands receive the suite directory's absolute path as
`EVAL_MAGIC_EVALS_DIR`. `calibrate` reads its fixtures from `<suite>/calibration/`, and
`promote-baseline` writes `<suite>/baseline/`.

## `ref` is required

A git source must name a branch, tag, or full commit SHA. The runner resolves it and records the
commit, so a report says which tree it measured. An eval tracking whatever `main` happened to be
could not be re-run against the state it reported on, which is the point of recording provenance at
all.

Resolution happens before any environment is created. An unreachable repository or a ref that does
not exist fails the run while it has still built nothing.

## Project config and skill sources

The sourced tree is preserved by default, including harness instructions, settings, plugins, and
project-local skills. For example, `CLAUDE.md`, `AGENTS.md`, `.claude/settings.json`, and
`.opencode/settings.json` remain visible in every comparison arm.

Preserving project skills can contaminate a comparison when the codebase provides the
subject or one of its staged siblings. `run` records those matches in `plugin-shadow.json` with
`class: "codebase-sourced"`, separately from `class: "operator-environment"` findings caused by
global skills or installed plugins. Subject collisions are comparison-invalid; sibling collisions
follow the symmetric/asymmetric rules in `eval-magic docs isolation`.

Opt an eval out of only the harness-discoverable project skill roots when the codebase's skills are
not part of the task being measured:

```json
{
  "codebase": {
    "url": "https://github.com/slowdini/example-project",
    "ref": "v1.4.0",
    "exclude_skill_sources": true
  }
}
```

The default is `false`. When set to `true`, eval-magic moves every project skill root declared by
the selected harness out of each task environment before staging. It applies equally to both arms,
every repetition, revision mode, and `--no-stage`. Root instruction files and other harness config
remain in place. OpenCode, for example, excludes `.opencode/skills`, `.claude/skills`, and
`.agents/skills`, while Antigravity excludes `.agents/skills`, `.agent/skills`, `_agents/skills`,
and `_agent/skills`, because their descriptors declare all of those discovery roots. For a BYOH descriptor
with no project skill roots, the setting is recorded and makes no filesystem change.

If the codebase owns a generated destination such as `local-widget-audit`, the
runner backs it up, stages the evaluated copy for that arm, and restores the original during
cleanup. The real names `--neutral-prompt` stages are backed up and restored the same way. An
explicit `--stage-name` refuses to overwrite an occupied directory.

Cleanup uses `.skills-manifest.json` in the harness skills directory. In a pre-existing root
it restores the listed entries and preserves unrelated skills, including those beginning with
`local-`. A root created for staging can be removed as a whole. Without the manifest, skill
cleanup leaves the directory alone. An unreadable or invalid manifest stops skill cleanup.
Keep the manifest and its backups until teardown succeeds.

The effective `exclude_skill_sources` value is recorded with each codebase in `conditions.json`,
every task in `dispatch.json`, every `run.json`, `benchmark.json`, and promoted `BASELINE.md`.

## Framework files stay out of the project's own tooling

Staged skills live *inside* the task repository, under the harness's skills dir. A project whose
lint or format step globs the whole tree would otherwise report eval-magic's own artifacts as
project failures — and only in the arm that stages a skill, because the control arm has no staged
skills to find. That biases every `command_check` running the project's checks, and it hands the
agent under test a red check listing files it did not create and must not touch.

So `run` writes a delimited block into the project's own ignore files, naming the paths the runner
placed:

```
# >>> eval-magic framework files >>>
# Staged by `eval-magic run` so this project's own tooling does not report them.
# See `eval-magic docs codebase`.
/.eval-magic-outputs/
/.claude/skills/
/.claude/settings.local.json
# <<< eval-magic framework files <<<
```

The paths come from the selected harness descriptor — its `skills_dir` and the file its write guard
stages — plus the framework outputs directory, so a BYOH harness gets its own paths without
configuring anything. The block is written into **every** environment: both arms, every repetition,
revision mode, and `--no-stage`. An entry present in one arm only would trade one asymmetry for
another.

Which ignore files get the block is detected from the codebase's own tooling:

| Detected | Ignore file | Created when the project has none |
| --- | --- | --- |
| Prettier | `.prettierignore` | yes |
| ESLint | `.eslintignore` | no — ESLint 9's flat config no longer reads it; `run` warns when it is missing |
| Stylelint | `.stylelintignore` | yes |
| markdownlint | `.markdownlintignore` | yes |
| Docker | `.dockerignore` | yes |

Detection reads config-file markers and `package.json` dependencies anywhere in the tree. The list
is short because the ignore-file convention is: Python, Rust, and Go formatters have no ignore file
and already skip dot-directories, so they never see the staged skills in the first place.

When ESLint is detected and the project has no `.eslintignore`, `run` cannot hide the staged skills
from it, and prints one warning that says so. A legacy `.eslintrc` project fixes this by declaring
`"ignore_files": [".eslintignore"]`, which creates the file. A flat config (`eslint.config.*`)
reads no ignore file, so there is nothing to write: add the framework paths to the config's
`ignores` (an overlay of the config file does it), or declare `"ignore_files": []` to accept the
gap and silence the warning. Without one of those, `eslint .` lints the staged skill's `.ts` and
`.js` files in the treatment arm only; a `baseline_check` that runs the project's lint reports that
failure before dispatch (see "Prepare the environment before the agent starts").

Name the ignore files yourself when the project's are somewhere detection will not look, or when
you want none at all:

```json
{
  "codebase": {
    "url": "https://github.com/slowdini/example-project",
    "ref": "v1.4.0",
    "ignore_files": ["tooling/.prettierignore"]
  }
}
```

A declared list replaces detection rather than extending it, and each path is created if missing.
Paths are relative to the environment root and may not escape it. `"ignore_files": []` opts out
entirely, leaving every ignore file exactly as the codebase wrote it.

`.gitignore` is never a target. The baseline commit force-adds harness config dirs, so an entry
there would hide nothing from Git — but it *would* hide the staged skills from every
`.gitignore`-aware tool the agent uses, such as `rg`, which would damage the treatment arm instead
of protecting it.

Unlike `exclude_skill_sources`, no artifact records this: the written file is committed into each
environment's baseline, so `git show refs/eval-magic/baseline:.prettierignore` inside any task
environment is the evidence, per arm and per run. `run` also prints the files it wrote.

## Prepare the environment before the agent starts

`run` can execute two shell commands once in each task environment before the agent starts, in this
order: `setup`, which prepares the project, then `baseline_check`, which tests it. An eval declares
either, both, or neither. Between the two, `run` applies the eval's `starting_state` when it declares
one: a branch to start on and files to leave uncommitted, described in "Start from someone else's
uncommitted work". Once the steps have run, `run` brings the baseline ref up to date with what they
left behind, so the run is measured against the environment as the agent finds it.

### Install dependencies with `setup`

A checkout does not contain `node_modules/` or any other installed dependency unless the project
commits it. A suite that needs them has two poor options: tell the agent to install in every
prompt, which spends a turn and spends it differently in each arm, or give up on running the
project's own tests. `setup` is a command `run` executes in every environment before the agent
starts, so both arms begin with the project ready.

```json
{
  "skill_name": "fix-lint-errors",
  "codebase": { "url": "https://github.com/slowdini/example-project", "ref": "v1.4.0" },
  "setup": { "command": "npm ci", "timeout_seconds": 900 },
  "baseline_check": { "command": "npm run lint" },
  "evals": [
    { "id": "fix-lint", "prompt": "...", "expected_output": "..." }
  ]
}
```

Declared at the top level, `setup` is the default for every eval. Declared on an eval, it replaces
that default completely. `command` and `timeout_seconds` follow the rules given for `baseline_check`
below: POSIX shell text, a timeout of at least 1 second that defaults to 600, and the command and
its child processes stopped at the deadline. `setup` runs first in each environment, from the
environment root and outside the write guard, with the same environment variables as
`baseline_check`. It runs once per environment, for both arms and every repetition, so `--runs 10`
runs it 20 times. It is not `command_check`'s `setup_files`, which injects held-out files at grading
time.

**What a failure does.** A failing `setup` stops `run`, because every task would start on an
environment the suite did not intend. A non-zero exit, a timeout, a signal, or a shell that could
not be started fails it. `run` stops at the first failing environment: no later environment starts,
and nothing else runs in that one, neither its `baseline_check` nor the Git steps that follow the
commands. Before it exits, `run` writes `env-prep.json` and the failing command's log, so the record
holds every environment prepared so far plus the failing one. The error names the command, the
environment, and the reason, shows the last 10 lines the command printed, and says how to run again:

```
error: setup `npm ci` failed in eval 'fix-lint', without_skill: exit code 1
  last output:
    npm ERR! code ENOTFOUND
  full log: /…/iteration-3/env-prep/fix-lint-without_skill-setup.log
  iteration-3 is incomplete: fix the setup command, then rerun with --iteration 3
```

The output block lists stdout, then stderr, so the command's own error message is the last thing
shown. It skips blank lines and is left out when the command printed nothing or could not be
started; the log file keeps both streams under their own headings. Fix the command, then run
`eval-magic run` again with `--iteration 3`: `--iteration N` rebuilds that iteration and replaces
its record and logs.

**What it may leave behind.** Anything: new files, edits to tracked files, commits, staged changes,
a branch switch. Whatever it leaves is the environment the agent starts from, not the agent's
change, and "What a command leaves behind is the start state" below describes how `run` records
that. What it means for the command you write:

- A project that does not ignore `node_modules/` snapshots all of it after `npm ci`, so ignore it
  in the project's `.gitignore` before relying on `setup`.
- Git settings the command changes are put back. A `prepare` script, such as husky's, that points
  `core.hooksPath` at the project's own hooks is undone, so the environment's hooks stay disabled.
  The reflog is removed afterwards.
- Changes staged with `git add` stay staged, and the snapshot includes them.
- Do not delete what `run` placed in the environment root. `git clean -x` removes the ignored
  `.eval-magic-outputs/` directory the dispatch needs.
- A remote the command adds stays, but the armed write guard denies every remote Git operation, so
  it is usable only in a `--no-guard` suite.

### Check the project with `baseline_check`

A project whose lint, type check, or test step is already red hands the agent a failure it did not
cause, and the arm that stages a skill can start red when the other arm does not. `baseline_check`
is the project's own check, run before dispatch, so that failure shows up as a warning instead of
as a result.

```json
{
  "skill_name": "fix-lint-errors",
  "codebase": { "url": "https://github.com/slowdini/example-project", "ref": "v1.4.0" },
  "baseline_check": { "command": "npm run lint && npm run typecheck", "timeout_seconds": 600 },
  "evals": [
    { "id": "fix-lint", "prompt": "...", "expected_output": "..." },
    { "id": "no-typecheck", "prompt": "...", "expected_output": "...",
      "baseline_check": { "command": "npm run lint" } }
  ]
}
```

Declared at the top level, the check is the default for every eval. Declared on an eval, it replaces
that default completely. An eval cannot switch an inherited default off; give it a different
command. `command` is POSIX shell text, run with `sh -c`, and as trusted as a `command_check`
command. `timeout_seconds` is an integer of at least 1 and defaults to 600. At the deadline the
command and its child processes get SIGTERM, then SIGKILL if any are left after 5 seconds, and the
check counts as failed.

**When it runs.** After the baseline commit and the ignore files are written, and after the
environment's `setup` and `starting_state` when declared, before dispatch, one environment at a
time. It sees the environment as the agent will find it, with whatever `setup` installed and the
`starting_state` put in place. Every environment of an eval
that declares a check runs it: both arms and every repetition, so `--runs 10` runs it 20 times.

**Where it runs.** From the environment root, outside the write guard. The guard governs the
agent's tool calls from dispatch on, and `run`'s own processes are not tool calls. The command gets
your environment, your `HOME`, your Git configuration, and your network, plus one variable:
`EVAL_MAGIC_EVALS_DIR`, the absolute path of the suite directory (the skill's `evals/`, or the
`--evals-dir` given), for files kept beside the suite. Guard profile detection runs before the command does, so a marker file the command
generates is not seen; declare `guard.profiles` when the profile depends on one.

**What a failure does.** It warns, and the run continues. A non-zero exit, a timeout, a signal, or a
shell that could not be started is recorded in `env-prep.json` and printed once per failing
`(eval, condition)`:

```
⚠ baseline_check `npm run lint && npm run typecheck` failed in eval 'fix-lint', with_skill: exit code 1. The environment does not pass the project's own check before the agent starts. Output: /…/iteration-3/env-prep/fix-lint-with_skill-baseline-check.log
```

When a cell has several runs, the warning says how many failed: `with_skill (2 of 3 runs)`.

When the check passed in every run of one condition and failed in every run of the other, a second
warning follows:

```
⚠ baseline_check `npm run lint && npm run typecheck` passes in eval 'fix-lint', without_skill but fails in with_skill: something that exists in only one arm (for example the staged skill) is visible to the project's own tooling, so only the with_skill arm starts red and the comparison is biased. See `eval-magic docs codebase`.
```

That one means the staged skill reached a tool that was not told to ignore it; see "Framework files
stay out of the project's own tooling" above. A mix of passing and failing runs inside one condition
is flakiness, so it earns only the failure warning. Declare a check that should pass. The warning
means the agent starts on a red project, so a check that is red on purpose only adds noise; leave it
undeclared.

**What a command leaves behind is the start state.** Files a command writes, such as a
`node_modules/` directory or generated code, are part of what the agent finds, and so are the files
a `starting_state` leaves uncommitted, so none of them may count as the agent's change. After the
last step of an environment, `run` points `refs/eval-magic/baseline` at the working tree as the
agent will find it:

- The steps left the tree as `HEAD` has it: nothing moves, and the ref names `HEAD`, as it does
  for an eval that declares no command. A `starting_state` that declares only a `branch` is this
  case.
- A command created or changed files, or a `starting_state` left uncommitted files: the ref moves to
  a snapshot commit, `eval-magic start state`, whose only parent is `HEAD`. It carries the runner's
  identity and `HEAD`'s date. `HEAD`, the branch, and the index do not move, so `git log` shows no
  extra commit and `git status` lists the files as untracked or modified. `git log --all` lists the
  snapshot.
- A command committed its changes: the ref moves to `HEAD`, and no snapshot is made.

Files the codebase's `.gitignore` or `.git/info/exclude` ignore are in neither the snapshot nor the
measurement, as build output never counts toward a run's touched files. The exception is a path an
eval names in `uncommitted_files`: it is in the snapshot even when the codebase ignores it.

The runner restores the committer identity, signing settings, automatic maintenance settings
and empty hooks directory after the last step. A project's `prepare` script can point
`core.hooksPath` at the project's own hooks. The reflog is removed afterwards, because a command
such as `git checkout -b`, or a `starting_state` branch, writes to it.

**The record.** `env-prep.json` in the iteration directory has one entry per environment that ran a
command or applied a `starting_state`, and each command's full output is kept under `env-prep/`:

```json
{
  "generated": "2026-12-08T10:15:00.000Z",
  "iteration": 3,
  "envs": [
    {
      "eval_id": "fix-lint",
      "condition": "with_skill",
      "run_index": 2,
      "baseline_check": {
        "command": "npm run lint",
        "timeout_seconds": 600,
        "exit_code": 1,
        "timed_out": false,
        "passed": false,
        "duration_ms": 9120,
        "log": "env-prep/fix-lint-with_skill-run-2-baseline-check.log"
      }
    }
  ]
}
```

An entry holds a `setup` object and a `baseline_check` object of this shape, for whichever the eval
declares; the log of a `setup` is `env-prep/fix-lint-with_skill-run-2-setup.log`. An eval that
declares a `starting_state` adds a `starting_state` object between them, holding the `branch` and
`uncommitted_files` as declared, each present only when declared. A failed `setup` ends the record:
its entry has no `baseline_check`, and no later environment appears.

`run_index` is present only for a cell with several runs. `exit_code` is `null` for a timeout, a
signal, or a command that could not be started; the last also carries an `error` string. `passed`
means exit code 0 without a timeout. The log holds `--- stdout ---` and `--- stderr ---` sections,
each cut to its last 262144 bytes under a notice when the output was longer. The record exists only
when an eval declared a command or a `starting_state`, and a rebuild with `--iteration` deletes a
stale one.

## What the environment contains

Each dispatch gets its own private environment holding:

- the codebase, checked out at the resolved commit, with its history intact
- no remotes — nothing in the environment can reach or push to the source it came from
- hooks disabled, and a fixed committer identity for the runner's own commits, except an overlay
  commit the suite names with `files_commit`
- the branch the codebase itself was on: the branch a `ref` names, or the repository's default
  branch when the ref is a tag or a SHA; or the branch `starting_state` names, created at the same
  commit
- `refs/eval-magic/baseline`, marking the state the agent started from, which is `HEAD`, the overlay
  commit when the eval declares `files_commit`, unless a declared preparation command or
  `starting_state` changed the tree; then it is a snapshot commit of the tree as the agent finds it
- an empty reflog: `git reflog` shows only what the agent does, and nothing about where the
  checkout came from

Every selected eval must resolve an effective codebase, either from the top-level default or an
eval-level override. Validation rejects a configuration that supplies neither.

## The baseline ref is what the run is measured against

Nothing writes into an environment after that ref is last moved, which happens at most once per
environment, at the end of preparation. So it names exactly what the agent started from — and
everything the agent did is the difference from it.

During `ingest`, Git measures that difference. Each run gets:

- `diff-scope.json` — the four counters `files_touched`, `lines_added`, `lines_removed`, and
  `hunks`, and `diffs`, with one entry per diff. Each entry has a `kind`, a `name`, the `base`,
  `head`, and `tree` it was measured between, its own counters, its changed `files` with a status of
  `added`, `modified`, or `deleted` (a modified file also carries its `final_content`, below), and
  its `patch`. The top-level counters are the sums over `diffs`. The environment's entry is always
  first.
- `diff.patch` — the environment's diff, which is the evidence a judge reads to answer whether the
  work was any good. It always exists; for a run that changed nothing it is empty. A diff past the
  capture cap is cut at a line boundary and carries a marker saying so, and `patch.truncated` on
  the entry in `diff-scope.json` records it.
- `diff.<kind>-<slug>.patch` — one more patch for each worktree or branch the agent moved, with
  `<kind>` `worktree` or `ref` and `<slug>` taken from the worktree's directory name or the
  branch's short name (`-2`, `-3` on a clash). Each is a standalone patch that `git apply` accepts;
  `diff.patch` stays the environment's.
- `judge-evidence.md` — the bounded grading input that combines this diff with the task, completion
  state, conversation, and tool summary. See `eval-magic docs judging` for its limits, trust
  boundary, and retained-baseline behavior.

What counts is what Git counts, under the same rules the baseline commit was built under:

- The codebase's own `.gitignore` holds, so a run that compiles does not report its build output as
  thousands of touched files.
- Overlay files and staged skills count even when the codebase ignores their paths — they are
  committed into the baseline regardless, so a change to one is always visible.
- Files a `starting_state` leaves uncommitted are part of the start state, so only the agent's own
  edits to them count.
- Framework artifacts under `.eval-magic-outputs/` never count.
- The task-local scratch directory never counts. Dispatch prompts designate `<eval-root>/tmp/` for
  temporary work and tell the agent to use it, so what lands there is the framework's instruction
  being followed, not the change under measurement. It is excluded from the project's own ignore
  files for the same reason, and it never reaches `diff.patch`, so a judge never reads scratch notes
  as the deliverable.
- A nested repository's internals never count: Git tracks no path with a `.git` component.
- A linked worktree inside the environment is not one touched file. It is left out of the
  environment's diff, and its changes are measured as a diff of their own; so are the changes of a
  worktree elsewhere on disk.
- A rename counts as two touched files, one created and one deleted.
- A binary file counts as one touched file, contributing no lines.

A `diff_scope` assertion gates `max_files_touched` and `max_lines_changed` (added plus removed)
against exactly these numbers, summed over every diff. It can also bound where the changes land with
`allowed_paths` and `forbidden_paths`, glob lists matched against the changed-file list of every
diff. The field reference is `eval-magic docs assertions`.

### The final text of modified files

A patch shows a modified file in hunks. So that a judge can read the file whole, each modified file
also carries `final_content`: the text it ended with, taken when the diff is measured. Only a
modified regular file has one. An added file is whole in its patch, and a deleted file, a symlink,
a submodule, and a file whose type changed have no text to keep. `final_content` has one of two
shapes:

```json
{ "bytes": 412, "text": "..." }
{ "bytes": 40960, "omitted": "too_large" }
```

`bytes` is the file's size. `omitted` says why the text was not kept:

- `too_large` — the file is over 16 KiB.
- `not_text` — the file is not valid UTF-8, or holds a NUL byte.
- `run_cap` — the run had already kept 64 files, or the file is larger than what is left of the
  run's 96 KiB.

The 64-file and 96 KiB limits cover the whole run, every diff in `diff-scope.json` together. Diffs
are read in the order of `diffs`, and a diff that is dropped (see below) spends none of it. What
reaches the judge is described in `eval-magic docs judging`: a file whose text was not kept appears
in the bundle's changed-file list only.

### Work outside the environment's working tree

An agent can make a linked worktree or a branch and commit there. That work is not in the
environment's working tree, so `ingest` measures it as diffs of its own:

- Every linked worktree other than the environment root whose directory still exists, wherever it
  lives. Git runs inside the worktree, so its uncommitted changes count.
- Every local branch, and `refs/stash`, whose tip is not reachable from the baseline commit and
  that no live worktree has checked out. Only the latest stash is looked at.

Each is measured from where it left the environment's own history, `git merge-base <tip> HEAD` run
in the environment, or the baseline commit when there is none. Work already in that history is not
counted again: a branch merged into the environment by fast-forward has nothing left to show, a
branch merged by squash ends in the same tree as the environment, and a worktree or branch that
changed nothing adds nothing. All of these are dropped, and they leave no patch file.

Diffs are ordered environment first, then worktrees by path, then refs by name. A run keeps at most
16 worktree and ref diffs. The rest are named, unmeasured, under `omitted` in `diff-scope.json`, and
`ingest` prints a warning. A worktree is named by its path relative to the environment root, or by
its absolute path when it lies outside the root. A ref is named by its full ref name. Paths inside
a diff are relative to that worktree's own root.

A `command_check` with `result` uses the recorded Git object IDs. Two checkouts can have the
same files but different commits. To preserve those commits, `diff-scope.json` keeps up to 16
additional worktrees and local branches with empty or duplicate diffs in `extra_results`.
These entries add no patches, file counts, or judge evidence. Capture runs even before a suite
has assertions. Older records can supply only the candidates retained in `diffs`.

If `omitted` is present or `extra_results_truncated` is true, a check with `result` reports
`could_not_run` because the candidate list is incomplete. Keep the task repository until grading
is complete. Removing its Git objects, including pruning unreferenced trees, can prevent a retry.

Tags, notes, remote-tracking refs, and deleted branches are never measured. The baseline keeps no
snapshot of the refs that existed, so upstream tags that point at other branches would show as huge
diffs, and a deleted branch leaves nothing to read. Known limits:

- Work held by two lines of history that share no ancestor, such as a squash or cherry-pick
  followed by more edits on both sides, counts under each.
- Only the latest stash is measured; older entries are not looked at.
- When environments fall back to a plain copy of the cache (see "One checkout per iteration"), the
  cache's other local branch can appear as a `ref` diff when it is not an ancestor of the baseline.

## One checkout per iteration

Every environment a run provisions — each `(eval, condition, run)` cell — is built from one cached
checkout per distinct codebase, materialized once per iteration under `iteration-N/.codebase/`
when the run prepares.
The environments themselves live under `<workspace>/.envs/`, beside the iteration directory
rather than inside it, so an environment's path names neither the skill nor the iteration; see
`eval-magic docs isolation`.
Environments are provisioned from that cache with `git clone --local`: Git hard-links the object
store instead of copying it and checks out a fresh working tree, so `--runs 10` against a large
repository costs one clone plus a working tree per environment, not a full copy of the tree and
its history per environment.

With `run --codex-git-writes`, preparation replaces hard-linked Git objects with private
files before setup. On filesystems that support copy-on-write these may share storage
initially. Otherwise each environment can cost a full copy of the history. Setup must
preserve the private `.git` directory and its `commondir` file. Preparation records
the baseline commit after applying the suite's setup and starting state.
See `eval-magic docs isolation` for the storage estimate and capacity checks.

Before the baseline commit, the runner sets `maintenance.auto=false` and `gc.auto=0`
in every task repository. This keeps background Git repacking from racing preparation
or teardown on repositories with many loose objects. Loose objects can occupy more
space until teardown. The source and the operator's Git configuration stay unchanged.

Shared objects are content-addressed and immutable — Git never rewrites an object once written —
so each environment is still an independent working tree with an independent history. Commits,
branches, and edits in one environment are invisible to the others and to the cache.

Where hard-linking is unavailable (the cache and the environments on different filesystems) or the
source carries no Git history to clone, environments fall back to a plain copy of the cache. The
result is the same tree, provisioned more slowly.

## `files` is an overlay

`files` and `files_root` still work, and are applied *on top* of the codebase at their declared
paths. Seeding a task-specific file into a real project is the common case:

```json
{
  "id": "add-a-feature",
  "prompt": "Implement what docs/TASK.md describes.",
  "expected_output": "the feature, with tests",
  "files": ["docs/TASK.md"]
}
```

An overlay file replaces a codebase file at the same path. By default the dispatch prompt lists the
overlay paths under "Codebase overlay files:"; with `run --neutral-prompt` it does not, so name any
file the agent needs in the eval's `prompt`.

The baseline the runner commits respects the codebase's `.gitignore`, so ignored build output stays
out of it. Overlay files and staged skills are committed regardless of what the codebase ignores —
which is also what keeps them inside every later measurement.

### Record the overlay as its own commit

By default the runner commits the overlay together with everything else it places — staged skills,
guard files, ignore-file patches — as one `eval-magic task baseline` commit. Inside the
environment, `git show HEAD` then names eval-magic and lists the overlay next to those framework
files.

`files_commit` records the overlay as a commit of its own, under a message, author, and date the
suite supplies:

```json
{
  "id": "find-the-regression",
  "prompt": "Totals are wrong since this week. Find out why.",
  "expected_output": "the real cause, not a guess",
  "files": ["src/cart/total.ts", "src/cart/discount.ts"],
  "files_commit": {
    "message": "refactor(cart): extract discount calculation",
    "author": "Priya Raman <priya@example.com>",
    "date": "2026-03-02T16:40:00Z"
  }
}
```

| Key | Meaning |
| --- | --- |
| `message` | The whole commit message. The first line is the subject; a body may follow. |
| `author` | `Name <email>`. Both the author and the committer of the overlay commit. |
| `date` | RFC 3339 with whole seconds and a `Z` or `+hh:mm` / `-hh:mm` offset, such as `2026-03-02T16:40:00Z`. Both the author date and the committer date of the overlay commit, and the date of the framework commit beneath it. |

All three keys are required. The eval needs a non-empty `files`, and the setting belongs to one
eval: there is no config-level default.

The environment's history then ends with two commits on top of the codebase's own:

```
4d5e6f7 refactor(cart): extract discount calculation
8a9b0c1 eval-magic task baseline
a1b2c3d fix(cart): round to cents
```

The overlay commit is `HEAD`, and `git show HEAD` lists only the overlay files. The
`eval-magic task baseline` commit beneath it holds everything else the runner placed, with each
overlaid path at the codebase's original content; an overlay file the codebase lacks is absent
there. Both arms get the same two commits, so the history has the same shape in each. The framework
commit is empty where an arm has nothing to place, for example the control arm of a `--no-guard`
run. A codebase with no history gets the framework commit as its root commit.

Measurement is unchanged: `refs/eval-magic/baseline` names `HEAD`, which is the overlay commit,
unless a preparation command or a `starting_state` changed the tree (see "Prepare the environment
before the agent starts"). The snapshot commit is reachable only through that ref, so `git show HEAD` still lists
the overlay alone.

Two limits apply:

- `git show HEAD` still shows the overlay's diff. `files_commit` makes the overlay look like
  ordinary history; it does not hide where the overlay changed. A case whose defect must not be
  findable through history needs the overlay to ride inside a larger believable change.
- The `eval-magic task baseline` commit stays in `git log`, at `HEAD~1`, under the runner's
  identity. The agent's own commits are authored by the runner's identity as well.

## Start from someone else's uncommitted work

A task that continues unfinished work, or that must start on a feature branch, needs an environment
that looks like a colleague's working copy: a branch that is not the codebase's own, and files that
are modified or new but not committed. `files` cannot produce that, because it commits what it
places, and spending the agent's own turns on it would make the work the agent's. An eval's
`starting_state` declares it:

```json
{
  "id": "finish-someone-elses-work",
  "prompt": "Pick up where the previous developer stopped and make the tests pass.",
  "expected_output": "the shopping-list aggregation, with passing tests",
  "starting_state": {
    "branch": "feature/shopping-list",
    "uncommitted_files": ["src/shopping/aggregate.ts", "notes/wip.md"]
  }
}
```

In that eval's environments, `git branch --show-current` is `feature/shopping-list`, and `git status
--porcelain --untracked-files=all` shows ` M src/shopping/aggregate.ts` and `?? notes/wip.md`.

`starting_state` takes at least one of two keys and no others. It belongs to one eval: there is no
config-level default, because a branch or a set of unfinished files is specific to a task.

| Key | Meaning |
| --- | --- |
| `branch` | A new branch, created at the environment's `HEAD` with `git checkout -b`, that the agent starts on. The codebase's own branch stays where it was, at the same commit. |
| `uncommitted_files` | Destination paths relative to the environment root, copied into the working tree after the branch switch and left unstaged. A path the codebase has shows as modified, a new path as untracked. An entry may be a directory; it is copied whole. |

**The branch.** The name must not already exist in the environment. The codebase's own branch names
are taken, and a source with no history starts on `work`. Validation rejects a blank name and one
that starts with `-`. `run` also asks git whether the name is a valid branch name, before it builds
anything, and stops on a rejection:

```
error: eval 'finish-someone-elses-work': starting_state.branch "a..b" is rejected by git: fatal: 'a..b' is not a valid branch name
```

A name the environment already has is known only once the environment exists, so that failure comes
during preparation.

**The files.** Sources resolve as `files` do: at the same relative path beneath the suite
directory, or beneath `files_root` when the eval sets it. A missing source stops `run`
before anything is built:

```
error: starting_state file not found: /…/evals/src/shopping/aggregate.ts
```

A destination may not be absolute, contain `..`, or have `.git` as its first component. It may not
overlap a path in
the same eval's `files` or in a `command_check`'s `setup_files`, meaning equal to it, inside it, or
containing it: a file is either committed in the overlay or left uncommitted, and a held-out setup
file must stay out of the agent's reach. `eval-magic validate` reports each of these.

**What the agent is told.** `files` are committed, with `files_commit` under an identity you supply,
and the dispatch prompt lists them by default. `uncommitted_files` are not committed and not listed:
the agent finds them through `git status`, so the prompt has to say to continue the work in
progress, as the example does. To start with staged changes instead, have `setup` run `git add`;
they stay staged.

**When it is applied.** In each environment of the eval, `setup` runs first, then `run` creates the
branch and copies the files, then `baseline_check` runs, then the Git steps that close the phase.
`setup` can install or generate files but cannot overwrite the declared ones, and the check sees the
environment as the agent finds it. No progress line is printed for it. An eval that declares only a
`starting_state` is still prepared: its environments are in `env-prep.json`, which records the
`branch` and `uncommitted_files` as declared:

```json
{
  "eval_id": "finish-someone-elses-work",
  "condition": "with_skill",
  "starting_state": {
    "branch": "feature/shopping-list",
    "uncommitted_files": ["src/shopping/aggregate.ts", "notes/wip.md"]
  }
}
```

**How it is measured.** The branch and the files are the start state, not the agent's change. The
baseline ref moves to an `eval-magic start state` snapshot that includes the files, as "What a
command leaves behind is the start state" describes, so `diff_scope` and `diff.patch` count only what
the agent changes afterwards: its edit to a declared file is the one difference. The branch sits at
the snapshot's parent, so it is not measured as work outside the working tree. A destination the
codebase's `.gitignore` covers is still in the snapshot, although `git status` does not list it, and
because the baseline tracks it, a change to it is measured. Nothing is staged and nothing is
committed. The eval can also declare `files` and `files_commit`: the overlay commit is `HEAD`, the
branch starts there, and the uncommitted files sit on top.

**What a failure does.** A branch name git rejects and a source that is missing stop `run` before it
creates the iteration. A branch the environment already has, or a copy that cannot be made, stops
`run` during preparation, as a failing `setup` does, but writes no `env-prep.json`:

```
error: could not apply starting_state in eval 'finish-someone-elses-work', with_skill: git checkout -q -b main failed: exit code 128: fatal: a branch named 'main' already exists
  iteration-3 is incomplete: fix the starting_state, then rerun with --iteration 3
```

## A `path` source is not reproducible elsewhere

Someone reading your published results cannot resolve `../../projects/legacy-service`. Their machine
has that directory somewhere else, or not at all. Nothing can fix that, so the artifacts label it:
the record carries `host_local: true`, the run prints a warning, and the `BASELINE.md` row says so.

Where the directory is itself a Git repository, its `origin` URL and the resolved commit are
recorded too, and *those* resolve anywhere. Prefer a `url` source for anything you intend to
publish.

A `path` source is materialized as a clean checkout of its committed state. Uncommitted work in the
source directory is not carried into the environment; the run warns when the source is dirty.

## Reclaim dependencies in a retained task repo

`setup` can leave a separate dependency tree in every task environment. After the iteration has
stopped, read `tasks[].eval_root` in that iteration's `dispatch.json` to find the private repo
you want to inspect. Set `env` to that repo's path and measure its dependency tree.

```sh
du -sh "$env/node_modules"
```

Before deleting that exact `node_modules` directory, verify it is a real directory inside the
task repo. Check that the first Git command below prints nothing and the second succeeds.

```sh
git -C "$env" ls-files -- node_modules/
git -C "$env" check-ignore -- node_modules/
```

Keep the Git repo, captured outputs, and iteration records. Replay may require running `setup`
again. Limit measurement and removal to that stopped task repo and leave source checkouts and
other runs alone.

## Verify the result

Environments are named by an opaque key, recorded as `blind_key` per condition in
`conditions.json`, so a directory name does not say which condition it holds. `dispatch.json` lists
each task's `eval_root`. From a prepared iteration directory, inspect one environment:

```sh
cd "$(jq -r '.tasks[0].eval_root' dispatch.json)"
git log --oneline | head
git remote -v
git rev-parse refs/eval-magic/baseline HEAD
git status --porcelain
```

`git remote -v` and `git status --porcelain` are both empty, and the two revisions match: the
baseline ref names exactly what the agent started from. That holds for an eval that declares no
`setup`, `baseline_check`, or `starting_state`, or whose commands left the tree as they found it.
When a command left files behind, or the eval declares `uncommitted_files`, `git status --porcelain`
lists them (except a declared file the codebase ignores), and the baseline ref is the
`eval-magic start state` commit on top of `HEAD` rather than `HEAD` itself. An eval that declares a
`starting_state` `branch` is on that branch: `git branch --show-current` names it.

After a dispatch and `ingest`, read what the run produced. Those files sit beside the run's
`run.json`, in a cell directory named by the condition's key (inside `run-<k>/` for a task that
ran more than once). From the iteration directory, `dispatch.json` gives the path:

```sh
cd "$(dirname "$(jq -r '.tasks[0].run_record_path' dispatch.json)")"
jq '{files_touched, lines_added, lines_removed, hunks, diffs}' diff-scope.json
head -50 diff.patch
sed -n '1,240p' judge-evidence.md
```

The same difference, spelled by Git itself, is `git diff refs/eval-magic/baseline` inside the
environment. Each entry of `diffs` records the commits and tree it was measured between, so
`git diff <base> <tree>` inside the environment, with the ids from the entry, reproduces that
entry's patch. Add `--no-renames` when the run renamed files, because the measurement counts a
rename as two touched files. When `patch.truncated` is true, the recorded patch stops at the
capture cap and the command prints the rest.

When the agent made a worktree or a branch, list every diff and its patch from the run directory,
and the worktrees from inside the environment:

```sh
jq '.diffs[] | {kind, name, base, head, patch}' diff-scope.json
ls diff*.patch
git worktree list
```

A `command_check` or `mutation_check` command receives this file's absolute path as
`EVAL_MAGIC_DIFF_SCOPE`. Set `command_check.result` to `working` or `committed` to have the
runner find the work and check it in a temporary repository. See
`eval-magic docs assertions`.

The resolved commit and effective skill-source policy appear in `conditions.json`, each `run.json`,
`benchmark.json`, and the `BASELINE.md` written by `promote-baseline` — alongside the skill the run
measured, which is recorded the same way. Read it from the iteration directory:

```sh
jq '.codebases, .skill_source' conditions.json
```

See `eval-magic docs isolation` for what the skill side of that record means.
