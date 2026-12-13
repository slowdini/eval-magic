use serde_json::json;

use super::*;
use crate::workspace::promote::redact::Redactor;

fn roots(entries: &[(&str, &'static str)]) -> Vec<(PathBuf, &'static str)> {
    entries
        .iter()
        .map(|(path, placeholder)| (PathBuf::from(path), *placeholder))
        .collect()
}

#[test]
fn nested_roots_get_the_most_specific_placeholder() {
    let redactor = Redactor::new(
        roots(&[
            ("/h/alex", "<home>"),
            ("/h/alex/.eval-magic", "<workspace>"),
            ("/h/alex/.eval-magic/suite", "<suite>"),
        ]),
        None,
    );

    let text = "a /h/alex/.eval-magic/suite/evals.json b /h/alex/.eval-magic/ws/run.json \
                c /h/alex/notes.txt d";

    assert_eq!(
        redactor.text(text),
        "a <suite>/evals.json b <workspace>/ws/run.json c <home>/notes.txt d"
    );
}

#[test]
fn a_root_does_not_rewrite_a_longer_sibling_path() {
    let redactor = Redactor::new(
        roots(&[("/h/alex/proj", "<codebase>"), ("/h/alex", "<home>")]),
        None,
    );

    assert_eq!(
        redactor.text("/h/alex/project2/x and /h/alex/proj/x and /h/alex/proj, /h/alex/proj.rs"),
        "<home>/project2/x and <codebase>/x and <codebase>, <home>/proj.rs"
    );
    assert_eq!(
        redactor.text("(/h/alex/proj) '/h/alex/proj'"),
        "(<codebase>) '<codebase>'"
    );
}

#[test]
fn a_root_is_not_rewritten_inside_a_longer_path() {
    let redactor = Redactor::new(roots(&[("/var/x", "<workspace>")]), None);

    assert_eq!(
        redactor.text("/private/var/x/a and /var/x/a"),
        "/private/var/x/a and <workspace>/a"
    );
}

#[test]
fn unusable_roots_are_ignored() {
    let redactor = Redactor::new(
        roots(&[
            ("", "<suite>"),
            ("/", "<skill>"),
            ("relative/dir", "<codebase>"),
        ]),
        None,
    );

    assert_eq!(
        redactor.text("/etc/hosts relative/dir/x"),
        "/etc/hosts relative/dir/x"
    );
}

#[test]
fn the_user_name_is_replaced_in_paths_and_ls_columns_only() {
    let redactor = Redactor::new(Vec::new(), Some(Path::new("/Users/dev")));

    let text = "\
-rw-r--r--  1 dev  staff  120 Dec 12 10:01 notes.txt
  drwxr-xr-x@ 4 root dev 128 Dec 12 10:01 dir
-rw-r--r--+ 1 dev  dev  7 Dec 12 10:01 other.txt
the dev branch of /opt/dev/tool and /srv/dev
total 8 dev
";
    assert_eq!(
        redactor.text(text),
        "\
-rw-r--r--  1 <user>  staff  120 Dec 12 10:01 notes.txt
  drwxr-xr-x@ 4 root <user> 128 Dec 12 10:01 dir
-rw-r--r--+ 1 <user>  <user>  7 Dec 12 10:01 other.txt
the dev branch of /opt/<user>/tool and /srv/<user>
total 8 dev
"
    );
    assert_eq!(
        redactor.text("/opt/devtools /opt/dev-x"),
        "/opt/devtools /opt/dev-x"
    );
}

#[test]
fn the_home_directory_is_a_root_and_names_the_user() {
    let redactor = Redactor::new(Vec::new(), Some(Path::new("/Users/alex")));

    assert_eq!(
        redactor.text("/Users/alex/.eval-magic/x and /Users/alex"),
        "<home>/.eval-magic/x and <home>"
    );
}

#[test]
fn a_home_without_a_file_name_names_no_user() {
    let redactor = Redactor::new(Vec::new(), Some(Path::new("/")));

    assert_eq!(redactor.text("/root/x /alex/y"), "/root/x /alex/y");
}

#[test]
fn canonical_and_recorded_forms_are_both_replaced() {
    let tmp = TempDir::new().unwrap();
    let canonical = fs::canonicalize(tmp.path()).unwrap();
    let recorded = tmp.path().to_path_buf();
    let redactor = Redactor::new(vec![(recorded.clone(), "<workspace>")], None);

    let text = format!("{}/a and {}/b", recorded.display(), canonical.display());

    assert_eq!(redactor.text(&text), "<workspace>/a and <workspace>/b");
}

#[test]
fn a_symlinked_root_also_replaces_its_target_form() {
    let tmp = TempDir::new().unwrap();
    if crate::core::fs::skip_without_symlinks(tmp.path(), "a_symlinked_root") {
        return;
    }
    let real = fs::canonicalize(tmp.path()).unwrap().join("real");
    fs::create_dir_all(&real).unwrap();
    let link = tmp.path().join("link");
    crate::core::fs::create_symlink(&real, &link).unwrap();
    let redactor = Redactor::new(vec![(link.clone(), "<workspace>")], None);

    let text = format!("{}/a and {}/b", link.display(), real.display());

    assert_eq!(redactor.text(&text), "<workspace>/a and <workspace>/b");
}

#[test]
fn json_keys_and_values_are_redacted() {
    let redactor = Redactor::new(
        roots(&[("/h/alex/ws", "<workspace>")]),
        Some(Path::new("/h/alex")),
    );
    let value = json!({
        "/h/alex/ws/key": ["/h/alex/ws/a", {"path": "/h/alex/x"}, 3, true, null],
        "plain": "ls: -rw-r--r-- 1 alex staff 1 Jan 1 00:00 f",
        "a_b": "unchanged",
    });

    let redacted = redactor.json(value);

    assert_eq!(
        redacted,
        json!({
            "<workspace>/key": ["<workspace>/a", {"path": "<home>/x"}, 3, true, null],
            "plain": "ls: -rw-r--r-- 1 alex staff 1 Jan 1 00:00 f",
            "a_b": "unchanged",
        })
    );
    let keys: Vec<&String> = redacted.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["<workspace>/key", "plain", "a_b"]);
}
