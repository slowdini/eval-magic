//! What a `Skill` call did besides loading the skill's text.
//!
//! A skill can change the project while it loads. It can run shell commands, whose output replaces
//! them in the text, or start a subagent (`context: fork`), and it can register hooks. The stream
//! names a subagent in the call's result but reports neither of the others, so the text it shows is
//! compared with the skill's own file. See `docs/claude-notes.md`, "Skill calls".

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::adapters::observations::{PositionedInput, PositionedRecord};

const TEXT_HEADER: &str = "Base directory for this skill: ";

/// Whether the call that got its result at this position, a line and a content block, only put the
/// text of `skill` in front of the model. `false` means unproven.
pub(crate) fn only_loaded_text(input: &PositionedInput, skill: &str, result: (u32, u32)) -> bool {
    let Ok(index) = input
        .records
        .binary_search_by_key(&result.0, |record| record.line)
    else {
        return false;
    };
    let launched = blocks(&input.records[index])
        .get(result.1 as usize)
        .is_some_and(|block| block["content"] == format!("Launching skill: {skill}"));
    if !launched {
        return false;
    }

    // A plugin's skill is called `<plugin>:<directory>`.
    let directory = skill.rsplit(':').next().unwrap_or(skill);
    let mut loads = input.records[index + 1..]
        .iter()
        .take_while(|record| !matches!(record_type(record), Some("assistant" | "result")))
        .filter(|record| record.object.get("isSynthetic") == Some(&Value::Bool(true)))
        .flat_map(blocks)
        .filter_map(|block| block["text"].as_str()?.strip_prefix(TEXT_HEADER))
        .filter_map(|text| text.split_once('\n'))
        .map(|(source, text)| (Path::new(source), text))
        .filter(|(source, _)| source.file_name().is_some_and(|name| name == directory))
        .peekable();
    loads.peek().is_some() && loads.all(|(source, text)| is_plain_text_of(source, text))
}

fn record_type(record: &PositionedRecord) -> Option<&str> {
    record.object.get("type")?.as_str()
}

fn blocks(record: &PositionedRecord) -> &[Value] {
    record
        .object
        .get("message")
        .and_then(|message| message["content"].as_array())
        .map_or(&[], Vec::as_slice)
}

/// Whether `text` is what the skill's file says, word for word, and the file declares no hooks.
fn is_plain_text_of(source: &Path, text: &str) -> bool {
    let Ok(file) = fs::read_to_string(source.join("SKILL.md")) else {
        return false;
    };
    let Some(after_opening) = file.strip_prefix("---\n") else {
        return file.trim() == text.trim();
    };
    let Some((frontmatter, body)) = after_opening.split_once("\n---\n") else {
        return false;
    };
    has_no_hooks(frontmatter) && body.trim() == text.trim()
}

/// Whether the frontmatter visibly has no `hooks` key. YAML can write a key in many ways, so this
/// accepts only plain keys that start their line. Once the first one does, an indented line belongs
/// to the key above it.
fn has_no_hooks(frontmatter: &str) -> bool {
    let is_indented = |line: &str| line.starts_with([' ', '\t']);
    let mut lines = frontmatter
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .peekable();
    lines.peek().is_none_or(|first| !is_indented(first))
        && lines.all(|line| {
            is_indented(line)
                || line.starts_with("- ")
                || line
                    .split_once(':')
                    .is_some_and(|(key, _)| is_plain_key(key) && key != "hooks")
        })
}

fn is_plain_key(key: &str) -> bool {
    key.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    const FRONTMATTER: &str = "---\nname: careful-edits\ndescription: Edit with care.\n---\n";
    const BODY: &str = "\n# Careful edits\n\nAsk before you edit.\n";

    /// A skill on disk, and the stream of one call that loaded it.
    struct Load {
        tmp: TempDir,
        records: Vec<Value>,
    }

    impl Load {
        fn of(file: &str, loaded: &str) -> Self {
            let tmp = TempDir::new().unwrap();
            let dir = tmp.path().join("careful-edits");
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("SKILL.md"), file).unwrap();
            let text = format!("Base directory for this skill: {}\n{loaded}", dir.display());
            let records = vec![
                json!({"type": "user", "message": {"content": [{"type": "tool_result",
                    "tool_use_id": "s1", "content": "Launching skill: careful-edits"}]}}),
                json!({"type": "user", "isSynthetic": true,
                    "message": {"content": [{"type": "text", "text": text}]}}),
            ];
            Self { tmp, records }
        }

        fn only_loaded(&self, skill: &str) -> bool {
            let records = (1..)
                .zip(&self.records)
                .map(|(line, record)| PositionedRecord {
                    line,
                    object: record.as_object().unwrap().clone(),
                })
                .collect();
            let input = PositionedInput {
                records,
                gap: None,
                next_line: None,
            };
            only_loaded_text(&input, skill, (1, 0))
        }
    }

    fn unchanged() -> Load {
        Load::of(&format!("{FRONTMATTER}{BODY}"), BODY)
    }

    #[test]
    fn text_that_matches_the_skill_file_shows_a_plain_load() {
        assert!(unchanged().only_loaded("careful-edits"));
        assert!(Load::of(BODY, BODY).only_loaded("careful-edits"));

        let mut plugin = unchanged();
        plugin.records[0]["message"]["content"][0]["content"] =
            json!("Launching skill: my-plugin:careful-edits");
        assert!(plugin.only_loaded("my-plugin:careful-edits"));

        let mut later = unchanged();
        later
            .records
            .insert(1, json!({"type": "system", "subtype": "status"}));
        assert!(later.only_loaded("careful-edits"));
    }

    /// The output of a command that ran during the load replaces the command in the text.
    #[test]
    fn text_that_differs_from_the_skill_file_is_unproven() {
        let file = format!("{FRONTMATTER}\nBranch: !`git switch -c work`\n");
        let load = Load::of(&file, "\nBranch: Switched to a new branch 'work'\n");
        assert!(!load.only_loaded("careful-edits"));

        let missing = unchanged();
        fs::remove_file(missing.tmp.path().join("careful-edits/SKILL.md")).unwrap();
        assert!(!missing.only_loaded("careful-edits"));
    }

    #[test]
    fn a_skill_that_declares_hooks_is_unproven() {
        for frontmatter in [
            "name: careful-edits\nhooks:\n  PostToolUse: []\n",
            "\"hooks\": {}\nname: careful-edits\n",
            "  name: careful-edits\n  hooks: {}\n",
            "# Indented\n\n  name: careful-edits\n  hooks: {}\n",
            "{name: careful-edits, hooks: {}}\n",
            "name: careful-edits\n\"h\\x6foks\": {}\n",
            "name: careful-edits\n? hooks\n: {}\n",
            "name: careful-edits\n!!str hooks: {}\n",
        ] {
            let load = Load::of(&format!("---\n{frontmatter}---\n{BODY}"), BODY);
            assert!(!load.only_loaded("careful-edits"), "{frontmatter}");
        }
        let open = format!("---\nname: careful-edits\n{BODY}");
        assert!(!Load::of(&open, BODY).only_loaded("careful-edits"));
    }

    #[test]
    fn frontmatter_that_only_mentions_hooks_shows_a_plain_load() {
        let frontmatter = "# hooks: none\nname: careful-edits\ndescription: >-\n  Edit with care.\n\n  hooks: carefully.\nwhen_to_use: Writes hooks: carefully.\nallowed-tools:\n- Read\n- Edit\nmetadata:\n  hooks: none\n";
        let load = Load::of(&format!("---\n{frontmatter}---\n{BODY}"), BODY);
        assert!(load.only_loaded("careful-edits"));
    }

    /// `context: fork` runs a subagent that can use every tool it was given.
    #[test]
    fn a_forked_or_failed_load_is_unproven() {
        for result in [
            "Skill \"careful-edits\" completed (forked execution).\n\nResult:\nDone.",
            "Skill \"careful-edits\" launched (forked execution, running in the background).",
            "Shell command failed for pattern \"!`false`\"",
            "Launching skill: other",
        ] {
            let mut load = unchanged();
            load.records[0]["message"]["content"][0]["content"] = json!(result);
            assert!(!load.only_loaded("careful-edits"), "{result}");
        }
    }

    #[test]
    fn only_the_text_that_came_with_the_result_counts() {
        let mut absent = unchanged();
        absent.records.truncate(1);
        assert!(!absent.only_loaded("careful-edits"));

        let mut typed = unchanged();
        typed.records[1]["isSynthetic"] = json!(false);
        assert!(!typed.only_loaded("careful-edits"));

        let mut later_turn = unchanged();
        later_turn
            .records
            .insert(1, json!({"type": "assistant", "message": {"content": []}}));
        assert!(!later_turn.only_loaded("careful-edits"));

        let mut other = unchanged();
        other.records[0]["message"]["content"][0]["content"] = json!("Launching skill: other");
        assert!(!other.only_loaded("other"));
    }
}
