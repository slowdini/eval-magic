use super::*;

fn guarded_server(round: u32) -> Server {
    let mut server = Server::new(round);
    let policy = GuardPolicyConfig::default();
    guard::stage_marker(&server.config.cwd, None, &policy).unwrap();
    server.config.guard_policy = Some(policy);
    server.script[2][0]["id"] = 3.into();
    server.script[3][1]["id"] = 5.into();
    let root = &server.config.cwd;
    let entry = guard::hook_entry(root, &std::env::current_exe().unwrap()).unwrap();
    for (index, trust) in [(2, "untrusted"), (4, "trusted")] {
        let listing = hooks::test_listing(root, &entry, trust);
        server
            .script
            .insert(index, vec![json!({"id":index,"result":listing})]);
    }
    server
}

#[test]
fn guarded_start_and_resume_check_the_loaded_thread_before_sending_a_prompt() {
    for round in [1, 2] {
        let mut server = guarded_server(round);
        let command = server.config.server_command().unwrap();
        let entry =
            guard::hook_entry(&server.config.cwd, &std::env::current_exe().unwrap()).unwrap();
        let setting = guard::hook_setting(&entry).unwrap();
        assert!(
            command
                .get_args()
                .eq(["-c", &setting, "app-server", "--stdio"])
        );
        server.replay().unwrap();
        let requests = server.requests();
        assert_eq!(
            requests[2],
            json!({"id":2,"method":"hooks/list","params":{"cwds":[server.config.cwd]}})
        );
        assert_eq!(
            requests[3]["method"],
            if round == 1 {
                "thread/start"
            } else {
                "thread/resume"
            }
        );
        assert_eq!(requests[3]["params"]["sandbox"], "workspace-write");
        let cwd = server.config.cwd.to_str().unwrap();
        let key = "/<session-flags>/config.toml:pre_tool_use:0:0";
        assert_eq!(
            requests[3]["params"]["config"],
            json!({
                "projects":{(cwd):{"trust_level":"untrusted"}},
                "hooks":{
                    "state":{(key):{"trusted_hash":hooks::TEST_HASH}},
                    "PreToolUse":[entry]
                }
            })
        );
        assert_eq!(
            requests[4],
            json!({"id":4,"method":"hooks/list","params":{"threadId":"thread"}})
        );
        assert_eq!(requests[5]["method"], "turn/start");
    }
}

#[test]
fn unverified_guard_aborts_before_trust_or_prompt() {
    for round in [1, 2] {
        for index in [2, 4] {
            let mut server = guarded_server(round);
            server.script[index][0]["result"]["data"][0]["hooks"][0]["enabled"] = false.into();
            server.script.truncate(index + 1);
            let err = server.replay().unwrap_err();
            assert!(err.to_string().contains("hook"), "{err}");
            let requests = server.requests();
            assert_eq!(requests.len(), index + 1);
            assert_eq!(requests.last().unwrap()["method"], "hooks/list");
            assert!(server.output.is_empty());
        }
    }
}

#[test]
fn unguarded_launch_keeps_the_plain_command_and_guarded_launch_requires_a_marker() {
    let mut server = Server::new(2);
    let command = server.config.server_command().unwrap();
    assert!(command.get_args().eq(["app-server", "--stdio"]));
    server.config.guard_policy = Some(GuardPolicyConfig::default());
    let err = server.replay().unwrap_err();
    assert!(err.to_string().contains("guard marker"), "{err}");
    assert!(!server.dir.path().join("requests").exists());
}
