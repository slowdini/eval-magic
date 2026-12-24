//! Narrow trust to the generated PreToolUse hook, then verify the loaded thread
//! before sending it any user content. Pinned to Codex app-server 0.177.4.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const SOURCE: &str = "/<session-flags>/config.toml";
const KEY: &str = "/<session-flags>/config.toml:pre_tool_use:0:0";

/// A hook discovered for this cwd before thread/start or thread/resume.
/// The app server supplies its digest. Only the runner supplies its definition.
pub(super) struct ScopedHook<'a> {
    cwd: &'a Path,
    entry: Value,
    digest: String,
}

impl<'a> ScopedHook<'a> {
    pub(super) fn discover(cwd: &'a Path, entry: Value, list: &Value) -> Result<Self> {
        let hook = verify(cwd, &entry, list)?;
        ensure!(
            matches!(hook["trustStatus"].as_str(), Some("untrusted" | "trusted")),
            "unexpected Codex session hook trust status"
        );
        let digest = hook["currentHash"]
            .as_str()
            .filter(|hash| {
                hash.strip_prefix("sha256:").is_some_and(|hex| {
                    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
                })
            })
            .context("invalid Codex session hook digest")?;
        Ok(Self {
            cwd,
            entry,
            digest: digest.to_owned(),
        })
    }

    /// Thread-local configuration only. Copy neither operator nor project hooks.
    pub(super) fn config(&self) -> Value {
        json!({
            "PreToolUse":[self.entry],
            "state":{(KEY):{"trusted_hash":self.digest}}
        })
    }

    pub(super) fn verify_loaded(&self, list: &Value) -> Result<()> {
        let hook = verify(self.cwd, &self.entry, list)?;
        ensure!(
            hook["currentHash"] == self.digest && hook["trustStatus"] == "trusted",
            "Codex loaded a changed or untrusted session hook"
        );
        Ok(())
    }
}

fn verify<'a>(cwd: &Path, entry: &Value, list: &'a Value) -> Result<&'a Value> {
    let Some([result]) = list["data"].as_array().map(Vec::as_slice) else {
        anyhow::bail!("expected exactly one hooks/list result for the Codex task");
    };
    ensure!(
        result["cwd"].as_str().map(Path::new) == Some(cwd)
            && result["errors"].as_array().is_some_and(Vec::is_empty),
        "Codex hook discovery failed or returned another task"
    );
    // Unrelated hooks can change displayOrder. The session config key and the
    // exact handler must still be unique, even when the project is trusted.
    let mut candidates = result["hooks"]
        .as_array()
        .context("missing Codex hooks")?
        .iter()
        .filter(|hook| {
            hook["key"] == KEY
                || hook["command"].as_str().is_some_and(|command| {
                    crate::sandbox::literal_words(command)
                        .iter()
                        .any(|word| word == "guard-codex")
                })
        });
    let hook = candidates
        .next()
        .context("missing Codex session guard hook")?;
    ensure!(candidates.next().is_none(), "conflicting Codex guard hooks");
    let expected = &entry["hooks"][0];
    ensure!(
        hook["key"] == KEY
            && hook["source"] == "sessionFlags"
            && hook["sourcePath"] == SOURCE
            && hook["eventName"] == "preToolUse"
            && hook["handlerType"] == expected["type"]
            && hook["matcher"] == entry["matcher"]
            && hook["command"] == expected["command"]
            && hook["timeoutSec"] == expected["timeout"]
            && hook["statusMessage"] == expected["statusMessage"]
            && hook["enabled"] == true
            && hook["async"] == false
            && hook["isManaged"] == false
            && hook["pluginId"].is_null()
            && hook["environmentId"].is_null()
            && hook["additionalContextLimit"].is_null(),
        "Codex session guard hook is disabled or differs from the generated definition"
    );
    Ok(hook)
}

#[cfg(test)]
pub(super) const TEST_HASH: &str =
    "sha256:cc47fbd0049861a7f82954289437c39c9a0c132b1a975362d71ced4b5c98f36e";

#[cfg(test)]
// hooks/list from Codex 0.177.4, with disposable paths and hash.
pub(super) fn test_listing(root: &Path, entry: &Value, trust: &str) -> Value {
    json!({"data":[{"cwd":root,"hooks":[{
        "key":"/<session-flags>/config.toml:pre_tool_use:0:0",
        "eventName":"preToolUse","handlerType":"command",
        "command":entry["hooks"][0]["command"],"async":false,
        "matcher":"^Bash$|^apply_patch$|^Edit$|^Write$",
        "timeoutSec":30,"statusMessage":"Checking eval write boundary",
        "additionalContextLimit":null,"sourcePath":"/<session-flags>/config.toml",
        "source":"sessionFlags","pluginId":null,"environmentId":null,
        "displayOrder":0,"enabled":true,"isManaged":false,
        "currentHash":TEST_HASH,"trustStatus":trust
    }],"warnings":[],"errors":[]}]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::codex::guard;

    const ROOT: &str = "/tmp/my task";

    fn entry() -> Value {
        guard::hook_entry(Path::new(ROOT), Path::new("/bin/eval-magic")).unwrap()
    }

    fn listing(trust: &str) -> Value {
        test_listing(Path::new(ROOT), &entry(), trust)
    }

    fn discover(list: &Value) -> anyhow::Result<ScopedHook<'static>> {
        ScopedHook::discover(Path::new(ROOT), entry(), list)
    }

    #[test]
    fn only_the_generated_session_hook_receives_thread_scoped_trust() {
        let mut list = listing("untrusted");
        let hooks = list["data"][0]["hooks"].as_array_mut().unwrap();
        hooks[0]["displayOrder"] = 1.into();
        hooks.insert(
            0,
            json!({"source":"user","command":"/tmp/guard-codex-example/other","key":"user-key"}),
        );
        let scoped = discover(&list).unwrap();
        assert_eq!(
            scoped.config(),
            json!({
                "state":{"/<session-flags>/config.toml:pre_tool_use:0:0":{"trusted_hash":TEST_HASH}},
                "PreToolUse":[entry()]
            })
        );
        assert!(scoped.verify_loaded(&list).is_err());
        list["data"][0]["hooks"][1]["trustStatus"] = "trusted".into();
        scoped.verify_loaded(&list).unwrap();
        list["data"][0]["hooks"][1]["currentHash"] = TEST_HASH.replace('7', "6").into();
        assert!(scoped.verify_loaded(&list).is_err());
    }

    #[test]
    fn discovery_and_loaded_thread_reject_changed_or_disabled_handlers() {
        let scoped = discover(&listing("untrusted")).unwrap();
        for (field, wrong) in [
            ("source", json!("project")),
            ("sourcePath", json!("/other/config.toml")),
            (
                "key",
                json!("/<session-flags>/config.toml:pre_tool_use:1:0"),
            ),
            ("enabled", json!(false)),
            ("isManaged", json!(true)),
            ("async", json!(true)),
            ("eventName", json!("postToolUse")),
            ("handlerType", json!("prompt")),
            ("matcher", json!("Bash")),
            ("command", json!("eval-magic guard-codex different")),
            ("timeoutSec", json!(60)),
            ("statusMessage", json!(null)),
            ("additionalContextLimit", json!(10)),
            ("pluginId", json!("other")),
            ("environmentId", json!("remote")),
            ("currentHash", json!("sha256:bad")),
            ("trustStatus", json!("modified")),
        ] {
            let mut list = listing("trusted");
            list["data"][0]["hooks"][0][field] = wrong;
            assert!(discover(&list).is_err(), "{field}");
            assert!(scoped.verify_loaded(&list).is_err(), "{field}");
        }
    }

    #[test]
    fn incomplete_or_conflicting_listings_do_not_authorize_a_guarded_prompt() {
        let scoped = discover(&listing("untrusted")).unwrap();
        let mut duplicate = listing("trusted");
        let hooks = duplicate["data"][0]["hooks"].as_array_mut().unwrap();
        let mut project = hooks[0].clone();
        project["source"] = "project".into();
        project["key"] = "project-key".into();
        project["command"] = "eval-magic guard-codex /other".into();
        hooks.push(project);
        let mut wrong_root = listing("trusted");
        wrong_root["data"][0]["cwd"] = "/other".into();
        let mut errors = listing("trusted");
        errors["data"][0]["errors"] = json!(["invalid hooks"]);
        let mut missing = listing("trusted");
        missing["data"][0]["hooks"] = json!([]);
        for list in [duplicate, wrong_root, errors, missing, json!({"data":[]})] {
            assert!(discover(&list).is_err(), "{list}");
            assert!(scoped.verify_loaded(&list).is_err(), "{list}");
        }
    }
}
