//! `--evals-dir`: a suite outside every skill, documented where an author looks for it.

use super::*;

fn normalized_help(command: &str) -> String {
    let help = skill_eval().args([command, "--help"]).assert().success();
    String::from_utf8_lossy(&help.get_output().stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn every_command_that_reads_a_suite_takes_an_evals_dir() {
    for command in [
        "run",
        "dispatch",
        "ingest",
        "record-runs",
        "detect-stray-writes",
        "grade",
        "finalize",
        "aggregate",
        "compare",
        "calibrate",
        "snapshot",
        "promote-baseline",
        "teardown",
        "teardown-guard",
        "validate",
    ] {
        let help = normalized_help(command);
        assert!(help.contains("--evals-dir <DIR>"), "{command}: {help}");
    }
    let run = normalized_help("run");
    assert!(run.contains("Needs `--skill-dir`"), "{run}");
    assert!(run.contains("excludes `--skill`"), "{run}");
}

#[test]
fn the_guides_explain_a_suite_outside_every_skill() {
    skill_eval()
        .args(["docs", "isolation"])
        .assert()
        .success()
        .stdout(contains("## A suite outside every skill"))
        .stdout(contains("--evals-dir evals/plugin"))
        .stdout(contains("skill_source.suite"))
        .stdout(contains("<evals-dir>/baseline"));
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("## Where suite-relative paths resolve"))
        .stdout(contains("--evals-dir"));
    skill_eval()
        .args(["docs", "calibration"])
        .assert()
        .success()
        .stdout(contains("<evals-dir>/calibration/"));
}
