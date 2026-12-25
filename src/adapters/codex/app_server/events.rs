//! Only these app-server fields are eval evidence. In particular the thread
//! preview, echoed prompt, model instructions and account updates never belong
//! in a capture. Project nested fields too, even for familiar event types.

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(super) fn id(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing Codex ID")
}

fn fields(value: &Value, names: &[&str]) -> Value {
    let mut out = json!({});
    for key in names {
        if let Some(v) = value.get(*key).filter(|v| !v.is_object() && !v.is_array()) {
            out[*key] = v.clone();
        }
    }
    out
}

fn array(value: &Value, map: impl Fn(&Value) -> Value) -> Value {
    match value.as_array() {
        Some(values) => Value::Array(values.iter().map(map).collect()),
        None => Value::Null,
    }
}

fn item(raw: &Value) -> Result<Option<Value>> {
    id(&raw["id"])?;
    let names: &[&str] = match id(&raw["type"])? {
        "userMessage" if raw["clientId"].is_string() => &["clientId"],
        "userMessage" => return Ok(None),
        "agentMessage" => &["phase", "delivery", "text"],
        "plan" => &["text"],
        "commandExecution" => &[
            "command",
            "cwd",
            "status",
            "aggregatedOutput",
            "exitCode",
            "durationMs",
        ],
        "fileChange" => &["status"],
        "sleep" => &["durationMs"],
        "mcpToolCall" => &["server", "tool", "status", "durationMs"],
        "dynamicToolCall" => &["namespace", "tool", "status", "success", "durationMs"],
        "collabAgentToolCall" => &["tool", "status"],
        "webSearch" => &["query"],
        "imageView" => &["path"],
        _ => &[],
    };
    let mut out = fields(raw, names);
    out["type"] = raw["type"].clone();
    out["id"] = raw["id"].clone();
    if raw["type"] == "agentMessage" && raw.get("questions").is_some() {
        out["questions"] = array(&raw["questions"], |q| {
            let mut result = fields(q, &["title"]);
            result["options"] = array(&q["options"], |s| json!(s.as_str()));
            result
        });
    }
    if raw["type"] == "userMessage" {
        out["content"] = array(&raw["content"], |part| fields(part, &["type", "text"]));
    }
    if raw["type"] == "fileChange" {
        out["changes"] = array(&raw["changes"], |change| {
            let mut result = fields(change, &["path", "diff"]);
            result["kind"] = fields(&change["kind"], &["type", "move_path"]);
            result
        });
    }
    Ok(Some(out))
}

const COUNTERS: &[&str] = &[
    "totalTokens",
    "inputTokens",
    "cachedInputTokens",
    "cacheWriteInputTokens",
    "outputTokens",
    "reasoningOutputTokens",
];

/// Unrelated threads may notify while this turn runs. Their *requests* must
/// never be mistaken for the current turn's, even if an ID happens to match.
pub(super) fn project(
    message: &Value,
    thread: &str,
    turn: &str,
    resuming: bool,
) -> Result<Option<Value>> {
    let method = id(&message["method"])?;
    ensure!(
        message.get("result").is_none() && message.get("error").is_none(),
        "invalid Codex event"
    );
    let p = &message["params"];
    let request = message.get("id");
    if p["threadId"].as_str().is_some_and(|t| t != thread) {
        ensure!(request.is_none(), "request for a different Codex thread");
        return Ok(None);
    }
    let mut envelope = fields(message, &["method", "emittedAtMs"]);
    if let Some(request_id) = request {
        ensure!(
            matches!(
                method,
                "item/tool/requestUserInput"
                    | "item/fileChange/requestApproval"
                    | "item/commandExecution/requestApproval"
                    | "item/permissions/requestApproval"
            ),
            "unsupported Codex server request"
        );
        ensure!(
            request_id.is_i64() || id(request_id).is_ok_and(|s| s.len() <= 256),
            "invalid Codex request ID"
        );
        envelope["id"] = request_id.clone();
    }
    let mut params = fields(p, &["threadId", "turnId"]);
    match method {
        "turn/started" | "turn/completed" => {
            ensure!(
                p["turn"]["id"] == turn && p.get("turnId").is_none_or(|id| id == turn),
                "conflicting Codex turn ID"
            );
            params["turn"] = fields(
                &p["turn"],
                &["id", "status", "startedAt", "completedAt", "durationMs"],
            );
        }
        "item/started" | "item/completed" => {
            ensure!(p["turnId"] == turn, "conflicting Codex item turn ID");
            let Some(item) = item(&p["item"])? else {
                return Ok(None);
            };
            params = fields(p, &["threadId", "turnId", "startedAtMs", "completedAtMs"]);
            params["item"] = item;
        }
        "thread/tokenUsage/updated" => {
            // Resume re-announces the previous turn's cumulative usage,
            // even with excludeTurns. It is not evidence for the new turn.
            if resuming && p["threadId"] == thread && id(&p["turnId"])? != turn {
                return Ok(None);
            }
            ensure!(p["turnId"] == turn, "conflicting Codex usage turn ID");
            let usage = &p["tokenUsage"];
            params["tokenUsage"] = json!({"total":fields(&usage["total"],COUNTERS),
                "last":fields(&usage["last"],COUNTERS)});
        }
        "thread/settings/updated" => {
            params["threadSettings"] = json!({"collaborationMode":fields(
                &p["threadSettings"]["collaborationMode"],&["mode"])});
        }
        "hook/started" | "hook/completed" => {
            ensure!(
                p["turnId"].is_null() || p["turnId"] == turn,
                "conflicting Codex hook turn ID"
            );
            let run = &p["run"];
            params["run"] = fields(
                run,
                &[
                    "id",
                    "eventName",
                    "status",
                    "startedAt",
                    "completedAt",
                    "durationMs",
                ],
            );
            params["run"]["entries"] = array(&run["entries"], |e| fields(e, &["kind", "text"]));
        }
        "serverRequest/resolved" => {
            params = fields(p, &["threadId", "requestId"]);
        }
        "item/tool/requestUserInput"
        | "item/commandExecution/requestApproval"
        | "item/fileChange/requestApproval"
        | "item/permissions/requestApproval" => {
            ensure!(p["turnId"] == turn, "conflicting Codex request turn ID");
            request.context("missing Codex request ID")?;
            params = fields(
                p,
                &[
                    "threadId",
                    "turnId",
                    "itemId",
                    "isBlocking",
                    "autoResolutionMs",
                ],
            );
            if method == "item/tool/requestUserInput" {
                params["questions"] = array(&p["questions"], |q| {
                    let mut question =
                        fields(q, &["id", "question", "header", "isOther", "isSecret"]);
                    question["options"] =
                        array(&q["options"], |o| fields(o, &["label", "description"]));
                    question
                });
            }
        }
        _ => return Ok(None),
    }
    ensure!(p["threadId"] == thread, "invalid Codex thread ID");
    envelope["params"] = params;
    Ok(Some(envelope))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projected(method: &str, params: Value) -> Value {
        let event = json!({"method":method, "emittedAtMs":15,"params":params,"trace":"omitted"});
        let out = project(&event, "th", "tu", false).unwrap().unwrap();
        assert_eq!(out["emittedAtMs"], 15);
        assert!(!out.to_string().contains("omitted"));
        out["params"].clone()
    }

    #[test]
    fn captures_evidence_without_copying_nested_configuration_or_extra_fields() {
        let settings = projected(
            "thread/settings/updated",
            json!({"threadId":"th","threadSettings":{
            "collaborationMode":{"mode":"plan","settings":{"developer_instructions":"omitted"}}}}),
        );
        assert_eq!(
            settings["threadSettings"],
            json!({"collaborationMode":{"mode":"plan"}})
        );
        let hooks = projected(
            "hook/completed",
            json!({"threadId":"th","turnId":"tu","run":{
            "id":"guard","status":"blocked","sourcePath":"omitted",
            "entries":[{"text":"blocked","kind":"feedback","details":"omitted"}]}}),
        );
        assert_eq!(hooks["run"]["entries"][0]["text"], "blocked");
        let usage = projected(
            "thread/tokenUsage/updated",
            json!({"threadId":"th","turnId":"tu",
            "tokenUsage":{"total":{"totalTokens":130,"extra":"omitted"},"last":{"totalTokens":10}}}),
        );
        assert_eq!(usage["tokenUsage"]["total"]["totalTokens"], 130);
    }

    #[test]
    fn preserves_typed_questions_and_patch_details() {
        let message = projected(
            "item/completed",
            json!({"threadId":"th","turnId":"tu","completedAtMs":12,
            "item":{"type":"agentMessage","id":"q","phase":"final_answer","delivery":"async",
            "questions":[{"title":"Plan?","options":["yes","no"],"other":"omitted"}]}}),
        );
        assert_eq!(message["completedAtMs"], 12);
        assert_eq!(
            message["item"]["questions"][0]["options"],
            json!(["yes", "no"])
        );
        let patch = projected(
            "item/started",
            json!({"threadId":"th","turnId":"tu",
            "item":{"type":"fileChange","id":"f","changes":[{"path":"a","kind":{
                "type":"update","move_path":"b","extra":"omitted"},"diff":"+a"}]}}),
        );
        assert_eq!(patch["item"]["changes"][0]["kind"]["move_path"], "b");
    }
}
