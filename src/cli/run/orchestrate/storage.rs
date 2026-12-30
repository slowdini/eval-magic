//! Storage for private Codex task copies. All tasks in one iteration live on
//! the volume containing its .envs/<scope>, which can differ from the cache.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use super::{Resolved, RunCodebase};
use crate::core::{IsolatedGit, layout};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Usage {
    bytes: u128,
    inodes: u128,
}

impl Usage {
    fn add(&mut self, other: Self, count: u128) {
        self.bytes += other.bytes * count;
        self.inodes += other.inodes * count;
    }

    fn entry(&mut self, size: u64, block: u128) {
        self.bytes += u128::from(size).div_ceil(block) * block;
        self.inodes += 1;
    }

    fn describe(self) -> String {
        format!(
            "{} MiB and {} inodes",
            self.bytes.div_ceil(1 << 20),
            self.inodes
        )
    }
}

struct Volume {
    block: u128,
    bytes: u128,
    inodes: Option<u128>,
}

impl Volume {
    fn read(path: &Path) -> Result<Self> {
        // Preview may run before the workspace exists. Never create a probe
        // file or assume that the source volume is the destination.
        let mut existing = path;
        while !existing.try_exists()? {
            existing = existing
                .parent()
                .context("no existing workspace ancestor")?;
        }
        let name = CString::new(existing.as_os_str().as_bytes())?;
        let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: name is NUL-terminated and the output is read only on success.
        let stats = unsafe {
            if libc::statvfs(name.as_ptr(), info.as_mut_ptr()) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            info.assume_init()
        };
        let block = if stats.f_frsize == 0 {
            stats.f_bsize
        } else {
            stats.f_frsize
        };
        ensure!(block > 0, "filesystem reported a zero allocation unit");
        Ok(Self {
            block: block.into(),
            bytes: u128::from(stats.f_bavail) * u128::from(block),
            inodes: (stats.f_files != 0).then(|| u128::from(stats.f_favail)),
        })
    }

    fn check(&self, need: Usage, path: &Path) -> Result<()> {
        if need.bytes > self.bytes || self.inodes.is_some_and(|free| need.inodes > free) {
            anyhow::bail!(
                "insufficient storage for private Git tasks at {}. The remaining full-copy budget is {}. Available space is {} MiB and the free inode count is {}. Free space, move the workspace or reduce the run count.",
                path.display(),
                need.describe(),
                self.bytes / (1 << 20),
                self.inodes
                    .map_or_else(|| "unknown".into(), |n| n.to_string())
            );
        }
        Ok(())
    }
}

fn measure(path: &Path, block: u128) -> Result<Usage> {
    let meta = path.symlink_metadata()?;
    let mut cost = Usage::default();
    if meta.is_dir() {
        cost.entry(meta.len().max(1), block);
        for entry in fs::read_dir(path)? {
            cost.add(measure(&entry?.path(), block)?, 1);
        }
    } else {
        // Symlinks in Git working trees are entries, not trees to follow.
        cost.entry(meta.len(), block);
    }
    Ok(cost)
}

// Include a second working tree's worth of space for new baseline objects,
// the index and temporary files. Automatic repacking is off in task repos.
// A suite's setup, agent edits and output sizes cannot be predicted here.
struct TaskCost {
    copy: Usage,
    reserve: Usage,
}

fn task_cost(mut git: Usage, tree: Usage) -> TaskCost {
    git.add(tree, 1);
    TaskCost {
        copy: git,
        reserve: tree,
    }
}

fn cached(root: &Path, block: u128) -> Result<TaskCost> {
    let mut tree = Usage::default();
    tree.entry(1, block);
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_name() != ".git" {
            tree.add(measure(&entry.path(), block)?, 1);
        }
    }
    Ok(task_cost(measure(&root.join(".git"), block)?, tree))
}

fn preview(source: &RunCodebase, block: u128) -> Result<TaskCost> {
    let root = Path::new(
        source
            .source
            .resolved_path
            .as_deref()
            .context("remote codebase")?,
    );
    let Some(revision) = &source.source.revision else {
        return Ok(task_cost(Usage::default(), measure(root, block)?));
    };
    // Count tracked files at the selected revision, not untracked build
    // products in the operator's checkout. A linked worktree has a gitfile.
    let git = IsolatedGit::new().map_err(anyhow::Error::msg)?;
    let path = git.run(root, &["rev-parse", "--git-path", "objects"], &[]);
    ensure!(path.status == Some(0), "cannot locate local Git objects");
    let objects = root.join(std::ffi::OsStr::from_bytes(
        path.stdout.strip_suffix(b"\n").unwrap_or(&path.stdout),
    ));
    let history = measure(&objects, block)?;
    let listing = git.run(
        root,
        &["ls-tree", "-rltz", "--full-tree", revision],
        &[("GIT_NO_LAZY_FETCH", "1")],
    );
    ensure!(
        listing.status == Some(0),
        "cannot inspect the local revision"
    );
    let mut tree = Usage::default();
    tree.entry(1, block);
    for record in listing
        .stdout
        .split(|b| *b == 0)
        .filter(|row| !row.is_empty())
    {
        let header = record.split(|b| *b == b'\t').next().unwrap();
        let size = std::str::from_utf8(header)?
            .split_whitespace()
            .nth(3)
            .context("missing Git tree size")?;
        tree.entry(if size == "-" { 1 } else { size.parse()? }, block);
    }
    Ok(task_cost(history, tree))
}

pub(super) struct Budget {
    path: PathBuf,
    remaining: Usage,
    costs: HashMap<String, Usage>,
}

impl Budget {
    pub(super) fn plan(r: &Resolved, caches: Option<&HashMap<String, PathBuf>>) -> Result<Self> {
        let path = layout::envs_dir(&r.iteration_dir);
        let volume = Volume::read(&path)?;
        let mut budget = Self {
            path,
            remaining: Usage::default(),
            costs: HashMap::new(),
        };
        let mut counts = HashMap::new();
        let mut tasks = 0;
        let mut unknown = 0;
        for group in &r.groups {
            let source = r.codebase_for(&group.eval_ids)?;
            let count = 2 * u128::from(group.runs.max(1));
            tasks += count;
            counts.entry(&source.key).or_insert((source, 0)).1 += count;
        }
        for (key, (source, count)) in counts {
            let cost = if let Some(caches) = caches {
                cached(&caches[key], volume.block)?
            } else {
                match preview(source, volume.block) {
                    Ok(cost) => cost,
                    Err(_) => {
                        unknown += count;
                        continue;
                    }
                }
            };
            budget.include(key, cost, count);
        }
        if unknown > 0 {
            eprintln!(
                "⚠ Private Git storage for {unknown} of {tasks} task environments is unknown until checkout."
            );
        }
        if tasks > unknown {
            eprintln!(
                "⚠ Private Git storage at {} — full-copy budget for {} task environments is {}. Includes working trees and baseline space. Copy-on-write savings are not assumed.",
                budget.path.display(),
                tasks - unknown,
                budget.remaining.describe()
            );
            if caches.is_none()
                && let Err(err) = volume.check(budget.remaining, &budget.path)
            {
                eprintln!("⚠ Preview indicates {err}");
            }
        }
        Ok(budget)
    }

    fn include(&mut self, key: &str, cost: TaskCost, count: u128) {
        self.remaining.add(cost.copy, count);
        self.remaining.add(cost.reserve, count);
        self.costs.insert(key.to_owned(), cost.copy);
    }

    pub(super) fn before_copy(&mut self, key: &str) -> Result<()> {
        self.charge(key, &Volume::read(&self.path)?)
    }

    pub(super) fn check_remaining(&self) -> Result<()> {
        Volume::read(&self.path)?.check(self.remaining, &self.path)
    }

    fn charge(&mut self, key: &str, volume: &Volume) -> Result<()> {
        volume.check(self.remaining, &self.path)?;
        // Baselines for earlier tasks are still pending until staging ends.
        let cost = self.costs[key];
        self.remaining.bytes -= cost.bytes;
        self.remaining.inodes -= cost.inodes;
        Ok(())
    }
}

/// Only paths freshly provisioned by this staging pass. Once setup can
/// start, teardown owns cleanup and preserves any unpromoted results.
#[derive(Default)]
pub(super) struct PendingCopies(Vec<PathBuf>);

impl PendingCopies {
    /// Claim a fresh directory exclusively. A rebuild can contain earlier
    /// results, so only the individual copies made below it are disposable.
    pub(super) fn start_iteration(&mut self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::create_dir(path) {
            Ok(()) => self.track(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }

    pub(super) fn track(&mut self, path: &Path) {
        self.0.push(path.to_owned());
    }

    pub(super) fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for PendingCopies {
    fn drop(&mut self) {
        for path in self.0.iter().rev() {
            if let Err(err) = fs::remove_dir_all(path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!(
                    "⚠ Could not remove incomplete private copy at {} ({err}).",
                    path.display()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_storage_charges_each_loose_object_and_directory_on_the_target_volume() {
        let tmp = tempfile::tempdir().unwrap();
        let objects = tmp.path().join(".git/objects");
        fs::create_dir_all(&objects).unwrap();
        fs::write(objects.join("a"), [0; 1]).unwrap();
        fs::write(objects.join("b"), [0; 4097]).unwrap();
        fs::write(tmp.path().join("work"), [0; 1]).unwrap();
        let cost = cached(tmp.path(), 4096).unwrap();
        // Two metadata directories, two files (three blocks), the root
        // and its tracked file, plus a working tree for the baseline.
        assert_eq!(cost.copy.inodes, 6);
        assert!(cost.copy.bytes >= 7 * 4096);
        assert_eq!(
            cost.reserve,
            Usage {
                bytes: 8192,
                inodes: 2
            }
        );
    }

    #[test]
    fn private_storage_respects_both_limits_and_filesystems_without_inode_counts() {
        let path = Path::new("tasks");
        let mut v = Volume {
            block: 4096,
            bytes: 4096,
            inodes: Some(2),
        };
        let need = Usage {
            bytes: 4096,
            inodes: 2,
        };
        v.check(need, path).unwrap();
        v.inodes = Some(1);
        assert!(
            v.check(need, path)
                .unwrap_err()
                .to_string()
                .contains("free inode count is 1")
        );
        v.inodes = None;
        v.check(need, path).unwrap();
        v.bytes -= 1;
        assert!(v.check(need, path).is_err());
    }

    #[test]
    fn private_storage_rechecks_pending_copies_and_keeps_the_baseline_reserve() {
        let mut budget = Budget {
            path: PathBuf::from("tasks"),
            remaining: Usage::default(),
            costs: HashMap::new(),
        };
        let a = task_cost(
            Usage {
                bytes: 4,
                inodes: 2,
            },
            Usage {
                bytes: 3,
                inodes: 1,
            },
        );
        let b = task_cost(
            Usage::default(),
            Usage {
                bytes: 1,
                inodes: 1,
            },
        );
        budget.include("a", a, 4);
        budget.include("b", b, 2);
        assert_eq!(
            budget.remaining,
            Usage {
                bytes: 44,
                inodes: 20
            }
        );
        let mut volume = Volume {
            block: 1,
            bytes: 44,
            inodes: Some(20),
        };
        budget.charge("a", &volume).unwrap();
        assert_eq!(
            budget.remaining,
            Usage {
                bytes: 37,
                inodes: 17
            }
        );
        volume.bytes = 36;
        assert!(budget.charge("b", &volume).is_err());
        assert_eq!(budget.remaining.bytes, 37);
    }

    #[test]
    fn private_storage_discards_frozen_inputs_only_in_fresh_iterations() {
        let tmp = tempfile::tempdir().unwrap();
        let fresh = tmp.path().join("new/iteration-1");
        let prior = tmp.path().join("iteration-2");
        fs::create_dir(&prior).unwrap();
        fs::write(prior.join("results"), "keep").unwrap();
        {
            let mut pending = PendingCopies::default();
            pending.start_iteration(&prior).unwrap();
            pending.start_iteration(&fresh).unwrap();
            fs::write(fresh.join("snapshot"), "new").unwrap();
        }
        assert!(!fresh.exists());
        assert_eq!(fs::read_to_string(prior.join("results")).unwrap(), "keep");
    }

    #[test]
    fn private_storage_rolls_back_only_copies_from_an_incomplete_staging_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let task = tmp.path().join("task");
        let unrelated = tmp.path().join("prior");
        fs::create_dir(&unrelated).unwrap();
        {
            let mut pending = PendingCopies::default();
            for path in [&cache, &task] {
                pending.track(path);
                fs::create_dir(path).unwrap();
                fs::write(path.join("partial"), "part").unwrap();
            }
        }
        assert!(!cache.exists() && !task.exists() && unrelated.is_dir());
        let mut pending = PendingCopies::default();
        pending.track(&task);
        fs::create_dir(&task).unwrap();
        pending.keep();
        assert!(task.exists());
    }
}
