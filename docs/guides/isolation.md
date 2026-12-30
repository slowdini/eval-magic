# Dispatch isolation and sandbox boundaries

> **Audience:** operators preparing eval dispatches, troubleshooting sandbox failures, or
> resolving live skill-source warnings.

Several boundaries shape an eval dispatch. Use this guide to distinguish inherited
operator restrictions from task protections and skill-source isolation, then follow the relevant
harness section for troubleshooting or live-source remedies.

## What should stay the same?

Keep the context in which you expect to use the skill. If a project's instructions already
ask for a review, keep them in both conditions when testing a review skill. The difference
then measures what the skill adds to that workflow. Removing the instructions to get a larger
difference answers a different question. A second copy of the subject skill in the control
would invalidate the comparison.

Hold the task, model, harness, mode and settings fixed within a comparison. Check the prepared
prompts and the model actually used on the first dispatch. If you want to cover another model
or harness, run both conditions there and report that comparison separately. Otherwise a
difference between models could look like an effect of the skill. See `eval-magic docs evaluation`
for choosing a comparison and interpreting the result.

## Understand the boundaries

- **Operator sandbox**: the environment around the process launching `eval-magic dispatch`.
  An operator Codex session can restrict the runner and the harness commands it spawns.
- **Harness task sandbox**: the harness's own operating-system restrictions on the eval agent.
  The default Codex task command uses `--sandbox workspace-write`. This inner sandbox cannot
  grant access denied by the operator's outer sandbox.
- **Eval guard**: eval-magic's tool and command checks enforce task containment for recognized
  operations and apply the eval-authored command policy. These checks complement the harness
  sandbox; see `eval-magic docs guard` for their scope and limits.
- **Skill-source isolation**: excluding competing live skill copies from what an eval agent can
  discover or load, so the treatment comparison measures the intended skills. A task sandbox or
  eval guard does not by itself exclude these sources.

Every task also has a private Git repository prepared by eval-magic; see `eval-magic run --help`
and `eval-magic docs codebase`. That repository boundary is independent of the permissions the
operator and harness sandboxes enforce.

## Why a live copy matters

An eval compares the same task with and without a skill, or with two revisions. If the harness can
discover another copy of the subject skill in both arms, the control arm is not skill-free and the
delta is invalid.

Sibling collisions have two outcomes:

- A sibling visible in both arms of every group is a warning because the comparison remains
  symmetric but differs from a clean environment.
- A sibling visible in only one arm is comparison-invalid because its effect cannot be separated
  from the skill under test.

A sibling can also reach the subject through a relative Markdown link into the subject's
directory (for example to `../my-skill/references/guide.md`). Staging does not rewrite links, and
the subject sits under a slug directory in the treatment arm and is absent from the control arm.
The link therefore either dangles or gives the control arm a path to the subject's content. When
`--skill-dir` stages siblings, `run` scans each sibling's `*.md` files (inline and
reference-style links; fenced code blocks are skipped) and prints one warning per file and target:

```text
⚠ sibling skill 'helper' links into the skill under test: references/a.md -> ../../my-skill/SKILL.md. The control arm can follow the link, or it dangles when the skill is not staged.
```

The run continues. To clear the warning, remove the link from the sibling or inline the text it
points to. Links to URLs, anchors, and files outside the subject are not reported.

The preflight reports two source classes in schema-v3 `plugin-shadow.json`:

- `operator-environment` — global skills, enabled plugins, and other sources inherited from the
  machine running eval-magic.
- `codebase-sourced` — matching project-local skills preserved from the task codebase.

Transcript evidence can later show what a dispatch loaded. Eval-magic does not parse shell
templates to infer that a flag or environment variable isolates the process.

Apply the remedy to **every eval-agent command**, including every resumed turn of a scripted eval.
Isolating only the first round allows the live copy to return on the next round. Judge commands do
not need isolation because they receive a rubric and transcript rather than the task itself.

## Isolate Claude Code

Choose one remedy:

| Remedy | Hides | Leaves visible | Caveat |
| --- | --- | --- | --- |
| `--setting-sources project,local` | User-scope plugins and `~/.claude/skills` | Project and local settings, including staged skills and the guard | Authentication is unchanged. |
| Disable one entry in `enabledPlugins` | The named plugin | Other plugins and global skills | The setting must be in a source loaded by the dispatch. |
| A fresh `CLAUDE_CONFIG_DIR` | Installed plugins and global skills | Project-local staged content | OAuth state may not follow the relocated directory; use an API key or authenticate it. |

`--setting-sources project,local` is the usual first choice because it changes one dispatch without
editing global configuration. Project-local staged skills still load under every remedy.

### Keep claude.ai connectors out of eval runs

Account-level claude.ai connectors are MCP servers attached to your Claude account rather than to
the project. A `claude -p` session loads them unless told not to, so an eval agent could call
services you have connected. The `claude-code` harness sets `ENABLE_CLAUDEAI_MCP_SERVERS=false` on
every command it spawns for eval-agent, responder, and judge dispatches, so those connectors are
not loaded into any of them. This holds whether a judge or responder command comes from
`exec_template` or from its own role template (`eval-magic docs byoh`): every command gets the same
`[dispatch.env]` exports.

To load the connectors for a run, pass the variable back as an override:

```bash
eval-magic run --agent-env ENABLE_CLAUDEAI_MCP_SERVERS=true ...
```

Run-time `--agent-env` values are recorded in `conditions.json` and `dispatch.json`, so the run
shows which setting it used. `ingest` also records the MCP servers each dispatch showed under
`mcp_servers` in `session-surface.json`, and warns when a dispatch had one an agent could call.

The variable turns off account-level connectors only. A server that comes from another source, such
as an installed plugin, still appears in `mcp_servers` when it loads. MCP servers that a plugin
bundles, that your user configuration declares, or that the project configures all still load. A
guarded run denies every MCP tool unless the eval's `guard.allow_tools` names it, so those servers
are unreachable by default; see "Control native tools" in `eval-magic docs guard`. An unguarded run
(`--no-guard`) has no such check.

## Isolate Codex

### Grade local Git work

Codex can edit a checkout and still fail to create `.git/index.lock`. If the task calls for
branching, staging or committing, add `--codex-git-writes` when you prepare a fresh iteration.
For example, from a skill directory with an eval suite, run

```sh
eval-magic run --harness codex --codex-git-writes
```

Follow the generated runbook for dispatch and ingest. The choice applies to both arms and
every agent turn, including resumes. Judges and responders keep their usual permissions.
The flag is off by default. It requires staging, the write guard and the built-in Codex
agent launch and transcript settings. Omit `interaction` for these tasks. Each environment
gets private Git objects before setup.

Fresh private tasks use Codex app-server for the initial prompt and native resumes.
They keep the ordinary file-reference instruction and any scripted follow-ups.
The runner asks Codex to treat the task project as untrusted, so its local configuration
stays inactive even if you normally trust the checkout. The runner grants trust only
to its generated session hook. Untrusted user hooks stay inactive. Review any hooks
you already trust. Older private plans continue to use `codex exec` and its
`--dangerously-bypass-hook-trust` flag. Prepare a new iteration to use the pilot.

Use `--dry-run` to preview the storage budget for local codebases. For example, two
arms and `--runs 2` on one eval need four copies. A remote or unreadable source has
no estimate until checkout. Preparation measures each cached checkout and checks
the task volume before each copy. The warning assumes full copies even on a
copy-on-write volume. It counts Git metadata and a working tree for each task,
plus another working tree's worth of space for the baseline and temporary Git files.
Each file is rounded up to the destination's allocation unit.

Preparation stops if the remaining budget exceeds available space or the free
inode count where the filesystem reports it. Move the workspace, free space or
reduce `--runs`. The budget covers the task copies only. Allow extra room for
the cache, skills, overlays, setup, agent edits and outputs. If copying fails,
the runner removes the new task and cache copies from that staging attempt. It
also removes an iteration directory it just created. Existing iteration directories
are kept. Once setup begins, use `eval-magic teardown` for cleanup.

Dispatch supplies a Codex profile based on `:workspace`, with network access disabled and
one additional writable directory, the task's own `.git`. Git configuration, hooks, object
store redirects and the runner's baseline refs stay read-only. The runner passes its
`PreToolUse` hook directly to Codex. The hook checks remote Git operations such as fetch
and push. See `eval-magic docs guard` for limits.

In fresh iterations, `.git/commondir` points to the task's own `.git` directory.
The agent profile keeps this file read-only. On Linux the sandbox can present a
missing protected path as an empty file, which breaks Git discovery. Dispatch
preserves older plans. If Git reports
that it cannot read `.git/commondir`, prepare a fresh iteration with the updated runner.

Before each launch and resume, dispatch checks the prepared directory's identity and
ownership, the Git paths, the absence of remotes and shared metadata, and the active
guard marker. For fresh iterations it also checks the original `commondir` file and
the commit recorded as the baseline after setup. The agent can still switch branches and commit.
Linked worktrees, redirected Git directories and symlinks in Git metadata fail these
checks. The guard expiry also limits the agent's runtime. If a check fails, inspect setup
and prepare a fresh iteration. Use a workspace path without glob characters.

On each fresh private turn, dispatch compares the configured filesystem rules, checks
that the named profile is allowed and inspects the actual thread's profile, workspace,
writable roots, network access and trusted hook. It rechecks Git and the guard marker
after startup. A disabled or changed hook, a conflicting profile or an unavailable RPC
stops the task before that prompt. There is no automatic fallback to the CLI.
The first event of each `codex-events.jsonl` carries the thread, attempt, round and
`privateGit` verification details. The remaining events use the filtered app-server
format. Ingest requires a completed, attributable capture for every turn. A timeout
or failed resume cannot earn a score from an earlier answer. Aggregate excludes a
grade from a previous dispatch attempt.

The profile and inline hook were tested with Codex CLI 0.177.4 and 0.180.0 on Linux
and 0.180.0 on macOS. Dispatch uses
`--strict-config`. Check the turn's `codex-stderr.log` for configuration errors. CLI
versions, host policies and outer sandboxes can change the result. Before scoring a batch, try a
disposable task under the same configuration. Check that a local commit lands and that
`git fetch --dry-run` in the remote-free task produces a denial in `guard-denials.json`
after ingest. Keep the probe separate from scored work.

Use a `command_check` with `"result": "committed"` to test the committed tree. A working
tree check alone can pass after an edit without a commit. A guard denial has a log entry.
An operating-system refusal can appear only in the Codex session, and the CLI event stream
can omit the attempted command. Without that evidence, the reason for a missing commit
is unknown. Avoid scoring it as a deliberate choice to skip the commit.

The Codex CLI observation reader records tool positions independently of denial attribution.
A paired command start and result bound the execution interval. A completion-only item locates
the result and leaves the start unknown. See `eval-magic docs conversations` for coverage.

### Diagnose nested sandbox failures

If the same generated task command succeeds in an ordinary terminal with
equivalent inputs and configuration, but fails inside the operator Codex session with
`Operation not permitted`, the outer sandbox may be preventing the dispatch. The error
`Operation not permitted` alone does not establish a nested-sandbox problem. Compare the command,
working directory, inputs, and resolved harness configuration before choosing this remedy.

Commands spawned from an operator Codex session inherit its sandbox boundaries. The inner task
sandbox cannot grant access denied by that outer process. The outer environment may also block
operations needed to create the inner sandbox. Adding a writable directory alone does not
guarantee that nested dispatch will work.

Choose one of these remedies:

1. **Preferred:** run the `eval-magic dispatch` command from the generated `RUNBOOK.md` in that
   ordinary terminal, using the runbook's working directory and arguments.
2. **Alternative:** approve or escalate the outer launch of `eval-magic dispatch` where the
   operator surface and policy support it. Limit the approval to the workspace and process access
   required to launch the guarded tasks, including creation of their inner sandboxes.

Keep the generated sandbox and eval guard enabled under either remedy.
Do not replace the generated harness command with an unrestricted command or disable the guard.
Eval-magic does not detect or bypass the operator's sandbox; the remedy belongs to the outer
execution environment.

### Exclude live skill sources

Choose the remedy that matches each reported source:

| Remedy | Hides | Leaves visible | Caveat |
| --- | --- | --- | --- |
| `codex --disable plugins ... exec` | Skills from enabled plugins | Repository, user, and admin skill directories | `--disable plugins` is global and must appear before `exec`. |
| Move or rename the conflicting directory | That direct skill source | Every other source | Required for repository and admin skills. |
| A clean `HOME` | `$HOME/.agents/skills` | `CODEX_HOME` plugins and repository/admin skills | Preserve `CODEX_HOME` when the dispatch needs the installed configuration. |

Codex also has bundled system skills without a stable enumeration surface. Check possible name
collisions with them separately.

### Read the plugin preflight status

Each preparation runs `codex plugin list --json` once from the operator's working directory
with the inherited environment and a five-second deadline. The listing describes installed
plugins. A session roster would require evidence from the dispatch itself. Task-local skill
discovery continues for each environment even if the listing fails.

`plugin-shadow.json` records the outcome in `codex_plugin_inventory` alongside any findings:

| Status | Meaning |
| --- | --- |
| `complete` | Codex returned valid inventory JSON, including a valid empty installed list. |
| `timed-out` | The lookup exceeded five seconds and eval-magic terminated it. |
| `execution-error` | Eval-magic could not start the lookup or capture its result. |
| `unsuccessful-exit` | Codex exited unsuccessfully. |
| `invalid-json` | Codex exited successfully and its output failed inventory validation. |

A completed lookup is recorded even when there are no findings. Older reports can omit the
field, which means the outcome was unrecorded. An incomplete lookup warns once during
preparation and adds a validity warning to `benchmark.json`. That warning persists when the
descriptor declares isolation or transcript evidence refutes separate collision findings.
Each fresh preparation attempts the lookup again.

## Isolate OpenCode

OpenCode can load skills installed for other harnesses, including `~/.claude/skills` and
`~/.agents/skills`.

| Remedy | Hides | Leaves visible |
| --- | --- | --- |
| `OPENCODE_DISABLE_CLAUDE_CODE_SKILLS=1` | Global and project `.claude` roots | `.agents` and `.opencode` roots |
| `OPENCODE_DISABLE_EXTERNAL_SKILLS=1` | `.claude` and `.agents` roots | `.opencode` roots |
| Move or rename the conflicting directory | That direct source | Every other source |

The preflight cannot enumerate config-declared `skills.paths`, remote `skills.urls`, or the singular
`.opencode/skill/` directory. Check those sources when the project uses them.

## Isolate Antigravity

Antigravity (`agy`) discovers workspace skills and plugins by walking up to the containing `.git`
root across `.agents`, `.agent`, `_agents`, and `_agent`, alongside personal customizations under
`~/.gemini/config/skills`, `~/.gemini/config/plugins`, and `~/.agents/skills`.

| Remedy | Hides | Leaves visible | Caveat |
| --- | --- | --- | --- |
| Set `"userSettings": { "enablePersonalCustomizations": false }` in `~/.gemini/antigravity-cli/config.json` | Global `~/.gemini/config/{skills,plugins}` and `~/.agents/skills` | Workspace `.agents`/`.agent`/`_agents`/`_agent` roots | Applies globally until re-enabled. |
| A clean `HOME` | Global `~/.gemini/config` and `~/.agents/skills` | Project workspace roots and authentication configured inside the workspace | Auth tokens in `~/.gemini` must be re-provided via environment credentials. |
| Disable conflicting plugins in `~/.gemini/antigravity-cli/config.json` (`plugins.<name>.enabled = false`) | That global plugin's skills | Other global customizations and workspace roots | Does not hide un-packaged global skills. |
| Move or rename the conflicting directory | That direct skill or plugin source | Every other source | Required for ancestor workspace skills above the task env. |

Codebase tasks default to keeping project skill directories; set `codebase.exclude_skill_sources: true`
when `.agents/skills`, `.agent/skills`, `_agents/skills`, or `_agent/skills` inside a repository
should not contaminate comparisons. Workspace customizations override personal ones on collision.

## Declare isolation honestly

After excluding every reported source from every initial and resumed eval-agent command, record the
result in a descriptor layer:

```toml
label = "claude-code"

[shadow]
isolates_live_sources = true
```

The declaration covers only `operator-environment` findings. It does not claim that skills sourced
from the task codebase are isolated. Use `codebase.exclude_skill_sources: true` for that separate
policy when project skills should not participate; see `eval-magic docs codebase`.

The declaration does not disable detection. `plugin-shadow.json` retains every source and its
intrinsic severity as provenance. `run` presents operator-environment findings as informational,
and `aggregate` omits those warnings only while no transcript evidence contradicts the declaration.
Codebase-sourced findings remain warnings regardless of this descriptor setting.

The declaration is written from the descriptor resolved at prep time, so the remedy must ride along
with every follow-up. When the descriptor arrives via `--harness-file`, the generated RUNBOOK.md
and Next: commands re-emit the flag — follow them verbatim. Dropping it silently reverts to the
un-overlaid descriptor while the declaration stands, the comparison-invalid state this guide exists
to prevent. `dispatch` and `ingest` compare the resolved descriptor against the digest `run`
records in `conditions.json` and warn when the two differ. A deliberate descriptor edit is
accepted with `--accept-harness-drift`; see `eval-magic docs byoh`.

Do not set it when:

- Any reported source remains discoverable.
- A scripted resume command lacks the remedy.
- Codex uses `--disable plugins` but the report also names a direct skill directory.
- OpenCode uses an external-skill switch but the report names an `.opencode` source.
- You have not verified every rendered eval-agent command.

Partial isolation does not qualify.

## Verify the result

From the iteration directory, read `plugin-shadow.json` after `ingest`:

```sh
jq -r '.findings[] | "\(.skill_name): \(.resolved_severity // "not verified")"' \
  plugin-shadow.json
```

The outcomes mean:

- `isolated`: every expected cell reported a roster and none loaded the source.
- `comparison-invalid` or `warning`: a dispatch loaded the source or the evidence could not settle
  the finding.
- No `resolved_severity`: the harness cannot report a roster or ingest has not run.

Refuting a finding requires evidence from every expected cell. One confirmed load is enough to keep
the warning. A missing transcript never proves isolation.

Claude Code stream JSON includes a session-opening `{"type":"system","subtype":"init"}` record.
From one task's `outputs/` directory, inspect it directly:

```sh
jq 'select(.subtype == "init") | {plugins, skills}' claude-events.jsonl
```

For `plugins` and `skills`, an empty array is positive evidence that no entries of that type loaded.
Check the specific runtime ID rather than the total list length because staged and bundled skills
remain present. Scripted runs produce an init record under each `turn-N/`; inspect a resumed turn
as well.

`mcp_servers` is the exception. The init event is written before account connectors attach, so an
empty `mcp_servers` there does not show that none loaded. Claude Code later writes
`commands_changed` events, whose `mcp__<server>__<prompt>` commands reveal servers that provide
prompts. `session-surface.json` combines both events, so read `mcp_servers` there instead of from
the init record. Treat it as a lower bound: a server that provides only tools may not show. Each
entry carries the `status` the init event reported; servers that are `failed`, `needs-auth` or
`disabled` are recorded but do not trigger the `ingest` warning.

Codex, OpenCode, Cline, and Antigravity captures do not provide the equivalent roster used by
eval-magic. They report no MCP servers either, so `ingest` writes no `session-surface.json` for
them and cannot say whether one loaded; check each harness's own MCP configuration. Verify those
harnesses by checking the eval-agent command `dispatch-manifest.md` says the runner will spawn,
then use `isolates_live_sources` to record the operator assertion.

### `claude plugin list` does not prove isolation

`claude plugin list` reports installed plugins, not what one dispatch loaded. It does not accept the
dispatch's setting-source selection. A plugin can appear there and remain absent from the dispatch,
or the reverse. Use the dispatch's init event.

## Treatment skills are copies

`skill_name` in the `evals/evals.json` file accepts either one skill name or an ordered,
non-empty list:

```json
{
  "skill_name": ["review-workflow", "review-verification"],
  "evals": [
    {
      "id": "review-change",
      "prompt": "Review this change.",
      "expected_output": "A prioritized review."
    }
  ]
}
```

With a list, `--skill` selects the eval owner: the member whose `evals/` directory supplies the
definitions and overlay files, and whose name owns the workspace and promotion destination. The
owner must appear in the list. A suite that belongs to no member, such as a whole-plugin suite,
lives in its own directory instead; see "A suite outside every skill" below. `--stage-name` is unavailable because one override cannot name
several staged skills. `--neutral-prompt` does work with a list: each member is staged under its
own name.

Every treatment member is copied into the eval home before any dispatch runs, and each condition
stages from those copies. Mode A stages all treatment members in `with_skill` and none in
`without_skill`. Other siblings from `--skill-dir` remain ambient in both arms. Mode B snapshots
and stages the complete set in both revisions. A scalar `skill_name` retains the existing
single-skill paths and artifacts.

Each copy is the working tree as it sits on disk, not a checkout of a commit. Evaluating an
uncommitted revision is the ordinary case, and in a `--mode revision` run the edit under test is
uncommitted by definition. What the run measured is recorded rather than inferred in
`conditions.json`, each `run.json`, `benchmark.json`, and the `BASELINE.md` file written by
`promote-baseline`:

```sh
jq '.skill_source' conditions.json
```

`dirty: true` means the recorded revision alone does not identify what ran. Commit the treatment
skills before a run whose result you intend to publish. Uncommitted changes under a skill's
`evals/` directory do not set `dirty`: that directory is never staged, so it is not part of what
ran.

The copy freezes the treatment, not the assertions. `grade` reads `assertions` and
`skill_should_trigger` from the live `evals/evals.json` and everything else from the copy, because
the judging loop authors assertions from the run's own evidence, after the dispatch they grade.
Each `grading.json` records which file supplied its assertions. See `eval-magic docs judging`.

Ambient skills staged by `--skill-dir` are copied the same way, and the roster is captured once
when the run resolves. For a multi-skill treatment, `skill_source.eval_owner` names the owner and
`skill_source.skills` records every treatment member's resolved source and revision. The
`siblings` field, when present, names ambient skills staged in both arms.

The eval home sits outside the skill's own repository: under `$XDG_DATA_HOME/eval-magic`
(or `~/.local/share/eval-magic`), in a directory named for the skill directory it serves.
`run` prints the path it chose, and every command it suggests carries `--workspace-dir`,
so there is nothing to remember. `EVAL_MAGIC_WORKSPACE_DIR` moves the default;
`--workspace-dir` overrides both.

Copying does not remove the live directories from the machine, so a dispatch can still read one by
absolute path. `detect-stray-writes` checks every treatment source and reports that as a live-source
read. `aggregate` carries it into `validity_warnings` for the same reason a discoverable plugin
copy is carried there: the arm may not be comparing what it claims to.

The check compares resolved paths, so a symlinked route to a live directory is reported like the
direct one. Aliases are the ordinary case rather than an evasion: on macOS `$TMPDIR` sits under
`/var`, itself a link to `/private/var`, so a dispatch that builds an absolute path from its own
environment spells one directory a different way than the runner recorded it.

## A suite outside every skill

A list in `skill_name` still needs an owner: the member whose `evals/` directory holds the suite. A
suite for a whole plugin belongs to no single member. Keep it in its own directory, beside the
skills rather than inside one, and name it with `--evals-dir`:

```text
plugin-repo/
├── skills/
│   ├── review-workflow/       SKILL.md, plus evals/ for its own per-skill suite
│   └── review-verification/
└── evals/
    └── plugin/                evals.json, overlay files, calibration/, baseline/
```

```sh
eval-magic run --skill-dir skills --evals-dir evals/plugin
```

`--evals-dir` needs `--skill-dir` and excludes `--skill`. `--skill-dir` supplies the skills, the
suite's `skill_name` is the whole treatment, one name or a list, and no member owns the suite.
Every other skill in `--skill-dir` is ambient in both arms, as in any `--skill-dir` run. Each
skill's own `evals/` is still never staged.

The suite directory takes the place of a skill's `evals/` everywhere a suite is read:

- Every relative path the suite declares resolves against it: overlay `files` and `files_root`,
  `setup_files`, `starting_state` files, `plan_source`, mutation sources and a relative
  `codebase.path`. `setup` and `baseline_check` commands get it as `EVAL_MAGIC_EVALS_DIR`. See
  `eval-magic docs codebase`.
- `run` freezes a copy of it at `.suite/` in the iteration, beside `.skills/`, without its
  `calibration/`. Overlays come from that copy, and `grade` reads everything but `assertions` and
  `skill_should_trigger` from it, just as it reads a skill copy's `evals/`. Assertions still come
  from the live `<evals-dir>/evals.json`.
- `calibrate` reads its fixtures from `<evals-dir>/calibration/`, and `promote-baseline` writes to
  `<evals-dir>/baseline`.
- The suite names the workspace namespace: its directory name plus a digest of its path, such as
  `plugin-1a2b3c4d`, so two suites named `plugin`, or a suite and a skill named `plugin`, keep
  separate iterations.

The records name the suite, never a skill. `conditions.json`, each `run.json` and `benchmark.json`
carry `skill_source.suite`: the suite's name, path, revision and `dirty` state. Uncommitted changes
under its `baseline/` and `calibration/` do not set `dirty`. `skill_source.eval_owner` is absent.
For a list, `skill_source.skills` records every member, and the flattened fields describe the
first one. `BASELINE.md` takes its title from the suite's name and adds an `Eval suite` row.

Pass the same `--skill-dir` and `--evals-dir` to every later command. Each command `run` prints,
and every command in `RUNBOOK.md`, carries both. `eval-magic validate --evals-dir
evals/plugin` checks the suite; add `--skill-dir skills` to also check that every member it names
is a skill there. `snapshot` with the same two flags captures every member for a `--mode revision`
run.

A suite inside a skill directory but outside that skill's `evals/` is refused: staging copies
everything else in the skill into the task environment, where the agent could read every assertion.

To compare a whole plugin with a session that has no plugin at all, add `--bootstrap-scope
treatment`, described next.

## Session-start context and its scope

`eval-magic run --bootstrap <file>` inlines a Markdown file at the top of a dispatch prompt,
inside a `<session-start-context>` block. Both prompt styles use the same wrapper.
Any attribution to a plugin must come from the file itself.
By default (`--bootstrap-scope all`) every condition receives it. A condition that does not load
the treatment receives a copy with each treatment skill's bullet removed (a line such as
``* **`my-skill`**`` and its indented continuation lines); any other text about the treatment
still reaches that arm.

When the file belongs to the treatment, the control should not see it at all. A whole-plugin eval
is the usual case: its bootstrap is the plugin's own session-start text, and its control is
meant to have no plugin. Delivering the file to that control makes it a partial plugin run, and
the control shifts every time the bootstrap is revised. `--bootstrap-scope treatment` gives the
file only to conditions that load the treatment skill set:

| Mode | Gets the bootstrap under `--bootstrap-scope treatment` |
| --- | --- |
| `new-skill` | `with_skill` only |
| `revision` | `old_skill` and `new_skill`, since each loads a version of the treatment |

A condition without the treatment then carries no `<session-start-context>` block, and its prompt
reads exactly as a run without `--bootstrap` would build it, including the `No skill is loaded.`
line when it has no inventory. The scope works with `--neutral-prompt`, with a multi-skill
treatment and with `--no-stage`, where the treatment is inlined rather than staged.

`conditions.json` records `bootstrap_scope` (`all` or `treatment`) whenever the run had a
bootstrap, and `promote-baseline` adds a `Bootstrap scope` row to `BASELINE.md`. A run without
`--bootstrap` records neither; `--bootstrap-scope` without `--bootstrap` is rejected.

## Staged skill names

Built-in harnesses stage `widget-audit` as `local-widget-audit`. The identifier stays the
same across iterations, repetitions and both arms of a revision comparison. Each task has a
private directory. The alias helps distinguish the staged copy from an installed `widget-audit`.
A live copy named `local-widget-audit` can still conflict. Check `plugin-shadow.json` for
collisions under either name.

OpenCode and Antigravity normalize names to lowercase letters and digits separated by single
hyphens. When the spelling changes or the generated name would exceed 64 characters, they
reserve room for a hyphen and eight hex digits derived from the original name. For example,
`widget_audit` becomes `local-widget-audit-214f579f`. If two destinations still coincide,
including a sibling's directory, `run` reports both names before staging. `--dry-run` checks
these conflicts too. Project-owned directories have separate backup and restore rules
described in `eval-magic docs codebase`.

Use `--stage-name` to supply a verbatim identifier for a single scalar skill staged in only
one arm. It refuses to replace an occupied directory. Use `--neutral-prompt` for real names
and reduced prompt framing. These options conflict. With `--no-stage` the runner inlines
the treatment and skips directory staging. Custom naming templates can include the iteration
and condition key (see `eval-magic docs byoh`).

## Neutral dispatch prompt

By default the dispatch prompt tells both arms that the task is a skill evaluation, lists the
overlay files, and tells the treatment arm which identifier its skill is staged under and where
its `SKILL.md` is. `eval-magic run --neutral-prompt` removes that text:

- the "single test case for a skill evaluation framework" opener, in both arms;
- the `Codebase overlay files:` list, in both arms. The files are still placed in the
  environment, so the eval's `prompt` must name any file the agent needs;
- the `No skill is loaded.` line a skill-free arm carries when it has neither an inventory nor
  a `--bootstrap` file;
- the sentences that name the staged identifier and the fallback path to the staged `SKILL.md`.

So that the harness resolves the skill without being told an identifier, every skill under test
is staged under its real name (for example `.claude/skills/my-skill/`) instead of the
generated identifier. The skill stays in the available-skills inventory, because that
listing is the treatment. The flag works in both modes, with a multi-skill treatment, and on
every built-in harness. It is mutually exclusive with `--stage-name`, and `conditions.json`
records `neutral_prompt: true`.

What stays: the `Task environment:` and scratch lines, the `Instructions:` block, the
`User request:` label, and the path of the prompt file the harness is told to read. The option
reduces what a dispatch discloses; it does not make a dispatch indistinguishable from real use.

### Real names and live copies

A real name can collide with a live copy of the same skill:

- On Claude Code a user-scope skill of the same name takes precedence over the project skill,
  so the staged copy can be the one that does not load. A live copy of the subject is a
  `comparison-invalid` finding under either naming, because the control arm can load it; the real
  name adds no further kind of finding, and `plugin-shadow.json` reports it the same way.
- On Claude Code a transcript cannot prove a live direct copy absent from the treatment arm,
  because the staged copy advertises the same runtime id. Exclude the live copy with the
  remedies above, then declare it with `isolates_live_sources`.
- A plugin copy keeps its namespaced runtime id (`<plugin>:<skill>`), so it stays verifiable.
- A codebase that already owns `.claude/skills/<name>` has it backed up while the run stages the
  evaluated copy and restored at teardown, as it does for a generated slug.

A harness that restricts skill names (OpenCode and Antigravity: lowercase letters, digits and
single hyphens, at most 64 characters; Cline: lowercase letters, digits, hyphens and
underscores) fails the run with that rule rather than renaming the skill.

## Subject prompt delivery

The default dispatch passes a reference to the prepared prompt file. An opted-in harness descriptor
can deliver the contents of each task's `dispatch_prompt_path` as the initial user message on stdin.
Prompt delivery is an evaluation condition. Keep it consistent across runs when comparing an
unrelated treatment.

`run` reports the selected method, and `dispatch` reports the method frozen in `dispatch.json`.
Prepare a fresh iteration to switch methods. Missing or unreadable input fails the task before
launch when stdin delivery is configured. See `eval-magic docs byoh` for the two encodings and
the Claude Code overlay.

## The task repository is a separate boundary

Skill-source isolation is about what a dispatch can *load*. The task repository is about what it can
*reach*: every dispatch runs in its own private environment, a Git repository with no remotes and
hooks disabled, marked with `refs/eval-magic/baseline` at the state the agent started from. That
codebase-backed boundary holds for every eval; task-specific `files` are overlays on the sourced
tree. See `eval-magic docs codebase`.

The two are independent. An environment can be a faithfully isolated repository while the dispatch
still loads a live skill source, and a shadowed skill is not made safe by the repository boundary.

## What an environment's path reveals

A dispatch can read its own working directory, so the path must not say which arm it is in or which
skill is under test. Each environment lives at:

```text
<workspace>/.envs/i<N>-<hash>/env-<group>-<key>[-run-<k>]/
```

`<N>` is the iteration number. `<hash>` is a short digest of the skill name that keeps skills and
iterations sharing one workspace apart. `<key>` is the condition's `blind_key` from
`conditions.json`. Neither the skill name, the `iteration-N` directory nor a condition name appears
in the path. Find an environment through `tasks[].eval_root` or `groups[].envs[].dir` in
`dispatch.json`.

That closes the routes by which a path reaches the agent: `pwd`, the `Task environment:` line, the
first message (`.eval-magic-outputs/task/dispatch-prompt.txt`), `git config` and `git reflog` name
nothing about the arm or the skill.

Cell directories, where a judge's evidence and verdicts are kept, are named by the same key:
`eval-<id>/<key>/`. To open one by hand, take its path from `dispatch.json`
(`tasks[].run_record_path`) or the key from `conditions.json`. A judge does not run in one: it runs
from a scratch directory of its own that holds copies of the cell's judge files. A responder
starts with only its prompt in a fresh directory under `<workspace>/.responders/<scope>/`.
See "What the responder is shown" in `eval-magic docs conversations`.

The write guard restricts agent writes and permits reads. Judges and responders run without it.
Any of these processes can find the skill's directory in the workspace root if its harness lets
it list the parents of its working directory. `<workspace>/<skill>/iteration-N/`
holds `conditions.json`, which maps each key to its condition, along with `dispatch.json` and the
skill copy (without its calibration fixtures). A judge's working directory is
`<workspace>/.judges/<scope>/j<hash>/`, which holds none of those files; see "What a judge can
read" in `eval-magic docs judging`. The workspace root is named for the skills directory plus a
digest, so a skills directory named after one skill carries that name into the root. Keys are a
stable digest of the skill, the iteration and the condition, not a secret. Closing these reads
takes read denial in the harness sandbox, which eval-magic does not provide.

A treatment arm contains the skill being tested and a skill-free control omits it. An agent
that recognizes the skill can infer which arm it is in.

## When a source cannot be isolated

Do not declare isolation. Retain the validity warning as the record of a known threat. A symmetric
sibling collision can still support a qualified comparison, but a subject collision or asymmetric
sibling collision requires another run after the source is excluded.
