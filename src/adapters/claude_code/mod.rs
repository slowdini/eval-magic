//! Claude Code harness support — the default harness.
//!
//! The declarative half of this harness lives in `harnesses/claude-code.toml`
//! (including the write-guard data rendered by the generic engine in
//! [`crate::adapters::guard`]); this module tree keeps only the code-backed
//! capabilities the descriptor references: `claude -p` stream-json transcript
//! parsing ([`stream_json`] + [`transcript`]) and plugin-shadow detection
//! ([`plugin_shadow`]). [`permission_host`] is the MCP server behind the hidden
//! `permission-host` command, which no descriptor references.

pub(crate) mod observations;
pub(crate) mod permission_host;
pub mod plugin_shadow;
pub(crate) mod skill_load;
pub mod stream_json;
pub mod transcript;

#[cfg(test)]
mod tests {
    use crate::adapters::adapter_for;
    use crate::core::Harness;

    #[test]
    fn claude_adapter_advertises_cli_events_file_and_model_flag() {
        let a = adapter_for(Harness::resolve("claude-code").unwrap());
        assert_eq!(
            a.cli_events_filename().as_deref(),
            Some("claude-events.jsonl")
        );
        assert_eq!(a.cli_model_flag().as_deref(), Some("--model"));
    }

    #[test]
    fn claude_parse_cli_events_full_reads_stream_json_result_event() {
        use serde_json::json;
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("claude-events.jsonl");
        // No per-line timestamps; the result event is the only source of duration.
        let lines = [
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 5637, "usage": {"input_tokens": 1, "output_tokens": 2, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}),
        ];
        let body = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, format!("{body}\n")).unwrap();

        let a = adapter_for(Harness::resolve("claude-code").unwrap());
        let summary = a.parse_cli_events_full(&path).unwrap();
        assert_eq!(summary.final_text, Some("Done".into()));
        assert_eq!(summary.duration_ms, Some(5637));
        assert_eq!(summary.tool_invocations.len(), 1);
        assert_eq!(summary.tool_invocations[0].name, "Bash");
    }

    #[test]
    fn claude_parse_permission_denials_reads_the_result_events_refusals() {
        use serde_json::json;
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("claude-events.jsonl");
        let lines = [
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "This command requires approval", "is_error": true}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12,
                "permission_denials": [{"tool_name": "Bash", "tool_use_id": "toolu_1", "tool_input": {"command": "bun run repro.ts"}}]}),
        ];
        let body = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, format!("{body}\n")).unwrap();

        let a = adapter_for(Harness::resolve("claude-code").unwrap());
        let denials = a.parse_permission_denials(&path).unwrap();
        assert_eq!(denials.len(), 1);
        assert_eq!(denials[0].tool, "Bash");
        assert_eq!(
            denials[0].reason.as_deref(),
            Some("This command requires approval")
        );
    }
    #[test]
    fn claude_denial_preserves_call_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude-events.jsonl");
        std::fs::write(
            &path,
            r#"{"type":"result","permission_denials":[
          {"tool_name":"Edit","tool_use_id":"write-1","tool_input":{"new_string":"private body"}},
          {"tool_name":"Edit","tool_use_id":" ","tool_input":{"new_string":"private body"}},
          {"tool_name":"Edit","tool_use_id":17}
        ]}"#
            .replace('\n', "")
                + "\n",
        )
        .unwrap();
        let a = adapter_for(Harness::resolve("claude-code").unwrap());
        let denials = serde_json::to_value(a.parse_permission_denials(&path).unwrap()).unwrap();
        assert_eq!(denials[0]["call_id"], "write-1");
        assert!(denials[1].get("call_id").is_none());
        assert!(denials[2].get("call_id").is_none());
        assert_eq!(denials[0]["input_keys"], serde_json::json!(["new_string"]));
        assert!(!denials.to_string().contains("private body"));
    }
}
