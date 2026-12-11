# Antigravity — harness implementation notes

> **Audience:** developers working on eval-magic's Google Antigravity support. Runtime usage lives in
> the README, `--help`, and the generated `RUNBOOK.md`; the enhancement model is in
> [progressive-enhancements.md](progressive-enhancements.md). Every descriptor value traces to
> inspected Antigravity documentation, CLI behavior, and binary contracts recorded below.

## Verified against

- Harness CLI + version: `agy 1.5.25` (`/Users/maxhaarhaus/.local/bin/agy`)
- Documentation consulted: built-in Antigravity customization and CLI documentation (`agy-customizations`, `antigravity_guide`), Agent Skills specification (<https://agentskills.io/specification>)
- Inspected CLI & runtime surfaces (`agy 1.5.25`): `agy --help` CLI flags, headless `printmode` session startup & result output (`BuildJSONOutput`, cumulative session usage snapshots), `steps.StreamEvent` NDJSON event schema, customization/plugin loader paths, `jsonhook` `.agents/hooks.json` contract, `SetCycleMode` mode transitions, `canAutoApproveWrite`, and headless permission/plan-mode denials.

## Code map

Antigravity support centers on the descriptor [`harnesses/antigravity.toml`](../harnesses/antigravity.toml) (registered first alphabetically in `EMBEDDED_DESCRIPTORS` in `src/adapters/descriptor.rs`) plus `src/adapters/antigravity/`:

| Component | Role |
|---|---|
| `harnesses/antigravity.toml` | Descriptor: `.agents/skills` staging, additional project roots, `<skills>` block, tool vocabulary, `.agents/hooks.json` guard (`hooks_key = "slow-powers-eval-guard"`), `--model`, `--mode plan`/`accept-edits`, `antigravity-stream-json`, `antigravity-skills` |
| `src/adapters/antigravity/transcript.rs` | `antigravity-stream-json` named parser: `step_index`-keyed `agent_response` delta aggregation, `tool` `ACTIVE`/`DONE`/`ERROR` pairing, `duration_seconds -> duration_ms`, blended non-cached tokens, the `timing.json` `usage` breakdown from the last `result.usage` (`input_tokens` minus `cache_read_tokens` clamped at 0, `cache_read_tokens`, `output_tokens`; no cache write, no cost), hook/plan-mode/headless refusal extraction + `result.denied_actions` dedup |
| `src/adapters/antigravity/skill_shadow.rs` | `antigravity-skills` preflight & resolution: ancestor walk to `.git` root across `.agents`/`.agent`/`_agents`/`_agent` (`skills/` and `plugins/`), `~/.gemini/config/{skills,plugins}` + `~/.agents/skills`, `config.json` `enablePersonalCustomizations` / `plugins.<name>.enabled` gates, project-over-global precedence |
| `src/sandbox/guard.rs`, `policy.rs`, `decide.rs`, `src/pipeline/detect_stray_writes.rs` | Generic `toolCall` payload extraction, PascalCase path fields (`Path`, `TargetFile`, `NotebookPath`, `AbsolutePath`), and `CommandLine` shell extraction |

## Verification record

| Descriptor field / behavior | Value | Source (`agy 1.5.25`) |
|---|---|---|
| `label` | `antigravity` | chosen CLI identifier |
| `skills_dir` | `.agents/skills` | primary project customization skill directory |
| `additional_project_skill_dirs` | `[".agent/skills", "_agents/skills", "_agent/skills"]` | additive project skill directories discovered by customization loader |
| `config_dirs` | `[".agents", ".agent", "_agents", "_agent"]` | all four project customization directory prefixes |
| `run.supports_guard` | `true` | `.agents/hooks.json` `PreToolUse` JSON hook contract |
| `run.supports_bootstrap_with_no_stage` / `supports_stage_name_with_no_stage` | `true` / `false` | mirrors slug-generating built-ins (`opencode`/`codex`) |
| `[tools]` | `write`: `edit_file`, `multi_replace_file_content`, `notebook_edit`, `replace_file_content`, `write_file`, `write_to_file`; `shell`: `run_command`; `read`: `code_search`, `find_by_name`, `grep_search`, `list_dir`, `read_file`, `view_code_item`, `view_file`, `view_file_outline` | `steps.ExtractToolInfo` & active `agy` tool names; tool arguments use PascalCase keys (`Path`, `TargetFile`, `NotebookPath`, `AbsolutePath`, `CommandLine`) |
| `[staging]` | `slug_capability = "opencode"`, `^[a-z0-9]+(-[a-z0-9]+)*$`, max 64 chars, `rewrites_frontmatter_name = true`, `advertises_staged_slug_name = true` | Agent Skills naming rules; discovery keys on frontmatter `name:` |
| `[skills_block]` | `<skills>\n...\nAvailable skills:\n- {name} ({path}): {description}\n</skills>` | Antigravity's rendered skills block format |
| `[transcript]` | `antigravity-events.jsonl`, `parser = "antigravity-stream-json"`, `permission_denials_parser = "antigravity-stream-json"`, `surfaces_skill_invocation = true` | `agy -p --output-format stream-json` NDJSON event schema |
| `[transcript.skill_read]` | `tools = ["read_file", "view_file"]` | Antigravity reads staged `SKILL.md` directly via `read_file`/`view_file`; no separate skill invocation tool exists |
| `[model]` | `flag = "--model"` | `agy --help`: `--model <model>` |
| `[guard]` | `.agents/hooks.json`, `hooks_key = "slow-powers-eval-guard"`, `guard-hook --harness antigravity`, verdict `{"decision":"deny","reason":"{reason}"}` | `jsonhook` `.agents/hooks.json` schema (`toolCall: {id, name, args}` on stdin, deny verdict JSON on stdout) |
| `[shadow]` | `preflight = "antigravity-skills"` | Workspace ancestor walk to `.git` root + `~/.gemini/config/{skills,plugins}` + `~/.agents/skills`, gated by `~/.gemini/antigravity-cli/config.json` |
| `[dispatch]` | `cd <eval-root> && agy -p --output-format stream-json{mode_args}{model_arg} ... </dev/null` | `agy` has no `--cd` flag; `-p` auto-trusts workspace dir (`printmode.newSession`) |
| `[conversation]` | `token_usage_aggregation = "last"`, `--conversation {session_arg}` | `buildResultOutput` takes cumulative session usage snapshot (`Steps` from index 0), so the last round's `result.usage` is used for the `total_tokens` and for the `usage` breakdown alike; `conversation_id` resumes the session |
| `[plan_mode]` | `plan_args = " --mode plan --dangerously-skip-permissions"`, `act_args = " --mode accept-edits --dangerously-skip-permissions"`, no `plan_file` | Resuming `--conversation` preserves prior mode unless `--mode` is passed; `agy` writes no host plan file |

## Key runtime behaviors

- **Transcript & permission denials (`antigravity-stream-json`):** `agent_response` steps stream `text_delta` fragments across `ACTIVE`/`DONE` transitions per `step_index`, while `tool` steps transition `ACTIVE` -> `DONE`/`ERROR` with nested `tool_info.{name,parameters,output,error}`. Pre-tool hook denials carry `"Tool call denied by pre-tool hook: <reason>"`; when `<reason>` begins with `eval guard: `, the parser strips the prefix so `TaskPermissionDenials::new` deduplicates against raw guard logs while preserving operator hooks verbatim. Terminal `result.denied_actions` entries are collected and deduplicated. A refused `run_command` records its `CommandLine` as the bounded `command`; the step path and the `denied_actions` path derive it the same way, because deduplication compares whole records.
- **Guard isolation under `hooks_key`:** `.agents/hooks.json` stores hook groups under named top-level keys (`"slow-powers-eval-guard": { "PreToolUse": [...] }`). Nesting under `hooks_key` preserves operator hook keys in the same file on both install and teardown.
- **Shadow precedence:** Antigravity workspace customizations (`Project`) override personal/global customizations (`Global`), so `resolve_sources` ranks `Project` ahead of `Global` (`0` vs `1`).
