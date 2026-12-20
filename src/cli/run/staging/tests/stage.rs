//! Single-skill staging and restoration.

use super::super::*;
use super::{read, read_manifest, write};
use std::fs;
use tempfile::TempDir;

// ── stage_skill_for_cc ────────────────────────────────────────────────

#[test]
fn writes_skill_md_at_the_resolved_destination() {
    let slug = "local-verification-before-completion";
    let tmp = TempDir::new().unwrap();
    let content = "---\nname: example\ndescription: example skill\n---\n\nbody\n";
    stage_skill_for_cc(&StageSkillOpts {
        content,
        slug,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();

    let staged = tmp
        .path()
        .join(".claude/skills")
        .join(slug)
        .join("SKILL.md");
    assert!(staged.exists());
    assert_eq!(read(&staged), content);
}

#[test]
fn overwrites_existing_staged_skill_at_same_slug() {
    let slug = "local-s";
    let tmp = TempDir::new().unwrap();
    let opts = |content| StageSkillOpts {
        content,
        slug,
        repo_root: tmp.path(),
        ..Default::default()
    };
    let original = tmp.path().join(".claude/skills/local-s/SKILL.md");
    write(&original, "original");
    stage_skill_for_cc(&opts("first")).unwrap();
    stage_skill_for_cc(&opts("second")).unwrap();
    let staged = tmp
        .path()
        .join(".claude/skills")
        .join(slug)
        .join("SKILL.md");
    assert_eq!(read(&staged), "second");
    cleanup_staged_skills(tmp.path(), Harness::default()).unwrap();
    assert_eq!(read(&original), "original");
}

#[test]
fn generated_slug_collision_is_backed_up_and_restored() {
    let slug = "local-s";
    let tmp = TempDir::new().unwrap();
    let existing = tmp.path().join(".claude/skills").join(slug);
    write(&existing.join("SKILL.md"), "CODEBASE OWNED");

    stage_skill_for_cc(&StageSkillOpts {
        content: "STAGED",
        slug,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();

    assert_eq!(read(&existing.join("SKILL.md")), "STAGED");
    let manifest = read_manifest(&tmp.path().join(".claude/skills"));
    let entry = manifest
        .created_entries
        .iter()
        .find(|entry| entry.name == slug)
        .expect("the staged subject is registered for cleanup");
    assert!(entry.preexisting);
    let backup = Path::new(entry.backup_path.as_deref().unwrap());
    assert!(
        backup
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("skill-backup-")
    );

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert_eq!(read(&existing.join("SKILL.md")), "CODEBASE OWNED");
}

#[test]
fn copies_sibling_assets_from_assets_dir() {
    let slug = "local-s";
    let tmp = TempDir::new().unwrap();
    let assets = tmp.path().join("assets-src");
    write(&assets.join("SKILL.md"), "the source skill md");
    write(&assets.join("code-review.md"), "review guidance");
    write(
        &assets.join("scripts").join("helper.ts"),
        "export const x = 1",
    );

    stage_skill_for_cc(&StageSkillOpts {
        content: "staged content",
        slug,
        repo_root: tmp.path(),
        assets_dir: Some(&assets),
        ..Default::default()
    })
    .unwrap();

    let staged_dir = tmp.path().join(".claude/skills").join(slug);
    assert_eq!(read(&staged_dir.join("SKILL.md")), "staged content");
    assert_eq!(read(&staged_dir.join("code-review.md")), "review guidance");
    assert_eq!(
        read(&staged_dir.join("scripts").join("helper.ts")),
        "export const x = 1"
    );
}

#[test]
fn excludes_skill_md_evals_and_snapshot_meta_from_asset_copy() {
    let slug = "local-s";
    let tmp = TempDir::new().unwrap();
    let assets = tmp.path().join("assets-src");
    write(&assets.join("SKILL.md"), "src skill md");
    write(&assets.join("code-review.md"), "keep me");
    write(&assets.join(SNAPSHOT_META), "{\"source\":\"ref\"}");
    write(&assets.join("evals").join("evals.json"), "{}");

    stage_skill_for_cc(&StageSkillOpts {
        content: "staged",
        slug,
        repo_root: tmp.path(),
        assets_dir: Some(&assets),
        ..Default::default()
    })
    .unwrap();

    let staged_dir = tmp.path().join(".claude/skills").join(slug);
    assert!(staged_dir.join("code-review.md").exists());
    assert!(!staged_dir.join("evals").exists());
    assert!(!staged_dir.join(SNAPSHOT_META).exists());
    assert_eq!(read(&staged_dir.join("SKILL.md")), "staged");
}

#[test]
fn stages_skill_md_alone_when_assets_dir_omitted() {
    let slug = "local-s";
    let tmp = TempDir::new().unwrap();
    stage_skill_for_cc(&StageSkillOpts {
        content: "solo",
        slug,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();
    let staged_dir = tmp.path().join(".claude/skills").join(slug);
    let entries: Vec<_> = fs::read_dir(&staged_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["SKILL.md"]);
}

#[test]
fn stage_name_override_stages_under_verbatim_name() {
    let slug = "verification-before-completion";
    let tmp = TempDir::new().unwrap();
    let content = "---\nname: example\ndescription: example skill\n---\n\nbody\n";
    stage_skill_for_cc(&StageSkillOpts {
        content,
        slug,
        refuse_overwrite: true,
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();
    let staged = tmp
        .path()
        .join(".claude/skills")
        .join(slug)
        .join("SKILL.md");
    assert!(staged.exists());
    assert_eq!(read(&staged), content);
    cleanup_staged_skills(tmp.path(), Harness::default()).unwrap();
    assert!(!staged.exists());
}

// ── stage_skill_for_harness (codex) ───────────────────────────────────

#[test]
fn codex_stages_under_agents_skills_and_rewrites_frontmatter_name() {
    let slug = "local-mr-review";
    let tmp = TempDir::new().unwrap();
    let content = "---\nname: mr-review\ndescription: review merge requests\n---\n\nbody\n";
    stage_skill_for_harness(&StageSkillOpts {
        content,
        slug,
        repo_root: tmp.path(),
        harness: Harness::resolve("codex").unwrap(),
        ..Default::default()
    })
    .unwrap();

    let staged = tmp
        .path()
        .join(".agents/skills")
        .join(slug)
        .join("SKILL.md");
    assert!(staged.exists());
    let body = read(&staged);
    assert!(body.contains(&format!("name: {slug}")));
    assert!(body.contains("description: review merge requests"));
    assert!(body.contains("body"));
    assert!(!tmp.path().join(".claude/skills").exists());
}

#[test]
fn codex_stage_name_override_is_dir_and_frontmatter_name() {
    let tmp = TempDir::new().unwrap();
    stage_skill_for_harness(&StageSkillOpts {
        content: "---\nname: mr-review\ndescription: review merge requests\n---\n\nbody\n",
        slug: "mr-review",
        refuse_overwrite: true,
        repo_root: tmp.path(),
        harness: Harness::resolve("codex").unwrap(),
        ..Default::default()
    })
    .unwrap();
    let staged = read(&tmp.path().join(".agents/skills/mr-review/SKILL.md"));
    assert!(staged.contains("name: mr-review"));
}

// ── stage_skill_for_harness (opencode) ────────────────────────────────

#[test]
fn opencode_stages_under_opencode_skills_and_rewrites_frontmatter_name() {
    let slug = "local-my-skill";
    let tmp = TempDir::new().unwrap();
    let content = "---\nname: my-skill\ndescription: my skill\n---\n\nbody\n";
    stage_skill_for_harness(&StageSkillOpts {
        content,
        slug,
        repo_root: tmp.path(),
        harness: Harness::resolve("opencode").unwrap(),
        ..Default::default()
    })
    .unwrap();

    let staged = tmp
        .path()
        .join(".opencode/skills")
        .join(slug)
        .join("SKILL.md");
    assert!(staged.exists());
    let body = read(&staged);
    assert!(body.contains(&format!("name: {slug}")));
    assert!(body.contains("description: my skill"));
    assert!(body.contains("body"));
    assert!(!tmp.path().join(".claude/skills").exists());
    assert!(!tmp.path().join(".agents/skills").exists());
}

#[test]
fn opencode_rejects_invalid_stage_name_override() {
    let tmp = TempDir::new().unwrap();
    let err = stage_skill_for_harness(&StageSkillOpts {
        content: "---\nname: my-skill\ndescription: my skill\n---\n\nbody\n",
        slug: "invalid_name",
        refuse_overwrite: true,
        repo_root: tmp.path(),
        harness: Harness::resolve("opencode").unwrap(),
        ..Default::default()
    })
    .unwrap_err();

    let msg = format!("{err}");
    assert!(msg.contains("invalid"));
    assert!(msg.contains("OpenCode"));
}

// ── real-name staging (`run --neutral-prompt`) ────────────────────────

#[test]
fn real_name_stages_under_the_skill_name_and_registers_it() {
    let tmp = TempDir::new().unwrap();
    let content = "---\nname: foo\ndescription: the foo skill\n---\n\nbody\n";
    stage_skill_for_cc(&StageSkillOpts {
        content,
        slug: "foo",
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();

    let skills_dir = tmp.path().join(".claude/skills");
    assert_eq!(read(&skills_dir.join("foo/SKILL.md")), content);
    for entry in fs::read_dir(&skills_dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with("local-"),
            "unexpected generated slug {name}"
        );
    }
    let manifest = read_manifest(&skills_dir);
    let entry = manifest
        .created_entries
        .iter()
        .find(|entry| entry.name == "foo")
        .expect("the real-name staged skill is registered for cleanup");
    assert!(!entry.preexisting);
}

#[test]
fn real_name_backs_up_a_codebase_owned_dir_and_cleanup_restores_it() {
    let tmp = TempDir::new().unwrap();
    let existing = tmp.path().join(".claude/skills/foo");
    write(&existing.join("SKILL.md"), "CODEBASE OWNED");

    stage_skill_for_cc(&StageSkillOpts {
        content: "STAGED",
        slug: "foo",
        repo_root: tmp.path(),
        ..Default::default()
    })
    .unwrap();

    assert_eq!(read(&existing.join("SKILL.md")), "STAGED");
    let manifest = read_manifest(&tmp.path().join(".claude/skills"));
    let entry = manifest
        .created_entries
        .iter()
        .find(|entry| entry.name == "foo")
        .expect("the real-name staged skill is registered for cleanup");
    assert!(entry.preexisting);
    let backup = Path::new(entry.backup_path.as_deref().unwrap());
    assert!(
        backup
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("skill-backup-")
    );

    cleanup_staged_skills(tmp.path(), Harness::resolve("claude-code").unwrap()).unwrap();

    assert_eq!(read(&existing.join("SKILL.md")), "CODEBASE OWNED");
}

#[test]
fn codex_real_name_keeps_the_frontmatter_name() {
    let tmp = TempDir::new().unwrap();
    stage_skill_for_harness(&StageSkillOpts {
        content: "---\nname: mr-review\ndescription: review merge requests\n---\n\nbody\n",
        slug: "mr-review",
        repo_root: tmp.path(),
        harness: Harness::resolve("codex").unwrap(),
        ..Default::default()
    })
    .unwrap();

    let staged = read(&tmp.path().join(".agents/skills/mr-review/SKILL.md"));
    assert!(staged.contains("name: mr-review"));
}

#[test]
fn opencode_real_name_that_breaks_the_naming_rule_is_rejected() {
    let tmp = TempDir::new().unwrap();
    let err = stage_skill_for_harness(&StageSkillOpts {
        content: "---\nname: Invalid_Name\ndescription: my skill\n---\n\nbody\n",
        slug: "Invalid_Name",
        repo_root: tmp.path(),
        harness: Harness::resolve("opencode").unwrap(),
        ..Default::default()
    })
    .unwrap_err();

    let msg = format!("{err}");
    assert!(msg.contains("invalid"), "{msg}");
    assert!(msg.contains("OpenCode"), "{msg}");
    assert!(!tmp.path().join(".opencode/skills").exists());
}

#[test]
fn missing_frontmatter_uses_the_inventory_description_fallback() {
    let tmp = TempDir::new().unwrap();
    stage_skill_for_harness(&StageSkillOpts {
        content: "Check widgets.",
        slug: "widget-audit",
        repo_root: tmp.path(),
        harness: Harness::resolve("codex").unwrap(),
        ..Default::default()
    })
    .unwrap();
    let staged = read(&tmp.path().join(".agents/skills/widget-audit/SKILL.md"));
    assert_eq!(
        staged,
        "---\nname: widget-audit\ndescription: No description available.\n---\n\nCheck widgets."
    );
}
