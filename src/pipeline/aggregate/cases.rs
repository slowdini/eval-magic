//! Per-case pass rates for `benchmark.json`.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

#[derive(Debug, Default)]
pub(super) struct CaseRollup {
    /// eval id -> condition -> the per-run `pass_rate` of every run with an endpoint.
    rates: HashMap<String, HashMap<String, Vec<f64>>>,
}

impl CaseRollup {
    pub(super) fn record(&mut self, eval_id: &str, condition: &str, pass_rate: f64) {
        self.rates
            .entry(eval_id.to_string())
            .or_default()
            .entry(condition.to_string())
            .or_default()
            .push(pass_rate);
    }

    /// `{ eval: { condition: { "pass_rate": stats } } }`, ordered like
    /// `AssertionRollup::into_value` (evals from `eval_dirs`, conditions as declared);
    /// `None` when no cell has a value.
    pub(super) fn into_value(
        self,
        eval_dirs: &[String],
        condition_names: &[String],
    ) -> Option<Value> {
        let mut by_eval = Map::new();
        for eval_dir in eval_dirs {
            let eval_id = eval_dir.strip_prefix("eval-").unwrap_or(eval_dir);
            let Some(eval_rates) = self.rates.get(eval_id) else {
                continue;
            };
            let mut by_condition = Map::new();
            for condition in condition_names {
                let Some(values) = eval_rates
                    .get(condition)
                    .filter(|values| !values.is_empty())
                else {
                    continue;
                };
                by_condition.insert(
                    condition.clone(),
                    json!({
                        "pass_rate": serde_json::to_value(super::stats(values, 3))
                            .expect("pass-rate stats serialize")
                    }),
                );
            }
            if !by_condition.is_empty() {
                by_eval.insert(eval_id.to_string(), Value::Object(by_condition));
            }
        }
        (!by_eval.is_empty()).then_some(Value::Object(by_eval))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::CaseRollup;

    fn conditions() -> Vec<String> {
        vec!["with_skill".to_string(), "without_skill".to_string()]
    }

    #[test]
    fn cases_are_ordered_by_eval_then_declared_condition_and_skip_empty_cells() {
        let mut rollup = CaseRollup::default();
        // Recorded out of order on purpose: output order comes from the arguments.
        rollup.record("e2", "without_skill", 0.5);
        rollup.record("e1", "without_skill", 0.0);
        rollup.record("e1", "with_skill", 1.0);
        rollup.record("e1", "with_skill", 0.5);
        rollup.record("e1", "with_skill", 0.8);
        // `e3` has no recorded rate for either condition, so it is omitted.
        let evals = ["eval-e1", "eval-e2", "eval-e3"].map(String::from);

        let value = rollup.into_value(&evals, &conditions()).unwrap();

        assert_eq!(
            value,
            json!({
                "e1": {
                    // 3 places: mean 0.7666.. -> 0.767, population stddev 0.2054.. -> 0.205
                    "with_skill": { "pass_rate": { "mean": 0.767, "stddev": 0.205, "n": 3 } },
                    "without_skill": { "pass_rate": { "mean": 0.0, "stddev": 0.0, "n": 1 } }
                },
                // `e2` has no with_skill cell: absent, not an empty object.
                "e2": { "without_skill": { "pass_rate": { "mean": 0.5, "stddev": 0.0, "n": 1 } } }
            })
        );
        let eval_order: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(eval_order, ["e1", "e2"]);
        let condition_order: Vec<&String> = value["e1"].as_object().unwrap().keys().collect();
        assert_eq!(condition_order, ["with_skill", "without_skill"]);
    }

    #[test]
    fn an_empty_rollup_has_no_cases() {
        let evals = ["eval-e1".to_string()];
        assert_eq!(
            CaseRollup::default().into_value(&evals, &conditions()),
            None
        );
    }
}
