//! Establish the private Git object store before setup. Recheck it after
//! setup and on every turn, including native resumes.

use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::core::{BASELINE_REF, IsolatedGit};

// Codex on Linux can expose an absent read-only path as an empty file.
// Git treats an empty commondir as a fatal error. Point back to the private
// directory itself so discovery works without making this path writable.
const PRIVATE_COMMONDIR: &[u8] = b".\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Checkout {
    Preparing,
    // Both variants pin the same layout. The tag freezes which driver
    // verifies the checkout and which transcript format ingest must read.
    AppServer(Frozen),
    V1(Frozen),
    // Plans written before the self-reference had only the directory ID.
    #[serde(untagged)]
    Legacy(Identity),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Frozen {
    #[serde(flatten)]
    private: PrivateDir,
    baseline: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PrivateDir {
    directory: Identity,
    commondir: Identity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    device: u64,
    inode: u64,
}

impl From<&fs::Metadata> for Identity {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
        }
    }
}

fn identity(root: &Path) -> std::io::Result<Identity> {
    let meta = fs::symlink_metadata(root.join(".git"))?;
    if !meta.is_dir() {
        return Err(std::io::Error::other("expected a private .git directory"));
    }
    Ok(Identity::from(&meta))
}

/// A local clone hard-links objects to the cache, sometimes all the way
/// back to the operator's source. Copy to a fresh path to allow filesystem
/// cloning where available. Never open a shared inode for writing.
pub(crate) fn prepare(root: &Path) -> std::io::Result<PrivateDir> {
    let directory = identity(root)?;
    let dir = root.join(".git");
    let mut file = fs::File::create_new(dir.join("commondir")).map_err(|err| {
        std::io::Error::new(
            err.kind(),
            format!("could not create private .git/commondir: {err}"),
        )
    })?;
    file.write_all(PRIVATE_COMMONDIR)?;
    let commondir = Identity::from(&file.metadata()?);
    let scratch = tempfile::tempdir_in(&dir)?;
    let copy = scratch.path().join("object");
    visit(&dir.join("objects"), &|path, meta| {
        if meta.is_file() && meta.nlink() > 1 {
            fs::copy(path, &copy)?;
            fs::rename(&copy, path)?;
        }
        Ok(())
    })?;
    Ok(PrivateDir {
        directory,
        commondir,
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

impl PrivateDir {
    /// Check again before the runner uses Git after a suite command.
    pub(crate) fn check(&self, root: &Path) -> anyhow::Result<()> {
        check_layout(root, &self.directory, Some(&self.commondir)).map(|_| ())
    }

    pub(crate) fn freeze(&self, root: &Path) -> anyhow::Result<Checkout> {
        let git = check_layout(root, &self.directory, Some(&self.commondir))?;
        Ok(Checkout::AppServer(Frozen {
            private: self.clone(),
            baseline: check_repository(root, git)?,
        }))
    }
}

impl Frozen {
    pub(crate) fn verify(&self, root: &Path) -> anyhow::Result<()> {
        let git = check_layout(root, &self.private.directory, Some(&self.private.commondir))?;
        ensure!(
            check_repository(root, git)? == self.baseline,
            "task baseline changed"
        );
        Ok(())
    }
}

impl Checkout {
    pub(crate) fn app_server(&self) -> Option<&Frozen> {
        match self {
            Self::AppServer(frozen) => Some(frozen),
            _ => None,
        }
    }

    pub(crate) fn verify(&self, root: &Path) -> anyhow::Result<()> {
        match self {
            Self::Preparing => anyhow::bail!("unfinished private Git preparation"),
            Self::AppServer(frozen) | Self::V1(frozen) => frozen.verify(root),
            Self::Legacy(directory) => {
                let git = check_layout(root, directory, None)?;
                check_repository(root, git)?;
                Ok(())
            }
        }
    }
}

fn check_layout(
    root: &Path,
    expected: &Identity,
    commondir: Option<&Identity>,
) -> anyhow::Result<IsolatedGit> {
    ensure!(
        root.is_absolute() && root.canonicalize()? == root,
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
    let path = dir.join("commondir");
    if let Some(id) = commondir {
        let meta = path.symlink_metadata().context("missing .git/commondir")?;
        ensure!(
            meta.is_file()
                && Identity::from(&meta) == *id
                && meta.len() == PRIVATE_COMMONDIR.len() as u64
                && fs::read(&path)? == PRIVATE_COMMONDIR,
            "changed or redirected .git/commondir"
        );
    } else {
        ensure!(
            !path.try_exists()?,
            "unexpected .git/commondir in legacy checkout"
        );
    }
    for path in [
        "worktrees",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        ensure!(
            !dir.join(path).try_exists()?,
            "shared or redirected Git metadata at .git/{path}"
        );
    }
    // Only let Git discover the worktree after validating its metadata.
    let reported = query(
        &git,
        root,
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
    )?;
    let paths: Vec<_> = reported.lines().map(Path::new).collect();
    ensure!(
        matches!(paths.as_slice(), [top, git_dir, common] if *top == root && *git_dir == dir && root.join(common) == dir),
        "Git top level, directory or common directory differs from the prepared repository"
    );
    Ok(git)
}

fn query(git: &IsolatedGit, root: &Path, args: &[&str]) -> anyhow::Result<String> {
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
}

fn check_repository(root: &Path, git: IsolatedGit) -> anyhow::Result<String> {
    ensure!(
        query(&git, root, &["remote"])?.is_empty(),
        "repository has remotes"
    );
    let hooks = root.join(".git/eval-magic-disabled-hooks");
    ensure!(
        Path::new(&query(
            &git,
            root,
            &["config", "--local", "--get", "core.hooksPath"]
        )?) == hooks
            && fs::read_dir(hooks)?.next().is_none(),
        "expected the runner's empty hooks directory"
    );
    query(
        &git,
        root,
        &[
            "rev-parse",
            "--verify",
            &format!("{BASELINE_REF}^{{commit}}"),
        ],
    )
    .context("missing task baseline")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_git_never_adopts_or_overwrites_a_preexisting_commondir() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(".git/objects")).unwrap();
        let common = tmp.path().join(".git/commondir");
        for contents in [".\n", "../outside", ""] {
            fs::write(&common, contents).unwrap();
            let err = prepare(tmp.path()).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read_to_string(&common).unwrap(), contents);
        }
    }

    #[test]
    fn codex_git_rejects_a_linked_commondir_even_with_the_original_contents() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".git/objects")).unwrap();
        let private = prepare(&root).unwrap();
        let common = root.join(".git/commondir");
        let other = root.join("outside");
        fs::hard_link(&common, &other).unwrap();
        assert!(
            private
                .check(&root)
                .unwrap_err()
                .to_string()
                .contains("shared or foreign")
        );
        fs::remove_file(&common).unwrap();
        if let Err(err) = std::os::unix::fs::symlink(&other, &common) {
            crate::core::runtime::report_skip(
                "codex_git_rejects_a_linked_commondir_even_with_the_original_contents",
                &err.to_string(),
            );
            return;
        }
        assert!(
            private
                .check(&root)
                .unwrap_err()
                .to_string()
                .contains("unexpected link")
        );
    }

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
        assert!(prepare(tmp.path()).is_err());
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
            prepare(tmp.path())
                .unwrap_err()
                .to_string()
                .contains("unexpected link")
        );
    }
}
