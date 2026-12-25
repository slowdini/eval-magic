# Bring your own harness

> **Audience:** operators adapting eval-magic to an agent CLI that has no built-in descriptor.
> You do not need to write Rust for a baseline harness.

Use this guide when `antigravity`, `claude-code`, `cline`, `codex`, and `opencode` are not the CLI
you need, or when a project must override part of a built-in harness. Normal eval authoring and run
options belong in `eval-magic init --help` and `eval-magic run --help`.

## Scaffold and run a harness

From the project that will use the harness:

```sh
eval-magic harness init cool-custom-harness
eval-magic harness lint .eval-magic/harnesses/cool-custom-harness.toml
eval-magic harness list
eval-magic run --harness cool-custom-harness
```

`harness init` writes two files:

- `.eval-magic/harnesses/cool-custom-harness.toml` is a commented descriptor with only `label`
  enabled, ready for you to declare its runner contract.
- `.eval-magic/harnesses/cool-custom-harness-notes.md` records the source and harness version for
  every value you enable.

The label-only scaffold is not runner-ready until it declares `[dispatch]`, `[transcript]`, and
`[tools]`. Once those are valid, optional omissions have narrower fallbacks: no `skills_dir` forces
`--no-stage` and inlines each `SKILL.md`, while no built-in guard leaves the post-dispatch
`detect-stray-writes` audit as the filesystem safety net. `run` names those tradeoffs.

For a descriptor that should not live in the project, pass it directly:

```sh
eval-magic run --harness-file ./cool-custom-harness.toml
```

Its `label` becomes the default harness for that invocation. Every follow-up command `run`
generates re-emits `--harness-file`. Follow the printed next steps or the commands in
`RUNBOOK.md` to resolve the same descriptor when its layers are unchanged.

## Inspect capture capabilities before dispatch

```sh
eval-magic harness capabilities claude-code
eval-magic --harness-file overlay.toml harness capabilities claude-code
```

The report applies the same descriptor layers as `harness show`, in order from built-in to
user, project, and explicit file. It shows the runner's available modes for the initial and
resumed subject launches. `delivery=file` passes a prompt-file reference. `delivery=text` means
raw stdin on the initial launch or a text argument on resume. `delivery=claude-stream-json`
means one JSON message on stdin. `delivery=unknown` means the report could not identify a
delivery method. Judge and responder commands have their own templates.

Each evidence row gives a support level, its source, and the conditions for using that source.
`direct` requires the listed record. `text-only` can supply request wording. `unavailable`
means the resolved configuration has no supported source for that signal. `unknown` means the
available information cannot establish support. A launch in plan mode establishes the runner's
selection. A transition tool call establishes an attempt. Confirmation requires separate mode
evidence. Tool inventory can report what a session offered.

The recognized Claude Code opt-in configuration uses stdio permission prompts and
`--setting-sources project,local` along with stream-JSON input. A transport-only overlay leaves
tool availability unknown. Hold setting sources constant when
comparing launches. An `unverified launch override` leaves those launch expectations unknown.
The resolved reader still reports direct support for records it can parse.

`interactive initial` and `interactive resume` describe the launches of an eval that declares
`interaction`. They appear when the descriptor supports it (see
[Answer questions inside a session](#answer-questions-inside-a-session)).

This command reads descriptor configuration without running a harness or reading session logs.
`harness lint --probe` is the separate opt-in live check for final-response recovery from the
base template. Use `harness show NAME` to get the resolved descriptor as TOML.

## Descriptor changes after preparation

- `run` resolves the descriptor layers, freezes the descriptor and launch inputs in
  `dispatch.json` alongside the expected capture capabilities, and records the preparation digest
  in `conditions.json`.
- `dispatch` uses the frozen initial, resume, and responder templates. It also uses the
  preparation-time prompt delivery, launch arguments, environment, and transcript parser.
- `ingest` resolves the current parser and tool declarations for transcript parsing and grading.
  It reads prepared evidence and emits judge tasks locally, without launching a harness process.
- `dispatch --judges` uses the frozen judge override or the initial-template fallback
  (`[dispatch].exec_template`).

New run records from `ingest` and `record-runs` include the effective descriptor digest,
transcript filename, primary parser, and any named observation reader or extraction mapping digest. The prepared digest
comes from the original `conditions.json` field and survives acknowledgment of descriptor
drift. To apply a reader repair to a tracked capture with its original transcript filename, use
`ingest --overwrite` or `record-runs --overwrite`. A changed filename requires a fresh dispatch
prepared with that filename. See `eval-magic docs conversations`.

With prepared capabilities present, `ingest` and `record-runs` compare the expected launch
with attributable facts from each round. A warning identifies the task, round, launch phase, and
source. Examples include a missing tool from a complete roster, an unexpected offered tool, an
aborted permission request, a different initial mode, or a gap in expected reader coverage.
An absent roster or an omitted tool in an incomplete roster leaves its availability unknown.
Silence about optional behavior leaves the expectation unchanged. The same recorded differences
appear in the benchmark's validity warnings for the selected run or partial attempt.

`dispatch` and `ingest` warn when the resolved descriptor digest differs from the preparation
digest. After a deliberate edit, pass `--accept-harness-drift` once to record the resolved digest
in `conditions.json` (`harness_descriptor_acknowledged`) and silence the general warning for
that digest. A further edit can trigger the warning again.

When an effective launch template differs, dispatch names its role and the preparation snapshot
field if present. Launch template notices repeat after acknowledgment, even when results are
cached. `--overwrite` reruns selected tasks with the same preparation-time templates. Run
`eval-magic run` to prepare a fresh iteration with changed templates.

## Add a dispatch command first

The runner requires `[dispatch].exec_template` as its base command. By default that command
starts each subject session, and it also backs judge and responder launches without role overrides.

```toml
label = "cool-custom-harness"

[dispatch]
exec_template = '''
cool-cli run --cd <eval-root>{model_arg} \
  "Read the file at <dispatch_prompt_path> and follow its instructions exactly." \
  > <outputs_dir>/cool-events.jsonl'''

[tools]
write = ["file_change"]
patch = []
shell = ["command_execution"]
read = ["file_read"]

[transcript]
events_filename = "cool-events.jsonl"
surfaces_skill_invocation = false

[transcript.extract.final_text]
where = { type = "agent_message" }
field = "text"
```

The runner-ready descriptor has two requirements:

1. Run the agent from the supplied `<eval-root>`. Each condition and repetition owns a private task
   repository there.
2. Capture the native event stream at `<outputs_dir>/<transcript.events_filename>` and declare a
   transcript reader that normalizes a non-empty final response. Use `[transcript.extract]` for a
   flat JSONL stream or a named parser for a supported non-flat shape.

The runner starts the command in its own process group, with stdin, stdout and stderr detached from
the terminal, so the CLI must not prompt there. At the `--timeout` deadline, or when eval-magic is
interrupted, the group gets SIGTERM, then SIGKILL if any of it is left after 5 seconds. A CLI that
runs tools in process groups of their own has to stop them on SIGTERM; the runner cannot reach them.

Every runner-ready descriptor gets dispatch duration without another field. The runner measures
monotonic time inside the harness subprocess and stores it in `conversation.json`; resumed rounds
are summed. `ingest` carries that value into `timing.json` as `duration_source: "runner"`, while
tokens retain their transcript provenance. Native transcript duration is only a fallback for
historical or externally produced completion artifacts that have no runner measurement.

A transcript reader that reports more than a token total can add a `usage` breakdown to
`timing.json`. A declarative descriptor declares `[transcript.extract.usage]`; each figure is
optional, and a figure the stream does not carry stays absent rather than becoming zero. A named
parser reports its own breakdown. Without either, `ingest` records `total_tokens` only. For a
`cool-cli` that ends each turn with a `turn.completed` record carrying its usage:

```toml
[transcript.extract.usage]
where = { type = "turn.completed" }
input_tokens = "usage.input_tokens"
cache_read_tokens = "usage.cached_input_tokens"
output_tokens = "usage.output_tokens"
cost_usd = "usage.cost"
input_includes_cache_read = true
```

Set `input_includes_cache_read` when the stream's input count already contains the cache reads:
each record's input contribution is then the input figure minus the cache-read figure, clamped at
zero, so `input_tokens` counts only uncached input. `total_tokens` keeps each harness's own
definition of a total, so the breakdown is the portable figure.

The `[tools]` table is small but load-bearing beyond the descriptor. Grouping this harness's tool
names under `write`, `patch`, `shell`, and `read` is what lets the stray-write audit classify its
invocations, and what makes a frozen `transcript_check` tool pattern grade the same here as on
every other harness: names sharing a role are portable spellings of one another, so
`shell = ["cool_exec"]` is the whole opt-in. Spell only this harness's own names — cross-listing
another harness's is neither needed nor wanted. A tool left out of every role matches by its
native name alone. Declaring a `shell` tool whose arguments carry the command in `command` or
`CommandLine` also lets the `first_write` and `last_write` ordering checks recognize writes made
through that tool. When the descriptor also declares a deterministic skill signature, the `shell`
and `read` roles pick the tool calls scanned for a best-effort read of the staged `SKILL.md`, so
that check needs no field of its own. See `eval-magic docs judging` and
`eval-magic docs assertions`.

Prove both requirements before a real eval:

```sh
eval-magic harness lint .eval-magic/harnesses/cool-custom-harness.toml --probe
```

The probe renders the real command, asks for confirmation, invokes the harness CLI in a temporary
directory, parses the configured event capture, and checks that the normalized final response is
nonempty. It can spend tokens and use network services. Static lint runs first, and non-interactive
use defaults to no; `--yes` explicitly accepts the dispatch and `--probe-timeout SECONDS` bounds it.

## Map mode, interaction, and turn observations

Append these tables to a descriptor that already declares `transcript.events_filename` and a
primary summary reader. They work with either `transcript.parser` or declarative summary outputs,
including one-shot harnesses with no `[conversation]` or `[plan_mode]` table.

```toml
[[transcript.extract.observations]]
kind = "initial_mode"
where = { type = "init" }
mode = "session.mode"

[[transcript.extract.observations]]
kind = "turn_end"
where = { type = "turn.done" }
turn_id = "turn.id"
outcome = "turn.status"
```

Each mapping emits one observation per matching record. Every entry in `where` must match a
string value exactly. Omitting `where` matches every record. Filters and selectors use dotted
paths through JSON objects, with no empty segments. To filter a nested field, quote its dotted
path in TOML, as in `where = { "session.source" = "native" }`.

| Observation kind | Required selectors |
| --- | --- |
| `initial_mode`, `mode_change` | `mode` |
| `transition_attempt` | `name` |
| `transition_outcome`, `turn_end` | `outcome` |
| `question`, `reply`, `plan_draft`, `plan_revision` | `text` |
| `plan_approved` | `actor` and `outcome`, which must select `approved` |
| `project_change` | `scope` and `outcome` |
| `acknowledgment`, `wait`, `plan_presented` | None |

Optional selectors can supply `mode`, `actor`, `phase`, `outcome`, `name`, `text`, `scope`,
`timestamp`, `source_id`, `session_id`, `turn_id`, `call_id`, `interaction_id`, and `plan_id`.
Selectors read values from the record. IDs accept nonempty strings or integers. Timestamps
accept nonempty strings or numbers. Other fields require nonempty strings. `actor` accepts
`agent`, `harness`, `user`, `runner`, `responder`, or `unknown`. `scope` accepts `project`,
`plan`, `other`, or `unknown`. `outcome` accepts `succeeded`, `failed`, `denied`, `unknown`,
`approved`, `rejected`, `completed`, or `interrupted`.

A matching record with a missing or invalid selector value leaves a coverage gap for that kind
from that transcript line. Other valid observations remain available. With `turn_end` configured,
stream coverage needs a terminal outcome of `completed` or `succeeded` at or after the last
observed event. Mode reports default to actor `harness` and leave the initiator unknown.
Other omitted actors default to `unknown`.
A tool name can identify a transition attempt. Acknowledgments record delivery. Plan text carries
no verified local path or cleanup authority.

For a `planning_check` to credit a mapped agent attempt, select both the target `mode` and
the attempt's `actor`. To confirm agent entry through flat mappings, also select the same
`call_id` on the attempt and its later `mode_change`, within the same round. A mode report's
`actor` identifies its reporter. Named readers can separately supply the known initiator.
Select draft or revision text from records that report a completed write. Keep plan
presentation and affirmative approval in their own mappings. For bounded checks, supply
ordered project effects. A `request_and_wait` route needs an attributed question or
explicitly allowed assistant prose, and either a normal `turn_end` or an explicit `reply`.
The reply needs the `actor` `user` or `responder`, the `outcome` `completed`, `approved` or
`rejected`, and the matching question's `interaction_id`.

An `initial_mode` mapping can also select switch control from the launch report:

```toml
[[transcript.extract.observations]]
kind = "initial_mode"
where = { type = "launch" }
mode = "launch.mode"
switch_control = "launch.switch_control"
```

The dotted `switch_control` selector is valid only on `initial_mode`. It accepts
`agent`, `user_only`, or `unknown` as a distinct claim about the current round.
Missing, invalid, conflicting, or contradicted reports leave control unresolved.
Preflight warns when eligibility for `when: "user_switch_only"` depends on that runtime
report. See `eval-magic docs assertions`.

Use one mapping per kind. An overlay that supplies the array replaces the inherited mappings
as a whole. Run `eval-magic harness lint` to validate the effective descriptor. A descriptor layer
that declares `[transcript]` must include `events_filename`.

For a compatible Codex CLI JSONL stream, select `observation_reader = "codex-items"` in
`[transcript]`. This reader owns `assistant_message`, `tool_call`, `tool_result`, and
`turn_end`. The built-in Codex descriptor selects it explicitly. See
`eval-magic docs conversations` for the evidence it can capture.

### Read a filtered Codex app-server capture

For a harness that writes the runner’s single-turn app-server format, set
`parser = "codex-app-server"` under `[transcript]`. Omit `observation_reader`. The
parser reads a `thread/started` header with the attempt ID and round, followed by
notifications for one thread and turn. It cannot read raw RPC traffic, saved thread
history or `codex exec --json`. Selecting a parser only changes how existing files are read.

Completed async questions, blocking requests, proposed plans, tool starts and outcomes
retain their JSONL positions. A sleep records the requested duration. A resolution
alone proves neither a reply nor an acknowledgment. A missing or interrupted turn end
leaves a gap. For resumed threads use `token_usage_aggregation = "last"` in
`[conversation]` to count cumulative usage once.

## Observe correlated Claude events

A descriptor with a Claude stream-json capture can select the passive reader alongside either
primary summary tier, including for a one-shot harness. Add `observation_reader` in the existing
`[transcript]` table. The built-in Claude Code descriptor enables it explicitly.

```toml
[transcript]
events_filename = "claude-events.jsonl"
parser = "claude-stream-json"
observation_reader = "claude-stream-json"

[[transcript.extract.observations]]
kind = "wait"
where = { type = "waiting_for_input" }
```

The example's flat mapping assumes the stream also emits a `waiting_for_input` record.
The named reader owns `initial_mode`, `mode_change`, `transition_attempt`,
`transition_outcome`, `question`, and `turn_end`. It correlates native calls and results in
the same round and session. A recognized `system/init` reports the starting permission mode.
A `system/status` can confirm a change from a previously observed mode. A successful tool
result reports its own outcome, and attribution of a confirmed change requires a unique
compatible call and result. The reader records structured `AskUserQuestion` requests and
explicit terminal results. See `eval-magic docs conversations` for coverage and ordering.
With a declared plan directory and attributable runner replay metadata, this reader also owns
`plan_draft` and `plan_revision`. See `eval-magic docs conversations` for draft artifacts.
The passive reader can run without `[conversation]` or `[plan_mode]`.

`eval-magic harness lint` rejects unknown reader names and conflicts between named and flat
owners. This includes a mapping that conflicts with an inherited reader. Supplying a new flat
mapping array replaces the inherited array as a whole. Inherited named reader selection remains
in effect.

## Deliver the first subject prompt on stdin

Add `[dispatch.initial_subject]` to a descriptor or overlay to send the prepared
`dispatch_prompt_path` as input to a fresh subject session. `stdin = "text"` delivers the exact file
bytes. `stdin = "claude-stream-json"` requires valid UTF-8 and sends one JSON line ending in LF with
`{"type":"user","message":{"role":"user","content":"<exact prompt text>"}}`. The supplied input
ends at EOF, and the original prompt file is retained.

For Claude Code, this overlay selects the stream-JSON transport and keeps the built-in model and
mode slots and separate capture streams.

```toml
label = "claude-code"

[dispatch.initial_subject]
stdin = "claude-stream-json"
exec_template = """
cd <eval-root> && exec claude -p --input-format stream-json \
  --output-format stream-json --verbose{mode_args}{model_arg} \
  > <outputs_dir>/claude-events.jsonl \
  2> <outputs_dir>/claude-stderr.log
"""
```

Use `eval-magic dispatch` with the prepared iteration. The alternate command runs from the task
environment and inherits the usual dispatch environment. Have the harness read its stdin directly.
Capture the configured event stream and the stderr log separately under `<outputs_dir>`. Keep the
base command's `{model_arg}` and `{guard_args}` slots where present, and use `{mode_args}` when
`[plan_mode]` is configured. Static `eval-magic harness lint` checks the descriptor and required slots.
The optional live probe exercises the base command. Offline fixtures verify byte delivery and the
Claude envelope. The overlay selects prompt transport and inherits the built-in tool settings.

The base command remains required for role fallback and the probe. Judges and responders use their
role commands or the base fallback. Follow-up and plan-approval turns use the native resume command.
`--codex-git-writes` requires stock launch settings, including file-reference delivery.

### Let Claude Code request plan mode

Use the stdio permission protocol to make `EnterPlanMode` available on Claude Code
versions that support this launch. This overlay sends one user message and closes stdin.
It disallows the listed tools that would ask the host to answer on stdin.

```toml
label = "claude-code"

[dispatch.initial_subject]
stdin = "claude-stream-json"
exec_template = '''
cd <eval-root> && exec claude -p --setting-sources project,local --input-format stream-json --output-format stream-json --verbose \
  --permission-prompt-tool stdio --disallowed-tools ExitPlanMode AskUserQuestion SendToProject SendToProjectContext{mode_args}{model_arg} \
  > <outputs_dir>/claude-events.jsonl \
  2> <outputs_dir>/claude-stderr.log'''
```

Claude reports the offered tools in `system/init` when the roster is available. Check the
roster on the version you run. A tool that still makes a host request can fail with
`Tool permission request failed: AbortError: Stream closed`. The raw diagnostic is retained
in its capture. This single-message launch cannot answer permission requests. To let the agent
ask questions and present plans, use the eval-side `interaction` setting instead of this overlay.

The `--setting-sources project,local` flag changes which settings Claude loads compared
with the transport-only example. Hold settings constant across conditions to measure the
effect of prompt delivery or tool exposure.

This overlay applies to the initial subject only. Judges and responders use their role templates.
Subsequent subject turns use the base descriptor's native resume command. Run
`eval-magic harness lint <overlay.toml>` to validate the overlay without launching Claude.

## Answer questions inside a session

An eval that declares `interaction` needs a program that answers the agent while its session
runs. The built-in Codex descriptor declares `host = "codex-app-server"` under
`[interaction]` with no launch arguments. This host uses the built-in subject profile only.
The initial and resume templates can both add `--disable plugins` immediately after `codex`.
Other custom subject commands cannot run interactive Codex tasks. Role templates for judges
and responders are independent.

For Claude Code, declare the host and its connection arguments together.

```toml
[interaction]
host = "claude-permission-tool"
launch_args = " --mcp-config <interaction_config> --permission-prompt-tool mcp__eval-magic__decide --allow-dangerously-skip-permissions"
```

`claude-permission-tool` serves Claude Code's `--permission-prompt-tool`, so the
table is for descriptors that start Claude Code. For each round of an interactive eval, eval-magic
writes an MCP configuration, puts its path in place of `<interaction_config>`, and puts the
arguments in the template's `{interaction_args}` slot. The slot is empty for every other eval, and
judges and responders never get it.

`run` accepts an interactive Claude Code eval when all of these hold:

- The first-round template and `[conversation].resume_exec_template` have the `{interaction_args}`
  slot. An overlay that replaces either template has to keep it.
- `[plan_mode].act_args` names a `--permission-mode`. A session continues in that mode once its plan
  is approved.

Keep another flag after `<interaction_config>`. `--mcp-config` takes every value up to the next
flag, so it would take the prompt as well. `--allow-dangerously-skip-permissions` lets a session
that started in plan mode switch to `bypassPermissions`.

The eval side is in `eval-magic docs conversations`.

## Give judges and responders their own command

By default, eval agents, judges and responders all use `exec_template`. A judge or responder
reads `prompt.txt` and writes `verdict.json` beside it. Both run without the write guard.
Use a role template to limit their tools or drop their skill inventory while leaving the
eval agent's command unchanged.

Two optional `[dispatch]` fields give a role its own command:

| Field | Used by | When absent |
|---|---|---|
| `judge_exec_template` | `eval-magic dispatch --judges`, once per judge task | the judge runs `exec_template` |
| `responder_exec_template` | every responder consultation | the consultation runs `exec_template` |

A harness that declares neither behaves as if the fields did not exist. A role template fills the
same `{model_arg}` slot as `exec_template` and is wrapped the same way, so `[dispatch.env]` and the
git environment reach the process.

```toml
[dispatch]
exec_template = '''
cool-cli run --cd <eval-root>{model_arg} \
  "Read the file at <dispatch_prompt_path> and follow its instructions exactly." \
  > <outputs_dir>/cool-events.jsonl'''
judge_exec_template = '''
cool-cli run --cd <eval-root>{model_arg} --only-tools read,write \
  "Read the file at <dispatch_prompt_path> and follow its instructions exactly." \
  > <outputs_dir>/cool-events.jsonl'''
```

The placeholders bind per role:

| Placeholder | Judge | Responder |
|---|---|---|
| `<eval-root>` | the judge's own working directory, holding the prompt copy and the task's files | a fresh directory under `<workspace>/.responders/<scope>/` holding only `prompt.txt` |
| `<dispatch_prompt_path>` | `prompt.txt` in that directory, a copy of the prompt `grade` wrote | `prompt.txt` in the consultation's working directory |
| `<outputs_dir>` | a per-verdict capture directory: the verdict path without `.json` | the consultation's capture directory, `responder/turn-N/` or `responder/turn-N-request-K/` in the run |

Both processes start in their own `<eval-root>`. Write the verdict to `verdict.json` there.
Use `<outputs_dir>` for harness logs and keep that path out of the model's prompt because it
points into the iteration. When the process ends, eval-magic copies the verdict back to the
iteration and removes the working directory. See "What a judge can read" in
`eval-magic docs judging` and "What the responder is shown" in `eval-magic docs conversations`.

The rules, all checked when the descriptor loads:

- Write the event stream to `<outputs_dir>/<events_filename>`, as `exec_template` does.
- Reference `<eval-root>`, `<dispatch_prompt_path>`, and `<outputs_dir>`.
- Do not reference `{guard_args}`. Judges and responders never run guarded.
- `{mode_args}` is optional. A template that omits it owns its permission flags; one that includes
  it receives `[plan_mode].act_args`, which requires a `[plan_mode]` table.
- A role template requires `exec_template`: it overrides an agent command, and a descriptor with no
  agent command is not runner-ready.

Descriptor layers merge by key, so a project layer can add either field to a built-in harness. A
layer that changes `exec_template` leaves explicit role overrides in place. See
[Descriptor changes after preparation](#descriptor-changes-after-preparation) for which template
each command uses.

Check a role template by running its role after a real eval round. `eval-magic dispatch --judges
--only <eval-id>` after `ingest` runs the judges for one eval, and a template that cannot write its
verdict leaves `N/M verdicts present` and a nonzero exit. `harness lint --probe` renders
`exec_template` only. Take the narrowing flags from the harness's own `--help`, and confirm that
`verdict.json` is still written with them.

## Choose a staged identifier

The default `[staging]` template is `{prefix}{skill_name}`. A `slug_template` must start
with `{prefix}` and contain `{skill_name}`. The prefix expands to `local-`. Update any
`stage_name_pattern` tied to the previous prefix and check it with `eval-magic harness lint`.

A custom template such as `{prefix}{iteration}-{condition}__{skill_name}` still works. It
exposes the iteration number and the condition's blind key (`c` and eight lowercase hex digits)
in the identifier. Omit both fields to keep names stable between arms. The
`slug_capability = "opencode"` alternative normalizes and shortens names as described in
`eval-magic docs isolation`. Choose either a template or a capability.

## Use the generated field reference

The scaffold is the installed field reference:

```sh
eval-magic harness init example --stdout
```

It explains dispatch templates, environment defaults, transcript ingest, conversations, staging,
model selection, tool vocabularies, and shadow preflight beside the fields themselves. Use these
commands while filling it in:

- `eval-magic harness show antigravity` shows a descriptor backed by `antigravity-stream-json`,
  `[transcript.skill_read]` (exact staged `SKILL.md` read-tool evidence), `antigravity-skills`,
  and a custom `guard.hooks_key`.
- `eval-magic harness show claude-code` shows a descriptor backed by a named transcript parser.
- `eval-magic harness show codex` shows declarative extraction for a flat JSONL stream.
- `eval-magic harness show <name>` shows the result after descriptor layers merge.
- `eval-magic harness lint <name-or-file>` validates schema rules and cross-field contracts.
- `eval-magic harness list` shows the source layers and enhancements for every resolved harness.

The scaffold and resolved descriptor output are the installed references. Repository contributors
can trace the underlying schema and adapter contracts from `docs/developer_overview.md` in a source
checkout.

When a harness discovers project skills from more than its native staging directory, declare the
extra roots beside `skills_dir`:

```toml
skills_dir = ".cool/skills"
additional_project_skill_dirs = [".claude/skills", ".agents/skills"]
config_dirs = [".cool", ".claude", ".agents"]
```

`skills_dir` is the only staging destination. The additional roots participate in sourced-codebase
shadow detection and `codebase.exclude_skill_sources`; eval-magic never stages into them. Every
path must be normalized, `/`-separated, and relative to the task repository. Its first segment must
also appear in `config_dirs`, keeping discovery, sibling filtering, and task-repository baselining
on one descriptor surface.

`skills_dir` and the file your `[guard]` section stages (`hooks_file`, or `plugin_file` for a
plugin engine) are also what `run` hides from a sourced codebase's own linters and formatters, by
writing them into the project's ignore files. Declaring them correctly is all a descriptor has to
do; see `eval-magic docs codebase`.

## Layer descriptors by field

Descriptors load in this order:

1. Embedded built-ins.
2. User-global files under `$EVAL_MAGIC_CONFIG_DIR/harnesses/`, otherwise
   `$XDG_CONFIG_HOME/eval-magic/harnesses/` or `~/.config/eval-magic/harnesses/`.
3. Project files under `<cwd>/.eval-magic/harnesses/`.
4. The file named by `--harness-file`.

A later descriptor with the same `label` overrides individual fields; tables merge by key, while
scalars and arrays replace the earlier value. A different label registers another harness. For
example, a project can override one built-in model flag without copying the rest of its descriptor:

```toml
label = "claude-code"

[model]
flag = "--model-x"
```

`harness show claude-code` prints the resolved descriptor and its contributing layers. A layer can
replace a value but cannot delete an inherited table. When copying a guarded built-in into a user
layer, remove `[guard]` and `run.supports_guard`; user-supplied descriptors cannot declare guard
support because a malformed guard can fail open.

Discovered files that fail to load are skipped with a warning so they do not brick unrelated CLI
commands. An invalid `--harness-file` is fatal because the invocation selected it explicitly.

## Verify instead of guessing

Every enabled flag, filename, event shape, and environment behavior must come from the harness's
documentation or output you observed. Record the value, evidence, and harness version in the notes
file. Do not copy a capability from another harness because its events look similar.

Use this sequence:

1. Run `harness lint` after each descriptor edit.
2. Run `harness lint --probe` after adding or changing the dispatch template.
3. Run a small eval through `run`, dispatch, `ingest`, and `finalize`.
4. Confirm that every declared enhancement was exercised by the smoke run.

Multi-turn evals — scripted `turns` and `responder` alike — require
`[conversation].resume_exec_template` plus transcript extraction of ordered assistant messages and
the native session ID. There is no fresh-session fallback: `run` rejects the case when the harness
cannot preserve the conversation. The responder itself needs nothing further from a descriptor; it
reads the agent's message out of the transcript and consults its own model through `exec_template`,
or `responder_exec_template` when declared, so it works on any harness that can resume. See
`eval-magic docs conversations`.

A harness with a native read-only planning mode declares `[plan_mode]`: `plan_args` and
`act_args` fill a `{mode_args}` slot in both dispatch templates, and `[plan_mode.plan_file]` names
the file the harness writes its plan to, when it writes one. Omitting `plan_file` costs nothing —
the planning round's final message is then the plan, because eval-magic's own dispatch prompt asks
every planning round to close with it. Verify each value the way you verify a resume: one headless
turn dispatched with the planning arguments must refuse an edit, and the same session resumed with
the act arguments must make it. `eval-magic harness show claude-code` is a worked descriptor; the
eval side is in `eval-magic docs conversations`.

When a shadow preflight reports a live copy, isolate every initial and resumed eval-agent dispatch
before setting `isolates_live_sources = true`. The per-harness remedies and verification procedure
are in `eval-magic docs isolation`.

## Upstreaming your descriptor

A proven local descriptor can become a built-in. Descriptor data may declare command templates,
environment defaults, model flags, staging rules, tools, declarative transcript extraction, and
references to named capabilities that already exist. A new transcript reader, denial reader, slug
algorithm, shadow scan, or guard mechanism is a separate code contribution.

Open a data-only contribution with the
[harness descriptor PR template](https://github.com/slowdini/eval-magic/blob/dev/.github/PULL_REQUEST_TEMPLATE/harness-descriptor.md).
It contains:

1. `harnesses/<label>.toml` with the proven descriptor.
2. The mechanical registration in `src/adapters/descriptor.rs`.
3. `docs/<label>-notes.md` with evidence for every enabled value.

Attach clean lint output, the harness version, and an end-to-end smoke-eval result.
`eval-magic harness list` summarizes the enhancements declared by each registered descriptor.
`eval-magic harness capabilities NAME` reports subject launches and available evidence.
