use std::path::Path;
use std::time::Duration;

use serde_json::json;

use super::{
    BASELINE_CHECK, CommandRecord, EnvPrepEnv, EnvPrepRecord, SETUP, StartingStateRecord, Step,
    baseline_check_warnings, declared_commands, failure_reason, log_name, log_tail, place,
    render_log, setup_failure_message, starting_state_failure_message, steps, ttl_for,
};
use crate::core::Eval;
use crate::sandbox::install::GUARD_TTL;
use crate::validation::{SchemaName, validate_against_schema};

const COMMAND: &str = "npm run lint";

fn record(exit_code: Option<i32>, run: Option<u32>, condition: &str) -> CommandRecord {
    CommandRecord {
        command: COMMAND.into(),
        timeout_seconds: 600,
        exit_code,
        timed_out: false,
        passed: exit_code == Some(0),
        duration_ms: 12,
        log: format!(
            "env-prep/{}",
            log_name("e1", condition, run, &BASELINE_CHECK)
        ),
        error: None,
    }
}

fn env(condition: &str, run: Option<u32>, exit_code: Option<i32>) -> EnvPrepEnv {
    EnvPrepEnv {
        eval_id: "e1".into(),
        condition: condition.into(),
        run_index: run,
        setup: None,
        starting_state: None,
        baseline_check: Some(record(exit_code, run, condition)),
    }
}

#[test]
fn log_name_includes_the_run_only_for_multi_run_cells() {
    assert_eq!(
        log_name("fix-lint", "with_skill", None, &BASELINE_CHECK),
        "fix-lint-with_skill-baseline-check.log"
    );
    assert_eq!(
        log_name("fix-lint", "with_skill", Some(2), &BASELINE_CHECK),
        "fix-lint-with_skill-run-2-baseline-check.log"
    );
}

#[test]
fn failure_reason_covers_exit_signal_timeout_and_start_failure() {
    let exited = record(Some(3), None, "with_skill");
    assert_eq!(failure_reason(&exited), "exit code 3");

    let signalled = record(None, None, "with_skill");
    assert_eq!(failure_reason(&signalled), "terminated by a signal");

    let mut timed_out = record(None, None, "with_skill");
    timed_out.timed_out = true;
    timed_out.timeout_seconds = 5;
    assert_eq!(failure_reason(&timed_out), "timed out after 5s");

    let mut unstartable = record(None, None, "with_skill");
    unstartable.error = Some("no POSIX shell found.".into());
    assert_eq!(
        failure_reason(&unstartable),
        "could not be run: no POSIX shell found."
    );
}

#[test]
fn warnings_name_every_failing_arm_and_count_runs() {
    let envs = vec![
        env("with_skill", Some(1), Some(0)),
        env("with_skill", Some(2), Some(1)),
        env("with_skill", Some(3), Some(2)),
        env("without_skill", Some(1), Some(0)),
        env("without_skill", Some(2), Some(0)),
        env("without_skill", Some(3), Some(0)),
    ];

    let warnings = baseline_check_warnings(&envs, Path::new("/it"));

    assert_eq!(warnings.len(), 1, "{warnings:#?}");
    let warning = &warnings[0];
    assert!(
        warning.starts_with(
            "baseline_check `npm run lint` failed in eval 'e1', with_skill (2 of 3 runs): \
             exit code 1. The environment does not pass the project's own check before the \
             agent starts. Output: "
        ),
        "{warning}"
    );
    assert!(
        warning.ends_with("env-prep/e1-with_skill-run-2-baseline-check.log"),
        "names the first failing run's log: {warning}"
    );
}

#[test]
fn a_check_that_fails_in_one_arm_adds_the_asymmetry_warning() {
    let envs = vec![
        env("with_skill", None, Some(1)),
        env("without_skill", None, Some(0)),
    ];

    let warnings = baseline_check_warnings(&envs, Path::new("/it"));

    assert_eq!(warnings.len(), 2, "{warnings:#?}");
    assert!(warnings[0].contains("failed in eval 'e1', with_skill: exit code 1."));
    assert_eq!(
        warnings[1],
        "baseline_check `npm run lint` passes in eval 'e1', without_skill but fails in \
         with_skill: something that exists in only one arm (for example the staged skill) is \
         visible to the project's own tooling, so only the with_skill arm starts red and the \
         comparison is biased. See `eval-magic docs codebase`."
    );
}

#[test]
fn a_check_that_fails_in_both_arms_adds_no_asymmetry_warning() {
    let envs = vec![
        env("with_skill", None, Some(1)),
        env("without_skill", None, Some(1)),
    ];

    let warnings = baseline_check_warnings(&envs, Path::new("/it"));

    assert_eq!(warnings.len(), 2, "{warnings:#?}");
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.contains("but fails in"))
    );
}

#[test]
fn a_mix_of_passing_and_failing_runs_in_one_arm_is_not_asymmetry() {
    let envs = vec![
        env("with_skill", Some(1), Some(0)),
        env("with_skill", Some(2), Some(1)),
        env("without_skill", Some(1), Some(0)),
        env("without_skill", Some(2), Some(0)),
    ];

    let warnings = baseline_check_warnings(&envs, Path::new("/it"));

    assert_eq!(warnings.len(), 1, "{warnings:#?}");
    assert!(warnings[0].contains("(1 of 2 runs)"), "{}", warnings[0]);
}

#[test]
fn a_passing_check_produces_no_warning() {
    let envs = vec![
        env("with_skill", None, Some(0)),
        env("without_skill", None, Some(0)),
    ];

    assert!(baseline_check_warnings(&envs, Path::new("/it")).is_empty());
}

#[test]
fn the_record_matches_its_schema() {
    let mut timeout = record(None, Some(2), "with_skill");
    timeout.timed_out = true;
    let mut unstartable = record(None, None, "without_skill");
    unstartable.error = Some("could not start".into());
    let mut envs = vec![
        env("with_skill", None, Some(0)),
        env("with_skill", None, Some(1)),
        EnvPrepEnv {
            eval_id: "e1".into(),
            condition: "with_skill".into(),
            run_index: Some(2),
            setup: None,
            starting_state: None,
            baseline_check: Some(timeout),
        },
        EnvPrepEnv {
            eval_id: "e1".into(),
            condition: "without_skill".into(),
            run_index: None,
            setup: None,
            starting_state: None,
            baseline_check: Some(unstartable),
        },
    ];
    // A `setup` in each of the four ways a command ends. The last one is the record a
    // failed setup leaves: no `baseline_check`, because run stopped there.
    let mut setup_timeout = setup_record(None, None);
    setup_timeout.timed_out = true;
    for setup in [
        setup_record(Some(0), None),
        setup_record(Some(1), None),
        setup_timeout,
        setup_record(None, Some("no POSIX shell found.")),
    ] {
        envs.push(EnvPrepEnv {
            eval_id: "e2".into(),
            condition: "with_skill".into(),
            run_index: None,
            setup: Some(setup),
            starting_state: None,
            baseline_check: None,
        });
    }
    // A `starting_state` with only a branch, only files, and both, and one in an environment
    // that also ran a `setup` and a `baseline_check`.
    for (branch, files) in [
        (Some("feature/shopping-list"), None),
        (None, Some(vec!["notes/wip.md"])),
        (Some("wip"), Some(vec!["src/lib.rs", "notes/wip.md"])),
    ] {
        envs.push(EnvPrepEnv {
            eval_id: "e3".into(),
            condition: "with_skill".into(),
            run_index: None,
            setup: None,
            starting_state: Some(StartingStateRecord {
                branch: branch.map(str::to_string),
                uncommitted_files: files
                    .map(|files| files.into_iter().map(str::to_string).collect()),
            }),
            baseline_check: None,
        });
    }
    envs.push(EnvPrepEnv {
        eval_id: "e3".into(),
        condition: "without_skill".into(),
        run_index: None,
        setup: Some(setup_record(Some(0), None)),
        starting_state: Some(StartingStateRecord {
            branch: Some("wip".into()),
            uncommitted_files: None,
        }),
        baseline_check: Some(record(Some(0), None, "without_skill")),
    });
    let value = serde_json::to_value(EnvPrepRecord {
        generated: "2026-12-08T10:15:00.000Z".into(),
        iteration: 3,
        envs,
    })
    .unwrap();

    validate_against_schema::<serde_json::Value>(SchemaName::EnvPrep, &value, "env-prep.json")
        .unwrap();
    let first = &value["envs"][0];
    assert!(first.get("run_index").is_none(), "absent for a single run");
    assert!(first.get("setup").is_none(), "absent when none is declared");
    assert!(first["baseline_check"].get("error").is_none());
    let timed_out = &value["envs"][2]["baseline_check"];
    assert!(timed_out["exit_code"].is_null(), "null, not absent");
    let failed_setup = &value["envs"][4];
    assert!(failed_setup.get("baseline_check").is_none());
    assert_eq!(
        failed_setup["setup"]["log"],
        "env-prep/e2-with_skill-setup.log"
    );
    assert!(value["envs"][6]["setup"]["exit_code"].is_null());
    assert_eq!(
        value["envs"][8]["starting_state"],
        json!({"branch": "feature/shopping-list"}),
        "only what was declared"
    );
    assert_eq!(
        value["envs"][9]["starting_state"],
        json!({"uncommitted_files": ["notes/wip.md"]})
    );
    assert_eq!(
        value["envs"][10]["starting_state"],
        json!({"branch": "wip", "uncommitted_files": ["src/lib.rs", "notes/wip.md"]})
    );
    assert!(
        value["envs"][0].get("starting_state").is_none(),
        "absent when none is declared"
    );
    let keys: Vec<&str> = value["envs"][11]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "eval_id",
            "condition",
            "setup",
            "starting_state",
            "baseline_check"
        ],
        "starting_state sits between setup and baseline_check"
    );

    let mut with_unknown_key = value.clone();
    with_unknown_key["envs"][0]["unknown_key"] = json!(true);
    let mut with_unknown_setup_key = value.clone();
    with_unknown_setup_key["envs"][4]["setup"]["retries"] = json!(2);
    let mut with_unknown_state_key = value.clone();
    with_unknown_state_key["envs"][8]["starting_state"]["staged_files"] = json!(["a"]);
    let mut with_empty_state = value.clone();
    with_empty_state["envs"][8]["starting_state"] = json!({});
    for invalid in [
        with_unknown_key,
        with_unknown_setup_key,
        with_unknown_state_key,
        with_empty_state,
    ] {
        assert!(
            validate_against_schema::<serde_json::Value>(
                SchemaName::EnvPrep,
                &invalid,
                "env-prep.json"
            )
            .is_err(),
            "{invalid}"
        );
    }
}

/// A `setup` record for the schema test: its log name comes from [`SETUP`].
fn setup_record(exit_code: Option<i32>, error: Option<&str>) -> CommandRecord {
    CommandRecord {
        command: "npm ci".into(),
        timeout_seconds: 900,
        exit_code,
        timed_out: false,
        passed: exit_code == Some(0),
        duration_ms: 4_200,
        log: format!("env-prep/{}", log_name("e2", "with_skill", None, &SETUP)),
        error: error.map(str::to_string),
    }
}

#[test]
fn a_long_stream_keeps_its_last_bytes_under_a_notice() {
    let short = render_log(None, b"ok", b"");
    assert_eq!(short, "--- stdout ---\nok\n--- stderr ---\n\n");

    let long = format!("{}{}", "a".repeat(300_000), "THE END");
    let log = render_log(None, long.as_bytes(), b"");
    assert!(
        log.starts_with("--- stdout ---\n[eval-magic] showing the last 262144 of 300007 bytes\n"),
        "{}",
        &log[..120]
    );
    assert!(log.contains("THE END\n--- stderr ---"));
    assert!(
        log.len() < 262_144 + 200,
        "kept only the cap: {}",
        log.len()
    );

    let failed = render_log(Some("no shell"), b"", b"");
    assert!(failed.starts_with("--- error ---\nno shell\n--- stdout ---\n"));
}

fn eval_with_timeout(check: Option<serde_json::Value>) -> Eval {
    let mut eval = json!({"id": "e1", "prompt": "p", "expected_output": "o"});
    if let Some(check) = check {
        eval["baseline_check"] = check;
    }
    serde_json::from_value(eval).unwrap()
}

#[test]
fn the_guard_lifetime_grows_by_the_declared_timeouts_only() {
    let hundred = eval_with_timeout(Some(json!({"command": "a", "timeout_seconds": 100})));
    let default = eval_with_timeout(Some(json!({"command": "b"})));
    let none = eval_with_timeout(None);

    assert_eq!(
        ttl_for(&[&hundred, &default, &none]),
        Some(GUARD_TTL + Duration::from_secs(700))
    );
    assert_eq!(ttl_for(&[&none, &none]), None);
    assert_eq!(ttl_for(&[]), None);

    let both = eval_declaring(json!({
        "setup": {"command": "npm ci", "timeout_seconds": 200},
        "baseline_check": {"command": "npm run lint"},
    }));
    assert_eq!(
        ttl_for(&[&both]),
        Some(GUARD_TTL + Duration::from_secs(800)),
        "setup's 200s plus baseline_check's default 600s"
    );
    let only_setup = eval_declaring(json!({"setup": {"command": "npm ci"}}));
    assert_eq!(
        ttl_for(&[&only_setup]),
        Some(GUARD_TTL + Duration::from_secs(600))
    );
}

fn eval_declaring(fields: serde_json::Value) -> Eval {
    let mut eval = json!({"id": "e1", "prompt": "p", "expected_output": "o"});
    eval.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(eval).unwrap()
}

fn labels(eval: &Eval) -> Vec<&'static str> {
    declared_commands(eval)
        .iter()
        .map(|(slot, _)| slot.label)
        .collect()
}

#[test]
fn declared_commands_lists_setup_before_baseline_check() {
    let both = eval_declaring(json!({
        "baseline_check": {"command": "npm run lint"},
        "setup": {"command": "npm ci"},
    }));
    assert_eq!(labels(&both), ["setup", "baseline_check"]);

    let only_check = eval_declaring(json!({"baseline_check": {"command": "npm run lint"}}));
    assert_eq!(labels(&only_check), ["baseline_check"]);

    let only_setup = eval_declaring(json!({"setup": {"command": "npm ci"}}));
    assert_eq!(labels(&only_setup), ["setup"]);
    assert_eq!(declared_commands(&only_setup)[0].1.command, "npm ci");

    assert!(labels(&eval_declaring(json!({}))).is_empty());
}

fn step_names(eval: &Eval) -> Vec<&'static str> {
    steps(eval)
        .iter()
        .map(|step| match step {
            Step::Command(slot, _) => slot.label,
            Step::StartingState(_) => "starting_state",
        })
        .collect()
}

#[test]
fn steps_put_the_starting_state_between_setup_and_baseline_check() {
    let all = eval_declaring(json!({
        "baseline_check": {"command": "npm run lint"},
        "starting_state": {"branch": "wip"},
        "setup": {"command": "npm ci"},
    }));
    assert_eq!(
        step_names(&all),
        ["setup", "starting_state", "baseline_check"]
    );
    assert_eq!(
        labels(&all),
        ["setup", "baseline_check"],
        "the commands are the steps that run a shell"
    );

    let state_alone = eval_declaring(json!({"starting_state": {"uncommitted_files": ["a.md"]}}));
    assert_eq!(
        step_names(&state_alone),
        ["starting_state"],
        "an eval that declares only a starting_state is still prepared"
    );
    assert!(labels(&state_alone).is_empty());

    assert!(step_names(&eval_declaring(json!({}))).is_empty());
}

#[test]
fn a_starting_state_adds_nothing_to_the_guard_lifetime() {
    let state_alone = eval_declaring(json!({"starting_state": {"branch": "wip"}}));
    assert_eq!(ttl_for(&[&state_alone]), None);

    let with_setup = eval_declaring(json!({
        "setup": {"command": "npm ci", "timeout_seconds": 200},
        "starting_state": {"branch": "wip"},
    }));
    assert_eq!(
        ttl_for(&[&with_setup]),
        Some(GUARD_TTL + Duration::from_secs(200)),
        "only the command's timeout counts"
    );
}

#[test]
fn place_names_the_run_only_for_multi_run_cells() {
    assert_eq!(
        place("fix-lint", "with_skill", None),
        "eval 'fix-lint', with_skill"
    );
    assert_eq!(
        place("fix-lint", "without_skill", Some(2)),
        "eval 'fix-lint', without_skill, run 2"
    );
}

#[test]
fn log_tail_keeps_only_the_last_lines_and_tolerates_a_missing_file() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("setup.log");
    let twelve: Vec<String> = (1..=12).map(|n| format!("line {n}")).collect();
    std::fs::write(&path, render_log(None, twelve.join("\n").as_bytes(), b"")).unwrap();

    let tail = log_tail(&path, 10);

    let kept: Vec<&str> = tail.lines().collect();
    assert_eq!(kept.len(), 10, "{tail}");
    assert_eq!(kept[0], "line 3");
    assert_eq!(kept[9], "line 12");
    assert_eq!(log_tail(&dir.path().join("missing.log"), 10), "");
}

#[test]
fn log_tail_shows_what_the_command_printed_not_the_logs_framing() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("setup.log");

    std::fs::write(
        &path,
        render_log(None, b"added 3 packages\n\n", b"\nnpm ERR!\n"),
    )
    .unwrap();
    assert_eq!(log_tail(&path, 10), "added 3 packages\nnpm ERR!");

    std::fs::write(&path, render_log(None, b"", b"")).unwrap();
    assert_eq!(log_tail(&path, 10), "", "a silent command has no tail");

    std::fs::write(&path, render_log(Some("no shell"), b"", b"")).unwrap();
    assert_eq!(
        log_tail(&path, 10),
        "",
        "a command that could not start printed nothing; the failure reason carries its error"
    );
}

#[test]
fn setup_failure_message_lists_the_tail_the_log_and_the_rerun_command() {
    let message = setup_failure_message(
        "npm ci",
        "eval 'fix-lint', with_skill, run 2",
        "exit code 1",
        "a\nb",
        Path::new("/x/env-prep/l.log"),
        3,
    );

    assert_eq!(
        message,
        "setup `npm ci` failed in eval 'fix-lint', with_skill, run 2: exit code 1\n  \
         last output:\n    a\n    b\n  full log: /x/env-prep/l.log\n  iteration-3 is \
         incomplete: fix the setup command, then rerun with --iteration 3"
    );
}

#[test]
fn setup_failure_message_omits_the_output_block_when_there_is_no_output() {
    let message = setup_failure_message(
        "npm ci",
        "eval 'e1', with_skill",
        "timed out after 1s",
        "",
        Path::new("/x/env-prep/l.log"),
        1,
    );

    assert_eq!(
        message,
        "setup `npm ci` failed in eval 'e1', with_skill: timed out after 1s\n  full log: \
         /x/env-prep/l.log\n  iteration-1 is incomplete: fix the setup command, then rerun \
         with --iteration 1"
    );
}

#[test]
fn starting_state_failure_message_names_the_place_the_error_and_the_rerun_command() {
    let message = starting_state_failure_message(
        "eval 'e1', with_skill, run 2",
        "git checkout -q -b main failed: exit code 128: fatal: a branch named 'main' already exists",
        3,
    );

    assert_eq!(
        message,
        "could not apply starting_state in eval 'e1', with_skill, run 2: git checkout -q -b main \
         failed: exit code 128: fatal: a branch named 'main' already exists\n  iteration-3 is \
         incomplete: fix the starting_state, then rerun with --iteration 3"
    );
}
