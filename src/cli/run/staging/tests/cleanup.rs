//! Teardown (`cleanup_staged_skills`): manifest-aware restore, and
//! the runner-created-tree removal/prune cases.

use super::super::*;
use super::{read, write};
use std::fs;
use tempfile::TempDir;

// ── basic ─────────────────────────────────────────────────────────────

#[test]
fn cleanup_rejects_malformed_manifest_without_losing_evidence() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join(".claude/skills");
    let manifest = root.join(STAGED_SIBLING_MANIFEST);
    write(&manifest, "bad");
    let owned = root.join("slow-powers-eval-owned/SKILL.md");
    write(&owned, "owned");

    let err = cleanup_staged_skills(tmp.path(), Harness::default()).unwrap_err();
    assert!(err.to_string().contains(STAGED_SIBLING_MANIFEST));
    assert_eq!(read(&manifest), "bad");
    assert_eq!(read(&owned), "owned");
}

#[test]
fn cleanup_validates_every_destination_and_backup_before_removing_anything() {
    for invalid in [
        serde_json::json!({"name":"../other","preexisting":false}),
        serde_json::json!({"name":"other","preexisting":true}),
        serde_json::json!({"name":"other","preexisting":true,"backup_path":"/unmanaged/other"}),
    ] {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join(".claude/skills");
        let manifest = root.join(STAGED_SIBLING_MANIFEST);
        write(
            &manifest,
            &serde_json::json!({
               "created_at":"test", "created_entries":[{"name":"first","preexisting":false},invalid]
            })
            .to_string(),
        );
        write(&root.join("first/SKILL.md"), "keep");
        assert!(cleanup_staged_skills(tmp.path(), Harness::default()).is_err());
        assert_eq!(read(&root.join("first/SKILL.md")), "keep");
        assert!(manifest.exists());
    }
}

#[test]
fn cleanup_is_noop_when_skills_dir_missing() {
    let tmp = TempDir::new().unwrap();
    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();
}

// ── manifest-aware ────────────────────────────────────────────────────

#[test]
fn codex_cleanup_restores_preexisting_agents_entries() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src-skills");
    write(&src.join("alpha/SKILL.md"), "new alpha");
    let skills_dir = tmp.path().join(".agents/skills");
    write(&skills_dir.join("alpha/SKILL.md"), "USER ALPHA");

    stage_sibling_skills(&StageSiblingOpts {
        skill_under_test: "x",
        skills_source_dir: &src,
        repo_root: tmp.path(),
        harness: Harness::resolve("codex").unwrap(),
    })
    .unwrap();
    assert_eq!(read(&skills_dir.join("alpha/SKILL.md")), "new alpha");

    cleanup_staged_skills(tmp.path(), Harness::resolve("codex").unwrap()).unwrap();

    assert_eq!(read(&skills_dir.join("alpha/SKILL.md")), "USER ALPHA");
    assert!(!skills_dir.join(STAGED_SIBLING_MANIFEST).exists());
    assert!(!tmp.path().join(".claude/skills").exists());
}

#[test]
fn removes_sibling_entries_and_restores_backups() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src-skills");
    write(&src.join("alpha/SKILL.md"), "new alpha");
    write(&src.join("beta/SKILL.md"), "new beta");
    let skills_dir = tmp.path().join(".claude/skills");
    write(&skills_dir.join("alpha/SKILL.md"), "USER ALPHA");

    stage_sibling_skills(&StageSiblingOpts {
        skill_under_test: "x",
        skills_source_dir: &src,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(read(&skills_dir.join("alpha/SKILL.md")), "new alpha");
    assert_eq!(read(&skills_dir.join("beta/SKILL.md")), "new beta");

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert_eq!(read(&skills_dir.join("alpha/SKILL.md")), "USER ALPHA");
    assert!(!skills_dir.join("beta").exists());
    assert!(!skills_dir.join(STAGED_SIBLING_MANIFEST).exists());
}

#[test]
fn preserves_prefixed_entries_without_a_manifest() {
    let tmp = TempDir::new().unwrap();
    let skills_dir = tmp.path().join(".claude/skills");
    fs::create_dir_all(skills_dir.join("slow-powers-eval-1-with_skill__foo")).unwrap();
    fs::create_dir_all(skills_dir.join("user-custom")).unwrap();

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert!(
        skills_dir
            .join("slow-powers-eval-1-with_skill__foo")
            .exists()
    );
    assert!(skills_dir.join("user-custom").exists());
}

// ── runner-created .claude/skills ─────────────────────────────────────

#[test]
fn removes_whole_tree_when_runner_created_and_prunes_claude() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("src-skills");
    write(&src.join("alpha/SKILL.md"), "alpha");

    stage_sibling_skills(&StageSiblingOpts {
        skill_under_test: "x",
        skills_source_dir: &src,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();
    fs::create_dir_all(tmp.path().join(".claude/skills/stray-leftover")).unwrap();

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert!(!tmp.path().join(".claude/skills").exists());
    assert!(!tmp.path().join(".claude").exists());
}

#[test]
fn keeps_claude_and_settings_when_runner_created_only_skills() {
    let tmp = TempDir::new().unwrap();
    let claude_dir = tmp.path().join(".claude");
    write(&claude_dir.join("settings.json"), "{}");
    let src = tmp.path().join("src-skills");
    write(&src.join("alpha/SKILL.md"), "alpha");

    stage_sibling_skills(&StageSiblingOpts {
        skill_under_test: "x",
        skills_source_dir: &src,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert!(!claude_dir.join("skills").exists());
    assert!(claude_dir.exists());
    assert!(claude_dir.join("settings.json").exists());
}

#[test]
fn leaves_preexisting_skills_dir_in_place() {
    let tmp = TempDir::new().unwrap();
    let skills_dir = tmp.path().join(".claude/skills");
    write(&skills_dir.join("user-owned/SKILL.md"), "USER");
    let src = tmp.path().join("src-skills");
    write(&src.join("alpha/SKILL.md"), "alpha");

    stage_sibling_skills(&StageSiblingOpts {
        skill_under_test: "x",
        skills_source_dir: &src,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert!(skills_dir.exists());
    assert_eq!(read(&skills_dir.join("user-owned/SKILL.md")), "USER");
    assert!(!skills_dir.join("alpha").exists());
}

#[test]
fn codebase_skill_exclusion_moves_all_discovery_roots_and_cleanup_restores_them() {
    let tmp = TempDir::new().unwrap();
    write(
        &tmp.path().join(".opencode/skills/native/SKILL.md"),
        "NATIVE",
    );
    write(
        &tmp.path().join(".claude/skills/claude-compat/SKILL.md"),
        "CLAUDE",
    );
    write(
        &tmp.path().join(".agents/skills/agents-compat/SKILL.md"),
        "AGENTS",
    );
    write(&tmp.path().join(".opencode/settings.json"), "{}");
    write(&tmp.path().join("CLAUDE.md"), "claude instructions");
    write(&tmp.path().join("AGENTS.md"), "agent instructions");

    exclude_codebase_skill_sources(tmp.path(), Harness::resolve("opencode").unwrap()).unwrap();

    assert!(!tmp.path().join(".opencode/skills/native").exists());
    assert!(!tmp.path().join(".claude/skills").exists());
    assert!(!tmp.path().join(".agents/skills").exists());
    assert_eq!(read(&tmp.path().join(".opencode/settings.json")), "{}");
    assert_eq!(read(&tmp.path().join("CLAUDE.md")), "claude instructions");
    assert_eq!(read(&tmp.path().join("AGENTS.md")), "agent instructions");

    cleanup_staged_skills(tmp.path(), Harness::resolve("opencode").unwrap()).unwrap();

    assert_eq!(
        read(&tmp.path().join(".opencode/skills/native/SKILL.md")),
        "NATIVE"
    );
    assert_eq!(
        read(&tmp.path().join(".claude/skills/claude-compat/SKILL.md")),
        "CLAUDE"
    );
    assert_eq!(
        read(&tmp.path().join(".agents/skills/agents-compat/SKILL.md")),
        "AGENTS"
    );
}

#[test]
fn cleanup_rejects_undeclared_excluded_root_before_removing_native_skills() {
    let tmp = TempDir::new().unwrap();
    let harness = Harness::resolve("opencode").unwrap();
    write(
        &tmp.path().join(".opencode/skills/native/SKILL.md"),
        "NATIVE",
    );
    let backup = make_backup_root().unwrap().join("skill-root");
    write(&backup.join("subject/SKILL.md"), "SUBJECT");
    let manifest = SiblingManifest {
        created_at: "test".into(),
        skills_dir_preexisting: Some(true),
        created_entries: Vec::new(),
        excluded_roots: vec![ExcludedRoot {
            path: "undeclared/skills".into(),
            backup_path: backup.display().to_string(),
        }],
    };
    write_json(
        &tmp.path()
            .join(".opencode/skills")
            .join(STAGED_SIBLING_MANIFEST),
        &manifest,
    )
    .unwrap();

    let error = cleanup_staged_skills(tmp.path(), harness).unwrap_err();

    assert!(error.to_string().contains("undeclared project skill root"));
    assert_eq!(
        read(&tmp.path().join(".opencode/skills/native/SKILL.md")),
        "NATIVE"
    );
}

#[test]
fn cleanup_rejects_unmanaged_exclusion_backup_before_removing_native_skills() {
    let tmp = TempDir::new().unwrap();
    let harness = Harness::resolve("opencode").unwrap();
    write(
        &tmp.path().join(".opencode/skills/native/SKILL.md"),
        "NATIVE",
    );
    let backup = tmp.path().join("unmanaged/skill-root");
    write(&backup.join("subject/SKILL.md"), "SUBJECT");
    let manifest = SiblingManifest {
        created_at: "test".into(),
        skills_dir_preexisting: Some(true),
        created_entries: Vec::new(),
        excluded_roots: vec![ExcludedRoot {
            path: ".opencode/skills".into(),
            backup_path: backup.display().to_string(),
        }],
    };
    write_json(
        &tmp.path()
            .join(".opencode/skills")
            .join(STAGED_SIBLING_MANIFEST),
        &manifest,
    )
    .unwrap();

    let error = cleanup_staged_skills(tmp.path(), harness).unwrap_err();

    assert!(error.to_string().contains("unmanaged exclusion backup"));
    assert_eq!(
        read(&tmp.path().join(".opencode/skills/native/SKILL.md")),
        "NATIVE"
    );
    assert!(backup.exists());
}

/// Manifests written by older versions carry a `staged_under_test` key that current
/// code no longer writes. Cleanup must still parse such a file and restore the
/// displaced sibling from its backup.
#[test]
fn cleanup_restores_from_manifest_that_still_carries_staged_under_test() {
    let tmp = TempDir::new().unwrap();
    let skills_dir = tmp.path().join(".claude/skills");
    let legacy = tempfile::Builder::new()
        .prefix("slow-powers-eval-backup-")
        .tempdir()
        .unwrap();
    let backup = legacy.path().join("alpha");
    write(&backup.join("SKILL.md"), "USER OWNED");
    write(&skills_dir.join("alpha/SKILL.md"), "staged");
    write(
        &skills_dir.join(STAGED_SIBLING_MANIFEST),
        &serde_json::to_string_pretty(&serde_json::json!({
            "created_at": "2026-01-01T00:00:00Z",
            "staged_under_test": "subject",
            "skills_dir_preexisting": true,
            "created_entries": [{
                "name": "alpha",
                "preexisting": true,
                "backup_path": backup.display().to_string(),
            }],
        }))
        .unwrap(),
    );

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert_eq!(read(&skills_dir.join("alpha/SKILL.md")), "USER OWNED");
    assert!(!skills_dir.join(STAGED_SIBLING_MANIFEST).exists());
}
