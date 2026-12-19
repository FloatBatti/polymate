//! Claude Code's subagents as the `gentle-agents` activity document
//! ([`crate::activity`]), the one Gentle Shell publishes for Pi's helpers, so
//! the Helpers chip and the Agents panel show them the same way.
//!
//! Claude Code reports each subagent with `system` records (`task_started`,
//! `task_progress`, `task_updated`, `task_notification`) keyed by `task_id`,
//! and streams the subagent's own messages as `assistant` and `user` records
//! whose `parent_tool_use_id` is the `Agent` call that started it. Other
//! tasks (background shell commands) are not helpers and stay out.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::activity::{SCHEMA, is_active_status};

/// Thread items kept per helper; older ones are counted as dropped.
const MAX_ITEMS: usize = 200;
/// Characters kept of one tool's output.
const MAX_OUTPUT: usize = 4000;
/// Helpers kept per session, oldest finished ones forgotten first.
const MAX_TASKS: usize = 50;

#[derive(Default)]
pub(super) struct Helpers {
    tasks: Vec<Task>,
    changed: bool,
}

struct Task {
    id: String,
    /// The `Agent` call that started it: its records' `parent_tool_use_id`.
    call: String,
    agent: String,
    label: Option<String>,
    prompt: Option<String>,
    status: String,
    created_at: u64,
    ended_at: Option<u64>,
    last_step: Option<String>,
    last_activity_at: u64,
    turns: u64,
    tool_calls: u64,
    error: Option<String>,
    /// The model its own messages name.
    model: Option<String>,
    /// Tokens so far, as Claude Code's progress records count them.
    tokens: Option<u64>,
    items: Vec<Value>,
    dropped: u64,
    /// Assistant message ids seen: one turn each.
    messages: Vec<String>,
    /// Each tool call's item, as its position counted from the first item
    /// ever (dropped ones included).
    tools: HashMap<String, u64>,
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// The activity status for Claude Code's.
fn status(raw: &str) -> String {
    match raw {
        "pending" => "queued",
        "killed" | "stopped" => "cancelled",
        other => other,
    }
    .to_string()
}

/// A tool result's content as text.
pub(super) fn output(content: &Value) -> String {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    match text.char_indices().nth(MAX_OUTPUT) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

impl Task {
    /// The running total a progress or final record reports; it only grows.
    fn count_tokens(&mut self, record: &Value) {
        if let Some(total) = record["usage"]["total_tokens"].as_u64() {
            self.tokens = Some(self.tokens.unwrap_or(0).max(total));
        }
    }

    fn push(&mut self, item: Value) {
        self.items.push(item);
        if self.items.len() > MAX_ITEMS {
            self.items.remove(0);
            self.dropped += 1;
        }
    }

    fn end(&mut self, raw: &str, at: Option<u64>) {
        self.status = status(raw);
        if !is_active_status(&self.status) {
            self.ended_at = self.ended_at.or(at).or(Some(now_ms()));
            // A tool still marked running when its helper ended never finished.
            for item in &mut self.items {
                if item["running"] == true {
                    item["running"] = false.into();
                }
            }
        }
    }

    fn document(&self) -> Value {
        json!({
            "summary": {
                "id": self.id,
                "agent": self.agent,
                "label": self.label,
                "prompt": self.prompt,
                "status": self.status,
                "createdAt": self.created_at,
                "startedAt": self.created_at,
                "endedAt": self.ended_at,
                "lastStep": self.last_step,
                "lastActivityAt": self.last_activity_at,
                "turns": self.turns,
                "toolCalls": self.tool_calls,
                "error": self.error,
                "model": self.model,
                "tokens": self.tokens,
            },
            "thread": {"dropped": self.dropped, "items": self.items},
        })
    }
}

impl Helpers {
    fn task(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    /// A `system` record about a task.
    pub(super) fn system(&mut self, record: &Value) {
        let Some(id) = record["task_id"].as_str() else {
            return;
        };
        let now = now_ms();
        match record["subtype"].as_str() {
            Some("task_started") => {
                // Background shell commands are tasks too, not helpers.
                let agent =
                    record["task_type"] == "local_agent" || record["subagent_type"].is_string();
                if !agent || self.task(id).is_some() {
                    return;
                }
                self.tasks.push(Task {
                    id: id.to_string(),
                    call: record["tool_use_id"].as_str().unwrap_or_default().into(),
                    agent: record["subagent_type"]
                        .as_str()
                        .unwrap_or("general-purpose")
                        .into(),
                    label: record["description"].as_str().map(str::to_string),
                    prompt: record["prompt"].as_str().map(str::to_string),
                    status: "running".into(),
                    created_at: now,
                    ended_at: None,
                    last_step: Some("Starting".into()),
                    last_activity_at: now,
                    turns: 0,
                    tool_calls: 0,
                    error: None,
                    model: None,
                    tokens: None,
                    items: Vec::new(),
                    dropped: 0,
                    messages: Vec::new(),
                    tools: HashMap::new(),
                });
                self.forget_old();
            }
            Some("task_progress") => {
                let Some(task) = self.task(id) else { return };
                if let Some(step) = record["description"].as_str() {
                    task.last_step = Some(step.to_string());
                }
                if let Some(uses) = record["usage"]["tool_uses"].as_u64() {
                    task.tool_calls = task.tool_calls.max(uses);
                }
                task.count_tokens(record);
                task.last_activity_at = now;
            }
            Some("task_updated") => {
                let Some(task) = self.task(id) else { return };
                let patch = &record["patch"];
                if let Some(raw) = patch["status"].as_str() {
                    task.end(raw, patch["end_time"].as_u64());
                }
                if let Some(error) = patch["error"].as_str() {
                    task.error = Some(error.to_string());
                }
                task.last_activity_at = now;
            }
            Some("task_notification") => {
                let Some(task) = self.task(id) else { return };
                let raw = record["status"].as_str().unwrap_or("completed");
                task.end(raw, None);
                task.count_tokens(record);
                let summary = record["summary"].as_str().filter(|s| !s.trim().is_empty());
                if task.status == "failed" && task.error.is_none() {
                    task.error = summary.map(str::to_string);
                }
                // A subagent's last answer often arrives only here: it ends
                // the thread unless the thread already ends with it.
                if let Some(summary) = summary
                    && task.status == "completed"
                    && task.items.last().is_none_or(|last| {
                        last["kind"] != "text" || last["text"].as_str() != Some(summary)
                    })
                {
                    task.push(json!({"kind": "text", "text": summary}));
                }
                task.last_activity_at = now;
            }
            _ => return,
        }
        self.changed = true;
    }

    /// An `assistant` or `user` record inside the subagent that `parent`
    /// started.
    pub(super) fn child(&mut self, parent: &str, record: &Value) {
        let Some(task) = self.tasks.iter_mut().find(|task| task.call == parent) else {
            return;
        };
        let message = &record["message"];
        let blocks = message["content"].as_array().into_iter().flatten();
        match record["type"].as_str() {
            Some("assistant") => {
                if let Some(model) = message["model"].as_str().filter(|m| !m.is_empty()) {
                    task.model = Some(model.to_string());
                }
                if let Some(id) = message["id"].as_str()
                    && !task.messages.iter().any(|seen| seen == id)
                {
                    task.messages.push(id.to_string());
                    task.turns += 1;
                }
                for block in blocks {
                    match block["type"].as_str() {
                        Some("text") => {
                            let text = block["text"].as_str().unwrap_or_default();
                            if !text.trim().is_empty() {
                                task.push(json!({"kind": "text", "text": text}));
                                task.last_step = Some("Writing".into());
                            }
                        }
                        Some("thinking") => {
                            let text = block["thinking"].as_str().unwrap_or_default();
                            if !text.trim().is_empty() {
                                task.push(json!({"kind": "thinking", "text": text}));
                            }
                        }
                        Some("tool_use") => {
                            let name = block["name"].as_str().unwrap_or_default();
                            let position = task.dropped + task.items.len() as u64;
                            task.push(json!({
                                "kind": "tool",
                                "name": name,
                                "args": block["input"].to_string(),
                                "running": true,
                                "isError": false,
                            }));
                            if let Some(call) = block["id"].as_str() {
                                task.tools.insert(call.to_string(), position);
                            }
                            task.tool_calls = task.tool_calls.max(task.tools.len() as u64);
                            task.last_step = Some(name.to_string());
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for block in blocks.filter(|block| block["type"] == "tool_result") {
                    let Some(position) = block["tool_use_id"]
                        .as_str()
                        .and_then(|call| task.tools.get(call))
                        .copied()
                    else {
                        continue;
                    };
                    let Some(item) = position
                        .checked_sub(task.dropped)
                        .and_then(|index| task.items.get_mut(index as usize))
                    else {
                        continue;
                    };
                    item["running"] = false.into();
                    item["isError"] = block["is_error"].as_bool().unwrap_or(false).into();
                    item["output"] = output(&block["content"]).into();
                }
            }
            _ => return,
        }
        task.last_activity_at = now_ms();
        self.changed = true;
    }

    /// Keep at most [`MAX_TASKS`], forgetting the oldest finished first.
    fn forget_old(&mut self) {
        while self.tasks.len() > MAX_TASKS {
            let index = self
                .tasks
                .iter()
                .position(|task| !is_active_status(&task.status))
                .unwrap_or(0);
            self.tasks.remove(index);
        }
    }

    /// Whether one still works.
    pub(super) fn active(&self) -> bool {
        self.tasks.iter().any(|task| is_active_status(&task.status))
    }

    /// The activity document when something changed since the last one.
    pub(super) fn take(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let count = |wanted: &str| {
            self.tasks
                .iter()
                .filter(|task| task.status == wanted)
                .count()
        };
        let finished = self
            .tasks
            .iter()
            .filter(|task| !is_active_status(&task.status))
            .count();
        let document = json!({
            "schema": SCHEMA,
            "summary": {
                "running": count("running"),
                "queued": count("queued"),
                "waiting": count("waiting"),
                "finished": finished,
            },
            "tasks": self.tasks.iter().map(Task::document).collect::<Vec<_>>(),
        });
        Some(document.to_string())
    }
}
