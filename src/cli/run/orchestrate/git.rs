//! Runner-owned Git lifecycle for private task environments.

use std::fs;
use std::path::{Path, PathBuf};

use super::super::RunError;
use super::super::overlays::overlay_file_pairs;
use super::Resolved;
use super::envs::{EnvLayoutInput, env_targets};
use crate::adapters::registry::all_config_dir_names;
use crate::core::RunContext;
use crate::core::{BASELINE_REF, GitOutput, IsolatedGit, run_git};

const BASELINE_MESSAGE: &str = "eval-magic task baseline";
pub(super) const BASELINE_NAME: &str = "eval-magic";
pub(super) const BASELINE_EMAIL: &str = "eval-magic@localhost";
const BASELINE_DATE: &str = "2000-01-01T00:00:00Z";

pub(super) fn preflight_git(ctx: &RunContext) -> Result<(), RunError> {
    let output = run_git(&["--version"], &ctx.skill_subdir);
    if output.status == Some(0) {
        return Ok(());
    }
    Err(RunError::msg(format!(
        "Git is required to prepare isolated task repositories: {}",
        git_diagnostic(output.status, &output.stderr)
    )))
}

pub(super) fn initialize_task_repositories(
    ctx: &RunContext,
    resolved: &Resolved,
) -> Result<(), RunError> {
    let targets = env_targets(&EnvLayoutInput {
        iteration_dir: &resolved.iteration_dir,
        groups: &resolved.groups,
        cond_a: resolved.cond_a,
        cond_b: resolved.cond_b,
        skill_path_a: resolved.skill_path_a.as_deref(),
        skill_path_b: resolved.skill_path_b.as_deref(),
    });
    for target in targets {
        resolved.codebase_for(&target.eval_ids)?;
        let plan = TaskRepository {
            root: target.root.clone(),
            forced_paths: runner_placed_paths(ctx, resolved, &target)?,
            overlay_commit: overlay_commit(ctx, resolved, &target)?,
        };
        initialize_task_repository(&plan).map_err(|error| {
            RunError::msg(format!(
                "could not initialize task Git repository at {}: {error}",
                target.root.display()
            ))
        })?;
    }
    Ok(())
}

/// Env-relative paths the runner placed, which must reach the baseline commit
/// even when the sourced codebase's own `.gitignore` covers them.
///
/// A real repository ignores its build output, and a blanket forced add would
/// sweep `target/` or `node_modules/` into the baseline. So the baseline add
/// respects `.gitignore` and these paths — the harness config directories, and
/// the declared file overlay — are forced on top of it.
fn runner_placed_paths(
    ctx: &RunContext,
    resolved: &Resolved,
    target: &super::envs::EnvTarget,
) -> Result<Vec<String>, RunError> {
    let mut paths = config_dir_paths(target);
    paths.extend(overlay_paths(ctx, resolved, target)?);
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The harness config directories present in the environment.
fn config_dir_paths(target: &super::envs::EnvTarget) -> Vec<String> {
    all_config_dir_names()
        .into_iter()
        .filter(|name| target.root.join(name).exists())
        .collect()
}

/// The declared file overlay's destinations that exist in the environment,
/// sorted and deduplicated.
fn overlay_paths(
    ctx: &RunContext,
    resolved: &Resolved,
    target: &super::envs::EnvTarget,
) -> Result<Vec<String>, RunError> {
    let mut paths = Vec::new();
    for eval_id in &target.eval_ids {
        let Some(eval) = resolved
            .selected_evals
            .iter()
            .find(|candidate| &candidate.id == eval_id)
        else {
            continue;
        };
        for (dest, _source) in overlay_file_pairs(eval, &ctx.evals_dir)? {
            if target.root.join(&dest).exists() {
                paths.push(dest);
            }
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The overlay commit the target's eval declared with `files_commit`, if any.
///
/// An environment belongs to one eval, so the first selected eval it names is
/// the one.
fn overlay_commit(
    ctx: &RunContext,
    resolved: &Resolved,
    target: &super::envs::EnvTarget,
) -> Result<Option<OverlayCommit>, RunError> {
    let Some(eval) = target.eval_ids.iter().find_map(|eval_id| {
        resolved
            .selected_evals
            .iter()
            .find(|candidate| &candidate.id == eval_id)
    }) else {
        return Ok(None);
    };
    let Some(files_commit) = &eval.files_commit else {
        return Ok(None);
    };
    let Some((name, email)) = files_commit.identity() else {
        return Err(RunError::msg(format!(
            "eval '{}': files_commit.author {:?} must be 'Name <email>'",
            eval.id, files_commit.author
        )));
    };
    Ok(Some(OverlayCommit {
        paths: overlay_paths(ctx, resolved, target)?,
        message: files_commit.message.clone(),
        name: name.to_string(),
        email: email.to_string(),
        date: files_commit.date.clone(),
    }))
}

/// One task repository to establish.
struct TaskRepository {
    root: PathBuf,
    forced_paths: Vec<String>,
    overlay_commit: Option<OverlayCommit>,
}

/// The overlay and the identity it is committed under, when the eval declared
/// `files_commit`.
struct OverlayCommit {
    paths: Vec<String>,
    message: String,
    name: String,
    email: String,
    date: String,
}

/// Who a commit is made as, and when.
struct CommitIdentity<'a> {
    name: &'a str,
    email: &'a str,
    date: &'a str,
}

fn initialize_task_repository(plan: &TaskRepository) -> Result<(), String> {
    let root = plan.root.as_path();
    let git = IsolatedGit::new()?;

    // Materialization wraps even a historyless directory in a repository.
    // Preserve that source history while severing every route back to it.
    strip_remotes(root, &git)?;

    fs::create_dir_all(root.join(".git/info"))
        .map_err(|error| format!("could not create Git info directory: {error}"))?;
    let mut exclude = crate::sandbox::framework_owned_entries().join("\n");
    exclude.push('\n');
    fs::write(root.join(".git/info/exclude"), exclude)
        .map_err(|error| format!("could not configure framework path exclusion: {error}"))?;

    reassert_runner_git_config(root, &git)?;

    // Respects the sourced codebase's `.gitignore`: a real repository ignores
    // its build output, and a forced add here would commit `target/` or
    // `node_modules/` into the baseline every environment starts from.
    //
    // No exclude pathspec for the framework-owned paths: `.git/info/exclude`
    // above already ignores them, and an unforced add honors that. The pathspecs
    // this replaces existed only to carve them back out of a forced add.
    run_checked(&git, root, &["add", "--all", "--", "."], &[])?;
    // What the runner itself placed is forced in on top, so a codebase that
    // ignores `.claude/` cannot hide the staged skill from the baseline — which
    // would leave the condition under test outside every later diff.
    if !plan.forced_paths.is_empty() {
        let mut args = vec!["add", "--force", "--"];
        args.extend(plan.forced_paths.iter().map(String::as_str));
        run_checked(&git, root, &args, &[])?;
    }
    // Without `files_commit` the baseline is one commit holding everything the
    // runner placed. With it, the runner makes a framework commit and then an
    // overlay commit on top, so `git show HEAD` lists the overlay alone under
    // the supplier's identity. The overlay is unstaged with `git reset` rather
    // than excluded from the add: an exclude pathspec exits 1 when the excluded
    // path is itself gitignored, and a gitignored overlay file is supported.
    let baseline = CommitIdentity {
        name: BASELINE_NAME,
        email: BASELINE_EMAIL,
        date: BASELINE_DATE,
    };
    match &plan.overlay_commit {
        None => commit(&git, root, BASELINE_MESSAGE, &baseline)?,
        Some(overlay) => commit_framework_then_overlay(&git, root, overlay)?,
    }

    // The start state, named. Everything the agent does afterwards is measurable
    // as the difference from this ref, whether the environment has one commit or
    // a codebase's entire history behind it.
    //
    // Deliberately outside `refs/heads/`: it never appears in `git branch`, so
    // it adds nothing to what the agent under test sees.
    run_checked(&git, root, &["update-ref", BASELINE_REF, "HEAD"], &[])?;

    verify_task_repository(root, &git)?;

    // Keep this the last runner Git step of environment preparation. `git clone --local`
    // writes `clone: from <cache path>` to the reflogs, and the cache path names the skill
    // and the iteration; the commits above (the baseline commit, or the framework and overlay
    // commits when the eval declares `files_commit`) add runner entries beside it. Deleting
    // `.git/logs` clears all of them. Any runner Git command that moves HEAD or a branch after
    // this point writes a fresh entry, so it must run before this line or delete `.git/logs`
    // again. `core.logAllRefUpdates` is deliberately left alone: the agent's own commits keep
    // a normal reflog.
    remove_reflogs(root)
}

/// Configure the committer, signing, hooks and automatic maintenance locally in each task.
///
/// A command that runs after the repository is established can undo them. `npm ci` runs the
/// project's `prepare` script, and husky sets `core.hooksPath`, which would re-enable the
/// project's hooks in an environment whose agent must not run them. So the preparation phase
/// calls this again after each command.
pub(super) fn reassert_runner_git_config(root: &Path, git: &IsolatedGit) -> Result<(), String> {
    let hooks_dir = root.join(".git/eval-magic-disabled-hooks");
    fs::create_dir_all(&hooks_dir)
        .map_err(|error| format!("could not create empty Git hooks directory: {error}"))?;
    let hooks_path = hooks_dir.to_string_lossy().into_owned();
    for (name, value) in [
        ("user.name", BASELINE_NAME),
        ("user.email", BASELINE_EMAIL),
        ("commit.gpgSign", "false"),
        ("tag.gpgSign", "false"),
        ("core.hooksPath", hooks_path.as_str()),
        // A baseline commit can launch a detached repack in any task with
        // loose history. It races both metadata validation and teardown.
        ("maintenance.auto", "false"),
        ("gc.auto", "0"),
    ] {
        run_checked(git, root, &["config", "--local", name, value], &[])?;
    }
    Ok(())
}

/// Remove every reflog of the task repository. A missing directory is not an error.
pub(super) fn remove_reflogs(root: &Path) -> Result<(), String> {
    match fs::remove_dir_all(root.join(".git/logs")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("could not remove Git reflogs: {error}")),
    }
}

/// Commit what is staged, allowing an empty commit.
///
/// All six identity variables are set on the commit: the local `user.*` config
/// is the runner's and would otherwise supply anything left out.
fn commit(
    git: &IsolatedGit,
    root: &Path,
    message: &str,
    who: &CommitIdentity<'_>,
) -> Result<(), String> {
    run_checked(
        git,
        root,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "--no-verify",
            "-m",
            message,
        ],
        &[
            ("GIT_AUTHOR_NAME", who.name),
            ("GIT_AUTHOR_EMAIL", who.email),
            ("GIT_AUTHOR_DATE", who.date),
            ("GIT_COMMITTER_NAME", who.name),
            ("GIT_COMMITTER_EMAIL", who.email),
            ("GIT_COMMITTER_DATE", who.date),
        ],
    )
    .map(|_| ())
}

/// Commit everything staged except the overlay as the framework commit, then
/// the overlay on top of it under the supplier's identity.
///
/// The framework commit is made even when it ends up empty, so both arms of an
/// eval share a history shape. Both commits carry the overlay commit's date.
fn commit_framework_then_overlay(
    git: &IsolatedGit,
    root: &Path,
    overlay: &OverlayCommit,
) -> Result<(), String> {
    let specs: Vec<String> = overlay
        .paths
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect();

    // Skipped when there is no overlay: an empty pathspec list would make
    // `git reset` unstage everything.
    if !specs.is_empty() {
        // A codebase with no history has no `HEAD` to reset the index to, and
        // a non-zero exit from the probe is the answer rather than a failure.
        let has_head = git
            .run(root, &["rev-parse", "--verify", "--quiet", "HEAD"], &[])
            .status
            == Some(0);
        let mut args: Vec<&str> = if has_head {
            vec!["reset", "-q", "--"]
        } else {
            vec!["rm", "-r", "--cached", "--ignore-unmatch", "-q", "--"]
        };
        args.extend(specs.iter().map(String::as_str));
        run_checked(git, root, &args, &[])?;
    }
    commit(
        git,
        root,
        BASELINE_MESSAGE,
        &CommitIdentity {
            name: BASELINE_NAME,
            email: BASELINE_EMAIL,
            date: &overlay.date,
        },
    )?;

    if !specs.is_empty() {
        let mut args = vec!["add", "--force", "--"];
        args.extend(specs.iter().map(String::as_str));
        run_checked(git, root, &args, &[])?;
    }
    commit(
        git,
        root,
        &overlay.message,
        &CommitIdentity {
            name: &overlay.name,
            email: &overlay.email,
            date: &overlay.date,
        },
    )
}

/// Drop every remote, so nothing in the environment can reach the source it was
/// cloned from — or push to it.
fn strip_remotes(root: &Path, git: &IsolatedGit) -> Result<(), String> {
    let listed = run_checked(git, root, &["remote"], &[])?;
    let remotes: Vec<String> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    for remote in &remotes {
        run_checked(git, root, &["remote", "remove", remote], &[])?;
    }
    Ok(())
}

fn verify_task_repository(root: &Path, git: &IsolatedGit) -> Result<(), String> {
    let top_level = run_checked(git, root, &["rev-parse", "--show-toplevel"], &[])?;
    let reported = PathBuf::from(String::from_utf8_lossy(&top_level.stdout).trim());
    let expected = fs::canonicalize(root)
        .map_err(|error| format!("could not canonicalize task root: {error}"))?;
    let actual = fs::canonicalize(&reported).map_err(|error| {
        format!(
            "could not canonicalize Git top-level {}: {error}",
            reported.display()
        )
    })?;
    if actual != expected {
        return Err(format!(
            "Git top-level escaped the task root (expected {}, got {})",
            expected.display(),
            actual.display()
        ));
    }

    let status = run_checked(
        git,
        root,
        &["status", "--porcelain=v1", "--untracked-files=all"],
        &[],
    )?;
    if !status.stdout.is_empty() {
        return Err(format!(
            "task baseline is not clean:\n{}",
            String::from_utf8_lossy(&status.stdout).trim()
        ));
    }

    let remotes = run_checked(git, root, &["remote"], &[])?;
    if !remotes.stdout.is_empty() {
        return Err(format!(
            "task repository unexpectedly has remotes: {}",
            String::from_utf8_lossy(&remotes.stdout).trim()
        ));
    }
    Ok(())
}

pub(super) fn run_checked(
    git: &IsolatedGit,
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<GitOutput, String> {
    let output = git.run(cwd, args, env);
    match output.status {
        Some(0) => Ok(output),
        status => Err(format!(
            "git {} failed: {}",
            args.join(" "),
            git_diagnostic(status, &output.stderr)
        )),
    }
}

fn git_diagnostic(status: Option<i32>, stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let detail = stderr.trim();
    match (status, detail.is_empty()) {
        (Some(code), false) => format!("exit code {code}: {detail}"),
        (Some(code), true) => format!("exit code {code} with no stderr"),
        (None, false) => detail.to_string(),
        (None, true) => "could not start git".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_value(git: &IsolatedGit, root: &Path, name: &str) -> String {
        let output = run_checked(git, root, &["config", "--local", "--get", name], &[]).unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[test]
    fn reassert_runner_git_config_restores_what_a_command_changed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = IsolatedGit::new().unwrap();
        let template = git.template_dir().to_string_lossy().into_owned();
        run_checked(
            &git,
            root,
            &["init", "--quiet", "--template", template.as_str()],
            &[],
        )
        .unwrap();
        // What a project's `prepare` script does: husky points hooks at its own
        // directory and a tool may rename the committer.
        for (name, value) in [
            ("core.hooksPath", ".husky"),
            ("user.name", "husky"),
            ("maintenance.auto", "true"),
            ("gc.auto", "1"),
        ] {
            run_checked(&git, root, &["config", "--local", name, value], &[]).unwrap();
        }

        reassert_runner_git_config(root, &git).unwrap();

        let hooks_dir = root.join(".git/eval-magic-disabled-hooks");
        assert_eq!(
            config_value(&git, root, "core.hooksPath"),
            hooks_dir.to_string_lossy()
        );
        assert_eq!(config_value(&git, root, "user.name"), BASELINE_NAME);
        assert_eq!(config_value(&git, root, "user.email"), BASELINE_EMAIL);
        assert_eq!(config_value(&git, root, "commit.gpgSign"), "false");
        assert_eq!(config_value(&git, root, "tag.gpgSign"), "false");
        assert_eq!(config_value(&git, root, "maintenance.auto"), "false");
        assert_eq!(config_value(&git, root, "gc.auto"), "0");
        assert!(hooks_dir.is_dir());

        fs::remove_dir_all(&hooks_dir).unwrap();
        reassert_runner_git_config(root, &git).unwrap();
        assert!(hooks_dir.is_dir(), "the empty hooks directory is recreated");
    }
}
