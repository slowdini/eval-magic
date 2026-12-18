//! The authored command assertion and its optional tree selection.

use std::collections::BTreeMap;

use serde::de::IntoDeserializer;
use serde::{Deserialize, Serialize};

/// Which captured Git state to grade in a disposable checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultTree {
    /// Captured checkout contents, including uncommitted work.
    Working,
    /// Only commits outside the recorded baseline history.
    Committed,
}

/// A runner-owned command assertion evaluated against the final task environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionCommandCheck {
    pub id: String,
    /// Omission runs the check in the original task environment.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_result"
    )]
    pub result: Option<ResultTree>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_files: Option<Vec<String>>,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matrix: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expect_exit_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect_stdout: Option<String>,
    /// Longest the command may run, in seconds, per run (so per matrix cell). Absent means 1800.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// An exit code that means "could not run" rather than "failed", for a command that checks
    /// its own dependencies. Must differ from `expect_exit_code`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable_exit_code: Option<i32>,
    /// How much this result counts toward `pass_rate`; absent means 1, and 0 records the result
    /// without counting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

fn is_zero(value: &i32) -> bool {
    *value == 0
}

/// Only omission selects the live root. Deserialize a string first because
/// Serde also accepts a single-key object for a unit enum variant.
fn deserialize_result<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ResultTree>, D::Error> {
    let name = String::deserialize(deserializer)?;
    ResultTree::deserialize(name.into_deserializer()).map(Some)
}
