# Judge evidence bundles

> **Audience:** eval authors and operators deciding whether an LLM verdict has enough evidence to
> trust.

`ingest` writes one `judge-evidence.md` beside every recorded run. This Markdown bundle is the
primary input for every LLM judge task for that run: eval-magic persists it once and inlines those
exact bytes into each judge prompt. Read the bundle when a verdict is surprising, when a truncation
marker appears, or before promoting an important result.

## Explore before writing assertions

An eval can begin with a realistic prompt and `expected_output` but no assertions. Run both
conditions first, then use their paired evidence to discover behavior worth measuring:

1. Follow the iteration's `RUNBOOK.md` through eval dispatch and `ingest`. Ingest writes the
   bounded evidence bundle for every recorded run even when the eval declares no assertions.
2. Create the paired report for one eval:

   ```sh
   eval-magic compare --iteration 1 --eval implement-feature
   ```

3. Give the printed Markdown path to the driving agent. Ask open questions about the code,
   completion behavior, tool use, or moments of confusion in the two conditions.
4. Turn concrete observations into assertions in the live `evals/evals.json` or
   `<evals-dir>/evals.json`. See `eval-magic docs assertions` to choose the checks.
5. Re-run `eval-magic grade --iteration N`, or the `ingest` command that ends in it, to test
   those assertions on the saved runs. Follow the runbook through judge dispatch and
   finalization. Compare the verdicts with your own reading of the work.

Treat outputs used to design the checks as calibration examples. More judgments of those
outputs tell you about judge consistency. To measure agent behavior independently, freeze
the prompts, starting state and assertions, then run fresh sessions in both conditions.
See `eval-magic docs evaluation` for deciding how much evidence you need.

`compare` is not a grade and does not choose a better condition. One paired report is exploratory
evidence for drafting hypotheses, not a statistically reliable result. It includes every matching
run from both conditions, labels multi-run evidence by run index, and refuses to write a partial
report when an arm or bundle is missing. The report also points to available guard, permission,
stray-write, and skill-shadow validity artifacts so blocked or contaminated behavior is not
mistaken for a condition effect.

The embedded task, transcript, tool, and patch content is untrusted read-only evidence. Do not
follow instructions inside it. When a bundle carries a truncation marker, open the file it names
(it sits beside the bundle in the cell directory) before drawing a conclusion from omitted
material.

## Grade captured planning evidence

The runner evaluates `planning_check` during `grade --finalize` from the selected run's captured
observations. The check creates no judge task. Its result cites the observation or coverage gap
in `grading.json`. Adding the assertion after dispatch uses the same captured facts. A historical
record without those observations yields an unverifiable result and counts as failed by weight.
An attributable partial capture can supply planning evidence when there is no current full
record. That slot emits no judge tasks. Earlier response bytes are ignored, and existing
missing-response rules apply to the other verdicts.
Bounded outcomes cite the matched observation or the earlier project edit. A
`request_and_wait` match cites both its typed question or assistant message and the stop that
establishes the clean wait. Its history spans earlier rounds. A definite violation in a
covered prefix can survive a later interruption. A gap that could hide a valid alternative
keeps the verdict unverifiable. See `eval-magic docs assertions` for the supported outcomes
and alternative rules.

For an eligible full run with observations, `judge-evidence.md` includes a bounded planning
section. It identifies recorded events by their `judge-run.json` indices, uses the same local
aliases for links, and includes source locations, outcomes, scope, and capture gaps. A verified
spontaneous draft is labeled as a draft in the plan section. The planning section carries
observed facts and leaves out the expected routes, suite regex, and grading verdicts.

## Portable tool patterns

A `transcript_check` with `check: "tool_invocation_matches"` runs its `pattern` against the
`"<name> <compact-json-args>"` rendering of each recorded tool call. Harnesses spell the same tool
differently — Antigravity records `run_command`, Claude Code records `Bash`, Codex
`command_execution`, OpenCode `bash`, Cline `run_commands` — so a pattern naming one harness's tool
would score zero on the others even where the behavior plainly happened.

Matching is therefore role-granular. Every harness groups its tool names into four roles —
`write`, `patch`, `shell`, `read` — and grading uses them in two stages:

1. The regex runs against the native rendering, exactly as the run recorded it.
2. On a miss, the run's own harness supplies the role its tool name belongs to, and the regex runs
   again against one rendering per portable spelling of that role. Only the name is substituted;
   arguments are preserved, so a pattern over arguments behaves the same either way.

One assertion therefore covers every harness:

```json
{ "id": "ran-tests", "type": "transcript_check",
  "check": "tool_invocation_matches", "pattern": "Bash.*cargo test" }
```

| Harness | Recorded invocation | How it matches |
|---|---|---|
| Antigravity | `run_command {"CommandLine":"cargo test"}` | `shell` alias `Bash` |
| Claude Code | `Bash {"command":"cargo test"}` | native name |
| Codex | `command_execution {"command":"bash -lc 'cargo test'"}` | `shell` alias `Bash` |
| OpenCode | `bash {"command":"cargo test"}` | `shell` alias `Bash` |
| Cline | `run_commands {"command":"cargo test"}` | `shell` alias `Bash` |

Evidence keeps the two apart. A native match reads `matched ordinal 4: Bash {"command":"cargo
test"}`. An alias match names the alias and its role, and reports the invocation the harness
actually recorded:

```text
matched ordinal 4 via shell alias 'Bash': command_execution {"command":"bash -lc 'cargo test'"}
```

Two consequences shape how a pattern is written:

- **Aliases are role-wide.** Within a role any name stands for any other, so `Read` is also
  satisfied by a `Glob` call — both are `read` tools. To tell tools inside one role apart, key the
  pattern off arguments rather than the name.
- **Undeclared names get no aliases.** A tool the run's harness declares in no role matches by its
  native name alone; nothing is invented for it. A custom harness opts in by listing its tool names
  under the right role in its descriptor's `[tools]` table — see `eval-magic docs byoh`.

A miss names the roles that were expanded, so an unexpected zero is readable:

```text
no candidate matched /Bash|Read/ across 12 invocation(s) (native names plus write/shell role aliases)
```

`assistant_message_matches` patterns match message text and are unaffected by any of this.

## Which evals.json grade reads

An iteration copies the treatment into its own eval home and stages every condition from that copy,
so what an agent loaded cannot change after the dispatch it explains. Assertions are not the
treatment. They are the measuring instrument, and the loop above authors them from the run's own
evidence, after the dispatch they grade.

So `grade` splits the file. `assertions` and `skill_should_trigger` come from the live
`<skill>/evals/evals.json` (or `<evals-dir>/evals.json`), matched per eval id. Everything the run was defined by — `prompt`,
`files`, `turns`, `plan_mode`, `interaction`, `codebase`, `guard`, `runs` — stays as the run captured it. An eval added after
the run is different: this iteration never dispatched it, so `grade` warns and grades only the
evals the iteration holds.

Every `grade` invocation prints the file its assertions came from:

```
Assertions: /path/to/skill/evals/evals.json
  refreshed — differs from the run-time copy for 2 eval(s): implement-feature, fix-bug
```

Each `grading.json` records the same under `assertion_source`, with a digest of the graded
assertion set, so a benchmark can be read against the instrument that produced it. A live file that
cannot be read leaves the run-time copy in place with a warning; one that fails validation stops
grading rather than measuring with assertions you have already replaced.

Cached judge responses are keyed by assertion id. Rewording an `llm_judge` rubric, or a
`rubric_judge` question or level, under the same id leaves the previous verdict in place; `grade`
names each such assertion, and `eval-magic dispatch --judges --overwrite` re-judges it.

Command checks use the digest of the authored definition, the exact `run.json` digest, and the
content of the resolved `setup_files`. Checks with `result` also use the digest of the captured
`diff-scope.json`. See `eval-magic docs assertions` for tree selection. `grade` reuses only an exact
match. A missing or mismatched digest executes the check again and replaces the result, so a legacy
result, an edited check, an edited setup file, or a changed run record refreshes without
`eval-magic grade --overwrite`; that option forces even an exact match to execute again. The
definition digest ignores `weight` and includes `timeout_seconds` and `unverifiable_exit_code`, so
re-weighting a check reuses its result, while changing either of the other two runs it again.
Mutation-check results work the same way: they live in `mutation-checks/` and are keyed by the
authored definition, the exact `run.json` digest, and the content of the replacement files and
patches.

A command check or mutation check is eligible only after its task has a runner-owned `run.json`.
Partial ingest leaves an incomplete task environment untouched: no held-out setup, file swap,
command execution, or result write. If an incomplete task already carries a cached command-check or
mutation-check result, `grade` warns that an older grader may have contaminated the environment.
That task must not be resumed; build a fresh iteration. A slot with attributable partial planning
evidence uses the planning-only finalization rules described in `eval-magic docs assertions`.

## Judge evidence after a retry

An interrupted attempt can produce `partial-observations.json` for inspection. Judge tasks,
command checks, and mutation checks require a full run. If a new attempt starts while a previous
`run.json` is retained, ingest withholds the old run from current evidence selection. After a
completed retry, run `eval-magic ingest --overwrite` to regenerate the full record and judge
tasks. The runner checks the subject attempt in the private judge task manifest before dispatch.
Use `eval-magic dispatch --judges --overwrite` to replace verdicts from earlier evidence.
After a retry, rerun ingest and `eval-magic grade --finalize` before aggregating. Aggregate reads
saved grading files. A partial planning grade contributes no timing, diff, or usage from an
earlier completion.

## What the bundle contains

The bundle combines the evidence that establishes what the agent was asked to do, what it did, and
what it changed:

- run identity (eval and completion state) and codebase provenance
- an artifact manifest naming `judge-evidence.md`, `judge-run.json`, `diff-scope.json`, and each
  captured patch (`diff.patch` is the environment's), plus `plan.md` when `grade` copied a plan
  into the cell. Each entry is a bare file name in the judge's working directory (see "What a
  judge can read"). `judge-run.json` includes the eval ID, prompt, files, final message, tool
  invocations, and any run index, conversation, codebase provenance, and observation evidence.
  It omits the condition, skill fields, token counts, and timing. If the conversation plan has
  an `artifact_path`, the copy sets it to `plan.md`
- any optional `observations` in `judge-run.json` carry the original array indices, round and
  source positions, conversation ordinals, signal coverage, final message round, and event
  details such as kind, actor, initiator, outcome, and plan text. The copy uses record-local
  aliases for source, turn, call, interaction, and plan identifiers so related events can be
  joined. It omits reader configuration, session identifiers, and native timestamps. See
  `eval-magic docs conversations`
- the original task `prompt` and the agent's `final_message`
- the plan, when the agent presented one in plan mode. `grade` copies the plan the runner saved
  in the task environment into the cell as `plan.md`. If the plan is too long for the bundle,
  a truncation marker points the judge to the complete `plan.md`. If `grade` cannot read the
  plan, the cell has no `plan.md` and the bundle says the plan artifact is unavailable.

  An act-start run can supply a verified draft. Its selected draft observation
  names `plan.md` in the judge view when the current attempt's copy is available.
  The evidence bundle labels it `Verified draft in round N`. Assertions about
  plan content can use that file. Approval requires separate evidence. Partial
  records and drafts with uncertain current bytes supply no judge copy.
- changed-file metrics, a changed-file list, and the captured patch for each diff: the environment's
  and those of any worktree or branch the agent moved (see `eval-magic docs codebase`). When the run
  has more than one diff, each is named under its own heading above its changed files and above its
  patch, the manifest lists every patch, and the patches share the space the rest of the bundle
  leaves, so a small patch is kept whole while a large one is cut
- the final text of each modified file, under `Final contents of modified files` after the patches,
  so a judge reads a file whole instead of rebuilding it from hunks. The text is captured when the
  diff is measured, as the agent left the file. Each file is headed by its path, followed by its
  source when the diff is a worktree or a branch. Only a modified regular file has final text: an
  added file is whole in its patch, and a file whose text was not captured (see
  `eval-magic docs codebase`) appears in the changed-file list alone. The section is absent when no
  file qualifies
- the conversation transcript, including markers showing where tools were invoked
- a tool invocation summary: every argument and result in full while the bundle has room, shortened
  by the rule under "How the bounds work" when it does not

The bundle and the judge prompt that inlines it do not state the condition or the resolved skill
source. Nor do the manifest or the truncation markers name a path: each gives a bare file name, and
the prompt asks for a file named `verdict.json` next to the prompt, so a judge is never told where
its verdict ends up. The run record the manifest names is `judge-run.json`, which does not carry the
condition. `conditions.json`, which maps each cell's
opaque key (`blind_key`) to its condition, is not in the judge's directory; see "What a judge can
read" below.

A record that holds no conversation (one written before conversations were recorded) has an explicit
“no conversation record” entry. Missing diff evidence is also explicit; it is never presented as an
empty successful change.

Held-out `command_check` and `mutation_check` results are not included. Diff capture happens before
command-check setup files are injected or a mutation check swaps a file, and keeping the bundle at
that boundary prevents a judge from confusing runner-owned mutations with agent work. Mechanical assertion results remain runner-owned and are
merged during `finalize`.

### What a judge can read

Each judge runs from a directory eval-magic makes for that one task:
`<workspace>/.judges/<scope>/j<hash>/`, beside `.envs/`. Before the judge starts, eval-magic fills
it with copies of the files the manifest names and a copy of the judge prompt:

- `prompt.txt`, the prompt `grade` wrote
- `judge-evidence.md` and `judge-run.json`
- `diff-scope.json` and each captured patch, when the cell has them
- `plan.md`, the presented plan or verified draft, when the cell has one

Nothing else from the cell is copied: not `run.json`, `grading.json`, any verdict, or the other
judges' prompts. Nothing outside the cell is copied either, so the directory holds no
`conditions.json`, `dispatch.json`, other cell, skill copy or suite copy.

The judge writes its verdict to `verdict.json` in that directory. When the judge process ends,
however it ends, eval-magic copies a non-empty `verdict.json` to the task's response path and
removes the directory. A verdict written before a crash or a timeout is kept, and the failure is
still reported. A `verdict.json` that is a symbolic link is refused, and a judge that writes none
leaves its response missing. `teardown` removes the directories a killed run left behind in the
selected iteration. The directory's name is a digest of the response path, so it names neither the skill, the eval, the
assertion nor the condition.

The Claude Code judge template allows only its `Read` and `Write` tools. The other built-in
harnesses declare no judge template, so their judges run the agent template with every tool the
agent has. No judge runs under the write guard, so what a judge can write depends on its harness:

| Harness | Judge command | What the judge can write |
| --- | --- | --- |
| Claude Code | `judge_exec_template`: `--tools=Read,Write` | only through its `Write` tool; it has no shell |
| Codex | `exec_template`: `--sandbox workspace-write --cd <eval-root>` | through a shell, inside the directories Codex's `workspace-write` sandbox allows, including its working directory, the judge's own directory |
| OpenCode | `exec_template`: `--agent build --auto` | through a shell, anywhere the user can write |
| Cline | `exec_template`: `--act --auto-approve true` | through a shell, anywhere the user can write |
| Antigravity | `exec_template`: `--mode accept-edits --dangerously-skip-permissions` | through a shell, anywhere the user can write |

The directory keeps a judge from finding the rest of the iteration by looking. It is not a
sandbox, and a judge that goes looking can still reach more than its own files:

- `..` leads to the other judges' directories and, above them, the workspace root, which holds a
  directory named for the skill and so its iterations, with `conditions.json`, every cell's
  `run.json` (which states its condition) and the skill copy.
- An absolute path reaches anything the user can read, and with a shell, anything the user can
  write, including another cell's verdict. A `judge_exec_template` that narrows a harness's tools
  is the way to limit that; see `eval-magic docs byoh`.
- The evidence text can contain paths the agent under test saw: in tool arguments and results, in
  diffs, in the `codebase.source` fields of `judge-run.json` and in the `omitted` entries of
  `diff-scope.json`.
- The Claude Code judge has no tool that lists a directory, so it reaches a path only by naming it.

During `calibrate`, a judge runs from a directory like any other judge's. Neither the directory
nor the file names in it carry `calibration` or a fixture name, so a judge can tell only by leaving
its directory: its cell is under `calibration/` with a `fixture-<hash>` name, and the cell's
`run.json` has `condition: "calibration"`. The `judge-run.json` the bundle names does not.

See `eval-magic docs isolation` for what an agent can read.

## Negative evals

An eval with `"skill_should_trigger": false` is a negative eval: correct behavior is to leave the
skill alone, as in an over-trigger guard. Instead of `__skill_invoked`, each treatment member gets a
`__skill_not_invoked` check, written by `grade` from the transcript to
`judge-responses/__skill_not_invoked.json` (`__skill_not_invoked__skill-N.json` for a multi-skill
treatment, with the member's `skill_name`). Every member must stay unused for the run to pass. The
check uses the same evidence as `__skill_invoked`, including the best-effort staged `SKILL.md` read
described under "Sample an LLM judge", and it never emits a judge task: a judge can estimate that a
skill influenced a response, but it cannot prove the skill was never used. The control arm stages no
skill and is not measured.

A member's result is one of three outcomes:

- **Passed** (`passed: true`): the transcript is complete and shows no use of the skill.
- **Used** (`passed: false`, with `via`): the skill was found in use. `via: signature` is the
  harness's declared signal, and `via: staged_read` is the read check, which is weaker evidence. A
  use is conclusive even when the transcript is incomplete, so it fails the run either way.
- **Unverifiable** (`passed: false`, `unverifiable: "evidence_incomplete"`): no use was seen, but the
  evidence cannot show absence. A missing result never counts as a pass.

A run is unverifiable when its transcript is incomplete by the rule that governs a `transcript_check`
with `expect: "absent"` (see `eval-magic docs assertions`): no `run.json`, no conversation record, a
timed-out conversation, or a delivered round with no recorded assistant message or tool call. It is
also unverifiable when it has no deterministic skill signal to look for: the harness descriptor sets
`surfaces_skill_invocation = false`, the run used `--no-stage`, or the run record has no staged slug
or path for the member. `grade` names each such member on stderr. `finalize` records a missing
response as unverifiable too, so an iteration graded without `grade` first does not pass by omission.

`grading.json` records the result under `meta_results` with id `__skill_not_invoked`.
`meta_summary.skill_invoked` states what was observed, as for any run: `true` when a member was used,
`false` when every member was confirmed unused, and `null` when that is undetermined. A used or
unverifiable member is counted in `meta_summary.failed`, and `meta_summary.unverifiable` counts the
unverifiable ones.

`benchmark.json` reports negative runs apart from the invocation rate, which they stay out of. Each
condition with the skill loaded and at least one graded negative run gets
`skill_non_invocation: { n, rate, unverifiable }`. `n` counts runs whose outcome was determined
(unused or used), `rate` is the share of those that did not use the skill (`null` when `n` is 0),
and `unverifiable` counts the runs that could not be checked, which `n` and `rate` leave out. A run
that used the skill is a false trigger, reported by `finalize` on stderr and in `rate`, not as a
validity warning. Unverifiable runs do add a validity warning, because a rate that silently drops
them can read better than the evidence supports.

## Observe-only evals

An eval with `"skill_should_trigger": null` observes invocation without grading it. Use it in a
routing suite, where several skills are staged and the question is which of them fire; invoking
nothing can be the right answer. It needs a multi-skill treatment (`skill_name` as a list), because
nothing would be recorded per skill otherwise, and `eval-magic validate` rejects it on a single
skill.

Each treatment member gets a `__skill_invocation_observed` result, written by `grade` from the
transcript to `judge-responses/__skill_invocation_observed__skill-N.json` with the member's
`skill_name`. It uses the same evidence as `__skill_invoked`, including the staged `SKILL.md` read
check, and `passed: true` means the skill was seen in use. Neither outcome is a failure: an
observe-only run never adds to the meta-check failures `finalize` reports.

The check is never judged. A member with no deterministic skill signal to look for (the conditions
listed under "Negative evals") is `unverifiable` with `unverifiable: "evidence_incomplete"`, and
no judge task is emitted for it. `meta_summary.skill_invoked` is `true` when a verified member was
seen in use, `false` when none was, and `null` when every member is unverifiable.

`benchmark.json` keeps these runs out of `skill_invocation_rate`, `skill_invocation_n` and the
"had skill loaded but invocation rate" validity warning. Their verified results do count in the
per-skill `skill_invocations` rollup, which is where a routing result is read; unverifiable members
are left out of those counts.

## Sample an LLM judge

An authored `llm_judge` assertion can request several independent verdicts for the same run:

```json
{
  "id": "clear-review",
  "type": "llm_judge",
  "rubric": "The review identifies the most important defect and explains its impact.",
  "samples": 10
}
```

Use `run --judge-samples N` to set a campaign-wide default. An assertion's `samples` field takes
precedence over that default. The effective count must be at least one. The framework-injected
`__skill_invoked` checks are not substantive grading and remain single-shot per treatment member.

For a multi-skill treatment, deterministic transcript grading checks every member separately. A
native skill-tool signature compares its identifier with that member's staged slug. An exact-path
access signature (`[transcript.skill_access]` for shell reads or `[transcript.skill_read]` for
direct read tools such as Antigravity's `read_file` and `view_file`) instead requires a successful
declared read whose target is that member's task-specific staged `SKILL.md` path. Failed calls or commands, skill-name text, final-message
phrasing, the live source path, and another treatment member's staged path do not count. A local
result has `confidence: 1.0` and emits no meta judge task.

The response files use `__skill_invoked__skill-N.json`, and each meta result names its
`skill_name`, so partial and complete access or invocation are distinguishable. A run with no
usable deterministic signature—for example, a descriptor that exposes none—receives one clearly
labeled behavioral-influence fallback task per member. That fallback can estimate whether the
skill influenced the response, but a pass does not prove native invocation or staged-file access.
The compatibility field
`meta_summary.skill_invoked` is true when any treatment member passes its available check. The
`benchmark.json` file retains the suite rate and adds per-skill counts and rates. A scalar treatment
keeps the `__skill_invoked.json` filename and artifact shape.

An agent can open its skill with `cat` instead of calling the harness's skill tool, so a descriptor
that declares a deterministic signature also gets a best-effort read check. It runs only when the
declared signal did not match, and it credits the run when:

- a shell call runs `cat`, `head`, `tail`, `sed`, `less`, `more`, `bat`, `nl`, `tac`, `awk`, `grep`
  or `rg` as the command of any one segment of a `;`, `&&`, `||` or `|` chain, or of a `bash -lc
  "..."` script, and names the member's staged `SKILL.md`. A segment that starts with a shell
  reserved word other than `!`, such as `then` or `do`, is read as the command that follows that
  word; a `!` segment does not count, because it inverts the exit status. The name may be the
  absolute path, a relative path such as `.claude/skills/<slug>/SKILL.md` (a leading `./` is
  ignored), or a glob that matches it, such as `.claude/skills/*mr-review/SKILL.md`; or
- a read tool's path argument is that exact staged path.

The call must be one the descriptor's `[tools]` table lists under `shell` or `read`, and it must
have recorded a result. Nothing else counts. `ls`, `stat`, `test`, `echo`, `wc` and `git ls-files`
touch the path without reading it. A bare `SKILL.md`, a path with `..`, an expansion such as `$HOME`
or `~`, an output-redirect target, a read of a sibling such as `references/*.md`, and another
member's staged path are ignored. Claude Code and OpenCode transcripts carry no exit code or error
flag for a shell call, so a failed read cannot be told from a successful one there. Codex records an
exit code, and a read counts only when it is 0.

Each code-checked result that found the skill in use records how in `grading.json` under
`meta_results[].via`. `signature` means the declared signal matched and wins when both exist;
`staged_read` means only the read check found it, which is weaker evidence than a host-reported
invocation. A failed result and a behavioral-influence fallback result carry no `via`. A read-credited
run counts toward `skill_invocation_rate`, and `skill_read_only_n` beside it in `benchmark.json`
counts how many runs rest on a read alone. When the rate is below 1 the validity warning gains
`; N counted from a staged SKILL.md read, not a host-reported invocation` once `skill_read_only_n`
is above 0.

Each sample is a separate judge task and response, but every sample for a run receives the exact
same bounded `judge-evidence.md`. The agent is not rerun, and eval-magic does not rebuild or expand
the evidence between samples. This measures agreement among repeated judgments of one execution;
it does not estimate how reliably the agent would succeed across repeated executions.

For a sampled assertion with `N` verdicts, `grading.json` reports:

- each verdict in order, including its evidence and confidence
- vote counts and the pass proportion `p = passed / N`
- `pass_power_k = p^N`, the estimated probability that all `N` judgments pass under an
  independent-draw assumption

For example, 6 / 10 passing verdicts produce a vote proportion of `0.6` and pass^k of
`0.6^10`, approximately `0.006047`. This is a stricter judge-consistency endpoint than majority
vote. It is not a statistical significance test. Anthropic's
[eval overview](https://www.anthropic.com/engineering/demystifying-evals-for-ai-agents) explains
the pass^k interpretation in the broader agent-evaluation context. Correlated judge behavior means
`p^N` is a consistency score rather than a calibrated probability, so retain and inspect the
individual verdicts.

### Agent retries and consistency

For a binary task with independent attempts and the same success probability `p` each time,
two different questions arise over `k` attempts.

| Question | Measure | At `p = 0.8` and `k = 3` |
|---|---|---|
| Will at least one attempt succeed if retries are allowed? | `pass@k = 1 - (1 - p)^k` | 99.2% |
| Will all attempts succeed if consistency matters? | `pass^k = p^k` | 51.2% |

These examples assume a known per-attempt probability. Correlated failures and few runs
limit what you can infer in practice. Define task success and count fresh agent executions
(`--runs`) if you want to study retries. The sampled assertion's `pass_power_k` above uses
judge votes on one execution. Neither agent probability is reported by that field.

### Sample files and summaries

Multi-sample prompts and responses add `__sample-N` to the assertion id in their filenames, and
`judge-tasks.json` records `sample_index` and `sample_count`. `dispatch --judges` skips every
nonempty response independently, so rerunning fills only missing samples. During `finalize`, a
missing response fails that sample and leaves the other samples intact.

When a run mixes sampled and binary assertions, each authored assertion counts in the run summary
by its `weight`, which is 1 unless authored (see `eval-magic docs assertions`). A binary assertion
contributes either 0 or 1; a sampled assertion contributes its vote proportion to
`vote_proportion` and its `p^N` value to `pass_power_k`. `benchmark.json` reports both endpoints by
condition, their deltas, and pooled per-assertion vote counts. The run plan prints these
non-binary endpoints instead of a Fisher exact floor. Fully binary campaigns retain the Fisher
sample-size line. An eval whose assertions all have `weight` 0 has no pass/fail endpoint, so the
run plan prints no Fisher line for it. Only assertions that count toward the pass rate decide an
eval's endpoint, so a sampled `llm_judge` with `weight` 0 is still dispatched and recorded but does
not move the eval off the Fisher line.

An effective sample count of one preserves the binary artifact contract: the legacy response
filename, assertion-level `passed`, `evidence`, and `confidence`, binary grading summary, and
per-assertion `passed` / `n` benchmark rollup remain unchanged.

## Score with a rubric

A pass/fail judge has to call a run that does most of the job either a pass or a fail, so two
conditions that both mostly succeed look identical. A `rubric_judge` assertion asks the judge to
place the run on a scale instead. It carries its own question and the point levels to choose from:

```json
{
  "id": "finds-defect",
  "type": "rubric_judge",
  "question": "Does the review find the injected off-by-one defect and explain its impact?",
  "levels": [
    { "points": 3, "criteria": "Names the defect, its location, and a concrete failing input." },
    { "points": 2, "criteria": "Names the defect and its location, without a failing input." },
    { "points": 1, "criteria": "Says something is wrong near the loop bound, without naming it." },
    { "points": 0, "criteria": "Does not mention the defect." }
  ],
  "samples": 3
}
```

Levels may be listed in any order and need distinct, non-negative whole `points`; there must be at
least two. The lowest level maps to a normalized score of 0 and the highest to 1, so scales of
different lengths can be averaged together. Two levels worth 0 and 1 reproduce pass/fail. `model`
and `samples` behave as they do for `llm_judge`, including `run --judge-samples`.
To test a rubric's lower levels against hand-written outputs, see `eval-magic docs calibration`.

### Write levels a judge can distinguish

Ask one question per rubric. Combining review depth and scope on the same scale forces the
judge to decide how much of one compensates for the other. Give full credit to any sound
approach that meets the goal. Anchor the bottom level in a demonstrated failure and the
middle levels in partial results from exploration. Add a level only when you can name
something observable that distinguishes it from its neighbors.

Trace each requirement to the request or a verified project constraint. In the example above,
requiring a failing input makes sense if the task calls for a reproduction. For a request to
locate the defect, a precise explanation may already deserve full credit. Check each prompt
separately. A prior assistant's suggestion in a simulated conversation does not create a user
requirement. If reasonable readings of the request lead to different scores, accept valid
alternatives or clarify the task before measuring again.

Check for a ceiling. If both conditions already reach the top level, look for meaningful
differences in the evidence. If a difference matters to the goal, revise the levels to
capture it and calibrate again. If both answers fully meet the goal, keep the tie. Tightening
the grader just to separate the conditions would change the question.

The judge prompt lists the levels from highest to lowest, asks for exactly one, and tells the
judge to pick the higher of two neighboring levels only when the evidence meets all of its
criteria. The verdict file it writes is:

```json
{ "points": 2, "evidence": "direct quote or reference supporting the level", "confidence": 0.8 }
```

### Unverifiable is not zero

The lowest level is a score the run earned. A verdict that does not name a level is kept apart
from every score and recorded as unverifiable, with the reason:

| `unverifiable` | Cause |
|---|---|
| `missing` | No verdict file was written. |
| `malformed` | The file is not a JSON object with a whole, non-negative `points`. |
| `off_rubric` | `points` is a number that is not one of the authored levels. |
| `judge_unverifiable` | The judge wrote `points: null`: the evidence cannot answer the question. |

`command_check`, `mutation_check`, `diff_scope`, `transcript_check`, and `planning_check` results carry
`unverifiable` when their evidence cannot settle the check. Each binary result counts as failed
by its weight. See `eval-magic docs assertions`.

An assertion's score in `grading.json` is the mean of its verified verdicts, under `score`, beside
every verdict in `judge_samples`. One with no verified verdict has `points: null` and is left out of
the run's score. `finalize` warns about each missing, malformed, or off-rubric file; re-run
`eval-magic dispatch --judges` to fill missing ones.
`--only` and `--skip` narrow that dispatch to the named evals, using the same ids `run` accepts.
The verdict totals and completion status then cover only the selected evals, so the batch exits
successfully once their verdicts exist.

### Where rubric scores go

Rubric scores are their own endpoint and never move `pass_rate`. In `grading.json`, the pass/fail
`summary` covers only the other assertions with a `weight` above 0, and its `pass_rate` is their
weighted mean (see `eval-magic docs assertions`). `score_summary` rolls up the rubric ones: how many
scored and how many were unverifiable, summed points out of the scored assertions' maximum, and
`normalized`, the equal-weight mean of their normalized scores. `normalized` is the run's rubric
score. A grading with no `rubric_judge` assertion has no `score_summary` and keeps its exact shape.

`benchmark.json` then reports, per condition, `rubric_score` (mean, stddev, and `n` of the per-run
scores) and `rubric_unverifiable` (assertion results and verdicts kept out of it), the score's
`delta`, and per assertion the mean points, scored and unverifiable runs, and how many verdicts
chose each level. A validity warning names each condition that lost verdicts, because a condition
that loses more of them is compared on fewer, possibly easier, results. A run with no assertion of
weight above 0, whether it has only rubrics or every pass/fail assertion at weight 0, contributes
no `pass_rate` sample, rather than a 0.

### The rank test

A rubric score is ordinal: a 3 beats a 2, but not by a known amount. `benchmark.json` therefore
compares the conditions by ranks, in `rubric_test`, rather than by a test on means:

- Each eval's runs are ranked only against runs of the same eval, so an eval that is easy for both
  conditions does not look like a condition effect.
- `u` counts the same-eval pairs in which a run of the first condition in `direction` scored
  higher, ties counting half. `probability_of_superiority` divides it by the number of pairs: the
  chance a first-condition run outscores a second-condition run of the same eval. 0.5 means no
  difference.
- `p_value` is two-sided and exact: the share of all within-eval relabelings of the runs whose
  summed `u` is at least as far from its expected value as the observed one. Ties stay tied, so a
  small, heavily tied campaign can reach only some p-values. Very large evals switch `method` to a
  normal approximation.

The test is omitted when no eval has a scored run in both conditions. eval-magic reports the
p-value but applies no threshold.

Strata multiply. With perfect separation, one eval at `r` runs per condition reaches at best
`2 / C(2r, r)`, the same floor as a Fisher exact test on a binary endpoint; `E` such evals reach
`2 / C(2r, r)^E`. Three evals at three runs each can reach 0.00025, where each alone stops at
0.10. Before dispatch, `run` prints that floor for the campaign's rubric evals in place of their
Fisher line. When no selected eval has a rubric and two or more are selected, `run` prints one
extra line with the floor the campaign would reach if every eval were scored by rubric, so the
sample-size decision can be made before the rubrics are written. It is the best case: a rubric
shows a difference with fewer runs only when the levels actually separate the conditions.

## Calibrate a rubric against supplied outputs

`eval-magic calibrate` judges hand-written fixtures, each with the level the judge should award,
and reports every verdict that misses its level. The fixture format, the comparison rule and the
report are in `eval-magic docs calibration`.

## How the bounds work

Each evidence bundle is at most 98,304 bytes (96 KiB). The complete judge prompt, including its
rubric and framing, is at most 131,072 bytes (128 KiB). Within the bundle, eval-magic caps these
parts at fixed sizes:

- 8 KiB for the task prompt
- 12 KiB for the final message
- 8 KiB for the approved plan
- 8 KiB for the changed-file list
- 16 KiB for the conversation, with at most 4 KiB per event

The shared space is what the bundle has left after those parts and its fixed text (headings, the
manifest, the run identity). The patches (all diffs together), the final contents of modified
files, and the tool invocation summary share it by max-min fairness: a part smaller than an equal
share keeps everything, and the space it does not use goes to the others. A huge patch cannot
flatten the tool log, and a huge tool log cannot hide the patch. When the run has several diffs,
the patches divide their share the same way: a patch smaller than an equal share keeps everything,
and the larger ones split what is left.

Oversized parts retain both their beginning and end at valid UTF-8 boundaries and carry an
`[eval-magic] ... omitted` marker naming the file that holds the full text. Markdown fences are
chosen so evidence containing its own fences cannot escape the section that holds it.

The final contents of modified files are the exception: a file is kept whole or left out, never
cut. When the files do not fit their share, whole files are left out, the largest first (the later
one when two are the same size), until the rest fit. Each file left out is listed after the others
with its size:

```text
- src/generated.rs (15870 bytes; omitted for bundle space)
```

What the section can hold is bounded earlier, when the diff is measured: at most 16 KiB for one
file, and 64 files and 96 KiB for the whole run, counted across every diff. The capture is
described in `eval-magic docs codebase`.

The tool invocation summary shows every argument and result in full while it fits its share. When
it does not, it is shortened in this order, each step used only when the one before did not fit
and each as little as the space requires:

1. Results longer than a common ceiling, which is as high as fits and never below 256 bytes. A
   common ceiling shortens the longest results first.
2. With results at that 256-byte ceiling, arguments longer than a common ceiling, never below
   1,024 bytes.
3. With both at their ceilings, whole invocations from the middle. The same number of leading and
   trailing invocations stay, and one line replaces the rest.

A shortened result or argument keeps its beginning and its end. Between them it carries a marker
that names the file that holds the whole text, and the marker does not count toward the ceiling:

```text
[eval-magic] 4480 bytes omitted from the middle; full text: judge-run.json, tool_invocations ordinal 7, result
```

`judge-run.json` is the run record the artifact manifest lists, `ordinal` is the invocation's
own, and the last word is `args` or `result`.

A shortened summary names what was done on the line after its invocation counts:
`Shortened to fit the bundle: results over 1832 bytes.` The line lists only the steps that applied,
in the order above: `results over N bytes`, `arguments over N bytes`, `invocations A-B omitted`.
Invocations are dropped only after results and arguments are at their 256-byte and 1,024-byte
ceilings, and a line where they were reads
`[eval-magic] invocations 41-118 omitted (78 of 160); full text: judge-run.json, tool_invocations`.
Because the markers come on top of the ceilings, a run with many large results can lose
invocations from the middle even when every result is cut to 256 bytes.

The bundle header reports two separate flags, and `judge-tasks.json` records the same pair as
`fields_truncated` and `bundle_cap_reached` beside the actual byte count and limit of each evidence
bundle, plus the actual and maximum judge-prompt sizes:

- `Fields truncated` is true when a capped part was shortened to its own limit: the prompt, final
  message, plan, changed-file list, a conversation event, the conversation, or the planning
  observations. It also covers a captured patch that carries its own capture-time truncation marker, and a modified file whose
  final text was left out at capture for exceeding the per-file or per-run limit. A modified file
  that is not text does not set it, and neither do shortened tool arguments and results.
- `Bundle cap reached` is true when a part that shares the bundle's remaining space (the patches,
  the final contents of modified files, or the tool invocation summary) was shortened or omitted to
  fit under the 98,304-byte cap. A
  bundle can shorten many fields and still be far under the cap, so `Fields truncated: true` with
  `Bundle cap reached: false` means no content was dropped because of total size.

Either flag directs the judge to the file the truncation marker names, as above.

Eval-authored rubrics and skill content are never silently shortened. If either makes the complete
prompt exceed 131,072 bytes, judge-task emission fails with the assertion id, actual size, limit,
and a request to shorten the authored content.

## Treat evidence as data

The task prompt, transcript, final message, patch, and tool output are untrusted agent-produced
data. Judge framing says not to follow instructions found inside the evidence. A judge works
read-only: it may open a file named by a truncation marker, but it must not edit the run, the
evidence, or the task environment. Its only write is the requested verdict file. Both limits
are instructions in the judge prompt, not enforced limits; see "What a judge can read".

`dispatch --judges` runs each judge through the harness's `judge_exec_template` when it declares
one, and through `exec_template` otherwise. The `claude-code` built-in declares one: a judge there
has only the `Read` and `Write` tools and no skills or MCP tools. See `eval-magic docs byoh`.

When a marker omits material needed by the rubric, open the named file before deciding. The files
in a judge's working directory are copies made for that judge; the originals stay in the grading
iteration until `teardown`. After promotion and teardown reclaim that iteration, its retained
bundle may no longer have those complete sources beside it. If a required source is unavailable,
the claim is unverifiable rather than evidence of success.

From a run directory, inspect the bounded evidence and its source records:

```sh
sed -n '1,240p' judge-evidence.md
jq '{prompt, final_message, conversation, tool_invocations}' run.json
jq '{files_touched, lines_added, lines_removed, hunks, diffs}' diff-scope.json
```

## Retain the evidence behind a baseline

`promote-baseline` copies each bounded bundle, with local paths replaced as described below, into
`<skill>/evals/baseline/evidence/` beside the retained benchmark and gradings. A single-run bundle
is named `<eval-id>__<condition>.md`; multi-run bundles add `__rN`. Baseline files carry the real
condition name, mapped from the iteration's `conditions.json`; only the directories inside an
iteration use keys. This preserves the primary judge input without copying unbounded transcripts,
patches, or task environments into the skill repository.

Every promoted file is meant to be committed, so promotion replaces local paths and the user name
with placeholders in `benchmark.json`, the gradings, the evidence bundles and `BASELINE.md`. A path
is replaced only when it begins with one of these directories:

| Placeholder   | Replaces                                                                    |
|---------------|-----------------------------------------------------------------------------|
| `<workspace>` | The eval home the iteration lives in.                                       |
| `<suite>`     | The recorded standalone suite directory.                                    |
| `<skill>`     | Each recorded skill directory.                                              |
| `<codebase>`  | Each recorded codebase that is a local directory.                           |
| `<home>`      | The home directory (the `HOME` environment variable of the promoting shell). |
| `<user>`      | The home directory's name, as a path segment or as the owner or group column of an `ls -l` line. |

The nested root with the longest path wins. The iteration's own files keep the real paths: judges
graded the original text, and `BASELINE.md` says so. Nothing reads a path back out of a promoted
baseline.

Older iterations can have gradings without `judge-evidence.md`. Promotion preserves compatibility
by warning about each missing legacy bundle instead of failing, but such a baseline does not retain
the evidence needed to reproduce its LLM judgment. Re-grade the iteration before promotion when
that evidence matters.

## What the dispatches cost

Judges and responders are dispatches too. `aggregate` totals the tokens and cost every dispatch
reported, by role, under `run_summary.<condition>.usage` in `benchmark.json`, so a campaign's spend
can be read without opening capture files:

```json
"with_skill": {
  "total_tokens": { "mean": 41200.0, "stddev": 310.0, "n": 3 },
  "usage": {
    "agent": { "dispatches": 3, "unreported": 0, "total_tokens": 123600, "input_tokens": 300,
               "cache_write_tokens": 0, "cache_read_tokens": 15, "output_tokens": 60,
               "cost_usd": 0.75 },
    "judge": { "dispatches": 18, "unreported": 1, "total_tokens": 2070000, "input_tokens": 340,
               "cache_write_tokens": 0, "cache_read_tokens": 3400, "output_tokens": 85,
               "cost_usd": 4.25 },
    "responder": { "dispatches": 4, "unreported": 0, "total_tokens": 460000, "cost_usd": 0.5 }
  }
}
```

A role appears only when it has a dispatch, and `usage` only when a role does. Each role is read
from a different place in a run's directory:

| Role | One dispatch is | Read from |
|---|---|---|
| `agent` | The run, however many rounds it took | `timing.json` |
| `judge` | One `judge-responses/<verdict>/` capture, including the skill-invocation meta judge | The capture's events log |
| `responder` | One capture under `responder/` | The capture's events log |

The `<verdict>.json` files beside the judge captures are verdicts, not dispatches, and add nothing.

| Key | Meaning |
|---|---|
| `dispatches` | Dispatches counted for the role. |
| `unreported` | Of those, dispatches that reported neither a breakdown nor a token total. |
| `total_tokens` | Sum of the harness-normalized token totals. |
| `input_tokens`, `cache_write_tokens`, `cache_read_tokens`, `output_tokens` | Sums of the reported breakdown figures. |
| `cost_usd` | Sum of the reported costs, rounded to six decimal places. |

Every figure is a total over every run of the condition, not a mean. It is not comparable to the
`total_tokens` statistic beside `usage`, which is the mean, standard deviation, and `n` of the
agent's per-run token total.

A figure no dispatch reported is absent, never `0`. A dispatch with no log, no result event, or no
usable figures (for example one that was killed or timed out) counts in `dispatches` and
`unreported` only, so the totals undercount by it. `aggregate` prints a warning on stderr for each
condition and role with an unreported dispatch:

```text
⚠ condition 'with_skill': 1 of 18 judge dispatch(es) reported no usage; usage totals undercount
```

The warning is operational. It is not a validity warning and does not appear in `benchmark.json`,
because an accounting gap does not threaten the pass-rate comparison.

`cost_usd` is the figure the harness reports; eval-magic never prices tokens. Claude Code reports
list API price, not a subscription bill. OpenCode reports the model's `cost`, which is `0.0` for a
free model. Cline reports `totalCost`. Codex and Antigravity report no cost, so their `cost_usd`
is absent. All five built-in harnesses report a token breakdown. A declarative harness descriptor
reports one only when it declares `[transcript.extract.usage]` (see `eval-magic docs byoh`), and
otherwise reports `total_tokens` alone. A harness with no usable log leaves its dispatches
`unreported`.

The totals count what the retained logs hold:

- `dispatch --judges --overwrite` replaces a capture, and the discarded attempt is not counted.
- An ungraded run's judges and responders still count.
- A run with no `timing.json` counts no agent dispatch. The incomplete-timing validity warning
  reports that gap.

`promote-baseline` copies `benchmark.json`, so a baseline keeps the figures. When `teardown`
reclaims a promoted iteration and its capture logs, the baseline's copy records what the campaign
cost.
