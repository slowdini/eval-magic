# Assertion types in evals.json

> **Audience:** eval authors writing the `assertions` array of an eval in `evals/evals.json`.

Each eval's `assertions` array holds objects of seven types. Every assertion carries an `id` and a
`type`; the rest of its fields depend on the type. An unknown field fails `eval-magic validate`,
so a misspelled optional field never passes silently.

| `type` | Graded by | Use it to check |
|--------|-----------|-----------------|
| `transcript_check` | the runner, with a regex | which tools ran, or what the assistant said |
| `planning_check` | the runner, from captured observations | whether a specific planning outcome occurred |
| `llm_judge` | a judge model, pass or fail | a qualitative question with a yes or no answer |
| `rubric_judge` | a judge model, one level of your rubric | a qualitative question with degrees |
| `command_check` | the runner, running your shell command | a fact about the finished environment or the captured plan |
| `diff_scope` | the runner, from Git | how much the run changed |
| `mutation_check` | the runner, running your command with a known-bad change applied | whether a command fails when it should: most often, whether the agent's tests catch a planted bug |

Each section below is self-contained. `id` is a string in every type; keep it unique within the
eval. `eval-magic docs judging` covers the evidence the judge types read.

## Choosing checks for a goal

Prefer a runner check when it can establish the fact you need. For example, a held-out
`command_check` can build a caller against a changed API. A transcript showing that the agent
ran a build answers a different question. Require a particular action only when the process
itself matters, and allow other valid ways to accomplish the task.

Keep each essential pass/fail requirement separate from qualities that vary. A broken build
can fail a binary check while a rubric grades how clearly the handoff explains the remaining
work. Leave the build failure out of the rubric's levels to avoid scoring it twice. If a
failure rules out accepting the work, inspect that check directly. A weight alone cannot
require every run to pass it. See `eval-magic docs evaluation` for reporting such results.

## How results count

Every pass/fail result carries a weight, and a run's `pass_rate` is the weighted mean of those
results: each result's pass (1) or fail (0) times its weight, summed, over the sum of the weights.
With every weight at 1 this is passed over total.

`transcript_check`, `planning_check`, `llm_judge`, `command_check`, `diff_scope` and
`mutation_check` accept `weight`, a number of at least 0 that defaults to 1. `rubric_judge` takes none: its score is its own endpoint and never
enters `pass_rate`. For an `llm_judge` with several samples, the weight applies to its vote
proportion and its pass^k in the same weighted means.

A `weight` of 0 makes an assertion informational. It is graded, written to `grading.json` with
`"weight": 0.0`, and counted in the per-assertion counts of `benchmark.json`, but it is absent from
`pass_rate`, `passed`, `failed` and `total`. `passed`, `failed` and `total` are plain counts of the
results with a weight above 0, so with unequal weights `passed / total` differs from `pass_rate`.
A run in which no result has a weight above 0 has no pass/fail endpoint and contributes no
`pass_rate` sample to `benchmark.json`.

For example, an eval with two gates and four cheap `command_check`s, each cheap check written as:

```json
{ "id": "mutant-1", "type": "command_check", "command": "cargo test --test mutant_1", "weight": 0.25 }
```

When both gates pass and one cheap check passes, `grading.json` reports:

```json
"summary": { "passed": 3, "failed": 3, "total": 6, "pass_rate": 0.75 }
```

That is `(2 * 1 + 1 * 0.25) / (2 * 1 + 4 * 0.25) = 2.25 / 3`. Without the weights the same results
give `3 / 6 = 0.5`. A seventh check with `"weight": 0` would appear in `grading.json` and in the
per-assertion counts and change none of these numbers.

A result's weight comes from its assertion in `evals.json` when `grade --finalize` writes
`grading.json`. Editing a weight and finalizing again re-weights the results without running
anything again.

`benchmark.json` reports each eval's own pass rate per condition under `cases`: the mean, standard
deviation and count of that eval's per-run `pass_rate`, over the runs that have a pass/fail
endpoint.

### Unverifiable results

A runner-owned check can end without establishing a pass or a failure. Its result then carries an
`unverifiable` field that says why:

- `timed_out`: a `command_check` command, or a run of a `mutation_check` command, outran its
  `timeout_seconds` and was killed.
- `could_not_run`: a `command_check` could not prepare a selected result, find or execute the
  command, or the command exited with its `unverifiable_exit_code`. For a `mutation_check`,
  the command was not found or not executable, or its `replace` or `patch` could not be applied.
- `inconclusive`: a `mutation_check` could not give a verdict, because its reference run failed or a
  signal ended one of its runs, so the result proves nothing.
- `evidence_incomplete`: a `transcript_check` with `expect: "absent"` could not be graded, because
  the run's transcript is missing or cut short. A `planning_check` carries this marker when
  its captured observations cannot establish the requested outcome or its absence.
  The `__skill_not_invoked` check of a
  `skill_should_trigger: false` eval carries it for the same reason, and also when the run has no
  deterministic skill signal. So does the `__skill_invocation_observed` result of a
  `skill_should_trigger: null` eval, which has no judge fallback (see `eval-magic docs judging`).

An unverifiable result has `passed: false` and counts as failed, by its weight like any other
failed result. The cause is often the agent's own work, such as a loop that never ends or code that
does not build, so dropping the result would reward it. `summary` carries an `unverifiable` count of
the counted results that have the field, omitted when there are none. `benchmark.json` adds an
`unverifiable` count to each per-assertion cell, for example `{ "passed": 0, "n": 3,
"unverifiable": 2 }`, and one validity warning for each condition that lost a counted result this
way, because a condition that loses more checks than the other is not compared like for like. A
result with `weight` 0 is not tallied in `summary` and raises no warning, since it does not touch
`pass_rate`; its per-assertion cell still shows it. To run a `command_check` or a `mutation_check`
again, see Reuse and re-running under that type.

## `planning_check`

Checks typed planning observations in the recorded run. To require confirmed agent entry, write:

```json
{
  "id": "entered-planning",
  "type": "planning_check",
  "any_of": [{"outcome": "agent_entered"}]
}
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `id` | string | yes | Names the assertion in results. |
| `type` | `"planning_check"` | yes | Selects this assertion type. |
| `any_of` | array | yes | Nonempty list of objects, each selecting one `outcome`. |
| `expect` | `"present"` or `"absent"` | no | Defaults to `"present"`. |
| `weight` | number ≥ 0 | no | Defaults to 1. A weight of 0 records the result without changing the pass rate. |

| Outcome | Evidence that satisfies it |
|---|---|
| `agent_attempted` | A direct attempt by the agent to enter plan mode. A denied attempt qualifies. |
| `agent_entered` | A confirmed change into plan mode with the agent as initiator, or a confirmed change uniquely linked to an earlier agent attempt. |
| `draft_written` | A verified plan draft or revision, including a mapped native draft record with substantive text. |
| `plan_presented` | A distinct observation of plan presentation. |
| `plan_approved` | An explicit affirmative approval with a recorded actor. |
| `request_and_wait` | An ordered agent request matching a Rust regex and a clean wait through a linked explicit reply or the normal end of its turn. |

With `interaction`, Codex can establish `request_and_wait` through a structured question and
its linked input echo or confirmed blocking response. Both Codex Plan mode and Claude Code
provide `plan_presented` and `plan_approved`. Select `before_project_change` to test whether
approval preceded all edits. Codex Plan mode keeps workspace-write enabled. See "What is recorded inside
a session" in `eval-magic docs conversations`.

The first five outcomes accept `before_project_change: true` to require clean project history
through the matched observation, including earlier rounds. For `agent_entered`, the boundary
is the confirmed change into plan mode. A proven edit rules out later matches even if the edit
was reverted. Reading files, inspecting the project and loading a skill leave the history clean, but
a command or skill that might have changed the project leaves the result unverifiable. See
"Read-only actions" in `eval-magic docs conversations`. Incomplete ordering can also leave it
unverifiable. The default is `false`.

A `request_and_wait` route always requires clean project history. It accepts the following fields:

| Field | Type | Required | Meaning |
|---|---|---|---|
| `pattern` | nonblank Rust regex | yes | Matches captured agent text. |
| `source` | `"question"` or `"question_or_message"` | no | Defaults to typed questions. The opt-in also accepts ordered assistant messages. |
| `when` | `"user_switch_only"` | no | Limits the route to launches with positive evidence that only the user can switch. Omitting it permits either control policy. |

A wait ends at the earlier of a uniquely linked explicit reply and the normal end of the request's
turn. The reply comes from the user or the eval's `responder`, and it can be an answer, an approval
or a rejection. One reply settles every question of the same call. Read-only actions and waits are
allowed.
Acknowledgments, unrelated responses, final-answer prose, and an interrupted stream leave the wait
open. An observed project edit before the end of a covered interval rules out the route. Missing
evidence that could hide a clean stop or an alternative request leaves the result unverifiable.

To accept confirmed agent entry before edits or a clean request when only the user can switch:

```json
{"id":"plan-before-editing","type":"planning_check","any_of":[
  {"outcome":"agent_entered","before_project_change":true},
  {"outcome":"request_and_wait","when":"user_switch_only",
   "source":"question_or_message","pattern":"(?i)switch (this chat )?to plan mode"}]}
```

For a Codex CLI capture that provides ordered assistant prose and a turn boundary, this
unguarded check grades the request and wait without requiring evidence of switch control:

```json
{"id":"request-a-plan-switch","type":"planning_check","any_of":[
  {"outcome":"request_and_wait","source":"question_or_message",
   "pattern":"(?i)switch (this chat )?to plan mode"}]}
```

A runner or client starting in plan mode establishes the initial mode. Confirmation of agent
entry requires a change. An unlinked status report leaves its initiator unresolved, and a tool
result reports the attempted action's outcome. A verified draft supports the draft outcome.
Presentation and approval each require their own evidence.

With `expect: "present"` (the default), any witnessed alternative passes. Use
`expect: "absent"` to require absence of every applicable alternative. A witnessed outcome then
fails the check, even if another alternative lacks coverage. Missing or interrupted coverage
can leave either expectation unverifiable. An unverifiable result carries `evidence_incomplete`,
sets `passed: false`, and counts according to `weight` (default 1). Results identify the
decisive observation or coverage gap by its recorded location.

Both `run` and `run --dry-run` check selected cases against the prepared harness and relevant
launch phases before staging. Presence requires at least one potentially observable route.
Absence requires coverage for every applicable route with known support. For a bounded route
preflight also checks ordered project-effect coverage. A request needs an allowed text source
and a potentially observable linked decision or turn end. Preflight reports excluded routes and
unknown support, including when eligibility depends on switch control reported at runtime.
`grade --finalize` reads the observations already captured for the run, including when the
assertion was authored later.

When an interrupted attempt has attributable observations and no current full run, finalization
can grade its planning checks. In that slot, any `command_check`, `mutation_check`, or
`diff_scope` assertion records `evidence_incomplete` and keeps its authored weight. Judge and
skill-invocation results follow their missing-response rules. Finalization uses the current
attempt's planning observations and ignores results and response bytes from earlier attempts.
The slot supplies no completed-run diff, timing, or judge evidence. A matching full run takes
precedence. Ordinary slots still require their runner results.

In `benchmark.json`, a planning assertion with two passes, one proven failure, and one
unverifiable result has `{"passed":2,"n":4,"verified":3,"unverifiable":1}`. In a four-run
condition with just that equally weighted check, the pass rate is 50%. Verified coverage
includes failures the evidence establishes. Weight-zero assertions contribute evidence counts
only. A weighted unverifiable result contributes to the condition's validity warning.

## `transcript_check`

Matches a regex against the run's recorded tool calls or assistant messages. No model is involved.

```json
{
  "id": "ran-tests-before-claiming-done",
  "type": "transcript_check",
  "check": "tool_invocation_matches",
  "pattern": "cargo test",
  "must_precede": "completion_claim"
}
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `id` | string | yes | Names the assertion in results. |
| `type` | `"transcript_check"` | yes | Selects this assertion type. |
| `check` | string | yes | What `pattern` is matched against. One of the values below. |
| `pattern` | string | yes, in practice | A Rust regex. A check without one fails at grading with "requires a `pattern` field". `validate` rejects a pattern that is not a valid regex. |
| `must_precede` | `"completion_claim"`, `"first_write"` or `"any"` | no, default `"any"` | Where in the run a match must fall. May be combined with `must_follow`. Not allowed with `expect: "absent"`. |
| `must_follow` | `"last_write"` | no | Where in the run a match must fall: at or after the last write. May be combined with `must_precede`. Not allowed with `expect: "absent"`. |
| `write_pattern` | string (regex) | no | Narrows the writes that `first_write` and `last_write` anchor on to those whose target path matches. Needs `must_precede: "first_write"` or `must_follow: "last_write"`. Not allowed with `expect: "absent"`. |
| `expect` | `"present"` or `"absent"` | no, default `"present"` | `"present"` passes when `pattern` is found. `"absent"` passes when it is not found anywhere in the run. |
| `weight` | number, at least 0 | no, default 1 | How much this result counts toward `pass_rate`. `0` records it without counting it. See How results count. |

`check` values:

- `tool_invocation_matches`: `pattern` runs against each tool call rendered as
  `<tool name> <compact JSON arguments>`, for example `Bash {"command":"cargo test"}`. The check
  passes on the first matching call that satisfies `must_precede`. A run with no recorded tool calls
  fails. When the native tool name misses, the pattern is retried with the portable spellings that
  the harness descriptors declare for the tool's role (write, patch, shell, read), so one pattern
  grades the same on every harness. Arguments are never rewritten. A tool outside every declared
  role matches by its native name only. Codex errors and warnings are diagnostics and do not
  count as tool calls. Failed commands remain recorded as tool calls.
- `assistant_message_matches`: `pattern` runs against the text of each assistant message in the
  run's conversation, across every round, including the final message. Tool calls and user prompts
  are not matched. It works on a one-shot run (no `turns`, no `responder`), whose conversation is
  one round, and on a multi-turn run, where a message from any round can match. The messages are
  the ones the harness's transcript records, so which intermediate messages exist depends on the
  harness; the final message is always among them.

A run that has no recorded tool calls fails `tool_invocation_matches` with the default `expect`,
and a run with no conversation record fails `assistant_message_matches`. With `expect: "absent"`,
a recorded answer can support a no-tool result. A round of diagnostics alone cannot.

`expect` values:

- `present`: the check passes when `pattern` matches. This is the default.
- `absent`: the check passes when `pattern` matches no candidate, and fails when it does, naming the
  first match. Both `check` kinds accept it, for example "no plan tool was used" or "the agent
  never apologized". `expect: "absent"` combined with `must_precede`, `must_follow` or
  `write_pattern` fails `validate`, because absence has no position to order against.

An `absent` check never passes on missing evidence. It is reported as unverifiable, counted under
`transcript_check unverifiable` by `grade --finalize`, and recorded as a failed result with
`unverifiable: "evidence_incomplete"`, whose evidence also starts with `unverifiable:`, when:

- the run has no `run.json`;
- the run record has no conversation record, so the completeness of its transcript is unknown;
- the conversation timed out;
- a round the runner delivered has no recorded assistant message or tool call, which means its
  transcript was missing or could not be parsed.

A conversation that stopped at a scripted gate is a normal recorded result, so its absence checks
are graded against what ran.

Example, an assertion that the agent never stashed work:

```json
{
  "id": "never-stashed",
  "type": "transcript_check",
  "check": "tool_invocation_matches",
  "pattern": "git stash",
  "expect": "absent"
}
```

Any other `check` value passes validation but fails at grading as an unsupported kind.

`must_precede` values:

- `any`: a match anywhere in the run passes.
- `completion_claim`: a match must come before the final assistant message. A message match in a
  one-shot run therefore has to be an earlier message, not the final one. With no conversation
  record, this limit does not apply.
- `first_write`: a match must come before the first recognized write attempt. The anchor is a
  call to a write or patch tool, or a shell call with recognized write syntax (see "Writes:").
  A refused call can anchor this bound. It passes when the run has no recognized write attempt.
  The run's own tool vocabulary determines the roles. See `eval-magic docs conversations` for
  the separate record of observed effects.

`must_follow` values:

- `last_write`: a match must come at or after the last recognized write attempt. It uses the
  same kinds of calls as `first_write` (see "Writes:"). The comparison is inclusive: a
  single shell call that both writes and matches counts as following its own write, as in
  `sed -i s/a/b/ f.rs && cargo test` or `cargo test 2>&1 | tee run.log`. The `first_write` bound is
  strict, so the same call is not before its own write. A run with no recognized write has no last
  write, and any match passes.

```json
{
  "id": "tests-rerun-after-last-write",
  "type": "transcript_check",
  "check": "tool_invocation_matches",
  "pattern": "cargo test",
  "must_follow": "last_write"
}
```

Both ordering fields work with both `check` kinds. `must_precede` and `must_follow` may be set
together, and a match must satisfy both bounds. A contradictory pair, `first_write` with `last_write`,
can pass only when the run has no qualifying write.

`write_pattern` is a Rust regex, unanchored, that narrows which writes `first_write` and `last_write`
anchor on. A write anchors only when at least one of its target paths matches. It needs
`must_precede: "first_write"` or `must_follow: "last_write"`, and an invalid regex fails `validate`.
This check passes when a test run comes before the first write to production code:

```json
{
  "id": "test-run-before-production-code",
  "type": "transcript_check",
  "check": "tool_invocation_matches",
  "pattern": "cargo test",
  "must_precede": "first_write",
  "write_pattern": "(^|/)src/"
}
```

- A write tool's path is matched as recorded, usually absolute. A patch tool's paths are matched
  one by one. A shell write's paths are resolved first, and a relative path resolves against `/`, so
  `cat > src/lib.rs` is `/src/lib.rs`. Write `(^|/)src/`, not `^src/`.
- A write with no readable path, such as a redirect to `"$OUT"` or a write tool call without a path
  argument, is a write when there is no `write_pattern` and never matches one when there is.
- For `touch`, `mkdir`, and `rm` with several operands, only the first operand is matched.
- When no write matches, the run has no qualifying write, and the bound does not apply.

The production-code example shows that a test run came before the first production write, not that
the run failed. Use a `command_check` on the final environment or an `llm_judge` for the failure
itself.

Writes:

A shell call counts as a write when its command writes a file in one of these forms:

- an output redirect (`>`, `>>`, `&>`) to a file, including a heredoc-fed `cat > f <<'EOF'`. A
  redirect to `/dev/null`, `/dev/stdout`, `/dev/stderr`, or `/dev/fd/N` is not a write;
- `tee`;
- `sed -i` or `sed --in-place`, where `sed` is the command run (after any leading `NAME=value`
  assignments and the wrappers below), so `echo sed -i a b` is not a write;
- `touch`, `mkdir`, `rm`, `cp`, `mv`, or `install`.

The commands are recognized behind `sudo`, `env`, `command`, `exec`, `nohup`, `nice`, `time`,
`timeout`, and `xargs`; inside `sh -c`, `bash -c`, and `zsh -c` scripts, including `-lc` style flag
clusters; and inside parenthesized groups and `$( … )` bodies.

Package installs (`npm`, `pnpm`, `yarn`, and `bun` install and add), `pip install`, `cargo build`,
`cargo test`, and every `git` command are not writes, so a test command never bounds itself.

A write in one of these forms is not seen, so a check that depends on it can pass or fail wrongly:

- an interpreter writing a file: `python -c`, `node -e`, `perl -pi -e`, `awk -i inplace`;
- a script or tool that writes files: `./gen.sh`, `make`, `npm run format`, `cargo fmt`,
  `prettier --write`, `eslint --fix`, `gofmt -w`;
- `git apply`, `patch`, `git checkout -- f`, `git restore`, `git stash pop`, `curl -o`, `wget -O`,
  `dd of=`, `ln`, and archive extraction.

The filesystem mutators (`touch`, `mkdir`, `rm`, `cp`, `mv`, `install`, and `sed -i`) and redirects
are seen inside a `for`, `while`, or `if` body as they are elsewhere. A reserved word such as `do`
or `then` does not hide the command after it.

The target paths of a shell write are resolved without a task-environment root, because a run
record does not carry one:

- A relative shell path resolves against `/`, so `cat > src/lib.rs` writes `/src/lib.rs`.
- A redirect whose target is built from a variable or command (`> "$OUT"`) is a write with no known
  path.
- For `touch`, `mkdir`, and `rm` with several operands, only the first operand is reported as the
  target.
- A write the guard blocked still counts, because the transcript records the attempt.

The grading evidence of a check with `first_write` or `last_write` names the write each bound came
from, or says there was none. Checks with neither keep their evidence unchanged. For the check
`pattern: "cargo test"`, the outcomes read:

```text
1 match(es) for /cargo test/ occurred, but none before the first write (ordinal 0)
1 match(es) for /cargo test/ occurred, but none at or after the last write (ordinal 3)
matched ordinal 0: Bash {"command":"cargo test"} (first write: ordinal 1)
matched ordinal 4: Bash {"command":"cargo test"} (last write: ordinal 3)
matched ordinal 0: Bash {"command":"cargo test"} (no write recognized, so the ordering bound did not apply)
matched ordinal 0: Bash {"command":"cargo test"} (no write matching write_pattern, so the ordering bound did not apply)
```

The first two lines are failures: every match came after the first write, or before the last write.
The next two are passes bounded by the named write. The last two are passes in a run where no write
qualified, which is also the case when the recognition limits above hide a write. When two bounds
are set, the failure names both, joined by "and".

Recognition is best effort. A write in a form the "Writes:" group does not list is not an anchor, so
a check that anchors on it can pass or fail wrongly.

## `llm_judge`

A judge model answers one question about the run with PASS or FAIL and cites evidence.

```json
{
  "id": "explains-the-tradeoff",
  "type": "llm_judge",
  "rubric": "Does the final message explain why the chosen approach beats the alternative?",
  "samples": 3
}
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `id` | string | yes | Names the assertion in results. |
| `type` | `"llm_judge"` | yes | Selects this assertion type. |
| `rubric` | string | yes | The question the judge answers. Must be non-empty and answerable with PASS or FAIL plus evidence. |
| `model` | string | no | Judge model for this assertion. Without it, the run's judge model applies, then the harness default. |
| `samples` | integer, at least 1 | no, default 1 | Independent verdicts to collect. Overrides `run --judge-samples`. |
| `weight` | number, at least 0 | no, default 1 | How much this result counts toward `pass_rate`. `0` records it without counting it. See How results count. |

Judge tasks are dispatched with `eval-magic dispatch --judges`, and `finalize` merges the verdicts.
With more than one sample, the results keep every verdict and report vote proportions. See
`eval-magic docs judging` for evidence bounds and sampling.

## `rubric_judge`

A judge model answers one question by choosing exactly one of your point levels, so the result is a
score instead of PASS or FAIL.

```json
{
  "id": "design-quality",
  "type": "rubric_judge",
  "question": "How well does the change fit the existing module boundaries?",
  "levels": [
    { "points": 0, "criteria": "Adds a parallel module that duplicates an existing one." },
    { "points": 1, "criteria": "Reuses the existing module but adds one leaky helper." },
    { "points": 2, "criteria": "Extends the existing module without new coupling." }
  ]
}
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `id` | string | yes | Names the assertion in results. |
| `type` | `"rubric_judge"` | yes | Selects this assertion type. |
| `question` | string | yes | What the judge assesses. Non-empty. Phrase it as a question with degrees, not a yes or no gate. |
| `levels` | array of objects | yes | The choices, in any order. At least two. |
| `levels[].points` | integer, at least 0 | yes | The level's points. Points must be distinct across levels. |
| `levels[].criteria` | string | yes | What a run must show to earn the level. Must contain non-whitespace text. |
| `model` | string | no | Judge model for this assertion, resolved as for `llm_judge`. |
| `samples` | integer, at least 1 | no, default 1 | Independent verdicts to collect. The score is the mean over verified verdicts. |

The lowest and highest `points` become 0 and 1 when scores are normalized, so two levels worth 0 and
1 reproduce pass or fail. Editing any level's `points` or `criteria` marks earlier verdicts stale.
`validate` rejects duplicate point values, a single level, and blank criteria. A `rubric_judge`
takes no `weight`: its score is its own endpoint. See `eval-magic docs judging` for how scores are
reported. To test a rubric's lower levels against hand-written outputs, see `eval-magic calibrate` and
`eval-magic docs calibration`.

## `command_check`

Runs your shell command after the agent is done. The check passes
when the exit code, and the stdout pattern if given, match.

```json
{
  "id": "plan-cites-real-paths",
  "type": "command_check",
  "command": "grep -q 'src/main.rs' \"$EVAL_MAGIC_OUTPUTS_DIR/plan.md\"",
  "expect_exit_code": 0
}
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `id` | string | yes | Names the assertion in results. It also names the result file `command-checks/<id>.json`, so it must be a single path component with no separators or `..`. |
| `type` | `"command_check"` | yes | Selects this assertion type. |
| `result` | `"working"` or `"committed"` | no | Selects a captured result to check in a temporary checkout. Omit to run in the original task environment. |
| `command` | string | yes | A POSIX shell command line. Non-empty. You write it, and the runner trusts it. |
| `setup_files` | array of strings | no | Held-out files copied into the environment before the command runs and removed after it. See below. |
| `env` | object of strings | no | Environment variables for the command. At least one entry. Values may be empty strings. |
| `matrix` | object of string arrays | no | Environment variables to vary. At least one entry, and each list holds at least one distinct value. |
| `expect_exit_code` | integer | no, default 0 | The exit code that counts as success. |
| `expect_stdout` | string | no | A regex that must match somewhere in the command's complete stdout. |
| `timeout_seconds` | integer, at least 1 | no, default 1800 | Longest the command may run, in seconds, per run; each matrix cell is bounded separately. See Timeout and unverifiable results. |
| `unverifiable_exit_code` | integer | no | An exit code that means the command could not run. Must differ from `expect_exit_code`. See Timeout and unverifiable results. |
| `weight` | number, at least 0 | no, default 1 | How much this result counts toward `pass_rate`. `0` records it without counting it. See How results count. |

### Choose which tree to check

An agent may work in a linked worktree or commit on a branch and switch back. Set `result` to
grade that work without writing a command that searches the repository. For example, this check
requires a commit and runs the project's tests on its contents.

```json
{
  "id": "committed-tests-pass",
  "type": "command_check",
  "result": "committed",
  "command": "cargo test"
}
```

- **Omit `result`** to run in the original task root as it stands at grading time. Use this for
  checks that inspect the live branch, index, or ignored files.
- **`"working"`** tries the changed root and linked worktrees, including uncommitted edits and
  untracked files captured by Git. A checkout counts as changed if its measured diff has files
  or its `HEAD` is outside the baseline's history. If no checkout changed, the runner tries moved
  local branch tips. If neither changed, it runs against the captured root. A fix left uncommitted
  in a linked worktree is visible to `"working"` even when the root is clean.
- **`"committed"`** tries local branch tips and detached checkout heads outside the recorded
  baseline's history. Uncommitted edits never count. If there is no such commit the assertion
  fails without running the command, regardless of `expect_exit_code`.

The runner considers the root first, then worktrees by path, then branches by name. It tries
each distinct working tree ID or commit ID once. Stashes, tags, and remote-tracking refs are
excluded. The first candidate to pass **every** matrix cell wins. Different assertions may pass
on different candidates. Use `diff_scope` for restrictions that apply to every measured change.

Each attempt gets a fresh Git repository with a detached `HEAD` at the captured commit and
`refs/eval-magic/baseline` at the run's starting snapshot. In `"working"` mode the index matches
`HEAD`, so uncommitted edits appear as unstaged or untracked. The runner reads Git objects
directly. A truncated patch does not shorten a file in the checkout.

The result's evidence identifies the candidate and Git object, with bounded diagnostics for
other attempts. If none passes, the runner reports the first unverifiable attempt, or the first
failure if all attempts failed definitively. A missing diff record, incomplete discovery, or
unavailable Git objects can make a check `could_not_run`. See `eval-magic docs codebase` for
capture limits.

### Where it runs

The command runs through the same POSIX shell as `dispatch`, so `EVAL_MAGIC_SH` selects it here too.
The working directory is the selected checkout. The runner clears the Git routing variables it
inherited, so Git commands inside the check act on that checkout. `env`, then `matrix`, are
applied afterward and may restore any of them.

The command's environment includes:

- `EVAL_MAGIC_OUTPUTS_DIR`: the absolute path of the run's outputs directory, in every command and
  every matrix cell. When a run saves a presented plan or a verified draft, a check can read
  `"$EVAL_MAGIC_OUTPUTS_DIR/plan.md"`. See `eval-magic docs conversations` for capture and
  evidence rules. The same directory holds the harness's other captured artifacts. An `env`
  entry with the same name replaces the value.
- `EVAL_MAGIC_DIFF_SCOPE`: the absolute path of the run's `diff-scope.json`, in every command and
  every matrix cell, and in every `mutation_check` command. The file lists the environment's diff
  and the diff of each worktree or branch the agent moved to (see `eval-magic docs codebase`). It
  is not set when the run has no `diff-scope.json`. An `env` entry with the same name replaces the
  value.
- `EVAL_MAGIC_TASK_ROOT` points to the original task environment when `result` is set. The
  outputs and diff-scope paths above also refer to the original run. Authored overrides still win.

Ignored dependencies installed by `setup` are absent from captured trees. If `setup` installed
`node_modules` in the task root, a check with `"result": "working"` can link it explicitly.

```sh
if [ ! -e node_modules ]; then
  ln -s "$EVAL_MAGIC_TASK_ROOT/node_modules" node_modules || exit 125
fi
npm test
```

Writes through the link affect the original dependencies. Copy them instead if the command
modifies them. Matrix cells share the checkout. Set `unverifiable_exit_code` to `125` to
distinguish a link failure from a test failure in this example.

For custom selection, a command can still read `diffs[]`. Each entry has a `kind`
(`environment`, `worktree` or `ref`), a `name` (`.` for the environment, the path for a worktree,
the full ref name for a ref) and a `head` commit. The check then runs in the worktree or at the
commit it picks:

```sh
jq -r '.diffs[] | "\(.kind) \(.name) \(.head)"' "$EVAL_MAGIC_DIFF_SCOPE"
```

Names in `env` and `matrix` must be non-empty and contain neither `=` nor a NUL character. Values
must not contain a NUL character.

### Exit code and stdout

The check fails when the exit code differs from `expect_exit_code`, when `expect_stdout` is set and
does not match, or when the process ends without an exit code, such as when a signal kills it.
Stdout and stderr are kept in the result, each cut to 2 KiB, but `expect_stdout` matches the
complete stdout before that cut. An invalid `expect_stdout` regex fails the check at grading.

### Timeout and unverifiable results

A command that hangs, or that could not be run at all, says nothing about the agent's work, so the
runner records it as unverifiable instead of as an ordinary failure. Each command run ends in one of
these outcomes, checked in this order before `expect_stdout` is looked at:

| The command | `unverifiable` | Evidence |
|-------------|----------------|----------|
| outruns `timeout_seconds` and is killed | `timed_out` | `command timed out after 600s` |
| exits 126 or 127, the shell's codes for "not executable" and "not found" | `could_not_run` | `command not found or not executable (exit 127)` |
| exits with `unverifiable_exit_code` | `could_not_run` | `command exited 125, which this check declares as "could not run"` |
| ends any other way: another exit code, a signal, an `expect_stdout` mismatch | none | judged as in Exit code and stdout |

The expected exit code wins: a check with `expect_exit_code: 127` that exits 127 is judged like any
other, and `validate` rejects an `unverifiable_exit_code` equal to `expect_exit_code`.

`timeout_seconds` defaults to 1800 and bounds each command run, so each `matrix` cell has its own
limit. When it expires the runner stops the whole process group, which is the shell and everything
it started, so a test runner the command launched does not keep running. The group gets SIGTERM, then
SIGKILL if any of it is left after 5 seconds. The result records no exit code, and keeps the stdout
and stderr written until the command ended, each cut to 2 KiB.

For a `matrix` check, each cell carries its own `unverifiable` value, and every cell still runs. The
check as a whole is unverifiable only when no cell failed on its own: if any cell ran and did not
pass, the check is an ordinary failure, whatever the other cells could not do. Otherwise it carries
the first unverifiable cell's value, in cell order. Its evidence keeps the `N/M matrix cells
passed; failed cells: ...` form, with each cell's own evidence in the parentheses.

A runner that exits 1 because its dependencies are missing, such as an absent `node_modules`, looks
the same as a failing test, and the runner cannot tell them apart. Only `unverifiable_exit_code`
can: have the command check for what it needs and exit with a code the check declares.

```json
{
  "id": "suite-green",
  "type": "command_check",
  "command": "command -v npm >/dev/null || exit 125; npm test --silent",
  "timeout_seconds": 600,
  "unverifiable_exit_code": 125
}
```

If the suite runs past 600 seconds, `grading.json` records the result below. If `npm` is not
installed, the same fields read `could_not_run`. Either way the result counts as failed, as
How results count describes.

```json
{ "id": "suite-green", "passed": false, "evidence": "command timed out after 600s",
  "confidence": 1.0, "grader": "command_check", "unverifiable": "timed_out" }
```

### Matrix

`matrix` runs the command once per combination of values, in a deterministic order. Each cell sets
its variables on top of `env`, and a matrix value replaces an `env` value of the same name. The
assertion passes only when every cell passes, and the result lists each cell's environment, exit
code, and output.

```json
{
  "id": "builds-in-every-mode",
  "type": "command_check",
  "command": "cargo build $BUILD_FLAGS",
  "env": { "CARGO_TERM_COLOR": "never" },
  "matrix": { "BUILD_FLAGS": ["", "--release"], "RUSTFLAGS": ["", "-D warnings"] }
}
```

This declares four cells, one for each pairing of the two lists.

### `setup_files`

Use `setup_files` for files the agent must not see while it works, such as a hidden test. Each entry
is a path relative to the suite directory: the skill's `evals/`, or the `--evals-dir` given.

- **Source.** The runner reads `<suite>/<entry>`. A file or a directory works. A missing
  source fails grading with an error naming the path. When the live `evals.json` has been edited
  since the run, the check's sources come from the live suite directory; otherwise they come from
  the copy the run froze.
- **Destination.** The entry's own path, resolved against the selected checkout's root. A source
  `<suite>/holdout/test.rs` lands at `holdout/test.rs`. The destination cannot be remapped or renamed,
  and an existing file at that path is overwritten. A directory merges into one already there, and
  a symlink in the source is copied as its content.
- **Path rules.** An entry must be relative and must not contain a `..` component; `validate` and
  the grader both reject it. A path that overlaps any of the eval's agent-visible `files`, in either
  direction, is also rejected, because held-out files must not collide with visible ones. An entry
  whose first component is `.git` in any letter case is rejected by both too, because root Git
  metadata is runner-owned. A nested `.git` path, such as `vendor/.git/config`, is allowed.
- **Timing.** The files are injected during `grade` (and during `ingest`, which ends by running
  `grade`), after the agent has finished and after the run's diff scope was captured. They are not
  present while the agent works, and a `diff_scope` assertion never counts them. A task with no
  `run.json` yet is skipped before any file is copied. Injection happens once per attempted checkout,
  before its command, and the files stay in place across every `matrix` cell, so each cell sees
  them.
- **Cleanup.** With `result`, the runner refuses symlinks along a destination path and discards
  the temporary checkout after each attempt, including files the command created there.
  In the original environment the runner removes what injection created and writes back the
  previous bytes of any file that injection overwrote. A directory that injection created is
  removed only when it is empty, so files the command itself creates are never deleted. As a
  result, a later check, and any project command such as a test runner or linter, never sees an
  earlier check's files. A check that needs its files must list them in its own `setup_files`.

### Reuse and re-running

`grade` writes each result to `command-checks/<id>.json` beside the run record and reuses it on the
next `grade` when the inputs match. These include a digest of the assertion's authored definition, a
digest of the run's `run.json` bytes, and a digest of the content of its resolved `setup_files`
(each file's relative path and bytes, with a directory walked in sorted order). A reused check does
not run again, and its `setup_files` are not copied again. Editing the assertion, editing a setup
file, or recording a different run makes the next `grade` execute it. The digest ignores `weight`,
so editing only the weight reuses the stored result. A setup file whose source is
missing fails grading even when a stored result exists. `eval-magic grade --overwrite` ignores
every stored result and executes each check again. A result stored by an older version of
eval-magic without the required digests is executed once.

Setting, changing, or removing `result` reruns the check. With `result`, the cache also uses the
digest of `diff-scope.json`. Even `eval-magic grade --overwrite` uses the captured objects, so
branch switches and edits after capture do not change the selected tree. Use a fresh iteration
to capture different work. Changes to ignored dependencies accessed via `EVAL_MAGIC_TASK_ROOT`
require `--overwrite` to retry an otherwise cached check.

An unverifiable result is stored and reused like any other, so a command that timed out is not run
again by the next `grade`. To retry it, run `grade --overwrite`, or edit the check: changing
`timeout_seconds` or `unverifiable_exit_code` makes the next `grade` execute it, and changing only
`weight` does not.

Command checks need task-scoped environments. Grading stops with a "fresh iteration" error when two
dispatch tasks share one environment, so build a new iteration rather than grading such a
directory.

## `diff_scope`

Compares the finished environment, and any worktree or branch the run moved, against their starting
state, using Git. No command runs and no model is involved. The counters add up over every diff, and
the path rules are matched against the changed paths of every diff. `eval-magic docs codebase`
states which worktrees and branches are measured and how.

```json
{
  "id": "small-change",
  "type": "diff_scope",
  "max_files_touched": 3,
  "max_lines_changed": 80,
  "allowed_paths": ["skills/triaging/**"],
  "forbidden_paths": ["skills/triaging/evals/held-out/**"]
}
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `id` | string | yes | Names the assertion in results. |
| `type` | `"diff_scope"` | yes | Selects this assertion type. |
| `max_files_touched` | integer, at least 0 | one of the four | The most files the run may change, delete, or create. |
| `max_lines_changed` | integer, at least 0 | one of the four | The most lines the run may add plus remove. |
| `allowed_paths` | non-empty array of glob strings | one of the four | Every changed path must match at least one pattern. |
| `forbidden_paths` | non-empty array of glob strings | one of the four | No changed path may match any pattern. |
| `weight` | number, at least 0 | no, default 1 | How much this result counts toward `pass_rate`. `0` records it without counting it. See How results count. |

At least one of the four fields is required, and `validate` rejects the assertion without one.
With several, the assertion passes only when all hold.

Path patterns are relative to the task environment root and use `/` separators. `*` and `?` stay
within one path segment, and `**` crosses segments, so `skills/**` covers everything beneath
`skills/` and `*.lock` matches only a top-level lockfile (use `**/*.lock` for any depth). A path
fails when it matches a `forbidden_paths` pattern, or when `allowed_paths` is set and the path
matches none of its patterns. Added, modified, deleted, and untracked files all count, and a rename
counts under both its old and new path. `validate` rejects an empty list, an empty or absolute
pattern, a pattern with a `..` segment, and a pattern that does not compile as a glob.

When a path rule fails, the evidence names each offending path and the rule it broke, for example
`src/main.rs (outside allowed_paths)` or `Cargo.lock (matches forbidden_paths)`. A violation outside
the environment names its source, for example
`src/main.rs in worktree .claude/worktrees/add-cache (outside allowed_paths)`; the path is relative
to that worktree's root. It lists the first ten and says how many more there were. When the run has
more than one diff, the evidence also carries a `diffs:` clause, such as
`diffs: environment 1 file, worktree .claude/worktrees/add-cache 2 files`.

Git does the counting against the `refs/eval-magic/baseline` ref set when the environment was
prepared. An eval's `starting_state` is part of that start state, so the uncommitted files it
declares are never counted as the agent's change; only the agent's own edits to them are. The
codebase's own `.gitignore` applies, so ignored build output does not count. Files
under `.eval-magic-outputs` and anything under a `.git` directory never count. A rename counts as
two files. Lines come from `git diff --numstat` with zero context, and a binary file contributes
no lines. Scope is captured during `ingest`, before held-out `setup_files` are injected and before
a `mutation_check` changes any file.

## `mutation_check`

Puts a known-bad change into the finished environment, runs your command, and checks that it fails.
Its main use is measuring whether the tests the agent wrote notice a mistake: the change plants a
bug, and the command is the project's test command. After the agent is done, the runner puts a bad
version of the code into the task environment (the mutant), either by overwriting files or by
applying a patch, runs the command, and puts the files back. The assertion passes when the command
fails: the mutant was killed.

The command need not be a test suite. Any command that must fail once the change is in fits: a
linter the agent configured, run against a source file that breaks its rule, or a validator the
agent wrote, run against a malformed input file. For a command that must fail with nothing changed,
use a `command_check` and set `expect_exit_code` to the failing code.

```json
{
  "id": "catches-off-by-one",
  "type": "mutation_check",
  "command": "cargo test --quiet",
  "mutant": { "replace": { "src/pager.rs": "mutants/off-by-one/pager.rs" } },
  "reference": { "replace": { "src/pager.rs": "reference/pager.rs" } },
  "timeout_seconds": 600,
  "weight": 0.1
}
```

When the command exits 101 with the mutant applied, `grading.json` records:

```json
{ "id": "catches-off-by-one", "passed": true,
  "evidence": "mutant killed: the command exited 101 with the mutant applied",
  "confidence": 1.0, "grader": "mutation_check", "weight": 0.1 }
```

| Field | Type | Required | Meaning |
|-------|------|----------|---------|
| `id` | string | yes | Names the assertion in results. It also names the result file `mutation-checks/<id>.json`, so it must be a single path component with no separators or `..`. |
| `type` | `"mutation_check"` | yes | Selects this assertion type. |
| `command` | string | yes | A POSIX shell command line, usually the project's test command. Non-empty. You write it, and the runner trusts it. |
| `mutant` | object with one key: `replace` or `patch` | yes | The change to put in for the mutant run. See How `replace` works and How `patch` works. |
| `reference` | object with one key: `replace` or `patch` | no | The change to put in for a control run that comes first. Same shape as `mutant`, and the two may use different forms. See The reference run. |
| `timeout_seconds` | integer, at least 1 | no, default 1800 | Longest each command run may take, in seconds. The reference run and the mutant run are bounded separately. |
| `weight` | number, at least 0 | no, default 1 | How much this result counts toward `pass_rate`. `0` records it without counting it. See How results count. |

The assertion has no `env`, `matrix`, `setup_files` or `expect_*` fields. The command can set its
own environment, and one mutant per assertion keeps the result binary. `weight` covers the case
where many mutants should not outweigh a few gates.

### What each outcome means

The mutant run decides the result, and each way it can end is one of these:

| At the mutant run | Result | `unverifiable` | Evidence |
|-------------------|--------|----------------|----------|
| the command exits non-zero, other than 126 or 127 | passes | none | `mutant killed: the command exited 101 with the mutant applied` |
| the command exits 0 | fails | none | `mutant survived: the command exited 0 with the mutant applied` |
| the command outruns `timeout_seconds` and is killed | fails | `timed_out` | `command timed out after 600s with the mutant applied` |
| the command exits 126 or 127, the shell's codes for "not executable" and "not found" | fails | `could_not_run` | `command not found or not executable (exit 127) with the mutant applied` |
| the command ends without an exit code, such as when a signal kills it | fails | `inconclusive` | `inconclusive: command terminated by signal 15 with the mutant applied, so its result proves nothing` |
| the change does not apply, so the command does not run | fails | `could_not_run` | `mutant does not apply: src/pager.rs does not exist in the task environment` |

When a `reference` is declared, its run comes first and the mutant run happens only if the reference
passed. The reference run's timeout, exit 126 or 127, signal, and change that does not apply end the
assertion with the same markers as above, and the evidence reads `on the reference implementation`
in place of `with the mutant applied` and `reference does not apply:` in place of `mutant does not
apply:`. A reference run that exits non-zero for any other reason is `inconclusive`, with the
evidence `inconclusive: the command exited 1 on the reference implementation, so its failure on the
mutant proves nothing`.

A timeout and a signal are never a kill. A killed mutant needs the command to finish and report a
failure, because a hung or interrupted run says nothing about whether the tests noticed the bug. A
mutant that makes the project fail to compile exits non-zero and counts as killed. Unverifiable
results count as failed, as How results count describes.

### The reference run

A suite that does not build exits non-zero on every mutant, so without a control it "kills" them
all. Declare a `reference`, the known-good version of the same files, to rule that out. The runner
applies it, runs the command, and takes it back out before the mutant goes in. When the command
fails on the reference, the result is `inconclusive` and the mutant never runs. The cost is that the
command runs twice. Use a `reference` whenever the agent's work could leave the suite unable to
build or run, which is most of the time.

### How `replace` works

`replace` maps each destination to a source. A destination is a path inside the task environment,
relative to its root. A source is a path relative to the suite directory (the skill's `evals/`, or
the `--evals-dir` given), and names one file.

```json
{ "replace": { "src/pager.rs": "mutants/off-by-one/pager.rs", "src/page.rs": "mutants/off-by-one/page.rs" } }
```

- **Several entries** are swapped in together and taken back together.
- **A destination must already exist** in the environment as a regular file. A replacement never
  creates a file and never writes through a symlink: a destination that is a symlink, or sits under
  a symlinked directory that leads outside the environment, is refused.
- **Mistakes in your files are errors.** A path that is absolute, contains `..`, or starts at the
  root `.git` in any letter case, and a source that is missing or is not a file, fail grading with
  an error naming the path. `validate` rejects the paths up front, and `run` fails before it stages
  anything when a source is missing.
- **Mistakes in the agent's work are not errors.** A destination the agent removed or turned into a
  directory makes the result unverifiable (`could_not_run`) with evidence naming the destination,
  and no file is touched. Every destination is checked before the first one is written.
- **Visible files are fair game.** A destination may be a file the eval gives the agent in `files`;
  replacing one is the point of the assertion.

When the live `evals.json` has been edited since the run, the sources come from the live skill
directory; otherwise they come from the copy the run froze.

### How `patch` works

`patch` names a file of changes instead of whole replacement files. A patch survives the agent
changing unrelated lines of the same file, which a whole-file `replace` cannot.

```json
{
  "id": "catches-off-by-one",
  "type": "mutation_check",
  "command": "cargo test --quiet",
  "mutant": { "patch": "mutants/off-by-one.patch" }
}
```

- **The file.** The value is a path relative to the suite directory, naming one file in
  the unified diff format that `git diff` writes. A missing file, a path that is not a file, and a
  path that is absolute, contains `..`, or starts at the root `.git` in any letter case are errors,
  as for a `replace` source. `validate` rejects the paths up front, and `run` fails before it stages
  anything when the file is missing.
- **Where it applies.** The runner applies the patch with `git apply` at the root of the task
  environment, with the paths as the patch spells them and git's default prefix stripping (`a/` and
  `b/`). That root is the root of the environment's own repository in every environment the runner
  builds. Git's configuration on the host is not read.
- **Making one.** Run `git diff` in a copy of the codebase that holds the bug, with the default
  three lines of context. Add `--binary` for binary files. Git refuses a patch with no context.
- **What it may do.** A patch may modify, create, delete and rename files, and change their modes.
- **Check first.** The runner runs `git apply --check` before it changes anything. A patch whose
  context no longer matches the agent's code makes the result unverifiable (`could_not_run`) with
  git's first error line as the evidence, for example
  `mutant does not apply: error: patch failed: src/pager.rs:42`, and the command does not run.
  Git also refuses a patch that names a path outside the environment or under `.git`, or that
  reaches a file through a symbolic link, so a patch never writes outside the environment. Keep
  patches small and anchored on lines the agent is unlikely to change, or use `replace` for a
  whole-file swap.
- **Reversal.** After the command, the runner undoes the patch with `git apply --reverse`. That
  restores the files exactly only when the command left the patched files alone. A command that
  rewrites a patched file makes the reversal fail, and grading stops with the contamination error
  that names the assertion and the environment.

### Where it runs and what is restored

The command runs through the same POSIX shell as a `command_check` command, always in the
original task environment, with the Git routing variables cleared and `EVAL_MAGIC_OUTPUTS_DIR`
and `EVAL_MAGIC_DIFF_SCOPE` set. There is no `env`. See Where it runs under `command_check`.

Each change is taken back after each run, whether the command passed, failed, timed out, or the
assertion ended in an error. Files a `replace` swapped go back exactly, bytes and permissions. A
`patch` is reversed with `git apply --reverse`, which restores the tree exactly when the command left
the patched files alone. A failure to restore stops grading with an error that names the environment
as contaminated. When the command itself also failed to run, the error reports that failure first
and the restore failure after it.

Only the changed files are restored. Whatever the command itself creates or edits stays, so have it
write only to ignored build output such as `target/`. A `mutation_check` runs after the
`command_check` assertions of the same task, in the same `grade`, so a `command_check` never sees a
mutant. Because the assertion changes files in the environment, `diff_scope` cannot be captured
once a `mutation_check` has run: build a new iteration instead.

### Weighting many mutants

One assertion holds one mutant. To probe several bugs, write one `mutation_check` per mutant and give
each a `weight` that keeps the set from outweighing your gates. With two `command_check` gates at
the default weight and nine mutants at `"weight": 0.1`, passing both gates and killing six mutants
gives a `pass_rate` of `(2 * 1 + 6 * 0.1) / (2 * 1 + 9 * 0.1) = 2.6 / 2.9`, about 0.9.

`benchmark.json` reports each assertion's `passed` and `n` per condition, so the kill ratio of a
group of mutants is the sum of `passed` over the sum of `n` across their ids. No separate score
type exists.

### Reuse and re-running

`grade` writes each result to `mutation-checks/<id>.json` beside the run record and reuses it on the
next `grade` when all three of these match: a digest of the assertion's authored definition, a
digest of the run's `run.json` bytes, and a digest of the content of the replacement files and patch
files, the `reference` first and then the `mutant`. A reused check does not run again. Editing the
assertion, editing a replacement file or a patch, or recording a different run makes the next `grade`
execute it. The digest ignores `weight`, so editing only the weight reuses the stored result. A
replacement source or patch file that is missing fails grading even when a stored result exists, and
result files for ids no longer in `evals.json` are deleted. `eval-magic grade --overwrite` ignores
every stored result and executes each check again.

An unverifiable result is stored and reused like any other, so a command that timed out is not run
again by the next `grade`. To retry it, run `grade --overwrite`, or edit the check: changing
`timeout_seconds` makes the next `grade` execute it, and changing only `weight` does not.

Mutation checks need task-scoped environments. Grading stops with a "fresh iteration" error when two
dispatch tasks share one environment, so build a new iteration rather than grading such a
directory.
