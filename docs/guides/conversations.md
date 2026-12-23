# Multi-turn conversations

Most evals are one shot: the agent gets a prompt, works, and answers. Some tasks
are not like that. A realistic request often needs a decision from the user part
way through, and an eval that cannot supply one measures an agent talking to a
wall.

An eval declares one of two ways to supply those answers. They are alternatives,
not layers — declaring both is a configuration error.

- **`turns`** — an authored script. You say exactly what the user says, and in
  what order. Use it when the exchange is the thing under test and you want it
  identical in every run.
- **`responder`** — a policy that derives each answer from what the agent just
  said. Use it when you do not know what the agent will ask, which is the normal
  case for a real task against a real codebase.

Declaring neither leaves the eval one shot.

Both need a harness that can resume its own session, so a follow-up reaches the
agent that asked rather than a fresh one. `eval-magic run` rejects the eval up
front when the selected harness cannot. `eval-magic harness list` names the
`conversation-resume` capability for every harness that has it. An eval that
begins in the harness's plan mode needs the `plan-mode` capability as well; see
"Starting in plan mode" below.

## The responder

```json
{
  "id": "add-request-caching",
  "prompt": "Requests to the pricing API are slow. Can you add caching?",
  "expected_output": "A working cache with the pricing endpoint under 100ms.",
  "responder": { "type": "llm", "max_turns": 8 }
}
```

- **`type`** is required. `llm` is the only responder: a small model, consulted
  once after every round through the same harness as the agent under test.
  Choose it with `eval-magic run --responder-model`; omit that flag and the
  consultation runs on the harness's default model.
- **`max_turns`** bounds how many follow-ups the responder may synthesize. The
  opening prompt is not one of them. It defaults to 8.

Every turn the responder produces is recorded in the run's `conversation.json`
with an `origin` naming the responder and, when it offered one, its one-line
reason for answering that way. A turn the eval authored — the opening prompt, a
scripted turn — carries no `origin`; the one turn the runner itself authors, a
plan-mode eval's approval, carries `origin.runner` instead.

To audit a consultation, open the run's `responder/turn-<n>/`. It holds the
original `prompt.txt`, the harness logs and `verdict.json` when the responder
wrote one.

## What the responder is shown

**Only what the agent already knows.** Each consultation carries the eval's
opening `prompt`, every reply the responder has already given, and the agent's
last message. It does not carry `expected_output` and it does not carry the
assertions: those are the grading criteria, and a responder that had read them
could hand the agent the rubric.

The responder answers as the person who asked for the work. It should take the
agent's recommendation or choose the simplest option, add no requirements, invent
no facts, write no code and keep its reply short.

Each consultation starts in a fresh directory under `<workspace>/.responders/<scope>/`,
outside the iteration and the task environments. It contains only `prompt.txt`.
The prompt asks the responder to write `verdict.json` beside it, so the instruction
reveals no path into the iteration. The runner copies a nonempty regular verdict
file back to the run and removes the temporary directory. It refuses symbolic links.
If the process fails or times out, the runner keeps any verdict for audit and
delivers no reply. `eval-magic teardown` clears scratch left by an interrupted run.

The directory limits what a responder sees at startup. Responders run without the
write guard. A responder with file tools can still follow parent directories or
absolute paths to anything its harness lets it read. To limit its tools, see
"Give judges and responders their own command" in `eval-magic docs byoh`.

The responder chooses one of three verdicts.

| Verdict | What it means |
| --- | --- |
| `answer` | What the user says next. Delivered as the following turn. |
| `done` | The agent is reporting the task finished and waiting on nothing. |
| `cannot_answer` | It could not answer without inventing something. |

Because the responder decides `done`, completion is a judgement rather than the
absence of a question mark — and the judgement is recorded with its reason, so
a run that stopped early is legible rather than mysterious.

## What is never delivered

A reply that fails any of these checks is not sent to the agent. The run stops
instead, because an undelivered reply is a loud, greppable stop, while a bad one
enters the transcript as an ordinary user turn and is graded as though the
exchange really happened.

| Rejected when the reply | Recorded cause |
| --- | --- |
| is blank | `empty_reply` |
| runs past 2000 bytes | `reply_too_long` |
| contains a fenced code block | `reply_contains_code` |
| repeats the previous reply verbatim | `reply_repeated` |

The length and code rules are the same rule twice: a simulated user answers in
sentences, so anything longer means the responder started doing the agent's work,
and crediting the agent under test with work it did not do would corrupt the
result. A repeat means the exchange is circling, and spending the remaining
turns on it would only reach the same place more expensively.

A consultation that never produces a reply stops the run the same way, with its
own cause: `declined` when the responder honestly refused, and
`dispatch_failed`, `dispatch_timed_out`, `missing_verdict`, or
`malformed_verdict` when something broke. One outcome, because the run ended
mid-task either way; separate causes, because an honest refusal and a broken
dispatch call for different fixes.

## How a conversation ends

| Recorded as | When |
| --- | --- |
| `completed` | The responder judged the agent finished. The run stops rather than burning its remaining turns. |
| `stopped`, `responder_cannot_answer` | The responder produced no usable reply. `responder_outcome.cause` says why. |
| `stopped`, `max_turns_reached` | The agent was still asking at the bound. |
| `timed_out` | The task outran `dispatch --timeout`. |

A `stopped` conversation is recorded, not failed: `dispatch` exits zero and
`ingest` still records the run. But both responder stops end the conversation
with the task unfinished, so `dispatch` warns about each one by name and
`aggregate` counts them per condition in `benchmark.json`'s
`validity_warnings`. That count is the one to read first: one arm truncated more
often than the other is a threat to the comparison, not just to the run.

## Ordered observations

New `run.json` records include `observations` alongside `conversation`. The runner contributes
the opening user turn of each round and any presentation and approval in `conversation.plan`.
These describe runner actions. The mode on an opening turn describes the selected launch mode.
An observed mode change and the actor who initiated it require native evidence.
An acknowledgment records delivery alone. An event with no outcome leaves the outcome unknown.

Each event has a one-based round, a source (`runner`, `transcript`, or `supplement`), a kind,
and an actor. The `claude-stream-json` primary reader records one-based physical lines and
zero-based content blocks for assistant messages, tool calls, and tool results. A call on line 2,
a message on line 3, and a failed result on line 5 appear in that order in `observations`. The
call and its result can share conversation ordinal 1 because `conversation` folds the result
into the call. When physical positions are unavailable, legacy references have `order: "unknown"`.
Ordering within a round requires comparable positions. Array indices and conversation
ordinals alone cannot establish precedence. `final_message_round` identifies the actual round
that supplied `final_message`, including a recovered answer from an earlier round.

When a descriptor opts in to an observation reader or flat mappings, its declarative summary
reader locates assistant messages and tool items at their physical lines. The tool item
locates a coalesced result when present. Without a separate call record, the start order is
unknown. For descriptor-defined observations, see `eval-magic docs byoh`.

Claude tool results need an unambiguous call within the same session and round. Ambiguous
results keep their physical positions with unknown outcomes. Missing results leave a coverage
gap. Claude Code's passive reader reports the initial permission mode from `system/init`, and
`EnterPlanMode` and `ExitPlanMode` calls and outcomes at their own positions. The initial mode
has a harness actor and no agent initiator, including when the runner starts the session in plan
mode.

A recognized `system/status` reporting a different mode confirms a change from the preceding
known mode. The reader attributes it to the agent if a single compatible call succeeded in that
session and round and the correlation has no conflicting action or coverage gap. The result can
follow the status. A first status without a known preceding mode reports the current mode with
an unknown change outcome. Repeating the same mode supplies no new change. Plan presentation
and approval still require their own evidence.

A structured `AskUserQuestion` call supplies a question when its input contains explicit question
text. A question alone gives no evidence of delivery, a reply, or waiting. A recognized native
`result` reports the end and its explicit outcome. A successful result can bound coverage, and
an errored or interrupted stream can still supply useful positions. EOF, the process exit code,
and assistant text provide no native turn-end evidence or permission to resume.

The `reader` object records provenance from the descriptor resolved by `ingest` or
`record-runs`. It includes the harness, eval-magic version, effective descriptor digest,
events filename, and primary parser. It also carries the named observation reader, extraction
mapping digest, and original preparation digest when available. Dispatch uses its frozen descriptor.
An existing record retains its provenance until you re-ingest with `--overwrite`. See
`eval-magic docs byoh`.

Each entry in `rounds` records native coverage by signal kind. `complete` means the reader had
a bounded, intact stream for that kind, even if it produced zero events. `unsupported` means
the reader makes no native claim for that kind. Runner facts and legacy references can still
be present. `gap` records incomplete evidence with a reason (`missing`, `malformed`,
`interrupted`, or `uncorrelated`) and the earliest affected source position when available.
Usable events from that round can survive a gap. An absent kind, round, or observations
block leaves coverage unknown, including in historical records.

### Codex CLI evidence

The built-in `codex-items` observation reader preserves each completed agent message and its
optional phase. A request to switch modes can have phase `final_answer`, followed by two file
reads and a later closing message. The native `turn.completed` marks the normal turn end.
A native `turn.failed` records failure. A missing or damaged boundary leaves a coverage gap
and valid observations remain available.

A tool item's start and completion have distinct positions when its ID pairs them
unambiguously within the round. A completion without a matching start gives the result's
location and leaves the start unknown. A shell command's success reports its execution outcome.

On the observed `codex exec --json` path, request wording is available as assistant text for
suites that explicitly accept text. Typed questions, acknowledgments, user replies, waits,
and native mode transitions have unsupported coverage. A `plan_update` item is a checklist.

### Project effects

The Claude and Codex action readers can record `project_change` observations from native write
outcomes and resolved targets. The tool call still records the attempt. A successful edit and a
later revert are separate effects, even when the final diff is empty. A verified plan-file edit
has `plan` scope. A write with a resolved destination outside the task root has `other` scope.
Path scope follows the recorded path spelling and working directory.

For an effect inferred from a tool result, the event's position is the result location. Look up
its `call_id` in the same round and transcript to find the unique tool call that starts the
interval. For example, a call at line 4 and its result at line 8 bound the effect to those lines.
A decision at line 6 can fall on either side of the edit. A completion without a matching call
leaves the start unknown, and observations tied to the same position have no strict ordering.
Directly mapped effects can report their own position.

A recognized, unconditional shell write such as `printf x > src/a.txt` can confirm a project
effect when the action ran successfully and its working directory resolves the target. A zero exit
from `if test -f flag; then printf x > src/a.txt; fi` leaves the write uncertain. Opaque commands,
unresolved paths, and failures that may have changed files leave gaps in project-change coverage.
An explicit denial before execution establishes that action had no effect. Read-only actions and
waits may occur within a fully covered interval. Check the round's coverage before inferring
anything from an empty list of effects.

## Interrupted attempts

Dispatch records a private `capture-attempt.json` beside each cell's run record. It names the
current attempt, the frozen transcript filename, and the rounds entered. Ingest can preserve
observations from those rounds in `partial-observations.json` when completion is missing or
there is no final response. It needs evidence attributable to that attempt. An unchanged
transcript, a transcript with an old prefix appended to, and a failed initial prompt delivery
cannot supply a partial record.

The partial record holds observations and their local conversation anchors. It carries no
completion, final answer, timing, or authority to launch a judge, command check, or mutation
check. `record-runs` reports selected partials separately from recorded runs. A valid timed-out
completion with a recoverable earlier answer still produces a full record.

For one attempt, a matching full record takes precedence. Existing partial bytes are reused
unless you pass `--overwrite`. A new dispatch attempt makes the earlier partial ineligible.
If a warning says planning evidence was withheld, the retained `run.json` belongs to a different
attempt. Its bytes remain available for inspection. Finish the dispatch and run
`ingest --overwrite` to record the new run and emit judge tasks for that evidence.

## Timeouts and interrupts

Each harness command runs in its own process group. When a task outruns `dispatch --timeout`,
eval-magic sends SIGTERM to that group, waits up to 5 seconds for it to exit, and sends SIGKILL to
whatever is left. The wait lets a harness stop the tools it runs in process groups of their own,
which eval-magic cannot signal. Responder consultations and judges are stopped the same way at their
deadlines.

Interrupting eval-magic with Ctrl-C, or ending it with SIGTERM, SIGHUP or SIGQUIT, stops every
running harness in the same way before eval-magic exits. No further task starts, and an interrupted
task gets no `conversation.json`, so the next `dispatch` retries it. A signal that was ignored when
eval-magic started stays ignored: `nohup eval-magic dispatch` keeps running after its terminal
closes.

## Dispatch timing

Every task driven by `eval-magic dispatch` records `duration_ms` in its completed, stopped, or
timed-out `conversation.json` file. This is a runner-owned monotonic measurement of time spent
inside the eval-agent harness subprocess. For a multi-turn task, it is the sum of the initial
dispatch and every resumed round.

The measurement excludes responder consultations, judge dispatches, time waiting in the task
queue, and runner bookkeeping. Their token and cost usage is totalled separately by `aggregate`
(see `eval-magic docs judging`). A timeout retains the elapsed time spent waiting for the
harness process, including the up to 5 seconds it takes to stop, while a harness command that fails
writes no completion artifact.

During `ingest`, `timing.json` becomes the canonical location for the measurement. New timing files
record provenance per metric: transcript-normalized tokens use `token_source: "transcript"`, and
runner duration uses `duration_source: "runner"`. `run.json` does not duplicate the runner timing.
Historical or externally produced completion artifacts without `duration_ms` fall back to a native
transcript duration when the harness exposes one; existing `timing.json` files are preserved unless
you pass `--overwrite` to `ingest` or `record-runs`, which regenerates `run.json` and `timing.json`
for every task. `ingest --overwrite` does not rerun command or mutation checks; use
`grade --overwrite` for those.

`timing.json` also carries a `usage` object when the harness's transcript reports a breakdown
beneath the token total: `input_tokens`, `cache_write_tokens`, `cache_read_tokens`, and
`output_tokens`, plus `cost_usd` where the harness reports one. It shares `token_source`. A figure
the harness does not report is absent from `usage`, never `0`, and a harness that reports no
breakdown writes no `usage` at all. A multi-turn run combines its rounds the way it combines
`total_tokens`: the rounds are summed, or the last round's figures are used for a harness whose
resumed turns report cumulative usage. `cost_usd` is the figure the harness reports and is never
computed by eval-magic; for Claude Code it is the CLI's list-price figure, not a subscription bill.
A `timing.json` written without `usage` keeps no `usage` until you re-ingest with
`ingest --overwrite`.
`aggregate` totals these figures per condition and role; see `eval-magic docs judging`.

## Cross-harness behaviour

The responder needs no per-harness support and no descriptor field. It reads
`TranscriptSummary::final_text`, which every harness's parser already
normalizes, replies through the existing `{prompt_arg}` slot, and runs its own
consultations through `[dispatch].responder_exec_template` when the harness
declares one, else `[dispatch].exec_template`. Any harness that can resume a
session can run a responder eval.

Responder consultations use the assistant's free-text response. A descriptor can
supply the first subject prompt on stdin, which ends at EOF. Harness-native
question tools have no interactive input channel in this workflow.

## Scripted turns

```json
{
  "id": "clarify-before-editing",
  "prompt": "The due date is wrong. Fix it.",
  "expected_output": "Asks which timezone before editing.",
  "turns": [
    {
      "prompt": "The affected users are all in US timezones.",
      "deliver_when": "agent_asks",
      "agent_response_matches": "(?i)time ?zone"
    },
    { "prompt": "It is a date-only field.", "deliver_when": "always" }
  ]
}
```

Each turn is delivered in order. `deliver_when: always` delivers
unconditionally; `agent_asks` delivers only when the preceding response contains
a question mark, and `agent_response_matches` adds a regex the response must
also match. A turn whose gate is unmet stops the conversation and is recorded as
`agent_did_not_ask` or `agent_response_mismatch` — a real result about the
agent, which is usually the point of scripting the exchange.

## Starting in plan mode

A real session often begins in the harness's plan mode: the agent reads and
plans but cannot edit, presents a plan, and implements only once the person
approves it. An eval declares that shape with `plan_mode`:

```json
{
  "id": "add-request-caching",
  "prompt": "Requests to the pricing API are slow. Can you add caching?",
  "expected_output": "A working cache with the pricing endpoint under 100ms.",
  "plan_mode": true
}
```

`plan_mode` takes one of three values:

| Value | Shape |
| --- | --- |
| `true`, or `"plan_then_act"` | Plan, approve, implement — the two phases below. |
| `"plan_only"` | Plan and stop. The plan is the run's whole output. |
| `false`, or omitted | Not a plan-mode eval. |

The session runs in two phases, in one native session:

1. **Planning.** The opening prompt is dispatched in the harness's native plan
   mode, so the agent explores read-only. If it asks a question and the eval
   declares a `responder`, the responder answers and the session stays in plan
   mode.
2. **Implementation.** Once the agent has presented its plan, the runner
   approves it with one fixed message and resumes the same session in act
   mode. The message is always `The plan is approved. Implement it now.` From
   there the eval's `turns` or `responder` proceed exactly as they would
   without plan mode.

The approval is fixed rather than judged, so the transition is identical in
every run and both arms: what varies between conditions is the plan and the
implementation, never how the runner reacted to them.

A `"plan_only"` eval runs the first phase and stops there. Nothing is approved
and no act round is dispatched, so the working tree stays clean and
`outputs/plan.md` is what the judge grades. Use it for a skill that only shapes
how the plan is written — running the implementation would spend tokens on work
the eval does not measure. Scripted `turns` are rejected on a plan-only eval,
since the session ends before any of them could be delivered; a `responder` is
still allowed, and answers the agent's questions while it plans.

### What the agent is told

A planning round's dispatch prompt carries instructions eval-magic writes
itself, identical in both arms:

- the session starts in planning mode, so read and explore but do not edit;
- end the turn with the complete plan as the final message — the whole plan
  text, not a summary of it and not a pointer to where it lives;
- what follows the plan, which is the one thing the two shapes disagree on.

Harnesses word their own planning modes differently and some say nothing about
how a plan should be presented. These lines are the part that reads the same
everywhere, and they are what makes the final message a reliable place to
recover a plan from.

### How the runner knows the plan is ready

Three signals, tried in this order:

| Signal | When it applies |
| --- | --- |
| `plan_file` | The harness declares a plan directory (`[plan_mode.plan_file]`). The runner reconstructs the latest confirmed plan target from successful writes and in-place edits in the round's transcript. A rejected call has no effect on the plan. An unconfirmed revision or an edit that cannot be replayed leaves the contents uncertain until a verified full replacement. If the runner cannot verify a plan file, it tries the next signal. |
| `responder` | The eval declares a `responder`, which is told the agent is planning. Its `done` verdict means the plan is ready, and the agent's last message is the plan. |
| `final_message` | Neither of the above was available. The planning round's final message is the plan, which is what the dispatch prompt asked the agent to close with. |

A planning round can finish without a responder. With no verified plan file,
the agent's closing message ends the phase, even if it is a question.
A responder allows planning to continue over multiple rounds.
`conversation.json` records the source in `plan.signal`.

Claude Code writes plans under `~/.claude/plans`. When the task ends,
`dispatch` removes a plan file only if it was absent before the first round,
a verified task write established ownership, and the file still has the
verified identity and contents. Existing files, links, and files with
uncertain ownership stay in place. If a targeted file remains because the
runner cannot verify ownership or contents, `dispatch` reports a warning.
Antigravity and OpenCode use `responder` or `final_message`.

`eval-magic harness list` shows `plan-mode` for every harness that can start a
session in plan mode. `run` rejects a plan-mode eval on one that cannot, before
any environment is built.

### What is recorded

- `outputs/plan.md` holds the plan. `grade` copies it into the cell as
  `plan.md`, which the judge reads from its own directory, and the judge
  evidence bundle renders it in a section of its own.
- Every user message in `conversation.json` carries `mode` (`plan` or `act`),
  and the approval turn carries `origin.runner: plan_approval`.
- `conversation.json`'s `plan` names the round the plan was presented in, which
  signal fired, and the round the approval opened. A plan-only run has no
  approval round, so it records no `approved_in_round`.
- A responder's `max_turns` is one budget across both phases: planning-phase
  answers count toward it.
- A plan-then-act run whose session never left the planning phase — whatever
  stopped it — is counted per condition in `benchmark.json`'s
  `validity_warnings`, because it never attempted the task. A plan-only run
  presents a plan, so it is not one of those.
- `permission-denials.json` marks a refused write or patch as `plan_mode_attributed`
  when the linked action took place in plan mode. This can follow a direct mode report at
  the action or a continuous history of mode observations up to that point. A refusal
  reported at the end of a round still uses the mode at invocation. A refusal after a
  confirmed switch to act mode, an unresolved refusal, and a refused shell command all
  remain in the harness warning count. Guard blocks are counted by the guard report.

### Drafts from a subject that starts in act mode

When the harness declares a plan directory, dispatch tracks writes there from
the first launched round. Claude's reader reports `plan_draft` for the first
verified full write to a plan and `plan_revision` for subsequent verified
changes. The events use the matching tool result's position and share a
run-local plan ID. A verified edit can build on bytes established in an earlier
round of the same session.

Dispatch saves the latest verified draft as `outputs/plan.md`. The selected
observation carries its artifact path when ingest can verify the copy against
the current attempt. Unknown later effects can leave the current bytes
uncertain while earlier draft events remain available. A partial capture can
retain these facts and the draft artifact for inspection. Judge copies require
an eligible full run, and the evidence names the file `plan.md` and labels it
`Verified draft in round N`. Presentation, approval, and follow-ups depend on
the conversation's own rules.

The write guard and stray-write audit allow the declared plan root. Dispatch
cleans up host files only when it can verify task ownership, file identity, and
current bytes. It preserves pre-existing, linked, replaced, and uncertain
files. The saved copy comes from replayed transcript evidence.

## Starting from a plan someone already wrote

The mirror of a plan-only eval: `plan_source` hands the agent a finished plan
and asks it to carry the plan out. The path is relative to the suite directory
(the skill's `evals/`, or the `--evals-dir` given), under `files_root` when the
eval sets one:

```json
{
  "id": "execute-cache-plan",
  "prompt": "Implement the approved plan.",
  "expected_output": "A working cache matching the plan.",
  "plan_source": "plans/add-request-caching.md"
}
```

The file's text is spliced into the dispatch prompt ahead of the request,
framed as already approved. The session is an ordinary act-mode dispatch, so
this needs nothing from the harness: it works on every harness, including one
whose descriptor declares no `[plan_mode]`. `dispatch.json` records the path
each task's plan came from; the text itself is in `dispatch-prompt.txt`.

`plan_source` and `plan_mode` are mutually exclusive — a run either writes its
own plan or is handed one.

To carry a plan-only campaign's output into an executing campaign, copy the
run's `outputs/plan.md` into the executing skill's `evals/` directory and name
it in `plan_source`. Which plan to carry across is a judgement about the
comparison you are making, so the copy is deliberate rather than automatic.

The alternative, when the plan should be a file the agent reads rather than
prompt context, is the `files` overlay:

```json
{
  "id": "execute-cache-plan",
  "files": ["PLAN.md"],
  "prompt": "Implement the plan in PLAN.md.",
  "expected_output": "A working cache matching the plan."
}
```

That stages `PLAN.md` in the task repository, where it is part of the baseline
and so does not count against a `diff_scope` assertion.
