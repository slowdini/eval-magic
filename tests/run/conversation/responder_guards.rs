//! What the responder is shown, and what it is never allowed to deliver.
//!
//! The shared harness exercises the agent template fallback. A dedicated responder
//! template lets the fixture inspect the consultation before it answers.

use super::dispatch_one;
use super::responder::{ANSWER, DONE, conversation_of, prepare, responder_evals, stub_rounds};
use crate::helpers::*;
use eval_magic::core::layout;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use std::fs;
use std::path::{Path, PathBuf};

fn first_capture(cwd: &Path) -> PathBuf {
    let dispatch = read_json(&iteration_dir(cwd).join("dispatch.json"));
    let dir = dispatch["tasks"][0]["responder_dir"].as_str().unwrap();
    Path::new(dir).join("turn-1")
}

#[test]
fn a_responder_runs_with_only_its_prompt_outside_the_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    stub_rounds(tmp.path(), &cwd, "Caching is in place.", "unused", &[]);
    let probe = fixture(&["--emit-cwd", "--list-dir", ".", "--separator", "\n"]);
    let log = fixture(&[
        "--text",
        r#"{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":2,\"output_tokens\":3}}"#,
    ]);
    let verdict = fixture(&[
        "--text",
        &DONE.replace('"', "\\\""),
        "--write",
        "verdict.json",
    ]);
    set_dispatch_field(
        &cwd,
        "responder_exec_template",
        &format!(
            "{probe} --text <eval-root> --text <dispatch_prompt_path> \
             --write <outputs_dir>/probe.txt --files-equal prompt.txt <outputs_dir>/prompt.txt \
             && {log} > <outputs_dir>/codex-events.jsonl && {verdict}"
        ),
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success();

    let iteration = resolved(&iteration_dir(&cwd));
    let capture = first_capture(&cwd);
    let observed = fs::read_to_string(capture.join("probe.txt")).unwrap();
    let mut lines = observed.lines();
    let root = Path::new(lines.next().unwrap());
    let prompt = Path::new(lines.next().unwrap());
    let working_dir = Path::new(lines.next().unwrap());
    assert!(!working_dir.starts_with(&iteration), "{observed}");
    assert_eq!(
        working_dir.parent().unwrap(),
        layout::responders_dir(&iteration)
    );
    assert_eq!(root, working_dir);
    assert_eq!(prompt, working_dir.join("prompt.txt"));
    assert_eq!(lines.collect::<Vec<_>>(), ["prompt.txt"]);
    assert!(
        !working_dir.exists(),
        "scratch left behind at {working_dir:?}"
    );
    assert_eq!(
        fs::read_to_string(capture.join("verdict.json")).unwrap(),
        DONE
    );
    assert_eq!(conversation_of(&cwd, 0)["status"], "completed");
    let slot = capture.parent().unwrap().parent().unwrap();
    let codex = eval_magic::core::Harness::resolve("codex").unwrap();
    let usage = eval_magic::pipeline::collect_run_usage(
        slot,
        Some(eval_magic::adapters::adapter_for(codex)),
    );
    assert_eq!(usage.responder.unwrap().total_tokens, Some(5));
}

#[test]
fn a_failed_responder_leaves_its_verdict_for_audit_without_delivering_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    stub_rounds(tmp.path(), &cwd, "Which cache should I use?", "unused", &[]);
    let verdict = fixture(&[
        "--text",
        &ANSWER.replace('"', "\\\""),
        "--write",
        "verdict.json",
        "--exit",
        "3",
    ]);
    set_dispatch_field(
        &cwd,
        "responder_exec_template",
        &format!(": <eval-root> <dispatch_prompt_path> <outputs_dir> && {verdict}"),
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success();

    let iteration = iteration_dir(&cwd);
    let capture = first_capture(&cwd);
    assert_eq!(
        fs::read_to_string(capture.join("verdict.json")).unwrap(),
        ANSWER
    );
    assert_eq!(
        fs::read_dir(layout::responders_dir(&iteration))
            .unwrap()
            .count(),
        0
    );
    let conversation = conversation_of(&cwd, 0);
    assert_eq!(
        conversation["responder_outcome"]["cause"],
        "dispatch_failed"
    );
    assert_eq!(conversation["delivered_followups"], 0);
}

/// The responder may only tell the agent what the agent already knows. The
/// eval's `expected_output` is the grading criterion, and a responder that had
/// read it could hand the agent the rubric.
#[test]
fn the_consultation_prompt_withholds_the_grading_criteria() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    stub_rounds(
        tmp.path(),
        &cwd,
        "Which cache should I use?",
        "Caching is in place.",
        &[("1", ANSWER), ("2", DONE)],
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success();

    let prompt = fs::read_to_string(first_capture(&cwd).join("prompt.txt"))
        .expect("the first consultation wrote its prompt");

    assert!(prompt.contains("Requests to the pricing API are slow."));
    assert!(prompt.contains("Which cache should I use?"));
    let iteration = resolved(&iteration_dir(&cwd));
    assert!(!prompt.contains(iteration.to_str().unwrap()), "{prompt}");
    assert!(prompt.contains("named `verdict.json` in the same directory as this prompt file."));
    assert!(
        !prompt.contains("a working cache keyed on the pricing endpoint"),
        "the grading criterion must not reach the responder: {prompt}"
    );
}

/// A responder that honestly cannot answer stops the run rather than inventing
/// a reply, and the cause distinguishes the refusal from a broken dispatch.
#[test]
fn a_declined_question_stops_the_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    stub_rounds(
        tmp.path(),
        &cwd,
        "Which production credential should I use?",
        "unused",
        &[(
            "default",
            r#"{"verdict":"cannot_answer","rationale":"it asked for a credential I was never given"}"#,
        )],
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success()
        .stderr(contains("could not answer").and(contains("declined")));

    let conversation = conversation_of(&cwd, 0);
    assert_eq!(conversation["status"], "stopped", "{conversation}");
    assert_eq!(conversation["stop_reason"], "responder_cannot_answer");
    assert_eq!(conversation["responder_outcome"]["cause"], "declined");
    assert_eq!(conversation["delivered_followups"], 0);
    assert_eq!(conversation["stopped_before_followup"], 1);
}

/// A consultation that fails is a stop, not a failed run: `dispatch` still
/// exits zero and the artifact is still written, so the campaign keeps going
/// and the cause says what broke.
#[test]
fn a_failed_consultation_stops_the_run_without_failing_the_dispatch() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    stub_rounds(
        tmp.path(),
        &cwd,
        "Which cache should I use?",
        "unused",
        &[("default", "EXIT-NONZERO")],
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success()
        .stdout(contains("1 stopped"))
        .stderr(contains("dispatch_failed"));

    let conversation = conversation_of(&cwd, 0);
    assert_eq!(conversation["status"], "stopped", "{conversation}");
    assert_eq!(conversation["stop_reason"], "responder_cannot_answer");
    assert_eq!(
        conversation["responder_outcome"]["cause"],
        "dispatch_failed"
    );
}

/// A dispatch that succeeds but writes nothing leaves no reply to deliver. It
/// stops for the same reason a refusal does, with its own cause.
#[test]
fn a_consultation_that_writes_no_verdict_stops_the_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    stub_rounds(
        tmp.path(),
        &cwd,
        "Which cache should I use?",
        "unused",
        &[("default", "")],
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success();

    let conversation = conversation_of(&cwd, 0);
    assert_eq!(conversation["stop_reason"], "responder_cannot_answer");
    assert_eq!(
        conversation["responder_outcome"]["cause"],
        "missing_verdict"
    );
}

/// A reply that fails validation is never delivered. The run stops loudly
/// rather than putting the responder's own work into the transcript.
#[test]
fn a_reply_carrying_code_is_never_delivered() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    stub_rounds(
        tmp.path(),
        &cwd,
        "Which cache should I use?",
        "unused",
        &[(
            "default",
            r#"{"verdict":"answer","reply":"Use this:\n\n```rust\nlet c = Lru::new(128);\n```\n"}"#,
        )],
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let task = &dispatch["tasks"][0];
    let conversation = read_json(Path::new(task["conversation_path"].as_str().unwrap()));

    assert_eq!(conversation["stop_reason"], "responder_cannot_answer");
    assert_eq!(
        conversation["responder_outcome"]["cause"],
        "reply_contains_code"
    );
    assert_eq!(conversation["delivered_followups"], 0);
    assert!(
        !Path::new(task["outputs_dir"].as_str().unwrap())
            .join("turn-2")
            .exists(),
        "a rejected reply delivers no turn"
    );
}

/// A rerun must consult afresh. Reusing the verdict a previous dispatch left
/// on disk would answer this run's agent with a reply written about a different
/// conversation — the silent contamination the responder exists to avoid.
#[test]
fn a_rerun_does_not_reuse_the_previous_dispatch_verdict() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &responder_evals(None));
    prepare(&skill_dir, &cwd);
    let verdicts = stub_rounds(
        tmp.path(),
        &cwd,
        "Which cache should I use?",
        "Caching is in place.",
        &[("1", ANSWER), ("2", DONE)],
    );

    dispatch_one(&skill_dir, &cwd, "codex", 0, false)
        .assert()
        .success();
    assert_eq!(conversation_of(&cwd, 0)["status"], "completed");

    // The responder now writes nothing at all. Its previous verdict is still on
    // disk, and must not be read as this run's answer.
    fs::write(verdicts.join("1.json"), "NO-WRITE").unwrap();
    fs::write(verdicts.join("2.json"), "NO-WRITE").unwrap();

    dispatch_one(&skill_dir, &cwd, "codex", 0, true)
        .assert()
        .success();

    let conversation = conversation_of(&cwd, 0);
    assert_eq!(conversation["status"], "stopped", "{conversation}");
    assert_eq!(
        conversation["responder_outcome"]["cause"], "missing_verdict",
        "{conversation}"
    );
    assert_eq!(conversation["delivered_followups"], 0);
    assert!(!first_capture(&cwd).join("verdict.json").exists());
}
