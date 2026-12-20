//! Packaging and release-channel metadata.

use std::path::Path;
use std::process::Command;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read_repo_file(path: &str) -> String {
    std::fs::read_to_string(repo_root().join(path)).unwrap_or_else(|err| {
        panic!("expected to read {path}: {err}");
    })
}

fn rust_sources_under(path: &Path) -> Vec<std::path::PathBuf> {
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(path).unwrap_or_else(|err| {
        panic!("expected to read {}: {err}", path.display());
    }) {
        let path = entry.expect("repository entry should be readable").path();
        if path.is_dir() {
            sources.extend(rust_sources_under(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            sources.push(path);
        }
    }
    sources
}

#[test]
fn source_files_advertise_crates_io_publish_channel() {
    let manifest = read_repo_file("Cargo.toml");
    assert!(manifest.contains(r#"homepage = "https://github.com/slowdini/eval-magic""#));
    assert!(manifest.contains(r#"readme = "README.md""#));
    assert!(manifest.contains(r#"keywords = ["evals", "agents", "skills"]"#));
    assert!(manifest.contains(r#"categories = ["command-line-utilities"]"#));
    assert!(manifest.contains(r#""/.github/**""#));
    assert!(manifest.contains(r#""/.cargo-husky/**""#));
    assert!(manifest.contains(r#""/.claude/**""#));
    assert!(manifest.contains(r#""AGENTS.md""#));
    assert!(manifest.contains(r#""CLAUDE.md""#));

    let readme = read_repo_file("README.md");
    assert!(readme.contains("cargo install eval-magic"));

    // crates.io publishing is intentionally NOT wired through cargo-dist: a custom
    // dist `publish-jobs` entry (`./publish-crates`) runs as a reusable workflow that
    // only receives the caller's id-token/packages permissions, so its checkout can't
    // get `contents: read` and the whole release workflow fails at startup.
    // Publishing lives in a standalone Trusted Publishing workflow instead — guard
    // against accidentally re-coupling. The built-in `homebrew` publish job runs
    // inline in release.yml, so it doesn't have that problem.
    let dist_config = read_repo_file("dist-workspace.toml");
    assert!(dist_config.contains(r#"publish-jobs = ["homebrew"]"#));
    assert!(!dist_config.contains("./publish-crates"));

    // Trusted Publishing: the version tag triggers an OIDC-authenticated
    // `cargo publish` (no long-lived CARGO_REGISTRY_TOKEN secret). The trigger is
    // the tag, NOT `release: published` — dist undrafts the release with the
    // default GITHUB_TOKEN, and GITHUB_TOKEN-triggered events never start new
    // workflow runs, so a `release` trigger would silently never fire.
    let workflow = read_repo_file(".github/workflows/publish-crates.yml");
    assert!(workflow.contains("tags:"));
    assert!(!workflow.contains("types: [published]"));
    assert!(workflow.contains("rust-lang/crates-io-auth-action"));
    assert!(workflow.contains("id-token: write"));
    assert!(workflow.contains("cargo publish --locked"));

    // crates.io matches the trusted publisher on the workflow's file name, whatever the
    // ref, so a `publish-crates.yml` pushed to any branch could mint a token it accepts.
    // The publisher also requires the crates-io environment, which only release tags
    // may deploy to; a job that doesn't name it gets no token at all.
    let (_, publish_job) = workflow
        .split_once("\n  publish:\n")
        .expect("publish-crates.yml should define the publish job");
    let (publish_header, _) = publish_job
        .split_once("    steps:\n")
        .expect("the publish job should have steps");
    assert!(publish_header.contains("    environment: crates-io\n"));
}

#[test]
fn release_workflow_publishes_homebrew_formula_to_tap() {
    let dist_config = read_repo_file("dist-workspace.toml");
    assert!(dist_config.contains(r#"installers = ["shell", "homebrew"]"#));
    assert!(dist_config.contains(r#"tap = "slowdini/homebrew-tap""#));

    let readme = read_repo_file("README.md");
    assert!(readme.contains("brew install slowdini/tap/eval-magic"));

    // `allow-dirty = ["ci"]` stops dist from checking release.yml against the
    // config, so the hand-ported Homebrew job can drift without dist noticing.
    let release = read_repo_file(".github/workflows/release.yml");
    let (_, homebrew_job) = release
        .split_once("\n  publish-homebrew-formula:\n")
        .expect("release.yml should define the publish-homebrew-formula job");
    assert!(homebrew_job.contains(r#"repository: "slowdini/homebrew-tap""#));
    assert!(homebrew_job.contains("token: ${{ secrets.HOMEBREW_TAP_TOKEN }}"));

    // The tap token is a secret of the homebrew-tap environment, which only release
    // tags may deploy to. A job that doesn't name the environment can only use the
    // token as a repository secret, which a workflow pushed to any branch can read.
    let (homebrew_header, _) = homebrew_job
        .split_once("    steps:\n")
        .expect("the publish-homebrew-formula job should have steps");
    assert!(homebrew_header.contains("    environment: homebrew-tap\n"));

    // The announce job runs only after the formula is published.
    let (_, announce_job) = release
        .split_once("\n  announce:\n")
        .expect("release.yml should define the announce job");
    let (announce_header, _) = announce_job
        .split_once("    steps:\n")
        .expect("the announce job should have steps");
    assert!(announce_header.contains("      - publish-homebrew-formula\n"));
    assert!(announce_header.contains("needs.publish-homebrew-formula.result"));
}

#[test]
fn ci_publishes_default_branch_coverage_for_readme_badge() {
    let after_merge = read_repo_file(".github/workflows/after-merge.yml");
    assert!(after_merge.contains("  push:\n    branches: [dev]"));
    // The called workflow can only use permissions granted by its caller.
    let (caller, _) = after_merge
        .split_once("    uses: ./.github/workflows/ci.yml")
        .expect("after-merge.yml should call CI");
    assert!(caller.contains("id-token: write"));

    let workflow = read_repo_file(".github/workflows/ci.yml");
    for expected in [
        "  workflow_call:",
        "if: github.event_name == 'push'",
        "id-token: write",
        "components: llvm-tools-preview",
        "taiki-e/install-action@cargo-llvm-cov",
        "cargo llvm-cov --all-targets --all-features --workspace --locked",
        // Any major: Dependabot raises the pinned version.
        "codecov/codecov-action@v",
        "files: lcov.info",
        "use_oidc: true",
        "fail_ci_if_error: true",
    ] {
        assert!(workflow.contains(expected), "CI is missing {expected}");
    }
}

#[test]
fn ci_rechecks_pull_requests_against_the_updated_base() {
    let after_merge = read_repo_file(".github/workflows/after-merge.yml");
    assert!(after_merge.contains("slowdini/developer-toolkit/actions/recheck-pull-requests@v0"));
    assert!(after_merge.contains("actions: write"));
    assert!(after_merge.contains("pull-requests: read"));

    let ci = read_repo_file(".github/workflows/ci.yml");
    assert!(
        !ci.contains("\n  push:"),
        "only after-merge.yml should trigger CI on push"
    );
    assert!(ci.contains("github.event_name == 'push' && github.sha || github.ref"));
    let (_, test) = ci
        .split_once("name: Test suite")
        .expect("missing Test suite");
    let mut actions = test
        .lines()
        .filter_map(|line| line.trim().strip_prefix("- uses: "));
    assert!(actions.next().unwrap().starts_with("actions/checkout@"));
    assert_eq!(
        actions.next(),
        Some("slowdini/developer-toolkit/actions/merge-base-in@v0")
    );
}

#[test]
fn ci_reports_the_checks_the_rulesets_require() {
    let workflow = read_repo_file(".github/workflows/ci.yml");

    // The rulesets on `dev` and `main` require these checks by job name. A
    // renamed job leaves its check pending, and no pull request can merge.
    for expected in [
        "    branches: [dev, main]",
        "name: Test suite",
        "name: Checks",
        "name: Release guard",
        // Without `always()`, a failed `Test suite` skips `Checks`, and GitHub
        // counts a skipped required check as passed.
        "if: always()",
        "needs: [test]",
        "if: github.base_ref == 'main'",
        "slowdini/developer-toolkit/actions/release-guard@v0",
    ] {
        assert!(workflow.contains(expected), "CI is missing {expected}");
    }
}

#[test]
fn release_pr_body_carries_the_marker_the_tagging_workflow_reads() {
    let release_pr = read_repo_file(".github/workflows/release-pr.yml");
    assert!(release_pr.contains("slowdini/developer-toolkit/actions/open-release-pr@v0"));
    assert!(release_pr.contains("body-file: .github/release-pr-body.md"));

    // While the marker is in the release pull request's body, nobody has
    // written the notes, and `tag-release.yml` uses GitHub's generated notes.
    // The marker appears once, so deleting its line is enough to opt out.
    let body = read_repo_file(".github/release-pr-body.md");
    assert_eq!(body.lines().next(), Some("<!-- release-notes:todo -->"));
    assert_eq!(body.matches("release-notes:todo").count(), 1);

    let tag_release = read_repo_file(".github/workflows/tag-release.yml");
    assert!(tag_release.contains(r#"grep -q "release-notes:todo""#));
}

#[test]
fn native_windows_runtime_and_release_surfaces_are_absent() {
    let platform = "windows";
    let native_markers = [
        format!("cfg!({platform})"),
        format!("#[cfg({platform})]"),
        format!("cfg_attr({platform}"),
        format!("target_os = \"{platform}\""),
        format!("std::os::{platform}"),
        format!("Command::new(\"{}\")", "cmd"),
        format!("core.{}", "longpaths"),
    ];
    let mut rust_sources = rust_sources_under(&repo_root().join("src"));
    rust_sources.extend(rust_sources_under(&repo_root().join("tests")));
    for path in rust_sources {
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("expected to read {}: {err}", path.display()));
        for marker in &native_markers {
            assert!(
                !source.contains(marker),
                "{} still contains native-Windows marker {marker}",
                path.display()
            );
        }
    }

    let ci = read_repo_file(".github/workflows/ci.yml");
    assert!(ci.contains("runs-on: ubuntu-latest"));
    for marker in [
        format!("{platform}-latest"),
        "choco install jq".to_string(),
        "AllowDevelopmentWithoutDevLicense".to_string(),
    ] {
        assert!(!ci.contains(&marker), "CI still contains {marker}");
    }

    let dist = read_repo_file("dist-workspace.toml");
    assert!(dist.contains(r#"installers = ["shell", "homebrew"]"#));
    assert!(
        dist.contains(r#"allow-dirty = ["ci"]"#),
        "cargo-dist must allow the release workflow to omit its unconditional Windows setup"
    );
    assert!(!dist.contains(&format!("{platform}-msvc")));
    assert!(!dist.contains(&format!("{}shell", "power")));

    let release = read_repo_file(".github/workflows/release.yml");
    assert!(!release.contains(&format!("core.{}", "longpaths")));
    assert!(!release.contains(&format!("{}shell", "power")));

    let evals_schema = read_repo_file("schema/evals.schema.json");
    assert!(evals_schema.contains("POSIX shell command"));
    assert!(evals_schema.contains("sh -c"));
}

#[test]
fn cargo_package_excludes_repo_local_authoring_files() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = Command::new(cargo)
        .args(["package", "--list", "--allow-dirty"])
        .current_dir(repo_root())
        .output()
        .expect("cargo package --list should run");

    assert!(
        output.status.success(),
        "cargo package --list failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let files = String::from_utf8(output.stdout).expect("package list should be utf-8");
    for required in [
        "Cargo.lock",
        "Cargo.toml",
        "LICENSE",
        "README.md",
        "assets/readme.png",
        "schema/evals.schema.json",
        "schema/harness-descriptor.schema.json",
        "harnesses/antigravity.toml",
        "harnesses/claude-code.toml",
        "harnesses/cline.toml",
        "harnesses/codex.toml",
        "harnesses/opencode.toml",
        "harnesses/template.toml",
        "harnesses/template-notes.md",
        "src/main.rs",
    ] {
        assert!(
            files.lines().any(|line| line == required),
            "{required} should be packaged"
        );
    }

    // Every shipped guide is discovered by build.rs and embedded in the
    // binary, so packaging must follow the directory rather than a duplicated
    // topic list.
    let guide_dir = repo_root().join("docs/guides");
    for entry in std::fs::read_dir(&guide_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|value| value.to_str()) != Some("md") {
            continue;
        }
        // `cargo package --list` prints forward slashes on every platform.
        let relative = path
            .strip_prefix(repo_root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        assert!(
            files.lines().any(|line| line == relative),
            "{relative} should be packaged"
        );
    }

    for excluded in [
        ".cargo-husky/hooks/pre-commit",
        ".claude/settings.json",
        ".github/workflows/ci.yml",
        "AGENTS.md",
        "CLAUDE.md",
    ] {
        assert!(
            files.lines().all(|line| line != excluded),
            "{excluded} should not be packaged"
        );
    }
}
