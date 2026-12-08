use super::*;
use assert_cmd::Command;
use eval_magic::core::layout;

/// `<subcommand>` over the single iteration these tests build, for the cool harness.
fn cool(cwd: &Path, skill_dir: &Path, subcommand: &str) -> Command {
    let mut command = skill_eval();
    command
        .current_dir(cwd)
        .args([subcommand, "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--harness",
            "cool-custom-harness",
            "--iteration",
            "1",
        ]);
    command
}

fn mutant_of(destination: &str, source: &str) -> Value {
    json!({ "replace": { destination: source } })
}

#[test]
fn a_mutation_check_flows_through_run_ingest_finalize_and_aggregate() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "pager",
            "prompt": "do the task",
            "expected_output": "the tests notice the planted bug",
            "skill_should_trigger": false,
            "assertions": [
                {
                    "id": "caught",
                    "type": "mutation_check",
                    "command": fixture(&["--require-file-text", "src/lib.txt", "good"]),
                    "mutant": mutant_of("src/lib.txt", "mutants/bad.txt"),
                    "reference": mutant_of("src/lib.txt", "reference/good.txt")
                },
                {
                    "id": "missed",
                    "type": "mutation_check",
                    "command": fixture(&["--exit", "0"]),
                    "mutant": mutant_of("src/lib.txt", "mutants/bad.txt"),
                    "weight": 0.5
                }
            ]
        }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &serde_json::to_string(&evals).unwrap());
    write_project_descriptor(&cwd);
    fs::create_dir_all(tmp.path().join("codebase/src")).unwrap();
    fs::write(tmp.path().join("codebase/src/lib.txt"), "good").unwrap();
    let evals_dir = skill_dir.join("mr-review/evals");
    fs::create_dir_all(evals_dir.join("mutants")).unwrap();
    fs::create_dir_all(evals_dir.join("reference")).unwrap();
    fs::write(evals_dir.join("mutants/bad.txt"), "bad").unwrap();
    fs::write(evals_dir.join("reference/good.txt"), "good").unwrap();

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
            "cool-custom-harness",
        ])
        .assert()
        .success();
    let tasks = dispatch_tasks(&cwd);
    for task in &tasks {
        write_cool_task_result(&cwd, task);
    }

    cool(&cwd, &skill_dir, "ingest")
        .assert()
        .success()
        .stdout(contains(
            "Mutation checks: 4 executed, 0 reused, 2 failed, 0 unverifiable, 0 skipped (missing run.json)",
        ));

    for condition in ["with_skill", "without_skill"] {
        let run_dir = layout::cell_dir(&iteration_dir(&cwd), "pager", condition);
        let caught = read_json(&run_dir.join("mutation-checks/caught.json"));
        assert_eq!(caught["passed"], true, "{condition}: {caught}");
        assert_eq!(caught["reference"]["exit_code"], 0);
        assert_eq!(caught["mutant"]["exit_code"], 1);
        let missed = read_json(&run_dir.join("mutation-checks/missed.json"));
        assert_eq!(missed["passed"], false, "{condition}: {missed}");
        assert!(missed.get("reference").is_none());
    }
    for task in &tasks {
        let eval_root = resolve(&cwd, task["eval_root"].as_str().unwrap());
        assert_eq!(
            read_str(&eval_root.join("src/lib.txt")),
            "good",
            "the swapped file is put back after every run"
        );
    }

    cool(&cwd, &skill_dir, "finalize").assert().success();

    for condition in ["with_skill", "without_skill"] {
        let grading = read_json(
            &layout::cell_dir(&iteration_dir(&cwd), "pager", condition).join("grading.json"),
        );
        let results = &grading["assertion_results"];
        assert_eq!(results[0]["id"], "caught");
        assert_eq!(results[0]["passed"], true);
        assert_eq!(results[0]["grader"], "mutation_check");
        assert_eq!(results[1]["id"], "missed");
        assert_eq!(results[1]["passed"], false);
        assert_eq!(results[1]["weight"], 0.5);
        let pass_rate = grading["summary"]["pass_rate"].as_f64().unwrap();
        assert!(
            (pass_rate - 1.0 / 1.5).abs() < 1e-9,
            "{condition}: pass_rate was {pass_rate}"
        );
    }

    let benchmark = read_json(&iteration_dir(&cwd).join("benchmark.json"));
    for condition in ["with_skill", "without_skill"] {
        assert_eq!(
            benchmark["assertions"]["pager"]["caught"][condition],
            json!({ "passed": 1, "n": 1 }),
            "{condition}"
        );
    }

    cool(&cwd, &skill_dir, "ingest")
        .assert()
        .success()
        .stdout(contains("0 executed, 4 reused"));
}

#[test]
fn a_missing_mutant_source_fails_before_staging() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "pager",
            "prompt": "do the task",
            "expected_output": "the tests notice the planted bug",
            "skill_should_trigger": false,
            "assertions": [{
                "id": "caught",
                "type": "mutation_check",
                "command": "exit 1",
                "mutant": mutant_of("src/lib.txt", "mutants/missing.txt")
            }]
        }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &serde_json::to_string(&evals).unwrap());
    write_project_descriptor(&cwd);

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
            "cool-custom-harness",
            "--no-guard",
        ])
        .assert()
        .failure()
        .stderr(contains("mutation_check source not found"))
        .stderr(contains("mutants/missing.txt"));
    assert!(
        !iteration_dir(&cwd).exists(),
        "preflight failure must happen before staging"
    );
}

const GOOD_LIB: &str = "a\nb\nc\ngood\ne\nf\ng\n";

/// Turns line four of `GOOD_LIB` from `good` into `bad`.
const GOOD_TO_BAD: &str = concat!(
    "--- a/src/lib.txt\n",
    "+++ b/src/lib.txt\n",
    "@@ -1,7 +1,7 @@\n",
    " a\n",
    " b\n",
    " c\n",
    "-good\n",
    "+bad\n",
    " e\n",
    " f\n",
    " g\n",
);

#[test]
fn a_patch_mutant_flows_through_ingest() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "pager",
            "prompt": "do the task",
            "expected_output": "the tests notice the planted bug",
            "skill_should_trigger": false,
            "assertions": [{
                "id": "caught",
                "type": "mutation_check",
                "command": fixture(&["--require-file-text", "src/lib.txt", GOOD_LIB]),
                "mutant": { "patch": "patches/bad.patch" }
            }]
        }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &serde_json::to_string(&evals).unwrap());
    write_project_descriptor(&cwd);
    fs::create_dir_all(tmp.path().join("codebase/src")).unwrap();
    fs::write(tmp.path().join("codebase/src/lib.txt"), GOOD_LIB).unwrap();
    let patches = skill_dir.join("mr-review/evals/patches");
    fs::create_dir_all(&patches).unwrap();
    fs::write(patches.join("bad.patch"), GOOD_TO_BAD).unwrap();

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
            "cool-custom-harness",
        ])
        .assert()
        .success();
    let tasks = dispatch_tasks(&cwd);
    for task in &tasks {
        write_cool_task_result(&cwd, task);
    }

    cool(&cwd, &skill_dir, "ingest")
        .assert()
        .success()
        .stdout(contains(
            "Mutation checks: 2 executed, 0 reused, 0 failed, 0 unverifiable, 0 skipped (missing run.json)",
        ));

    for condition in ["with_skill", "without_skill"] {
        let run_dir = layout::cell_dir(&iteration_dir(&cwd), "pager", condition);
        let caught = read_json(&run_dir.join("mutation-checks/caught.json"));
        assert_eq!(caught["passed"], true, "{condition}: {caught}");
        assert_eq!(caught["mutant"]["exit_code"], 1, "{condition}: {caught}");
    }
    for task in &tasks {
        let eval_root = resolve(&cwd, task["eval_root"].as_str().unwrap());
        assert_eq!(
            read_str(&eval_root.join("src/lib.txt")),
            GOOD_LIB,
            "the patch is reversed after the run"
        );
    }

    cool(&cwd, &skill_dir, "ingest")
        .assert()
        .success()
        .stdout(contains("0 executed, 2 reused"));
}

#[test]
fn a_missing_patch_file_fails_before_staging() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "pager",
            "prompt": "do the task",
            "expected_output": "the tests notice the planted bug",
            "skill_should_trigger": false,
            "assertions": [{
                "id": "caught",
                "type": "mutation_check",
                "command": "exit 1",
                "mutant": { "patch": "patches/missing.patch" }
            }]
        }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &serde_json::to_string(&evals).unwrap());
    write_project_descriptor(&cwd);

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
            "cool-custom-harness",
            "--no-guard",
        ])
        .assert()
        .failure()
        .stderr(contains("mutation_check source not found"))
        .stderr(contains("patches/missing.patch"));
    assert!(
        !iteration_dir(&cwd).exists(),
        "preflight failure must happen before staging"
    );
}
