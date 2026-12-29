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

Both answer the agent after it ends its turn. An agent that asks with its
harness's own question tool, or presents a plan for approval, waits for the
answer in the middle of a turn. `interaction` covers that; see "Questions and
plan approvals inside a session" below.

## Start cold or supply a history?

Use a fresh request to see what the agent does from the start. To test whether it questions
an earlier assistant's confident claim, you can also put a short exchange in the opening
`prompt`. Give both conditions the same exchange. Keep the user requirements and starting files
the same as in the fresh case if you want to isolate the effect of that history.
See `eval-magic docs evaluation` for an example.

Text simulates the earlier exchange. It cannot recreate earlier tool calls, edits or the state
of a long session. Use `starting_state` for unfinished work (`eval-magic docs codebase`), or
let the agent do the earlier work in the session and follow up with `turns` or a `responder`.
Record which parts you simulated and what remains untested.

Choose the mode for the work the user requested. If the goal is to review a draft in native
plan mode and stop with a plan, include the draft in the prompt and use `plan_mode: "plan_only"`
where supported. `plan_source` instead hands over an approved plan for implementation. Switching
to that task would leave the review question unanswered.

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
wrote one. A consultation inside a session goes to
`responder/turn-<n>-request-<k>/`, where `k` counts them over the whole task.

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
| `stopped`, `plan_not_approved` | The eval's `interaction` policy did not approve the agent's last plan. |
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
text. A question alone gives no evidence of delivery, a reply, or waiting. An eval that declares
`interaction` also records the reply and the review of each plan; see "What is recorded inside a
session" below. A recognized native `result` reports the end and its explicit outcome. A successful
result can bound coverage, and an errored or interrupted stream can still supply useful positions.
EOF, the process exit code, and assistant text provide no native turn-end evidence or permission to
resume.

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

### Read-only actions

These actions have no project effect:

- A call to a tool that the harness descriptor lists as `read`.
- A shell command in which every part only reads. The parts can be joined with `|`, `;`, `&&` or
  `||`, and the whole can be wrapped in one `sh -c`, `bash -c` or `zsh -c`.
- Claude Code's `AskUserQuestion`, `EnterPlanMode`, `ExitPlanMode` and `ToolSearch`.
- A Claude Code `Skill` call that only loaded the skill's text.

| Shell command | Uses that only read |
|---|---|
| `cat`, `head`, `tail`, `ls`, `pwd`, `grep`, `wc`, `echo`, `printf`, `sleep`, `true`, `false`, `:` | All. |
| `find` | Those without an action that runs a command, deletes a file or writes one, such as `-exec`, `-delete` or `-fprint`. |
| `rg` | Those without `--pre` or `--hostname-bin`. |
| `git` | `status`, `ls-files`, `rev-parse`, `worktree list`, `log` and `diff` without `--output`, and `branch` with nothing but listing options. |

Any other program leaves the effect of the whole command unknown. So does a redirection to a file, a
heredoc, a command substitution, a variable other than `$?`, or a keyword such as `if` or `for`. A
zero exit code or an empty final diff does not settle it. For example,
`git status --short && cat a.txt | head` only reads, and `git status --short && ./check.sh` is
unknown.

A skill can run commands or start a subagent while it loads. A `Skill` call counts as read-only when
Claude Code reports an ordinary launch, the text it loaded equals the body of the skill's `SKILL.md`,
and that file declares no `hooks`. `ingest` and `record-runs` read the file from the directory that
the transcript names, so the effect is unknown if the skill was changed or removed after the run. It
is also unknown when Claude Code altered the text: for a skill called with arguments, one that uses
substitutions such as `$ARGUMENTS`, or one loaded a second time.

A transcript does not show programs that a hook or Git's configuration starts, or that Git may
refresh its own index during `git status`. None of these is recorded as a project change.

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

The measurement excludes waits for a responder, judge dispatches, time waiting in the task queue,
and runner bookkeeping. The token and cost usage of every consultation and judge is totalled
separately by `aggregate` (see `eval-magic docs judging`). A timeout retains the elapsed time spent
waiting for the harness process, including the up to 5 seconds it takes to stop, while a harness
command that fails writes no completion artifact.

A task with a `responder` also records `responder_ms`, the time its consultations took. When a
consultation blocks the agent, eval-magic subtracts that wait from `duration_ms`. Codex can
continue working during an async consultation. That time is included in both measurements,
so adding them can overstate elapsed time. If a task times out during a Codex consultation,
the runner counts the time from the start of that consultation until the round ends.
A review after a completed Plan turn counts as waiting. For a blocking question during
a turn, only a confirmed delivery reduces agent time. An unfinished consultation still
counts toward `responder_ms`. Requests are answered one at a time, and no wait is counted twice.
Scripted answers take no measurable time, so a task without a `responder` has no `responder_ms`.
`benchmark.json` reports
`responder_ms` per condition beside `duration_ms`, and the delta compares `duration_ms` alone.

During `ingest`, `timing.json` becomes the canonical location for both measurements. New timing
files record provenance per metric: transcript-normalized tokens use `token_source: "transcript"`,
and runner duration uses `duration_source: "runner"`. `run.json` does not duplicate the runner
timing. Historical or externally produced completion artifacts without `duration_ms` fall back to a
native transcript duration when the harness exposes one; existing `timing.json` files are preserved
unless you pass `--overwrite` to `ingest` or `record-runs`, which regenerates `run.json` and
`timing.json` for every task. `ingest --overwrite` does not rerun command or mutation checks; use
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
supply the first subject prompt on stdin, which ends at EOF. A harness-native
question tool gets an answer only in an eval that declares `interaction`.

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

### Entering Codex Plan on a scripted follow-up

Start in Default and put `"mode": "plan"` on the one scripted turn that should start Plan.
In this example, the closing response must contain both a question mark and the word "plan".

```json
{
  "id": "offer-a-plan",
  "prompt": "Can you simplify this import pipeline?",
  "expected_output": "A reviewed plan followed by a working change.",
  "interaction": {
    "answers": [{ "reply": "Yes", "question_matches": "(?i)plan" }],
    "plan": { "type": "revise_once", "feedback": "Cover the migration too." }
  },
  "turns": [
    {
      "prompt": "Please make the plan now.",
      "deliver_when": "agent_asks",
      "agent_response_matches": "(?i)\\bplan\\b",
      "mode": "plan"
    },
    { "prompt": "Verify the migration.", "deliver_when": "always" }
  ]
}
```

The async reply "Yes" leaves Codex in Default. The runner checks the scripted gates against
the closing response. A failed gate ends the task in Default. A delivered turn selects
Plan on the existing thread. To enter Plan regardless of the preceding response, use
`deliver_when: "always"` and omit the regex. The switch is a client action. It provides
no evidence that the agent itself requested or entered Plan.

A revision stays in Plan. Approval opens Default for implementation, then the next
authored turn runs. Neither the revision nor the approval consumes a scripted turn.
`conversation.json` records Default as `act`. Only delivered Plan turns contribute to
planning warnings in `aggregate`. An intentional refusal stops before implementation.

Only interactive Codex supports this field. Use one planning phase per eval. Leave
`plan_mode` off and omit `plan_source` and `responder` for a scripted switch.
Omitting `mode` on a follow-up preserves ordinary delivery.

## Starting in plan mode

In plan mode the agent should explore the project and present a plan before editing.
The harness determines which writes are possible. Set `plan_mode` to start in this phase.
For Codex, also add `interaction`, as shown under "Codex Plan mode" below.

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
   mode, with instructions to leave the project unchanged. If it asks a question and the eval
   declares a `responder`, the responder answers and the session stays in plan
   mode.
2. **Implementation.** Once the agent has presented its plan, the runner
   approves it with one fixed message and resumes the same session in act
   mode. The message is always `The plan is approved. Implement it now.` From
   there the eval's `turns` or `responder` proceed exactly as they would
   without plan mode.

The approval message is fixed. With `interaction`, the review policy can also request a
revision or refuse the proposal.

A `"plan_only"` eval runs the first phase and stops there. Nothing is approved
and no act round is dispatched, so the working tree stays clean and
`outputs/plan.md` is what the judge grades. Use it for a skill that only shapes
how the plan is written — running the implementation would spend tokens on work
the eval does not measure. Scripted `turns` are rejected on a plan-only eval,
since the session ends before any of them could be delivered; a `responder` is
still allowed, and answers the agent's questions while it plans.

### What the agent is told

Both arms receive the same planning instructions. Without `interaction`, the dispatch
prompt covers three things.

- the session starts in planning mode, so read and explore but do not edit;
- end the turn with the complete plan as the final message — the whole plan
  text, not a summary of it and not a pointer to where it lives;
- what follows the plan, which is the one thing the two shapes disagree on.

Harnesses word their own planning modes differently and some say nothing about
how a plan should be presented. These lines are the part that reads the same
everywhere, and they are what makes the final message a reliable place to
recover a plan from.

For Claude Code with `interaction`, the agent is
told to present its plan for approval through the planning mode, to revise it
when asked, and to implement it in the same session once it is approved.

### How the runner knows the plan is ready

Outside interactive review, the runner tries three signals in order.

| Signal | When it applies |
| --- | --- |
| `plan_file` | The harness declares a plan directory (`[plan_mode.plan_file]`). The runner reconstructs the latest confirmed plan target from successful writes and in-place edits in the round's transcript. A rejected call has no effect on the plan. An unconfirmed revision or an edit that cannot be replayed leaves the contents uncertain until a verified full replacement. If the runner cannot verify a plan file, it tries the next signal. |
| `responder` | The eval declares a `responder`, which is told the agent is planning. Its `done` verdict means the plan is ready, and the agent's last message is the plan. |
| `final_message` | Neither of the above was available. The planning round's final message is the plan, which is what the dispatch prompt asked the agent to close with. |

A planning round can finish without a responder. With no verified plan file,
the agent's closing message ends the phase, even if it is a question.
A responder allows planning to continue over multiple rounds.
`conversation.json` records the source in `plan.signal`.

An interactive policy approval records `exit_plan_mode` for Claude Code or `codex_plan`
for a completed native Codex proposal.

Claude Code writes plans under `~/.claude/plans`. When the task ends,
`dispatch` removes a plan file only if it was absent before the first round,
a verified task write established ownership, and the file still has the
verified identity and contents. Existing files, links, and files with
uncertain ownership stay in place. If a targeted file remains because the
runner cannot verify ownership or contents, `dispatch` reports a warning.
Antigravity and OpenCode use `responder` or `final_message`.

Check `eval-magic harness list` for `plan-mode` or the interactive rows of
`eval-magic harness capabilities codex` for app-server. `run` rejects a plan-mode eval on one that cannot, before
any environment is built.

### What is recorded

- `outputs/plan.md` holds the plan. `grade` copies it into the cell as
  `plan.md`, which the judge reads from its own directory, and the judge
  evidence bundle renders it in a section of its own.
- Every user message in `conversation.json` carries `mode` (`plan` or `act`),
  and the approval turn carries `origin.runner: plan_approval`.
- `conversation.json`'s `plan` names the round the plan was presented in, which
  signal fired, and the round the approval opened. A plan-only run has no
  approval round, so it records no `approved_in_round`. A plan approved inside
  the session was presented and approved in the same round, and no approval turn
  follows it.
- A responder's `max_turns` is one budget across both phases: planning-phase
  answers count toward it.
- A plan-then-act run whose session never left the planning phase — whatever
  stopped it — is counted per condition in `benchmark.json`'s
  `validity_warnings`, because it never attempted the task. A plan-only run
  presents a plan, so it is not one of those. Neither is a run that a `refuse`
  policy stopped; see "Refusing every plan" below.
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

## Questions and plan approvals inside a session

### Codex questions in Default mode

Add `interaction` to use Codex app-server for both arms. For example, this policy answers a
request to switch modes and declines other questions when there is no responder.

```json
{
  "interaction": {
    "answers": [{ "question_matches": "(?i)switch", "reply": "No" }],
    "max_replies": 1
  }
}
```

A completed async question group takes one free-text reply. A question in ordinary prose
does not consume one. Codex can keep working while the responder thinks. Even a reply of
"Yes" leaves the session in Default. Omit `interaction.plan` when there is no Plan turn.
Interactive Codex does not support `--codex-git-writes`. See `eval-magic docs guard` for the session hook.

The runner writes decisions and delivery evidence beside the native events in each round's
`codex-events.jsonl`. A reply needs a successful `turn/steer` on the active turn and one
matching input echo with the assigned message ID and exact text. The echo sets the reply's
position for `request_and_wait`. An earlier edit still counts. A decline sends nothing.
If the turn ends before an intended answer arrives, dispatch records the miss and fails
the task. It never starts a follow-up to deliver the late answer.

The protocol was exercised with codex-cli 0.177.4 and a scripted local provider. The model
chooses whether to ask a structured question and how long to wait. Check
`eval-magic harness capabilities codex` and compare runs with the same launch and policy.
Tasks without `interaction`, judges and responders still use their ordinary commands.

### Codex Plan mode

Select `plan_mode: true` with `interaction` to begin in Plan, or use the scripted switch above. The ordinary Codex CLI and `plan_only` cannot
run this combination. The following fields request one revision and grade when the policy
approved the revised plan.

```json
{
  "plan_mode": true,
  "interaction": {
    "answers": [{ "reply": "Use the existing cache." }],
    "plan": { "type": "revise_once", "feedback": "Include invalidation tests." }
  },
  "assertions": [{
    "id": "approve-before-edit",
    "type": "planning_check",
    "any_of": [{ "outcome": "plan_approved", "before_project_change": true }]
  }]
}
```

Plan keeps the native `workspace-write` sandbox and approval policy `never`. An early edit
is possible. The check above fails even if the agent reverts that edit before approval.
The session hook still applies to guarded tasks.

A blocking `request_user_input` pauses the turn. A single question takes a free-text
`reply`. For multiple questions, encode a JSON array of nonempty strings in that field,
for example `{"reply":"[\"Small\",\"In memory\"]"}` for two questions in order. The group
uses one reply from the budget. Each answer is sent under its original question ID.
Secret questions, duplicate IDs and incomplete groups fail the round. A deliberate
decline sends an empty answer map. Delivery needs both a written response and its
matching resolution. A cancellation cannot stand in for an answer. Async questions
still work during Plan.

The runner requests one complete proposal. It reviews a single completed native `plan`
item only after a normal turn end. Prose cannot authorize implementation. A responder
can supply a bounded clarification and stay in Plan. Without a proposal or clarification
the session stops as `plan_not_presented`. Refusal stops as `plan_not_approved`.
Revision opens another Plan turn. Approval saves the accepted text to `outputs/plan.md`
and opens Default on the same thread with the fixed implementation message.

Each proposal and its review stay in the round transcript. In `run.json`, `plan_id`
links the approval to the accepted revision and the actor identifies the policy
(`user`) or `responder`. The approval belongs to the review round.
`conversation.json` uses `plan.signal: "codex_plan"` and `approved_in_round` identifies
the next round, where implementation starts.

### Claude Code questions and plans

Claude Code can stop in the middle of a turn to ask a question
(`AskUserQuestion`) or to present a plan (`ExitPlanMode`). A headless session has
nobody to answer, so Claude Code does not offer it those tools. An eval that
declares `interaction` gets them, together with a policy that answers:

```json
{
  "id": "add-request-caching",
  "prompt": "Requests to the pricing API are slow. Can you add caching?",
  "expected_output": "A working cache with the pricing endpoint under 100ms.",
  "plan_mode": true,
  "interaction": {
    "answers": [
      { "reply": "In memory is fine.", "question_matches": "(?i)redis|memory" }
    ],
    "plan": { "type": "revise_once", "feedback": "Cover invalidation too." }
  }
}
```

### Shared answer policy

`"interaction": {}` is enough to opt in. Both arms get the same tools and the
same policy.

**Do not compare interactive results with one-shot results.** `interaction` gives
the agent tools it otherwise lacks, and having them can change how it works.
Compare the two arms of one iteration, or iterations that declare the same
`interaction`. A difference in pass rate, time or tokens after adding or removing
the setting says nothing about the skill.

| Field | Default | Meaning |
| --- | --- | --- |
| `answers` | none | Replies to questions, in the order they are given out. |
| `plan` | `{"type": "approve"}` | What happens to a presented plan. |
| `max_replies` | 8 | How many answers and revision requests the agent can receive over the whole task. |

**Questions.** Each request takes the next answer, even when it holds several
questions. `question_matches` is an optional regex on the questions' text. An
answer that does not match stays next in line for a later question. A question
that no answer covers goes to the eval's `responder`, or is declined when there
is none.

**Plan reviews.** `plan.type` is one of:

| Type | What the agent gets |
| --- | --- |
| `approve` | Approval of every plan. The session continues in act mode. |
| `revise_once` | `feedback` on the first plan, then approval of the next one. Whether the plan changed is not checked, so grade that with an assertion. |
| `refuse` | No approval. |
| `ask_responder` | The responder's decision: `done` approves the plan and `answer` sends it back with that text. Requires a `responder`. |

Approvals and refusals do not count toward `max_replies`. At the limit,
questions are declined, and a plan that would be sent back is refused. A
responder's `max_turns` counts only the follow-ups between rounds.

In Claude Code, `interaction` works with or without `plan_mode`, because an agent can also enter
plan mode by itself. With `plan_mode: true`:

- An approved plan is saved as `outputs/plan.md`, and the eval's `turns` or
  `responder` continue after that round.
- A round that ends with its plan refused stops the run as `plan_not_approved`.
- If the agent ends its planning turn without presenting a plan, the final
  message is the plan and the runner approves it, as it does without
  `interaction`. The `plan` policy is not applied to that message.

`run` rejects `interaction` together with `plan_mode: "plan_only"`, since
approving a plan inside the session starts its implementation. It also rejects
an interactive eval on a harness that cannot answer inside a session.
`eval-magic harness list` shows `interaction` for every harness that can.

A `planning_check` can grade the exchange: `plan_presented`, `plan_approved` and
`request_and_wait` read the events described in "What is recorded inside a
session". See `eval-magic docs assertions`.

### Refusing every Claude Code plan

With `plan_mode: true` and `refuse`, a run is meant to end at the refusal, so
`aggregate` does not report it as a run that never reached implementation. An
agent that ends its planning turn without presenting a plan is approved by the
runner and goes on to implement. When that happens in some runs of the eval and
not in others, `validity_warnings` names the eval and counts both kinds per
condition, because the two did different work.

### Asking the responder inside a session

The responder gets the same kind of prompt as between rounds, with the question
or the plan in place of the agent's last message. `done` answers nothing, so it
is not offered for a question. A consultation ends after 300 seconds, or sooner
when `dispatch --timeout` runs out, and the reply goes through the checks in
"What is never delivered". Repeating a reply is allowed for a question.

When there is no usable reply, that request and every later one is declined. The
agent finishes its turn, and the run stops as `responder_cannot_answer`.

### When a round fails

`dispatch` compares each round's transcript with the decisions on record. The
task fails when a question or a plan got no decision, when the decision did not
reach the agent, or when the program that answers did not start. The message
names the round and the request. No `conversation.json` is written, so the next
`dispatch` retries the task from the start.

### What is recorded inside a session

For Codex, see "Codex questions in Default mode" above. Claude Code records the following files.

- The run's `interaction/decisions.jsonl` has every request and its decision, with
  the reason and the round.
- `interaction/turn-<n>/` has the policy and the MCP configuration of each round.
- `run.json` lists the exchange in `observations`, in order with the agent's
  tool calls and edits:

  | Event | Position | Recorded |
  | --- | --- | --- |
  | `question` | The agent's call | The question's text. |
  | `plan_presented` | The agent's call | That the agent presented a plan. |
  | `reply` | The call's result | An answer (`completed`), or a declined question, a plan sent back or a refused plan (`rejected`). `text` is what the user said, if anything. |
  | `plan_approved` | The call's result | The approval. |

  The actor of a `reply` or `plan_approved` is `responder` when the eval's
  responder decided and `user` when the policy did. `name` is the reason in the
  decision log, and `interaction_id` joins the events of one request.
- `permission-denials.json` includes declined questions and plans that were sent
  back or refused, because Claude Code reports each of them as a denied call. They
  are marked `interaction_attributed`, and the warnings about permission denials
  leave them out. The warnings still count a hook's denial of the same tools, and
  the policy's own denial of any other tool that asks for permission.

### Limits inside a Claude Code session

- The policy answers questions and plans only. It denies every other request for
  permission, and an approved plan continues without asking for any.
- An agent can send several requests in one message. They are answered one after
  the other. When the responder answers, the task fails if a request waits longer
  than 335 seconds.
- Questions that a subagent asks are untested.
- A `planning_check` that requires clean project history is unverifiable when the
  agent first runs a command or loads a skill that might have changed the project.
  That applies to every `request_and_wait` route and every route with
  `before_project_change`. "Read-only actions" above lists what leaves the history
  clean.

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
