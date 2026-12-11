//! Unit tests for the write-guard engine.

use super::*;
use crate::adapters::descriptor::{EMBEDDED_DESCRIPTORS, HarnessDescriptor, load_descriptor};
use crate::sandbox::guard_is_armed;
use crate::sandbox::install::{iso_millis, teardown_guard};
use tempfile::TempDir;

struct Case {
    _tmp: TempDir,
    stage_root: PathBuf,
}

fn setup() -> Case {
    let tmp = TempDir::new().unwrap();
    let stage_root = tmp.path().join("stage");
    fs::create_dir_all(&stage_root).unwrap();
    Case {
        _tmp: tmp,
        stage_root,
    }
}

/// Load one embedded descriptor by label — engine tests run against the
/// real shipped guard data, not fixtures.
fn descriptor(label: &str) -> HarnessDescriptor {
    let (source, toml_src) = EMBEDDED_DESCRIPTORS
        .iter()
        .find(|(path, _)| path.ends_with(&format!("{label}.toml")))
        .unwrap_or_else(|| panic!("no embedded descriptor for {label}"));
    load_descriptor(toml_src, source).unwrap()
}

/// Arm the guard for `label` under `stage_root` via the engine, returning
/// the marker path.
fn install(label: &str, stage_root: &Path) -> PathBuf {
    let d = descriptor(label);
    let skills = resolve_rel(stage_root, d.skills_dir.as_deref().unwrap());
    install_guard(
        d.guard.as_ref().unwrap(),
        &skills,
        stage_root,
        Path::new("/g/eval-magic"),
        None,
        &Default::default(),
        &[],
    )
    .unwrap()
}

fn verdict(label: &str, payload: &str, marker: Option<GuardMarker>) -> Option<String> {
    let d = descriptor(label);
    guard_verdict(d.guard.as_ref().unwrap(), label, payload, marker)
}

fn claude_skills_dir(stage_root: &Path) -> PathBuf {
    stage_root.join(".claude").join("skills")
}

fn settings_path(stage_root: &Path) -> PathBuf {
    stage_root.join(".claude").join("settings.local.json")
}

fn codex_hooks_path(stage_root: &Path) -> PathBuf {
    stage_root.join(".codex").join("hooks.json")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn absolutize(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// A live marker (active, no expiry → unexpired) scoped to one root.
fn marker() -> GuardMarker {
    GuardMarker {
        active: Some(true),
        allowed_roots: Some(vec!["/work/.eval-magic".to_string()]),
        ..Default::default()
    }
}

/// A harness whose plan mode writes its plan outside the env declares that
/// root; the marker allows it beside the env, and nothing else.
#[test]
fn marker_also_allows_the_extra_roots_the_caller_declares() {
    let c = setup();
    let d = descriptor("claude-code");
    let skills = resolve_rel(&c.stage_root, d.skills_dir.as_deref().unwrap());
    install_guard(
        d.guard.as_ref().unwrap(),
        &skills,
        &c.stage_root,
        Path::new("/g/eval-magic"),
        None,
        &Default::default(),
        &[PathBuf::from("/Users/someone/.claude/plans")],
    )
    .unwrap();

    let marker = read_json(&claude_skills_dir(&c.stage_root).join(GUARD_MARKER));
    let roots: Vec<String> = marker["allowedRoots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect();
    let env = absolutize(&c.stage_root).display().to_string();
    assert_eq!(roots, vec![env, "/Users/someone/.claude/plans".to_string()]);
}

#[test]
fn marker_scopes_allowed_roots_to_the_env_only() {
    let c = setup();
    install("claude-code", &c.stage_root);

    let marker = read_json(&claude_skills_dir(&c.stage_root).join(GUARD_MARKER));
    let roots: Vec<String> = marker["allowedRoots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect();

    // The guard boundary is exactly the isolated env (stage_root) — nothing
    // above it, including the host temp directory. The parent workspace tree
    // must NOT be an allowed root, or the agent could write into sibling
    // iterations / the meta dir above `env/`.
    let env = absolutize(&c.stage_root).display().to_string();
    assert_eq!(roots, vec![env]);
    assert!(
        !roots.iter().any(|r| r.ends_with(".eval-magic")),
        "workspace_root must not be an allowed root: {roots:?}"
    );
}

#[test]
fn hook_command_invokes_the_binary_guard_subcommand() {
    let c = setup();
    let marker = install("claude-code", &c.stage_root);
    let settings = read_json(&settings_path(&c.stage_root));
    let command = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        command,
        format!("\"/g/eval-magic\" guard \"{}\"", marker.display())
    );
}

#[test]
fn teardown_restores_a_pre_existing_settings_verbatim() {
    let c = setup();
    fs::create_dir_all(c.stage_root.join(".claude")).unwrap();
    let original = format!(
        "{}\n",
        serde_json::to_string_pretty(&json!({
            "permissions": { "allow": ["Bash(ls)"] }
        }))
        .unwrap()
    );
    fs::write(settings_path(&c.stage_root), &original).unwrap();

    install("claude-code", &c.stage_root);
    // hook present while armed
    assert!(
        fs::read_to_string(settings_path(&c.stage_root))
            .unwrap()
            .contains("PreToolUse")
    );

    teardown_guard(&c.stage_root);
    assert_eq!(
        fs::read_to_string(settings_path(&c.stage_root)).unwrap(),
        original
    );
}

#[test]
fn guard_is_armed_ignores_missing_inactive_expired_and_malformed_markers() {
    let c = setup();
    let marker_path = claude_skills_dir(&c.stage_root).join(GUARD_MARKER);
    fs::create_dir_all(claude_skills_dir(&c.stage_root)).unwrap();

    assert!(!guard_is_armed(&c.stage_root));

    fs::write(
        &marker_path,
        serde_json::to_string(&json!({ "active": false })).unwrap(),
    )
    .unwrap();
    assert!(!guard_is_armed(&c.stage_root));

    fs::write(
        &marker_path,
        serde_json::to_string(&json!({
            "active": true,
            "expiresAt": iso_millis(now_ms() - 60_000),
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(!guard_is_armed(&c.stage_root));

    fs::write(&marker_path, "not json").unwrap();
    assert!(!guard_is_armed(&c.stage_root));
}

#[test]
fn teardown_sweeps_a_stray_marker_even_without_a_manifest() {
    let c = setup();
    fs::create_dir_all(claude_skills_dir(&c.stage_root)).unwrap();
    fs::write(claude_skills_dir(&c.stage_root).join(GUARD_MARKER), "{}").unwrap();
    assert!(teardown_guard(&c.stage_root));
    assert!(!claude_skills_dir(&c.stage_root).join(GUARD_MARKER).exists());
}

#[test]
fn allows_returns_none() {
    let payload = r#"{ "tool_name": "Read", "tool_input": { "file_path": "/etc/passwd" } }"#;
    assert_eq!(verdict("claude-code", payload, Some(marker())), None);
}

#[test]
fn deny_returns_pretooluse_deny_json() {
    let payload = r#"{ "tool_name": "Write", "tool_input": { "file_path": "/etc/passwd" } }"#;
    let out = verdict("claude-code", payload, Some(marker())).expect("should deny");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(
        v["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("outside")
    );
}

/// Byte-pin of both deny verdicts: full-string equality against the exact
/// serialization armed hooks have always read. Key order comes from the
/// descriptor templates and must never drift.
#[test]
fn deny_verdict_bytes_match_the_on_disk_contract() {
    let payload = r#"{ "tool_name": "Write", "tool_input": { "file_path": "/etc/passwd" } }"#;
    assert_eq!(
        verdict("claude-code", payload, Some(marker())).expect("should deny"),
        "{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\
             \"permissionDecision\":\"deny\",\"permissionDecisionReason\":\
             \"eval guard: Write to /etc/passwd is outside the eval sandbox \
             (allowed: /work/.eval-magic). For temporary or scratch files, use \
             /work/.eval-magic/tmp.\"}}"
    );

    let payload = r#"{ "tool_name": "Bash", "cwd": "/work/.eval-magic", "tool_input": { "command": "npm install --prefix /outside left-pad" } }"#;
    assert_eq!(
        verdict("codex", payload, Some(marker())).expect("should block"),
        "{\"decision\":\"block\",\"reason\":\"eval guard: blocked Bash \
             (package install/add — runs outside the eval sandbox; command not allowed by eval guard policy: `npm install --prefix /outside left-pad`)\"}"
    );
}

#[test]
fn no_marker_allows_everything() {
    let payload = r#"{ "tool_name": "Write", "tool_input": { "file_path": "/etc/passwd" } }"#;
    assert_eq!(verdict("claude-code", payload, None), None);
}

#[test]
fn empty_or_malformed_payload_fails_open() {
    assert_eq!(verdict("claude-code", "", Some(marker())), None);
    assert_eq!(verdict("claude-code", "not json", Some(marker())), None);
}

#[test]
fn codex_install_writes_project_hook_marker_and_manifest() {
    let c = setup();
    install("codex", &c.stage_root);

    let marker = read_json(
        &c.stage_root
            .join(".agents")
            .join("skills")
            .join(GUARD_MARKER),
    );
    assert_eq!(marker["active"], json!(true));
    // The Codex guard shares the env-scoped roots: the staged `.agents/skills`
    // dir lives inside `stage_root`, so the single env root already covers it.
    let env = absolutize(&c.stage_root).display().to_string();
    assert!(
        marker["allowedRoots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap() == env)
    );

    let hooks = read_json(&codex_hooks_path(&c.stage_root));
    let hook = &hooks["hooks"]["PreToolUse"][0];
    assert!(hook["matcher"].as_str().unwrap().contains("apply_patch"));
    assert!(
        hook["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains("guard-codex")
    );
    assert!(
        c.stage_root
            .join(".agents")
            .join("skills")
            .join(GUARD_MANIFEST)
            .exists()
    );
}

#[test]
fn codex_teardown_restores_pre_existing_hooks_json_verbatim() {
    let c = setup();
    fs::create_dir_all(c.stage_root.join(".codex")).unwrap();
    let original = format!(
        "{}\n",
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "PostToolUse": [
                    {
                        "matcher": "Bash",
                        "hooks": [{ "type": "command", "command": "echo ok" }]
                    }
                ]
            }
        }))
        .unwrap()
    );
    fs::write(codex_hooks_path(&c.stage_root), &original).unwrap();

    install("codex", &c.stage_root);
    assert!(
        fs::read_to_string(codex_hooks_path(&c.stage_root))
            .unwrap()
            .contains("guard-codex")
    );

    teardown_guard(&c.stage_root);
    assert_eq!(
        fs::read_to_string(codex_hooks_path(&c.stage_root)).unwrap(),
        original
    );
}

#[test]
fn codex_deny_returns_decision_block_json() {
    let payload = r#"{ "hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": "/work/.eval-magic", "tool_input": { "command": "npm install --prefix /outside left-pad" } }"#;
    let out = verdict("codex", payload, Some(marker())).expect("should block");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("blocked Bash"));
}

#[test]
fn codex_apply_patch_outside_allowed_roots_blocks() {
    let payload = r#"{ "hook_event_name": "PreToolUse", "tool_name": "apply_patch", "tool_input": { "files": ["/etc/passwd"] } }"#;
    let out = verdict("codex", payload, Some(marker())).expect("should block");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("apply_patch"));
}

#[test]
fn codex_apply_patch_inside_allowed_roots_allows() {
    let payload = r#"{ "hook_event_name": "PreToolUse", "tool_name": "apply_patch", "tool_input": { "files": ["/work/.eval-magic/out.md"] } }"#;
    assert_eq!(verdict("codex", payload, Some(marker())), None);
}

/// The cleanup dir is derived from the guard data: the hook surface file's
/// parent, unless the file sits at the env root or inside the skills dir's
/// ancestry (staging already owns that tree).
#[test]
fn hook_cleanup_dir_derivation_table() {
    let root = Path::new("/env");
    let with = |hooks_file: &str| {
        let mut guard = descriptor("codex").guard.unwrap();
        guard.hooks_file = Some(hooks_file.to_string());
        guard
    };
    let with_plugin = |plugin_file: &str| {
        let mut guard = descriptor("opencode").guard.unwrap();
        guard.plugin_file = Some(plugin_file.to_string());
        guard
    };

    // Claude: `.claude` is the skills dir's parent — staging owns it.
    assert_eq!(
        hook_cleanup_dir(
            &with(".claude/settings.local.json"),
            Some(".claude/skills"),
            root
        ),
        None
    );
    // Codex: `.codex` is created for the hook alone — prune it.
    assert_eq!(
        hook_cleanup_dir(&with(".codex/hooks.json"), Some(".agents/skills"), root),
        Some(PathBuf::from("/env/.codex"))
    );
    // Hook file at the env root: never prune the env itself.
    assert_eq!(
        hook_cleanup_dir(&with("hooks.json"), Some(".agents/skills"), root),
        None
    );
    // Parent is an ancestor of the skills dir (not merely a string prefix:
    // `.a` vs `.ab/skills` stays prunable).
    assert_eq!(
        hook_cleanup_dir(&with(".a/hooks.json"), Some(".a/b/skills"), root),
        None
    );
    assert_eq!(
        hook_cleanup_dir(&with(".a/hooks.json"), Some(".ab/skills"), root),
        Some(PathBuf::from("/env/.a"))
    );

    // OpenCode: `.opencode/plugins` is created for the plugin alone (the
    // skills dir is its sibling, not inside it) — prune it.
    assert_eq!(
        hook_cleanup_dir(
            &with_plugin(".opencode/plugins/slow-powers-eval-guard.js"),
            Some(".opencode/skills"),
            root
        ),
        Some(PathBuf::from("/env/.opencode/plugins"))
    );
    // A plugin file directly under the skills dir's ancestor stays.
    assert_eq!(
        hook_cleanup_dir(
            &with_plugin(".opencode/guard.js"),
            Some(".opencode/skills"),
            root
        ),
        None
    );
    // Plugin file at the env root: never prune the env itself.
    assert_eq!(
        hook_cleanup_dir(&with_plugin("guard.js"), Some(".opencode/skills"), root),
        None
    );
}

// ── opencode-plugin engine ────────────────────────────────────────────

fn opencode_skills_dir(stage_root: &Path) -> PathBuf {
    stage_root.join(".opencode").join("skills")
}

fn opencode_plugin_path(stage_root: &Path) -> PathBuf {
    stage_root
        .join(".opencode")
        .join("plugins")
        .join("slow-powers-eval-guard.js")
}

/// The staged plugin file, byte-for-byte: the embedded template with
/// `{exe}`/`{marker}` substituted as JSON string literals. Written out
/// here in full so any template edit forces a reviewed re-pin — the file
/// is the on-disk contract armed envs run.
const EXPECTED_PLUGIN_TEMPLATE: &str = r#"// slow-powers eval write guard — staged by `eval-magic` into this env's
// project plugins; removed by `eval-magic teardown-guard` (or the next run).
// Do not edit: re-staging overwrites, and teardown restores the original.
//
// Dumb forwarder by design: every tool call goes to
// `eval-magic guard-hook --harness opencode <marker>` on stdin and the shared
// arbiter inside the binary classifies it. Empty stdout allows; non-empty
// stdout is the deny verdict JSON whose reason blocks the call.
import { spawnSync } from "node:child_process";

const EXE = {exe};
const MARKER = {marker};

export const SlowPowersEvalGuard = async () => {
  return {
    "tool.execute.before": async (input, output) => {
      const payload = JSON.stringify({
        tool_name: input.tool,
        tool_input: output?.args ?? {},
      });
      const result = spawnSync(EXE, ["guard-hook", "--harness", "opencode", MARKER], {
        input: payload,
        encoding: "utf8",
        timeout: 10000,
        stdio: ["pipe", "pipe", "ignore"],
      });
      const stdout = (result.stdout ?? "").trim();
      if (!stdout) {
        return; // allow — also the fail-open path on spawn error or timeout
      }
      let reason = stdout;
      try {
        const verdict = JSON.parse(stdout);
        if (typeof verdict?.reason === "string") {
          reason = verdict.reason;
        }
      } catch {
        // Not the verdict shape — surface the raw stdout as the reason.
      }
      throw new Error(reason);
    },
  };
};
"#;

fn expected_plugin(marker_path: &Path) -> String {
    let exe = serde_json::to_string("/g/eval-magic").unwrap();
    let marker = serde_json::to_string(&marker_path.display().to_string()).unwrap();
    subst(
        EXPECTED_PLUGIN_TEMPLATE,
        &[("exe", &exe), ("marker", &marker)],
    )
}

#[test]
fn opencode_install_stages_the_byte_exact_plugin_marker_and_manifest() {
    let c = setup();
    let marker_path = install("opencode", &c.stage_root);

    let marker = read_json(&opencode_skills_dir(&c.stage_root).join(GUARD_MARKER));
    assert_eq!(marker["active"], json!(true));
    let env = absolutize(&c.stage_root).display().to_string();
    assert!(
        marker["allowedRoots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap() == env)
    );

    let plugin = fs::read_to_string(opencode_plugin_path(&c.stage_root)).unwrap();
    assert_eq!(plugin, expected_plugin(&marker_path));
    // The substitution lands the generic guard-hook entry point with the
    // opencode harness and the staged marker path.
    assert!(plugin.contains("\"guard-hook\""), "{plugin}");
    assert!(plugin.contains("\"opencode\""), "{plugin}");

    assert!(
        opencode_skills_dir(&c.stage_root)
            .join(GUARD_MANIFEST)
            .exists()
    );
}

#[test]
fn opencode_teardown_removes_the_plugin_and_prunes_the_plugins_dir() {
    let c = setup();
    install("opencode", &c.stage_root);
    assert!(opencode_plugin_path(&c.stage_root).exists());

    assert!(teardown_guard(&c.stage_root));
    assert!(!opencode_plugin_path(&c.stage_root).exists());
    assert!(
        !c.stage_root.join(".opencode").join("plugins").exists(),
        "the dir created for the plugin alone is pruned"
    );
    assert!(
        !opencode_skills_dir(&c.stage_root)
            .join(GUARD_MARKER)
            .exists()
    );
    assert!(
        !opencode_skills_dir(&c.stage_root)
            .join(GUARD_MANIFEST)
            .exists()
    );
}

#[test]
fn opencode_teardown_restores_a_pre_existing_plugin_verbatim() {
    let c = setup();
    fs::create_dir_all(c.stage_root.join(".opencode").join("plugins")).unwrap();
    let original = "// the user's own plugin\nexport const Theirs = async () => ({});\n";
    fs::write(opencode_plugin_path(&c.stage_root), original).unwrap();

    install("opencode", &c.stage_root);
    assert!(
        fs::read_to_string(opencode_plugin_path(&c.stage_root))
            .unwrap()
            .contains("SlowPowersEvalGuard")
    );

    teardown_guard(&c.stage_root);
    assert_eq!(
        fs::read_to_string(opencode_plugin_path(&c.stage_root)).unwrap(),
        original
    );
}

/// Byte-pin of the opencode deny verdict: the verdict path is the shared
/// `guard-hook` rendering, so this characterizes the shape the staged
/// plugin parses (`decision`/`reason`) against the real descriptor data.
#[test]
fn opencode_deny_verdict_bytes_match_the_on_disk_contract() {
    let payload = r#"{ "tool_name": "write", "tool_input": { "filePath": "/etc/passwd" } }"#;
    assert_eq!(
        verdict("opencode", payload, Some(marker())).expect("should block"),
        "{\"decision\":\"block\",\"reason\":\"eval guard: write to /etc/passwd is \
             outside the eval sandbox (allowed: /work/.eval-magic). For temporary or scratch \
             files, use /work/.eval-magic/tmp.\"}"
    );
}

#[test]
fn opencode_allows_an_in_bounds_write() {
    let payload =
        r#"{ "tool_name": "write", "tool_input": { "filePath": "/work/.eval-magic/out.md" } }"#;
    assert_eq!(verdict("opencode", payload, Some(marker())), None);
}

#[test]
fn json_hooks_with_custom_hooks_key_nests_pretooluse_under_named_key() {
    let c = setup();
    let mut guard = descriptor("codex").guard.unwrap();
    guard.hooks_file = Some(".agents/hooks.json".to_string());
    guard.hooks_key = Some("slow-powers-eval-guard".to_string());
    guard.matcher = Some("^write_file$|^run_command$".to_string());
    let skills = c.stage_root.join(".agents").join("skills");

    install_guard(
        &guard,
        &skills,
        &c.stage_root,
        Path::new("/g/eval-magic"),
        None,
        &Default::default(),
        &[],
    )
    .unwrap();

    let hooks = read_json(&c.stage_root.join(".agents").join("hooks.json"));
    assert!(hooks.get("hooks").is_none(), "{hooks}");
    assert_eq!(
        hooks["slow-powers-eval-guard"]["PreToolUse"][0]["matcher"],
        "^write_file$|^run_command$"
    );
}
