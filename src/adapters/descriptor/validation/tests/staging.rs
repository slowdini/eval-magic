use super::{MINIMAL, err_of, load_descriptor};

#[test]
fn rejects_slug_template_missing_a_placeholder() {
    let err = err_of(&format!(
        "{MINIMAL}\n[staging]\nslug_template = \"{{prefix}}{{iteration}}-{{condition}}\"\n"
    ));
    assert!(err.contains("staging.slug_template"), "{err}");
    assert!(err.contains("{skill_name}"), "{err}");
}

#[test]
fn rejects_slug_template_and_capability_together() {
    let err = err_of(&format!(
        "{MINIMAL}\n[staging]\nslug_template = \"{{prefix}}{{iteration}}-{{condition}}__{{skill_name}}\"\nslug_capability = \"opencode\"\n"
    ));
    assert!(err.contains("not both"), "{err}");
}

#[test]
fn rejects_slug_that_fails_its_own_stage_name_rules() {
    let err = err_of(&format!(
        "{MINIMAL}\n[staging]\nslug_template = \"{{prefix}}{{iteration}}-{{condition}}__{{skill_name}}\"\nstage_name_pattern = \"^[a-z0-9]+(-[a-z0-9]+)*$\"\nstage_name_max_len = 64\n"
    ));
    assert!(err.contains("stage-name rules"), "{err}");
}

#[test]
fn slug_sample_is_rendered_with_a_blind_key_not_a_condition_name() {
    let source = format!(
        "{MINIMAL}\n[staging]\nslug_template = \"{{prefix}}{{iteration}}-{{condition}}-{{skill_name}}\"\n\
         stage_name_pattern = \"^[a-z0-9]+(-[a-z0-9]+)*$\"\nstage_name_max_len = 64\n"
    );
    if let Err(error) = load_descriptor(&source, "test.toml") {
        panic!("{error}");
    }
}

#[test]
fn rejects_config_dirs_missing_skills_dir_parent() {
    let err = err_of(&MINIMAL.replace("[\".demo\"]", "[\".other\"]"));
    assert!(err.contains("parent of skills_dir"), "{err}");
    assert!(err.contains(".demo"), "{err}");
}

#[test]
fn rejects_stage_name_pattern_that_does_not_compile() {
    let err = err_of(&format!(
        "{MINIMAL}\n[staging]\nstage_name_pattern = \"[unclosed\"\n"
    ));
    assert!(err.contains("does not compile"), "{err}");
}

#[test]
fn neutral_template_uses_the_runtime_prefix_at_lint_time() {
    let source = format!(
        "{MINIMAL}\n[staging]\nslug_template = '{{prefix}}{{skill_name}}'\nstage_name_pattern = '^local-[a-z-]+$'"
    );
    load_descriptor(&source, "test.toml").unwrap();
    let err = err_of(&source.replace("{prefix}{skill_name}", "{skill_name}{prefix}"));
    assert!(err.contains("prefix"), "{err}");
}
