use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use crate::adapters::capabilities::{ObservationReader, TranscriptParser};
use crate::adapters::extract::{ExtractSpec, ObservationMapping};
use crate::adapters::observations::{
    LocatedObservation, ObservationSupport, PositionedInput, RoundObservations,
};
use crate::adapters::{PermissionDenial, SessionSurface, TranscriptSummary};
use crate::core::{ObservationKind, ObservationOutcome, SwitchControl, ToolInvocation};
use serde::{Deserialize, Serialize};

use super::{default_true, is_true};

/// A deterministic staged-skill access encoded in a successful native command
/// item rather than a dedicated skill tool event.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SkillAccessSection {
    pub tool: String,
    pub command_arg: String,
    pub exit_code_arg: String,
    pub read_commands: Vec<String>,
}

/// A deterministic staged-skill access encoded as a successful native file-read
/// targeting the task's exact staged `SKILL.md` path.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SkillReadSection {
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TranscriptSection {
    pub events_filename: String,
    /// Named primary-summary parser — for streams that need stitching (keyed
    /// joins, content coercion). It cannot coexist with summary extract fields,
    /// but may coexist with auxiliary session-surface and observation mappings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parser: Option<TranscriptParser>,
    /// Passive reader for auxiliary transcript observations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation_reader: Option<ObservationReader>,
    /// Optional named parser for permission-denial evidence. When absent, a
    /// primary named parser retains its historical bundled behavior.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_denials_parser: Option<TranscriptParser>,
    /// Declarative extractors by normalized output. Summary fields are the
    /// alternative primary tier; session surface and observations are auxiliary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extract: Option<ExtractSpec>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub surfaces_skill_invocation: bool,
    /// Tool name of a deterministic native skill-invocation event (default
    /// `"Skill"` — Claude Code's Skill tool). Mutually exclusive with
    /// [`Self::skill_access`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_tool: Option<String>,
    /// Argument of the skill-invocation tool that carries the staged slug
    /// (default `"skill"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_arg: Option<String>,
    /// Successful shell-command signature whose literal argument must equal
    /// the task's exact staged `SKILL.md` path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_access: Option<SkillAccessSection>,
    /// Successful file-read signature whose target path must equal the task's
    /// exact staged `SKILL.md` path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_read: Option<SkillReadSection>,
}

impl TranscriptSection {
    fn observation_mappings(&self) -> &[ObservationMapping] {
        self.extract
            .as_ref()
            .and_then(|extract| extract.observations.as_deref())
            .unwrap_or_default()
    }

    /// Flat mappings can record a change without the fields that attribute it.
    pub(crate) fn planning_selector_gaps(&self) -> impl Iterator<Item = ObservationKind> + '_ {
        let mappings = self.observation_mappings();
        mappings
            .iter()
            .filter(|mapping| !mapping.captures_planning_attribution(mappings))
            .map(|mapping| mapping.kind)
    }

    pub(crate) fn reports_switch_control(&self) -> bool {
        self.observation_mappings()
            .iter()
            .any(ObservationMapping::reports_switch_control)
    }

    pub(crate) fn observation_owners(&self) -> Result<BTreeMap<ObservationKind, String>, String> {
        let mut owners = BTreeMap::new();
        if let Some(reader) = self.observation_reader {
            owners.extend(
                reader
                    .kinds()
                    .iter()
                    .map(|&kind| (kind, reader.name().to_owned())),
            );
        }
        for (index, mapping) in self.observation_mappings().iter().enumerate() {
            let path = format!("transcript.extract.observations[{index}]");
            mapping.validate().map_err(|err| format!("{path}: {err}"))?;
            if let Some(first) = owners.insert(mapping.kind, path.clone()) {
                return Err(format!(
                    "{path}: {} already owned by {first}",
                    mapping.kind_name()
                ));
            }
        }
        Ok(owners)
    }

    pub(crate) fn observation_support(&self) -> ObservationSupport {
        use ObservationKind::{AssistantMessage, ToolCall, ToolResult, TurnEnd};
        let mut support = self
            .parser
            .map(TranscriptParser::observation_support)
            .unwrap_or_default();
        if let Ok(owners) = self.observation_owners()
            && !owners.is_empty()
        {
            support.requires_terminal |= self
                .observation_reader
                .is_some_and(ObservationReader::requires_terminal)
                || owners.contains_key(&TurnEnd);
            support.host_abort_stderr = self
                .observation_reader
                .and_then(ObservationReader::host_abort_stderr)
                .filter(|source| source.filename != self.events_filename);
            if self.observation_reader == Some(ObservationReader::CodexItems) {
                support.action_reader = self.observation_reader;
            }
            support.kinds.extend(owners.keys().copied());
            support.owners = owners;
            if let (None, Some(extract)) = (self.parser, &self.extract) {
                if extract.assistant_messages.is_some() {
                    support.kinds.insert(AssistantMessage);
                }
                if let Some(tools) = &extract.tools {
                    support.kinds.insert(ToolCall);
                    if !tools.result_coalesce.is_empty() {
                        support.kinds.insert(ToolResult);
                    }
                }
            }
        }
        support
    }

    pub(crate) fn read_observations(
        &self,
        input: &PositionedInput,
        round: u32,
    ) -> RoundObservations {
        let mut output = self
            .parser
            .map(|parser| parser.read_observations(input, round))
            .unwrap_or_default();
        let Ok(owners) = self.observation_owners() else {
            return output;
        };
        if owners.is_empty() {
            return output;
        }
        let mut native_requires_terminal = self
            .parser
            .is_some_and(|parser| parser.observation_support().requires_terminal);
        let mappings = self.observation_mappings();
        let declarative_primary = self.extract.as_ref().filter(|_| self.parser.is_none());

        let records = if mappings.is_empty() && declarative_primary.is_none() {
            &[]
        } else {
            input.records.as_slice()
        };
        let mut summary_index = 0;
        let mut mapped_terminal = None;
        let mut reported_switch_control = None;
        for record in records {
            let value = serde_json::Value::Object(record.object.clone());
            if let Some(extract) = declarative_primary {
                extract.primary_positions(
                    &value,
                    round,
                    record.line,
                    &mut summary_index,
                    &mut output,
                );
            }
            for mapping in mappings {
                let is_terminal = mapping.kind == ObservationKind::TurnEnd;
                match mapping.read(&value, round, record.line) {
                    Ok(Some((event, control))) => {
                        if let Some(control) = control {
                            let control = if reported_switch_control.is_some() {
                                SwitchControl::Unknown
                            } else {
                                control
                            };
                            reported_switch_control = Some((control, record.line));
                        }
                        if is_terminal {
                            mapped_terminal = matches!(
                                event.outcome,
                                Some(ObservationOutcome::Completed | ObservationOutcome::Succeeded)
                            )
                            .then_some(record.line);
                        }
                        output.events.push(LocatedObservation {
                            event,
                            summary_index: None,
                        });
                    }
                    Ok(None) => {}
                    Err(gap) => {
                        if mapping.reports_switch_control() {
                            reported_switch_control = Some((SwitchControl::Unknown, record.line));
                        }
                        if is_terminal {
                            mapped_terminal = None;
                        }
                        output.add_gap(mapping.kind, gap);
                    }
                }
            }
        }
        if let Some(reader) = self.observation_reader {
            let observed = reader.read(input, round, self.parser, declarative_primary, &output);
            if reader.requires_terminal() {
                output.terminal_seen =
                    (!native_requires_terminal || output.terminal_seen) && observed.terminal_seen;
                native_requires_terminal = true;
            }
            // A named owner can use generic primary anchors, then replace that positional
            // evidence and its gaps. Unowned primary and flat signals keep their evidence.
            output
                .events
                .retain(|item| !reader.kinds().contains(&item.event.kind));
            output.gaps.retain(|kind, _| !reader.kinds().contains(kind));
            output.events.extend(observed.events);
            output.launch_facts = observed.launch_facts;
            output.session_ids.extend(observed.session_ids);
            for (kind, gap) in observed.gaps {
                output.add_gap(kind, gap);
            }
        }
        output.launch_facts.reported_switch_control = reported_switch_control;
        if self.parser.is_some() || self.observation_reader.is_some() {
            output
                .events
                .sort_by_key(|item| (item.event.line, item.event.block));
        }
        if mappings
            .iter()
            .any(|mapping| mapping.kind == ObservationKind::TurnEnd)
        {
            output.terminal_seen = (!native_requires_terminal || output.terminal_seen)
                && mapped_terminal.is_some_and(|line| {
                    output
                        .events
                        .last()
                        .is_none_or(|item| item.event.line <= Some(line))
                });
        }
        output
    }

    /// Parse the events file into ordered tool invocations, through whichever
    /// primary-summary tier the descriptor declares.
    pub(crate) fn parse(&self, path: &Path) -> io::Result<Vec<ToolInvocation>> {
        match (&self.parser, &self.extract) {
            (Some(parser), _) => parser.parse(path),
            (None, Some(extract)) => crate::adapters::extract::parse(extract, path),
            // Validation guarantees one tier is declared; fail like a
            // parser-less harness if a section slips through unchecked.
            (None, None) => Err(unwired_error()),
        }
    }

    /// Parse the events file into a full [`TranscriptSummary`].
    pub(crate) fn parse_full(&self, path: &Path) -> io::Result<TranscriptSummary> {
        match (&self.parser, &self.extract) {
            (Some(parser), _) => parser.parse_full(path),
            (None, Some(extract)) => crate::adapters::extract::parse_full(extract, path),
            (None, None) => Err(unwired_error()),
        }
    }

    /// Whether the section can identify refused tool calls. Only named readers
    /// can: declarative summary/surface extraction does not describe the
    /// harness's permission model.
    pub(crate) fn surfaces_permission_denials(&self) -> bool {
        self.permission_denials_parser.or(self.parser).is_some_and(
            crate::adapters::capabilities::TranscriptParser::surfaces_permission_denials,
        )
    }

    /// Parse refused tool calls associated with the events path. Unlike
    /// [`parse`](Self::parse), a section without the capability returns an empty
    /// vec rather than an error — no detection is a supported fallback.
    pub(crate) fn parse_permission_denials(
        &self,
        path: &Path,
    ) -> io::Result<Vec<PermissionDenial>> {
        match self.permission_denials_parser.or(self.parser) {
            Some(parser) => parser.parse_permission_denials(path),
            None => Ok(Vec::new()),
        }
    }

    /// Whether this section can report the session's skill/plugin surface,
    /// either declaratively or through a legacy named-parser capability.
    pub(crate) fn surfaces_session_surface(&self) -> bool {
        self.extract
            .as_ref()
            .and_then(|extract| extract.session_surface.as_ref())
            .is_some()
            || self.parser.is_some_and(
                crate::adapters::capabilities::TranscriptParser::surfaces_session_surface,
            )
    }

    /// Parse the session's surface. An explicit declarative mapping is
    /// authoritative for skills and plugins; the named-parser arm remains as
    /// compatibility for descriptors authored before that mapping existed.
    ///
    /// MCP servers are overlaid from the named parser onto whichever surface
    /// that produced, because no declarative mapping describes them. An
    /// extract-only descriptor therefore reports none. The overlay never turns
    /// an unreported surface into a reported one: MCP evidence alone does not
    /// show that the transcript reported its skills and plugins.
    pub(crate) fn parse_session_surface(&self, path: &Path) -> io::Result<Option<SessionSurface>> {
        let surface = if let Some(spec) = self
            .extract
            .as_ref()
            .and_then(|extract| extract.session_surface.as_ref())
        {
            crate::adapters::extract::parse_session_surface(spec, path)?
        } else {
            match self.parser {
                Some(parser) => parser.parse_session_surface(path)?,
                None => None,
            }
        };
        let Some(mut surface) = surface else {
            return Ok(None);
        };
        if let Some(parser) = self.parser {
            surface.mcp_servers = parser.parse_mcp_servers(path)?;
        }
        Ok(Some(surface))
    }
}

fn unwired_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "[transcript] declares neither a parser nor an extract block",
    )
}
