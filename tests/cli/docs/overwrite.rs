//! Contract checks for the per-command `--overwrite` help and rejections.

use crate::helpers::skill_eval;
use predicates::str::contains;

const ALL_COMMANDS: [&str; 14] = [
    "run",
    "dispatch",
    "ingest",
    "finalize",
    "record-runs",
    "detect-stray-writes",
    "grade",
    "aggregate",
    "compare",
    "calibrate",
    "snapshot",
    "promote-baseline",
    "teardown",
    "teardown-guard",
];

#[test]
fn each_command_that_takes_overwrite_explains_it_in_its_own_words() {
    for (command, needle) in [
        ("dispatch", "even though it has a verdict"),
        ("ingest", "forwarded to the record-runs step"),
        ("record-runs", "only backfilled"),
        ("grade", "not accepted with --finalize"),
        ("calibrate", "even one whose verdict is still valid"),
    ] {
        skill_eval()
            .args([command, "--help"])
            .assert()
            .success()
            .stdout(contains(needle));
    }
}

#[test]
fn no_command_shows_the_old_shared_overwrite_line() {
    for command in ALL_COMMANDS {
        let output = skill_eval().args([command, "-h"]).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("rerun completed command and mutation checks"),
            "`{command} -h` still shows the shared --overwrite line:\n{stdout}"
        );
    }
}

#[test]
fn commands_where_overwrite_did_nothing_reject_it() {
    for command in [
        "run",
        "finalize",
        "aggregate",
        "compare",
        "detect-stray-writes",
        "snapshot",
        "promote-baseline",
        "teardown",
        "teardown-guard",
    ] {
        skill_eval()
            .args([command, "--overwrite"])
            .assert()
            .failure()
            .stderr(contains("unexpected argument '--overwrite'"));
    }
}

#[test]
fn grade_rejects_overwrite_with_finalize() {
    skill_eval()
        .args(["grade", "--finalize", "--overwrite"])
        .assert()
        .failure()
        .stderr(contains("cannot be used with"));
}
