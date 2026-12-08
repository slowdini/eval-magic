//! How a `skill_should_trigger: false` run came out, read from its meta results.
//!
//! `finalize` counts these runs for its stderr lines and `aggregate` for the benchmark's
//! `skill_non_invocation`. Both classify through here, so the two cannot disagree.

use crate::core::{MetaResult, SKILL_NOT_INVOKED_META_ID};

/// The verdict on one negative run, over all of its treatment members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NonInvocationRun {
    /// Every member was checked and none was used.
    Passed,
    /// At least one member was used. Conclusive, so it wins over an unverifiable sibling.
    Used,
    /// No member was seen in use, but at least one could not be checked.
    Unverifiable,
}

impl NonInvocationRun {
    /// The run's `meta_summary.skill_invoked`: the observed fact, `None` when it is undetermined.
    pub fn skill_invoked(self) -> Option<bool> {
        match self {
            Self::Used => Some(true),
            Self::Passed => Some(false),
            Self::Unverifiable => None,
        }
    }
}

/// Classify a run by its `__skill_not_invoked` results, or `None` when it has none (a positive
/// run, or a negative eval's control arm).
pub fn classify_non_invocation_run(results: &[MetaResult]) -> Option<NonInvocationRun> {
    let mut own = results
        .iter()
        .filter(|result| result.id == SKILL_NOT_INVOKED_META_ID)
        .peekable();
    own.peek()?;
    let (mut used, mut unverifiable) = (false, false);
    for result in own {
        if result.unverifiable.is_some() {
            unverifiable = true;
        } else if !result.passed {
            used = true;
        }
    }
    Some(if used {
        NonInvocationRun::Used
    } else if unverifiable {
        NonInvocationRun::Unverifiable
    } else {
        NonInvocationRun::Passed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{CheckUnverifiable, Grader, SKILL_INVOKED_META_ID};

    fn result(id: &str, passed: bool, unverifiable: Option<CheckUnverifiable>) -> MetaResult {
        MetaResult {
            id: id.to_string(),
            skill_name: None,
            passed,
            via: None,
            evidence: String::new(),
            confidence: Some(1.0),
            grader: Some(Grader::TranscriptCheck),
            unverifiable,
        }
    }

    fn negative(passed: bool, unverifiable: Option<CheckUnverifiable>) -> MetaResult {
        result(SKILL_NOT_INVOKED_META_ID, passed, unverifiable)
    }

    const INCOMPLETE: Option<CheckUnverifiable> = Some(CheckUnverifiable::EvidenceIncomplete);

    #[test]
    fn a_run_with_no_non_invocation_result_is_not_a_negative_run() {
        assert_eq!(classify_non_invocation_run(&[]), None);
        assert_eq!(
            classify_non_invocation_run(&[result(SKILL_INVOKED_META_ID, true, None)]),
            None
        );
    }

    #[test]
    fn a_run_whose_members_all_passed_is_passed() {
        let run = classify_non_invocation_run(&[negative(true, None), negative(true, None)]);
        assert_eq!(run, Some(NonInvocationRun::Passed));
    }

    #[test]
    fn a_used_member_makes_the_run_used_even_beside_an_unverifiable_one() {
        let run = classify_non_invocation_run(&[negative(true, None), negative(false, None)]);
        assert_eq!(run, Some(NonInvocationRun::Used));
        let mixed =
            classify_non_invocation_run(&[negative(false, INCOMPLETE), negative(false, None)]);
        assert_eq!(mixed, Some(NonInvocationRun::Used));
    }

    #[test]
    fn an_unverifiable_member_without_a_used_one_makes_the_run_unverifiable() {
        let run = classify_non_invocation_run(&[negative(true, None), negative(false, INCOMPLETE)]);
        assert_eq!(run, Some(NonInvocationRun::Unverifiable));
    }

    #[test]
    fn skill_invoked_is_the_observed_fact_and_null_when_undetermined() {
        assert_eq!(NonInvocationRun::Used.skill_invoked(), Some(true));
        assert_eq!(NonInvocationRun::Passed.skill_invoked(), Some(false));
        assert_eq!(NonInvocationRun::Unverifiable.skill_invoked(), None);
    }
}
