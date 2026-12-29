<p align="center">
  <img src="assets/readme.png"
    alt="eval-magic — Prove your skills actually work with structured, iterative eval loops"
    width="845" />
</p>

<p align="center">
  <a href="https://github.com/slowdini/eval-magic/actions/workflows/after-merge.yml"><img
    src="https://img.shields.io/github/actions/workflow/status/slowdini/eval-magic/after-merge.yml?branch=dev"
    alt="CI status" /></a>
  <a href="https://app.codecov.io/gh/slowdini/eval-magic"><img
    src="https://codecov.io/gh/slowdini/eval-magic/branch/dev/graph/badge.svg"
    alt="Code coverage" /></a>
  <a href="https://github.com/slowdini/eval-magic/releases/latest"><img
    src="https://img.shields.io/github/v/release/slowdini/eval-magic"
    alt="Latest release" /></a>
  <a href="https://crates.io/crates/eval-magic"><img
    src="https://img.shields.io/crates/v/eval-magic"
    alt="eval-magic on crates.io" /></a>
  <a href="./LICENSE"><img
    src="https://img.shields.io/github/license/slowdini/eval-magic"
    alt="License: MIT" /></a>
</p>

# eval-magic

**A CLI for measuring whether an agent skill changes behavior.**

eval-magic runs the same task in two controlled conditions—such as a new skill versus no skill, or
an edited skill versus its previous version—and grades both results against shared assertions. It
builds isolated task workspaces, stages skills, dispatches the agent sessions itself, ingests
transcripts and final state, and produces comparison artifacts. It drives Antigravity,
Claude Code, Cline, Codex, OpenCode, or a descriptor-backed harness of your own.

The installed CLI is the primary manual. Start with `eval-magic --help`, and use
`eval-magic <command> --help` whenever you reach a new phase.
Read `eval-magic docs evaluation` to decide when to run, design cases and interpret results.

## Install

eval-magic supports Linux and macOS. On Windows, install and run eval-magic inside Windows
Subsystem for Linux (WSL); native Windows is unsupported. Keep the repository, workspace, and
harness commands inside the same WSL environment.

Git and a POSIX shell are required. Set `EVAL_MAGIC_SH` to select a specific `sh`.

Install the prebuilt binary for your platform from the latest
[GitHub release](https://github.com/slowdini/eval-magic/releases):

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/slowdini/eval-magic/releases/latest/download/eval-magic-installer.sh | sh
```

Or install with Homebrew, which updates it with `brew upgrade`:

```bash
brew install slowdini/tap/eval-magic
```

Or build and install from crates.io:

```bash
cargo install eval-magic
```

Confirm the installation with `eval-magic --version`.

## Quickstart

Start in a skill directory containing `SKILL.md`:

```bash
cd path/to/my-skill
eval-magic init
```

`init` creates `evals/evals.json` with one valid seed case and the pinned Weeknight example
codebase. Use `eval-magic init --help` to select another URL, local path, or the current directory,
and use `eval-magic docs codebase` for project selection and provenance details. Edit the prompt
and expected behavior to describe a realistic task, add concrete assertions as the eval matures,
then check the file:

```bash
eval-magic validate
```

Prepare the first comparison with the default Claude Code harness:

```bash
eval-magic run
```

Or select another registered harness:

```bash
eval-magic run --harness antigravity
eval-magic run --harness cline
eval-magic run --harness codex
eval-magic run --harness opencode
```

`run` prepares the campaign; `eval-magic dispatch` runs it. Review the printed task and model-usage
summary before continuing — dispatch is where model usage is spent. Then read the generated
`RUNBOOK.md` from beginning to end. It contains the exact dispatch, ingest, judge, finalize, and
`eval-magic teardown` commands for that campaign and harness.

After finalization, open the generated `benchmark.json` to compare pass rates, token, duration and
cost measurements, and validity warnings. Use `eval-magic aggregate --help` when you need to combine
multiple campaigns.

To evaluate a working-tree edit, snapshot the committed baseline and compare against it:

```bash
eval-magic snapshot --label baseline --ref HEAD
eval-magic run --mode revision
```

The command help and generated runbook describe baseline selection and the rest of the workflow.

An eval can treat coordinated skills as one treatment by setting `skill_name` to an ordered list.
Pass one listed member with `--skill`; it remains the eval owner and supplies overlay files. See
`eval-magic docs isolation` for the complete configuration, Mode A/B behavior, and provenance.

## How it works

Each eval case runs once per condition and repetition in its own clean Git repository. The two arms
receive the same codebase, task, and overlays; only the condition under test changes. Assertions can
combine LLM judgment with runner-owned command checks, transcript checks, and final diff limits.
Multi-turn evals resume one native harness session so follow-up answers remain part of the same
conversation, whether the turns are scripted or derived by a responder. An eval can start in the
harness's native plan mode — implementing the plan once approved, or stopping with the plan as its
output — or be handed a plan written beforehand to carry out. On Claude Code, an eval can also
answer the agent's questions and review its plans inside the session
(`eval-magic docs conversations`).

Most harness features are declared in TOML descriptors. See the current registry and resolved data
instead of relying on a static compatibility table:

```bash
eval-magic harness list
eval-magic harness show codex
```

## Documentation and contributing

- `eval-magic --help` and subcommand help cover the complete CLI workflow and every flag.
- `eval-magic docs` lists the offline, version-matched guides embedded in the binary.
- `eval-magic docs byoh` explains descriptor authoring, testing, layering, and contribution.
- `eval-magic docs assertions` documents every `evals.json` assertion type and field.
- `eval-magic docs isolation` explains how live or installed skill sources can contaminate a
  comparison and how to verify isolation.
- `eval-magic docs guard` explains eval-authored command allowances, packaged defaults, and the
  containment checks those allowances cannot bypass.
- [docs/developer_overview.md](docs/developer_overview.md) maps the codebase, sources of truth,
  verification workflow, internal documentation, and the repository source of each guide in
  `docs/guides/`.

Issues and planned work are tracked in the
[GitHub issue tracker](https://github.com/slowdini/eval-magic/issues).

## Development

Development carries the same host requirement as use: Linux or macOS with a POSIX shell. On
Windows, clone the repository and run the complete toolchain inside WSL; native Windows development
is unsupported. The dispatch tests spawn `#!/bin/sh` harness stubs through the resolved shell and
do not skip, so the suite cannot pass without one. Tests that need symlink creation report a skip
instead.

```bash
cargo fmt --check
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
```

See [AGENTS.md](AGENTS.md) for repository conventions.

## License

MIT
