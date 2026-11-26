//! Isolated, read-only app-server requests for titles and review snapshots.
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};
use crossbeam_channel::unbounded;
use serde_json::{Value, json};

use super::write_json_line;

const CODEX_TITLE_INSTRUCTIONS: &str = "Generate a concise title for the user's coding task. Return only a plain title of at most six words. Do not use tools, quotes, markdown, labels, or ending punctuation.";
pub(super) const CODEX_TITLE_MODEL: &str = "gpt-5.6-luna";
const CODEX_TITLE_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) fn codex_title_thread_params(cwd: &Path) -> Value {
    json!({
        "cwd": cwd.display().to_string(),
        "approvalPolicy": "never",
        "approvalsReviewer": "user",
        "sandbox": "read-only",
        "model": CODEX_TITLE_MODEL,
        "serviceName": "michelle-title",
        "baseInstructions": CODEX_TITLE_INSTRUCTIONS,
        "developerInstructions": CODEX_TITLE_INSTRUCTIONS,
        "ephemeral": true
    })
}

pub(super) fn codex_title_turn_params(thread_id: &str, user_message: &str) -> Value {
    json!({
        "threadId": thread_id,
        "input": [{"type": "text", "text": user_message}],
        "approvalPolicy": "never",
        "approvalsReviewer": "user",
        "sandboxPolicy": {"type": "readOnly"},
        "effort": "low",
        "summary": "none",
        "outputSchema": {
            "type": "object",
            "properties": {
                "title": {"type": "string", "minLength": 1, "maxLength": 80}
            },
            "required": ["title"],
            "additionalProperties": false
        }
    })
}

/// Codex app-server can persist a thread name but does not generate one. Match
/// Codex Desktop's client-owned behavior with an isolated ephemeral turn, then
/// hand the result back to the main writer for `thread/name/set`.
pub(super) fn generate_codex_title(
    binary: &Path,
    cwd: &Path,
    prompt: &str,
) -> anyhow::Result<String> {
    let raw = run_codex_one_shot(
        binary,
        cwd,
        "michelle-title",
        codex_title_thread_params(cwd),
        |thread_id| codex_title_turn_params(thread_id, prompt),
        CODEX_TITLE_TIMEOUT,
    )?;
    normalize_codex_title(&raw).ok_or_else(|| anyhow!("Codex returned an empty task title"))
}

pub(crate) fn review_snapshot(
    binary: &Path,
    cwd: &Path,
    model: Option<&str>,
    instructions: &str,
    prompt: &str,
    schema: Value,
) -> anyhow::Result<String> {
    let mut thread_params = codex_title_thread_params(cwd);
    thread_params["serviceName"] = json!("michelle-review");
    thread_params["baseInstructions"] = json!(instructions);
    thread_params["developerInstructions"] = json!(instructions);
    match model {
        Some(model) => thread_params["model"] = json!(model),
        None => {
            thread_params.as_object_mut().unwrap().remove("model");
        }
    }
    run_codex_one_shot(
        binary,
        cwd,
        "michelle-review",
        thread_params,
        |thread_id| {
            let mut params = codex_title_turn_params(thread_id, prompt);
            let params_object = params.as_object_mut().unwrap();
            params_object.remove("effort");
            params_object.insert("outputSchema".to_owned(), schema.clone());
            params
        },
        Duration::from_secs(105),
    )
}

fn run_codex_one_shot(
    binary: &Path,
    cwd: &Path,
    client: &str,
    thread_params: Value,
    turn_params: impl FnOnce(&str) -> Value,
    timeout: Duration,
) -> anyhow::Result<String> {
    let mut turn_params = Some(turn_params);
    let mut command = crate::command_env::command(binary);
    let command = command
        .args(["app-server", "--stdio"])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::command_env::spawn(command).context("failed to start Codex request")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("Codex request stdin is unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("Codex request stdout is unavailable"))?;
    let (messages, message_rx) = unbounded::<Value>();
    let reader = thread::Builder::new()
        .name("michelle-codex-one-shot-reader".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str::<Value>(&line) {
                    let _ = messages.send(value);
                }
            }
        })?;

    let result = (|| -> anyhow::Result<String> {
        write_json_line(
            &mut stdin,
            &json!({
                "method": "initialize",
                "id": 0,
                "params": {
                    "clientInfo": {
                        "name": client,
                        "title": client,
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": {"experimentalApi": true}
                }
            }),
        )?;
        write_json_line(&mut stdin, &json!({"method": "initialized", "params": {}}))?;

        write_json_line(
            &mut stdin,
            &json!({
                "method": "thread/start",
                "id": 1,
                "params": thread_params
            }),
        )?;

        let deadline = Instant::now() + timeout;
        let mut title_thread_id = None::<String>;
        let mut generated = None::<String>;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| anyhow!("Codex request timed out"))?;
            let value = message_rx
                .recv_timeout(remaining)
                .context("Codex request stopped before completion")?;

            if value.get("id").and_then(Value::as_u64) == Some(1) && value.get("method").is_none() {
                if let Some(error) = value.pointer("/error/message").and_then(Value::as_str) {
                    return Err(anyhow!("Codex could not open an isolated thread: {error}"));
                }
                let thread_id = value
                    .pointer("/result/thread/id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("Codex returned no title thread ID"))?
                    .to_owned();
                let Some(turn_params) = turn_params.take() else {
                    continue;
                };
                title_thread_id = Some(thread_id.clone());
                write_json_line(
                    &mut stdin,
                    &json!({
                        "method": "turn/start",
                        "id": 2,
                        "params": turn_params(&thread_id)
                    }),
                )?;
                continue;
            }

            if value.get("id").and_then(Value::as_u64) == Some(2)
                && value.get("method").is_none()
                && let Some(error) = value.pointer("/error/message").and_then(Value::as_str)
            {
                return Err(anyhow!("Codex could not start the request: {error}"));
            }

            if value.get("method").and_then(Value::as_str) == Some("item/completed")
                && value.pointer("/params/threadId").and_then(Value::as_str)
                    == title_thread_id.as_deref()
                && value.pointer("/params/item/type").and_then(Value::as_str)
                    == Some("agentMessage")
                && let Some(text) = value.pointer("/params/item/text").and_then(Value::as_str)
            {
                generated = Some(text.to_owned());
                continue;
            }

            if value.get("method").and_then(Value::as_str) == Some("turn/completed")
                && value.pointer("/params/threadId").and_then(Value::as_str)
                    == title_thread_id.as_deref()
            {
                let status = value
                    .pointer("/params/turn/status")
                    .and_then(Value::as_str)
                    .unwrap_or("failed");
                if status != "completed" {
                    let message = value
                        .pointer("/params/turn/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("the isolated turn did not complete");
                    return Err(anyhow!("Codex request failed: {message}"));
                }
                return generated.ok_or_else(|| anyhow!("Codex returned an empty result"));
            }
        }
    })();

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    result
}

pub(super) fn normalize_codex_title(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let decoded = serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| match value {
            Value::String(title) => Some(title),
            Value::Object(object) => object
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned),
            _ => None,
        });
    let candidate = decoded.as_deref().unwrap_or(raw);
    let line = candidate
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```") && *line != "json")?;
    let line = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line)
        .trim();
    let title = line
        .trim_matches(|character| matches!(character, '"' | '\'' | '`' | '#' | '*' | '_'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title = title.trim_end_matches(['.', ',', ':', ';']).trim();
    if title.is_empty() {
        return None;
    }
    let title = title.chars().take(80).collect::<String>();
    let title = title.trim_end().to_owned();
    (!title.is_empty()).then_some(title)
}
