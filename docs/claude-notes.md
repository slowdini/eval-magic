# Claude Code — harness implementation notes

> **Audience:** developers working on eval-magic's Claude Code support. Runtime usage lives in the
> README, `--help`, and the generated `RUNBOOK.md`; the enhancement model is in
> [progressive-enhancements.md](progressive-enhancements.md).

## Code map

The declarative half (label, dirs, phrases, command templates, banner) is the descriptor file
`harnesses/claude-code.toml`; `src/adapters/claude_code/` keeps only the code capabilities the
descriptor references:

| File | What's in it |
|------|--------------|
| `harnesses/claude-code.toml` | the descriptor — every declarative value + capability references |
| `stream_json.rs` | `claude-stream-json` summary/denial reader + surface compatibility reference |
| `transcript.rs` | JSONL record shapes + shared tool-call extractors |
| `plugin_shadow.rs` | plugin-shadow detection + isolation banner (`claude-plugins`) |
| `skill_load.rs` | whether a `Skill` call did anything besides loading text |
| `permission_host.rs` | the hidden `permission-host` MCP server; its policy and log are in `permission_host/` |

The write guard has no per-harness code: the descriptor's `[guard]` block (hook file, matcher,
hook-entry and `hookSpecificOutput` verdict templates) is rendered by the generic engine in
`src/adapters/guard.rs`; the hidden `guard` subcommand is its frozen hook entry-point alias.

## Dispatch quirks (all forced by the `claude` CLI)

- `--output-format stream-json` **requires `--verbose`** in `-p` mode.
- There is **no `--cd` flag**: every dispatch must run from its env dir (`cd <eval-root> &&`).
  Staged-skill discovery is cwd-relative, so getting this wrong makes the `with_skill` arm behave
  like `without_skill`.
- There is **no `--output-last-message`**: the final message is recovered from the stream-json
  `result` event rather than a file.
- `</dev/null` detaches stdin so a permission prompt can't block on a TTY and piped task data
  can't become extra prompt context.
- Act-mode dispatches use **`--permission-mode bypassPermissions`**, not `acceptEdits`; the
  planning phase of a `plan_mode` eval uses `--permission-mode plan`. See below.
- Scripted follow-ups use `claude -p --resume <SESSION_ID>` from the same env; the initial
  `system.session_id` supplies the id. Verified against `claude --help` on 2026-07-24.
- The Bash tool runs each command in a **process group of its own**, so a signal to the dispatch's
  group does not reach it. `claude` stops those commands itself on SIGTERM, in about 0.6 s, and
  SIGKILL would orphan them. `src/core/process_group.rs` therefore sends SIGTERM first. Verified on
  `claude` 2.1.354 on 2026-12-22, at a `--timeout` deadline and on Ctrl-C.

## Lean judge and responder dispatch

A judge or responder reads one prompt file and writes one file, yet `exec_template` gives it the
full agent session: every built-in tool, the skill inventory, every configured MCP server, and
`--permission-mode bypassPermissions`. The descriptor's `judge_exec_template` and
`responder_exec_template` differ from `exec_template` by one line and keep the `{mode_args}` slot,
because `Write` needs the act-mode permission flag under a detached stdin:

```sh
--tools=Read,Write --disable-slash-commands --strict-mcp-config
```

- `--tools` is variadic, so it is written with `=` and followed by another flag, never by the
  prompt.
- `--tools=Read,Write` alone leaves MCP tools in the session: its `init` event listed 109 tools
  on `claude` 2.1.337. `--strict-mcp-config` with no `--mcp-config` loads no MCP server.
  `ENABLE_CLAUDEAI_MCP_SERVERS=false` removes only claude.ai connectors.
- No other flag changed: the system prompt, session persistence, setting sources, and `--bare`
  are untouched, because replacing what a judge is told about itself risks shifting verdicts.

Verified on `claude` 2.1.339 on 2026-12-08 with `--model haiku`. Counts describe the machine the
run used.

**Stage 1** runs one responder-shaped prompt (read a prompt file, write one JSON file) from a plain
directory with the exact flag layout above.

| Check | Result |
|---|---|
| (a) exit status 0 | pass: 0 |
| (b) verdict file written, parses, `verdict` is `done` | pass |
| (c) `init.tools` lists exactly `Read` and `Write`, no `mcp__` tool | pass: 2 entries, 0 MCP tools |
| (d) `init.skills` lists 0 entries | pass: 0 |
| (e) `result.is_error` false, non-empty `result.text` | pass |
| (f) stderr has no unknown-option or missing-prompt error | pass: empty |

**Stage 2** runs a two-condition campaign through `run`, `dispatch`, and `ingest`, then
`dispatch --judges` twice over the same two judge prompts: A with the judge on `exec_template`, B
with the lean command frozen into the iteration's `dispatch.json`. B ran only after deleting A's
verdicts.

| Check | Result |
|---|---|
| (g) B printed `2/2 verdicts present`, exit 0 | pass |
| (h) A and B verdicts parse and share the boolean `passed` | pass: `true` for both tasks in both runs |
| (i) each B capture: `is_error` false, non-empty text, tools exactly `Read` and `Write`, 0 skills | pass |
| (j) summed tokens of B at most 75% of A | pass: 54,963 against 333,586, ratio 0.165 |

| `init` event count | A (`exec_template`) | B (lean) |
|---|---|---|
| tools | 311 | 2 |
| of which MCP tools | 277 | 0 |
| MCP servers | 4 | 0 |
| skills | 85 | 0 |
| slash commands | 124 | 0 |

Cost: stage 1 $0.0016 for one call; stage 2 $0.0181 for the two eval agents, $0.0151 for variant A,
and $0.0037 for variant B.

Two prompts, both passing, show that the flags leave a judge able to read its prompt and write its
verdict; they do not measure verdict drift across a rubric set. The responder template is verified
by stage 1 only, a hand-written responder-shaped prompt, because the two templates are the same
text.

## Permission mode

Every act-mode dispatch — eval agent and judge alike — carries `--permission-mode
bypassPermissions` through the descriptor's `[plan_mode].act_args`. The
obvious alternative, `acceptEdits`, is wrong here: it auto-approves *file edits* but **not Bash**,
and because the command detaches stdin (`</dev/null`) there is nobody to approve, so anything not
trivially safe is auto-denied. Measured on a real dispatch, `ls`/`grep`/`find` ran while
`bun run repro.ts`, `node -e '…'` and even `bun --version` came back "This command requires
approval".

That failure is invisible: nothing errors, no warning is emitted, and the run grades normally.
For any skill whose behavior involves *running* things — reproducing a bug, running a test suite,
verifying a fix — both arms silently degrade to static reasoning, and a `transcript_check` can
still pass on an attempt that never executed, because the tool call is recorded whether or not it
was permitted. This is the same posture the other built-ins already take: Codex dispatches with
`--ask-for-approval never --sandbox workspace-write`, OpenCode with `--auto`.

**The write guard, not the permission mode, is the boundary.** The `PreToolUse` hook still fires
under `bypassPermissions` and its deny verdicts are still enforced; `--guard`'s own help describes
the guard as a backstop for exactly this case, "when the isolated session runs with relaxed
permissions". With `--no-guard` there is no enforcement boundary at all — that is the trade the
flag makes.

`bypassPermissions` is refused in some environments (running as root, or when managed settings
disable it). Override the mode for those hosts with a `--harness-file` descriptor that sets
`[plan_mode].act_args` (and `plan_args`); the templates keep their `{mode_args}` slot, and
field-level merge means nothing else has to be restated. An overlay that retunes a template itself
must keep the slot, or validation rejects it.

## Plan mode

Verified against `claude` **2.1.259** on 2026-09-02, headless (`-p`, stdin detached), against a
scratch repository with one bug:

- `--permission-mode plan` starts the session read-only; the `system`/`init` event reports
  `permissionMode: plan`.
- **`ExitPlanMode` is disabled headless**, so it cannot be the signal. It is absent from the `init`
  tool list, `ToolSearch` does not find it, and an agent that called it anyway got
  `Error: No such tool available: ExitPlanMode. ExitPlanMode is disabled for this session, in
  subagents as well as here.` `AskUserQuestion` is absent the same way, so questions arrive as
  text — which is what the responder answers. Passing `--permission-prompt-tool` makes both
  available (see "Permission host").
- Claude Code presents plans by writing to `~/.claude/plans/<slug>.md` and closing the turn with
  the plan. The reader matches `tool_result` to the invocation by native ID. An unambiguous
  result with `is_error: false` or an omitted flag verifies success. A true flag or
  `<tool_use_error>` marks failure. Missing, malformed, and ambiguous results leave the
  outcome uncertain. Successful `Edit` and `MultiEdit` calls replay onto verified bytes
  using Claude's matching rules. A rejected revision leaves the existing bytes intact.
  An unconfirmed revision leaves the latest contents uncertain until a verified full
  replacement. When no verified file is available, the runner consults the configured
  responder or uses the closing message.
- An agent that tries to edit while planning is refused with `Cannot write to <path> while in plan
  mode.`, and the refusal reaches the terminal `result` event's `permission_denials` like any
  other. That is the mode working, so `record-runs` attributes a write refused in a planning round
  to plan mode and leaves it out of the count `aggregate` warns on (see "Permission denials").
- Resuming with `claude -p --resume <id> --permission-mode bypassPermissions` reports
  `permissionMode: bypassPermissions` in `init`, keeps the same `session_id`, and edits succeed:
  the session leaves plan mode. The Claude Code documentation states the converse — a `-p --resume`
  stays in plan mode only when `--permission-prompt-tool` is passed and no `--permission-mode` is.
- The operator and all concurrent tasks share `~/.claude/plans`. The write guard and stray-write
  audit allow that root. `outputs/plan.md` comes from the task's transcript, and `grade` copies it
  into the cell for the judge. Cleanup requires a full task write to a path known to be absent
  before launch. Tracking starts before round 1 even on act-start tasks. A resumed round can
  establish ownership only when it identifies the expected session. At deletion, the file
  must still have the same identity and verified bytes. Linked, replaced, pre-existing, and
  uncertain paths stay in place. Draft replay can preserve verified task-written bytes from a
  pre-existing file while leaving that host file untouched. An uncertain later revision
  withholds the current draft and retains verified historical observations.
- **Plan mode refuses writes into the task environment**, which is why the plan artifact cannot be
  a file eval-magic asks the agent to write there. The harness-neutral half of the contract is the
  agent's final message: `src/cli/run/plan_prompt.rs` asks every planning round to close with its
  complete plan, and that is the `final_message` signal a harness without a plan file falls back
  to. A verified Claude Code plan file takes priority over the fallback.
- **`--append-system-prompt` is deliberately not used** to steer where the plan is written. No
  command-line flag relocates `~/.claude/plans`; Claude Code's `plansDirectory` setting does, and
  eval-magic does not set it. A harness-specific instruction would give Claude Code a contract
  no other harness could honor.

The default headless launch of Claude Code **2.1.346** did not offer `EnterPlanMode`.
The stdio permission protocol offered it for the one-message stream-JSON launch described in
`eval-magic docs byoh`. The overlay closes stdin and disallows `ExitPlanMode`,
`AskUserQuestion`, `SendToProject` and `SendToProjectContext`. An unexpected host request
can fail with `Tool permission request failed: AbortError: Stream closed`. Tool availability
depends on the actual launch and CLI release. Judge, responder, and resume behavior follow
their existing templates.

The native reader keeps init permission mode, tool attempt, tool outcome, status and native
terminal result as separate evidence. A successful `EnterPlanMode` outcome can be linked
to a compatible `permissionMode: plan` status even when the status arrives first. An offered
tool or a successful result alone supplies no confirmed change.

Relaxing the default closes the common case, not the class — a deny rule, a managed setting, or an
operator-overridden mode still refuses calls — so refusals are detected and reported rather than
assumed away (see "Permission denials" below).

## Permission host

`eval-magic permission-host --policy <FILE> --log <FILE>` is a hidden MCP server that answers the
questions and plan approvals a headless session cannot. Each round of an eval that declares
`interaction` starts one, through the descriptor's `[interaction].launch_args`. No other command
carries those arguments. The eval side is `docs/guides/conversations.md` → "Questions and plan
approvals inside a session".

The runner (`src/cli/run/conversation/interaction.rs`) writes these files in the run's directory in
the iteration, outside the agent's environment, and starts over when a task is retried:

| File | Content |
|---|---|
| `interaction/decisions.jsonl` | One log for all rounds. |
| `interaction/turn-<n>/policy.json` | The eval's `interaction`, the act mode, the round number and, when the eval has a responder, what consulting it takes (`HostPolicy`). |
| `interaction/turn-<n>/mcp.json` | The server entry: this `eval-magic` binary with `--policy` and `--log`, and a `timeout`. |

- **Answers go out in order**, one per `AskUserQuestion` request even when it holds several
  questions. `question_matches` runs against all of their text. A mismatch keeps the answer for a
  later question.
- **`max_replies` counts answers and revision requests**, not approvals or refusals. When it blocks
  a revision, the plan is refused: `revise_once` never approves a plan it has not sent back.
- **`revise_once` does not check that the plan changed.** It approves the next plan presented, so
  whether the agent followed the feedback is for the eval to grade.
- **Every other tool is denied**, as is a request with no `tool_use_id`, no question or plan text,
  or an ID that already has a decision.

### Responder

The host consults the eval's responder itself (`conversation/host_responder.rs`), with the prompt,
checks and time limit of a consultation between rounds. It handles one request at a time. The host
runs in the harness's process group and stops its own children on SIGTERM, so a `dispatch` timeout
reaches the responder too.

The host inherits the environment of the session that started it, including the `CLAUDE*` variables
Claude Code sets for its children. The consultation unsets the ones the runner did not have, so that
it does not depend on whether it happens inside a session.

### Decision log

Each request appends a `request` line and then a `decision` line, joined by `tool_use_id`, both with
the round. The decision has the `behavior`, a `reason` (`DecisionReason` in
`permission_host/policy.rs`), the text the agent received and, after a consultation, its capture
directory. A request keeps its whole `input` for questions and plans only; other tools keep just
their input keys, as the guard's denial log does.

The log is the host's only state. `claude` starts the host again when it exits mid-session, so the
host rebuilds its counts from the log, and a restart cannot reuse an answer or ask for a second
revision. The decision is written before the reply. If the log cannot be written or read back, the
host exits nonzero without replying.

### Round check

**A session whose host failed still ends in `success`** with exit 0 and an empty
`permission_denials`, so `permission_host/audit.rs` compares each finished round's transcript with
the log. What `claude` 2.1.354 does in each case:

| Failure | Trace |
|---|---|
| The host cannot start | `init` lists the server as `failed`, and `claude` exits 1 at the first question or plan. |
| The host dies during a request | Tool result `<tool_use_error>Error calling tool (AskUserQuestion): Connection closed`. |
| The host hangs | The same prefix with `timed out after <N>s` or `sent no response or progress for <N>s`, once the server entry's `timeout` has passed. |

The `timeout` is 30 s for scripted decisions and 335 s when the responder can be asked, which is its
300 s limit plus time to stop it. `claude` sends the questions of one message at once, so a second
one waits while its time already runs. Consultations that together take longer than the timeout fail
the round.

A call without a decision is not always a failure. `claude` rejects some calls before they reach the
host, and the audit accepts the ones observed: invalid input (`InputValidationError`), `You are not
in plan mode`, `The user was not shown your plan`, and any call listed in `permission_denials`,
which is where a `PreToolUse` hook's denial ends up. Any other call without a decision fails the
round.

### Tool roster

With `--permission-prompt-tool`, `init` offers three more tools: `AskUserQuestion`, `EnterPlanMode`
and `ExitPlanMode`. The host's own tool is not listed. `capture_capabilities` in `dispatch.json`
records this launch as the profile `claude-permission-host`, on initial and resumed rounds, and
`ingest` reports a roster that differs.

### Records

`ingest` reads the log again (`permission_host/observe.rs`) and joins it to the transcript by
`tool_use_id`. The log says what was decided and by whom, and the transcript says where in the
session that was.

- `plan_presented` takes the position of the agent's call. `reply` and `plan_approved` take the
  position of the tool result that delivered the decision. A decision with no matching result leaves
  a coverage gap instead of an event.
- A denial in `permission_denials` belongs to the policy when the log declined a question or plan
  with that ID in that round and holds no other request with it. A hook's denial has no decision,
  because Claude Code never asks the host about it. The host's denial of any other tool is not
  attributed either: no eval declares it, and it costs the agent a capability.
- The time an agent waited for the responder is the time from a `request` line to its `decision`
  line. The host writes the request when it takes it up, so requests that Claude Code sent together
  do not overlap in the log and their waits can be added up. The runner subtracts the sum from the
  round's duration.

### Limits

Checked live on macOS with `claude` 2.1.354. `claude-haiku-5-5` sessions covered a scripted answer,
a plan revision, an approval, a refusal and a responder's answer. One `claude-sonnet-5-6` session
covered a scripted answer, a plan revision and an approval. These cases have not been tried with a
real session:

- Questions that a subagent asks.
- Several requests in one message, which only the stub sends. They share the server entry's
  `timeout`, so two slow consultations in a row can fail the round.
- A wait of more than 100 seconds.
- A responder that sends a plan back. The stub covers it; Haiku approved every plan it was shown.
- Linux, other models and other `claude` versions. Recheck the roster and the approval's mode change
  on an upgrade.

A `planning_check` that requires clean project history, which includes every `request_and_wait`, is
unverifiable when the agent first ran a command or loaded a skill that might have changed the
project. `is_read_only_command` (`src/sandbox/read_only_command.rs`) decides that for commands, and
"Skill calls" below explains it for skills. An agent that runs a script or a test before it asks
still leaves the check unverifiable.

### Protocol

Traced on `claude` **2.1.354** on 2026-12-22 and 2026-12-23, headless with stdin detached. The
captured requests are `tests/fixtures/claude-code/permission-host-2.1.354.jsonl`.

- The transport is newline-delimited JSON-RPC 2.0 over stdio. `claude` sends `server/discover`
  first, from a newer MCP revision, and falls back to `initialize` (protocol `2025-11-25`) on the
  host's `-32601`. After a restart it sends `tools/call` without another `tools/list`.
- A decision is one text block that holds an object with `"behavior": "allow"`, or
  `{"behavior": "deny", "message": "…"}`. `claude` rejects it when `structuredContent` is present.
- A question is answered by allowing it with `updatedInput`: the original input plus `"answers": {}`
  and `"response": "<REPLY>"`. The agent reads `The user responded: <REPLY>`.
- An approval adds `"updatedPermissions": [{"type": "setMode", "mode": "bypassPermissions",
  "destination": "session"}]`. Without it, a session started with `--permission-mode plan`
  continues in `default` mode, where it asks the host before it writes and the host denies it. The
  same happens when the launch lacks `--allow-dangerously-skip-permissions`. The mode change works
  after `--permission-mode plan`, after the agent's own `EnterPlanMode`, and in a resumed planning
  round.
  Claude Code documents `updatedPermissions` for hooks and the Agent SDK, not for this tool.
- The agent receives the full plan text back with an approval. Returning the input as `updatedInput`
  is avoided because Claude Code's documentation limits it to about 40 KB. Versions 2.1.86 through
  2.1.206 required the field.
- A denial reaches the agent as a tool error, and a denied plan is listed in `permission_denials`.
  **The text has to say that it comes from the user.** With the feedback alone, `claude-haiku-5-5`
  presented the same plan again in 5 of 5 sessions; with "The user has not approved this plan and
  asked for a revision:" before it, the plan was revised in 5 of 5.

The protocol code is hand-written because one tool with one client needs four methods, and the
official Rust SDK would bring an async runtime. Reconsider it if `claude` drops the `initialize`
handshake, if requests have to be handled concurrently or cancelled, or if a second tool or client
is added.

## Permission denials

Verified against `claude` **2.1.220**:

- The terminal `result` event carries a structured `permission_denials` array —
  `{"tool_name","tool_use_id","tool_input"}` per refused call. No refusal-text matching needed.
- The matching `tool_result` block carries the refusal text with `is_error: true` (e.g.
  `"This command requires approval"`), recovered by `tool_use_id` as the denial's `reason`.
- **A `PreToolUse` hook deny also populates `permission_denials`, including under
  `--permission-mode bypassPermissions`** — probed with a deny hook, whose
  `permissionDecisionReason` came back as the `tool_result` content. The eval write guard denies
  exactly that way, so its blocks appear here too and are attributed by the `eval guard: ` reason
  prefix so `aggregate` does not warn about one denial twice.
- A question or plan that a permission host declined is listed as well, and is attributed to the
  eval's policy from the host's log (see "Records" under "Permission host").
- The refused call's `tool_input.command` is recorded as the denial's `command`, bounded to 300
  bytes, for shell tools only. Other tools' input values (a refused `Write`'s `content`) are never
  recorded, only their keys.
- Builds predating the field simply omit it, which degrades to "no denials reported".

`ingest` turns this into `permission-denials.json` and `aggregate` into one validity warning per
affected task; see [progressive-enhancements.md](progressive-enhancements.md).

## Transcript (stream-json)

`outputs/claude-events.jsonl` is the `-p` stream-json stream. `assistant`/`user` events wrap full
Anthropic Messages objects (tool-call extraction matches `tool_result` blocks back to their
`tool_use` by ID). A terminal `result` event carries final text, native duration, and token usage.
Runner-driven eval duration comes from the runner's monotonic subprocess measurement. Claude's
reported duration is the fallback for historical completion artifacts. The legacy summary skips
`system`, `rate_limit_event`, and other non-message events. The
transcript exposes Skill-tool invocations, so the `__skill_invoked` meta-check is deterministic
here. A `Bash` `cat` or `Read` of the staged `SKILL.md` is credited too (`via: staged_read`), though
the legacy tool result string alone gives no structured outcome.

The passive position reader runs for the `claude-stream-json` primary format. It records
physical lines and content block offsets, including offsets past ignored blocks. It preserves
native IDs, timestamps, and phase when available. A unique in-order result can link to its
call within the same native session and round. It uses the same structured outcome classifier
as plan-file evidence. Ambiguous results stay visible with unknown outcomes and a coverage gap.
A successful terminal result can bound capture coverage. The legacy conversation and its final
text fallback use the primary parser as before.

The `result` event's usage becomes the `usage` breakdown in `timing.json`: `usage.input_tokens`,
`usage.cache_creation_input_tokens` (cache write), `usage.cache_read_input_tokens` and
`usage.output_tokens`, plus `cost_usd`, the sum of `costUSD` over the entries of
`model_usage_since_last_result`. That key and `usage.*` are per invocation, whereas `total_cost_usd`
and `modelUsage` are cumulative over a resumed session, so the parser never reads the cumulative
pair: summing it across rounds would count earlier rounds again. In captures taken with Claude Code
CLI 2.1.337, `model_usage_since_last_result` and `total_cost_usd` were present on every `result`
event, and on a resumed second turn `total_cost_usd` (0.3955826) equalled the first turn's 0.238788
plus the second turn's per-invocation 0.156795. A CLI without `model_usage_since_last_result` leaves `cost_usd` absent. Each entry's
`costBasis` is `"list"`: the figure is the list API price, not a subscription bill. Re-verify this
mapping when the CLI is upgraded.

The built-in descriptor uses the named parser for this cross-event summary, selects its denial
reader explicitly, and maps the session roster through the generic
`[transcript.extract.session_surface]` block. A differential test keeps that mapping aligned with
the named parser's retained compatibility implementation.

The session-opening `{"type":"system","subtype":"init"}` event reports what the dispatch actually
loaded, which is what `eval-magic docs isolation` steers operators to for verifying isolation.
Verified against 2.1.220/2.1.223:

- `plugins` is an array of `{name, path, source, version?}`. `source` (`"slow-powers@slowdini"`) is
  byte-identical to the `enabledPlugins` key `plugin_shadow.rs` scans; `name` (`"slow-powers"`) is
  the namespace it derives. `version` is absent for some installs.
- `skills` lists advertised skill ids, built as
  `skills.filter(s => s.userInvocable !== false).map(s => s.name)`. Plugin skills appear as
  `<plugin-name>:<skill>` — exactly the `runtime_id` `plugin_shadow.rs` synthesizes. Staged skills
  appear under their staging *directory* name, not the frontmatter `name:`.
- **`init` is not the first line.** A capture opens with `subtype: "hook_started"` when a hook is
  installed, which the guard always is. Anything reading the init record must filter on
  `subtype == "init"`, not `type == "system"` alone — `parse_claude_stream_json_full`'s `session_id`
  scan matches only on the latter and happens to be safe because both events carry the same id.
- Resumed turns (`--resume`) emit their own full `init` event, so per-turn evidence exists.
- `init.mcp_servers` is an array of `{name, status, source?}`. `status` is one of `pending`,
  `connected`, `failed`, `needs-auth` or `disabled`; the SDK documents `name` and `status`, and
  `source` (`claudeai`, `plugin`) is observed. `init` is written before account connectors attach:
  130 of 162 saved captures (claude 2.1.293 and 2.1.337) listed no servers at all, although servers
  appeared later in the stream.
- `{"type":"system","subtype":"commands_changed","commands":[...]}` re-emits the full slash-command
  list whenever it changes. It was observed in 2.1.337 and is not in the SDK documentation. MCP
  prompts appear as `mcp__<server>__<prompt>`, where `<server>` is the normalized server name:
  characters outside `A-Za-z0-9_-` become `_`, and for claude.ai names repeated underscores collapse
  and the ends are trimmed (`claude.ai langfuse (2)` becomes `claude_ai_langfuse_2`). Only servers
  that expose prompts appear, so this is a lower bound.
- `parse_claude_mcp_servers` reads both events. `TranscriptSection::parse_session_surface` overlays
  its result onto the declarative surface, because the declarative mapping has no field for MCP
  servers. `parse_claude_session_surface` deliberately does not return them, so the differential
  test keeps comparing skills and plugins only.

## Skill discovery & staging

Staged skills live at `.claude/skills/` in each env; discovery is structural and cwd-relative, and
envs are fully built before any dispatch runs, so there is no mid-session staging hazard. The Skill
tool resolves the staged directory name directly: the frontmatter `name:` is **not** rewritten
(`rewrites_frontmatter_name` is false) and the natural name is advertised. `run --neutral-prompt`
stages the skill under its real directory name, which is what the Skill tool resolves and what the
native skill listing shows, so the prompt needs no identifier sentence. The conspicuous slug is the
default because a real name can collide with a live copy.

## Skill calls

`Skill` has no role in the descriptor, because a skill can change the project while it loads. A
`read` role would clear those loads too. `skill_load.rs` decides from the stream and the skill's own
file, and `project_effects.rs` asks it. `ToolSearch` only returns tool definitions, so
`project_effects.rs` clears it by name.

| What a skill can do as it loads | What the stream shows |
|---|---|
| Run shell commands (`` !`command` `` or a `` ```! `` block) | No sign of the command. Its output replaces it in the loaded text, which then differs from `SKILL.md`. |
| Run a subagent (`context: fork`) | The result reads `Skill "<name>" completed (forked execution).` or `launched (forked execution, running in the background)`. |
| Register hooks (`hooks:`) | Nothing. The frontmatter is not part of the loaded text. |

The frontmatter counts as free of `hooks` only when each of its top-level keys is unquoted and starts
its line. An indented or flow mapping (`{name: x}`) is valid YAML and leaves the call unresolved.

An ordinary load has the result `Launching skill: <name>`. A user message with `isSynthetic: true`
follows it, with the line `Base directory for this skill: <directory>`, a blank line and the body of
`<directory>/SKILL.md`. In captures from `claude` 2.1.354 the text equalled the file's body in all 10
loads, for staged skills and plugin skills. The table comes from the skills documentation and the
strings in the 2.1.354 binary, and no session has exercised those loads. Recheck the result and the
header line on an upgrade: if either changes, every `Skill` call becomes unresolved.

## Isolating from installed plugins

Each `claude -p` dispatch loads the user/global plugins and skills from its Claude config. The
staging slug prevents an on-disk collision but not runtime discovery — an installed plugin exposing
a same-named skill is discoverable in *both* arms, so the control arm is not truly skill-absent.
`plugin_shadow.rs` detects this in every comparison environment. The shared shadow policy records
one finding per logical skill and source class in schema-v3 `plugin-shadow.json`, including every
affected cell, canonical/discovery paths, source-specific remediation, and the runtime identifier
the agent sees.
Claude plugin skills use their namespaced `<plugin>:<skill>` runtime ID, direct live skills retain
the logical name, and staged subjects use their staging-directory slug. Direct live duplicates
record user-before-project precedence; a staged subject with its distinct slug remains selected.
The shared banner and `benchmark.json` `validity_warnings` consume the same report. The runner can
detect but never unload a live plugin. The remediation options (also printed inline in the banner):

The three remedies the banner names — `--setting-sources project,local`, a per-plugin
`"enabledPlugins": { "<plugin>@<marketplace>": false }`, and a clean
`CLAUDE_CONFIG_DIR="$(mktemp -d)"` — are documented for operators, with the caveat attached to each
(including the OAuth caveat for a relocated config dir), in the shipped `eval-magic docs isolation`
topic ([isolation guide](guides/isolation.md)). The per-source strings the banner prints live in
`plugin_shadow.rs`; keep them consistent with that topic.

`--setting-sources project,local` drops **all** user-scope discovery, not just `enabledPlugins`:
skills under `<config_dir>/skills` are unloaded too. Verified 2026-08-06 by A/B within one campaign —
the judge dispatch carries no `--setting-sources` and its capture lists both `~/.claude/skills`
entries and every `<plugin>:<skill>` id, while all 48 isolated eval dispatches list neither.

Project-local staged skills are independent of installed plugins, so they still load and the
meta-check still resolves the slug under all three options.

When a descriptor overlay applies one of these remedies to every initial and resumed dispatch, it
may declare `[shadow] isolates_live_sources = true`. Preflight still detects and writes every
source to `plugin-shadow.json`, along with the assertion, but `run` prints an informational notice
and `aggregate` omits the findings from `validity_warnings`. eval-magic does not verify the claim or
inspect the dispatch templates. The honesty rules and the per-harness traps are in
`eval-magic docs isolation`.

## Write guard

A guarded run (the guard auto-arms; `--guard`/`--no-guard` make it explicit) merges a
`PreToolUse` hook into each env's `.claude/settings.local.json` (matcher:
`^Write$|^Edit$|^MultiEdit$|^NotebookEdit$|^Bash$|^EnterWorktree$|^mcp__`). Every dispatch runs
from its env, so it loads and enforces the hook — the recipe never passes `--bare`, which would
skip hook discovery. It is the only write boundary a dispatch has, since the session itself runs
under `bypassPermissions` (see "Permission mode"). The hook
invokes the hidden `guard` subcommand (**stable on-disk contract — never rename**), which denies
via Claude Code's `hookSpecificOutput` JSON shape and stays silent to allow. Both layers fail open.
A deny comes back to the agent as a tool error that carries the reason, and the dispatch continues;
`detect-stray-writes` remains the after-the-fact backstop.
The shared cwd-aware policy allows ordinary installs, builds, tests, and in-place edits inside the
task env, while explicit outside destinations, output escapes, repository-routing escapes, and
remote Git mutations remain blocked.

The matcher is a regular expression, because a matcher made only of letters, digits and `|` is an
exact tool-name list that cannot express a prefix; the exact names are anchored (`^Write$`) and
`^mcp__` hooks every MCP tool. MCP tools are named `mcp__<server>__<tool>`, and a plugin's server is
`mcp__plugin_<plugin>_<server>`. `ENABLE_CLAUDEAI_MCP_SERVERS=false` removes only the claude.ai
account connectors, so the arbiter denies every other MCP tool unless `guard.allow_tools` names it
or its `mcp__<server>` prefix. `EnterWorktree` takes `{name?, path?}`: a `name` creates
`.claude/worktrees/<name>` inside the env's own repository, so the hook allows it, and a `path`
switches into a registered working tree and is checked against the env roots. `ExitWorktree`, the
`Agent` tool and the MCP resource readers (`ListMcpResourcesTool`, `ReadMcpResourceTool`) are not
hooked.

Verified against `claude` **2.1.339** on 2026-12-08, headless (`-p`, stdin detached),
`--permission-mode bypassPermissions`, with the hook in the project's `.claude/settings.local.json`
under the matcher above:

- The hook fires for MCP tools (seen with `mcp__plugin_context7_context7__resolve-library-id`), and
  its deny blocks the call. The model receives `PreToolUse:<tool> hook error: <reason>` as the tool
  result.
- The hook fires for `EnterWorktree`. A call by name arrives with this `tool_input`:
  `{"name": "probe-wt"}`.
- `EnterWorktree` with a `name` creates the working tree at `<cwd>/.claude/worktrees/<name>`, on a
  new branch `worktree-<name>` at the current `HEAD` commit. Uncommitted changes in the original
  tree are not carried over.
- Hooks keep firing after the switch. `Bash` and `Write` calls still reach the hook, a deny is
  still enforced, and the payload `cwd` is the working-tree path. That path is inside the original
  project, so inside the task env. This is why `EnterWorktree` is checked by `path` instead of
  denied outright.
- `EnterWorktree` was a deferred tool in that session: the model loaded it through `ToolSearch`
  before calling it.
