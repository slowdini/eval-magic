//! Statistical planning helpers for the pre-dispatch run summary.

use crate::pipeline::aggregate::log10_minimum_attainable_p;

/// Format the smallest two-sided Fisher exact p-value attainable from two
/// equally sized binary samples: perfect separation, `runs/runs` versus `0/runs`.
pub(super) fn format_minimum_attainable_fisher_p_value(runs: u32) -> String {
    debug_assert!(runs > 0);
    if runs == 1 {
        return "1.0".to_string();
    }

    // At perfect separation p = 2 / C(2n, n), the same floor the stratified
    // rank test reaches with one eval.
    format_log10_p_value(log10_minimum_attainable_p(&[runs]))
}

/// Format the smallest two-sided p-value the stratified Mann-Whitney test of
/// the rubric score can reach: every rubric eval perfectly separated in the
/// same direction. `runs_per_eval` holds each rubric eval's runs per condition.
pub(super) fn format_minimum_attainable_rank_p_value(runs_per_eval: &[u32]) -> String {
    format_log10_p_value(log10_minimum_attainable_p(runs_per_eval))
}

/// The plan line stating the floor a campaign would reach if every selected eval were scored by
/// `rubric_judge`, for a campaign that has no rubric eval yet. `runs_per_eval` holds each selected
/// eval's runs per condition. `None` with fewer than two evals: one eval's rank floor equals the
/// Fisher floor the plan already prints.
pub(super) fn rubric_hint_line(runs_per_eval: &[u32]) -> Option<String> {
    if runs_per_eval.len() < 2 {
        return None;
    }
    Some(format!(
        "statistical test (if scored by rubric_judge): {} evals, 2 conditions × {} runs in all; \
         aggregate would report a stratified Mann-Whitney test of the per-run rubric score, \
         whose minimum attainable two-sided p would be {} (eval-magic docs judging)",
        runs_per_eval.len(),
        runs_per_eval.iter().sum::<u32>(),
        format_minimum_attainable_rank_p_value(runs_per_eval)
    ))
}

/// Render a p-value given as log10, keeping useful scientific notation long
/// after f64 would underflow the probability itself to zero.
fn format_log10_p_value(log10_p: f64) -> String {
    if log10_p >= 0.0 {
        return "1.0".to_string();
    }
    if log10_p >= -3.0 {
        let p = 10.0_f64.powf(log10_p);
        // Absorb accumulated error at exact powers of ten, such as n=3's 0.10.
        let magnitude = (log10_p + 1e-12).floor() as i32;
        let decimal_places = (1 - magnitude).max(0) as usize;
        return format!("{p:.decimal_places$}");
    }

    let mut exponent = log10_p.floor() as i32;
    let mut mantissa = 10.0_f64.powf(log10_p - f64::from(exponent));
    mantissa = (mantissa * 10.0).round() / 10.0;
    if mantissa >= 10.0 {
        mantissa = 1.0;
        exponent += 1;
    }
    format!("{mantissa:.1}e{exponent}")
}

#[cfg(test)]
mod tests {
    use super::{
        format_minimum_attainable_fisher_p_value, format_minimum_attainable_rank_p_value,
        rubric_hint_line,
    };

    #[test]
    fn rubric_hint_is_absent_below_two_evals() {
        assert_eq!(rubric_hint_line(&[]), None);
        assert_eq!(rubric_hint_line(&[3]), None);
    }

    #[test]
    fn rubric_hint_states_the_floor_the_evals_would_reach() {
        assert_eq!(
            rubric_hint_line(&[3, 3, 3]),
            Some(
                "statistical test (if scored by rubric_judge): 3 evals, 2 conditions × 9 runs in all; aggregate would report a stratified Mann-Whitney test of the per-run rubric score, whose minimum attainable two-sided p would be 2.5e-4 (eval-magic docs judging)".to_string()
            )
        );
        let one_run_each = rubric_hint_line(&[1, 1, 1]).unwrap();
        assert!(one_run_each.contains("would be 0.25"), "{one_run_each}");
    }

    #[test]
    fn attainable_fisher_floor_formats_known_run_counts() {
        assert_eq!(format_minimum_attainable_fisher_p_value(1), "1.0");
        assert_eq!(format_minimum_attainable_fisher_p_value(3), "0.10");
        assert_eq!(format_minimum_attainable_fisher_p_value(4), "0.029");
        assert_eq!(format_minimum_attainable_fisher_p_value(10), "1.1e-5");
    }

    #[test]
    fn attainable_rank_floor_multiplies_across_rubric_evals() {
        assert_eq!(format_minimum_attainable_rank_p_value(&[3]), "0.10");
        // 2 / 20^3: three evals at three runs each.
        assert_eq!(format_minimum_attainable_rank_p_value(&[3, 3, 3]), "2.5e-4");
        // One run per eval still gains a factor of two per eval.
        assert_eq!(format_minimum_attainable_rank_p_value(&[1, 1, 1]), "0.25");
        assert_eq!(format_minimum_attainable_rank_p_value(&[1]), "1.0");
    }

    #[test]
    fn attainable_fisher_floor_does_not_underflow_to_zero() {
        let formatted = format_minimum_attainable_fisher_p_value(1_000);
        assert!(formatted.contains("e-"), "{formatted}");
        assert_ne!(formatted, "0");
    }
}
