//! Diffs for the work an agent leaves outside the environment's working tree.
//!
//! An agent can make a linked worktree, or a branch, and commit there. None of
//! that is in the environment's working tree, so none of it would reach a
//! `diff_scope` assertion or a judge unless it is measured on its own. Each
//! worktree or branch that moved gets a diff; the rules that keep one piece of
//! work from counting twice live in [`measure_other_diffs`].

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::{BASELINE_REF, IsolatedGit};
use crate::pipeline::error::PipelineError;

use super::{
    ContentBudget, DiffKind, DiffRecord, DiffTarget, Measured, ResultCandidate, finish_diff,
    git_checked, measure_commit, measure_working_tree,
};

/// The most worktree and ref diffs one run keeps. Past it, candidates are named
/// and not measured, so a run that creates hundreds of branches cannot make
/// grading take minutes.
pub(super) const MAX_OTHER_DIFFS: usize = 16;

/// One block of `git worktree list --porcelain`.
pub(super) struct ListedWorktree {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Full ref name (`refs/heads/x`); `None` when detached or bare.
    pub branch: Option<String>,
    pub prunable: bool,
}

/// The blocks of `git worktree list --porcelain`.
///
/// A block starts at its `worktree <path>` line and ends at a blank line. Only
/// the fields the measurement needs are kept; `detached`, `bare` and `locked`
/// say nothing it acts on.
pub(super) fn parse_worktree_list(porcelain: &str) -> Vec<ListedWorktree> {
    let mut listed = Vec::new();
    let mut current: Option<ListedWorktree> = None;
    for line in porcelain.lines() {
        if line.is_empty() {
            listed.extend(current.take());
            continue;
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        if word == "worktree" {
            listed.extend(current.take());
            current = Some(ListedWorktree {
                path: PathBuf::from(rest),
                head: None,
                branch: None,
                prunable: false,
            });
            continue;
        }
        let Some(block) = current.as_mut() else {
            continue;
        };
        match word {
            "HEAD" => block.head = Some(rest.to_string()),
            "branch" => block.branch = Some(rest.to_string()),
            "prunable" => block.prunable = true,
            _ => {}
        }
    }
    listed.extend(current);
    listed
}

/// A live linked worktree.
pub(super) struct Worktree {
    /// Canonical path.
    pub path: PathBuf,
    pub head: String,
    /// Short branch name; `None` when detached.
    pub branch: Option<String>,
}

pub(super) struct WorktreeListing {
    /// Sorted by path.
    pub linked: Vec<Worktree>,
    /// Full ref names checked out in the environment root or a live linked worktree.
    pub checked_out: HashSet<String>,
}

/// The linked worktrees of the environment's repository that still exist, and
/// every branch some live worktree has checked out.
///
/// The first block Git lists is the environment root: its branch counts as
/// checked out and it is not a linked worktree. A worktree Git marks
/// `prunable`, or whose directory is gone, is not live — its work is only a
/// branch now, and is found as one — so neither its path nor its branch is
/// recorded. Paths are canonicalized because Git prints them that way, and a
/// name or an exclude built from a different spelling of the same directory
/// would treat a worktree inside the environment as outside it.
pub(super) fn list_worktrees(
    git: &IsolatedGit,
    eval_root: &Path,
) -> Result<WorktreeListing, PipelineError> {
    let porcelain = git_checked(git, eval_root, &["worktree", "list", "--porcelain"], &[])?;
    let listed = parse_worktree_list(&String::from_utf8_lossy(&porcelain));
    let mut checked_out = HashSet::new();
    let mut linked = Vec::new();
    for (index, entry) in listed.into_iter().enumerate() {
        if index == 0 {
            checked_out.extend(entry.branch);
            continue;
        }
        let Some(head) = entry.head else {
            continue;
        };
        if entry.prunable || !entry.path.is_dir() {
            continue;
        }
        let path = fs::canonicalize(&entry.path)?;
        let branch = entry.branch.as_deref().map(short_branch_name);
        checked_out.extend(entry.branch);
        linked.push(Worktree { path, head, branch });
    }
    linked.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(WorktreeListing {
        linked,
        checked_out,
    })
}

fn short_branch_name(reference: &str) -> String {
    reference
        .strip_prefix("refs/heads/")
        .unwrap_or(reference)
        .to_string()
}

/// How a worktree is named in the record: its path relative to the environment
/// root when it lies below it, else its own absolute path.
pub(super) fn worktree_name(canonical_root: &Path, worktree: &Path) -> String {
    worktree
        .strip_prefix(canonical_root)
        .unwrap_or(worktree)
        .to_string_lossy()
        .into_owned()
}

/// The `git add` pathspecs that keep the linked worktrees below `target` out of
/// the measurement of `target`.
///
/// Git records a nested worktree as a single entry that points at its commit,
/// which would read as one touched file while its real changes went unseen.
/// `target` is the environment root or another worktree; a worktree outside it,
/// or `target` itself, is not excluded.
pub(super) fn nested_excludes(target: &Path, linked: &[Worktree]) -> Vec<String> {
    linked
        .iter()
        .filter_map(|worktree| {
            let relative = worktree.path.strip_prefix(target).ok()?;
            (!relative.as_os_str().is_empty())
                .then(|| format!(":(exclude,literal){}", relative.to_string_lossy()))
        })
        .collect()
}

pub(super) struct MovedRef {
    pub name: String,
    pub tip: String,
}

/// The local branches and the latest stash whose work the baseline does not
/// already contain and no live worktree is showing.
///
/// "Moved" means not reachable from the baseline commit, not from `HEAD`: the
/// baseline can sit ahead of `HEAD`, and a branch left where the run started
/// must not read as work. A branch a worktree has checked out is that
/// worktree's diff, not a second one. Tags, notes, remote-tracking refs and
/// the framework's own refs are outside the patterns, and only the latest stash
/// is a ref.
pub(super) fn moved_refs(
    git: &IsolatedGit,
    eval_root: &Path,
    checked_out: &HashSet<String>,
) -> Result<Vec<MovedRef>, PipelineError> {
    let listing = git_checked(
        git,
        eval_root,
        &[
            "for-each-ref",
            "--no-merged",
            BASELINE_REF,
            "--format=%(objectname) %(refname)",
            "refs/heads",
            "refs/stash",
        ],
        &[],
    )?;
    Ok(String::from_utf8_lossy(&listing)
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, name)| !checked_out.contains(*name))
        .map(|(tip, name)| MovedRef {
            name: name.to_string(),
            tip: tip.to_string(),
        })
        .collect())
}

/// The commit a worktree or ref diff is measured from: where `tip` left the
/// environment's own history, falling back to the baseline when there is no
/// common ancestor.
///
/// Measuring from the fork point means work already in the environment's
/// history is not counted again by a branch that contains it.
pub(super) fn base_for(git: &IsolatedGit, eval_root: &Path, tip: &str, baseline: &str) -> String {
    let output = git.run(eval_root, &["merge-base", tip, "HEAD"], &[]);
    let base = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status == Some(0) && !base.is_empty() {
        base
    } else {
        baseline.to_string()
    }
}

/// The file name of a patch: `diff.<kind>-<slug>.patch`, with `-2`, `-3`
/// inserted before `.patch` when the name is already `taken`.
///
/// The slug is lowercase ASCII from `[a-z0-9._-]`, at most 60 characters, so a
/// worktree or branch name can never carry a path separator into the file name.
pub(super) fn patch_file_name(
    kind: DiffKind,
    slug_source: &str,
    taken: &mut HashSet<String>,
) -> String {
    let slug = slug(slug_source);
    let kind = kind.as_str();
    let mut name = format!("diff.{kind}-{slug}.patch");
    let mut attempt = 2;
    while taken.contains(&name) {
        name = format!("diff.{kind}-{slug}-{attempt}.patch");
        attempt += 1;
    }
    taken.insert(name.clone());
    name
}

fn slug(source: &str) -> String {
    let mut slug = String::new();
    for character in source.chars().flat_map(char::to_lowercase) {
        let character = if matches!(character, 'a'..='z' | '0'..='9' | '.' | '_' | '-') {
            character
        } else {
            '-'
        };
        if character != '-' || !slug.ends_with('-') {
            slug.push(character);
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(60).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "unnamed".to_string()
    } else {
        slug.to_string()
    }
}

#[derive(Default)]
pub(super) struct OtherDiffs {
    pub diffs: Vec<DiffRecord>,
    pub omitted: Vec<String>,
    pub extra_results: Vec<ResultCandidate>,
    pub extra_results_truncated: bool,
}

pub(super) struct OtherDiffContext<'a> {
    pub eval_root: &'a Path,
    pub canonical_root: &'a Path,
    pub run_dir: &'a Path,
    pub baseline: &'a str,
    pub environment_tree: &'a str,
    pub listing: &'a WorktreeListing,
}

/// What has been decided so far: the diffs kept, the candidates named and left
/// unmeasured, and the trees and patch names already taken.
struct Collected<'a> {
    git: &'a IsolatedGit,
    run_dir: &'a Path,
    budget: &'a mut ContentBudget,
    results: OtherDiffs,
    kept_trees: Vec<String>,
    taken: HashSet<String>,
}

impl Collected<'_> {
    fn is_full(&self) -> bool {
        self.results.diffs.len() >= MAX_OTHER_DIFFS
    }

    /// Keep `measured` as a diff unless it adds nothing: no changed files, or a
    /// tree an earlier diff already holds. The decision comes first and the
    /// patch is written only for a kept diff, so a dropped one leaves no file.
    fn keep(
        &mut self,
        target: &DiffTarget<'_>,
        slug_source: &str,
        measured: Measured,
    ) -> Result<(), PipelineError> {
        if measured.output.files.is_empty() || self.kept_trees.contains(&measured.tree) {
            // A clean worktree can sit on a new commit, and two different
            // commits can have identical working trees. Keep their identities
            // without spending any of the patch or modified-file budget.
            if target.kind != DiffKind::Ref || target.name.starts_with("refs/heads/") {
                if self.results.extra_results.len() < MAX_OTHER_DIFFS {
                    self.results.extra_results.push(ResultCandidate {
                        kind: target.kind,
                        name: target.name.to_owned(),
                        head: target.head.to_owned(),
                        tree: measured.tree,
                        changed: !measured.output.files.is_empty(),
                    });
                } else {
                    self.results.extra_results_truncated = true;
                }
            }
            return Ok(());
        }
        self.kept_trees.push(measured.tree.clone());
        let patch_name = patch_file_name(target.kind, slug_source, &mut self.taken);
        self.results.diffs.push(finish_diff(
            self.git,
            self.run_dir,
            target,
            &patch_name,
            measured,
            self.budget,
        )?);
        Ok(())
    }
}

/// Measure every worktree and moved ref against where it left the environment's
/// own history, keeping the ones that add something.
///
/// Attribution is exclusive: a candidate is dropped when it changed nothing, or
/// when its tree equals one already kept, starting with the environment's. A
/// branch fast-forward-merged into the environment has nothing left to show,
/// and a squash-merged one ends in the same tree. Order is worktrees by path,
/// then refs by name. A worktree is measured with git running inside it, since
/// its working tree is what changed.
pub(super) fn measure_other_diffs(
    git: &IsolatedGit,
    context: &OtherDiffContext<'_>,
    budget: &mut ContentBudget,
) -> Result<OtherDiffs, PipelineError> {
    let refs = moved_refs(git, context.eval_root, &context.listing.checked_out)?;
    let mut collected = Collected {
        git,
        run_dir: context.run_dir,
        budget,
        results: OtherDiffs::default(),
        kept_trees: vec![context.environment_tree.to_string()],
        taken: HashSet::new(),
    };

    for worktree in &context.listing.linked {
        let name = worktree_name(context.canonical_root, &worktree.path);
        if collected.is_full() {
            collected.results.omitted.push(name);
            continue;
        }
        let base = base_for(git, context.eval_root, &worktree.head, context.baseline);
        let exclude = nested_excludes(&worktree.path, &context.listing.linked);
        let target = DiffTarget {
            kind: DiffKind::Worktree,
            name: &name,
            branch: worktree.branch.as_deref(),
            cwd: &worktree.path,
            base: &base,
            head: &worktree.head,
            exclude: &exclude,
        };
        let measured = measure_working_tree(git, &target)?;
        let directory = worktree
            .path
            .file_name()
            .map(|component| component.to_string_lossy().into_owned())
            .unwrap_or_default();
        collected.keep(&target, &directory, measured)?;
    }

    for moved in &refs {
        if collected.is_full() {
            collected.results.omitted.push(moved.name.clone());
            continue;
        }
        let base = base_for(git, context.eval_root, &moved.tip, context.baseline);
        let target = DiffTarget {
            kind: DiffKind::Ref,
            name: &moved.name,
            branch: None,
            cwd: context.eval_root,
            base: &base,
            head: &moved.tip,
            exclude: &[],
        };
        let measured = measure_commit(git, &target)?;
        let short = moved
            .name
            .strip_prefix("refs/heads/")
            .or_else(|| moved.name.strip_prefix("refs/"))
            .unwrap_or(&moved.name);
        collected.keep(&target, short, measured)?;
    }

    Ok(collected.results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_worktree_list_reads_branch_detached_and_prunable_blocks() {
        let porcelain = "\
worktree /r
HEAD 1111111111111111111111111111111111111111
branch refs/heads/work

worktree /r/.claude/worktrees/a
HEAD 2222222222222222222222222222222222222222
branch refs/heads/a

worktree /r/.claude/worktrees/loose
HEAD 3333333333333333333333333333333333333333
detached

worktree /r/gone
HEAD 4444444444444444444444444444444444444444
branch refs/heads/gone
prunable gitdir file points to non-existent location
";
        let listed = parse_worktree_list(porcelain);

        let paths: Vec<_> = listed.iter().map(|w| w.path.to_str().unwrap()).collect();
        assert_eq!(
            paths,
            vec![
                "/r",
                "/r/.claude/worktrees/a",
                "/r/.claude/worktrees/loose",
                "/r/gone"
            ]
        );
        let heads: Vec<_> = listed.iter().map(|w| w.head.as_deref()).collect();
        assert_eq!(
            heads,
            vec![
                Some("1111111111111111111111111111111111111111"),
                Some("2222222222222222222222222222222222222222"),
                Some("3333333333333333333333333333333333333333"),
                Some("4444444444444444444444444444444444444444"),
            ]
        );
        let branches: Vec<_> = listed.iter().map(|w| w.branch.as_deref()).collect();
        assert_eq!(
            branches,
            vec![
                Some("refs/heads/work"),
                Some("refs/heads/a"),
                None,
                Some("refs/heads/gone")
            ]
        );
        let prunable: Vec<_> = listed.iter().map(|w| w.prunable).collect();
        assert_eq!(prunable, vec![false, false, false, true]);
    }

    #[test]
    fn nested_excludes_name_only_worktrees_below_the_target() {
        let worktree = |path: &str| Worktree {
            path: PathBuf::from(path),
            head: "0".repeat(40),
            branch: None,
        };
        let linked = [
            worktree("/r/.claude/worktrees/a"),
            worktree("/r/x/y"),
            worktree("/elsewhere/z"),
            worktree("/r"),
        ];

        assert_eq!(
            nested_excludes(Path::new("/r"), &linked),
            vec![
                ":(exclude,literal).claude/worktrees/a".to_string(),
                ":(exclude,literal)x/y".to_string(),
            ]
        );
    }

    #[test]
    fn patch_file_names_are_slugged_and_never_clash() {
        let mut taken = HashSet::new();
        assert_eq!(
            patch_file_name(DiffKind::Ref, "Feature/Add Cache!", &mut taken),
            "diff.ref-feature-add-cache.patch"
        );
        assert_eq!(
            patch_file_name(DiffKind::Ref, "Feature/Add Cache!", &mut taken),
            "diff.ref-feature-add-cache-2.patch"
        );
        assert_eq!(
            patch_file_name(DiffKind::Ref, "Feature/Add Cache!", &mut taken),
            "diff.ref-feature-add-cache-3.patch"
        );

        let long = patch_file_name(DiffKind::Ref, &"a".repeat(80), &mut taken);
        assert_eq!(long, format!("diff.ref-{}.patch", "a".repeat(60)));

        assert_eq!(
            patch_file_name(DiffKind::Ref, "!!!", &mut taken),
            "diff.ref-unnamed.patch"
        );
        assert_eq!(
            patch_file_name(DiffKind::Worktree, "add-cache", &mut taken),
            "diff.worktree-add-cache.patch"
        );
    }
}
