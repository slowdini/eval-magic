use std::path::Path;

use crate::core::fs::artifact_path;
use crate::core::{SkillSource, SkillSourceEntry, SourceKind, SourceRecord};
use crate::source::ResolvedSource;

/// The resolved treatment and ambient roster staged with it.
pub(super) struct RunSkill {
    /// The skill whose `evals/` holds the suite; `None` for a standalone suite
    /// (`--evals-dir`), which no member owns.
    pub(super) eval_owner: Option<String>,
    /// A standalone suite's directory, resolved like a skill so its revision and
    /// uncommitted changes are on record. `None` for a skill's own `evals/`.
    pub(super) suite: Option<ResolvedSource>,
    /// Whether `evals.json` authored the treatment as a list. This is distinct
    /// from roster length so a one-member list still uses the list artifact form.
    pub(super) multi: bool,
    pub(super) source: ResolvedSource,
    pub(super) treatments: Vec<TreatmentSkill>,
    /// Captured at resolution. Staging copies exactly these names, so what the
    /// record claims and what the environments hold cannot drift apart.
    pub(super) siblings: Vec<String>,
}

pub(super) struct TreatmentSkill {
    pub(super) name: String,
    pub(super) source: ResolvedSource,
}

impl RunSkill {
    /// The one skill a condition's scalar fields (`skill_path`, `staged_skill_slug`) and a
    /// single-skill prompt describe: the eval owner, or a standalone scalar suite's only member.
    /// `None` for a standalone multi-skill suite, which no single skill stands for; its
    /// conditions carry the whole roster instead.
    pub(super) fn subject(&self) -> Option<&str> {
        self.eval_owner
            .as_deref()
            .or_else(|| (!self.multi).then(|| self.treatments[0].name.as_str()))
    }

    pub(super) fn record(&self) -> SkillSource {
        SkillSource {
            source: skill_source_record(&self.source),
            siblings: self.siblings.clone(),
            eval_owner: if self.multi {
                self.eval_owner.clone()
            } else {
                None
            },
            suite: self.suite.as_ref().map(|suite| SkillSourceEntry {
                name: suite_name(suite),
                source: skill_source_record(suite),
            }),
            skills: self.multi.then(|| {
                self.treatments
                    .iter()
                    .map(|skill| SkillSourceEntry {
                        name: skill.name.clone(),
                        source: skill_source_record(&skill.source),
                    })
                    .collect()
            }),
        }
    }
}

/// A suite's name: its directory's own name.
fn suite_name(suite: &ResolvedSource) -> String {
    let path = suite.resolved_path.as_deref().unwrap_or(&suite.source);
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn skill_source_record(source: &ResolvedSource) -> SourceRecord {
    SourceRecord {
        kind: SourceKind::Path,
        source: source.source.clone(),
        resolved_path: source
            .resolved_path
            .as_deref()
            .map(|path| artifact_path(Path::new(path))),
        reference: source.reference.clone(),
        revision: source.revision.clone(),
        origin_url: source.origin_url.clone(),
        branch: source.branch.clone(),
        host_local: source.host_local,
        dirty: source.dirty,
    }
}
