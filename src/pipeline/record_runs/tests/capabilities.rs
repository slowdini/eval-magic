use super::*;
use crate::adapters::capture_capabilities::CaptureCapabilities;
use crate::adapters::descriptor::{
    finalize_descriptor, merge_descriptor_value, parse_descriptor_value,
};
use crate::adapters::registry::{HarnessInfo, harness_info};

#[test]
fn launch_differences_use_observed_round_facts() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "feature",
            condition: "with_skill",
        }],
    );
    let task = &paths[0];
    let cell = task.run_record_path.parent().unwrap();
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value = serde_json::from_slice(&fs::read(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["eval_root"] = json!(cell);
    let info = harness_info()
        .find(|info| info.label == "claude-code")
        .unwrap();
    let mut overlay = info.value.clone();
    let guide = include_str!("../../../../docs/guides/byoh.md");
    let example = guide
        .split_once("### Let Claude Code request plan mode")
        .unwrap()
        .1
        .split_once("```toml\n")
        .unwrap()
        .1
        .split_once("\n```")
        .unwrap()
        .0;
    merge_descriptor_value(
        &mut overlay,
        parse_descriptor_value(example, "stdio overlay").unwrap(),
    );
    let protocol = HarnessInfo {
        descriptor: Box::leak(Box::new(
            finalize_descriptor(&overlay, "resolved overlay").unwrap(),
        )),
        ..info
    };
    let stock = CaptureCapabilities::resolve(&info);
    let opted_in = CaptureCapabilities::resolve(&protocol);
    let draft = crate::core::ObservationKind::PlanDraft;
    assert!(
        protocol
            .descriptor
            .observation_support()
            .kinds
            .contains(&draft)
    );
    let mut without_root = protocol.descriptor.clone();
    without_root.plan_mode.as_mut().unwrap().plan_file = None;
    assert!(!without_root.observation_support().kinds.contains(&draft));
    assert!(
        !CaptureCapabilities::resolve_effective(&protocol, &without_root)
            .for_phase(false)
            .signals[&draft]
            .transcript
    );
    let harness = Harness::resolve("claude-code").unwrap();
    let prepare = |dispatch: &mut Value, expected: &CaptureCapabilities| {
        dispatch["capture_capabilities"] = json!(expected);
        fs::write(&dispatch_path, dispatch.to_string()).unwrap();
    };
    let transcript = |tools: Option<Value>, tail: &str| {
        let mut init = json!({"type":"system","subtype":"init","session_id":"session","permissionMode":"default"});
        if let Some(tools) = tools {
            init["tools"] = tools;
        }
        write_transcript_file(
            &task.outputs_dir,
            "claude-events.jsonl",
            format!("{init}\n{tail}\n"),
        );
    };
    let final_text =
        r#"{"type":"result","subtype":"success","result":"Finished","session_id":"session"}"#;
    prepare(&mut dispatch, &stock);
    transcript(Some(json!(["EnterPlanMode"])), final_text);
    let result = record_runs(&iter, 1, harness, true).unwrap();
    assert!(result.warnings.iter().any(|warning| warning ==
        "feature/with_skill round 1 initial: EnterPlanMode expected absent, observed offered (init line 1)"), "{:?}", result.warnings);

    prepare(&mut dispatch, &opted_in);
    for tools in [None, Some(json!([null])), Some(json!(["EnterPlanMode"]))] {
        transcript(tools, final_text);
        let result = record_runs(&iter, 1, harness, true).unwrap();
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    }

    transcript(
        Some(json!(["ExitPlanMode", null, "private-tool"])),
        final_text,
    );
    let result = record_runs(&iter, 1, harness, true).unwrap();
    assert!(
        result
            .warnings
            .iter()
            .any(|warning| warning.contains("ExitPlanMode expected absent, observed offered")),
        "{:?}",
        result.warnings
    );
    assert!(
        result
            .warnings
            .iter()
            .all(|warning| !warning.contains("EnterPlanMode") && !warning.contains("private-tool"))
    );

    let completion_path = task.outputs_dir.join("conversation.json");
    fs::write(
        &completion_path,
        json!({
            "status": "completed", "delivered_followups": 1,
            "events": [
                {"type":"user_message","ordinal":0,"round":1,"text":"Plan this","mode":"plan"},
                {"type":"user_message","ordinal":1,"round":2,"text":"Implement it","mode":"act"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    transcript(Some(json!(["EnterPlanMode"])), final_text);
    write_transcript_file(
        &task.outputs_dir.join("turn-2"),
        "claude-events.jsonl",
        format!(
            "{{\"type\":\"system\",\"subtype\":\"init\",\"permissionMode\":\"plan\",\"tools\":[]}}\n{final_text}\n"
        ),
    );
    let resumed = record_runs(&iter, 1, harness, true).unwrap();
    assert_eq!(
        resumed.warnings,
        [
            "feature/with_skill round 1 initial: initial_mode expected plan, observed act (transcript line 1)",
            "feature/with_skill round 2 resume: initial_mode expected act, observed plan (transcript line 1)",
        ]
    );
    let recorded = read_run(&iter, "feature", "with_skill");
    let rounds = recorded.observations.as_ref().unwrap().rounds.as_slice();
    assert_eq!(
        rounds[0].switch_control,
        Some(crate::core::SwitchControl::Agent)
    );
    assert_eq!(
        rounds[1].switch_control,
        Some(crate::core::SwitchControl::Unknown)
    );
    let judge = crate::pipeline::grade::evidence::write_judge_run_record(&recorded, cell).unwrap();
    assert!(
        !fs::read_to_string(judge)
            .unwrap()
            .contains("capability_differences")
    );

    let turn = task.outputs_dir.join("turn-1");
    let opening: ConversationEvent = serde_json::from_value(json!({
        "type":"user_message","ordinal":0,"round":1,"text":"Plan this","mode":"plan"
    }))
    .unwrap();
    let mut attempt = CaptureAttempt::start(
        cell,
        CaptureTask::new("feature", "with_skill", None),
        "retry".into(),
        "claude-events.jsonl".into(),
    )
    .unwrap();
    let marker = "Tool permission request failed: AbortError: Stream closed";
    attempt
        .enter(
            cell,
            &turn,
            &opening,
            None,
            Some(("claude-stderr.log", marker.as_bytes())),
        )
        .unwrap();
    transcript(Some(json!([])), "{broken tail");
    fs::write(
        turn.join("claude-stderr.log"),
        format!("private stderr\n{marker}\n"),
    )
    .unwrap();
    let result = record_runs(&iter, 1, harness, false).unwrap();
    assert_eq!(result.partial_observations, 1);
    for difference in [
        "EnterPlanMode expected offered, observed missing (init line 1)",
        "initial_mode expected plan, observed act (transcript line 1)",
        "permission request expected none, observed host abort (stderr line 2)",
    ] {
        assert!(
            result
                .warnings
                .iter()
                .any(|warning| warning.ends_with(difference)),
            "{:?}",
            result.warnings
        );
    }
    let partial = fs::read_to_string(cell.join("partial-observations.json")).unwrap();
    assert!(partial.contains("capability_differences") && !partial.contains("private stderr"));
    assert_eq!(
        read_run(&iter, "feature", "with_skill").final_message,
        "Finished"
    );
}

/// An interactive round is compared with the interactive launch, whose roster and MCP server would
/// both be surprises on any other.
#[test]
fn an_interactive_task_is_compared_with_the_interactive_launch() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "feature",
            condition: "with_skill",
        }],
    );
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value = serde_json::from_slice(&fs::read(&dispatch_path).unwrap()).unwrap();
    let info = harness_info()
        .find(|info| info.label == "claude-code")
        .unwrap();
    dispatch["capture_capabilities"] = json!(CaptureCapabilities::resolve(&info));
    let mut ingest = |interaction: Option<Value>, tools: Value| {
        dispatch["tasks"][0]["interaction"] = json!(interaction);
        fs::write(&dispatch_path, dispatch.to_string()).unwrap();
        let init = json!({
            "type": "system", "subtype": "init", "session_id": "session",
            "permissionMode": "bypassPermissions", "tools": tools, "skills": [], "plugins": [],
            "mcp_servers": [{"name": "eval-magic", "status": "connected", "source": "dynamic"}]
        });
        let result = json!({
            "type": "result", "subtype": "success", "result": "Done.", "session_id": "session"
        });
        write_transcript_file(
            &paths[0].outputs_dir,
            "claude-events.jsonl",
            format!("{init}\n{result}\n"),
        );
        record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), true).unwrap()
    };
    let with_host = json!(["AskUserQuestion", "EnterPlanMode", "ExitPlanMode", "Read"]);

    let expected = ingest(Some(json!({})), with_host.clone());
    assert!(expected.warnings.is_empty(), "{:?}", expected.warnings);
    assert_eq!(expected.mcp_server_warning(), None);

    let missing = ingest(Some(json!({})), json!(["EnterPlanMode", "ExitPlanMode"]));
    assert_eq!(
        missing.warnings,
        [
            "feature/with_skill round 1 initial: AskUserQuestion expected offered, observed \
          missing (init line 1)"
        ]
    );

    let one_shot = ingest(None, with_host);
    assert!(
        one_shot.warnings[0].contains("EnterPlanMode expected absent"),
        "{:?}",
        one_shot.warnings
    );
    assert!(one_shot.mcp_server_warning().is_some());
}
