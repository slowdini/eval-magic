//! How a finished stage is judged, with no processes involved.

use super::*;
use crate::core::runtime::CapturedRun;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

#[test]
fn stage_ends_are_judged_as_documented() {
    use CheckUnverifiable::{CouldNotRun, Inconclusive, TimedOut};
    for (stage, phrase) in [
        (Stage::Reference, "on the reference implementation"),
        (Stage::Mutant, "with the mutant applied"),
    ] {
        let judged = |end| judge_stage(stage, end, 7);

        assert_eq!(
            judged(StageEnd::TimedOut),
            StageVerdict::Unverifiable(TimedOut, format!("command timed out after 7s {phrase}"))
        );
        for code in [126, 127] {
            assert_eq!(
                judged(StageEnd::Exited(code)),
                StageVerdict::Unverifiable(
                    CouldNotRun,
                    format!("command not found or not executable (exit {code}) {phrase}")
                )
            );
        }
        assert_eq!(judged(StageEnd::Exited(0)), StageVerdict::Zero);
        assert_eq!(judged(StageEnd::Exited(3)), StageVerdict::NonZero(3));
        assert_eq!(
            judged(StageEnd::Signaled(Some(9))),
            StageVerdict::Unverifiable(
                Inconclusive,
                format!(
                    "inconclusive: command terminated by signal 9 {phrase}, so its result \
                     proves nothing"
                )
            )
        );
        assert_eq!(
            judged(StageEnd::Signaled(None)),
            StageVerdict::Unverifiable(
                Inconclusive,
                format!(
                    "inconclusive: command terminated without an exit code {phrase}, so its \
                     result proves nothing"
                )
            )
        );
    }
}

fn failure(text: &str) -> PipelineError {
    PipelineError::Message(text.to_string())
}

#[test]
fn a_command_error_and_a_failed_restore_are_both_reported_in_that_order() {
    let eval_root = Path::new("/env");

    let settled = settle_stage(
        "catches",
        Stage::Mutant,
        eval_root,
        Err(failure("could not launch the POSIX shell")),
        Err(failure("git said no")),
    )
    .unwrap_err()
    .to_string();

    let command_error = settled.find("could not launch the POSIX shell").unwrap();
    let restore_error = settled
        .find("mutation_check 'catches' could not restore the task environment /env")
        .unwrap();
    assert!(command_error < restore_error, "{settled}");
    assert!(
        settled.contains("after its mutant run: git said no"),
        "{settled}"
    );
    assert!(settled.contains("contaminated"), "{settled}");
}

#[test]
fn a_command_error_alone_is_reported_unchanged_and_a_failed_restore_alone_is_contamination() {
    let eval_root = Path::new("/env");
    let finished = || CapturedRun {
        outcome: ShellOutcome::TimedOut,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };

    let command_only = settle_stage(
        "catches",
        Stage::Reference,
        eval_root,
        Err(failure("could not launch the POSIX shell")),
        Ok(()),
    )
    .unwrap_err()
    .to_string();
    let restore_only = settle_stage(
        "catches",
        Stage::Reference,
        eval_root,
        Ok(finished()),
        Err(failure("git said no")),
    )
    .unwrap_err()
    .to_string();

    assert_eq!(command_only, "could not launch the POSIX shell");
    assert!(
        restore_only.starts_with("mutation_check 'catches' could not restore the task environment"),
        "{restore_only}"
    );
    assert!(restore_only.contains("after its reference run: git said no"));
    assert!(
        settle_stage(
            "catches",
            Stage::Reference,
            eval_root,
            Ok(finished()),
            Ok(())
        )
        .is_ok()
    );
}

#[test]
fn a_finished_command_is_read_as_an_exit_code_or_a_signal() {
    let exited = ShellOutcome::Exited(ExitStatus::from_raw(3 << 8));
    let signaled = ShellOutcome::Exited(ExitStatus::from_raw(9));

    assert_eq!(stage_end(&exited), StageEnd::Exited(3));
    assert_eq!(stage_end(&signaled), StageEnd::Signaled(Some(9)));
    assert_eq!(stage_end(&ShellOutcome::TimedOut), StageEnd::TimedOut);
}
