//! Runner-driven judge dispatch: `eval-magic dispatch --judges`.

use crate::helpers::*;
use predicates::str::contains;
use std::fs;
use std::path::{Path, PathBuf};

/// Two `llm_judge` assertions, so both arms emit judge tasks and one condition
/// carries more than one — which is what makes a shared capture path collide.
const JUDGED_EVALS: &str = r#"{
  "skill_name": "mr-review",
  "evals": [{
    "id": "reviewed",
    "prompt": "Review this MR.",
    "expected_output": "a clear review",
    "assertions": [
      {"id": "clear", "type": "llm_judge", "rubric": "Was the review clear?"},
      {"id": "concise", "type": "llm_judge", "rubric": "Was the review concise?"}
    ]
  }]
}"#;

const SAMPLED_JUDGED_EVALS: &str = r#"{
  "skill_name": "mr-review",
  "evals": [{
    "id": "reviewed",
    "prompt": "Review this MR.",
    "expected_output": "a clear review",
    "assertions": [
      {"id": "clear", "type": "llm_judge", "rubric": "Was the review clear?", "samples": 2}
    ]
  }]
}"#;

/// The runner dispatches judge tasks the same way it dispatches eval tasks: it
/// skips verdicts that already exist, runs the ones that do not, and reports
/// how many are present. Before this, an operator pasted a `jq`/`xargs`
/// pipeline out of `RUNBOOK.md` to do it.
#[test]
fn dispatch_judges_runs_missing_verdicts_and_skips_present_ones() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);

    let judge_tasks = read_json(&iteration_dir(&cwd).join("judge-tasks.json"));
    let tasks = judge_tasks["tasks"].as_array().unwrap().clone();
    assert!(tasks.len() >= 2, "both conditions judge: {judge_tasks}");

    // Pre-answer the first task; the runner must leave it alone.
    let answered = Path::new(tasks[0]["response_path"].as_str().unwrap());
    fs::create_dir_all(answered.parent().unwrap()).unwrap();
    fs::write(
        answered,
        r#"{"passed":true,"evidence":"pre-existing","confidence":0.9}"#,
    )
    .unwrap();

    stub_judge_template(&cwd, &judge_stub(tmp.path()));

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--judges", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .assert()
        .success()
        .stdout(contains(format!(
            "{}/{} verdicts present",
            tasks.len(),
            tasks.len()
        )));

    assert_eq!(
        fs::read_to_string(answered).unwrap(),
        r#"{"passed":true,"evidence":"pre-existing","confidence":0.9}"#,
        "an existing verdict is never redispatched"
    );
    for task in &tasks[1..] {
        let response = read_json(Path::new(task["response_path"].as_str().unwrap()));
        assert_eq!(response["evidence"], "stub verdict", "{response}");
    }
}

/// Every judge task captures its transcript in its own directory. Several
/// assertions share one `judge-responses/` directory, so binding the capture to
/// that directory would have them overwrite each other's events file.
#[test]
fn each_judge_task_captures_its_transcript_separately() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);
    stub_judge_template(&cwd, &judge_stub(tmp.path()));

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--judges", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .assert()
        .success();

    let judge_tasks = read_json(&iteration_dir(&cwd).join("judge-tasks.json"));
    let captures: Vec<_> = judge_tasks["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            let response = Path::new(task["response_path"].as_str().unwrap());
            response.with_extension("").join("codex-events.jsonl")
        })
        .collect();
    for capture in &captures {
        assert!(capture.is_file(), "missing judge transcript {capture:?}");
    }
    let distinct: std::collections::BTreeSet<_> = captures.iter().collect();
    assert_eq!(
        distinct.len(),
        captures.len(),
        "each judge task needs its own capture path"
    );
}

/// A missing verdict is reported and exits nonzero, so a script can tell a
/// finished judge batch from one that still needs a rerun.
#[test]
fn dispatch_judges_exits_nonzero_while_a_verdict_is_missing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);

    // A judge that answers nothing: the batch runs, but no verdict lands.
    let script = tmp.path().join("silent-judge.sh");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    stub_judge_template(&cwd, &format!("sh \"{}\"", script.to_string_lossy()));

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--judges", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .assert()
        .failure()
        .stdout(contains("0/"))
        .stderr(contains("verdict"));
}

/// Sample coordinates belong in dispatch failures so an operator can rerun
/// the exact missing judge without confusing it with another independent vote.
#[test]
fn sampled_judge_failures_name_the_sample() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), SAMPLED_JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);

    let script = tmp.path().join("fail-second-sample.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
outputs=$1
case "$outputs" in
  *__sample-2) exit 7 ;;
  *) printf '%s\n' '{"passed":true,"evidence":"stub verdict","confidence":0.8}' > "${outputs}.json" ;;
esac
"#,
    )
    .unwrap();
    stub_judge_template(
        &cwd,
        &format!("sh \"{}\" <outputs_dir>", script.to_string_lossy()),
    );

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--judges", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .assert()
        .failure()
        .stderr(contains("reviewed:with_skill:clear:sample-2-of-2"))
        .stderr(contains("reviewed:without_skill:clear:sample-2-of-2"));
}

/// Two evals, each with one judged assertion, so a judge batch spans both.
const TWO_EVAL_JUDGED_EVALS: &str = r#"{
  "skill_name": "mr-review",
  "evals": [
    {
      "id": "alpha",
      "prompt": "Review this MR.",
      "expected_output": "a clear review",
      "assertions": [{"id": "clear", "type": "llm_judge", "rubric": "Was the review clear?"}]
    },
    {
      "id": "beta",
      "prompt": "Review that MR.",
      "expected_output": "a concise review",
      "assertions": [{"id": "concise", "type": "llm_judge", "rubric": "Was the review concise?"}]
    }
  ]
}"#;

/// `dispatch --judges --only alpha` judges only alpha. The batch is complete
/// once alpha's verdicts exist, even though beta's do not.
#[test]
fn dispatch_judges_only_runs_the_selected_eval() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), TWO_EVAL_JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);
    stub_judge_template(&cwd, &judge_stub(tmp.path()));

    dispatch_judges(&cwd, &skill_dir, &["--only", "alpha"])
        .success()
        .stdout(contains("2/2 verdicts present"));

    assert_judged_only(&cwd, "alpha", "beta");
}

/// `--skip` is the mirror image: every eval but the named one is judged.
#[test]
fn dispatch_judges_skip_leaves_the_named_eval_unjudged() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), TWO_EVAL_JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);
    stub_judge_template(&cwd, &judge_stub(tmp.path()));

    dispatch_judges(&cwd, &skill_dir, &["--skip", "beta"])
        .success()
        .stdout(contains("2/2 verdicts present"));

    assert_judged_only(&cwd, "alpha", "beta");
}

/// An id `--only` does not know is an error before any judge runs, and the
/// message lists the ids the plan does have.
#[test]
fn dispatch_judges_rejects_an_unknown_eval_id() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), TWO_EVAL_JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);
    stub_judge_template(&cwd, &judge_stub(tmp.path()));

    dispatch_judges(&cwd, &skill_dir, &["--only", "nope"])
        .failure()
        .stderr(contains("unknown eval id(s): nope"))
        .stderr(contains("Available ids: alpha, beta"));

    for eval_id in ["alpha", "beta"] {
        for response in judge_responses(&cwd, eval_id) {
            assert!(!response.exists(), "nothing ran: {response:?}");
        }
    }
}

/// Agent dispatch honors `--only` too: only the named eval's tasks run.
#[test]
fn dispatch_only_runs_the_selected_eval_agent_tasks() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), TWO_EVAL_JUDGED_EVALS);
    run_iteration(&skill_dir, &cwd);
    set_descriptor_template(&cwd, "exec_template", &eval_stub(tmp.path()));

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
            "--only",
            "alpha",
        ])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let mut ran = 0;
    for task in dispatch["tasks"].as_array().unwrap() {
        let events = resolve_task_path(&cwd, &task["outputs_dir"])
            .join("turn-1")
            .join("codex-events.jsonl");
        if task["eval_id"].as_str() == Some("alpha") {
            assert!(events.is_file(), "alpha task did not run: {events:?}");
            ran += 1;
        } else {
            assert!(!events.exists(), "unselected task ran: {events:?}");
        }
    }
    assert!(ran > 0, "alpha has agent tasks in the plan: {dispatch}");
}

/// Run `dispatch --judges` against the fixture iteration with extra flags.
fn dispatch_judges(cwd: &Path, skill_dir: &Path, extra: &[&str]) -> assert_cmd::assert::Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["dispatch", "--judges", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .args(extra)
        .assert()
}

/// The verdict paths `judge-tasks.json` assigns to one eval.
fn judge_responses(cwd: &Path, eval_id: &str) -> Vec<PathBuf> {
    let judge_tasks = read_json(&iteration_dir(cwd).join("judge-tasks.json"));
    judge_tasks["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|task| task["eval_id"].as_str() == Some(eval_id))
        .map(|task| PathBuf::from(task["response_path"].as_str().unwrap()))
        .collect()
}

/// Every verdict of `judged` exists and none of `unjudged` does.
fn assert_judged_only(cwd: &Path, judged: &str, unjudged: &str) {
    let judged_paths = judge_responses(cwd, judged);
    assert!(!judged_paths.is_empty(), "{judged} has judge tasks");
    for response in judged_paths {
        assert!(response.is_file(), "{judged} was judged: {response:?}");
    }
    for response in judge_responses(cwd, unjudged) {
        assert!(
            !response.exists(),
            "{unjudged} was not selected: {response:?}"
        );
    }
}

/// Run `run` for the fixture skill, preparing the iteration without dispatching.
fn run_iteration(skill_dir: &Path, cwd: &Path) {
    skill_eval()
        .current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "codex",
            "--no-guard",
        ])
        .assert()
        .success();
}

/// An eval stub that writes a complete codex transcript into its outputs dir.
fn eval_stub(dir: &Path) -> String {
    let script = dir.join("eval-stub.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
outputs=$1
printf '%s\n' '{"type":"thread.started","thread_id":"session-1"}' > "$outputs/codex-events.jsonl"
printf '%s\n' '{"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"I reviewed the MR."}}' >> "$outputs/codex-events.jsonl"
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":2,"output_tokens":3}}' >> "$outputs/codex-events.jsonl"
"#,
    )
    .unwrap();
    format!("sh \"{}\" <outputs_dir>", script.to_string_lossy())
}

/// Prepare an iteration, dispatch its eval tasks through a stub, and ingest, so
/// `judge-tasks.json` exists to dispatch judges from.
fn prepare_and_dispatch(tmp: &Path, skill_dir: &Path, cwd: &Path) {
    run_iteration(skill_dir, cwd);
    set_descriptor_template(cwd, "exec_template", &eval_stub(tmp));

    skill_eval()
        .current_dir(cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .assert()
        .success();

    // Judge tasks are emitted here. The exit status is deliberately discarded:
    // ingest exits nonzero while verdicts are outstanding, which is exactly the
    // state this fixture wants to hand to the judge dispatcher.
    let _ = skill_eval()
        .current_dir(cwd)
        .args(["ingest", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .assert();
}

/// A judge stub: derives the verdict path from its capture directory the way a
/// real judge reads it out of its prompt, and writes a verdict there.
fn judge_stub(dir: &Path) -> String {
    let script = dir.join("judge-stub.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
outputs=$1
printf '%s\n' '{"type":"thread.started","thread_id":"judge-1"}' > "$outputs/codex-events.jsonl"
printf '%s\n' '{"passed":true,"evidence":"stub verdict","confidence":0.8}' > "${outputs}.json"
"#,
    )
    .unwrap();
    format!("sh \"{}\" <outputs_dir>", script.to_string_lossy())
}

fn stub_judge_template(cwd: &Path, template: &str) {
    set_descriptor_template(cwd, "exec_template", template);
}

/// Swap one template in the frozen descriptor `dispatch.json` carries.
fn set_descriptor_template(cwd: &Path, field: &str, template: &str) {
    set_dispatch_field(cwd, field, template);
}

/// A judge runs with the same dispatch environment an agent gets, so the
/// claude-code default must reach judge processes too. The judge task is
/// written directly: ingest would otherwise need a full eval dispatch first.
#[test]
fn claude_code_judge_dispatch_disables_claudeai_connectors() {
    assert_judge_dispatch_disables_connectors("exec_template");
}

/// A role template is wrapped like the agent command, so it keeps the dispatch
/// environment too.
#[test]
fn a_judge_template_carries_the_dispatch_environment() {
    assert_judge_dispatch_disables_connectors("judge_exec_template");
}

/// Dispatch one judge task through a stub declared in descriptor field `field`
/// and assert the process saw `ENABLE_CLAUDEAI_MCP_SERVERS=false`.
fn assert_judge_dispatch_disables_connectors(field: &str) {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
            "--no-guard",
        ])
        .assert()
        .success();

    let response = iteration_dir(&cwd)
        .join("judge-responses")
        .join("clear.json");
    let judge_tasks = serde_json::json!({
        "tasks": [{
            "eval_id": "reviewed",
            "condition": "with_skill",
            "assertion_id": "clear",
            "response_path": response.to_str().unwrap(),
            "dispatch_prompt_path": tmp.path().join("prompt.md").to_str().unwrap(),
        }]
    });
    fs::write(
        iteration_dir(&cwd).join("judge-tasks.json"),
        judge_tasks.to_string(),
    )
    .unwrap();

    // Stands in for `claude -p`: records the variable it was spawned with, then
    // writes a verdict so the batch completes.
    let record = tmp.path().join("judge-claudeai-env.txt");
    let verdict = r#"{\"passed\":true,\"evidence\":\"stub verdict\",\"confidence\":0.8}"#;
    // The trailing `: {mode_args} ...` keeps the slot claude-code's [plan_mode]
    // requires and names the three paths a role template must reference; the
    // `:` builtin ignores the words it expands to.
    let template = format!(
        "{} && {} && : {{mode_args}} <eval-root> <dispatch_prompt_path> <outputs_dir>",
        fixture(&[
            "--echo-env",
            "ENABLE_CLAUDEAI_MCP_SERVERS",
            "--write",
            record.to_str().unwrap(),
        ]),
        fixture(&[
            "--text",
            verdict,
            "--newline",
            "--write",
            response.to_str().unwrap(),
        ]),
    );
    set_descriptor_template(&cwd, field, &template);
    if field == "exec_template" {
        // claude-code declares its own judge command, so the fallback to
        // `exec_template` needs that one out of the way.
        remove_dispatch_field(&cwd, "judge_exec_template");
    }

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--judges", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "claude-code",
        ])
        .assert()
        .success();

    assert_eq!(fs::read_to_string(&record).unwrap(), "false");
}

/// The verdict a judge stub writes, escaped for a `__fixture --text "..."` argument.
const STUB_VERDICT: &str = r#"{\"passed\":true,\"evidence\":\"stub verdict\",\"confidence\":0.8}"#;

/// A command that appends `marker` to `record` (one line per run) and then writes a
/// verdict to the judge's `<outputs_dir>.json`. The trailing `:` names the other two
/// paths a role template must reference; the builtin ignores the words it expands to.
fn marking_judge_command(marker: &str, record: &Path) -> String {
    format!(
        "{} && {} && : <eval-root> <dispatch_prompt_path>",
        fixture(&[
            "--text",
            marker,
            "--newline",
            "--append",
            record.to_str().unwrap()
        ]),
        fixture(&["--text", STUB_VERDICT, "--write", "<outputs_dir>.json"]),
    )
}

/// The marker lines every judge process appended to `record`.
fn recorded_markers(record: &Path) -> Vec<String> {
    fs::read_to_string(record)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// A harness that declares `judge_exec_template` runs judges through it, while the
/// eval agents keep running `exec_template`.
#[test]
fn a_judge_uses_the_judge_template_while_agents_keep_exec_template() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);

    let record = tmp.path().join("judge-markers.txt");
    // The agent template records a different marker and writes no verdict, so a
    // judge that ran it would leave its verdict missing.
    set_dispatch_field(
        &cwd,
        "exec_template",
        &fixture(&[
            "--text",
            "agent-template",
            "--newline",
            "--append",
            record.to_str().unwrap(),
        ]),
    );
    set_dispatch_field(
        &cwd,
        "judge_exec_template",
        &marking_judge_command("judge-template", &record),
    );

    dispatch_judges(&cwd, &skill_dir, &[])
        .success()
        .stdout(contains("verdicts present"));

    let tasks = read_json(&iteration_dir(&cwd).join("judge-tasks.json"));
    let judge_tasks = tasks["tasks"].as_array().unwrap().len();
    assert!(judge_tasks > 0, "the fixture has judge tasks");
    assert_eq!(
        recorded_markers(&record),
        vec!["judge-template"; judge_tasks],
        "every judge ran the judge template and nothing ran the agent template"
    );
}

/// A harness with no `judge_exec_template` runs judges through `exec_template`.
#[test]
fn a_judge_falls_back_to_exec_template_without_a_judge_template() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);

    let record = tmp.path().join("judge-markers.txt");
    set_dispatch_field(
        &cwd,
        "exec_template",
        &marking_judge_command("agent-template", &record),
    );

    dispatch_judges(&cwd, &skill_dir, &[]).success();

    let tasks = read_json(&iteration_dir(&cwd).join("judge-tasks.json"));
    let judge_tasks = tasks["tasks"].as_array().unwrap().len();
    assert_eq!(
        recorded_markers(&record),
        vec!["agent-template"; judge_tasks],
        "every judge fell back to the exec template"
    );
}

/// A judge runs from the iteration directory, outside every guarded task env,
/// so it must not inherit the eval dispatch's hook-trust bypass. The stub
/// records the guard fragment it was handed.
#[test]
fn a_judge_dispatch_carries_no_guard_arguments() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED_EVALS);
    prepare_and_dispatch(tmp.path(), &skill_dir, &cwd);

    let seen = tmp.path().join("guard-args.log");
    let script = tmp.path().join("guard-probe.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
outputs=$1
guard=$2
printf '[%s]\n' "$guard" >> "$3"
printf '%s\n' '{"passed":true,"evidence":"stub verdict","confidence":0.8}' > "${outputs}.json"
"#,
    )
    .unwrap();
    // `{guard_args}` renders as the descriptor's fragment when the guard is on
    // and as the empty string when it is off.
    set_descriptor_template(
        &cwd,
        "exec_template",
        &format!(
            "sh \"{}\" <outputs_dir> \"{{guard_args}}\" \"{}\"",
            script.to_string_lossy(),
            seen.to_string_lossy()
        ),
    );

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--judges", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .assert()
        .success();

    let recorded = fs::read_to_string(&seen).unwrap();
    assert!(!recorded.trim().is_empty(), "the judge stub ran");
    for line in recorded.lines() {
        assert_eq!(
            line, "[]",
            "a judge must get no guard arguments: {recorded}"
        );
    }
}
