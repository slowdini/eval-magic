//! Env-layout planning: turn the computed isolation [`Group`]s into the concrete
//! environment directories a run stages into.
//!
//! A canonical run gives every `(eval, condition, run)` dispatch a private
//! `env-<group>-<blind key>[-run-<k>]/` (named by `core::layout`), created under the
//! workspace's `.envs/<scope>/` directory rather than inside the iteration directory, so the
//! path names neither the skill under test nor the iteration. Each subprocess `cd`s into
//! its own env, which holds only that condition's skill (or none) and that eval's
//! overlay files.

use std::path::{Path, PathBuf};

use super::super::grouping::Group;
use crate::core::layout;

/// One environment directory to stage for a run.
pub(super) struct EnvTarget {
    pub root: PathBuf,
    /// Stable comparison group identifier used in report appearances.
    pub group_id: String,
    /// `(condition name, that condition's skill path)` staged into this env —
    /// exactly one per env.
    pub conditions: Vec<(&'static str, Option<String>)>,
    /// The single eval whose overlay files populate this environment.
    pub eval_ids: Vec<String>,
    /// 1-based run within a multi-run cell; `None` for a single-run cell.
    pub run_index: Option<u32>,
}

/// Inputs to [`env_targets`].
pub(super) struct EnvLayoutInput<'a> {
    pub iteration_dir: &'a Path,
    pub groups: &'a [Group],
    pub cond_a: &'static str,
    pub cond_b: &'static str,
    pub skill_path_a: Option<&'a str>,
    pub skill_path_b: Option<&'a str>,
}

pub(super) fn task_run_indices(group: &Group) -> Vec<Option<u32>> {
    if group.runs > 1 {
        (1..=group.runs).map(Some).collect()
    } else {
        vec![None]
    }
}

/// Plan the private environments to stage.
pub(super) fn env_targets(input: &EnvLayoutInput) -> Vec<EnvTarget> {
    let conds: [(&'static str, Option<String>); 2] = [
        (input.cond_a, input.skill_path_a.map(str::to_owned)),
        (input.cond_b, input.skill_path_b.map(str::to_owned)),
    ];
    input
        .groups
        .iter()
        .flat_map(|g| {
            conds.clone().into_iter().flat_map(move |(cond, skill)| {
                task_run_indices(g)
                    .into_iter()
                    .map(move |run_index| EnvTarget {
                        root: layout::env_dir(input.iteration_dir, &g.id, cond, run_index),
                        group_id: g.id.clone(),
                        conditions: vec![(cond, skill.clone())],
                        eval_ids: g.eval_ids.clone(),
                        run_index,
                    })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // `EnvTarget.root` stays a `PathBuf` for filesystem use and is only rendered
    // as wire format where it is serialized, so the layout assertions below
    // compare the rendered form rather than the host's spelling.
    use crate::core::fs::artifact_path;
    use crate::core::layout;

    fn groups() -> Vec<Group> {
        vec![
            Group {
                id: "g1".into(),
                eval_ids: vec!["e1".into()],
                rationale: "private codebase".into(),
                runs: 1,
            },
            Group {
                id: "g2".into(),
                eval_ids: vec!["e2".into()],
                rationale: "private codebase".into(),
                runs: 1,
            },
        ]
    }

    #[test]
    fn one_env_per_group_condition_with_only_that_conditions_skill() {
        let iter = Path::new("/w/mr-review/iteration-1");
        let gs = groups();
        let targets = env_targets(&EnvLayoutInput {
            iteration_dir: iter,
            groups: &gs,
            cond_a: "with_skill",
            cond_b: "without_skill",
            skill_path_a: Some("/s/SKILL.md"),
            skill_path_b: None,
        });
        assert_eq!(targets.len(), 4, "2 groups × 2 conditions");
        let roots: Vec<String> = targets.iter().map(|t| artifact_path(&t.root)).collect();
        let expected: Vec<String> = [
            ("g1", "with_skill"),
            ("g1", "without_skill"),
            ("g2", "with_skill"),
            ("g2", "without_skill"),
        ]
        .into_iter()
        .map(|(group, cond)| artifact_path(&layout::env_dir(iter, group, cond, None)))
        .collect();
        assert_eq!(roots, expected);
        // The with_skill env carries the skill; the control arm's env carries none.
        let with = &targets[0];
        assert_eq!(
            with.conditions,
            vec![("with_skill", Some("/s/SKILL.md".to_string()))]
        );
        let without = &targets[1];
        assert_eq!(without.conditions, vec![("without_skill", None)]);
        // Each env only holds its group's evals.
        assert_eq!(targets[0].group_id, "g1");
        assert_eq!(targets[2].group_id, "g2");
        assert_eq!(targets[0].eval_ids, vec!["e1"]);
        assert_eq!(targets[2].eval_ids, vec!["e2"]);
    }

    #[test]
    fn task_scoped_multi_run_group_gets_one_env_per_condition_and_run() {
        let iter = Path::new("/w/mr-review/iteration-1");
        let groups = vec![Group {
            id: "g1".into(),
            eval_ids: vec!["held-out".into()],
            rationale: "private codebase".into(),
            runs: 2,
        }];
        let targets = env_targets(&EnvLayoutInput {
            iteration_dir: iter,
            groups: &groups,
            cond_a: "with_skill",
            cond_b: "without_skill",
            skill_path_a: Some("/s/SKILL.md"),
            skill_path_b: None,
        });
        let expected: Vec<String> = [
            ("with_skill", 1),
            ("with_skill", 2),
            ("without_skill", 1),
            ("without_skill", 2),
        ]
        .into_iter()
        .map(|(cond, run)| artifact_path(&layout::env_dir(iter, "g1", cond, Some(run))))
        .collect();
        assert_eq!(
            targets
                .iter()
                .map(|target| artifact_path(&target.root))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            targets
                .iter()
                .map(|target| target.run_index)
                .collect::<Vec<_>>(),
            [Some(1), Some(2), Some(1), Some(2)]
        );
    }

    #[test]
    fn a_single_run_environment_has_no_run_index() {
        let gs = groups();
        let targets = env_targets(&EnvLayoutInput {
            iteration_dir: Path::new("/w/mr-review/iteration-1"),
            groups: &gs,
            cond_a: "with_skill",
            cond_b: "without_skill",
            skill_path_a: None,
            skill_path_b: None,
        });
        assert!(targets.iter().all(|target| target.run_index.is_none()));
    }
}
