//! How a finished stage is judged, with no processes involved.

use super::*;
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

#[test]
fn a_finished_command_is_read_as_an_exit_code_or_a_signal() {
    let exited = ShellOutcome::Exited(ExitStatus::from_raw(3 << 8));
    let signaled = ShellOutcome::Exited(ExitStatus::from_raw(9));

    assert_eq!(stage_end(&exited), StageEnd::Exited(3));
    assert_eq!(stage_end(&signaled), StageEnd::Signaled(Some(9)));
    assert_eq!(stage_end(&ShellOutcome::TimedOut), StageEnd::TimedOut);
}
