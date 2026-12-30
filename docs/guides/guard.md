# Configuring guarded commands

> **Audience:** eval authors deciding which development commands an agent may run inside a task
> environment.

The write guard combines a fixed containment boundary with an eval-authored command policy. Use
the `guard` field in the `evals.json` file to grant the tools or command prefixes a task needs.
Without an explicit `guard` field, eval-magic detects packaged profiles from the staged task tree.

## Understand the two policy layers

Containment checks run before command allowances. A command policy cannot override these checks.
A command that violates both layers is denied once, with a verdict that names each blocking reason,
so the denial never points at a fix that cannot unblock the command:

- Direct write and patch tools must target the task environment.
- Shell redirects and `tee` targets must resolve inside the task environment. A command inside an
  unquoted group `( … )` or `$( … )` substitution is read as a command of its own, so a redirect,
  Git command, or recognized mutation there is checked like any other.
- Remote Git mutations and repository-routing escapes are blocked.
- `git worktree add` and `git worktree move` must place their working tree inside the task
  environment. The path is the first positional argument after `add`, or the destination (the last
  positional argument) after `move`, resolved from the effective directory (`git -C <dir>`
  included). A path outside the environment, a dynamic path (variable, command substitution, glob),
  or a missing path is denied. A worktree created inside the environment is allowed, and its work is
  measured as its own diff (`eval-magic docs codebase`).
- `EnterWorktree`, the Claude Code tool that creates or enters a linked working tree, follows the
  same containment. A call with a `name` is allowed: the tool creates the working tree under
  `.claude/worktrees/` in the task environment's own repository. A call with a `path` is allowed
  only when the path resolves inside the task environment, from the directory the call runs in.
  Any other `path` is denied.
- Recognized package, build, and edit destinations must stay inside the task environment. Global
  and user installation modes are blocked unless the classifier can prove an in-task destination.
- Recognized filesystem mutations must stay inside the task environment. The classifier reads
  `touch`, `mkdir`, `rm`, `cp`, `mv`, and `install`, resolving their operands and their
  `-t`/`--target-directory` destinations against the invocation directory; because `mv` unlinks
  what it moves, its sources are checked too. A glob or brace confined to one path component under
  an in-task directory is allowed, since it can only expand to entries of that directory; a
  variable or command expansion names no path and is blocked. The classifier also finds the command
  after leading shell reserved words such as `then`, `do`, `else`, and `!`, so
  `if test -f a; then cp a /outside/b; fi` is checked as a `cp`, and the command policy finds a
  claimed tool the same way.

These families are recognized for containment only. Creating a directory or copying a file inside
the task environment needs no allowance, so `guard` configuration is unchanged by them. The same
holds for in-place `sed` (`sed -i`, `sed --in-place`): its file operands must resolve inside the
task environment, and that check alone decides. A target outside the environment is denied, and
read-only `sed` (such as `sed -n`) is not a recognized mutation.

After those checks, the command policy handles recognized development mutations. A recognized
command that has no matching allowance is blocked. A tool claimed by `allow_commands` also has its
other subcommands blocked. Commands that neither the containment classifier nor the command policy
recognizes can run. The post-run audit uses the same shell classifier and can miss the same commands.

The guard governs the agent's tool calls from dispatch on. An eval's `setup` and `baseline_check` are
run by `eval-magic run` itself, outside the guard, with the operator's own environment, so neither
layer applies to them (`eval-magic docs codebase`). A remote that `setup` adds stays in the
environment, but the armed guard denies every remote Git operation, so the agent can use it only in
a `--no-guard` suite.

## Choose the configuration scope

A config-level `guard` field is the default for every eval:

```json
{
  "skill_name": "rust-maintainer",
  "guard": {
    "allow_tools": ["cargo"]
  },
  "evals": [
    {
      "id": "repair-workspace",
      "prompt": "Repair the workspace and run its tests.",
      "expected_output": "The workspace tests pass."
    }
  ]
}
```

A per-eval `guard` field completely replaces the config-level field. It does not merge with it.
Even an empty object disables the config default and automatic profile detection for that eval:

```json
{
  "skill_name": "web-maintainer",
  "guard": {
    "profiles": ["language/javascript"]
  },
  "evals": [
    {
      "id": "serve-next-app",
      "prompt": "Start the development server.",
      "expected_output": "The server starts.",
      "guard": {
        "allow_commands": ["npm run dev"]
      }
    }
  ]
}
```

Any explicit `guard` field disables automatic detection. When it names `profiles`, only those
profiles are expanded.

## Choose allowance granularity

The `guard` object accepts three arrays:

- `allow_tools` contains executable basenames. An entry such as `cargo` permits all Cargo
  subcommands after containment checks. On Claude Code it also names the MCP tools the agent may
  call; see "Control native tools".
- `allow_commands` contains one literal shell command per entry. Each entry is a token prefix, so
  `cargo test` permits `cargo test --workspace` but not `cargo build`.
- `profiles` contains packaged profile IDs. Profile commands are added to `allow_commands`.

Command rules cannot contain pipes, separators, redirects, variable expansions, or command
substitutions. Eval validation also checks these restrictions inside literal shell scripts passed
with `-c` or a flag cluster such as `-lc`. Matching normalizes an executable path to its
basename, skips leading environment assignments and shell reserved words, and understands the `env`,
`command`, `exec`, `nice`, and `timeout` wrappers. A literal command passed to `sh`, `bash`, `dash`,
`ksh`, or `zsh` with `-c`, or with a flag cluster that contains `c` such as `-lc`, is matched
recursively. Commands inside an unquoted `( … )` group or `$( … )` substitution are matched as
segments of their own. Every segment of a compound command must be allowed independently.

The guard can identify a command even when a leading assignment has a variable or glob in its
value. With only `npx --version` allowed for `npx`, both `HOME="$PWD/tmp/home" npx --version` and
`env HOME="$PWD/tmp/home" npx --version` match. Other `npx` subcommands still need an allowance.
The guard checks output redirects separately from command arguments. For example, in
`cp src dst 2>tmp/log` it checks both `dst` and `tmp/log` against the task environment.

For example, this policy permits the listed Next.js lifecycle scripts but claims no other npm
subcommands:

```json
{
  "guard": {
    "allow_commands": [
      "npm run dev",
      "npm run build",
      "npm run start"
    ]
  }
}
```

With that policy, `npm run dev -- --hostname 127.0.0.1` is allowed and `npm install` is blocked.
Use `allow_tools` only when every subcommand of the tool is appropriate for the eval.

## Use packaged profiles

Packaged profiles provide lightweight defaults. Detection is recursive, so a frontend and backend
in the same task environment can activate multiple profiles. The detector skips `.git`,
`.eval-magic-outputs`, harness configuration and staged-skill directories, `target`,
`node_modules`, and `.venv`.

The packaged profiles are:

- `language/rust` is detected from `Cargo.toml`. It allows `cargo build`, `check`, `test`, `run`,
  `fmt`, and `clippy`.
- `language/javascript` is detected from `package.json`. It allows npm install, CI, test, build,
  dev, start, lint, and typecheck commands, plus corresponding pnpm, Yarn, and Bun install, add,
  test, build, dev, start, lint, and typecheck commands. It also allows `run <script>` for any
  script name, `exec`, the listing commands (`npm ls`, `pnpm ls`, `yarn list`, `bun pm ls`), and the
  read-only `npm view` and `npm pkg get`. The profile does not read `package.json` to check that a
  script exists: a script body is shell the agent can edit, so a name check adds no containment, and
  the policy is frozen before the run starts.
- `framework/nextjs` is detected when `package.json` declares a `next` dependency. It allows npm,
  pnpm, Yarn, and Bun dev, build, and start scripts, plus direct `next` invocations through
  `pnpm exec` and `yarn`. It does not restrict `npx` or `bunx`: a profile row for a tool denies every
  other use of that tool, and no packaged profile has one for them, so only the containment checks
  apply to them.
- `language/python` is detected from `pyproject.toml`, `setup.py`, or a
  `requirements*.txt` file. It allows pip installs, Python module invocations for pip, build,
  pytest, and unittest, and direct `pytest`.

Name profiles explicitly when the files in the task tree are not the policy you want:

```json
{
  "guard": {
    "profiles": ["language/javascript", "framework/nextjs"],
    "allow_commands": ["npm run integration"]
  }
}
```

Explicit commands and expanded profile commands are deduplicated in the effective policy.

## Control native tools

On Claude Code the guard hook also receives MCP tools and `EnterWorktree`, besides `Bash` and the
file-editing tools. Other harnesses declare no such tools, so this section does not apply to them.

MCP tools are denied by default. The eval agent runs without permission prompts, and
`ENABLE_CLAUDEAI_MCP_SERVERS=false` removes only the account-level claude.ai connectors. MCP servers
from plugins, from your user configuration, and from the project still load, so the guard is the
only check on them. Every tool whose name starts with `mcp__` is refused unless `allow_tools` names
it:

```json
{
  "skill_name": "issue-triage",
  "guard": {
    "allow_tools": ["mcp__github"]
  },
  "evals": [
    {
      "id": "file-the-bug",
      "prompt": "File an issue for the failing test.",
      "expected_output": "An issue is filed."
    }
  ]
}
```

An entry is one tool name (`mcp__<server>__<tool>`) or a whole server (`mcp__<server>`), matched at
the `__` boundary. `mcp__github` allows `mcp__github__create_issue` and every other tool of the
`github` server; it does not allow `mcp__githubx__create_issue`. A plugin's server is named
`mcp__plugin_<plugin>_<server>`. The guard does not read what an allowed tool does, so an allowance
grants the whole tool. A denied call reads:

```text
eval guard: blocked mcp__github__create_issue (MCP tools are not permitted in this environment)
```

Any explicit `guard` field, even one that lists only `allow_tools`, turns off automatic profile
detection, and a per-eval `guard` field replaces the config-level one. Name `profiles` beside
`allow_tools` when the eval also needs a packaged profile.

To load the claude.ai connectors for a run, pass `--agent-env ENABLE_CLAUDEAI_MCP_SERVERS=true`
(see `eval-magic docs isolation`). Their tools are MCP tools like any other, so the guard denies
them unless `allow_tools` names them.

`EnterWorktree` is checked as described under "Understand the two policy layers". `ExitWorktree`,
the `Agent` tool, and the MCP resource readers (`ListMcpResourcesTool`, `ReadMcpResourceTool`) are
not checked: none of them places a working tree or writes a file outside the task environment.

## Audit the effective policy

The run preflight resolves harness support, staging, `--guard`, and `--no-guard` into one effective
preparation state. `run` records that state as `guard_armed` in `conditions.json`, mirrors it as `guard` in
`dispatch.json`, and carries it into `benchmark.json`. The `BASELINE.md` file written by
`promote-baseline` renders the value as `true` or `false`; a historical conditions file without the
field renders as `unknown`, not `false`.

Each task in `dispatch.json` records its fully expanded `guard_policy`. The armed marker records the
same policy as `guardPolicy`, so the live hook and the campaign plan cannot resolve defaults
differently. `detect-stray-writes` reads the frozen task policy from `dispatch.json` and applies the
same classifier after the run. A legacy dispatch without `guard_policy` uses an empty command
policy rather than guessing which defaults applied.

A command-policy denial names the refused segment of a compound command, so the agent can tell
which part to change:

```text
eval guard: blocked Bash (command not allowed by eval guard policy: `npm install left-pad`)
```

The segment is shown with its words joined by single spaces, and is cut at 120 bytes with a
trailing `…`. Containment denials name their reason but not the segment.

Every task environment gets an empty `tmp/` directory when `run` sets it up, guarded or not. It is
the scratch directory that the dispatch prompt and the denial message for out-of-environment
redirects point to, and Git ignores it.

Command matching is by token prefix: an `allow_commands` entry allows every command that starts
with those tokens, so `npm run` allows `npm run <anything>`.

## Interpret shell warnings

The guard and `detect-stray-writes` share a scanner. When an executable name depends on expansion,
as in `"$CHECKER" --version`, the scanner cannot tell which tool's policy applies. The live guard
allows the call unless another check blocks it. For example, an out-of-bounds redirect still
blocks the call.

During `ingest`, `detect-stray-writes` records one **unresolved executable** warning per affected
shell call in `stray-writes.json`, alongside any containment or command policy finding. Use the
reported ordinal to find the command in that run. The warning alone cannot tell you whether
the command wrote a file or the guard blocked it.

The position of the expansion matters. In `MODE="$MODE" cargo test "$FILTER"`, the scanner can
identify `cargo` and check its arguments against the policy. A literal tool such as `my-checker`
can also run if no rule covers it. Neither case triggers an unresolved executable warning.

If this comes up in an ordinary workflow, you can
[file a GitHub issue](https://github.com/slowdini/eval-magic/issues/new) with a sanitized example
of how the command names the executable and which tool you intended to run. Omit secrets and
private paths. [Report vulnerabilities privately](https://github.com/slowdini/eval-magic/security/advisories/new).

A clean audit means the scanner found no issues in the recorded calls it could check. It cannot
establish that every tool was identified or that all writes stayed inside the task environment.
Check for missing transcripts and skipped checks before interpreting the result.

The scanner uses heuristics. It reads unquoted `( … )` groups and `$( … )` bodies, and it
unwraps a shell run with `-c` or a flag cluster that contains `c`. It does not read a substitution
inside double quotes or backticks, a script file, or a shell started with an option that takes an
argument before `-c` (`bash -o pipefail -c`). Neither the guard nor `detect-stray-writes` expands
variables to identify an executable. Use literal executable names for predictable matching.

The command policy is not a complete shell sandbox. Keep task environments isolated, inspect guard
denials and stray-write findings during ingest, and use narrow `allow_commands` entries when the
eval does not need every operation a tool exposes.

## Check guards left by retained iterations

OpenCode loads `.opencode/plugins/write-guard.js`, Cline loads
`.cline/plugins/write-guard/index.js` and Antigravity uses the `write-guard` group in
`.agents/hooks.json`. Teardown also recognizes the previous built-in plugin paths for
OpenCode and Cline. Keep the prepared descriptor and restoration manifest intact so
teardown can restore the original file at the path used during preparation.

Stop an iteration before running `teardown --iteration N` to disarm its task environments and
restore staging. Without `--iteration`, teardown selects the latest iteration and may reclaim
idle workspace artifacts. Keep preparation and a default workspace sweep from running together.

The report counts marker files with `active: true` and how many of those have expired. An expired
marker can still have a hook restoration manifest. An unavailable or invalid marker or
restoration path is reported as unknown. Check the named iteration's `RUNBOOK.md` when teardown
cannot verify its prep-time descriptor or guard files. The report describes the marker files on
disk. Hook loading and process liveness require separate checks.

## Read the denial records

For interactive Codex tasks, preparation stages a marker. Dispatch checks the marker and the
session hook before each turn, including resumed turns. It uses workspace-write with approvals
set to never and leaves project hook files in place. `--no-guard` omits this hook.

Fresh `run --codex-git-writes` tasks also use app-server. Dispatch checks the configured
Git permissions, the active thread profile and the exact enabled, trusted session hook
before sending each prompt. This leaves existing project hook files alone and grants
no trust to unrelated hooks. Managed-only policies or disabled hooks can prevent launch.
Check the turn's `codex-stderr.log` for the reason. A loaded hook alone cannot establish
that the host allowed a commit or the hook blocked a fetch. Run the separate control
in `eval-magic docs isolation` before scoring.

Ordinary CLI tasks require project-local configuration and hook review. The generated
trust bypass applies to those guarded tasks and to previously prepared private CLI
plans. Dispatch warns once for a selected guarded
Codex CLI batch because hook loading and enforcement are unverified. An empty denial log
records no guard denial and is inconclusive about enforcement. An operating-system sandbox
refusal is separate from a guard denial. A missing transcript item can leave the cause unknown.

Each denied call is recorded in `guard-denials.json`, one entry per denial under its task. An entry
holds the `timestamp`, `harness`, `tool`, and `reason` of the denial, the `resolved_targets` the
guard computed, and the `input_keys` of the tool call. File contents, patch bodies, and the values
of other tool inputs are never recorded.

A denial of a shell tool (`Bash` and its equivalents) also carries `command`, the denied command
text. It makes denials classifiable without reopening transcripts. The text is capped at 300 bytes;
a longer command is cut on a UTF-8 character boundary and ends with `…`, which counts toward the
300 bytes. Denials of other tools have no `command` field, and neither does a record written before
the field existed.

`permission-denials.json` lists every refusal the harness reported, the guard's own blocks
included. Its entries carry the same bounded `command` under the same rules: shell-tool denials
only, capped at 300 bytes, `…` marking a cut. A guard block therefore appears with its command in
both files. Codex reports some refusals only with the shell invocation it ran, so a Codex `command`
can read `/bin/zsh -lc pwd` where another harness reads `pwd`, and a multi-line Codex command is
recorded up to its first line.

Denial records include the dispatch round and, when reported, the native call ID.
Guard blocks are attributed to the guard for warning counts. A write or patch refusal is
attributed to plan mode when observations establish planning at invocation. A question or plan
that the eval's `interaction` policy declined is attributed to that policy. Unresolved
refusals and harness shell refusals stay in the harness count. See
`eval-magic docs conversations`.

Commands can contain secrets. Treat `guard-denials.json` and `permission-denials.json` with the same
care as the transcripts.

## Test a policy without recording denials

`eval-magic guard <marker>` is the hook the harness calls, and it appends every denial to the denial
log the marker names. Running it by hand against a live environment therefore adds entries to that
environment's report. Pass `--check` to test a policy safely:

```bash
echo '{"tool_name":"Bash","tool_input":{"command":"echo x > /etc/out"}}' \
  | eval-magic guard --check .claude/skills/.write-guard.json
```

`--check` reads the same payload from stdin and prints the same verdict with the same exit code, but
records no denial. An empty output means the call is allowed.
