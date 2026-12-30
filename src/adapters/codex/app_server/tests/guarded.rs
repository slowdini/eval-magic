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

fn private_server(round: u32) -> Server {
    use crate::adapters::codex::checkout;
    use crate::core::IsolatedGit;
    use crate::pipeline::diff_scope::tests::{baselined_repo, git_out};

    let mut server = guarded_server(round);
    let root = &server.config.cwd;
    baselined_repo(root);
    let hooks = root.join(".git/eval-magic-disabled-hooks");
    fs::create_dir(&hooks).unwrap();
    git_out(
        &IsolatedGit::new().unwrap(),
        root,
        &[
            "config",
            "--local",
            "core.hooksPath",
            hooks.to_str().unwrap(),
        ],
    );
    let frozen = checkout::prepare(root).unwrap().freeze(root).unwrap();
    server.config.private_git = frozen.app_server().cloned();
    let profile = git_profile::NAME;
    let rules = git_profile::filesystem(root).unwrap();
    let mut config = json!({"config":{"permissions":{(profile):{
        "extends":":workspace","network":{"enabled":false},"filesystem":rules
    }}}});
    config["config"]["permissions"][profile]["filesystem"]["glob_scan_max_depth"] = Value::Null;
    let reply = &mut server.script[3][0]["result"];
    reply["activePermissionProfile"] = json!({"id":profile,"extends":":workspace"});
    reply["runtimeWorkspaceRoots"] = json!([root]);
    reply["sandbox"]["writableRoots"] = json!([root.join(".git")]);
    for message in server.script[2..].iter_mut().flatten() {
        if let Some(id) = message["id"].as_u64() {
            message["id"] = (id + 2).into();
        }
    }
    server.script.insert(
        2,
        vec![json!({"id":2,"result":{"data":[{"id":profile,"allowed":true}]}})],
    );
    server
        .script
        .insert(3, vec![json!({"id":3,"result":config})]);
    server
}

#[test]
fn private_git_starts_and_resumes_only_after_verifying_the_actual_profile_and_hook() {
    for round in [1, 2] {
        let mut server = private_server(round);
        let args = server.config.server_command().unwrap();
        assert!(args.get_args().any(|arg| arg == "--strict-config"));
        assert!(
            !args
                .get_args()
                .any(|arg| arg == "--dangerously-bypass-hook-trust")
        );
        server.replay().unwrap();
        let requests = server.requests();
        assert_eq!(requests[2]["method"], "permissionProfile/list");
        assert_eq!(requests[3]["method"], "config/read");
        assert_eq!(requests[4]["method"], "hooks/list");
        assert_eq!(
            requests[5]["method"],
            if round == 1 {
                "thread/start"
            } else {
                "thread/resume"
            }
        );
        assert_eq!(requests[5]["params"]["permissions"], git_profile::NAME);
        assert!(requests[5]["params"].get("sandbox").is_none());
        assert_eq!(requests[6]["method"], "hooks/list");
        assert_eq!(requests[7]["method"], "turn/start");
        assert!(git_profile::verified_header(
            &server.output,
            server.config.cwd.to_str().unwrap(),
            "attempt",
            round,
            server.config.session_id.as_deref()
        ));
    }
}

#[test]
fn private_git_refuses_to_send_content_if_startup_changed_the_profile_hook_or_checkout() {
    for failure in ["profile", "hook", "checkout"] {
        let mut server = private_server(2);
        match failure {
            "profile" => server.script[5][0]["result"]["sandbox"]["writableRoots"] = json!([]),
            "hook" => {
                server.script[6][0]["result"]["data"][0]["hooks"][0]["enabled"] = false.into()
            }
            _ => fs::write(server.config.cwd.join(".git/commondir"), "changed").unwrap(),
        }
        server
            .script
            .truncate(if failure == "profile" { 6 } else { 7 });
        let err = server.replay().unwrap_err();
        assert!(err.to_string().contains(failure), "{err:#}");
        assert!(server.output.is_empty());
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request["method"] != "turn/start")
        );
    }
}
