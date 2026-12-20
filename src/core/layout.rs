//! Every on-disk name derived from a skill, an iteration or a condition.
//!
//! Names are built here and nowhere else, so a later change to the layout is a change to
//! this file.

use std::path::{Path, PathBuf};

use crate::core::fs::{fnv1a_hex, normalize_separators};

/// The workspace-level directory that holds every iteration's task environments.
pub const ENVS_DIR_NAME: &str = ".envs";

/// The built-in alias is stable across environments and revisions.
pub const STAGED_SKILL_PREFIX: &str = "local-";

/// The skill and iteration names an iteration directory spells:
/// `<workspace>/<skill>/iteration-N`. A missing component is the empty string.
fn path_names(iteration_dir: &Path) -> (String, String) {
    let name = |path: Option<&Path>| {
        path.and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    (name(iteration_dir.parent()), name(Some(iteration_dir)))
}

/// The opaque key that names `condition` on disk for the iteration at `iteration_dir`.
///
/// `c` followed by eight lowercase hex digits. The key is a function of the skill name, the
/// iteration and the condition alone, so every reader that holds the iteration directory
/// computes the same one. It is deterministic and not secret: it keeps the condition name out
/// of the paths an agent can see, and nothing more. `conditions.json` records each key beside
/// its condition as the operator's way back from a directory name.
///
/// Takes the iteration directory itself. An env or cell directory yields a different key.
pub fn blind_key(iteration_dir: &Path, condition: &str) -> String {
    let (skill, iteration) = path_names(iteration_dir);
    let digest = fnv1a_hex(format!("{skill}\0{iteration}\0{condition}").as_bytes());
    format!("c{}", &digest[..8])
}

/// The directory name that scopes one iteration's task environments inside the shared envs
/// directory: `i<N>-<8 hex>`, the iteration number and a digest of the skill name.
///
/// Skills and iterations that share a workspace get different scopes, and the skill name itself
/// does not appear. The number is the iteration directory's name without its `iteration-`
/// prefix (the whole name when there is none).
pub fn env_scope(iteration_dir: &Path) -> String {
    let (skill, iteration) = path_names(iteration_dir);
    let number = iteration
        .strip_prefix("iteration-")
        .unwrap_or(iteration.as_str());
    format!("i{number}-{}", &fnv1a_hex(skill.as_bytes())[..8])
}

/// The directory that holds the iteration's task environments:
/// `<workspace>/.envs/<scope>`, outside the skill's own directory so an environment's path
/// names neither the skill nor the iteration.
///
/// `<workspace>` is the iteration directory's grandparent (itself when it has none).
pub fn envs_dir(iteration_dir: &Path) -> PathBuf {
    workspace_dir(iteration_dir)
        .join(ENVS_DIR_NAME)
        .join(env_scope(iteration_dir))
}

/// The directory above every skill's directory: the iteration directory's grandparent (itself
/// when it has none).
fn workspace_dir(iteration_dir: &Path) -> &Path {
    iteration_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(iteration_dir)
}

/// The workspace-level directory that holds every iteration's judge directories.
pub const JUDGES_DIR_NAME: &str = ".judges";

/// The directory that holds the iteration's judge directories:
/// `<workspace>/.judges/<env_scope>`, beside [`envs_dir`] and scoped the same way, so a judge's
/// path names neither the skill nor the iteration.
///
/// `<workspace>` is derived exactly as [`envs_dir`] derives it.
pub fn judges_dir(iteration_dir: &Path) -> PathBuf {
    workspace_dir(iteration_dir)
        .join(JUDGES_DIR_NAME)
        .join(env_scope(iteration_dir))
}

/// The workspace-level directory for responder scratch.
pub const RESPONDERS_DIR_NAME: &str = ".responders";

/// Each consultation gets a fresh temporary directory under this iteration's scope.
pub fn responders_dir(iteration_dir: &Path) -> PathBuf {
    workspace_dir(iteration_dir)
        .join(RESPONDERS_DIR_NAME)
        .join(env_scope(iteration_dir))
}

/// The directory one judge task runs from: `<judges_dir>/j<16 hex>`.
///
/// The name is a digest of the task's response path alone, taken relative to the iteration
/// directory (the whole path when it is not under it) with `\` read as `/`. Because the key is a
/// function of the response path only, a run cell and a calibration cell use the same rule, and
/// the name carries nothing about the skill, the eval, the assertion or the condition.
pub fn judge_dir(iteration_dir: &Path, response_path: &Path) -> PathBuf {
    let relative = response_path
        .strip_prefix(iteration_dir)
        .unwrap_or(response_path);
    let key = normalize_separators(&relative.to_string_lossy());
    judges_dir(iteration_dir).join(format!("j{}", fnv1a_hex(key.as_bytes())))
}

/// Where an iteration keeps its frozen copy of a standalone suite (`--evals-dir`): the
/// `evals.json` grading compares with the live one, and every file the suite's environments were
/// built from. A sibling of `.skills/`, above every environment root.
pub fn suite_copy_dir(iteration_dir: &Path) -> PathBuf {
    iteration_dir.join(".suite")
}

/// The directory `eval-magic calibrate` writes into: `<iteration>/calibration`.
///
/// It sits beside the iteration's `eval-*` directories and is not one of them, so the stages
/// that read an iteration's cells never see a calibration cell.
pub fn calibration_dir(iteration_dir: &Path) -> PathBuf {
    iteration_dir.join("calibration")
}

/// The iteration number an [`env_scope`] directory name spells, or `None` when `scope` is
/// not one.
///
/// The inverse of the number half of `env_scope`: `i`, one or more ASCII digits that fit a
/// `u32`, `-`, then one or more ASCII hex digits, and nothing else. The hash's width is not
/// fixed here, so a change to it does not make existing scope directories unrecognizable.
pub fn parse_env_scope(scope: &str) -> Option<u32> {
    let (number, hash) = scope.strip_prefix('i')?.split_once('-')?;
    let all = |text: &str, accepts: fn(&u8) -> bool| {
        !text.is_empty() && text.as_bytes().iter().all(accepts)
    };
    if all(number, u8::is_ascii_digit) && all(hash, u8::is_ascii_hexdigit) {
        number.parse().ok()
    } else {
        None
    }
}

/// The task environment for `(group, condition)`, or for run `run_index` of a multi-run task.
pub fn env_dir(
    iteration_dir: &Path,
    group_id: &str,
    condition: &str,
    run_index: Option<u32>,
) -> PathBuf {
    let base = format!("env-{group_id}-{}", blind_key(iteration_dir, condition));
    let name = match run_index {
        Some(k) => format!("{base}-run-{k}"),
        None => base,
    };
    envs_dir(iteration_dir).join(name)
}

/// The cell directory of one (eval, condition): `<iteration>/eval-<eval_id>/<blind_key>`.
///
/// The condition's blind key names the directory, so the paths a judge reads (its verdict path,
/// its evidence and artifact paths) do not name the arm. `eval_id` is the bare id (`e1`), not
/// the directory name (`eval-e1`). A multi-run cell holds `run-<k>/` subdirectories below it
/// (see `pipeline::slots::run_slots`). The key is recomputed here, never read back from
/// `conditions.json`. Build a cell directory here and nowhere else.
pub fn cell_dir(iteration_dir: &Path, eval_id: &str, condition: &str) -> PathBuf {
    iteration_dir
        .join(format!("eval-{eval_id}"))
        .join(blind_key(iteration_dir, condition))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONDITIONS: [&str; 4] = ["with_skill", "without_skill", "old_skill", "new_skill"];

    #[test]
    fn blind_key_has_the_documented_shape() {
        let key = blind_key(Path::new("/ws/mr-review/iteration-1"), "with_skill");
        assert_eq!(key.len(), 9, "{key}");
        assert!(key.starts_with('c'), "{key}");
        assert!(
            key[1..]
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{key}"
        );
    }

    #[test]
    fn blind_key_is_pinned_for_a_known_input() {
        // Changing this digest orphans every existing iteration.
        let iteration = Path::new("/ws/mr-review/iteration-1");
        assert_eq!(blind_key(iteration, "with_skill"), "c0786ef67");
        assert_eq!(blind_key(iteration, "without_skill"), "c28c98902");
    }

    #[test]
    fn blind_key_depends_only_on_skill_iteration_and_condition() {
        let key = blind_key(Path::new("/ws/mr-review/iteration-1"), "with_skill");
        assert_eq!(
            key,
            blind_key(Path::new("/elsewhere/mr-review/iteration-1"), "with_skill"),
            "the workspace root is not part of the key"
        );
        assert_ne!(
            key,
            blind_key(Path::new("/ws/mr-review/iteration-2"), "with_skill"),
            "a different iteration"
        );
        assert_ne!(
            key,
            blind_key(Path::new("/ws/other-skill/iteration-1"), "with_skill"),
            "a different skill"
        );
        let keys: std::collections::BTreeSet<String> = CONDITIONS
            .iter()
            .map(|condition| blind_key(Path::new("/ws/mr-review/iteration-1"), condition))
            .collect();
        assert_eq!(keys.len(), 4, "each condition gets its own key: {keys:?}");
    }

    #[test]
    fn blind_key_does_not_contain_the_condition_name() {
        for name in CONDITIONS {
            let key = blind_key(Path::new("/ws/mr-review/iteration-1"), name);
            assert!(!key.contains(name), "{key} contains {name}");
        }
    }

    #[test]
    fn blind_key_is_total_for_degenerate_paths() {
        for path in ["iteration-1", ""] {
            assert_eq!(
                blind_key(Path::new(path), "with_skill").len(),
                9,
                "{path:?}"
            );
        }
    }

    #[test]
    fn env_dir_appends_group_key_and_run_suffix() {
        let iteration = Path::new("/ws/mr-review/iteration-2");
        let key = blind_key(iteration, "without_skill");
        let envs = envs_dir(iteration);
        assert!(envs.starts_with("/ws/.envs"), "{envs:?}");
        assert_eq!(
            env_dir(iteration, "g2", "without_skill", None),
            envs.join(format!("env-g2-{key}"))
        );
        assert_eq!(
            env_dir(iteration, "g2", "without_skill", Some(3)),
            envs.join(format!("env-g2-{key}-run-3"))
        );
    }

    #[test]
    fn calibration_dir_is_a_child_of_the_iteration_that_is_not_an_eval_dir() {
        let dir = calibration_dir(Path::new("/ws/mr-review/iteration-1"));
        assert_eq!(dir, Path::new("/ws/mr-review/iteration-1/calibration"));
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!name.starts_with("eval-"), "{name}");
    }

    #[test]
    fn envs_dir_sits_in_the_workspace_and_names_neither_skill_nor_iteration() {
        let envs = envs_dir(Path::new("/ws/mr-review/iteration-2"));
        assert!(
            envs.to_string_lossy().starts_with("/ws/.envs/i2-"),
            "{envs:?}"
        );
        let scope = envs.file_name().unwrap().to_string_lossy().into_owned();
        let digest = scope.strip_prefix("i2-").expect("scope starts with i2-");
        assert_eq!(digest.len(), 8, "{scope}");
        assert!(
            digest
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{scope}"
        );
        let path = envs.to_string_lossy();
        assert!(!path.contains("mr-review"), "{path}");
        assert!(!path.contains("iteration"), "{path}");
    }

    #[test]
    fn env_scope_separates_skills_and_iterations() {
        let scope = env_scope(Path::new("/ws/mr-review/iteration-1"));
        assert_ne!(scope, env_scope(Path::new("/ws/mr-review/iteration-2")));
        assert_ne!(scope, env_scope(Path::new("/ws/other-skill/iteration-1")));
        assert_eq!(
            scope,
            env_scope(Path::new("/elsewhere/mr-review/iteration-1"))
        );
    }

    #[test]
    fn env_scope_is_pinned_for_a_known_input() {
        // Changing this digest orphans every existing iteration.
        assert_eq!(
            env_scope(Path::new("/ws/mr-review/iteration-1")),
            "i1-9f68a235"
        );
    }

    #[test]
    fn parse_env_scope_round_trips_env_scope() {
        let scope = env_scope(Path::new("/ws/mr-review/iteration-3"));
        assert_eq!(parse_env_scope(&scope), Some(3));
        let scope = env_scope(Path::new("/ws/mr-review/iteration-12"));
        assert_eq!(parse_env_scope(&scope), Some(12));
    }

    #[test]
    fn parse_env_scope_rejects_names_that_are_not_scopes() {
        for name in [
            "iteration-3",
            "i3",
            "i3-",
            "i-ab12",
            "ix-ab12",
            "i3-zz",
            "I3-ab12",
            "i3-ab12-extra",
            "i99999999999-ab12",
            "",
        ] {
            assert_eq!(parse_env_scope(name), None, "{name:?}");
        }
    }

    #[test]
    fn env_scope_is_total_for_degenerate_paths() {
        for path in ["", "iteration-1"] {
            let _ = env_scope(Path::new(path));
            let _ = envs_dir(Path::new(path));
        }
    }

    #[test]
    fn cell_dir_is_the_eval_dir_joined_with_the_blind_key() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        assert_eq!(
            cell_dir(iteration, "e1", "with_skill"),
            Path::new("/ws/mr-review/iteration-1/eval-e1").join(blind_key(iteration, "with_skill"))
        );
    }

    #[test]
    fn cell_dir_never_names_the_condition_and_differs_per_condition() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        let with = cell_dir(iteration, "e1", "with_skill");
        let without = cell_dir(iteration, "e1", "without_skill");
        assert_ne!(with, without);
        for (cell, condition) in [(&with, "with_skill"), (&without, "without_skill")] {
            let printed = cell.display().to_string();
            assert!(!printed.contains(condition), "{printed} names {condition}");
        }
    }

    #[test]
    fn judge_dir_is_under_judges_dir_beside_the_envs_dir() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        let response = iteration.join("eval-e1/c0a1b2c3d/judge-responses/a1.json");
        let judges = judges_dir(iteration);
        assert_eq!(judge_dir(iteration, &response).parent(), Some(&*judges));
        assert_eq!(
            judges,
            Path::new("/ws")
                .join(JUDGES_DIR_NAME)
                .join(env_scope(iteration))
        );
        let envs = envs_dir(iteration);
        assert_eq!(
            judges.parent().and_then(Path::parent),
            envs.parent().and_then(Path::parent)
        );
        assert_eq!(judges.file_name(), envs.file_name());
    }

    #[test]
    fn judge_dir_is_deterministic_and_differs_per_response_path() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        let first = iteration.join("eval-e1/c0a1b2c3d/judge-responses/a1.json");
        let second = iteration.join("eval-e1/c0a1b2c3d/judge-responses/a2.json");
        assert_eq!(judge_dir(iteration, &first), judge_dir(iteration, &first));
        assert_ne!(judge_dir(iteration, &first), judge_dir(iteration, &second));
    }

    fn assert_is_j_plus_sixteen_hex(dir: &Path) {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let digits = name.strip_prefix('j').unwrap_or_else(|| panic!("{name}"));
        assert_eq!(digits.len(), 16, "{name}");
        assert!(
            digits
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{name}"
        );
    }

    #[test]
    fn judge_dir_name_is_j_plus_sixteen_hex_and_names_nothing_else() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        let response =
            iteration.join("eval-reviewed/fixture-5d2c/calibration/judge-responses/a1.json");
        let dir = judge_dir(iteration, &response);
        assert_is_j_plus_sixteen_hex(&dir);
        let printed = dir.to_string_lossy();
        for word in ["eval-reviewed", "fixture-", "calibration", "mr-review"] {
            assert!(!printed.contains(word), "{printed} names {word}");
        }
    }

    #[test]
    fn a_calibration_response_path_gets_the_same_kind_of_name() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        let run_cell = iteration.join("eval-e1/c0a1b2c3d/judge-responses/a1.json");
        let calibration_cell =
            calibration_dir(iteration).join("fixture-5d2c/judge-responses/a1.json");
        let run_judge = judge_dir(iteration, &run_cell);
        let calibration_judge = judge_dir(iteration, &calibration_cell);
        assert_is_j_plus_sixteen_hex(&calibration_judge);
        assert_eq!(run_judge.parent(), calibration_judge.parent());
        assert_ne!(run_judge, calibration_judge);
    }

    #[test]
    fn a_response_path_outside_the_iteration_is_hashed_whole() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        let outside = Path::new("/elsewhere/judge-responses/a1.json");
        let dir = judge_dir(iteration, outside);
        assert_is_j_plus_sixteen_hex(&dir);
        assert_eq!(
            dir.file_name().unwrap().to_string_lossy(),
            format!("j{}", fnv1a_hex(b"/elsewhere/judge-responses/a1.json"))
        );
    }

    #[test]
    fn a_backslash_in_the_response_path_is_read_as_a_slash() {
        let iteration = Path::new("/ws/mr-review/iteration-1");
        let slashed = iteration.join("eval-e1/c0a1b2c3d/judge-responses/a1.json");
        let backslashed = iteration.join("eval-e1\\c0a1b2c3d\\judge-responses\\a1.json");
        assert_eq!(
            judge_dir(iteration, &slashed),
            judge_dir(iteration, &backslashed)
        );
    }
}
