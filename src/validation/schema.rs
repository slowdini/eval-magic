//! Schema embedding + the generic `validate_against_schema` entry point.
//!
//! The portable-artifact schemas are the single source of truth for each
//! artifact's shape. They are embedded at compile time with `include_str!` (so
//! the binary is self-contained, with no `schema/` directory to ship alongside)
//! and compiled once into reusable `jsonschema` validators.

use std::collections::HashMap;
use std::sync::LazyLock;

use jsonschema::Validator;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::validation::error::ValidationError;

/// Names the portable-artifact schemas. `benchmark` and `judge-tasks` are
/// first-class here, schema-gated like every other pipeline output, and so are
/// the two calibration schemas: `calibration-fixture` for the authored input and
/// `calibration-report` for the written result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchemaName {
    RunRecord,
    Evals,
    Grading,
    StrayWrites,
    GuardDenials,
    PermissionDenials,
    Benchmark,
    JudgeTasks,
    CommandCheck,
    MutationCheck,
    DiffScope,
    HarnessDescriptor,
    Conversation,
    PluginShadow,
    SessionSurface,
    EnvPrep,
    CalibrationFixture,
    CalibrationReport,
    JudgeRunRecord,
}

impl SchemaName {
    /// Every schema, for building the validator cache.
    const ALL: &[SchemaName] = &[
        SchemaName::RunRecord,
        SchemaName::Evals,
        SchemaName::Grading,
        SchemaName::StrayWrites,
        SchemaName::GuardDenials,
        SchemaName::PermissionDenials,
        SchemaName::Benchmark,
        SchemaName::JudgeTasks,
        SchemaName::CommandCheck,
        SchemaName::MutationCheck,
        SchemaName::DiffScope,
        SchemaName::HarnessDescriptor,
        SchemaName::Conversation,
        SchemaName::PluginShadow,
        SchemaName::SessionSurface,
        SchemaName::EnvPrep,
        SchemaName::CalibrationFixture,
        SchemaName::CalibrationReport,
        SchemaName::JudgeRunRecord,
    ];

    /// The schema's kebab-case name, as used in error messages and the on-disk
    /// `<name>.schema.json` filenames.
    pub fn as_str(self) -> &'static str {
        match self {
            SchemaName::RunRecord => "run-record",
            SchemaName::Evals => "evals",
            SchemaName::Grading => "grading",
            SchemaName::StrayWrites => "stray-writes",
            SchemaName::GuardDenials => "guard-denials",
            SchemaName::PermissionDenials => "permission-denials",
            SchemaName::Benchmark => "benchmark",
            SchemaName::JudgeTasks => "judge-tasks",
            SchemaName::CommandCheck => "command-check",
            SchemaName::MutationCheck => "mutation-check",
            SchemaName::DiffScope => "diff-scope",
            SchemaName::HarnessDescriptor => "harness-descriptor",
            SchemaName::Conversation => "conversation",
            SchemaName::PluginShadow => "plugin-shadow",
            SchemaName::SessionSurface => "session-surface",
            SchemaName::EnvPrep => "env-prep",
            SchemaName::CalibrationFixture => "calibration-fixture",
            SchemaName::CalibrationReport => "calibration-report",
            SchemaName::JudgeRunRecord => "judge-run-record",
        }
    }

    /// The embedded schema JSON source.
    fn source(self) -> &'static str {
        match self {
            SchemaName::RunRecord => include_str!("../../schema/run-record.schema.json"),
            SchemaName::Evals => include_str!("../../schema/evals.schema.json"),
            SchemaName::Grading => include_str!("../../schema/grading.schema.json"),
            SchemaName::StrayWrites => include_str!("../../schema/stray-writes.schema.json"),
            SchemaName::GuardDenials => {
                include_str!("../../schema/guard-denials.schema.json")
            }
            SchemaName::PermissionDenials => {
                include_str!("../../schema/permission-denials.schema.json")
            }
            SchemaName::Benchmark => include_str!("../../schema/benchmark.schema.json"),
            SchemaName::JudgeTasks => include_str!("../../schema/judge-tasks.schema.json"),
            SchemaName::CommandCheck => {
                include_str!("../../schema/command-check.schema.json")
            }
            SchemaName::MutationCheck => {
                include_str!("../../schema/mutation-check.schema.json")
            }
            SchemaName::DiffScope => include_str!("../../schema/diff-scope.schema.json"),
            SchemaName::HarnessDescriptor => {
                include_str!("../../schema/harness-descriptor.schema.json")
            }
            SchemaName::Conversation => include_str!("../../schema/conversation.schema.json"),
            SchemaName::PluginShadow => include_str!("../../schema/plugin-shadow.schema.json"),
            SchemaName::SessionSurface => {
                include_str!("../../schema/session-surface.schema.json")
            }
            SchemaName::EnvPrep => include_str!("../../schema/env-prep.schema.json"),
            SchemaName::CalibrationFixture => {
                include_str!("../../schema/calibration-fixture.schema.json")
            }
            SchemaName::CalibrationReport => {
                include_str!("../../schema/calibration-report.schema.json")
            }
            SchemaName::JudgeRunRecord => {
                include_str!("../../schema/judge-run-record.schema.json")
            }
        }
    }
}

/// Compiled validators, built once on first use. The schemas are embedded and
/// known-valid, so a failure here is a programmer error (a malformed bundled
/// schema) and panics rather than being surfaced as a runtime validation error.
static VALIDATORS: LazyLock<HashMap<SchemaName, Validator>> = LazyLock::new(|| {
    SchemaName::ALL
        .iter()
        .map(|&name| {
            let schema: Value = serde_json::from_str(name.source()).unwrap_or_else(|e| {
                panic!("bundled {} schema is not valid JSON: {e}", name.as_str())
            });
            let validator = jsonschema::validator_for(&schema).unwrap_or_else(|e| {
                panic!("bundled {} schema does not compile: {e}", name.as_str())
            });
            (name, validator)
        })
        .collect()
});

/// Validate `data` against the named schema. Returns it deserialized into `T` on
/// success; on mismatch, returns a `source`-prefixed [`ValidationError`] listing
/// every failure.
///
/// Deserializing into `T` makes the typed result honest: the schema gate and
/// the Rust type agree, or the call fails.
pub fn validate_against_schema<T: DeserializeOwned>(
    name: SchemaName,
    data: &Value,
    source: &str,
) -> Result<T, ValidationError> {
    let validator = &VALIDATORS[&name];

    if !validator.is_valid(data) {
        let details = validator
            .iter_errors(data)
            .map(|e| {
                let instance = e.instance_path().to_string();
                let instance = if instance.is_empty() {
                    "/".to_string()
                } else {
                    instance
                };
                format!("  {instance} {e}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Err(ValidationError::SchemaMismatch {
            path: source.to_string(),
            schema: name.as_str().to_string(),
            details,
        });
    }

    serde_json::from_value(data.clone()).map_err(|e| ValidationError::Deserialize {
        path: source.to_string(),
        message: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::{SchemaName, validate_against_schema};
    use serde_json::{Value, json};

    mod benchmark;
    mod mutation_check;
    mod non_invocation;
    mod unverifiable;

    /// The canonical valid run-record the cases below mutate.
    fn valid_run_record() -> Value {
        json!({
            "eval_id": "e1",
            "condition": "with_skill",
            "skill_path": null,
            "prompt": "do the thing",
            "files": [],
            "final_message": "done",
            "tool_invocations": [],
            "total_tokens": 100,
            "duration_ms": 1000
        })
    }

    #[test]
    fn returns_data_when_it_matches_the_run_record_schema() {
        let data = valid_run_record();
        let out: Value =
            validate_against_schema(SchemaName::RunRecord, &data, "/tmp/run.json").unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn accepts_an_empty_tool_invocations_array() {
        let mut data = valid_run_record();
        data["tool_invocations"] = json!([]);
        let r: Result<Value, _> = validate_against_schema(SchemaName::RunRecord, &data, "run.json");
        assert!(r.is_ok());
    }

    #[test]
    fn conversation_tool_results_use_the_portable_run_record_value_shape() {
        let conversation = json!({
            "status": "completed",
            "delivered_followups": 0,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
                {
                    "type": "tool_invocation",
                    "ordinal": 1,
                    "round": 1,
                    "name": "Read",
                    "result": ["not", "portable"]
                },
                {"type": "assistant_message", "ordinal": 2, "round": 1, "text": "Done."}
            ]
        });

        let result: Result<Value, _> =
            validate_against_schema(SchemaName::Conversation, &conversation, "conversation.json");

        assert!(result.is_err());
    }

    /// A plan-mode conversation: the opening prompt ran in plan mode, the
    /// runner's fixed approval opened act mode, and the record names the plan.
    fn plan_mode_conversation() -> Value {
        json!({
            "status": "completed",
            "delivered_followups": 1,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Add caching.", "mode": "plan"},
                {
                    "type": "user_message",
                    "ordinal": 1,
                    "round": 2,
                    "text": "The plan is approved. Implement it now.",
                    "origin": {"runner": "plan_approval"},
                    "mode": "act"
                }
            ],
            "plan": {
                "presented_in_round": 1,
                "approved_in_round": 2,
                "signal": "plan_file",
                "artifact_path": "outputs/plan.md"
            }
        })
    }

    #[test]
    fn a_plan_mode_conversation_validates_in_both_schemas() {
        let conversation = plan_mode_conversation();
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Conversation, &conversation, "conversation.json");
        assert!(r.is_ok(), "{r:?}");

        let mut record = valid_run_record();
        record["conversation"] = conversation;
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::RunRecord, &record, "run.json");
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn runner_duration_is_valid_only_on_the_completion_artifact() {
        let mut conversation = plan_mode_conversation();
        conversation["duration_ms"] = json!(42);

        let standalone: Result<Value, _> =
            validate_against_schema(SchemaName::Conversation, &conversation, "conversation.json");
        assert!(standalone.is_ok(), "{standalone:?}");

        let mut record = valid_run_record();
        record["conversation"] = conversation;
        let nested: Result<Value, _> =
            validate_against_schema(SchemaName::RunRecord, &record, "run.json");
        assert!(
            nested.is_err(),
            "run.json keeps canonical timing in its sibling timing.json"
        );
    }

    #[test]
    fn a_plan_phase_that_ended_without_a_plan_validates() {
        let conversation = json!({
            "status": "stopped",
            "delivered_followups": 0,
            "stop_reason": "plan_not_presented",
            "stopped_before_followup": 1,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Add caching.", "mode": "plan"}
            ]
        });
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Conversation, &conversation, "conversation.json");
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn a_turn_origin_names_exactly_one_author() {
        let mut conversation = plan_mode_conversation();
        conversation["events"][1]["origin"] =
            json!({"runner": "plan_approval", "responder": "llm"});
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Conversation, &conversation, "conversation.json");
        assert!(
            r.is_err(),
            "an origin is derived or runner-authored, never both"
        );
    }

    #[test]
    fn accepts_skill_path_null_on_the_without_skill_arm() {
        let mut data = valid_run_record();
        data["condition"] = json!("without_skill");
        data["skill_path"] = Value::Null;
        let r: Result<Value, _> = validate_against_schema(SchemaName::RunRecord, &data, "run.json");
        assert!(r.is_ok());
    }

    #[test]
    fn source_prefixed_error_when_required_field_missing() {
        let mut data = valid_run_record();
        data.as_object_mut().unwrap().remove("eval_id");
        let err = validate_against_schema::<Value>(SchemaName::RunRecord, &data, "/tmp/run.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("/tmp/run.json"), "error was: {err}");
    }

    #[test]
    fn requires_skill_path() {
        let mut data = valid_run_record();
        data.as_object_mut().unwrap().remove("skill_path");
        let err = validate_against_schema::<Value>(SchemaName::RunRecord, &data, "run.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("skill_path"), "error was: {err}");
    }

    #[test]
    fn requires_files() {
        let mut data = valid_run_record();
        data.as_object_mut().unwrap().remove("files");
        let err = validate_against_schema::<Value>(SchemaName::RunRecord, &data, "run.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("files"), "error was: {err}");
    }

    #[test]
    fn rejects_unknown_extra_property() {
        let mut data = valid_run_record();
        data["surprise"] = json!(true);
        let r: Result<Value, _> = validate_against_schema(SchemaName::RunRecord, &data, "run.json");
        assert!(r.is_err());
    }

    #[test]
    fn grading_schema_accepts_command_check_grader() {
        let data = json!({
            "assertion_results": [{
                "id": "tests-pass",
                "passed": true,
                "evidence": "exit code matched",
                "confidence": 1.0,
                "grader": "command_check"
            }],
            "summary": {
                "passed": 1,
                "failed": 0,
                "total": 1,
                "pass_rate": 1.0
            }
        });
        let result: Result<Value, _> =
            validate_against_schema(SchemaName::Grading, &data, "grading.json");
        assert!(
            result.is_ok(),
            "command_check grading should validate: {result:?}"
        );
    }

    #[test]
    fn grading_schema_accepts_a_via_label_and_rejects_an_unknown_one() {
        let grading_with_via = |via: &str| {
            json!({
                "assertion_results": [],
                "meta_results": [{
                    "id": "__skill_invoked",
                    "passed": true,
                    "via": via,
                    "evidence": "Skill 'mr-review' read from its staged SKILL.md",
                    "confidence": 1.0,
                    "grader": "transcript_check"
                }],
                "summary": { "passed": 0, "failed": 0, "total": 0, "pass_rate": 0.0 }
            })
        };
        for via in ["signature", "staged_read"] {
            let result: Result<Value, _> = validate_against_schema(
                SchemaName::Grading,
                &grading_with_via(via),
                "grading.json",
            );
            assert!(result.is_ok(), "via {via} should validate: {result:?}");
        }
        let result: Result<Value, _> = validate_against_schema(
            SchemaName::Grading,
            &grading_with_via("guess"),
            "grading.json",
        );
        assert!(result.is_err(), "an unknown via label must be rejected");
    }

    /// A grading with one weighted binary result and one weighted sampled result.
    fn weighted_grading(binary_weight: Value, sampled_weight: Value) -> Value {
        json!({
            "assertion_results": [
                {
                    "id": "gate",
                    "passed": true,
                    "evidence": "exit code matched",
                    "confidence": 1.0,
                    "grader": "command_check",
                    "weight": binary_weight
                },
                {
                    "id": "judged",
                    "grader": "llm_judge",
                    "votes": {
                        "passed": 1,
                        "failed": 1,
                        "total": 2,
                        "proportion": 0.5,
                        "pass_power_k": 0.25
                    },
                    "judge_samples": [
                        { "sample_index": 1, "passed": true, "evidence": "yes", "confidence": 0.9 },
                        { "sample_index": 2, "passed": false, "evidence": "no", "confidence": 0.9 }
                    ],
                    "weight": sampled_weight
                }
            ],
            "summary": {
                "total": 2,
                "pass_rate": 0.625,
                "vote_proportion": 0.625,
                "pass_power_k": 0.625
            }
        })
    }

    #[test]
    fn grading_schema_accepts_weight_on_binary_and_sampled_results() {
        for (binary, sampled) in [(json!(0.25), json!(3)), (json!(0), json!(0.0))] {
            let data = weighted_grading(binary, sampled);
            let result: Result<Value, _> =
                validate_against_schema(SchemaName::Grading, &data, "grading.json");
            assert!(
                result.is_ok(),
                "weighted grading should validate: {result:?}"
            );
        }
    }

    #[test]
    fn grading_schema_rejects_a_negative_weight() {
        for (binary, sampled) in [(json!(-0.25), json!(1)), (json!(1), json!(-1))] {
            let data = weighted_grading(binary, sampled);
            let result: Result<Value, _> =
                validate_against_schema(SchemaName::Grading, &data, "grading.json");
            assert!(result.is_err(), "a negative weight should not validate");
        }
    }

    #[test]
    fn validates_v3_plugin_shadow_artifacts() {
        let artifact = json!({
            "schema_version": 3,
            "config_dir": "/home/u/.config/opencode",
            "findings": [{
                "class": "operator-environment",
                "skill_name": "mr-review",
                "role": "subject",
                "severity": "comparison-invalid",
                "sources": [{
                    "kind": "skill",
                    "origin": "live",
                    "skill_name": "mr-review",
                    "runtime_id": "mr-review",
                    "discovery_path": "/home/u/.claude/skills/mr-review",
                    "root": {
                        "scope": "global",
                        "namespace": "claude",
                        "path": "/home/u/.claude/skills",
                        "relation": "cross-harness"
                    },
                    "appearances": [{
                        "group": "g1",
                        "condition": "without_skill",
                        "eval_ids": ["e1"],
                        "resolution": "selected"
                    }],
                    "remediation": "Disable external skills."
                }]
            }]
        });

        let result: Result<Value, _> =
            validate_against_schema(SchemaName::PluginShadow, &artifact, "plugin-shadow.json");
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn validates_diff_scope_diffs_and_rejects_malformed_records() {
        let id = "a".repeat(40);
        let diff = json!({
            "kind": "environment",
            "name": ".",
            "branch": "main",
            "base": id,
            "head": id,
            "tree": id,
            "files_touched": 1,
            "lines_added": 4,
            "lines_removed": 1,
            "hunks": 2,
            "files": [
                { "path": "src/main.rs", "status": "modified", "lines_added": 4, "lines_removed": 1 }
            ],
            "patch": { "path": "diff.patch", "bytes": 512, "truncated": false }
        });
        let record = json!({
            "files_touched": 1,
            "lines_added": 4,
            "lines_removed": 1,
            "hunks": 2,
            "diffs": [diff]
        });
        let check = |record: &Value| {
            validate_against_schema::<Value>(SchemaName::DiffScope, record, "diff-scope.json")
        };
        let valid = check(&record);
        assert!(valid.is_ok(), "{valid:?}");

        let mut without_diffs = record.clone();
        without_diffs.as_object_mut().unwrap().remove("diffs");
        assert!(check(&without_diffs).is_err(), "a record needs its diffs");

        let mut unknown_kind = record.clone();
        unknown_kind["diffs"][0]["kind"] = json!("branch");
        assert!(check(&unknown_kind).is_err());

        let mut short_id = record.clone();
        short_id["diffs"][0]["base"] = json!("abc1234");
        assert!(
            check(&short_id).is_err(),
            "a base that is not a full object id cannot be handed to Git as recorded"
        );

        let mut without_patch = record.clone();
        without_patch["diffs"][0]
            .as_object_mut()
            .unwrap()
            .remove("patch");
        assert!(check(&without_patch).is_err());

        let mut extra_top = record.clone();
        extra_top["paths"] = json!(["src/main.rs"]);
        assert!(check(&extra_top).is_err());

        let mut extra_in_diff = record.clone();
        extra_in_diff["diffs"][0]["paths"] = json!(["src/main.rs"]);
        assert!(check(&extra_in_diff).is_err());

        let mut renamed = record.clone();
        renamed["diffs"][0]["files"][0]["status"] = json!("renamed");
        assert!(
            check(&renamed).is_err(),
            "renames are off, so no record may claim one"
        );

        let mut partial_patch = record.clone();
        partial_patch["diffs"][0]["patch"] = json!({ "path": "diff.patch" });
        assert!(
            check(&partial_patch).is_err(),
            "a patch record without `truncated` cannot say whether it is whole"
        );

        let mut detached = record.clone();
        detached["diffs"][0]
            .as_object_mut()
            .unwrap()
            .remove("branch");
        let valid = check(&detached);
        assert!(valid.is_ok(), "a detached diff has no branch: {valid:?}");

        let mut omitting = record.clone();
        omitting["omitted"] = json!(["a"]);
        let valid = check(&omitting);
        assert!(valid.is_ok(), "{valid:?}");

        let mut empty_omitted = record.clone();
        empty_omitted["omitted"] = json!([]);
        assert!(
            check(&empty_omitted).is_err(),
            "`omitted` is absent, not empty, when nothing was left out"
        );

        let mut blank_omitted = record;
        blank_omitted["omitted"] = json!([""]);
        assert!(check(&blank_omitted).is_err());
    }

    #[test]
    fn validates_final_content_variants() {
        let id = "a".repeat(40);
        let with_content = |content: Value| {
            json!({
                "files_touched": 1, "lines_added": 1, "lines_removed": 1, "hunks": 1,
                "diffs": [{
                    "kind": "environment", "name": ".", "base": id, "head": id, "tree": id,
                    "files_touched": 1, "lines_added": 1, "lines_removed": 1, "hunks": 1,
                    "files": [{
                        "path": "a.rs", "status": "modified", "lines_added": 1,
                        "lines_removed": 1, "final_content": content
                    }],
                    "patch": { "path": "diff.patch", "bytes": 0, "truncated": false }
                }]
            })
        };
        let accepted = |content: Value| {
            validate_against_schema::<Value>(
                SchemaName::DiffScope,
                &with_content(content),
                "diff-scope.json",
            )
            .is_ok()
        };

        assert!(accepted(json!({ "bytes": 6, "text": "after\n" })));
        assert!(accepted(json!({ "bytes": 20_000, "omitted": "too_large" })));
        assert!(!accepted(json!({ "bytes": 1, "omitted": "huge" })));
        assert!(!accepted(
            json!({ "bytes": 1, "text": "a", "omitted": "not_text" })
        ));
        assert!(
            !accepted(json!({ "text": "a" })),
            "the blob size is required"
        );
        assert!(!accepted(json!({ "bytes": 1, "text": "a", "extra": true })));
    }

    #[test]
    fn validates_guard_denials_and_rejects_unexpected_payload_content() {
        let report = serde_json::json!({
            "generated": "2026-07-26T12:00:00.000Z",
            "iteration": 1,
            "total_denials": 1,
            "tasks": [{
                "eval_id": "e1",
                "condition": "old_skill",
                "run_index": 2,
                "denial_count": 1,
                "denials": [{
                    "timestamp": "2026-07-26T11:59:00.000Z",
                    "harness": "codex",
                    "tool": "Bash",
                    "reason": "outside redirect",
                    "resolved_targets": ["/etc/out"],
                    "input_keys": ["command"],
                }],
            }],
        });
        validate_against_schema::<serde_json::Value>(
            SchemaName::GuardDenials,
            &report,
            "guard-denials.json",
        )
        .unwrap();

        let mut with_command = report;
        with_command["tasks"][0]["denials"][0]["command"] =
            serde_json::json!("printf x > /etc/out");
        validate_against_schema::<serde_json::Value>(
            SchemaName::GuardDenials,
            &with_command,
            "guard-denials.json",
        )
        .unwrap();

        let mut extra = with_command;
        extra["tasks"][0]["denials"][0]["tool_input"] = serde_json::json!({"command": "secret"});
        assert!(
            validate_against_schema::<serde_json::Value>(
                SchemaName::GuardDenials,
                &extra,
                "guard-denials.json",
            )
            .is_err()
        );
    }

    #[test]
    fn validates_permission_denials_command_and_rejects_unexpected_payload_content() {
        let report = serde_json::json!({
            "generated": "2026-07-26T12:00:00.000Z",
            "iteration": 1,
            "total_denials": 1,
            "tasks": [{
                "eval_id": "e1",
                "condition": "old_skill",
                "denial_count": 1,
                "guard_attributed_count": 0,
                "denials": [{
                    "tool": "Bash",
                    "input_keys": ["command"],
                    "guard_attributed": false,
                }],
            }],
        });
        validate_against_schema::<serde_json::Value>(
            SchemaName::PermissionDenials,
            &report,
            "permission-denials.json",
        )
        .unwrap();

        let mut with_command = report;
        with_command["tasks"][0]["denials"][0]["command"] =
            serde_json::json!("TZ=UTC bun run repro.ts");
        validate_against_schema::<serde_json::Value>(
            SchemaName::PermissionDenials,
            &with_command,
            "permission-denials.json",
        )
        .unwrap();

        let mut extra = with_command;
        extra["tasks"][0]["denials"][0]["tool_input"] = serde_json::json!({"command": "secret"});
        assert!(
            validate_against_schema::<serde_json::Value>(
                SchemaName::PermissionDenials,
                &extra,
                "permission-denials.json",
            )
            .is_err()
        );
    }

    #[test]
    fn validates_session_surface_mcp_servers_and_rejects_unexpected_content() {
        let report = json!({
            "generated": "2026-12-05T00:00:00.000Z",
            "iteration": 1,
            "tasks_with_evidence": 1,
            "tasks_without_evidence": 0,
            "tasks": [{
                "eval_id": "e1",
                "condition": "with_skill",
                "rounds": [{
                    "round": 1,
                    "surface": {
                        "advertised_skills": [],
                        "loaded_plugins": [],
                        "mcp_servers": [
                            {"name": "a", "status": "connected", "source": "plugin",
                             "evidence": "init"},
                            {"name": "b", "evidence": "commands_changed"}
                        ],
                    },
                }],
            }],
        });
        let validate = |report: &Value| {
            validate_against_schema::<Value>(
                SchemaName::SessionSurface,
                report,
                "session-surface.json",
            )
        };
        validate(&report).unwrap();

        let mut guessed = report.clone();
        guessed["tasks"][0]["rounds"][0]["surface"]["mcp_servers"][0]["evidence"] = json!("guess");
        assert!(validate(&guessed).is_err(), "unknown evidence kind");

        let mut extra = report.clone();
        extra["tasks"][0]["rounds"][0]["surface"]["mcp_servers"][0]["transport"] = json!("stdio");
        assert!(validate(&extra).is_err(), "unexpected key");

        let mut unproven = report;
        unproven["tasks"][0]["rounds"][0]["surface"]["mcp_servers"][1]
            .as_object_mut()
            .unwrap()
            .remove("evidence");
        assert!(validate(&unproven).is_err(), "missing evidence");
    }

    #[test]
    fn tool_invocation_ordinal_must_be_an_integer() {
        let mut data = valid_run_record();
        data["tool_invocations"] = json!([{ "name": "Bash", "ordinal": "zero" }]);
        let r: Result<Value, _> = validate_against_schema(SchemaName::RunRecord, &data, "run.json");
        assert!(r.is_err());
    }

    #[test]
    fn validates_a_well_formed_benchmark() {
        let benchmark = json!({
            "generated": "2026-06-08T00:00:00.000Z",
            "mode": "new-skill",
            "conditions_compared": ["with_skill", "without_skill"],
            "missing_gradings": 0,
            "validity_warnings": [],
            "run_summary": {
                "with_skill": {
                    "pass_rate": { "mean": 1.0, "stddev": 0.0, "n": 1 },
                    "duration_ms": { "mean": 1000.0, "stddev": 0.0, "n": 1 },
                    "total_tokens": { "mean": 5000.0, "stddev": 0.0, "n": 1 },
                    "skill_invocation_n": 0,
                    "skill_invocation_rate": null
                },
                "without_skill": {
                    "pass_rate": { "mean": 0.0, "stddev": 0.0, "n": 1 },
                    "duration_ms": { "mean": 1000.0, "stddev": 0.0, "n": 1 },
                    "total_tokens": { "mean": 3000.0, "stddev": 0.0, "n": 1 }
                }
            },
            "delta": { "direction": "with_skill - without_skill", "pass_rate": 1.0, "duration_ms": 0.0, "total_tokens": 2000.0 }
        });
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Benchmark, &benchmark, "benchmark.json");
        assert!(r.is_ok(), "benchmark should validate: {r:?}");
    }

    #[test]
    fn benchmark_schema_accepts_skill_read_only_n() {
        let benchmark = json!({
            "generated": "2026-06-08T00:00:00.000Z",
            "mode": "new-skill",
            "conditions_compared": ["with_skill", "without_skill"],
            "missing_gradings": 0,
            "validity_warnings": [],
            "run_summary": {
                "with_skill": {
                    "pass_rate": { "mean": 1.0, "stddev": 0.0, "n": 1 },
                    "duration_ms": { "mean": 1000.0, "stddev": 0.0, "n": 1 },
                    "total_tokens": { "mean": 5000.0, "stddev": 0.0, "n": 1 },
                    "skill_invocation_n": 4,
                    "skill_invocation_rate": 1.0,
                    "skill_read_only_n": 2
                },
                "without_skill": {
                    "pass_rate": { "mean": 0.0, "stddev": 0.0, "n": 1 },
                    "duration_ms": { "mean": 1000.0, "stddev": 0.0, "n": 1 },
                    "total_tokens": { "mean": 3000.0, "stddev": 0.0, "n": 1 }
                }
            },
            "delta": { "direction": "with_skill - without_skill", "pass_rate": 1.0, "duration_ms": 0.0, "total_tokens": 2000.0 }
        });
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Benchmark, &benchmark, "benchmark.json");
        assert!(r.is_ok(), "benchmark should validate: {r:?}");

        let mut negative = benchmark.clone();
        negative["run_summary"]["with_skill"]["skill_read_only_n"] = json!(-1);
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Benchmark, &negative, "benchmark.json");
        assert!(r.is_err(), "a negative read-only count must be rejected");
    }

    #[test]
    fn rejects_a_benchmark_missing_delta() {
        let mut benchmark = json!({
            "generated": "t", "mode": "new-skill",
            "conditions_compared": ["a", "b"], "missing_gradings": 0,
            "validity_warnings": [], "run_summary": {},
            "delta": { "direction": "a - b", "pass_rate": 0.0, "duration_ms": 0.0, "total_tokens": 0.0 }
        });
        benchmark.as_object_mut().unwrap().remove("delta");
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Benchmark, &benchmark, "benchmark.json");
        assert!(r.is_err());
    }

    #[test]
    fn validates_a_well_formed_judge_tasks_file() {
        let tasks = json!({
            "generated": "2026-06-08T00:00:00.000Z",
            "total_tasks": 1,
            "meta_tasks_injected": 1,
            "skipped_transcript_checks": 0,
            "tasks": [{
                "eval_id": "e1", "condition": "with_skill", "assertion_id": "__skill_invoked",
                "rubric": "did it apply the skill?", "model": null, "is_meta": true,
                "run_record_path": "/w/run.json", "outputs_dir": "/w/outputs",
                "response_path": "/w/judge-responses/__skill_invoked.json",
                "dispatch_prompt_path": "/w/judge-prompts/__skill_invoked.txt",
                "evidence_bundle": {
                    "path": "/w/judge-evidence.md", "bytes": 1024,
                    "byte_limit": 98304, "fields_truncated": false,
                    "bundle_cap_reached": false
                },
                "dispatch_prompt_bytes": 4096,
                "dispatch_prompt_byte_limit": 131072
            }]
        });
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::JudgeTasks, &tasks, "judge-tasks.json");
        assert!(r.is_ok(), "judge-tasks should validate: {r:?}");
    }

    #[test]
    fn rejects_a_judge_task_with_an_inlined_dispatch_prompt() {
        // dispatch_prompt is stripped before write; the schema forbids extras.
        let tasks = json!({
            "generated": "t", "total_tasks": 1, "meta_tasks_injected": 0,
            "skipped_transcript_checks": 0,
            "tasks": [{
                "eval_id": "e1", "condition": "with_skill", "assertion_id": "a1",
                "rubric": "r", "model": null, "is_meta": false,
                "run_record_path": "/w/run.json", "outputs_dir": "/w/outputs",
                "response_path": "/w/r.json", "dispatch_prompt_path": "/w/p.txt",
                "evidence_bundle": {
                    "path": "/w/judge-evidence.md", "bytes": 1024,
                    "byte_limit": 98304, "fields_truncated": false,
                    "bundle_cap_reached": false
                },
                "dispatch_prompt_bytes": 4096,
                "dispatch_prompt_byte_limit": 131072,
                "dispatch_prompt": "SHOULD NOT BE HERE"
            }]
        });
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::JudgeTasks, &tasks, "judge-tasks.json");
        assert!(r.is_err());
    }

    #[test]
    fn compiles_and_validates_the_grading_schema_too() {
        let grading = json!({
            "assertion_results": [
                {
                    "id": "a1",
                    "passed": true,
                    "evidence": "quoted output",
                    "grader": "transcript_check"
                }
            ],
            "summary": { "passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0 }
        });
        let r: Result<Value, _> =
            validate_against_schema(SchemaName::Grading, &grading, "grading.json");
        assert!(r.is_ok(), "grading should validate");
    }
}
