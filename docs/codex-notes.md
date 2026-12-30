# Codex — harness implementation notes

> **Audience:** developers working on eval-magic's Codex support. Runtime usage lives in the
> README, `--help`, and the generated `RUNBOOK.md`; the enhancement model is in
> [progressive-enhancements.md](progressive-enhancements.md).

## Code map

The declarative half (label, dirs, phrases, command templates, banner) is the descriptor file
`harnesses/codex.toml`. The Rust adapter under `src/adapters/codex/` implements these capabilities
and the private round driver.

| File | What's in it |
|------|--------------|
| `harnesses/codex.toml` | the descriptor — every declarative value + capability references |
| `guard.rs` | marker-only staging, launch checks and the per-invocation Codex hook |
| `app_server.rs` | single-turn app-server client, scoped transport and capture projection |
| `transcript.rs` | `codex-items` compatibility/reference summary parser + paired-stderr denial reader |
| `app_capture.rs` | `codex-app-server` parser for one filtered turn, with native questions and action intervals |
| `skill_shadow.rs` | repo/user/admin/plugin skill collision scan (`codex-skills`) + reporting |

The generic guard engine in `src/adapters/guard.rs` renders the project hook and verdict
from the descriptor's `[guard]` block. The per-invocation hook uses the same matcher and
command handler. Both call the hidden `guard-codex` subcommand, a stable on-disk alias.

## Filtered app-server evidence

`tests/fixtures/codex/app-server-0.177.4.jsonl` records a real macOS client against a
scripted loopback Responses provider. The thread ID, turn ID and cwd are placeholders.
Two identical questions surround a write. The reads on lines 6 and 7 start in the same
millisecond and finish in reverse order. The reader joins by item ID and keeps line
order. It projects only the message and tool records needed by the CLI summary and
project-effect classifier. Native questions, waits and plan proposals retain their own
positions. Each turn contributes its final cumulative usage snapshot.

## Interactive subjects

An eval's frozen interaction policy selects the app-server client for both arms. The
private Git pilot below uses the same driver without an interaction policy. The
ordinary descriptor still runs other tasks and responders. The client records a decision
before steering and confirms the expected turn and the exact input echo. The reader
checks both records and orders a reply at the echo. On a missed delivery the worker
cancels the responder and the driver preserves the failed attempt.

A loopback check with codex-cli 0.177.4 exercised identical replies over a resume,
session hooks, responder delivery during a wait and an answer that missed turn end.
These tests control the model's calls and timing. They cannot establish how often
a live model asks a question or waits long enough.

## Dispatch (`codex exec`)

- The approval policy must come **before** `exec`: `codex --ask-for-approval never exec …`
  (codex-cli rejects it after `exec`).
- `--cd <eval-root>` sets the dispatch cwd (no shell `cd` needed, unlike Claude Code).
- `--skip-git-repo-check` lets the command run where `<eval-root>` is not a Git repository: a
  judge's working directory never is, and without the flag `codex exec` exits with "Not inside a
  trusted directory and --skip-git-repo-check was not specified". A task environment is always a
  Git repository, so the flag changes nothing for an agent.
- The default agent uses `--sandbox workspace-write`. For historical private plans,
  `src/cli/run/codex_git.rs` recognizes a permission argument slot in the frozen
  descriptor. Dispatch fills it after validating the repository and marker on each turn.
  The profile extends `:workspace`. Resume takes the options before the `resume` subcommand.
  Linux can expose a missing protected path as an empty file, which breaks Git discovery
  for `.git/commondir`. Fresh private checkouts exclusively create this file with the two
  bytes `.\n` before setup and keep it read-only in the agent profile. In `dispatch.json`,
  `codex_git_dir` starts as `"preparing"` so teardown can find incomplete tasks. Once all
  setup succeeds, `app_server` records both original identities and the final baseline
  commit ID. The `v1` tag keeps the same layout with CLI dispatch. Older plans carry
  only the directory identity and still require an absent `commondir`.
- `--json` streams events to stdout — captured as `outputs/codex-events.jsonl`; stderr goes to
  `codex-stderr.log` so progress/status text (e.g. stdin notices) stays out of the JSONL.
- `--json` is the sole completion source; the configured transcript reader extracts the final
  agent message from the captured events.
- `</dev/null` matters when dispatching in parallel from a pipe (e.g. `xargs -P`): without it,
  Codex treats piped stdin as additional prompt context.
- Scripted follow-ups run from `<eval-root>` through `codex exec resume <SESSION_ID> <PROMPT>`;
  `thread.started.thread_id` supplies the id and each round keeps `--json` with its own event
  capture. Verified against `codex exec resume --help` on 2026-07-24.
- `codex exec` has **no plan-mode flag** (codex-cli 0.147.0: `codex exec --help` lists none; plan
  mode is a TUI collaboration mode), so the descriptor declares no `[plan_mode]` and `run` rejects
  plan-mode evals on Codex. The runtime analogue is `--sandbox read-only`: a descriptor that moved
  the sandbox flag into a `{mode_args}` slot with `plan_args = " --sandbox read-only"` and
  `act_args = " --sandbox workspace-write"` would opt in, at the cost of an agent that is never told
  it is planning.

## Private app-server round

The hidden `codex-round --config FILE` command runs one turn over private stdio. The normal
dispatch templates still use `codex exec`. The caller supplies the active cell, attempt ID,
round, absolute workspace, opening text, optional model and absolute deadline in milliseconds.
A follow-up also requires the session ID recorded for that round. The driver checks the attempt
before launch, before sending input, during the turn and before publishing a terminal event.
A plain text input preserves the caller's initial file-reference instruction or later user text.

The driver verifies the returned workspace, model when requested, `never` approval policy and
workspace-write sandbox before sending the prompt. Both start and resume supply a thread-local
`untrusted` project override. This keeps task-local configuration inactive and prevents Codex
from adding the checkout to the operator's trusted projects when enabling workspace writes.

A guarded round also carries the prepared `guard_policy`. The driver checks its marker and
denial log before launching and again before sending the prompt. It reserves the process-group
shutdown grace period before marker expiry, even when the task deadline allows more time.

On Codex 0.177.4 the driver supplies a single inline `PreToolUse` hook from the embedded
descriptor and runner paths. Before start or resume, `hooks/list` for the workspace must show
the exact enabled session handler. The driver sets `trusted_hash` for that key in the thread
configuration, then checks the loaded thread for the same definition, digest and trusted status.
A missing, conflicting, disabled or changed handler stops the round. Interactive tasks
grant no extra Git writes. Both paths leave operator hook trust settings alone.

Fresh `--codex-git-writes` tasks select the driver through `codex_git_dir.app_server`
without enabling questions or Plan mode. Both phases use the app-server reader.
The CLI templates still describe the stock launch contract and the commands for
judges and responders. The private agent supplies `permissions` in place of `sandbox`.
Check the declared filesystem with `config/read` and availability with
`permissionProfile/list`. The sandbox summary can hide a nested read-only rule even
when the named profile and writable Git root match. Verify both the thread and the
loaded handler before rechecking the checkout and marker. The synthetic opening event
carries the profile and hook digest. Ingest requires every round of the current
attempt. Finalization binds the resulting grade to that attempt and aggregation
checks the receipt. Host capability still needs a separate disposable control.

Resume uses `excludeTurns`. Codex 0.177.4
can still emit the previous turn's usage at resume. Only the current turn's counters enter the
capture. Unrelated approvals are declined. Unsupported requests end the round.

Stdout contains one filtered event per line. A synthetic `thread/started` binds the verified
thread to the attempt and round. Native notifications retain their event order and identifiers.
A denial sent to the server has an `evalMagic/serverReplySent` record. The projection drops
echoed input, account data and raw configuration. Command output and diffs can still contain
sensitive workspace data. Stderr remains separate. EOF, a malformed frame, interruption or a
failed turn leaves the available prefix. Only a matching `turn/completed` with status
`completed` succeeds.

The driver stays in the dispatch process group. It caps an RPC at 60 seconds and a frame at
8 MiB. While waiting for the turn ID it buffers up to 64 events and 8 MiB in total. The private
command defaults to a 30-minute bound if the caller supplies no deadline. Tests use
`__fixture --stdio-replay` with scripted responses, without launching Codex.

## Model flag

`-m <model>` is inserted before `--json` when `run --agent-model` is set. Judge recipes read each
task's resolved `model` from `judge-tasks.json` (`run --judge-model` sets the default; a
per-assertion `llm_judge.model` overrides it) and pass `-m "$model"` only when one is present.

## Staging & discovery

Skills stage under repo-local `.agents/skills/`. Codex keys discovery on the frontmatter `name:`,
so the staged skill-under-test's frontmatter is rewritten to the eval slug
(`rewrites_frontmatter_name` true) and the available-skills block advertises the slug
(`advertises_staged_slug_name` true).

Codex can also inject `--bootstrap` content into a no-stage dispatch: the bootstrap remains in
`<session-start-context>`, while the skill-under-test is inlined separately for the treatment arm.
`--stage-name` still requires staging because it names an on-disk staged copy.

## Isolating from live skills and plugins

Every `codex exec` can discover skills beyond the eval env. Before dispatch, the `codex-skills`
preflight compares each logical eval skill name with:

- `.agents/skills` at each repository ancestor of the dispatch cwd;
- `$HOME/.agents/skills`;
- `/etc/codex/skills`; and
- skills in enabled installed plugins reported by `codex plugin list --json`, under
  `$CODEX_HOME/plugins/cache/<marketplace>/<plugin>/<version>/skills`.

Direct skill directories are matched by the `name:` in `SKILL.md` frontmatter. Each comparison
environment scans its own project roots. The runner shares one operator-scope plugin inventory
lookup across the preparation and enforces a five-second deadline. Schema-v3 `plugin-shadow.json`
records the inventory outcome alongside any findings from project, user, admin, or plugin roots.
Findings include canonical and discovery paths, logical and runtime names, affected cells, and
per-source remediation. Codex can expose same-name skills together, so duplicate runtime IDs are
recorded as `coexisting`. The shared banner and `aggregate` validity warnings render these
findings. Schema-v2 and historical unversioned artifacts remain readable.

`--disable plugins` is a **global** option, so it has to precede `exec` — for example
`codex --disable plugins --ask-for-approval never exec ...`; codex-cli rejects it after `exec`. By
default `plugin-shadow.json` and aggregate validity warnings retain the preflight finding because
eval-magic cannot observe manually added launch arguments. The operator-facing recipes — that flag,
move-or-rename for a direct skill collision, and the clean-`HOME`/`CODEX_HOME` caveat — are in the
shipped `eval-magic docs isolation` topic ([isolation guide](guides/isolation.md)).

When a descriptor overlay excludes every reported operator-environment source from all initial
and resumed dispatches, it may declare `[shadow] isolates_live_sources = true`. The preflight
retains findings in `plugin-shadow.json` as auditable provenance. `run` presents the affected
findings as informational, and `aggregate` suppresses their warnings unless verified evidence
contradicts the declaration. An incomplete plugin lookup remains visible in both commands, and
direct skill discovery continues. See `eval-magic docs isolation` for the status values and
the requirements for declaring isolation.

**Known limit:** Codex also ships bundled system skills, but exposes no stable
enumeration mechanism for them. The preflight therefore cannot detect a collision with a bundled
system skill; verify that case manually when relevant. (Also stated for operators in
`eval-magic docs isolation`.)

## Transcript (`item.completed`)

The built-in descriptor normalizes the JSONL summary through `[transcript.extract]`; the
`codex-items` named parser remains as a compatibility/reference implementation, with a differential
test pinning the declarative output to it. Its separately selected denial reader still handles the
paired stderr capture described below.

Codex CLI 0.147.0's
[`CommandExecutionItem`](https://github.com/openai/codex/blob/rust-v0.147.0/codex-rs/exec/src/exec_events.rs)
serializes completed command output in `aggregated_output`. Both readers prefer that field, then
retain `output`, `result`, and `error` as compatibility fallbacks. All four result-bearing fields
are omitted from tool arguments so `run.json` records command output once, in `result`.

Among `item.completed` events, the following are examples of recorded
tool invocations: `command_execution`, `file_change`, `web_search`, and MCP items.
Completed errors and warnings remain in the raw JSONL as diagnostics. Failed commands
remain tool invocations with their output and exit code.
`thread.started.thread_id` is normalized as the resumable session id, and every completed
`agent_message` is preserved in event order for conversation gating. `transcript_check` matches
these parsed items, and because the `[tools]` vocabulary declares `command_execution` and
`file_change` beside their Claude-style spellings, a pattern authored against another harness's
tool names grades here through role aliasing.

The built-in descriptor selects `observation_reader = "codex-items"` for the per-round CLI
stream. The reader keeps optional message phases and correlates tool starts with completions
using their item IDs within the attributable round. It records native `turn.completed` and
`turn.failed` outcomes and reports gaps for missing or ambiguous evidence.

A recorded Codex CLI 0.177.4 stream included an early `final_answer` message asking the user
to switch modes, followed by file reads and a closing message. The stream supplied the wording
and ordered actions. Typed interaction and wait evidence were unavailable. See
`eval-magic docs conversations` for the supported signals.

The JSONL exposes no dedicated skill-tool event. A bounded Codex CLI 0.152.1 probe instead emitted
a successful `item.completed` `command_execution` whose `command` contained the exact staged
`SKILL.md` path as a literal argument to `sed`; the small synthetic event shape is preserved in
`tests/fixtures/codex/skill-access-0.152.1.jsonl`. The descriptor's
`[transcript.skill_access]` table therefore names `command_execution`, its command and exit-code
arguments, and the accepted read-command basenames. `__skill_invoked` passes locally only when one
of those commands exits zero with the task's exact staged path. A live source, another treatment
member's path, dynamic or partial path text, and response wording do not count. That exact-path
check is the `signature` form and stays strict. Separately, a relative path, a glob, or a read inside
a compound command is credited as `staged_read` when its `exit_code` is 0.

Codex token totals use its blended workload metric:

```text
max(input_tokens + output_tokens - cached_input_tokens, 0)
```

`reasoning_output_tokens` is already a detail of `output_tokens`, so adding it again would double
count reasoning. Resumed `turn.completed` usage is cumulative for the native thread; the Codex
descriptor therefore uses the final round's total instead of summing round totals.

The `usage` breakdown in `timing.json` splits the same `turn.completed` figures:
`input_tokens` is `usage.input_tokens` minus `usage.cached_input_tokens` (clamped at zero),
`cache_read_tokens` is `usage.cached_input_tokens`, and `output_tokens` is `usage.output_tokens`,
which already includes reasoning. Codex reports no cache write and no cost, so those two figures are
absent. The built-in descriptor reads the breakdown declaratively from `[transcript.extract.usage]`,
beside `[transcript.extract.tokens]`; the `codex-items` reference parser mirrors it, and the
differential test in `src/adapters/extract.rs` pins the two equal. Because resumed usage is
cumulative, the breakdown also takes the last round's, not a sum.

`codex exec --json` transcripts do not include a native duration or event timestamps. Runner-driven
dispatches still have duration: `eval-magic dispatch` measures monotonic time inside each Codex
subprocess and sums the initial and resumed rounds. `ingest` writes that measurement to
`timing.json` with `duration_source: "runner"`, independently of the transcript-normalized
`token_source`.

A historical or externally produced `conversation.json` file without the runner measurement still
has no Codex duration to recover, so `duration_ms` remains `null`. Aggregate reports the missing
sample count; a benchmark statistic with `n: 0` is unavailable, not a measured zero. Ingest does not
migrate existing timing artifacts automatically.

### Permission denials

Some pre-execution refusals never become Codex JSONL items. The independently selected
`permission_denials_parser = "codex-items"` reader therefore derives `codex-stderr.log` from
`codex-events.jsonl` (and the equivalent paired filenames in scripted-turn directories) and
recognizes two structural Codex tool-router forms:

- `exec_command` `Rejected(...)` records for approval-required policy and explicit deny rules;
- `Command blocked by PreToolUse hook` records for `Bash` and patch-shaped `apply_patch` calls.

The report stores `input_keys: ["command"]` and, for shell commands, the bounded command text
(300 bytes) as Codex states it, never a patch body. The hook form states the raw command, the text
after `. Command: `. The two `exec_command failed for` forms state the shell-wrapped invocation
(for example `/bin/zsh -lc pwd`), which is recorded as is: the wrapper is shell-quoted, so
unwrapping it would be guesswork. The reader consumes stderr line by line, so a multi-line command
is recorded up to its first line. A line that names no command still records the denial, without a
`command`. Explicit-rule command echoes and hook `. Command: ...` payloads are stripped from the
reason; the `eval guard: ` prefix remains exact so aggregate can attribute guard blocks without
warning twice. A missing stderr capture, unrelated/malformed lines, and ordinary JSONL command failures
produce no denial. In particular, DNS and OS-process failures are indistinguishable from normal
tool failures and are intentionally left unclassified to avoid false positives.

These forms were verified against `codex-cli 0.146.0` on 2026-07-30. Re-check the reader fixtures
when Codex changes its stderr logging shape.

## Write guard

By default a guarded run merges a
`PreToolUse` hook into `.codex/hooks.json` (matcher:
`^Bash$|^apply_patch$|^Edit$|^Write$`, with a 30s timeout and status message). Guarded CLI agents pass
`--dangerously-bypass-hook-trust` for hook review. The generated eval-agent recipes add it
when the guard is staged during preparation. This mode depends on project-local configuration.
With `--codex-git-writes`, preparation writes only the marker and log. Dispatch builds a
per-invocation hook from the embedded descriptor and runner paths. Installing both hooks
would duplicate denial records in trusted projects.
CLI hook loading and enforcement are unverified. Judge recipes omit the flag because judges
run in their own scratch directories outside the guarded task envs.

Codex exposes the raw patch body as `tool_input.command` (the contract landed in
[openai/codex#18391](https://github.com/openai/codex/pull/18391)). The arbiter extracts every add,
update/delete source, and move destination from that body and resolves relative paths from the
hook payload's `cwd`. Bash output validation uses a quote-aware lexical scan for `>`, `>>`, `>|`,
file-descriptor-prefixed redirects, and `tee`: every literal target must resolve under an allowed
root, while dynamic, malformed, or outside targets are blocked. Merely mentioning an allowed root
elsewhere in the command does not scope an unrelated redirect. The same cwd-aware policy allows
ordinary installs, builds, tests, and in-place edits inside the task env while denying recognized
explicit destinations outside it. Repository-routing escapes and remote Git mutations remain
blocked.

Guard installation initializes `.eval-magic-outputs/guard-denials.jsonl` and records its absolute
path in the optional marker field `denialLogPath`. Each block appends only timestamp, harness,
tool, reason, resolved targets, and sorted input keys, plus the bounded command text for shell-tool
denials; patch content is never recorded. Re-arming
truncates the log; guard teardown preserves it; a logging failure never suppresses the block.
`detect-stray-writes` joins the raw logs to dispatch tasks in `guard-denials.json`, and
`aggregate` reports one validity warning per affected task.

The hook invokes the hidden `guard-codex` subcommand
(**stable on-disk contract — never rename**), which blocks via Codex's
`{ "decision": "block", "reason": "..." }` stdout shape and stays silent to allow. Teardown prunes
`.codex/` when restoring the original config leaves it empty (`guard_hook_cleanup_dir`).

## Running inside Codex itself

Preparation and dispatch can encounter separate restrictions from an operator Codex session.
During `eval-magic run`, staging writes `.agents/skills` and default guarded runs write `.codex/hooks.json`.
The operator's sandbox can protect those paths, so preparation may require outer approval or an
ordinary terminal invocation.

During `eval-magic dispatch`, the inner Codex process inherits the outer launch environment.
The report in [issue #245, item 1](https://github.com/slowdini/eval-magic/issues/245) describes an
`Operation not permitted` failure inside the operator Codex sandbox while the exact generated
task succeeded outside it with the task's workspace-write sandbox and eval guard intact.
This is a conditional diagnosis: compare the same generated task command with equivalent inputs,
working directory, and configuration. The error text alone does not establish the cause.

OpenAI's [sandbox documentation](https://learn.chatgpt.com/docs/sandboxing) states that spawned
commands inherit the operator sandbox boundaries. Its
[OS-level implementation notes](https://learn.chatgpt.com/docs/agent-approvals-security#os-level-sandbox)
also describe environments that block namespace, `bwrap`, or `seccomp` operations needed to create
the Linux sandbox. These limits explain why granting another writable directory may be insufficient;
they do not identify which operation caused the reported failure.

The operational guidance lives in `eval-magic dispatch --help`, `eval-magic docs isolation`, and
Codex-generated `RUNBOOK.md`. Prefer running the generated dispatch command from the ordinary
terminal. Where the operator surface and policy support it, an alternative is approval or escalation
of the **outer launch of `eval-magic dispatch`**, limited to the required workspace and process access.
Keep the task command's `--sandbox workspace-write` and eval guard enabled. Neither weakening the
inner task protections nor adding runtime sandbox detection or a platform-specific bypass is part
of this remedy.
