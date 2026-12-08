//! Token and cost figures a dispatch reported.

use serde::{Deserialize, Serialize};

/// The token and cost breakdown a harness reported for a dispatch.
///
/// Every figure is optional: a harness that does not report one leaves it
/// `None`, which is not the same as a reported zero. There is deliberately no
/// total field; `total_tokens` keeps its own, per-harness definition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    /// Input tokens neither written to nor read from the prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    /// Tokens written to the prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<i64>,
    /// Tokens read from the prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<i64>,
    /// Output tokens, reasoning included where the harness counts it separately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
    /// Cost in US dollars, exactly as the harness reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl UsageTotals {
    /// Adds `other` into `self`, figure by figure. A figure reported on one side
    /// only is kept, and a figure neither side reported stays absent. Token sums
    /// saturate.
    pub fn add(&mut self, other: &UsageTotals) {
        self.input_tokens = add_i64(self.input_tokens, other.input_tokens);
        self.cache_write_tokens = add_i64(self.cache_write_tokens, other.cache_write_tokens);
        self.cache_read_tokens = add_i64(self.cache_read_tokens, other.cache_read_tokens);
        self.output_tokens = add_i64(self.output_tokens, other.output_tokens);
        self.cost_usd = add_f64(self.cost_usd, other.cost_usd);
    }

    /// Whether no figure is reported.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `None` when no figure is reported, so a parser never reports an all-absent
    /// breakdown as a value.
    pub fn non_empty(self) -> Option<Self> {
        (!self.is_empty()).then_some(self)
    }
}

fn add_i64(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.saturating_add(b)),
        (a, b) => a.or(b),
    }
}

fn add_f64(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn add_sums_figures_both_sides_reported() {
        let mut total = UsageTotals {
            input_tokens: Some(10),
            cache_write_tokens: Some(1),
            cache_read_tokens: Some(2),
            output_tokens: Some(3),
            cost_usd: Some(0.25),
        };
        total.add(&UsageTotals {
            input_tokens: Some(20),
            cache_write_tokens: Some(4),
            cache_read_tokens: Some(5),
            output_tokens: Some(6),
            cost_usd: Some(0.5),
        });
        assert_eq!(
            total,
            UsageTotals {
                input_tokens: Some(30),
                cache_write_tokens: Some(5),
                cache_read_tokens: Some(7),
                output_tokens: Some(9),
                cost_usd: Some(0.75),
            }
        );
    }

    #[test]
    fn add_keeps_a_figure_only_one_side_reported() {
        let mut total = UsageTotals {
            input_tokens: Some(10),
            cost_usd: Some(0.25),
            ..Default::default()
        };
        total.add(&UsageTotals {
            output_tokens: Some(6),
            cache_read_tokens: Some(0),
            ..Default::default()
        });
        assert_eq!(
            total,
            UsageTotals {
                input_tokens: Some(10),
                cache_write_tokens: None,
                cache_read_tokens: Some(0),
                output_tokens: Some(6),
                cost_usd: Some(0.25),
            }
        );
    }

    #[test]
    fn add_leaves_a_figure_neither_side_reported_absent() {
        let mut total = UsageTotals {
            input_tokens: Some(1),
            ..Default::default()
        };
        total.add(&UsageTotals {
            input_tokens: Some(2),
            ..Default::default()
        });
        assert_eq!(total.cache_write_tokens, None);
        assert_eq!(total.cache_read_tokens, None);
        assert_eq!(total.output_tokens, None);
        assert_eq!(total.cost_usd, None);
    }

    #[test]
    fn add_saturates_token_sums() {
        let mut total = UsageTotals {
            input_tokens: Some(i64::MAX),
            ..Default::default()
        };
        total.add(&UsageTotals {
            input_tokens: Some(1),
            ..Default::default()
        });
        assert_eq!(total.input_tokens, Some(i64::MAX));
    }

    #[test]
    fn non_empty_is_none_for_a_default_value_and_some_otherwise() {
        assert!(UsageTotals::default().is_empty());
        assert_eq!(UsageTotals::default().non_empty(), None);

        let zero = UsageTotals {
            cost_usd: Some(0.0),
            ..Default::default()
        };
        assert!(!zero.is_empty(), "a reported zero is a reported figure");
        assert_eq!(zero.non_empty(), Some(zero));
    }

    #[test]
    fn serialization_omits_absent_figures_and_reads_them_back_as_none() {
        assert_eq!(
            serde_json::to_value(UsageTotals::default()).unwrap(),
            json!({})
        );
        let read: UsageTotals = serde_json::from_value(json!({"cost_usd": 0.25})).unwrap();
        assert_eq!(
            read,
            UsageTotals {
                cost_usd: Some(0.25),
                ..Default::default()
            }
        );
    }
}
