//! Runner-owned receipts binding raw captures and completion to a dispatch attempt.

use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fs::{checked_path, fnv1a_hex, write_json_atomic};
use super::{ConversationEvent, RunRecord};

mod plan;

pub(crate) use plan::{PlanArtifact, PlanCapture, PlanEffect, PlanRound};

pub(crate) const CAPTURE_ATTEMPT_FILE: &str = "capture-attempt.json";
pub(crate) const PARTIAL_OBSERVATIONS_FILE: &str = "partial-observations.json";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CaptureTask {
    pub eval_id: String,
    pub condition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_index: Option<u32>,
}

impl CaptureTask {
    pub(crate) fn new(eval_id: &str, condition: &str, run_index: Option<u32>) -> Self {
        Self {
            eval_id: eval_id.into(),
            condition: condition.into(),
            run_index,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct CaptureAttempt {
    #[serde(flatten)]
    pub task: CaptureTask,
    pub attempt_id: String,
    cell: PathBuf,
    pub events_filename: String,
    pub rounds: Vec<CaptureRound>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completion: Option<Fingerprint>,
    /// A private Git grade is valid only for the dispatch that produced it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grading: Option<Fingerprint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<Fingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft: Option<plan::DraftReceipt>,
}

impl CaptureAttempt {
    pub(crate) fn start(
        cell: &Path,
        task: CaptureTask,
        attempt_id: String,
        events_filename: String,
    ) -> io::Result<Self> {
        let attempt = Self {
            task,
            attempt_id,
            cell: cell.to_path_buf(),
            events_filename,
            rounds: Vec::new(),
            completion: None,
            grading: None,
            plan: None,
            draft: None,
        };
        attempt.save()?;
        Ok(attempt)
    }

    pub(crate) fn read(cell: &Path) -> io::Result<Option<Self>> {
        let path = cell.join(CAPTURE_ATTEMPT_FILE);
        if !checked_path(cell, &path, false)? {
            return Ok(None);
        }
        let attempt: Self = serde_json::from_slice(&fs::read(path)?)?;
        if attempt.cell.canonicalize()? != cell.canonicalize()?
            || attempt.attempt_id.is_empty()
            || attempt
                .rounds
                .iter()
                .zip(1..)
                .any(|(round, index)| round.number() != Some(index))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "capture attempt belongs to another cell or has invalid rounds",
            ));
        }
        Ok(Some(attempt))
    }

    fn save(&self) -> io::Result<()> {
        write_json_atomic(&self.cell.join(CAPTURE_ATTEMPT_FILE), self)
    }

    pub(crate) fn ensure_current(&self) -> io::Result<()> {
        if Self::read(&self.cell)?.is_some_and(|current| current.attempt_id == self.attempt_id) {
            Ok(())
        } else {
            Err(io::Error::other("capture attempt was superseded"))
        }
    }

    pub(crate) fn enter(
        &mut self,
        eval_root: &Path,
        round_outputs: &Path,
        opening: &ConversationEvent,
        expected_session: Option<&str>,
        stderr: Option<(&str, &[u8])>,
    ) -> io::Result<()> {
        self.ensure_current()?;
        let before = match read_file(eval_root, &round_outputs.join(&self.events_filename)) {
            Ok(Some((_, fingerprint))) => Baseline::Present(fingerprint),
            Ok(None) => Baseline::Absent,
            Err(_) => Baseline::Uncertain,
        };
        self.rounds.push(CaptureRound {
            opening: opening.clone(),
            before,
            expected_session: expected_session.map(str::to_owned),
            completed: false,
            stderr: stderr.map(|(filename, marker)| StderrBaseline {
                filename: filename.into(),
                before: match read_file(eval_root, &round_outputs.join(filename)) {
                    Ok(Some((bytes, fingerprint)))
                        if bytes.windows(marker.len()).any(|window| window == marker) =>
                    {
                        Baseline::Present(fingerprint)
                    }
                    Ok(_) => Baseline::Absent,
                    Err(_) => Baseline::Uncertain,
                },
            }),
        });
        self.save()
    }

    pub(crate) fn finish_round(&mut self) -> io::Result<()> {
        self.ensure_current()?;
        self.rounds
            .last_mut()
            .expect("a finished round was entered")
            .completed = true;
        self.save()
    }

    pub(crate) fn bind_completion(
        &mut self,
        path: &Path,
        eval_root: &Path,
        plan: Option<&Path>,
    ) -> io::Result<()> {
        self.ensure_current()?;
        let (_, fingerprint) = read_file(&self.cell, path)?.ok_or_else(|| {
            io::Error::other("completion artifact disappeared before it could be bound")
        })?;
        self.completion = Some(fingerprint);
        self.plan = plan
            .and_then(|path| read_file(eval_root, path).ok().flatten())
            .map(|(_, fingerprint)| fingerprint);
        self.save()
    }

    pub(crate) fn matches_completion(&self, path: &Path) -> bool {
        self.completion.as_ref().is_some_and(|receipt| {
            read_file(&self.cell, path)
                .ok()
                .flatten()
                .is_some_and(|(_, current)| &current == receipt)
        })
    }

    pub(crate) fn bind_grading(&mut self, path: &Path) -> io::Result<()> {
        self.grading = Some(
            read_file(&self.cell, path)?
                .ok_or_else(|| io::Error::other("grading disappeared before it could be bound"))?
                .1,
        );
        self.ensure_current()?;
        self.save()
    }

    pub(crate) fn matches_grading(&self, path: &Path) -> bool {
        self.grading.as_ref().is_some_and(|receipt| {
            read_file(&self.cell, path)
                .ok()
                .flatten()
                .is_some_and(|(_, current)| &current == receipt)
        })
    }

    pub(crate) fn matches_plan(&self, path: &Path) -> bool {
        self.plan.as_ref().is_some_and(|receipt| {
            path.parent()
                .and_then(|parent| read_file(parent, path).ok().flatten())
                .is_some_and(|(_, current)| &current == receipt)
        })
    }

    pub(crate) fn matches_run(&self, run: &RunRecord) -> bool {
        self.completion.is_some()
            && self.task == CaptureTask::new(&run.eval_id, &run.condition, run.run_index)
            && run
                .observations
                .as_ref()
                .and_then(|observations| observations.attempt_id.as_deref())
                == Some(self.attempt_id.as_str())
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct CaptureRound {
    pub opening: ConversationEvent,
    before: Baseline,
    pub expected_session: Option<String>,
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stderr: Option<StderrBaseline>,
}

impl CaptureRound {
    pub(crate) fn number(&self) -> Option<u32> {
        match self.opening {
            ConversationEvent::UserMessage { round, .. } => Some(round),
            _ => None,
        }
    }

    pub(crate) fn attributable_stderr(&self, root: &Path, path: &Path) -> Option<Vec<u8>> {
        let receipt = self.stderr.as_ref()?;
        if path.file_name()?.to_str()? != receipt.filename {
            return None;
        }
        let (bytes, now) = read_file(root, path).ok()??;
        let fresh = match &receipt.before {
            Baseline::Absent => true,
            Baseline::Uncertain => false,
            // A marker in the prior capture can survive a same-file rewrite.
            Baseline::Present(before) => (now.device, now.inode) != (before.device, before.inode),
        };
        fresh.then_some(bytes)
    }

    pub(crate) fn attributable_bytes(
        &self,
        root: &Path,
        path: &Path,
        full: bool,
    ) -> Option<Vec<u8>> {
        let (bytes, now) = read_file(root, path).ok()??;
        if bytes.is_empty() {
            return None;
        }
        let fresh = match &self.before {
            Baseline::Absent => true,
            Baseline::Uncertain => false,
            Baseline::Present(before) => {
                let identical = now.digest == before.digest && now.size == before.size;
                if identical {
                    // A completed command can rewrite the same transcript in place. An
                    // interrupted command needs replacement evidence for identical bytes.
                    now.device != before.device
                        || now.inode != before.inode
                        || full && self.completed && now.changed != before.changed
                } else {
                    let appended = before.size != 0
                        && now.size > before.size
                        && fnv1a_hex(&bytes[..before.size as usize]) == before.digest;
                    !appended
                }
            }
        };
        fresh.then_some(bytes)
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct StderrBaseline {
    filename: String,
    before: Baseline,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", content = "fingerprint", rename_all = "snake_case")]
enum Baseline {
    Absent,
    Present(Fingerprint),
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Fingerprint {
    device: u64,
    inode: u64,
    changed: (i64, i64),
    size: u64,
    digest: String,
}

fn identity(meta: &Metadata) -> (u64, u64, i64, i64, u64) {
    (
        meta.dev(),
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.len(),
    )
}

fn read_file(root: &Path, path: &Path) -> io::Result<Option<(Vec<u8>, Fingerprint)>> {
    if !checked_path(root, path, false)? {
        return Ok(None);
    }
    let meta = fs::symlink_metadata(path)?;
    let bytes = fs::read(path)?;
    if meta.nlink() != 1
        || bytes.len() as u64 != meta.len()
        || !checked_path(root, path, false)?
        || identity(&meta) != identity(&fs::symlink_metadata(path)?)
    {
        return Err(io::Error::other(
            "capture changed during inspection or has multiple links",
        ));
    }
    let fingerprint = Fingerprint {
        device: meta.dev(),
        inode: meta.ino(),
        changed: (meta.ctime(), meta.ctime_nsec()),
        size: meta.len(),
        digest: fnv1a_hex(&bytes),
    };
    Ok(Some((bytes, fingerprint)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_git_grading_must_match_the_current_attempt_and_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grading.json");
        let start = |id: &str| {
            CaptureAttempt::start(
                dir.path(),
                CaptureTask::new("eval", "arm", None),
                id.into(),
                "events.jsonl".into(),
            )
            .unwrap()
        };
        let mut first = start("first");
        fs::write(&path, "{}").unwrap();
        assert!(!first.matches_grading(&path));
        first.bind_grading(&path).unwrap();
        assert!(
            CaptureAttempt::read(dir.path())
                .unwrap()
                .unwrap()
                .matches_grading(&path)
        );
        fs::write(&path, "changed").unwrap();
        assert!(!first.matches_grading(&path));
        first.bind_grading(&path).unwrap();
        let retry = start("retry");
        assert!(!retry.matches_grading(&path));
        assert!(first.bind_grading(&path).is_err());
        assert_eq!(
            CaptureAttempt::read(dir.path())
                .unwrap()
                .unwrap()
                .attempt_id,
            "retry"
        );
    }

    #[test]
    fn prior_stderr_marker_cannot_be_attributed_to_a_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stderr.log");
        let marker = b"Tool permission request failed: AbortError: Stream closed";
        fs::write(&path, marker).unwrap();
        let mut attempt = CaptureAttempt::start(
            dir.path(),
            CaptureTask::new("eval", "condition", None),
            "retry".into(),
            "events.jsonl".into(),
        )
        .unwrap();
        let opening = ConversationEvent::UserMessage {
            ordinal: 0,
            round: 1,
            text: "Try again.".into(),
            origin: None,
            mode: None,
        };
        attempt
            .enter(
                dir.path(),
                dir.path(),
                &opening,
                None,
                Some(("stderr.log", marker)),
            )
            .unwrap();
        let read = || attempt.rounds[0].attributable_stderr(dir.path(), &path);
        assert!(
            read().is_none(),
            "an unchanged capture belongs to the previous attempt"
        );
        fs::write(&path, [b"Unrelated change\n".as_slice(), marker].concat()).unwrap();
        assert!(
            read().is_none(),
            "an old marker on the same file remains ambiguous"
        );
        let replacement = dir.path().join("replacement.log");
        fs::write(&replacement, marker).unwrap();
        fs::rename(replacement, &path).unwrap();
        assert_eq!(
            read().as_deref(),
            Some(marker.as_slice()),
            "new capture inode"
        );
    }
}
