//! Isolated-run env builder: staging redirects into the per-`(group, condition)`
//! `env-<group>-<blind key>/` dirs under the workspace's `.envs/<scope>/`, and overlays
//! are applied to each codebase. `RUNBOOK.md` and the rest of eval-magic's meta live in
//! `iteration-N/`, which holds no environment.

use crate::codebase_support::{codebase_repo, evals_with_codebase};
use crate::helpers::*;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

#[test]
fn stages_into_env_not_cwd() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    // The staged skill lands under the with_skill env's .claude/skills, not the
    // invocation cwd.
    assert_eq!(
        env_staged_entries(&cwd),
        vec![cli_staged_slug(
            &cwd,
            "claude-code",
            "with_skill",
            "mr-review"
        )]
    );
    assert!(
        !cwd.join(".claude/skills").exists(),
        "nothing should be staged at the invocation cwd anymore"
    );
    // eval-magic meta stays above the env, in iteration-N/.
    assert!(iteration_dir(&cwd).join("dispatch.json").exists());
    assert!(
        !cli_env_dir(&cwd, "g1", "with_skill")
            .join("dispatch.json")
            .exists()
    );
}

#[test]
fn env_dir_created_even_with_no_stage() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--no-stage",
            "--no-guard",
        ])
        .assert()
        .success();

    // Even with staging disabled, each per-(group, condition) env must exist for
    // the codebase + the per-env guard.
    assert!(cli_env_dir(&cwd, "g1", "with_skill").is_dir());
    assert!(cli_env_dir(&cwd, "g1", "without_skill").is_dir());
}

/// The scratch directory the guard's denial message and the dispatch prompt
/// recommend must exist in every env, guarded or not, staged or not.
#[test]
fn every_env_has_the_task_scratch_directory() {
    for extra in [vec!["--no-stage"], vec![]] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
        skill_eval()
            .current_dir(&cwd)
            .args(["run", "--skill-dir"])
            .arg(&skill_dir)
            .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
            .args(&extra)
            .assert()
            .success();

        for condition in ["with_skill", "without_skill"] {
            assert!(
                cli_env_dir(&cwd, "g1", condition).join("tmp").is_dir(),
                "{condition} {extra:?}"
            );
        }
    }
}

#[test]
fn overlay_files_are_applied_to_each_private_codebase() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review", "expected_output": "a review",
          "files": ["src/main.rs", "data/x.json"] } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let evals_dir = skill_dir.join("mr-review/evals");
    fs::create_dir_all(evals_dir.join("src")).unwrap();
    fs::create_dir_all(evals_dir.join("data")).unwrap();
    fs::write(evals_dir.join("src/main.rs"), "fn main() {}").unwrap();
    fs::write(evals_dir.join("data/x.json"), "{}").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    // Structure preserved under each per-condition env, not flattened into an
    // inputs/ bucket. Overlay files are copied into every relevant environment.
    for cond in ["with_skill", "without_skill"] {
        let env = cli_env_dir(&cwd, "g1", cond);
        assert_eq!(read_str(&env.join("src/main.rs")), "fn main() {}");
        assert_eq!(read_str(&env.join("data/x.json")), "{}");
        assert!(!env.join("inputs").exists());
    }

    // The dispatch prompt and task record list overlays relative to the codebase.
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let task = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["condition"] == "with_skill")
        .unwrap();
    let prompt = read_str(Path::new(task["dispatch_prompt_path"].as_str().unwrap()));
    assert_eq!(task["files"], json!(["src/main.rs", "data/x.json"]));
    assert!(task.get("fixtures").is_none());
    assert!(prompt.contains("- src/main.rs"));
    assert!(prompt.contains("- data/x.json"));
    assert!(!prompt.contains("inputs/"));
}

#[test]
fn files_root_resolves_nested_overlay_sources_at_codebase_root() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review", "expected_output": "a review",
          "files_root": "overlays/todo-app",
          "files": ["package.json", "src/hooks/useDebounce.ts"] } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let source_root = skill_dir.join("mr-review/evals/overlays/todo-app");
    fs::create_dir_all(source_root.join("src/hooks")).unwrap();
    fs::write(source_root.join("package.json"), "{}").unwrap();
    fs::write(
        source_root.join("src/hooks/useDebounce.ts"),
        "export function useDebounce() {}",
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    for cond in ["with_skill", "without_skill"] {
        let env = cli_env_dir(&cwd, "g1", cond);
        assert_eq!(read_str(&env.join("package.json")), "{}");
        assert_eq!(
            read_str(&env.join("src/hooks/useDebounce.ts")),
            "export function useDebounce() {}"
        );
        assert!(!env.join("overlays").exists());
    }

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let task = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["condition"] == "with_skill")
        .unwrap();
    assert_eq!(
        task["files"],
        json!(["package.json", "src/hooks/useDebounce.ts"])
    );
    let prompt = read_str(Path::new(task["dispatch_prompt_path"].as_str().unwrap()));
    assert!(prompt.contains("- package.json"));
    assert!(prompt.contains("- src/hooks/useDebounce.ts"));
    assert!(!prompt.contains("overlays/todo-app"));
}

#[test]
fn dispatch_tasks_grouped_by_condition() {
    let tmp = tempfile::TempDir::new().unwrap();
    // Two evals so the interleaved-vs-grouped distinction is observable.
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review", "expected_output": "a review" },
        { "id": "e2", "prompt": "review again", "expected_output": "a review" } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let conds: Vec<String> = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["condition"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(conds.len(), 4, "2 evals × 2 conditions: {conds:?}");

    // All with_skill tasks precede all without_skill tasks, so a straight
    // top-to-bottom read of tasks[] dispatches condition A's batch, then
    // condition B's — each from its own per-(group, condition) env.
    let first_b = conds.iter().position(|c| c == "without_skill").unwrap();
    assert!(
        conds[..first_b].iter().all(|c| c == "with_skill"),
        "cond A not contiguous at the front: {conds:?}"
    );
    assert!(
        conds[first_b..].iter().all(|c| c == "without_skill"),
        "cond B not contiguous at the back: {conds:?}"
    );
}

#[test]
fn every_dispatch_has_a_private_env_and_a_post_guard_baseline_ref() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review", "expected_output": "a review" },
        { "id": "e2", "prompt": "review again", "expected_output": "a review" } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let tasks = dispatch["tasks"].as_array().unwrap();
    let roots: HashSet<&str> = tasks
        .iter()
        .map(|task| task["eval_root"].as_str().unwrap())
        .collect();
    assert_eq!(
        roots.len(),
        tasks.len(),
        "every task must own its eval_root"
    );

    for task in tasks {
        let eval_root = Path::new(task["eval_root"].as_str().unwrap());
        let tracked = git_stdout(eval_root, &["ls-tree", "-r", "--name-only", BASELINE_REF]);
        assert!(
            tracked
                .lines()
                .any(|path| path.ends_with(".write-guard.json")),
            "the baseline ref must be written after guard installation: {tracked}"
        );
    }
}

/// The env directory is the cwd the agent sees, so its name must not spell the
/// arm. The operator's way back from the name is `blind_key` in `conditions.json`.
#[test]
fn env_directories_are_named_by_the_blind_key_recorded_in_conditions_json() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let conditions = read_json(&iteration_dir(&cwd).join("conditions.json"));
    let entries = conditions["conditions"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let mut keys = HashSet::new();
    for entry in entries {
        let name = entry["name"].as_str().unwrap();
        let key = entry["blind_key"].as_str().unwrap();
        assert_eq!(key.len(), 9, "{key}");
        assert!(key.starts_with('c'), "{key}");
        assert!(
            key[1..]
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "the key is lowercase hex after the prefix: {key}"
        );
        keys.insert(key.to_string());
        let env = cli_env_dir(&cwd, "g1", name);
        assert!(env.is_dir(), "{}", env.display());
        assert_eq!(
            env.file_name().unwrap().to_string_lossy(),
            format!("env-g1-{key}")
        );
    }
    assert_eq!(keys.len(), 2, "the two conditions get different keys");

    // dispatch.json is how an operator finds an env.
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    for task in dispatch["tasks"].as_array().unwrap() {
        let condition = task["condition"].as_str().unwrap();
        assert_eq!(
            fs::canonicalize(task["eval_root"].as_str().unwrap()).unwrap(),
            fs::canonicalize(cli_env_dir(&cwd, "g1", condition)).unwrap()
        );
    }
    let listed: HashSet<std::path::PathBuf> = dispatch["groups"][0]["envs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|env| fs::canonicalize(env["dir"].as_str().unwrap()).unwrap())
        .collect();
    let expected: HashSet<std::path::PathBuf> = ["with_skill", "without_skill"]
        .into_iter()
        .map(|condition| fs::canonicalize(cli_env_dir(&cwd, "g1", condition)).unwrap())
        .collect();
    assert_eq!(listed, expected);

    // No directory name spells the arm.
    for entry in fs::read_dir(iteration_dir(&cwd)).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            name != "env-g1-with_skill" && name != "env-g1-without_skill",
            "an env directory still carries the condition name: {name}"
        );
    }
}

/// A guarded run over a git-sourced codebase (default flags, so no `--no-guard`),
/// returning the run's cwd. The guard files carry each env's path, and
/// the git-sourced checkout carries `.git/config` and a reflog, so this is the run
/// whose environments hold the most places a name can leak from.
fn guarded_git_sourced_run(tmp: &Path) -> std::path::PathBuf {
    let origin = codebase_repo(tmp, "origin", "main");
    let source = format!(r#"{{ "url": "{}", "ref": "main" }}"#, wire_path(&origin));
    let (skill_dir, cwd) = setup(tmp, &evals_with_codebase(&source));
    fs::write(skill_dir.join("mr-review/evals/TASK.md"), "task\n").unwrap();
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill"])
        .assert()
        .success();
    cwd
}

/// An agent's working directory is the first thing it can read: its path, the
/// guard files that carry it, `.git/config`, the reflog. In the control arm none
/// of them may name the skill under test, the iteration or either arm. Run
/// guarded, because the guard files are the main carriers of the env path.
#[test]
fn control_env_names_neither_the_skill_nor_the_arm_nor_the_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cwd = guarded_git_sourced_run(tmp.path());

    let env = cli_env_dir(&cwd, "g1", "without_skill");
    assert!(env.is_dir(), "{}", env.display());
    let scope = env.parent().unwrap();
    assert_eq!(
        scope.parent().unwrap(),
        cwd.join(".eval-magic").join(".envs"),
        "environments live in the workspace's envs directory"
    );
    assert!(
        scope
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("i1-"),
        "{}",
        scope.display()
    );
    assert_eq!(
        files_naming(
            &env,
            &["mr-review", "iteration-", "with_skill", "without_skill"]
        ),
        Vec::<String>::new(),
        "no file of the control env may name the skill, the iteration or an arm"
    );
}

/// The treatment arm holds the skill under test by design, so `mr-review` is not a needle
/// here: the arm and the iteration are. The staged skill's directory name used to carry
/// the condition, and the staging manifest and the dispatch prompt repeated it.
#[test]
fn treatment_env_names_neither_the_arm_nor_the_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cwd = guarded_git_sourced_run(tmp.path());

    let env = cli_env_dir(&cwd, "g1", "with_skill");
    assert!(env.is_dir(), "{}", env.display());
    assert_eq!(
        files_naming(&env, &["iteration-", "with_skill", "without_skill"]),
        Vec::<String>::new(),
        "no file of the treatment env may name the iteration or an arm"
    );
}

/// The staged skill's directory name is a path the agent can list. It is built from the
/// iteration, the condition's key and the skill, never the condition's name.
#[test]
fn staged_skill_slug_names_the_blind_key_and_never_the_condition() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let conditions = read_json(&iteration_dir(&cwd).join("conditions.json"));
    let entries = conditions["conditions"].as_array().unwrap();
    let entry = |name: &str| {
        entries
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("no {name} condition in {conditions}"))
    };
    let treatment = entry("with_skill");
    let key = treatment["blind_key"].as_str().unwrap();
    let slug = treatment["staged_skill_slug"].as_str().unwrap();
    assert_eq!(slug, format!("slow-powers-eval-1-{key}__mr-review"));
    assert!(!slug.contains("with_skill"), "{slug}");
    assert_eq!(
        cli_staged_slug(&cwd, "claude-code", "with_skill", "mr-review"),
        slug
    );
    assert!(entry("without_skill")["staged_skill_slug"].is_null());
    assert_eq!(env_staged_entries(&cwd), vec![slug.to_string()]);

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let task = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["condition"] == "with_skill")
        .unwrap();
    let prompt = read_str(Path::new(task["dispatch_prompt_path"].as_str().unwrap()));
    assert!(
        prompt.contains(&format!("identifier `{slug}`")),
        "the prompt names the staged slug: {prompt}"
    );
}

#[test]
fn iteration_directory_holds_meta_and_no_environments() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill"])
        .assert()
        .success();

    for entry in fs::read_dir(iteration_dir(&cwd)).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with("env"),
            "an environment is still inside the iteration directory: {name}"
        );
    }

    let envs_root = fs::canonicalize(cwd.join(".eval-magic").join(".envs")).unwrap();
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let mut recorded: Vec<&str> = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["eval_root"].as_str().unwrap())
        .collect();
    recorded.extend(
        dispatch["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|group| group["envs"].as_array().unwrap())
            .map(|env| env["dir"].as_str().unwrap()),
    );
    assert!(!recorded.is_empty());
    for path in recorded {
        assert!(
            fs::canonicalize(path).unwrap().starts_with(&envs_root),
            "{path} is not under {}",
            envs_root.display()
        );
    }
    for condition in ["with_skill", "without_skill"] {
        assert!(cli_env_dir(&cwd, "g1", condition).is_dir(), "{condition}");
    }
}

#[test]
fn dispatch_outputs_live_under_env() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let tasks = dispatch["tasks"].as_array().unwrap();
    assert!(!tasks.is_empty(), "run produced dispatch tasks");

    // Canonicalize to compare across the macOS /var → /private/var symlink:
    // dispatch.json stores resolved paths, but the test roots come from the raw
    // tempdir, so a lexical starts_with would mismatch.
    let iter = fs::canonicalize(iteration_dir(&cwd)).unwrap();
    for task in tasks {
        // Framework artifacts live under the private task env's hidden output
        // subtree; ordinary task edits may live elsewhere in the same env.
        let cond = task["condition"].as_str().unwrap();
        let env = fs::canonicalize(cli_env_dir(&cwd, "g1", cond)).unwrap();
        let outputs_root = env.join(".eval-magic-outputs");
        let outputs_dir = fs::canonicalize(task["outputs_dir"].as_str().unwrap()).unwrap();
        assert!(
            outputs_dir.starts_with(&outputs_root),
            "outputs_dir under the {cond} env's .eval-magic-outputs/: {}",
            outputs_dir.display()
        );
        // run.json / timing.json are eval-magic meta: above the env, in iteration-N/.
        // The files do not exist until the dispatch runs, so canonicalize their shared run dir.
        let run_record = Path::new(task["run_record_path"].as_str().unwrap());
        let timing = Path::new(task["timing_path"].as_str().unwrap());
        let run_meta_dir = fs::canonicalize(run_record.parent().unwrap()).unwrap();
        assert!(
            run_meta_dir.starts_with(&iter) && !run_meta_dir.starts_with(&env),
            "run dir stays above env: {}",
            run_meta_dir.display()
        );
        assert_eq!(
            timing.parent().unwrap(),
            run_record.parent().unwrap(),
            "run.json and timing.json share the meta run dir"
        );
    }
}

/// A judge reads the cell path in its verdict path and evidence, so the cell directory is
/// named by the condition's opaque key, like the env. The operator's way back from the name is
/// `blind_key` in `conditions.json`; where a cell lives is only ever `layout::cell_dir`.
#[test]
fn cell_directories_are_named_by_the_blind_key_recorded_in_conditions_json() {
    for runs in [1u32, 2] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
        skill_eval()
            .current_dir(&cwd)
            .args(["run", "--skill-dir"])
            .arg(&skill_dir)
            .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
            .args(["--runs", &runs.to_string()])
            .assert()
            .success();

        // dispatch.json spells the resolved path (macOS /var is /private/var).
        let iteration = resolved(&iteration_dir(&cwd));
        let conditions = read_json(&iteration.join("conditions.json"));
        let keys: HashMap<String, String> = conditions["conditions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry["name"].as_str().unwrap().to_string(),
                    entry["blind_key"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(keys.len(), 2, "{keys:?}");

        let mut on_disk: Vec<String> = fs::read_dir(iteration.join("eval-e1"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        on_disk.sort();
        let mut recorded: Vec<String> = keys.values().cloned().collect();
        recorded.sort();
        assert_eq!(
            on_disk, recorded,
            "--runs {runs}: eval-e1/ holds exactly the conditions' keys"
        );

        let dispatch = read_json(&iteration.join("dispatch.json"));
        let tasks = dispatch["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 2 * runs as usize, "--runs {runs}");
        for task in tasks {
            let condition = task["condition"].as_str().unwrap();
            let cell = eval_magic::core::layout::cell_dir(&iteration, "e1", condition);
            assert_eq!(
                cell.file_name().unwrap().to_string_lossy(),
                keys[condition].as_str(),
                "--runs {runs}: the {condition} cell is named by its recorded key"
            );
            let (run_record, timing) = if runs == 1 {
                assert!(task.get("run_index").is_none(), "{task}");
                (cell.join("run.json"), cell.join("timing.json"))
            } else {
                let run = task["run_index"].as_u64().unwrap();
                let run_dir = cell.join(format!("run-{run}"));
                (run_dir.join("run.json"), run_dir.join("timing.json"))
            };
            assert_eq!(
                task["run_record_path"].as_str().unwrap(),
                wire_path(&run_record),
                "--runs {runs}"
            );
            assert_eq!(
                task["timing_path"].as_str().unwrap(),
                wire_path(&timing),
                "--runs {runs}"
            );
            for field in ["run_record_path", "timing_path"] {
                let path = task[field].as_str().unwrap();
                assert!(
                    !path.contains("with_skill") && !path.contains("without_skill"),
                    "--runs {runs}: {field} names the arm: {path}"
                );
            }
        }
    }
}

/// The agent reads its outputs path in its first message, so the path must not
/// name the eval or the condition: the env already is that one (eval, condition).
#[test]
fn outputs_dir_is_a_fixed_task_path_naming_no_eval_or_condition() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let tasks = dispatch["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "1 eval × 2 conditions");
    for task in tasks {
        let outputs_dir = task["outputs_dir"].as_str().unwrap();
        assert!(
            outputs_dir.ends_with("/.eval-magic-outputs/task"),
            "outputs_dir must be the fixed per-env task dir: {outputs_dir}"
        );
        assert_eq!(
            task["dispatch_prompt_path"].as_str().unwrap(),
            format!("{outputs_dir}/dispatch-prompt.txt")
        );
        assert!(Path::new(outputs_dir).is_dir(), "{outputs_dir}");
        let eval_root = Path::new(task["eval_root"].as_str().unwrap());
        assert!(
            !eval_root.join(".eval-magic-outputs/eval-e1").exists(),
            "no eval-<id> segment may remain under the env's outputs dir"
        );
    }
}

#[test]
fn multi_run_envs_each_get_the_same_fixed_outputs_leaf_in_their_own_env() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--runs",
            "2",
            "--no-guard",
        ])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let tasks = dispatch["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 4, "1 eval × 2 conditions × 2 runs");
    for task in tasks {
        let outputs_dir = task["outputs_dir"].as_str().unwrap();
        assert!(
            outputs_dir.ends_with("/.eval-magic-outputs/task"),
            "every run's outputs_dir has the same leaf, with no run-<k>: {outputs_dir}"
        );
    }
    let eval_roots: HashSet<&str> = tasks
        .iter()
        .map(|task| task["eval_root"].as_str().unwrap())
        .collect();
    let outputs_dirs: HashSet<&str> = tasks
        .iter()
        .map(|task| task["outputs_dir"].as_str().unwrap())
        .collect();
    assert_eq!(eval_roots.len(), 4, "each run owns its env");
    assert_eq!(
        outputs_dirs.len(),
        4,
        "the envs, not the leaf, keep the outputs apart"
    );
}

#[test]
fn overlay_is_applied_to_each_private_run_environment() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review", "expected_output": "a review",
          "files": ["TASK.md"] } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    fs::write(skill_dir.join("mr-review/evals/TASK.md"), "DATA").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--runs",
            "2",
            "--no-guard",
        ])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let tasks = dispatch["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 4, "1 eval × 2 conditions × 2 runs");
    for task in tasks {
        let eval_root = Path::new(task["eval_root"].as_str().unwrap());
        assert_eq!(read_str(&eval_root.join("TASK.md")), "DATA");
        assert_eq!(task["files"].as_array().unwrap(), &vec![json!("TASK.md")]);
    }
}

#[test]
fn two_evals_sharing_an_overlay_declaration_succeeds() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "p1", "expected_output": "o", "files": ["shared.txt"] },
        { "id": "e2", "prompt": "p2", "expected_output": "o", "files": ["shared.txt"] } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    fs::write(skill_dir.join("mr-review/evals/shared.txt"), "SHARED").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    // The declaration is valid, and each task gets an independent copy.
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    for id in ["e1", "e2"] {
        let task = dispatch["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["eval_id"] == id && t["condition"] == "with_skill")
            .unwrap();
        assert_eq!(
            task["files"].as_array().unwrap(),
            &vec![json!("shared.txt")]
        );
        assert_eq!(
            read_str(&Path::new(task["eval_root"].as_str().unwrap()).join("shared.txt")),
            "SHARED"
        );
    }
}

#[test]
fn env_contains_only_the_staged_skill_no_repo_leakage() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    // A stray skill sitting in the invocation cwd's .claude/skills must NOT leak into env:
    // read isolation comes from env being a clean, separate cwd.
    fs::create_dir_all(cwd.join(".claude/skills/unrelated-skill")).unwrap();
    fs::write(
        cwd.join(".claude/skills/unrelated-skill/SKILL.md"),
        "---\nname: unrelated-skill\ndescription: leaked\n---\n",
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    // The with_skill env's .claude/skills holds only the staged skill-under-test.
    assert_eq!(
        env_staged_entries(&cwd),
        vec![cli_staged_slug(
            &cwd,
            "claude-code",
            "with_skill",
            "mr-review"
        )]
    );
    // The unrelated cwd skill is absent from the env.
    assert!(
        !cli_env_dir(&cwd, "g1", "with_skill")
            .join(".claude/skills/unrelated-skill")
            .exists()
    );
}

#[test]
fn guard_marker_scopes_allowed_roots_to_private_env() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .env("HOME", tmp.path())
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();

    // The guard boundary is the private task env plus the one root the harness
    // declares for its own bookkeeping: the plan file Claude Code writes in plan
    // mode. The iteration metadata tree above the env and the host temp
    // directory that contains this test are not independently writable roots.
    let env = cli_env_dir(&cwd, "g1", "with_skill");
    let marker = read_json(&env.join(".claude/skills/.write-guard.json"));
    let roots: Vec<String> = marker["allowedRoots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|root| root.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        roots,
        vec![
            resolved(&env).to_string_lossy().into_owned(),
            tmp.path()
                .join(".claude")
                .join("plans")
                .to_string_lossy()
                .into_owned(),
        ]
    );

    let iter = resolved(&iteration_dir(&cwd));
    assert!(
        !roots.iter().any(|root| iter.starts_with(root)),
        "allowedRoots {roots:?} must not cover the meta tree above env at {iter:?}"
    );
}

/// The guard and the sibling staging leave files in every task environment, control arm
/// included. Their file names, and the settings that point at the guard marker, must not
/// spell the eval or the project: an agent that reads its settings sees neither word.
#[test]
fn guard_and_staging_files_carry_no_eval_or_project_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();

    for condition in ["with_skill", "without_skill"] {
        let env = cli_env_dir(&cwd, "g1", condition);
        let files: Vec<String> = fs::read_dir(env.join(".claude/skills"))
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_file())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            files.iter().any(|name| name == ".write-guard.json"),
            "{condition}: the guard marker is missing from {files:?}"
        );
        for name in &files {
            assert!(
                !name.contains("eval") && !name.contains("slow-powers"),
                "{condition}: a guard or staging file names the eval or the project: {name}"
            );
        }

        let settings = fs::read_to_string(env.join(".claude/settings.local.json")).unwrap();
        assert!(
            settings.contains(".write-guard.json"),
            "{condition}: settings.local.json does not name the guard marker: {settings}"
        );
        assert!(
            !settings.contains("slow-powers-eval-guard"),
            "{condition}: settings.local.json names the old guard marker: {settings}"
        );
    }
}
