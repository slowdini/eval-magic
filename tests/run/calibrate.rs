//! `eval-magic calibrate`: judging hand-written fixtures against the rubric level they claim.
//!
//! Every judge here is the hidden `__fixture` command installed as the iteration's frozen
//! `exec_template` (the `codex` descriptor declares no `judge_exec_template`, so judges fall back
//! to it). The stub answers `points: 2` for every task, so the tests vary the fixtures'
//! `expected_points` instead of the answer.

use crate::helpers::*;
use eval_magic::core::layout;
use predicates::str::contains;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// One eval with a three-level rubric (`finds-defect`) and a second rubric no fixture names.
const RUBRIC_EVALS: &str = r#"{
  "skill_name": "mr-review",
  "evals": [{
    "id": "review-loop",
    "prompt": "Review this MR.",
    "expected_output": "a review that finds the defect",
    "assertions": [
      {
        "id": "finds-defect",
        "type": "rubric_judge",
        "question": "Does the review find the injected defect?",
        "levels": [
          {"points": 2, "criteria": "Names the defect and where it is."},
          {"points": 1, "criteria": "Says something is wrong without naming it."},
          {"points": 0, "criteria": "Does not mention the defect."}
        ]
      },
      {
        "id": "other-rubric",
        "type": "rubric_judge",
        "question": "Is the review polite?",
        "levels": [
          {"points": 1, "criteria": "Polite throughout."},
          {"points": 0, "criteria": "Rude somewhere."}
        ]
      }
    ]
  }]
}"#;

/// The criteria text the edit tests replace.
const LEVEL_TWO_CRITERIA: &str = "Names the defect and where it is.";

/// The verdict every task gets from the answering stub.
const ANSWER: &str = r#"{\"points\":2,\"evidence\":\"stub\",\"confidence\":0.9}"#;

/// A judge that answers `points: 2` and appends one line to `log` per call.
fn answering_stub(log: &Path) -> String {
    fixture(&[
        "--write",
        "verdict.json",
        "--append",
        log.to_str().unwrap(),
        "--newline",
        "--text",
        ANSWER,
    ])
}

/// A judge that writes no verdict.
fn silent_stub() -> String {
    fixture(&["--text", "noop"])
}

/// Prepare an iteration of the fixture skill and install `stub` as its judge command.
fn prepared(root: &Path, evals: &str, stub: &str) -> (PathBuf, PathBuf) {
    let (skill_dir, cwd) = setup(root, evals);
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
            "codex",
            "--no-guard",
        ])
        .assert()
        .success();
    set_dispatch_exec_template(&cwd, stub);
    (skill_dir, cwd)
}

fn fixtures_dir(skill_dir: &Path) -> PathBuf {
    skill_dir
        .join("mr-review")
        .join("evals")
        .join("calibration")
}

fn live_evals_path(skill_dir: &Path) -> PathBuf {
    skill_dir.join("mr-review").join("evals").join("evals.json")
}

/// Write a fixture for `finds-defect` of `review-loop`.
fn write_fixture(skill_dir: &Path, id: &str, expected_points: u32) {
    write_fixture_for(
        skill_dir,
        id,
        "review-loop",
        "finds-defect",
        expected_points,
    );
}

fn write_fixture_for(skill_dir: &Path, id: &str, eval: &str, assertion: &str, points: u32) {
    let dir = fixtures_dir(skill_dir);
    fs::create_dir_all(&dir).unwrap();
    let body = json!({
        "eval": eval,
        "assertion": assertion,
        "expected_points": points,
        "final_message": format!("The final message of {id}."),
    });
    fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_string_pretty(&body).unwrap(),
    )
    .unwrap();
}

/// Run `calibrate` against iteration 1 of the fixture skill.
fn calibrate(cwd: &Path, skill_dir: &Path, extra: &[&str]) -> assert_cmd::assert::Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["calibrate", "--skill-dir"])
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

fn calibration_dir(cwd: &Path) -> PathBuf {
    iteration_dir(cwd).join("calibration")
}

fn report_path(cwd: &Path) -> PathBuf {
    calibration_dir(cwd).join("calibration.json")
}

fn read_report(cwd: &Path) -> Value {
    read_json(&report_path(cwd))
}

/// How many judge calls the stub has logged.
fn judge_calls(log: &Path) -> usize {
    fs::read_to_string(log).map_or(0, |text| text.lines().count())
}

/// The verdict files the plan's judge tasks name.
fn verdict_files(cwd: &Path) -> Vec<PathBuf> {
    let tasks = read_json(&calibration_dir(cwd).join("judge-tasks.json"));
    tasks["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| resolve_task_path(cwd, &task["response_path"]))
        .collect()
}

/// The prompt files a plan wrote under `calibration/`.
fn prompt_files(cwd: &Path) -> Vec<PathBuf> {
    walk_paths(&calibration_dir(cwd))
        .into_iter()
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "txt")
                && path
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|dir| dir == "judge-prompts")
        })
        .collect()
}

#[test]
fn calibrate_matches_every_fixture_when_the_judge_agrees() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "level-2-names-it", 2);
    write_fixture(&skill_dir, "level-2-also", 2);

    calibrate(&cwd, &skill_dir, &[])
        .success()
        .stdout(contains("Calibration fixtures: "))
        .stdout(contains("(2 fixture(s), 1 rubric(s))"))
        .stdout(contains(
            "Judge calls: 2 (0 verdict(s) already present); harness: codex; judge model: harness default",
        ))
        .stdout(contains(
            "Dispatched 2 judge call(s), skipped 0: 2/2 verdicts present",
        ))
        .stdout(contains("Calibration: 2 of 2 fixture(s) matched"))
        .stdout(contains("Wrote "));

    assert_eq!(read_report(&cwd)["summary"]["matched"], 2);
    assert_eq!(judge_calls(&log), 2);
}

#[test]
fn calibrate_exits_nonzero_and_names_the_mismatch() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "a-level-2", 2);
    write_fixture(&skill_dir, "b-level-1", 1);

    calibrate(&cwd, &skill_dir, &[])
        .failure()
        .stdout(contains("MISMATCH"))
        .stderr(contains("calibration did not pass: 1 of 2"));

    let report = read_report(&cwd);
    let statuses: Vec<&str> = report["fixtures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["matched", "mismatched"], "{report}");
}

#[test]
fn calibrate_reports_unverifiable_when_the_judge_writes_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &silent_stub());
    write_fixture(&skill_dir, "level-2-names-it", 2);

    calibrate(&cwd, &skill_dir, &[])
        .failure()
        .stdout(contains("UNVERIFIABLE (missing)"))
        .stderr(contains("calibration did not pass"));

    // The report is still written when dispatch was incomplete.
    assert_eq!(read_report(&cwd)["summary"]["unverifiable"], 1);
}

#[test]
fn calibrate_dry_run_writes_the_plan_and_runs_no_judge() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "a-level-2", 2);
    write_fixture(&skill_dir, "b-level-1", 1);

    calibrate(&cwd, &skill_dir, &["--dry-run"])
        .success()
        .stdout(contains("Judge calls: "))
        .stdout(contains("no fixture for level(s) 0"))
        .stdout(contains(
            "Rubrics with no fixture: review-loop/other-rubric",
        ))
        .stdout(contains("Dry run: wrote the prompts and "));

    assert!(calibration_dir(&cwd).join("judge-tasks.json").is_file());
    assert_eq!(prompt_files(&cwd).len(), 2, "one prompt per fixture");
    assert!(!log.exists(), "no judge ran");
    assert!(!report_path(&cwd).exists(), "a dry run writes no report");

    // After a real run, a dry run leaves the report in place.
    calibrate(&cwd, &skill_dir, &[]).failure();
    let report = fs::read(report_path(&cwd)).unwrap();
    assert_eq!(judge_calls(&log), 2);

    calibrate(&cwd, &skill_dir, &["--dry-run"]).success();
    assert_eq!(fs::read(report_path(&cwd)).unwrap(), report);
    assert_eq!(judge_calls(&log), 2, "the dry run dispatched nothing");

    // Even with `--overwrite`, a dry run discards no verdict that is still valid, and counts
    // none as reused: a real `--overwrite` run would judge every fixture again.
    let verdicts = verdict_files(&cwd);
    assert_eq!(verdicts.len(), 2);
    calibrate(&cwd, &skill_dir, &["--dry-run", "--overwrite"])
        .success()
        .stdout(contains("Judge calls: 2 (0 verdict(s) already present)"));
    for verdict in &verdicts {
        assert!(verdict.is_file(), "{verdict:?} was discarded by a dry run");
    }
    assert_eq!(judge_calls(&log), 2);
}

#[test]
fn calibrate_dry_run_builds_the_bundle_from_a_fixture_patch() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    let dir = fixtures_dir(&skill_dir);
    fs::create_dir_all(dir.join("patches")).unwrap();
    // A string continuation would strip the context line's leading space, so join the lines.
    let patch = [
        "diff --git a/src/loop.rs b/src/loop.rs",
        "--- a/src/loop.rs",
        "+++ b/src/loop.rs",
        "@@ -1,2 +1,4 @@",
        " fn run() {",
        "+    let bound = 10;",
        "+    check(bound);",
        " }",
        "",
    ]
    .join("\n");
    fs::write(dir.join("patches/partial-fix.patch"), &patch).unwrap();
    let body = json!({
        "eval": "review-loop", "assertion": "finds-defect", "expected_points": 1,
        "final_message": "Fixed the bound.", "patch_file": "patches/partial-fix.patch"
    });
    fs::write(dir.join("level-1-partial-fix.json"), body.to_string()).unwrap();

    calibrate(&cwd, &skill_dir, &["--dry-run"]).success();

    let prompts = prompt_files(&cwd);
    assert_eq!(prompts.len(), 1);
    let prompt = fs::read_to_string(&prompts[0]).unwrap();
    assert!(prompt.contains("1 files, +2/-0 lines, 1 hunks"), "{prompt}");
    assert!(prompt.contains("src/loop.rs"), "{prompt}");
    assert!(prompt.contains("+    check(bound);"), "{prompt}");
    assert!(!log.exists(), "no judge ran");
}

#[test]
fn calibrate_reuses_unchanged_verdicts_and_rejudges_after_a_rubric_edit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "level-2-names-it", 2);
    write_fixture(&skill_dir, "level-2-also", 2);

    calibrate(&cwd, &skill_dir, &[]).success();
    assert_eq!(judge_calls(&log), 2);

    calibrate(&cwd, &skill_dir, &[])
        .success()
        .stdout(contains("Judge calls: 2 (2 verdict(s) already present)"));
    assert_eq!(
        judge_calls(&log),
        2,
        "unchanged prompts reuse their verdicts"
    );

    let live = live_evals_path(&skill_dir);
    let edited = fs::read_to_string(&live).unwrap().replace(
        LEVEL_TWO_CRITERIA,
        "Names the defect, where it is, and a failing input.",
    );
    assert_ne!(edited, fs::read_to_string(&live).unwrap());
    fs::write(&live, edited).unwrap();
    calibrate(&cwd, &skill_dir, &[]).success();
    assert_eq!(judge_calls(&log), 4, "an edited rubric is rejudged");

    calibrate(&cwd, &skill_dir, &["--overwrite"]).success();
    assert_eq!(judge_calls(&log), 6, "--overwrite rejudges every fixture");
}

#[test]
fn calibrate_replaces_the_previous_report() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "level-2-names-it", 2);
    write_fixture(&skill_dir, "level-2-also", 2);

    calibrate(&cwd, &skill_dir, &[]).success();
    assert_eq!(read_report(&cwd)["summary"]["matched"], 2);

    // The judge now writes nothing, and `--overwrite` discards the earlier verdicts.
    set_dispatch_exec_template(&cwd, &silent_stub());
    calibrate(&cwd, &skill_dir, &["--overwrite"]).failure();

    let report = read_report(&cwd);
    assert_eq!(report["summary"]["matched"], 0, "{report}");
    assert_eq!(report["summary"]["unverifiable"], 2, "{report}");
}

/// A judge's cwd is its own directory, so the stub reaches the report by absolute path; it exits
/// zero only while that report exists, so a judge that reports "exited with" saw none.
#[test]
fn calibrate_removes_the_previous_report_before_any_judge_runs() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "level-2-names-it", 2);
    calibrate(&cwd, &skill_dir, &[]).success();
    let report = report_path(&cwd);
    assert!(report.is_file());

    set_dispatch_exec_template(
        &cwd,
        &fixture(&[
            "--require-file",
            report.to_str().unwrap(),
            "--write",
            "verdict.json",
            "--text",
            ANSWER,
        ]),
    );
    calibrate(&cwd, &skill_dir, &["--overwrite"])
        .failure()
        .stderr(contains("judge command exited with"));
}

/// A calibration judge cannot tell from where it runs, or from what it can list, that it is
/// judging a fixture: its directory is named like any other judge's, and it holds the cell's judge
/// files and the prompt copy under the same names a real run's judge sees.
#[test]
fn a_calibration_judge_runs_from_a_directory_that_names_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &probing_judge_command(ANSWER));
    write_fixture(&skill_dir, "level-2-names-it", 2);

    calibrate(&cwd, &skill_dir, &[]).success();

    let tasks = read_json(&calibration_dir(&cwd).join("judge-tasks.json"));
    let tasks = tasks["tasks"].as_array().unwrap();
    assert!(!tasks.is_empty());
    for task in tasks {
        let capture = resolve_task_path(&cwd, &task["response_path"]).with_extension("");
        let judge_cwd = fs::read_to_string(capture.join("cwd.txt")).unwrap();
        let listing = fs::read_to_string(capture.join("files.txt")).unwrap();
        for (what, text) in [("working directory", &judge_cwd), ("file list", &listing)] {
            for needle in ["calibration", "fixture-"] {
                assert!(!text.contains(needle), "the {what} names {needle}: {text}");
            }
        }
        let cell = resolve_task_path(&cwd, &task["run_record_path"])
            .parent()
            .unwrap()
            .to_path_buf();
        assert_eq!(
            listing.lines().collect::<Vec<_>>(),
            judge_directory_files(&cell),
            "exactly the calibration cell's judge files and the prompt copy"
        );
    }
}

#[test]
fn calibrate_leaves_iteration_results_and_baselines_untouched() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "level-2-names-it", 2);

    let iteration = iteration_dir(&cwd);
    let cell = layout::cell_dir(&iteration, "review-loop", "with_skill");
    fs::create_dir_all(&cell).unwrap();
    let results = [
        (
            iteration.join("benchmark.json"),
            r#"{"delta":{"pass_rate":0.5}}"#,
        ),
        (cell.join("grading.json"), r#"{"summary":{"pass_rate":1}}"#),
        (
            cell.join("judge-evidence.md"),
            "# Judge evidence bundle\n\nexact bounded evidence\n",
        ),
    ];
    for (path, bytes) in &results {
        fs::write(path, bytes).unwrap();
    }

    calibrate(&cwd, &skill_dir, &[]).success();

    for (path, bytes) in &results {
        assert_eq!(&fs::read_to_string(path).unwrap(), bytes, "{path:?}");
    }
    assert!(
        !iteration.join("judge-tasks.json").exists(),
        "calibration writes its own judge-tasks.json under calibration/, not the iteration's"
    );

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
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

    let baseline = skill_dir.join("mr-review").join("evals").join("baseline");
    assert!(
        baseline.join("benchmark.json").is_file(),
        "the baseline was promoted"
    );
    assert_eq!(
        files_naming(&baseline, &["fixture-", "calibration"]),
        Vec::<String>::new(),
        "no baseline file names or holds calibration material"
    );
}

#[test]
fn calibrate_rejects_a_bad_fixture_before_any_judge_runs() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "good", 2);
    write_fixture_for(
        &skill_dir,
        "names-nothing",
        "review-loop",
        "no-such-assertion",
        1,
    );

    calibrate(&cwd, &skill_dir, &[])
        .failure()
        .stderr(contains("1 calibration fixture problem(s)"))
        .stderr(contains("names-nothing.json"));

    assert!(!log.exists(), "no judge ran");
    assert!(!calibration_dir(&cwd).exists(), "nothing was written");
}

#[test]
fn calibrate_only_and_skip_select_evals_with_fixtures() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let mut config: Value = serde_json::from_str(RUBRIC_EVALS).unwrap();
    let mut second = config["evals"][0].clone();
    second["id"] = json!("second-loop");
    config["evals"].as_array_mut().unwrap().push(second);
    let (skill_dir, cwd) = prepared(
        tmp.path(),
        &serde_json::to_string(&config).unwrap(),
        &answering_stub(&log),
    );
    write_fixture_for(&skill_dir, "a-first", "review-loop", "finds-defect", 2);
    write_fixture_for(&skill_dir, "b-second", "second-loop", "finds-defect", 2);

    let judged_evals = |cwd: &Path| -> Vec<String> {
        read_report(cwd)["fixtures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|result| result["eval_id"].as_str().unwrap().to_string())
            .collect()
    };

    calibrate(&cwd, &skill_dir, &["--only", "review-loop"]).success();
    assert_eq!(judged_evals(&cwd), ["review-loop"]);
    assert_eq!(judge_calls(&log), 1);

    calibrate(&cwd, &skill_dir, &["--skip", "review-loop"]).success();
    assert_eq!(judged_evals(&cwd), ["second-loop"]);
    assert_eq!(judge_calls(&log), 2);

    calibrate(&cwd, &skill_dir, &["--only", "nope"])
        .failure()
        .stderr(contains("unknown eval id(s): nope. Available ids:"));
    assert_eq!(judge_calls(&log), 2, "a bad selection dispatches nothing");
}

/// A plan warning appears in the report's warnings too, and must not be printed a second time.
#[test]
fn calibrate_prints_a_plan_warning_once() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "level-2-names-it", 2);

    // Turns added to the live file after `run`: a fixture judges the eval as a one-round run.
    let mut config: Value = read_json(&live_evals_path(&skill_dir));
    config["evals"][0]["turns"] = json!([{"prompt": "go on", "deliver_when": "always"}]);
    fs::write(live_evals_path(&skill_dir), config.to_string()).unwrap();

    let assert = calibrate(&cwd, &skill_dir, &[]).success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    let warning = "eval 'review-loop' is multi-turn, plan-mode or interactive";
    assert_eq!(stderr.matches(warning).count(), 1, "{stderr}");
    assert!(stderr.contains(&format!("⚠ {warning}")), "{stderr}");
}

#[test]
fn calibrate_judges_with_the_live_rubric_not_the_frozen_copy() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("judge-calls.log");
    let (skill_dir, cwd) = prepared(tmp.path(), RUBRIC_EVALS, &answering_stub(&log));
    write_fixture(&skill_dir, "level-2-names-it", 2);

    // Edited after `run`, so the iteration's frozen copy still has the old text.
    let live = live_evals_path(&skill_dir);
    let edited = fs::read_to_string(&live).unwrap().replace(
        LEVEL_TWO_CRITERIA,
        "Names the defect and quotes the failing line.",
    );
    fs::write(&live, edited).unwrap();

    calibrate(&cwd, &skill_dir, &["--dry-run"]).success();

    let prompts = prompt_files(&cwd);
    assert_eq!(prompts.len(), 1);
    let prompt = fs::read_to_string(&prompts[0]).unwrap();
    assert!(
        prompt.contains("Names the defect and quotes the failing line."),
        "{prompt}"
    );
    assert!(!prompt.contains(LEVEL_TWO_CRITERIA), "{prompt}");
}
