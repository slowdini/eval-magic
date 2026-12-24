//! Positioned JSONL input and the optional native observation-reader contract.

use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};

use serde_json::{Map, Value};

use crate::core::{CoverageGapReason, ObservationEvent, ObservationKind};

/// What a reader can observe when the stream is intact.
#[derive(Debug, Default, Clone)]
pub struct ObservationSupport {
    pub kinds: BTreeSet<ObservationKind>,
    /// Auxiliary readers that directly own the listed signals.
    pub owners: BTreeMap<ObservationKind, String>,
    /// Whether a reader must observe a terminal record to report complete coverage.
    pub requires_terminal: bool,
    pub host_abort_stderr: Option<HostAbortStderr>,
    /// Native tool record layout with physical calls, inputs, and outcomes.
    pub action_reader: Option<super::capabilities::ObservationReader>,
}

impl ObservationSupport {
    pub(crate) fn with_project_actions(mut self, vocabulary: &super::ToolVocabulary) -> Self {
        use ObservationKind::ProjectChange;
        if !self.owners.contains_key(&ProjectChange) {
            if self.project_action_reader(vocabulary).is_some() {
                self.kinds.insert(ProjectChange);
            } else {
                self.kinds.remove(&ProjectChange);
            }
        }
        self
    }

    pub(crate) fn project_action_reader(
        &self,
        vocabulary: &super::ToolVocabulary,
    ) -> Option<super::capabilities::ObservationReader> {
        use super::{ToolRole, capabilities::ObservationReader::*};
        match self.action_reader? {
            CodexItems
                if matches!(
                    vocabulary.role_of("file_change"),
                    Some(ToolRole::Write | ToolRole::Patch)
                ) || vocabulary.role_of("command_execution") == Some(ToolRole::Shell) =>
            {
                Some(CodexItems)
            }
            ClaudeStreamJson
                if [ToolRole::Write, ToolRole::Patch, ToolRole::Shell]
                    .iter()
                    .any(|&role| !vocabulary.names_in(role).is_empty()) =>
            {
                Some(ClaudeStreamJson)
            }
            _ => None,
        }
    }
}

/// The stderr file and exact diagnostic marker a named reader can recognize.
#[derive(Debug, Clone, Copy)]
pub struct HostAbortStderr {
    pub filename: &'static str,
    pub marker: &'static [u8],
}

impl HostAbortStderr {
    pub(crate) fn find_in(self, bytes: &[u8]) -> Option<HostPermissionAbort> {
        let line = bytes.split(|&byte| byte == b'\n').position(|line| {
            line.windows(self.marker.len())
                .any(|window| window == self.marker)
        })?;
        Some(HostPermissionAbort {
            source: HostAbortSource::Stderr,
            line: u32::try_from(line + 1).ok()?,
            block: None,
        })
    }
}

#[derive(Debug)]
pub struct PositionedInput {
    pub records: Vec<PositionedRecord>,
    pub gap: Option<ObservationGap>,
    /// The line at which more evidence could have begun.
    pub next_line: Option<u32>,
}

#[derive(Debug)]
pub struct PositionedRecord {
    pub line: u32,
    pub object: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservationGap {
    pub reason: CoverageGapReason,
    pub line: Option<u32>,
    pub block: Option<u32>,
}

impl ObservationGap {
    /// Keep the earliest affected position. Unplaced gaps cannot vouch for a prefix.
    pub(crate) fn earliest(self, other: Self) -> Self {
        if (self.line, self.block) <= (other.line, other.block) {
            self
        } else {
            other
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocatedObservation {
    pub event: ObservationEvent,
    /// Index into the primary summary's round-local event array, including messages.
    /// Use no index for independent events and report a gap for a required but missing link.
    pub summary_index: Option<usize>,
}

/// Positive launch evidence used during ingest. It is separate from the serialized
/// observation events copied for judges.
#[derive(Debug, Default)]
pub struct RoundLaunchFacts {
    pub tool_inventory: Option<ToolInventory>,
    pub host_permission_abort: Option<HostPermissionAbort>,
    /// An explicit launch-control report and its transcript line.
    pub reported_switch_control: Option<(crate::core::SwitchControl, u32)>,
}

#[derive(Debug)]
pub struct ToolInventory {
    pub tools: BTreeSet<String>,
    pub complete: bool,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAbortSource {
    Transcript,
    Stderr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostPermissionAbort {
    pub source: HostAbortSource,
    pub line: u32,
    pub block: Option<u32>,
}

#[derive(Debug, Default)]
pub struct RoundObservations {
    /// A protocol wrapper can project native tool records onto an existing action layout.
    /// The projection must preserve physical input line numbers.
    pub action_input: Option<PositionedInput>,
    /// Identity from a runner-authored capture header, when present.
    pub capture_identity: Option<(String, u32)>,
    pub events: Vec<LocatedObservation>,
    pub gaps: BTreeMap<ObservationKind, ObservationGap>,
    /// Summary calls whose folded result is already represented by physical evidence,
    /// even when an ambiguous result cannot carry a verified summary link.
    pub covered_result_indices: BTreeSet<usize>,
    /// Session IDs explicitly reported even by envelopes without an observation.
    pub session_ids: BTreeSet<String>,
    pub terminal_seen: bool,
    pub launch_facts: RoundLaunchFacts,
}

impl RoundObservations {
    pub(crate) fn add_gap(&mut self, kind: ObservationKind, gap: ObservationGap) {
        self.gaps
            .entry(kind)
            .and_modify(|prior| *prior = prior.earliest(gap))
            .or_insert(gap);
    }
}

pub fn read_positioned_jsonl(path: &Path) -> PositionedInput {
    let missing = ObservationGap {
        reason: CoverageGapReason::Missing,
        line: None,
        block: None,
    };
    let Ok(bytes) = fs::read(path) else {
        return PositionedInput {
            records: Vec::new(),
            gap: Some(missing),
            next_line: None,
        };
    };
    let mut records = Vec::new();
    let mut gap = None;
    let mut line = 0_u32;
    for bytes in bytes.split_inclusive(|&byte| byte == b'\n') {
        line = line.saturating_add(1);
        let text = std::str::from_utf8(bytes);
        if text.is_ok_and(|text| text.trim().is_empty()) {
            continue;
        }
        match serde_json::from_slice(bytes) {
            Ok(object) => records.push(PositionedRecord { line, object }),
            Err(_) => {
                gap.get_or_insert(ObservationGap {
                    reason: CoverageGapReason::Malformed,
                    line: Some(line),
                    block: None,
                });
            }
        }
    }
    if records.is_empty() && gap.is_none() {
        gap = Some(missing);
    }
    PositionedInput {
        records,
        gap,
        next_line: Some(line.saturating_add(1)),
    }
}

#[cfg(test)]
mod tests;
