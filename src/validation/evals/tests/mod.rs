//! Unit tests for `validate_evals_config`, split by the part of the config they cover.

use super::validate_evals_config;
use crate::core::Assertion;
use serde_json::{Value, json};

/// The minimal valid config the cases below mutate.
fn base() -> Value {
    json!({
        "skill_name": "demo",
        "codebase": { "path": "." },
        "evals": [
            {
                "id": "e1",
                "prompt": "do the thing",
                "expected_output": "the thing is done"
            }
        ]
    })
}

mod command_check;
mod config;
mod conversation;
mod diff_scope;
mod files_commit;
mod interaction;
mod judges_and_weights;
mod transcript_checks;
