# JSON Schema IDs and external validators

The CLI selects its bundled schemas by name and resolves references within each file.
Changing a schema's `$id` requires no edits to `evals.json`, harness descriptors, or saved runs.

If you validate files outside eval-magic, use the schemas from the
[release](https://github.com/slowdini/eval-magic/releases) that produced the files. Look in
the source archive's `schema/` directory. Register each schema under its `$id`, which has the
form `https://eval-magic.dev/schema/<name>.schema.json`. The CLI never fetches these URLs.

`partial-observations` validates evidence retained for an attributable interrupted attempt.
It shares the observation and conversation event definitions with `run-record`. The
`capture-attempt.json` file beside it is private runner metadata.

Planning cells in `benchmark.assertions` record `passed`, `n`, `verified`, and
`unverifiable`. `verified` is `n` minus `unverifiable` and includes verified failures.
Both coverage fields may be zero. Binary cells without `verified` retain the older shape,
with `unverifiable` present when it is positive.

## Update references from v0.13.0

In external `$ref` values, registry keys, and editor settings, replace
`https://slow-powers.dev/schemas/` with `https://eval-magic.dev/schema/`. Keep the filename and
any fragment. For example, the reference to the codebase definition becomes
`https://eval-magic.dev/schema/evals.schema.json#/definitions/codebase`.

The 14 affected schema names are `benchmark`, `command-check`, `conversation`, `diff-scope`,
`evals`, `grading`, `guard-denials`, `harness-descriptor`, `judge-run-record`, `judge-tasks`,
`mutation-check`, `permission-denials`, `run-record`, and `stray-writes`.

A registry built from the canonical IDs alone cannot resolve the old references. If you need
time to update callers, register the old IDs as temporary aliases in your validator. An alias
only changes lookup. Keep separate registries for different releases if you need to validate
historical formats.
