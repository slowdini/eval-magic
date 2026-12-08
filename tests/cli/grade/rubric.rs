//! `rubric_judge` emission and finalization: point-level verdicts, and
//! unverifiable verdicts kept apart from a score of 0.

use super::*;
use eval_magic::core::layout;
use serde_json::json;
use std::path::PathBuf;

/// A one-cell iteration whose eval carries the given assertions.
fn rubric_iteration(
    assertions: serde_json::Value,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    rubric_iteration_with_judge_samples(assertions, None)
}

/// [`rubric_iteration`] for a run started with `--judge-samples`, which
/// `conditions.json` records only when it is not the default.
fn rubric_iteration_with_judge_samples(
    assertions: serde_json::Value,
    judge_samples: Option<u32>,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let (tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    write_skill(
        &skill_dir.join("mr-review"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [{
            "id": "scored", "prompt": "Review it.", "expected_output": "a review",
            "skill_should_trigger": false,
            "assertions": assertions
        }]}),
    );
    let cwd = root.join("work");
    let iteration_dir = cwd.join(".eval-magic/mr-review/iteration-1");
    let cell = layout::cell_dir(&iteration_dir, "scored", "without_skill");
    fs::create_dir_all(&cell).unwrap();
    let mut conditions = json!({
        "mode": "new-skill",
        "conditions": [{"name": "without_skill", "blind_key": "k-without_skill", "skill_path": null}],
        "timestamp": "2026-08-23T00:00:00Z",
        "harness": "codex"
    });
    if let Some(judge_samples) = judge_samples {
        conditions["judge_samples"] = json!(judge_samples);
    }
    fs::write(
        iteration_dir.join("conditions.json"),
        conditions.to_string(),
    )
    .unwrap();
    fs::write(
        cell.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "scored", "condition": "without_skill", "skill_path": null,
            "prompt": "Review it.", "files": [], "final_message": "Done.",
            "tool_invocations": [], "total_tokens": 10, "duration_ms": 20
        }))
        .unwrap(),
    )
    .unwrap();
    (tmp, skill_dir, cwd, cell)
}

fn levels() -> serde_json::Value {
    json!([
        {"points": 0, "criteria": "Misses the defect."},
        {"points": 2, "criteria": "Names the defect and its impact."},
        {"points": 1, "criteria": "Names the defect only."}
    ])
}

#[test]
fn grade_emits_a_point_level_prompt_listing_levels_highest_first() {
    let (_tmp, skill_dir, cwd, cell) = rubric_iteration(json!([
        {"id": "defect", "type": "rubric_judge", "question": "Does the review find the defect?",
         "levels": levels(), "samples": 2}
    ]));
    grade_cmd(&cwd, &skill_dir, Some("codex"))
        .assert()
        .success()
        .stdout(contains(
            "Judge tasks: 2 (0 skill-invocation meta-judge(s))",
        ));

    let prompt = fs::read_to_string(cell.join("judge-prompts/defect__sample-1.txt")).unwrap();
    let two = prompt
        .find("- 2 points: Names the defect and its impact.")
        .unwrap();
    let one = prompt.find("- 1 point: Names the defect only.").unwrap();
    let zero = prompt.find("- 0 points: Misses the defect.").unwrap();
    assert!(two < one && one < zero, "{prompt}");
    assert!(prompt.contains("\"points\": one of 2, 1, 0, or null when unverifiable"));
    assert!(prompt.contains("The lowest level is a score the run earned"));
    assert!(!prompt.contains("\"passed\""), "{prompt}");

    let tasks: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cell.join("../../judge-tasks.json")).unwrap())
            .unwrap();
    let rubric = tasks["tasks"][0]["rubric"].as_str().unwrap();
    assert!(
        rubric.starts_with("Does the review find the defect?"),
        "{rubric}"
    );
    assert!(
        rubric.contains("- 1 point: Names the defect only."),
        "{rubric}"
    );
}

#[test]
fn finalize_scores_verified_verdicts_and_keeps_unverifiable_ones_out_of_the_score() {
    let (_tmp, skill_dir, cwd, cell) = rubric_iteration(json!([
        {"id": "defect", "type": "rubric_judge", "question": "Does the review find the defect?",
         "levels": levels(), "samples": 4},
        {"id": "unscored", "type": "rubric_judge", "question": "Is it kind?",
         "levels": levels()},
        {"id": "clear", "type": "llm_judge", "rubric": "Is it clear?"}
    ]));
    grade_cmd(&cwd, &skill_dir, Some("codex"))
        .assert()
        .success();
    let responses = cell.join("judge-responses");
    let write = |name: &str, body: serde_json::Value| {
        fs::write(responses.join(name), body.to_string()).unwrap();
    };
    write(
        "defect__sample-1.json",
        json!({"points": 2, "evidence": "quote", "confidence": 0.9}),
    );
    write(
        "defect__sample-2.json",
        json!({"points": 0, "evidence": "missed", "confidence": 0.8}),
    );
    write(
        "defect__sample-3.json",
        json!({"points": 7, "evidence": "off", "confidence": 0.5}),
    );
    // sample 4 is missing.
    write(
        "unscored.json",
        json!({"points": null, "evidence": "no diff", "confidence": 1.0}),
    );
    write(
        "clear.json",
        json!({"passed": true, "evidence": "clear", "confidence": 0.9}),
    );

    let finalized = grade_cmd(&cwd, &skill_dir, Some("codex"))
        .arg("--finalize")
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&finalized.get_output().stderr);
    assert!(
        stderr.contains("off-rubric rubric judge response"),
        "{stderr}"
    );
    assert!(stderr.contains("missing rubric judge response"), "{stderr}");
    assert!(stderr.contains("defect__sample-4.json"), "{stderr}");
    let stdout = String::from_utf8_lossy(&finalized.get_output().stdout);
    assert!(stdout.contains("1 rubric_judge unverifiable"), "{stdout}");

    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cell.join("grading.json")).unwrap()).unwrap();
    let defect = &grading["assertion_results"][0];
    assert_eq!(defect["grader"], "rubric_judge");
    assert_eq!(
        (defect["min_points"].clone(), defect["max_points"].clone()),
        (json!(0), json!(2))
    );
    assert_eq!(
        defect["score"],
        json!({"points": 1.0, "normalized": 0.5, "verified": 2, "unverifiable": 2, "total": 4})
    );
    let samples = defect["judge_samples"].as_array().unwrap();
    assert_eq!(samples[1]["points"], 0, "a chosen 0 is a score");
    assert!(samples[1].get("unverifiable").is_none());
    assert_eq!(samples[2]["points"], serde_json::Value::Null);
    assert_eq!(samples[2]["unverifiable"], "off_rubric");
    assert_eq!(samples[3]["unverifiable"], "missing");

    let unscored = &grading["assertion_results"][1];
    assert_eq!(unscored["score"]["points"], serde_json::Value::Null);
    assert_eq!(
        unscored["judge_samples"][0]["unverifiable"],
        "judge_unverifiable"
    );
    assert_eq!(unscored["judge_samples"][0]["evidence"], "no diff");

    // The pass/fail summary covers only the llm_judge assertion.
    assert_eq!(
        grading["summary"],
        json!({"passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0})
    );
    assert_eq!(
        grading["score_summary"],
        json!({
            "total": 2, "scored": 1, "unverifiable": 1, "unverifiable_samples": 3,
            "points": 1.0, "max_points": 2, "normalized": 0.5
        })
    );
}

#[test]
fn finalize_reads_every_verdict_of_the_run_level_sample_default() {
    let (_tmp, skill_dir, cwd, cell) = rubric_iteration_with_judge_samples(
        json!([
            {"id": "defect", "type": "rubric_judge",
             "question": "Does the review find the defect?", "levels": levels()}
        ]),
        Some(2),
    );
    grade_cmd(&cwd, &skill_dir, Some("codex"))
        .assert()
        .success();
    for (sample, points) in [(1, 2), (2, 1)] {
        fs::write(
            cell.join(format!("judge-responses/defect__sample-{sample}.json")),
            json!({"points": points, "evidence": "quote", "confidence": 0.9}).to_string(),
        )
        .unwrap();
    }

    grade_cmd(&cwd, &skill_dir, Some("codex"))
        .arg("--finalize")
        .assert()
        .success();
    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cell.join("grading.json")).unwrap()).unwrap();
    assert_eq!(
        grading["assertion_results"][0]["score"],
        json!({"points": 1.5, "normalized": 0.75, "verified": 2, "unverifiable": 0, "total": 2})
    );
}

#[test]
fn a_grading_without_rubrics_keeps_its_exact_shape() {
    let (_tmp, skill_dir, cwd, cell) = rubric_iteration(json!([
        {"id": "clear", "type": "llm_judge", "rubric": "Is it clear?"}
    ]));
    grade_cmd(&cwd, &skill_dir, Some("codex"))
        .assert()
        .success();
    fs::write(
        cell.join("judge-responses/clear.json"),
        json!({"passed": false, "evidence": "muddled", "confidence": 0.7}).to_string(),
    )
    .unwrap();
    grade_cmd(&cwd, &skill_dir, Some("codex"))
        .arg("--finalize")
        .assert()
        .success();
    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cell.join("grading.json")).unwrap()).unwrap();
    assert!(grading.get("score_summary").is_none());
    assert_eq!(
        grading["summary"],
        json!({"passed": 0, "failed": 1, "total": 1, "pass_rate": 0.0})
    );
}
