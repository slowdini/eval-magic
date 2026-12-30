//! One profile for frozen exec launches and the private app-server driver.
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(super) const NAME: &str = "eval-magic-git";

pub(super) fn filesystem(root: &Path) -> Result<toml::Table> {
    // Keep runner configuration and measurement refs read-only inside the
    // writable Git directory. All names are literal absolute task paths.
    let git = root.join(".git");
    let mut files = toml::Table::new();
    let mut rule = |path: &Path, access: &str| -> anyhow::Result<()> {
        let name = path
            .to_str()
            .context("Codex permissions require UTF-8 paths")?;
        ensure!(
            !name.contains(['*', '?', '[', ']']),
            "Codex Git permission paths cannot contain glob characters"
        );
        files.insert(name.to_string(), access.into());
        Ok(())
    };
    rule(&git, "write")?;
    for path in [
        "config",
        "config.worktree",
        "commondir",
        "hooks",
        "eval-magic-disabled-hooks",
        "objects/info",
        "refs/eval-magic",
        "packed-refs",
        "info",
    ] {
        rule(&git.join(path), "read")?;
    }
    for path in [".agents", ".codex", ".aws"] {
        rule(&root.join(path), "read")?;
    }

    Ok(files)
}

pub(crate) fn settings(root: &Path) -> Result<Vec<String>> {
    let files = filesystem(root)?;
    Ok(vec![
        r#"approval_policy="never""#.to_owned(),
        format!(r#"default_permissions="{NAME}""#),
        format!(r#"permissions.{NAME}.extends=":workspace""#),
        format!("permissions.{NAME}.network.enabled=false"),
        format!(
            "permissions.{NAME}.filesystem={}",
            toml::Value::Table(files)
        ),
    ])
}

// The legacy sandbox summary loses nested read restrictions. Check the
// declared rules separately, including any overrides inherited from config.
pub(super) fn verify_config(root: &Path, list: &Value, config: &Value) -> Result<()> {
    let mut profiles = list["data"]
        .as_array()
        .context("missing Codex permission profiles")?
        .iter()
        .filter(|row| row["id"] == NAME);
    ensure!(
        profiles.next().is_some_and(|row| row["allowed"] == true) && profiles.next().is_none(),
        "Codex private Git profile unavailable or disallowed"
    );
    let profile = &config["config"]["permissions"][NAME];
    let mut rules = profile["filesystem"].clone();
    if let Some(table) = rules.as_object_mut()
        && table.get("glob_scan_max_depth") == Some(&Value::Null)
    {
        table.remove("glob_scan_max_depth");
    }
    ensure!(
        profile["extends"] == ":workspace"
            && profile["network"]["enabled"] == false
            && rules == json!(filesystem(root)?),
        "Codex private Git permission rules differ from the runner profile"
    );
    Ok(())
}

pub(super) fn verify_thread(root: &Path, result: &Value) -> Result<()> {
    let sandbox = &result["sandbox"];
    ensure!(
        result["activePermissionProfile"] == json!({"id": NAME, "extends": ":workspace"})
            && result["runtimeWorkspaceRoots"] == json!([root])
            && result["approvalPolicy"] == "never"
            && sandbox["type"] == "workspaceWrite"
            && sandbox["networkAccess"] == false
            && sandbox["writableRoots"] == json!([root.join(".git")]),
        "unexpected Codex private Git profile, sandbox or approval policy"
    );
    Ok(())
}

// Validate the runner-generated first event, never a later server message.
// The capture attempt and session checks in record-runs still apply.
pub(crate) fn verified_header(
    bytes: &[u8],
    root: &str,
    attempt: &str,
    round: u32,
    session: Option<&str>,
) -> bool {
    let Some(event) = bytes
        .split(|&b| b == b'\n')
        .next()
        .and_then(|line| serde_json::from_slice::<Value>(line).ok())
    else {
        return false;
    };
    let params = &event["params"];
    let thread = &params["thread"];
    let receipt = &thread["privateGit"];
    event["method"] == "thread/started"
        && params["attemptId"] == attempt
        && params["round"] == round
        && params["mode"] == "default"
        && thread["cwd"] == root
        && thread["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && session.is_none_or(|expected| id == expected))
        && receipt["profile"] == NAME
        && receipt["hookHash"].as_str().is_some_and(valid_digest)
}

pub(super) fn valid_digest(hash: &str) -> bool {
    hash.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_git_checks_the_verified_first_event_for_this_attempt_and_thread() {
        let mut event = json!({"method":"thread/started","params":{
            "attemptId":"attempt","round":2,"mode":"default",
            "thread":{"id":"t","cwd":"/task","privateGit":{
                "profile":NAME,"hookHash":format!("sha256:{}", "a".repeat(64))
            }}
        }});
        let valid = |bytes: &[u8]| verified_header(bytes, "/task", "attempt", 2, Some("t"));
        assert!(valid(event.to_string().as_bytes()));
        assert!(!valid(format!("{{}}\n{event}").as_bytes()));
        for (field, value) in [
            ("/params/thread/id", json!("another")),
            ("/params/attemptId", json!("prior")),
            ("/params/round", json!(1)),
            ("/params/thread/cwd", json!("/other")),
            ("/params/thread/privateGit/hookHash", json!("invalid")),
            ("/params/thread/privateGit/profile", json!("other")),
        ] {
            let mut other = event.clone();
            *other.pointer_mut(field).unwrap() = value;
            assert!(!valid(other.to_string().as_bytes()), "{field}");
        }
        event["params"]["thread"]["privateGit"] = Value::Null;
        assert!(!valid(event.to_string().as_bytes()));
    }

    #[test]
    fn codex_git_refuses_hidden_restrictions_and_disallowed_or_ambiguous_profiles() {
        let root = Path::new("/tmp/task");
        let profile = json!({"id":NAME,"allowed":true});
        let list = json!({"data":[profile]});
        let mut config = json!({"config":{"permissions":{(NAME):{
            "extends":":workspace","network":{"enabled":false},"filesystem":filesystem(root).unwrap()
        }}}});
        config["config"]["permissions"][NAME]["filesystem"]["glob_scan_max_depth"] = Value::Null;
        verify_config(root, &list, &config).unwrap();
        for other in [
            json!({"data":[]}),
            json!({"data":[profile,profile]}),
            json!({"data":[{"id":NAME,"allowed":false}]}),
        ] {
            assert!(verify_config(root, &other, &config).is_err());
        }
        for path in ["/tmp/task/.git/refs/heads", "/tmp/task/.git"] {
            let mut changed = config.clone();
            changed["config"]["permissions"][NAME]["filesystem"][path] = "read".into();
            assert!(verify_config(root, &list, &changed).is_err());
        }
    }

    #[test]
    fn codex_git_requires_the_exact_thread_policy() {
        let root = Path::new("/tmp/task");
        let thread = json!({
            "activePermissionProfile":{"id":NAME,"extends":":workspace"},
            "runtimeWorkspaceRoots":[root],"approvalPolicy":"never",
            "sandbox":{"type":"workspaceWrite","networkAccess":false,"writableRoots":[root.join(".git")]}
        });
        verify_thread(root, &thread).unwrap();
        for (key, value) in [
            ("/activePermissionProfile/id", json!("other")),
            ("/activePermissionProfile/extends", json!(":other")),
            ("/runtimeWorkspaceRoots", json!([root, "/other"])),
            ("/approvalPolicy", json!("on-request")),
            ("/sandbox/networkAccess", json!(true)),
            ("/sandbox/writableRoots", json!([])),
            (
                "/sandbox/writableRoots",
                json!([root.join(".git"), "/other"]),
            ),
        ] {
            let mut changed = thread.clone();
            *changed.pointer_mut(key).unwrap() = value;
            assert!(verify_thread(root, &changed).is_err(), "{key}");
        }
    }
}
