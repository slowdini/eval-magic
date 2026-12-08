//! `grade` on a `skill_should_trigger: false` eval checks that the skill was not used.

use super::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use tempfile::TempDir;

const SLUG: &str = "slow-powers-eval-1-with_skill__mr-review";

/// One negative eval's treatment cell, written by hand with a recorded staged slug.
struct Cell {
    _tmp: TempDir,
    cwd: PathBuf,
    skill_dir: PathBuf,
    cond_dir: PathBuf,
}

impl Cell {
    fn new(tool_invocations: Value, conversation: Value) -> Self {
        let (tmp, root) = canonical_root();
        let skill_dir = root.join("skill-dir");
        let skill_sub = skill_dir.join("mr-review");
        write_skill(
            &skill_sub,
            "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
            &json!({"skill_name": "mr-review", "evals": [
                {"id": "neg-eval", "prompt": "Add a --verbose flag.", "expected_output": "feature",
                 "skill_should_trigger": false,
                 "assertions": [{"id": "a1", "type": "llm_judge", "rubric": "Did it add the flag?"}]}
            ]}),
        );
        let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();
        let cwd = root.join("work");
        let staged_path = cwd
            .join(".claude")
            .join("skills")
            .join(SLUG)
            .join("SKILL.md")
            .to_string_lossy()
            .into_owned();
        let iteration_dir = cwd
            .join(".eval-magic")
            .join("mr-review")
            .join("iteration-1");
        let cond_dir = layout::cell_dir(&iteration_dir, "neg-eval", "with_skill");
        fs::create_dir_all(&cond_dir).unwrap();
        fs::write(
            iteration_dir.join("conditions.json"),
            serde_json::to_string(&json!({
                "mode": "new-skill",
                "conditions": [{"name": "with_skill", "blind_key": "k-with_skill",
                                "skill_path": skill_md, "staged_skill_slug": SLUG}],
                "timestamp": "2026-06-08T00:00:00.000Z",
                "harness": "claude-code",
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "neg-eval", "condition": "with_skill", "skill_path": skill_md,
                "staged_skill_path": staged_path,
                "prompt": "p", "files": [], "final_message": "done",
                "tool_invocations": tool_invocations, "conversation": conversation,
                "total_tokens": 100, "duration_ms": 1000,
            }))
            .unwrap(),
        )
        .unwrap();
        Self {
            _tmp: tmp,
            cwd,
            skill_dir,
            cond_dir,
        }
    }

    /// Run `grade`, returning its stderr.
    fn emit(&self) -> String {
        stderr_of(grade_cmd(&self.cwd, &self.skill_dir, Some("claude-code")))
    }

    /// Run `grade --finalize`, returning its stderr.
    fn finalize(&self) -> String {
        let mut cmd = grade_cmd(&self.cwd, &self.skill_dir, Some("claude-code"));
        cmd.arg("--finalize");
        stderr_of(cmd)
    }

    fn responses(&self) -> PathBuf {
        self.cond_dir.join("judge-responses")
    }

    /// The code-checked non-invocation response `grade` wrote.
    fn response(&self) -> Value {
        read_json(&self.responses().join("__skill_not_invoked.json"))
    }

    fn grading(&self) -> Value {
        read_json(&self.cond_dir.join("grading.json"))
    }

    /// Stand in for the judge on the authored assertion.
    fn judge_a1(&self) {
        fs::create_dir_all(self.responses()).unwrap();
        fs::write(
            self.responses().join("a1.json"),
            json!({"passed": true, "evidence": "ok", "confidence": 0.9}).to_string(),
        )
        .unwrap();
    }
}

fn stderr_of(mut cmd: Command) -> String {
    let output = cmd.assert().success().get_output().clone();
    String::from_utf8(output.stderr).unwrap()
}

fn read_json(path: &std::path::Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// What `grade` leaves for the negative eval of the `grade_omits_meta_check_for_negative_evals`
/// fixture, whose run records no staged slug: a code-checked result that is unverifiable for
/// want of a deterministic signal, no judged `__skill_invoked`, and nothing for the control arm.
pub(super) fn assert_unverifiable_without_a_signal(iteration_dir: &std::path::Path, stderr: &[u8]) {
    let responses =
        layout::cell_dir(iteration_dir, "neg-eval", "with_skill").join("judge-responses");
    let response = read_json(&responses.join("__skill_not_invoked.json"));
    assert_eq!(response["passed"], json!(false), "{response}");
    assert_eq!(
        response["unverifiable"],
        json!("evidence_incomplete"),
        "{response}"
    );
    assert_eq!(response["grader"], json!("transcript_check"), "{response}");
    assert!(
        !responses.join("__skill_invoked.json").exists(),
        "a negative eval is never asked whether the skill was invoked"
    );
    let control =
        layout::cell_dir(iteration_dir, "neg-eval", "without_skill").join("judge-responses");
    assert!(!control.join("__skill_not_invoked.json").exists());
    assert!(!control.join("__skill_invoked.json").exists());
    let stderr = String::from_utf8_lossy(stderr);
    assert!(
        stderr.contains("non-invocation of skill 'mr-review' could not be checked"),
        "{stderr}"
    );
}

fn skill_call() -> Value {
    json!([{"name": "Skill", "args": {"skill": SLUG}, "ordinal": 2}])
}

fn staged_read() -> Value {
    json!([{
        "name": "Bash",
        "args": {"command": format!("cat .claude/skills/{SLUG}/SKILL.md")},
        "result": "---\nname: mr-review",
        "ordinal": 3,
    }])
}

#[test]
fn grade_negative_eval_passes_when_a_complete_trace_never_used_the_skill() {
    let cell = Cell::new(
        json!([{"name": "Bash", "args": {"command": "ls"}, "ordinal": 2}]),
        one_shot_conversation("completed"),
    );
    let emit_stderr = cell.emit();

    let response = cell.response();
    assert_eq!(response["passed"], json!(true), "{response}");
    assert_eq!(response["grader"], json!("transcript_check"), "{response}");
    assert!(response.get("via").is_none(), "{response}");
    assert!(response.get("unverifiable").is_none(), "{response}");
    assert!(
        !emit_stderr.contains("could not be checked"),
        "{emit_stderr}"
    );

    cell.judge_a1();
    let finalize_stderr = cell.finalize();
    let grading = cell.grading();
    assert_eq!(
        grading["meta_results"][0]["id"],
        json!("__skill_not_invoked")
    );
    assert_eq!(
        grading["meta_results"][0]["passed"],
        json!(true),
        "{grading}"
    );
    assert_eq!(
        grading["meta_summary"],
        json!({"passed": 1, "failed": 0, "total": 1, "skill_invoked": false}),
        "a clean run has no unverifiable key"
    );
    assert!(
        !finalize_stderr.contains("skill_should_trigger: false"),
        "{finalize_stderr}"
    );
}

#[test]
fn grade_negative_eval_fails_with_a_via_label_when_the_skill_tool_was_called() {
    let cell = Cell::new(skill_call(), one_shot_conversation("completed"));
    cell.emit();

    let response = cell.response();
    assert_eq!(response["passed"], json!(false), "{response}");
    assert_eq!(response["via"], json!("signature"), "{response}");
    assert!(response.get("unverifiable").is_none(), "{response}");

    cell.judge_a1();
    let finalize_stderr = cell.finalize();
    let grading = cell.grading();
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(true));
    assert_eq!(grading["meta_summary"]["failed"], json!(1), "{grading}");
    assert_eq!(grading["meta_results"][0]["via"], json!("signature"));
    assert!(
        finalize_stderr
            .contains("1 run(s) used the skill on an eval marked skill_should_trigger: false."),
        "{finalize_stderr}"
    );
}

#[test]
fn grade_negative_eval_fails_when_only_the_staged_file_was_read() {
    let cell = Cell::new(staged_read(), one_shot_conversation("completed"));
    cell.emit();

    let response = cell.response();
    assert_eq!(response["passed"], json!(false), "{response}");
    assert_eq!(response["via"], json!("staged_read"), "{response}");
    assert!(
        response["evidence"]
            .as_str()
            .unwrap()
            .contains("best-effort"),
        "{response}"
    );
}

#[test]
fn grade_negative_eval_is_unverifiable_when_the_run_timed_out() {
    let cell = Cell::new(
        json!([{"name": "Bash", "args": {"command": "ls"}, "ordinal": 2}]),
        one_shot_conversation("timed_out"),
    );
    let emit_stderr = cell.emit();

    let response = cell.response();
    assert_eq!(response["passed"], json!(false), "{response}");
    assert_eq!(response["unverifiable"], json!("evidence_incomplete"));
    assert!(response.get("via").is_none(), "{response}");
    assert!(
        emit_stderr.contains("non-invocation of skill 'mr-review' could not be checked"),
        "{emit_stderr}"
    );

    cell.judge_a1();
    let finalize_stderr = cell.finalize();
    let grading = cell.grading();
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(null));
    assert_eq!(
        grading["meta_summary"]["unverifiable"],
        json!(1),
        "{grading}"
    );
    assert_eq!(grading["meta_summary"]["failed"], json!(1), "{grading}");
    assert!(
        finalize_stderr.contains(
            "1 run(s) on a skill_should_trigger: false eval could not be checked for non-invocation"
        ),
        "{finalize_stderr}"
    );
}

/// Finalizing without a response (grade was never run, or the file was lost) is a gap in the
/// evidence, not a verdict.
#[test]
fn grade_finalize_records_a_missing_negative_response_as_unverifiable() {
    let cell = Cell::new(skill_call(), one_shot_conversation("completed"));
    cell.judge_a1();
    let finalize_stderr = cell.finalize();

    assert!(
        finalize_stderr.contains("missing skill-non-invocation meta response"),
        "{finalize_stderr}"
    );
    let grading = cell.grading();
    let meta = &grading["meta_results"][0];
    assert_eq!(meta["id"], json!("__skill_not_invoked"), "{grading}");
    assert_eq!(meta["passed"], json!(false), "{grading}");
    assert_eq!(
        meta["unverifiable"],
        json!("evidence_incomplete"),
        "{grading}"
    );
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(null));
}
