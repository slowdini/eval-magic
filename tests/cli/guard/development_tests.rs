use super::*;

#[test]
fn guard_allows_configured_development_tools_from_the_environment() {
    let tmp = TempDir::new().unwrap();
    let workspace = tmp.path().join(".eval-magic");
    fs::create_dir_all(&workspace).unwrap();
    let marker = write_armed_marker(tmp.path(), &workspace);
    let mut marker_value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&marker).unwrap()).unwrap();
    marker_value["guardPolicy"] = serde_json::json!({
        "allow_tools": ["npm", "pip", "cargo", "sed"]
    });
    fs::write(&marker, serde_json::to_string(&marker_value).unwrap()).unwrap();

    for command in [
        "npm install",
        "pip install -r requirements.txt",
        "cargo build",
        "npm test",
        "sed -i 's/old/new/' src/lib.rs",
    ] {
        skill_eval()
            .arg("guard")
            .arg(&marker)
            .write_stdin(
                serde_json::json!({
                    "tool_name": "Bash",
                    "cwd": workspace,
                    "tool_input": { "command": command },
                })
                .to_string(),
            )
            .assert()
            .success()
            .stdout("");
    }
}

#[test]
fn guard_allows_in_env_sed_in_place_without_an_allowance_but_denies_outside_targets() {
    let tmp = TempDir::new().unwrap();
    let workspace = tmp.path().join(".eval-magic");
    fs::create_dir_all(&workspace).unwrap();
    let marker = write_armed_marker(tmp.path(), &workspace);

    let run = |command: &str| {
        skill_eval()
            .arg("guard")
            .arg(&marker)
            .write_stdin(
                serde_json::json!({
                    "tool_name": "Bash",
                    "cwd": workspace,
                    "tool_input": { "command": command },
                })
                .to_string(),
            )
            .assert()
            .success()
    };

    run("sed -i 's/old/new/' src/lib.rs").stdout("");
    run("sed -n '1,5p' src/lib.rs").stdout("");
    run("sed -i 's/old/new/' /outside/lib.rs").stdout(contains(r#""permissionDecision":"deny""#));
}

/// The hook reads the commands inside an unquoted group or substitution and
/// unwraps `-lc` shell wrappers, instead of waving them through.
#[test]
fn guard_reads_commands_inside_groups_substitutions_and_login_shell_wrappers() {
    let tmp = TempDir::new().unwrap();
    let workspace = tmp.path().join(".eval-magic");
    fs::create_dir_all(&workspace).unwrap();
    let marker = write_armed_marker(tmp.path(), &workspace);

    let run = |command: &str| {
        skill_eval()
            .arg("guard")
            .arg(&marker)
            .write_stdin(
                serde_json::json!({
                    "tool_name": "Bash",
                    "cwd": workspace,
                    "tool_input": { "command": command },
                })
                .to_string(),
            )
            .assert()
            .success()
    };

    run("(git diff > tmp/x.patch)").stdout("");
    run("git status --short > tmp/before.txt 2>/dev/null || (mkdir -p tmp && git status --short > tmp/before.txt)")
        .stdout("");
    for command in [
        "(echo hi > /etc/x)",
        "(git push origin x)",
        "echo $(git push origin x)",
        "bash -lc \"git push origin x\"",
    ] {
        run(command).stdout(contains(r#""permissionDecision":"deny""#));
    }
}
