//! `grade --finalize` folding verdicts and checks into `grading.json`.

use super::*;

/// `grade --finalize`: folds a code-checked meta result + an llm_judge response
/// into a schema-valid grading.json with the right summaries.
#[test]
fn grade_finalize_folds_responses_into_grading() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix it.", "expected_output": "debugs",
             "assertions": [{"id": "a1", "type": "llm_judge", "rubric": "Did it debug?"}]}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();
    let slug = "slow-powers-eval-1-with_skill__mr-review";

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md, "staged_skill_slug": slug}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();
    // Transcript invokes the staged skill → meta is code-checked to passed.
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [{"name": "Skill", "args": {"skill": slug}, "ordinal": 0}],
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    // Emit (writes the code-checked meta response + the a1 judge task).
    grade_cmd(&cwd, &skill_dir, None).assert().success();
    // The orchestrator's a1 verdict.
    fs::write(
        cond_dir.join("judge-responses").join("a1.json"),
        serde_json::to_string(
            &json!({"passed": true, "evidence": "it debugged", "confidence": 0.9}),
        )
        .unwrap(),
    )
    .unwrap();

    // Finalize.
    grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success();

    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    assert_eq!(grading["summary"]["passed"], json!(1));
    assert_eq!(grading["summary"]["total"], json!(1));
    assert_eq!(grading["summary"]["pass_rate"], json!(1.0));
    assert_eq!(grading["assertion_results"][0]["id"], json!("a1"));
    assert_eq!(grading["assertion_results"][0]["passed"], json!(true));
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(true));
    assert_eq!(grading["meta_results"][0]["via"], json!("signature"));
}

/// #308: a frozen shell-role pattern must grade identically on every harness.
/// A Codex run records `command_execution` where Claude Code records `Bash`;
/// the descriptor vocabulary supplies the alias, so one authored `Bash|Read`
/// covers both instead of scoring zero on Codex.
#[test]
fn finalize_grades_a_shell_role_pattern_across_harness_tool_names() {
    use serde_json::json;
    for (harness, tool, command) in [
        ("antigravity", "run_command", "cargo test"),
        ("codex", "command_execution", "bash -lc 'cargo test'"),
        // Neither of these descriptors declares `Bash` itself, so the alias can
        // only come from the registry-wide union.
        ("opencode", "bash", "cargo test"),
        ("cline", "run_commands", "cargo test"),
        ("claude-code", "Bash", "cargo test"),
    ] {
        let (_tmp, root) = canonical_root();
        let skill_dir = root.join("skill-dir");
        let skill_sub = skill_dir.join("mr-review");
        write_skill(
            &skill_sub,
            "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
            &json!({"skill_name": "mr-review", "evals": [
                {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "runs tests",
                 "skill_should_trigger": false,
                 "assertions": [{"id": "ran-tests", "type": "transcript_check",
                                 "check": "tool_invocation_matches", "pattern": "Bash|Read"}]}
            ]}),
        );
        let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

        let cwd = root.join("work");
        let iteration_dir = cwd
            .join(".eval-magic")
            .join("mr-review")
            .join("iteration-1");
        let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
        fs::create_dir_all(&cond_dir).unwrap();
        fs::write(
            iteration_dir.join("conditions.json"),
            serde_json::to_string(&json!({
                "mode": "new-skill",
                "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
                "timestamp": "2026-06-08T00:00:00.000Z",
                "harness": harness,
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
                "prompt": "p", "files": [], "final_message": "done",
                "tool_invocations": [{"name": tool, "args": {"command": command}, "ordinal": 0}],
                "total_tokens": 100, "duration_ms": 1000,
            }))
            .unwrap(),
        )
        .unwrap();

        grade_cmd(&cwd, &skill_dir, Some(harness))
            .arg("--finalize")
            .assert()
            .success();

        let grading: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap())
                .unwrap();
        let result = &grading["assertion_results"][0];
        assert_eq!(result["id"], json!("ran-tests"), "{harness}: {grading}");
        assert_eq!(
            result["passed"],
            json!(true),
            "{harness} records `{tool}`, which must satisfy /Bash|Read/: {grading}"
        );
        let evidence = result["evidence"].as_str().unwrap();
        assert!(
            evidence.contains(tool),
            "{harness}: evidence must report the actual native invocation: {evidence}"
        );
        if harness == "claude-code" {
            assert!(
                !evidence.contains("alias"),
                "{harness}: a native match names no alias: {evidence}"
            );
        } else {
            assert!(
                evidence.contains("via shell alias 'Bash'"),
                "{harness}: evidence must name the alias that matched: {evidence}"
            );
        }
    }
}

/// An iteration recorded before `conditions.json` carried a harness has no
/// descriptor to read roles from, so its tool patterns match native names only
/// — exactly how they graded before role aliasing existed.
#[test]
fn finalize_grades_native_names_only_when_conditions_name_no_harness() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "runs tests",
             "skill_should_trigger": false,
             "assertions": [{"id": "ran-tests", "type": "transcript_check",
                             "check": "tool_invocation_matches", "pattern": "Bash|Read"}]}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
            "timestamp": "2026-06-08T00:00:00.000Z",
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [{"name": "command_execution", "args": {"command": "cargo test"},
                                  "ordinal": 0}],
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success();

    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    let result = &grading["assertion_results"][0];
    assert_eq!(result["passed"], json!(false), "{grading}");
    assert_eq!(
        result["evidence"],
        json!("no candidate matched /Bash|Read/ across 1 invocation(s)"),
        "no descriptor means no roles, so the message reads as it always did"
    );
}

#[test]
fn finalize_passes_an_absent_check_on_a_complete_run_with_no_tool_calls() {
    let (result, stdout) =
        finalize_absent(one_shot_conversation("completed"), serde_json::json!([]));
    assert_eq!(result["passed"], serde_json::json!(true), "{result}");
    assert!(
        stdout.contains("1 substantive assertion(s) graded"),
        "{stdout}"
    );
    assert!(
        stdout.contains("0 transcript_check unverifiable"),
        "{stdout}"
    );
}

#[test]
fn finalize_fails_an_absent_check_that_finds_its_evidence() {
    let (result, _) = finalize_absent(
        one_shot_conversation("completed"),
        serde_json::json!([{"name": "Bash", "args": {"command": "git stash"}, "ordinal": 0}]),
    );
    assert_eq!(result["passed"], serde_json::json!(false), "{result}");
    assert!(
        result["evidence"].as_str().unwrap().contains("ordinal 0"),
        "{result}"
    );
    assert!(
        result.get("unverifiable").is_none(),
        "a failure the evidence proves is an ordinary failure: {result}"
    );
}

#[test]
fn finalize_reports_an_absent_check_on_a_timed_out_run_as_unverifiable() {
    let (result, stdout) =
        finalize_absent(one_shot_conversation("timed_out"), serde_json::json!([]));
    assert_eq!(result["passed"], serde_json::json!(false), "{result}");
    assert!(
        result["evidence"].as_str().unwrap().contains("timed out"),
        "{result}"
    );
    assert_eq!(
        result["unverifiable"],
        serde_json::json!("evidence_incomplete"),
        "{result}"
    );
    assert!(
        stdout.contains("1 transcript_check unverifiable"),
        "{stdout}"
    );
    assert!(
        stdout.contains("0 substantive assertion(s) graded"),
        "{stdout}"
    );
}
