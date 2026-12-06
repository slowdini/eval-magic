//! Rank-based significance test for the ordinal rubric endpoint.
//!
//! A rubric score is ordinal: a judge's 4 is more than its 3, but not by a
//! known amount. A test on means would assume an interval scale the levels do
//! not have, so the two conditions are compared by ranks instead — the
//! Mann-Whitney U statistic, which counts how often a run in one condition
//! outscores a run in the other (ties count half).
//!
//! Runs of different evals are not interchangeable: one eval can be easy and
//! another hard for both conditions alike. The test is therefore stratified by
//! eval. Each eval's runs are ranked only against each other, the per-eval U
//! statistics are summed, and the null distribution is the exact permutation
//! distribution of that sum when condition labels are shuffled within each
//! eval. Ties are kept at their midranks, so the exact distribution is
//! conditional on the observed ties and no tie correction is needed. Large
//! campaigns fall back to the normal approximation with tie-corrected
//! variance.

use serde::Serialize;

/// Above this much dynamic-programming work for any one eval, the exact
/// distribution is replaced by its normal approximation.
const EXACT_WORK_LIMIT: f64 = 2.0e8;

/// Tolerance for treating two scores as tied and two U values as equally
/// extreme. Scores are means of small integers rescaled to 0..1, so genuine
/// differences are far larger than this.
const EPSILON: f64 = 1e-9;

/// How the p-value was computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RankTestMethod {
    /// Exact permutation distribution of the summed within-eval U.
    StratifiedMannWhitneyExact,
    /// Normal approximation with tie-corrected variance and continuity
    /// correction, for campaigns too large to enumerate.
    StratifiedMannWhitneyNormal,
}

/// The outcome of comparing condition A's per-run scores with condition B's.
#[derive(Debug, Clone, Serialize)]
pub(super) struct RankTest {
    pub method: RankTestMethod,
    /// Evals that contributed: those with at least one scored run in each
    /// condition.
    pub strata: usize,
    pub n_a: usize,
    pub n_b: usize,
    /// Summed within-eval Mann-Whitney U for condition A: the number of
    /// (A run, B run) pairs from the same eval in which A scored higher, ties
    /// counting half.
    pub u: f64,
    /// `u` divided by the number of within-eval pairs: the probability that an
    /// A run outscores a B run of the same eval. 0.5 means no difference.
    pub probability_of_superiority: f64,
    /// Two-sided p-value for no difference between the conditions.
    pub p_value: f64,
}

/// One eval's scored runs, split by condition.
#[derive(Debug, Clone, Default)]
pub(super) struct Stratum {
    pub a: Vec<f64>,
    pub b: Vec<f64>,
}

/// Run the stratified test. `None` when no eval has a scored run in both
/// conditions, since there is then nothing to compare.
pub(super) fn stratified_mann_whitney(strata: &[Stratum]) -> Option<RankTest> {
    let usable: Vec<&Stratum> = strata
        .iter()
        .filter(|stratum| !stratum.a.is_empty() && !stratum.b.is_empty())
        .collect();
    if usable.is_empty() {
        return None;
    }
    let ranked: Vec<RankedStratum> = usable.iter().map(|stratum| rank(stratum)).collect();
    let n_a: usize = usable.iter().map(|stratum| stratum.a.len()).sum();
    let n_b: usize = usable.iter().map(|stratum| stratum.b.len()).sum();
    let pairs: usize = usable
        .iter()
        .map(|stratum| stratum.a.len() * stratum.b.len())
        .sum();
    // Doubled U is an integer even with midranks, which is what lets the exact
    // distribution be indexed by it.
    let observed_doubled: u64 = ranked.iter().map(|stratum| stratum.doubled_u).sum();
    let u = observed_doubled as f64 / 2.0;

    let exact = ranked
        .iter()
        .all(|stratum| stratum.exact_work() <= EXACT_WORK_LIMIT);
    let (method, p_value) = if exact {
        (
            RankTestMethod::StratifiedMannWhitneyExact,
            exact_p_value(&ranked, observed_doubled, pairs),
        )
    } else {
        (
            RankTestMethod::StratifiedMannWhitneyNormal,
            normal_p_value(&ranked, u, pairs),
        )
    };
    Some(RankTest {
        method,
        strata: usable.len(),
        n_a,
        n_b,
        u,
        probability_of_superiority: u / pairs as f64,
        p_value: p_value.clamp(0.0, 1.0),
    })
}

/// One eval's pooled runs as doubled midranks, with condition A's share.
struct RankedStratum {
    /// Twice each run's midrank (so always an integer), pooled across both
    /// conditions.
    doubled_ranks: Vec<u64>,
    n_a: usize,
    n_b: usize,
    /// Twice condition A's U statistic.
    doubled_u: u64,
    /// Sum over tie groups of `t^3 - t`, for the normal approximation.
    tie_term: f64,
}

impl RankedStratum {
    fn exact_work(&self) -> f64 {
        let n = self.doubled_ranks.len() as f64;
        n * self.n_a as f64 * n * (n + 1.0)
    }
}

fn rank(stratum: &Stratum) -> RankedStratum {
    let mut pooled: Vec<(f64, bool)> = stratum
        .a
        .iter()
        .map(|&score| (score, true))
        .chain(stratum.b.iter().map(|&score| (score, false)))
        .collect();
    pooled.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut doubled_ranks = Vec::with_capacity(pooled.len());
    let mut doubled_rank_sum_a = 0u64;
    let mut tie_term = 0.0;
    let mut start = 0;
    while start < pooled.len() {
        let mut end = start + 1;
        while end < pooled.len() && (pooled[end].0 - pooled[start].0).abs() <= EPSILON {
            end += 1;
        }
        // Ranks start+1..=end share their midrank; doubled, that is
        // (start + 1) + end, always an integer.
        let doubled = (start + 1 + end) as u64;
        for &(_, is_a) in &pooled[start..end] {
            doubled_ranks.push(doubled);
            if is_a {
                doubled_rank_sum_a += doubled;
            }
        }
        let t = (end - start) as f64;
        tie_term += t * t * t - t;
        start = end;
    }
    let n_a = stratum.a.len();
    RankedStratum {
        doubled_ranks,
        n_a,
        n_b: stratum.b.len(),
        doubled_u: doubled_rank_sum_a - (n_a * (n_a + 1)) as u64,
        tie_term,
    }
}

/// Exact two-sided p-value: the probability, under within-eval label
/// shuffling, of a summed doubled U at least as far from its mean as observed.
fn exact_p_value(strata: &[RankedStratum], observed_doubled: u64, pairs: usize) -> f64 {
    let mut total = vec![1.0];
    for stratum in strata {
        total = convolve(&total, &doubled_u_distribution(stratum));
    }
    // E[2U] = n_a * n_b per stratum, summed.
    let mean = pairs as f64;
    let observed_distance = (observed_doubled as f64 - mean).abs();
    total
        .iter()
        .enumerate()
        .filter(|(value, _)| (*value as f64 - mean).abs() >= observed_distance - EPSILON)
        .map(|(_, probability)| probability)
        .sum()
}

/// Probability of each doubled U value (index) for one eval when its pooled
/// runs are assigned to condition A uniformly at random, `n_a` at a time.
fn doubled_u_distribution(stratum: &RankedStratum) -> Vec<f64> {
    let k = stratum.n_a;
    let max_sum: u64 = {
        let mut sorted = stratum.doubled_ranks.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        sorted.iter().take(k).sum()
    };
    let width = max_sum as usize + 1;
    // ways[j][s]: subsets of j runs seen so far with doubled rank sum s.
    // Counts reach C(n, k), well within f64's exact-enough range here.
    let mut ways = vec![vec![0.0f64; width]; k + 1];
    ways[0][0] = 1.0;
    for &rank in &stratum.doubled_ranks {
        let rank = rank as usize;
        for j in (1..=k).rev() {
            let (lower, upper) = ways.split_at_mut(j);
            let (previous, current) = (&lower[j - 1], &mut upper[0]);
            for s in (rank..width).rev() {
                let from = previous[s - rank];
                if from != 0.0 {
                    current[s] += from;
                }
            }
        }
    }
    let offset = k * (k + 1);
    let span = 2 * stratum.n_a * stratum.n_b;
    let total: f64 = ways[k].iter().sum();
    let mut distribution = vec![0.0; span + 1];
    for (sum, count) in ways[k].iter().enumerate() {
        if *count != 0.0 && sum >= offset && sum - offset <= span {
            distribution[sum - offset] += count / total;
        }
    }
    distribution
}

fn convolve(left: &[f64], right: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; left.len() + right.len() - 1];
    for (i, x) in left.iter().enumerate() {
        if *x == 0.0 {
            continue;
        }
        for (j, y) in right.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    out
}

/// Normal approximation to the summed U, with the tie-corrected variance of
/// each eval and a continuity correction of one half.
fn normal_p_value(strata: &[RankedStratum], u: f64, pairs: usize) -> f64 {
    let variance: f64 = strata
        .iter()
        .map(|stratum| {
            let n = (stratum.n_a + stratum.n_b) as f64;
            let product = (stratum.n_a * stratum.n_b) as f64;
            product / 12.0 * ((n + 1.0) - stratum.tie_term / (n * (n - 1.0)))
        })
        .sum();
    if variance <= 0.0 {
        return 1.0;
    }
    let mean = pairs as f64 / 2.0;
    let distance = ((u - mean).abs() - 0.5).max(0.0);
    let z = distance / variance.sqrt();
    erfc(z / std::f64::consts::SQRT_2)
}

/// Complementary error function, accurate to about 1.2e-7 everywhere
/// (Numerical Recipes' Chebyshev fit).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let r = t
        * (-z * z - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87
                                        + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    if x >= 0.0 { r } else { 2.0 - r }
}

/// The smallest two-sided p-value the exact stratified test can reach, for
/// evals with the given runs per condition: every eval perfectly separated in
/// the same direction, `2 × Π 1 / C(2r, r)`. Returned as log10 so long
/// campaigns do not underflow.
pub fn log10_minimum_attainable_p(runs_per_eval: &[u32]) -> f64 {
    let log10_ways: f64 = runs_per_eval
        .iter()
        .map(|&runs| {
            (1..=runs)
                .map(|k| ((f64::from(runs) + f64::from(k)) / f64::from(k)).log10())
                .sum::<f64>()
        })
        .sum();
    (2.0f64.log10() - log10_ways).min(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stratum(a: &[f64], b: &[f64]) -> Stratum {
        Stratum {
            a: a.to_vec(),
            b: b.to_vec(),
        }
    }

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn no_comparable_eval_yields_no_test() {
        assert!(stratified_mann_whitney(&[]).is_none());
        assert!(stratified_mann_whitney(&[stratum(&[1.0], &[])]).is_none());
    }

    #[test]
    fn perfect_separation_reaches_the_attainable_floor() {
        // 3 vs 3 with no overlap: p = 2 / C(6, 3) = 0.1.
        let test = stratified_mann_whitney(&[stratum(&[0.9, 0.8, 1.0], &[0.1, 0.2, 0.3])]).unwrap();
        assert_eq!(test.method, RankTestMethod::StratifiedMannWhitneyExact);
        close(test.u, 9.0);
        close(test.probability_of_superiority, 1.0);
        close(test.p_value, 0.1);
        close(10f64.powf(log10_minimum_attainable_p(&[3])), 0.1);
    }

    #[test]
    fn matches_the_textbook_exact_mann_whitney_p_value() {
        // A = {1, 2, 4}, B = {3, 5, 6}: U_A = 1 (only 4 > 3). Of the 20 equally
        // likely splits, U ∈ {0, 1} has 2 ways and U ∈ {8, 9} has 2, so the
        // two-sided p is 4 / 20 = 0.2.
        let test = stratified_mann_whitney(&[stratum(&[1.0, 2.0, 4.0], &[3.0, 5.0, 6.0])]).unwrap();
        close(test.u, 1.0);
        close(test.p_value, 0.2);
    }

    #[test]
    fn ties_count_half_and_identical_scores_give_p_one() {
        let test = stratified_mann_whitney(&[stratum(&[0.5, 0.5], &[0.5, 0.5])]).unwrap();
        close(test.u, 2.0);
        close(test.probability_of_superiority, 0.5);
        close(test.p_value, 1.0);
    }

    #[test]
    fn tied_exact_distribution_enumerates_midrank_splits() {
        // Pooled {0, 1, 1, 1}: A = {1, 1}, B = {0, 1} gives U_A = 2 + 2 × 0.5
        // = 3 of 4. The 6 splits of the midranks {1, 3, 3, 3} into A give
        // doubled U values {2, 2, 2, 6, 6, 6} around a mean of 4, so every
        // split is as extreme as the observed one.
        let test = stratified_mann_whitney(&[stratum(&[1.0, 1.0], &[0.0, 1.0])]).unwrap();
        close(test.u, 3.0);
        close(test.p_value, 1.0);
    }

    #[test]
    fn strata_combine_so_consistent_small_wins_become_significant() {
        // Each eval alone is 2 vs 2 with perfect separation (p = 1/3); three
        // evals agreeing reach 2 / 6^3.
        let strata = vec![stratum(&[1.0, 0.9], &[0.1, 0.0]); 3];
        let test = stratified_mann_whitney(&strata).unwrap();
        assert_eq!(test.strata, 3);
        assert_eq!((test.n_a, test.n_b), (6, 6));
        close(test.p_value, 2.0 / 216.0);
        close(
            10f64.powf(log10_minimum_attainable_p(&[2, 2, 2])),
            2.0 / 216.0,
        );
    }

    #[test]
    fn stratification_ignores_differences_between_evals() {
        // Condition A's runs all sit in the easy eval, but within each eval the
        // conditions are identical, so there is no evidence of a difference.
        let test =
            stratified_mann_whitney(&[stratum(&[0.9, 0.9], &[0.9, 0.9]), stratum(&[0.1], &[0.1])])
                .unwrap();
        close(test.probability_of_superiority, 0.5);
        close(test.p_value, 1.0);
    }

    #[test]
    fn large_strata_use_the_normal_approximation() {
        let a: Vec<f64> = (0..300).map(|i| f64::from(i % 5) + 1.0).collect();
        let b: Vec<f64> = (0..300).map(|i| f64::from(i % 5)).collect();
        let test = stratified_mann_whitney(&[stratum(&a, &b)]).unwrap();
        assert_eq!(test.method, RankTestMethod::StratifiedMannWhitneyNormal);
        assert!(test.p_value < 1e-6, "{}", test.p_value);
        assert!(test.probability_of_superiority > 0.5);
    }

    #[test]
    fn normal_approximation_agrees_with_exact_at_moderate_size() {
        let a: Vec<f64> = (0..12).map(|i| f64::from(i % 4) + 0.5).collect();
        let b: Vec<f64> = (0..12).map(|i| f64::from(i % 4)).collect();
        let ranked = [rank(&stratum(&a, &b))];
        let observed = ranked[0].doubled_u;
        let exact = exact_p_value(&ranked, observed, 144);
        let normal = normal_p_value(&ranked, observed as f64 / 2.0, 144);
        // Enumerating all C(24, 12) = 2,704,156 splits gives 0.343276. Heavy
        // ties make the approximation coarse, but it stays close.
        assert!((exact - 0.343_276).abs() < 1e-6, "exact {exact}");
        assert!(
            (exact - normal).abs() < 0.05,
            "exact {exact}, normal {normal}"
        );
    }

    #[test]
    fn erfc_matches_known_values() {
        assert!((erfc(0.0) - 1.0).abs() < 1e-7);
        assert!((erfc(1.0) - 0.157_299_207).abs() < 1e-6);
        assert!((erfc(-1.0) - 1.842_700_793).abs() < 1e-6);
    }

    #[test]
    fn normal_p_value_applies_the_continuity_correction() {
        // A = {1, 2, 4}, B = {3, 5, 6}: U = 1 against a mean of 4.5 and a
        // variance of 9 × 7 / 12 = 5.25, so z = (3.5 − 0.5) / √5.25 and
        // p = erfc(z / √2) = 0.190430. Without the correction it is 0.126630.
        let ranked = [rank(&stratum(&[1.0, 2.0, 4.0], &[3.0, 5.0, 6.0]))];
        let p = normal_p_value(&ranked, 1.0, 9);
        assert!((p - 0.190_430).abs() < 1e-6, "{p}");
    }

    #[test]
    fn normal_p_value_shrinks_the_variance_for_ties() {
        // A = {0, 1, 1, 2}, B = {1, 2, 2, 3}: U = 3 against a mean of 8. The
        // three 1s and three 2s cut the variance from 12 to
        // 16 / 12 × (9 − 48 / 56), so p = 0.172034 rather than 0.193931.
        let ranked = [rank(&stratum(&[0.0, 1.0, 1.0, 2.0], &[1.0, 2.0, 2.0, 3.0]))];
        let p = normal_p_value(&ranked, 3.0, 16);
        assert!((p - 0.172_034).abs() < 1e-6, "{p}");
    }

    #[test]
    fn normal_p_value_is_one_when_every_score_is_tied() {
        // Every relabeling gives the same U, so the variance is zero.
        let ranked = [rank(&stratum(&[0.5, 0.5], &[0.5, 0.5]))];
        assert_eq!(normal_p_value(&ranked, 2.0, 4), 1.0);
    }

    /// The two-sided p-value by definition: enumerate every way to relabel
    /// each eval's runs, and total the share whose summed doubled U lies at
    /// least as far from its mean as the observed one.
    fn enumerated_p_value(strata: &[Stratum]) -> f64 {
        fn doubled_u(a: &[f64], b: &[f64]) -> i64 {
            let mut u = 0;
            for x in a {
                for y in b {
                    if x == y {
                        u += 1;
                    } else if x > y {
                        u += 2;
                    }
                }
            }
            u
        }
        let mut outcomes: Vec<(i64, f64)> = vec![(0, 1.0)];
        let (mut observed, mut mean) = (0, 0);
        for stratum in strata {
            let pooled: Vec<f64> = stratum.a.iter().chain(&stratum.b).copied().collect();
            let n_a = stratum.a.len();
            observed += doubled_u(&stratum.a, &stratum.b);
            mean += (n_a * stratum.b.len()) as i64;
            let relabelings: Vec<i64> = (0u32..1 << pooled.len())
                .filter(|labels| labels.count_ones() as usize == n_a)
                .map(|labels| {
                    let (a, b): (Vec<_>, Vec<_>) =
                        (0..pooled.len()).partition(|run| (labels >> run) & 1 == 1);
                    let scores = |runs: &[usize]| -> Vec<f64> {
                        runs.iter().map(|&run| pooled[run]).collect()
                    };
                    doubled_u(&scores(&a), &scores(&b))
                })
                .collect();
            let share = 1.0 / relabelings.len() as f64;
            outcomes = outcomes
                .iter()
                .flat_map(|&(u, probability)| {
                    relabelings
                        .iter()
                        .map(move |relabeled| (u + relabeled, probability * share))
                })
                .collect();
        }
        let observed_distance = (observed - mean).abs();
        outcomes
            .iter()
            .filter(|(u, _)| (u - mean).abs() >= observed_distance)
            .map(|(_, probability)| probability)
            .sum()
    }

    #[test]
    fn exact_p_value_matches_enumeration_on_random_tied_campaigns() {
        // A fixed-seed generator, so a failure names a reproducible campaign.
        let mut state = 12345u64;
        let mut below = |bound: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % bound
        };
        let mut informative = 0;
        for _ in 0..300 {
            // One to three evals of one to four runs per condition, scored on
            // a scale of two to five levels: small enough to enumerate, coarse
            // enough to tie often.
            let strata: Vec<Stratum> = (0..1 + below(3))
                .map(|_| {
                    let (n_a, n_b) = (1 + below(4), 1 + below(4));
                    let levels = 2 + below(4);
                    let mut scores = |runs: u64| -> Vec<f64> {
                        (0..runs)
                            .map(|_| below(levels) as f64 / (levels - 1) as f64)
                            .collect()
                    };
                    Stratum {
                        a: scores(n_a),
                        b: scores(n_b),
                    }
                })
                .collect();
            let expected = enumerated_p_value(&strata);
            let test = stratified_mann_whitney(&strata).unwrap();
            assert_eq!(test.method, RankTestMethod::StratifiedMannWhitneyExact);
            assert!(
                (test.p_value - expected).abs() < 1e-9,
                "{strata:?}: got {}, enumeration gives {expected}",
                test.p_value
            );
            if expected < 0.999 {
                informative += 1;
            }
        }
        // Guards the generator: a campaign whose p is 1 tests almost nothing.
        assert!(
            informative > 100,
            "only {informative} informative campaigns"
        );
    }
}
