//! The `--only` / `--skip` rules shared by `run` and `dispatch`.
//!
//! Both commands read the same two flags, so they validate and filter the same
//! way: `run` checks ids against `evals.json`, `dispatch` against the eval ids its
//! plan names.

use super::RunError;

/// Check `--only` / `--skip` against the eval ids they may name: the two flags
/// are exclusive, the list is not empty, and every id is in `available`. `run`
/// checks against `evals.json`; `dispatch` checks against the ids its plan names.
pub fn validate_eval_selection(
    available: &[&str],
    only: Option<&[String]>,
    skip: Option<&[String]>,
) -> Result<(), RunError> {
    if only.is_some() && skip.is_some() {
        return Err(RunError::msg("use only one of --only / --skip, not both"));
    }
    let Some(requested) = only.or(skip) else {
        return Ok(());
    };
    if requested.is_empty() {
        return Err(RunError::msg("--only/--skip requires at least one eval id"));
    }

    let unknown: Vec<&str> = requested
        .iter()
        .filter(|id| !available.contains(&id.as_str()))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(RunError::msg(format!(
            "unknown eval id(s): {}. Available ids: {}",
            unknown.join(", "),
            available.join(", ")
        )));
    }
    Ok(())
}

/// Whether `--only` / `--skip` keep `eval_id`. Only meaningful after
/// [`validate_eval_selection`] has accepted the same flags.
pub fn selects_eval(eval_id: &str, only: Option<&[String]>, skip: Option<&[String]>) -> bool {
    match (only, skip) {
        (Some(only), _) => only.iter().any(|id| id == eval_id),
        (None, Some(skip)) => !skip.iter().any(|id| id == eval_id),
        (None, None) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_eval_applies_only_or_skip_per_id() {
        let only = vec!["a".to_string()];
        let skip = vec!["a".to_string()];
        assert!(selects_eval("a", Some(&only), None));
        assert!(!selects_eval("b", Some(&only), None));
        assert!(!selects_eval("a", None, Some(&skip)));
        assert!(selects_eval("b", None, Some(&skip)));
        assert!(selects_eval("anything", None, None));
    }
}
