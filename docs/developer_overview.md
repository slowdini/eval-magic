# Developer overview

> **Audience:** contributors changing eval-magic itself. For installed-tool usage, start with
> `eval-magic --help`; for harness authoring and dispatch isolation, run `eval-magic docs`.

eval-magic is a Rust CLI that builds reproducible skill-evaluation campaigns, hands dispatches to
an agent harness, ingests what happened, grades the results, and preserves the evidence needed to
compare conditions. This page is the repository map and documentation-placement policy for new
contributors. It deliberately points to authoritative code, schemas, generated artifacts, and
focused internal notes instead of duplicating their details.

## How an evaluation moves through the system

1. `eval-magic init` scaffolds an eval workspace next to a skill. Eval definitions describe the
   codebase, task, overlay files, assertions, conditions, run count, and — for a multi-turn eval —
   either scripted follow-up turns or a responder policy that derives them.
2. `eval-magic run` validates the configuration, resolves and copies the skill under test into the
   iteration, creates isolated task roots, stages the requested skill condition from that copy,
   snapshots the starting state, prepares each environment as declared (the `setup` command, then
   the eval's `starting_state` branch and uncommitted files, then the `baseline_check` command) and
   re-snapshots what that leaves behind, and writes `RUNBOOK.md`,
   `dispatch.json`, and related campaign artifacts. The iteration lives in the eval home, which defaults outside the skill's own
   repository (`workspace_root_from`, `src/core/context.rs`). The generated runbook—not a
   checked-in recipe—is the authority for dispatching that particular campaign.
3. `eval-magic dispatch` runs every task through the selected harness, `--jobs` at a time, each in
   its own private environment. A scripted conversation resumes one native harness session across
   its turns. Each task ends with a `conversation.json`, which is also what a rerun skips on.
4. `eval-magic ingest` reads the harness outputs, transcript evidence, guard denials, and final
   task state. Runner-owned deterministic checks and diff-scope evidence are collected here.
5. `eval-magic grade` evaluates runner-owned assertions, writes one bounded `judge-evidence.md`
   per recorded run, and emits one or more tasks for assertions that require an LLM. Every sample
   inlines the exact same bundle for its run. `eval-magic dispatch --judges` runs those judge tasks
   through the selected harness, each from its own scratch directory that holds copies of only that
   task's files (`src/cli/run/drive/judge_dir.rs`). `eval-magic calibrate` is the one command that
   judges supplied records instead of recorded runs; its results never enter an iteration's grading
   (`src/pipeline/grade/calibrate.rs`).
6. `eval-magic finalize` checks that required work is complete and writes the final per-run and
   benchmark artifacts. `eval-magic aggregate` combines campaigns when a larger comparison is
   needed.
7. `eval-magic teardown` removes staged skills and temporary guard configuration. Campaign
   artifacts remain available for audit and comparison.

Use each command's `--help` before changing a phase. It documents the current inputs, outputs,
preconditions, handoffs, and recovery commands.

## Repository map

- `src/main.rs` is the thin binary entry point; `src/lib.rs` exposes reusable crate logic.
- `src/cli/` owns argument parsing, user-facing help, command handlers, and presentation. Library
  modules return data and warnings; the CLI decides what to print.
- `src/pipeline/` owns campaign phases and artifact assembly.
- `src/adapters/` loads harness descriptors and implements the shared adapter boundary plus the
  few named capabilities that require harness-specific code. `src/adapters/interaction.rs` decides
  how to answer questions and review plans across a task. Each harness translates its own requests,
  delivers decisions and decodes its log for replay. The runner dispatches the responder.
- `src/sandbox/`, `src/workspace/`, and `src/validation/` own task isolation, filesystem/workspace
  mechanics, and configuration checks.
- `src/source/` resolves a declared source — a git URL and ref, or a local directory — to a commit,
  and materializes it as a tree. It knows nothing about what is being sourced, so both the codebase
  a task environment is built from and the skills under test resolve through it.
- `src/core/layout.rs` owns every on-disk name derived from a skill, an iteration and a condition,
  task-environment and cell directories included; build such names there and nowhere else.
  Environment directories live in `<workspace>/.envs/<scope>`, outside the iteration directory,
  and `eval-magic teardown` removes them with their iteration. Built-in skill aliases stay stable
  across conditions and iterations. A cell directory (`<iteration>/eval-<id>/<key>/`) is
  named by the condition's blind key too, so the paths into an iteration do not name the arm; it is
  always recomputed from the iteration directory and the condition, never read back from
  `conditions.json`. `promote-baseline` maps the keys back to condition names through
  `conditions.json`. A judge task runs from `<workspace>/.judges/<scope>/j<hash>`, beside `.envs/`
  and scoped the same way; the name digests the task's response path alone, so run cells and
  calibration cells follow one rule and the name carries nothing about the skill, eval, assertion
  or condition. Each responder consultation runs in a fresh temporary directory under
  `<workspace>/.responders/<scope>/`. Both roles write `verdict.json` beside `prompt.txt`.
  `src/core/verdict.rs` owns the instruction and collection rules. `eval-magic teardown`
  removes scratch left by either role.
- `schema/` contains the JSON schemas for user input and generated artifacts.
- `harnesses/` contains built-in descriptors, descriptor scaffolding, and embedded harness assets.
- `guard-profiles/` contains packaged command-policy defaults discovered and embedded by `build.rs`.
- `ignore-profiles/` contains packaged tool-ignore targets, discovered and embedded the same way:
  which ignore file a detected formatter or linter reads, so `run` can hide the framework's own
  staged files from a sourced codebase's tooling. A profile can carry `advice_when_missing`, the
  sentence `run` prints when the tool is detected but its ignore file is absent and may not be
  created. Both families detect through `src/core/tree_profiles.rs`.
- `profiles/` contains the `RUNBOOK.md` prose template, embedded in the binary.
- `tests/cli/` covers CLI and packaging contracts; `tests/run/` covers campaign behavior across
  the run boundary. Focused unit tests normally live beside the implementation.
- `docs/guides/` contains Markdown guides embedded in the binary. Other files under `docs/` are
  internal contributor notes.

## Sources of truth

When prose and a machine-readable or generated surface disagree, fix the prose against the
following authorities:

- `eval-magic <command> --help` for the installed CLI contract.
- The relevant file under `schema/` for accepted fields and serialized artifact shapes.
- Built-in and layered descriptor data for harness behavior. Use `eval-magic harness list` to see
  registered harnesses and `eval-magic harness show <label>` to inspect the resolved descriptor.
- A campaign's generated `RUNBOOK.md`, `dispatch.json`, and `dispatch-manifest.md` for the exact
  commands and handoffs of that run.
- Real harness `--help`, vendor documentation, and observed output for descriptor values. Never
  infer one harness's flags or event shapes from another harness.
- Tests and golden artifacts for behavior that crosses a module or CLI boundary.

## Platform support

| Tier | Platform | Verified by |
| --- | --- | --- |
| Supported | Linux, macOS, Linux inside WSL | the `ubuntu-latest` CI job |
| Unsupported | native Windows | — |

Windows users run the Linux build inside Windows Subsystem for Linux (WSL). Keep the binary,
repository, eval workspaces, and harness processes inside the same WSL environment. `dispatch`
passes workspace-owned absolute paths to harness command lines, so crossing from a native Windows
process into WSL would change the filesystem namespace and invalidate those paths.

Do not add native Windows accommodations or release targets. Preserve support for Windows-shaped
paths only where they are data read from artifacts or transcripts; those portable-data contracts
do not imply native Windows runtime support. `POSIX_TOOLING_REQUIREMENT` (`src/core/runtime.rs`) is
the single wording every user-facing Markdown surface reuses. `src/cli/help.rs` restates it for
clap by hand.

## Make and verify a change

Trace the user-visible behavior from the CLI handler into library-owned logic and artifacts before
editing. Add a focused failing test at the narrowest useful boundary, implement the change, then
run the focused test again. Cross-harness changes belong at shared descriptor, runner, or adapter
boundaries unless the evidence requires a named harness capability.

Development requires Linux or macOS with a POSIX shell. Windows contributors clone the repository
and run the complete toolchain inside WSL; native Windows development is unsupported. The dispatch
tests spawn `#!/bin/sh` harness stubs through the resolved shell and do not skip, so the suite
cannot pass without one. A dispatch test that forgets to stub its harness reaches a failing
stand-in for the CLI, not the real one. Tests needing symlink creation report a skip instead;
`EVAL_MAGIC_REQUIRE_POSIX_TOOLS=1` turns those skips into failures in CI.

Before handing work off, run:

```text
cargo fmt --check
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
git diff --check
```

Add schema checks, help snapshots, guide-contract tests, or golden-artifact verification when the
changed surface calls for them.

## Documentation policy

Documentation is a shipped feature. Put each fact on the surface where its audience will look:

1. **CLI help** (`src/cli/args.rs`, the `*_args.rs` files beside it, and `src/cli/help.rs`) is the
   primary discovery surface. Every command and flag needs enough context to use it correctly and
   find the next handoff.
2. **Shipped guides** are Markdown files directly under `docs/guides/`. `build.rs` discovers every
   `.md` file at compile time: the filename stem is the `eval-magic docs <topic>` name, the first H1
   is its listing title, and the complete file is embedded verbatim. Guide names must be ASCII
   kebab-case. Shipped output refers to guides with `eval-magic docs <topic>`, not repository paths.
3. **Generated run documentation** such as `RUNBOOK.md` is the authority for commands whose exact
   form depends on a campaign, harness, or model. Do not duplicate those recipes in static prose.
4. **Internal development docs** explain architecture, evidence, and maintenance contracts for
   contributors. They may link to repository paths, but installed-tool users must not depend on
   them.

Keep the README as a short landing page: what the tool is, how to install it, one successful first
run, and where to continue. Distill operational detail into CLI help or a shipped guide; retain
implementation evidence in an internal note.

## Internal guide index

- [Harness progressive enhancements](progressive-enhancements.md) defines the baseline adapter
  contract, optional enhancements, fallbacks, and contribution boundaries.
- [Antigravity notes](antigravity-notes.md), [Claude Code notes](claude-notes.md), [Cline notes](cline-notes.md),
  [Codex notes](codex-notes.md), and [OpenCode notes](opencode-notes.md) record harness-specific
  evidence and maintenance details.
- [Releases](../RELEASE.md) describes how a version reaches users: the release pull request, the
  draft release, the tag, and the workflows that publish the binaries and the crate.
- [Designing and interpreting evaluations](guides/evaluation.md) is the starting point for
  eval authors. `eval-magic docs evaluation` covers what to measure, when to run and how to
  read the results. Keep field definitions and command details in the linked reference guides
  and CLI help.
- [Shipped harness-authoring guide](guides/byoh.md) is the repository source for
  `eval-magic docs byoh`.
- [Shipped assertions guide](guides/assertions.md) is the repository source for
  `eval-magic docs assertions`. It is hand-written, one section per assertion type, and a test in
  `tests/cli/docs.rs` checks it against `schema/evals.schema.json`.
- [Shipped isolation guide](guides/isolation.md) is the repository source for
  `eval-magic docs isolation`.
- [Shipped codebase guide](guides/codebase.md) is the repository source for
  `eval-magic docs codebase`.
- [Shipped guard guide](guides/guard.md) is the repository source for
  `eval-magic docs guard`.
- [Shipped conversations guide](guides/conversations.md) is the repository source for
  `eval-magic docs conversations`.
- [Shipped judging guide](guides/judging.md) is the repository source for
  `eval-magic docs judging`.
- [Shipped calibration guide](guides/calibration.md) is the repository source for
  `eval-magic docs calibration`.
- [Shipped schema guide](guides/schemas.md) covers schema IDs and registry migration in
  `eval-magic docs schemas`.
