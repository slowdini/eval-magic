//! Establish the private Git object store before setup. Recheck it after
//! setup and on every turn, including native resumes.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::cli::run::dispatch::DispatchTask;
use crate::core::{BASELINE_REF, IsolatedGit, layout};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Identity {
    device: u64,
    inode: u64,
}

pub(crate) fn identity(root: &Path) -> std::io::Result<Identity> {
    let meta = fs::symlink_metadata(root.join(".git"))?;
    if !meta.is_dir() {
        return Err(std::io::Error::other("expected a private .git directory"));
    }
    Ok(Identity {
        device: meta.dev(),
        inode: meta.ino(),
    })
}

/// A local clone hard-links objects to the cache, sometimes all the way
/// back to the operator's source. Copy to a fresh path to allow filesystem
/// cloning where available. Never open a shared inode for writing.
pub(crate) fn privatize_objects(root: &Path) -> std::io::Result<()> {
    identity(root)?;
    let dir = root.join(".git");
    let scratch = tempfile::tempdir_in(&dir)?;
    let copy = scratch.path().join("object");
    visit(&dir.join("objects"), &|path, meta| {
        if meta.is_file() && meta.nlink() > 1 {
            fs::copy(path, &copy)?;
            fs::rename(&copy, path)?;
        }
        Ok(())
    })
}

fn visit(
    path: &Path,
    check: &impl Fn(&Path, &fs::Metadata) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(std::io::Error::other(format!(
            "unexpected link or special file in Git metadata at {}",
            path.display()
        )));
    }
    check(path, &meta)?;
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            visit(&entry?.path(), check)?;
        }
    }
    Ok(())
}

pub(super) fn verify(
    iteration: &Path,
    task: &DispatchTask,
    root: &Path,
    expected: &Identity,
) -> anyhow::Result<()> {
    let group = task.group.as_deref().unwrap_or("g1");
    let planned = layout::env_dir(iteration, group, &task.condition, task.run_index);
    ensure!(
        group
            .strip_prefix('g')
            .is_some_and(|n| n.parse::<u32>().is_ok())
            && root == planned
            && root.is_absolute()
            && root.canonicalize()? == root,
        "unexpected or redirected task root {}",
        root.display()
    );
    let dir = root.join(".git");
    ensure!(
        identity(root)? == *expected,
        "prepared .git directory was replaced"
    );
    let git = IsolatedGit::new().map_err(anyhow::Error::msg)?;
    let uid = fs::metadata(git.template_dir())?.uid();
    ensure!(fs::metadata(root)?.uid() == uid, "unexpected task owner");
    visit(&dir, &|p, m| {
        if m.uid() != uid || m.dev() != expected.device || (m.is_file() && m.nlink() != 1) {
            return Err(std::io::Error::other(format!(
                "shared or foreign Git metadata at {}",
                p.display()
            )));
        }
        Ok(())
    })?;
    for path in [
        "commondir",
        "worktrees",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        ensure!(
            !dir.join(path).try_exists()?,
            "shared or redirected Git metadata at .git/{path}"
        );
    }
    let query = |args: &[&str]| -> anyhow::Result<String> {
        let result = git.run(root, args, &[]);
        ensure!(
            result.status == Some(0),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(String::from_utf8(result.stdout)?
            .trim_end_matches('\n')
            .to_owned())
    };
    let reported = query(&[
        "rev-parse",
        "--show-toplevel",
        "--absolute-git-dir",
        "--git-common-dir",
    ])?;
    let paths: Vec<_> = reported.lines().map(Path::new).collect();
    ensure!(
        matches!(paths.as_slice(), [top, git_dir, common] if *top == root && *git_dir == dir && root.join(common) == dir),
        "Git top level, directory or common directory differs from the prepared repository"
    );
    ensure!(query(&["remote"])?.is_empty(), "repository has remotes");
    let hooks = dir.join("eval-magic-disabled-hooks");
    ensure!(
        Path::new(&query(&["config", "--local", "--get", "core.hooksPath"])?) == hooks
            && fs::read_dir(hooks)?.next().is_none(),
        "expected the runner's empty hooks directory"
    );
    query(&[
        "rev-parse",
        "--verify",
        &format!("{BASELINE_REF}^{{commit}}"),
    ])
    .context("missing task baseline")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_git_rejects_a_redirected_git_directory_before_copying() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir_all(elsewhere.join("objects")).unwrap();
        if let Err(err) = std::os::unix::fs::symlink(&elsewhere, tmp.path().join(".git")) {
            crate::core::runtime::report_skip(
                "codex_git_rejects_a_redirected_git_directory_before_copying",
                &err.to_string(),
            );
            return;
        }
        assert!(privatize_objects(tmp.path()).is_err());
    }

    #[test]
    fn codex_git_never_follows_symlinks_in_object_storage() {
        let tmp = tempfile::tempdir().unwrap();
        let objects = tmp.path().join(".git/objects");
        fs::create_dir_all(&objects).unwrap();
        if let Err(err) = std::os::unix::fs::symlink(tmp.path(), objects.join("pack")) {
            crate::core::runtime::report_skip(
                "codex_git_never_follows_symlinks_in_object_storage",
                &err.to_string(),
            );
            return;
        }
        assert!(
            privatize_objects(tmp.path())
                .unwrap_err()
                .to_string()
                .contains("unexpected link")
        );
    }
}
