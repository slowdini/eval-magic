//! Named code capabilities a harness descriptor references.
//!
//! Everything a descriptor cannot express as data — transcript stitching or
//! harness-specific denial evidence, slug sanitization, plugin-shadow scanning
//! — lives behind one of these closed enums. A descriptor opts in by naming the
//! capability (`parser = "codex-items"` or
//! `permission_denials_parser = "codex-items"`); a harness whose stream is
//! compatible with an existing capability gets the feature from configuration
//! alone. (The write guard needs no named capability: its install and verdict
//! render from the descriptor's `[guard]` data via [`super::guard`].)
//!
//! The enums deserialize from the kebab-case capability names the
//! `harness-descriptor` schema also enumerates, so an unknown name fails the
//! schema gate with a listed-allowed-values message before ever reaching Rust.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::ToolInvocation;

use super::codex::skill_shadow::CodexInventory;
use super::extract::ExtractSpec;
use super::observations::{ObservationSupport, PositionedInput, RoundObservations};
use super::skill_shadow::{PluginShadowReport, ShadowPreflightState, ShadowSource};
use super::{PermissionDenial, TranscriptSummary};

/// What answers the questions and plans an agent presents mid-session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InteractionHost {
    /// `eval-magic permission-host`, started by Claude Code as its permission prompt tool.
    ClaudePermissionTool,
    /// Private stdio driver for the Codex subject.
    CodexAppServer,
}

/// An opt-in reader for auxiliary transcript observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObservationReader {
    ClaudeStreamJson,
    CodexItems,
}

impl ObservationReader {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ClaudeStreamJson => "claude-stream-json",
            Self::CodexItems => "codex-items",
        }
    }

    pub(crate) fn kinds(self) -> &'static [crate::core::ObservationKind] {
        match self {
            Self::ClaudeStreamJson => super::claude_code::observations::AUXILIARY_KINDS,
            Self::CodexItems => super::codex::observations::KINDS,
        }
    }

    pub(crate) fn host_abort_stderr(self) -> Option<super::observations::HostAbortStderr> {
        match self {
            Self::ClaudeStreamJson => Some(super::claude_code::observations::HOST_ABORT_STDERR),
            Self::CodexItems => None,
        }
    }

    pub(crate) fn requires_terminal(self) -> bool {
        match self {
            Self::ClaudeStreamJson | Self::CodexItems => true,
        }
    }

    pub(crate) fn read(
        self,
        input: &PositionedInput,
        round: u32,
        parser: Option<TranscriptParser>,
        declarative: Option<&ExtractSpec>,
        primary: &RoundObservations,
    ) -> RoundObservations {
        use super::claude_code::observations::{auxiliary_observations, primary_positions};
        match self {
            Self::ClaudeStreamJson => {
                if parser == Some(TranscriptParser::ClaudeStreamJson) {
                    auxiliary_observations(input, round, primary)
                } else {
                    let mut output =
                        auxiliary_observations(input, round, &primary_positions(input, round));
                    for item in &mut output.events {
                        item.summary_index = None;
                    }
                    output
                }
            }
            Self::CodexItems => {
                super::codex::observations::read(input, round, declarative, primary)
            }
        }
    }
}

/// Code-backed transcript readers. Every variant can produce a primary summary
/// when selected as `parser`; descriptors may also select its independent
/// denial reader or rely on its legacy session-surface support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscriptParser {
    /// `agy -p --output-format stream-json` NDJSON events.
    AntigravityStreamJson,
    /// `claude -p --output-format stream-json` events.
    ClaudeStreamJson,
    /// `cline --json` `agent_event`/`run_result` NDJSON.
    ClineJson,
    /// Filtered, single-turn capture from the Codex app-server client.
    CodexAppServer,
    /// `codex exec --json` `item.completed` events.
    CodexItems,
    /// `opencode run --format json` `tool_use`/`text`/`step_finish` events.
    OpencodeEvents,
}

impl TranscriptParser {
    /// Parse the captured events file into ordered tool invocations.
    pub(crate) fn parse(self, path: &Path) -> io::Result<Vec<ToolInvocation>> {
        match self {
            TranscriptParser::AntigravityStreamJson => {
                super::antigravity::transcript::parse_antigravity_events(path)
            }
            TranscriptParser::ClaudeStreamJson => {
                super::claude_code::stream_json::parse_claude_stream_json(path)
            }
            TranscriptParser::ClineJson => super::cline::transcript::parse_cline_events(path),
            Self::CodexAppServer => Ok(self.parse_full(path)?.tool_invocations),
            TranscriptParser::CodexItems => super::codex::transcript::parse_codex_events(path),
            TranscriptParser::OpencodeEvents => {
                super::opencode::transcript::parse_opencode_events(path)
            }
        }
    }

    /// The full-summary counterpart of [`parse`](Self::parse).
    pub(crate) fn parse_full(self, path: &Path) -> io::Result<TranscriptSummary> {
        match self {
            TranscriptParser::AntigravityStreamJson => {
                super::antigravity::transcript::parse_antigravity_events_full(path)
            }
            TranscriptParser::ClaudeStreamJson => {
                super::claude_code::stream_json::parse_claude_stream_json_full(path)
            }
            TranscriptParser::ClineJson => super::cline::transcript::parse_cline_events_full(path),
            Self::CodexAppServer => super::codex::app_capture::summary(path),
            TranscriptParser::CodexItems => super::codex::transcript::parse_codex_events_full(path),
            TranscriptParser::OpencodeEvents => {
                super::opencode::transcript::parse_opencode_events_full(path)
            }
        }
    }

    pub(crate) fn observation_support(self) -> ObservationSupport {
        match self {
            Self::ClaudeStreamJson => super::claude_code::observations::support(),
            Self::CodexAppServer => super::codex::app_capture::support(),
            _ => ObservationSupport::default(),
        }
    }

    pub(crate) fn read_observations(
        self,
        input: &PositionedInput,
        round: u32,
    ) -> RoundObservations {
        match self {
            Self::ClaudeStreamJson => {
                super::claude_code::observations::primary_positions(input, round)
            }
            Self::CodexAppServer => super::codex::app_capture::read(input, round),
            _ => RoundObservations::default(),
        }
    }

    /// Whether this reader can identify tool calls the harness refused to run.
    /// Refusals are encoded differently by every CLI, so detection is opt-in per
    /// reader; the rest report none rather than guessing from result text.
    pub(crate) fn surfaces_permission_denials(self) -> bool {
        matches!(
            self,
            TranscriptParser::AntigravityStreamJson
                | TranscriptParser::ClaudeStreamJson
                | TranscriptParser::ClineJson
                | Self::CodexAppServer
                | TranscriptParser::CodexItems
                | TranscriptParser::OpencodeEvents
        )
    }

    /// Parse refused tool calls associated with the captured events path. A
    /// reader may correlate sibling captures. Empty for readers that don't
    /// surface denials — see
    /// [`surfaces_permission_denials`](Self::surfaces_permission_denials).
    pub(crate) fn parse_permission_denials(self, path: &Path) -> io::Result<Vec<PermissionDenial>> {
        match self {
            TranscriptParser::AntigravityStreamJson => {
                super::antigravity::transcript::parse_antigravity_permission_denials(path)
            }
            TranscriptParser::ClaudeStreamJson => {
                super::claude_code::stream_json::parse_claude_permission_denials(path)
            }
            TranscriptParser::ClineJson => {
                super::cline::transcript::parse_cline_permission_denials(path)
            }
            Self::CodexAppServer => super::codex::app_capture::denials(path),
            TranscriptParser::CodexItems => {
                super::codex::transcript::parse_codex_permission_denials(path)
            }
            TranscriptParser::OpencodeEvents => {
                super::opencode::transcript::parse_opencode_permission_denials(path)
            }
        }
    }

    /// Whether this parser's event stream has legacy support for the session's
    /// discoverable skills and loaded plugins. New descriptors should prefer
    /// the generic `transcript.extract.session_surface` mapping.
    pub(crate) fn surfaces_session_surface(self) -> bool {
        matches!(self, TranscriptParser::ClaudeStreamJson)
    }

    /// Parse the session's skill/plugin surface. `None` for parsers whose streams
    /// carry no roster — see
    /// [`surfaces_session_surface`](Self::surfaces_session_surface).
    pub(crate) fn parse_session_surface(
        self,
        path: &Path,
    ) -> io::Result<Option<super::SessionSurface>> {
        match self {
            TranscriptParser::ClaudeStreamJson => {
                super::claude_code::stream_json::parse_claude_session_surface(path)
            }
            TranscriptParser::AntigravityStreamJson
            | TranscriptParser::ClineJson
            | Self::CodexAppServer
            | TranscriptParser::CodexItems
            | TranscriptParser::OpencodeEvents => Ok(None),
        }
    }

    /// Parse the MCP servers the session showed. Empty for parsers whose streams
    /// announce none. Always a lower bound: an empty result never shows that no
    /// server loaded.
    pub(crate) fn parse_mcp_servers(self, path: &Path) -> io::Result<Vec<super::McpServer>> {
        match self {
            TranscriptParser::ClaudeStreamJson => {
                super::claude_code::stream_json::parse_claude_mcp_servers(path)
            }
            TranscriptParser::AntigravityStreamJson
            | TranscriptParser::ClineJson
            | Self::CodexAppServer
            | TranscriptParser::CodexItems
            | TranscriptParser::OpencodeEvents => Ok(Vec::new()),
        }
    }
}

/// Staged-slug generators, for harnesses whose naming rules need
/// sanitization/truncation beyond a format string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SlugCapability {
    /// OpenCode's lowercase-alphanumeric-single-hyphen names, length-capped.
    Opencode,
}

impl SlugCapability {
    pub(crate) fn staged_slug(self, prefix: &str, skill_name: &str) -> String {
        match self {
            SlugCapability::Opencode => super::opencode::opencode_slug(prefix, skill_name),
        }
    }
}

/// Shadow preflights: detect live skills that shadow a logical staged skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShadowPreflight {
    /// Antigravity project `.agents`/`.agent`/`_agents`/`_agent` + global
    /// `~/.gemini/config` / `~/.agents` skill & plugin scan.
    AntigravitySkills,
    /// Claude Code plugin/skill scan rooted at the user config dir.
    ClaudePlugins,
    /// Cline global `$CLINE_DIR/skills` + cross-harness `~/.agents/skills` scan.
    ClineSkills,
    /// Codex repo/user/admin/plugin skill scan.
    CodexSkills,
    /// OpenCode project/global `.opencode`/`.claude`/`.agents` skill scan.
    OpencodeSkills,
}

impl ShadowPreflight {
    /// Scan this target using discovery state shared across the preparation.
    pub(crate) fn detect_with_state(
        self,
        scan_root: &Path,
        staged_skill_names: &[&str],
        state: &mut ShadowPreflightState,
    ) -> Option<PluginShadowReport> {
        match self {
            ShadowPreflight::AntigravitySkills => {
                super::antigravity::skill_shadow::shadow_preflight(scan_root, staged_skill_names)
            }
            ShadowPreflight::ClaudePlugins => super::claude_code::plugin_shadow::shadow_preflight(
                &super::claude_code::plugin_shadow::config_dir_from_env(),
                scan_root,
                staged_skill_names,
            ),
            ShadowPreflight::ClineSkills => {
                super::cline::skill_shadow::shadow_preflight(scan_root, staged_skill_names)
            }
            ShadowPreflight::CodexSkills => Some(
                state
                    .codex_inventory
                    .get_or_insert_with(CodexInventory::collect)
                    .detect(scan_root, staged_skill_names),
            ),
            ShadowPreflight::OpencodeSkills => {
                super::opencode::skill_shadow::shadow_preflight(scan_root, staged_skill_names)
            }
        }
    }

    /// Resolve duplicate runtime ids using the harness's declared preflight
    /// capability. Report grouping and severity remain harness-neutral.
    pub(crate) fn resolve(self, scan_root: &Path, sources: &mut [ShadowSource]) {
        match self {
            ShadowPreflight::AntigravitySkills => {
                super::antigravity::skill_shadow::resolve_sources(sources)
            }
            ShadowPreflight::ClaudePlugins => super::skill_shadow::resolve_by_precedence(sources),
            ShadowPreflight::ClineSkills => super::skill_shadow::resolve_as_coexisting(sources),
            ShadowPreflight::CodexSkills => super::skill_shadow::resolve_as_coexisting(sources),
            ShadowPreflight::OpencodeSkills => {
                super::opencode::skill_shadow::resolve_sources(scan_root, sources)
            }
        }
    }
}
