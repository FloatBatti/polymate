//! Claude Code's own task list (`TaskCreate`, `TaskUpdate`, `TaskList`, and
//! the older `TodoWrite`), followed call by call from its records so a Claude
//! Code tab shows the same Tasks list as a Gentle Shell one: the snapshot
//! [`TaskList::details`] gives is the one Gentle Shell's `todo` results carry
//! ([`crate::tools::todo_tasks`]).
//!
//! Each call says only what it changes, so the list is kept here. Stdout
//! records and saved ones differ only in the structured result's key
//! (`tool_use_result`, `toolUseResult`). A failed call changes nothing.

use std::collections::HashMap;

use serde_json::{Value, json};

const CREATE: &str = "TaskCreate";
const UPDATE: &str = "TaskUpdate";
const LIST: &str = "TaskList";
const TODO_WRITE: &str = "TodoWrite";

/// The calls that tell what the list holds.
const TOOLS: [&str; 4] = [CREATE, UPDATE, LIST, TODO_WRITE];

/// A conversation's task list, as its successful calls left it.
#[derive(Default)]
pub(super) struct TaskList {
    tasks: Vec<Task>,
    /// Each task call still waiting for its result: its tool and input.
    calls: HashMap<String, (String, Value)>,
}

#[derive(Default)]
struct Task {
    /// Claude Code's id; empty when it gave none (`TodoWrite`).
    id: String,
    subject: String,
    /// As Claude Code says it: `pending`, `in_progress` or `completed`.
    status: String,
    active_form: Option<String>,
}

impl TaskList {
    /// Follow one `assistant` or `user` record, a subagent's too (it shares
    /// the session's list). Gives each successful task call it ends, by call
    /// id, with the result details that show the list as that call left it.
    pub(super) fn record(&mut self, record: &Value) -> Vec<(String, Value)> {
        let blocks = record["message"]["content"].as_array();
        let blocks = |kind: &'static str| {
            blocks
                .into_iter()
                .flatten()
                .filter(move |block| block["type"] == kind)
        };
        let mut ended = Vec::new();
        match record["type"].as_str() {
            Some("assistant") => {
                for call in blocks("tool_use") {
                    if let (Some(id), Some(tool)) = (call["id"].as_str(), call["name"].as_str())
                        && TOOLS.contains(&tool)
                    {
                        self.calls
                            .insert(id.into(), (tool.into(), call["input"].clone()));
                    }
                }
            }
            Some("user") => {
                // One structured result a record: with several calls ended in
                // it, whose it is can't be told.
                let structured = if blocks("tool_result").count() == 1 {
                    ["tool_use_result", "toolUseResult"]
                        .into_iter()
                        .map(|key| &record[key])
                        .find(|result| !result.is_null())
                        .unwrap_or(&Value::Null)
                } else {
                    &Value::Null
                };
                for result in blocks("tool_result") {
                    let Some((id, (tool, input))) = result["tool_use_id"]
                        .as_str()
                        .and_then(|id| self.calls.remove_entry(id))
                    else {
                        continue;
                    };
                    // A failure's structured result is the error's text.
                    if result["is_error"] != true
                        && !structured.is_string()
                        && self.apply(&tool, &input, structured, &result["content"])
                    {
                        ended.push((id, self.details()));
                    }
                }
            }
            _ => {}
        }
        ended
    }

    /// Follow every record of a saved conversation.
    pub(super) fn read(&mut self, text: &str) {
        for line in text.lines() {
            // Most lines are about something else: they are not parsed.
            let about = TOOLS.iter().any(|tool| line.contains(tool))
                || (!self.calls.is_empty() && line.contains("tool_result"));
            if about && let Ok(record) = serde_json::from_str(line) {
                self.record(&record);
            }
        }
    }

    /// Forget the list; whether there was one.
    pub(super) fn clear(&mut self) -> bool {
        self.calls.clear();
        !std::mem::take(&mut self.tasks).is_empty()
    }

    /// The list as a Gentle Shell `todo` result's details.
    pub(super) fn details(&self) -> Value {
        let tasks: Vec<Value> = self
            .tasks
            .iter()
            .map(|task| {
                let status = match task.status.as_str() {
                    "completed" => "done",
                    "in_progress" => "in_progress",
                    // One waiting for another is not `blocked`, which the app
                    // shows as needing the user.
                    _ => "pending",
                };
                let note = task
                    .active_form
                    .as_ref()
                    .filter(|_| status == "in_progress");
                json!({"title": task.subject, "status": status, "note": note})
            })
            .collect();
        json!({"gentleTodo": {"tasks": tasks}})
    }

    /// Apply a successful call from its `structured` result, or from its
    /// `input` and the text of its `content` where an older record has none;
    /// whether it said anything about the list.
    fn apply(&mut self, tool: &str, input: &Value, structured: &Value, content: &Value) -> bool {
        match tool {
            CREATE => {
                let created = &structured["task"];
                let Some(subject) = text(&created["subject"]).or_else(|| text(&input["subject"]))
                else {
                    return false;
                };
                let id = id(&created["id"])
                    .or_else(|| created_id(&super::helpers::output(content)))
                    .unwrap_or_default();
                // A finished batch goes as the next one starts. An id given
                // out again means Claude Code started its list over.
                if self.tasks.iter().all(|task| task.status == "completed")
                    || (!id.is_empty() && self.tasks.iter().any(|task| task.id == id))
                {
                    self.tasks.clear();
                }
                self.tasks.push(Task {
                    id,
                    subject,
                    status: "pending".into(),
                    active_form: text(&input["activeForm"]),
                });
                true
            }
            UPDATE => {
                if structured["success"] == false {
                    return false;
                }
                let Some(id) = id(&input["taskId"]) else {
                    return false;
                };
                let Some(at) = self.tasks.iter().position(|task| task.id == id) else {
                    return false;
                };
                let status =
                    text(&structured["statusChange"]["to"]).or_else(|| text(&input["status"]));
                if status.as_deref() == Some("deleted") {
                    self.tasks.remove(at);
                    return true;
                }
                let task = &mut self.tasks[at];
                if let Some(status) = status {
                    task.status = status;
                }
                if let Some(subject) = text(&input["subject"]) {
                    task.subject = subject;
                }
                if let Some(form) = text(&input["activeForm"]) {
                    task.active_form = Some(form);
                }
                true
            }
            LIST => {
                let Some(tasks) = structured["tasks"].as_array() else {
                    return false;
                };
                let mut known = std::mem::take(&mut self.tasks);
                self.tasks = tasks
                    .iter()
                    .filter_map(|task| {
                        let id = id(&task["id"])?;
                        // The active form is not in the answer.
                        let active_form = known
                            .iter_mut()
                            .find(|task| task.id == id)
                            .and_then(|task| task.active_form.take());
                        Some(Task {
                            id,
                            subject: text(&task["subject"])?,
                            status: text(&task["status"]).unwrap_or_default(),
                            active_form,
                        })
                    })
                    .collect();
                true
            }
            TODO_WRITE => {
                let Some(todos) = structured["newTodos"]
                    .as_array()
                    .or_else(|| input["todos"].as_array())
                else {
                    return false;
                };
                self.tasks = todos
                    .iter()
                    .filter_map(|todo| {
                        Some(Task {
                            subject: text(&todo["content"])?,
                            status: text(&todo["status"]).unwrap_or_default(),
                            active_form: text(&todo["activeForm"]),
                            ..Task::default()
                        })
                    })
                    .collect();
                true
            }
            _ => false,
        }
    }
}

/// What a task call's card says it did, as Gentle Shell's `todo` says its
/// `action`: `create · Write the tests`, `#3 · in progress`. `None` for any
/// other tool.
pub(super) fn action(tool: &str, input: &Value) -> Option<String> {
    let task = || id(&input["taskId"]).map_or_else(|| "update".into(), |id| format!("#{id}"));
    let (what, detail) = match tool {
        CREATE => ("create".to_string(), text(&input["subject"])),
        UPDATE => (
            task(),
            text(&input["status"])
                .map(|status| status.replace('_', " "))
                .or_else(|| text(&input["subject"])),
        ),
        LIST => ("list".into(), None),
        TODO_WRITE => ("write".into(), None),
        _ => return None,
    };
    Some(match detail {
        Some(detail) => format!("{what} · {detail}"),
        None => what,
    })
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// A task id: Claude Code writes them as strings, models at times as numbers.
fn id(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        _ => text(value),
    }
}

/// The id in `Task #3 created successfully: …`.
fn created_id(text: &str) -> Option<String> {
    let id = text.split_once('#')?.1.split_whitespace().next()?;
    Some(id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Make one call and end it: `structured` is its `tool_use_result`
    /// (null: an older record without one).
    fn call(list: &mut TaskList, tool: &str, input: Value, text: &str, structured: Value) -> bool {
        let id = "call";
        list.record(&json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": tool, "input": input},
        ]}}));
        let mut result = json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": text},
        ]}});
        if !structured.is_null() {
            result["tool_use_result"] = structured;
        }
        let ended = list.record(&result);
        if let Some((ended, details)) = ended.first() {
            assert_eq!(ended, id);
            assert_eq!(*details, list.details());
        }
        !ended.is_empty()
    }

    fn create(list: &mut TaskList, id: &str, subject: &str) -> bool {
        call(
            list,
            CREATE,
            json!({"subject": subject, "description": "d", "activeForm": format!("Doing {subject}")}),
            "",
            json!({"task": {"id": id, "subject": subject}}),
        )
    }

    fn update(list: &mut TaskList, id: &str, change: Value) -> bool {
        let mut input = change;
        input["taskId"] = json!(id);
        call(
            list,
            UPDATE,
            input,
            "",
            json!({"success": true, "taskId": id, "updatedFields": []}),
        )
    }

    /// The list as the app reads it: `title:status:note`.
    fn shown(list: &TaskList) -> Vec<String> {
        crate::tools::todo_tasks(&list.details())
            .unwrap()
            .into_iter()
            .map(|task| {
                format!(
                    "{}:{}:{}",
                    task.title,
                    task.status,
                    task.note.unwrap_or_default()
                )
            })
            .collect()
    }

    #[test]
    fn tasks_are_created_updated_and_deleted() {
        let mut list = TaskList::default();
        assert!(create(&mut list, "1", "Build"));
        assert!(create(&mut list, "2", "Test"));
        assert_eq!(shown(&list), ["Build:pending:", "Test:pending:"]);
        assert!(update(&mut list, "1", json!({"status": "in_progress"})));
        assert_eq!(
            shown(&list),
            ["Build:in_progress:Doing Build", "Test:pending:"]
        );
        update(&mut list, "1", json!({"status": "completed"}));
        update(
            &mut list,
            "2",
            json!({"subject": "Test it", "activeForm": "Testing", "status": "in_progress"}),
        );
        assert_eq!(shown(&list), ["Build:done:", "Test it:in_progress:Testing"]);
        update(&mut list, "2", json!({"status": "deleted"}));
        assert_eq!(shown(&list), ["Build:done:"]);
        // A task the list never heard of changes nothing.
        assert!(!update(&mut list, "9", json!({"status": "completed"})));
        assert_eq!(shown(&list), ["Build:done:"]);
    }

    /// `blocked` asks for the user in the app (an amber ring, a notice that
    /// stays): a task that only waits for another one is pending.
    #[test]
    fn a_task_that_waits_for_another_is_pending() {
        let mut list = TaskList::default();
        create(&mut list, "1", "A");
        create(&mut list, "2", "B");
        assert!(update(&mut list, "2", json!({"addBlockedBy": ["1"]})));
        assert_eq!(shown(&list), ["A:pending:", "B:pending:"]);
    }

    #[test]
    fn task_list_and_todo_write_replace_the_list() {
        let mut list = TaskList::default();
        create(&mut list, "1", "Old");
        create(&mut list, "2", "Kept");
        assert!(call(
            &mut list,
            LIST,
            json!({}),
            "",
            json!({"tasks": [
                {"id": "2", "subject": "Kept", "status": "in_progress", "blockedBy": []},
                {"id": "5", "subject": "Next", "status": "pending", "blockedBy": ["2"]},
            ]}),
        ));
        // TaskList does not repeat the active form: the known one stays.
        assert_eq!(
            shown(&list),
            ["Kept:in_progress:Doing Kept", "Next:pending:"]
        );
        // Without a structured result it says nothing the list can use.
        assert!(!call(
            &mut list,
            LIST,
            json!({}),
            "#2 [pending] Kept",
            Value::Null
        ));
        assert_eq!(shown(&list).len(), 2);

        let todos = json!([
            {"content": "One", "status": "completed", "activeForm": "Doing one"},
            {"content": "Two", "status": "in_progress", "activeForm": "Doing two"},
        ]);
        let expected = ["One:done:", "Two:in_progress:Doing two"];
        assert!(call(
            &mut list,
            TODO_WRITE,
            json!({"todos": []}),
            "",
            json!({"oldTodos": [], "newTodos": todos}),
        ));
        assert_eq!(shown(&list), expected);
        // An older record has only what was asked.
        list.clear();
        assert!(call(
            &mut list,
            TODO_WRITE,
            json!({"todos": todos}),
            "ok",
            Value::Null
        ));
        assert_eq!(shown(&list), expected);
    }

    #[test]
    fn a_failed_call_changes_nothing() {
        let mut list = TaskList::default();
        create(&mut list, "1", "Build");
        let failed = |list: &mut TaskList, tool: &str, input: Value| {
            list.record(&json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "f", "name": tool, "input": input},
            ]}}));
            list.record(
                &json!({"type": "user", "tool_use_result": "Error: InputValidationError",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "f",
                    "is_error": true, "content": "<tool_use_error>InputValidationError</tool_use_error>"}]}}),
            )
        };
        assert!(failed(&mut list, CREATE, json!({"tasks": "[]", "subject": "No"})).is_empty());
        assert!(
            failed(
                &mut list,
                UPDATE,
                json!({"taskId": "1", "status": "deleted"})
            )
            .is_empty()
        );
        assert!(
            failed(
                &mut list,
                TODO_WRITE,
                json!({"todos": [{"content": "x", "status": "pending"}]})
            )
            .is_empty()
        );
        // An update Claude Code turned down without calling it an error.
        assert!(!call(
            &mut list,
            UPDATE,
            json!({"taskId": "1", "status": "completed"}),
            "Task not found",
            json!({"success": false, "taskId": "1", "updatedFields": [], "error": "Task not found"}),
        ));
        assert_eq!(shown(&list), ["Build:pending:"]);
    }

    #[test]
    fn a_task_created_after_all_are_done_starts_a_new_list() {
        let mut list = TaskList::default();
        create(&mut list, "1", "A");
        create(&mut list, "2", "B");
        update(&mut list, "1", json!({"status": "completed"}));
        update(&mut list, "2", json!({"status": "completed"}));
        assert_eq!(shown(&list), ["A:done:", "B:done:"]);
        // Claude Code may count from one again.
        create(&mut list, "1", "C");
        create(&mut list, "2", "D");
        update(&mut list, "1", json!({"status": "in_progress"}));
        assert_eq!(shown(&list), ["C:in_progress:Doing C", "D:pending:"]);
        // An id given out twice means it started over, finished or not.
        create(&mut list, "1", "E");
        assert_eq!(shown(&list), ["E:pending:"]);
    }

    #[test]
    fn records_without_a_structured_result_fall_back_to_the_input() {
        let mut list = TaskList::default();
        let input = json!({"subject": "Build", "description": "d"});
        let text = "Task #7 created successfully: Build";
        assert!(call(&mut list, CREATE, input.clone(), text, Value::Null));
        assert!(call(
            &mut list,
            UPDATE,
            json!({"taskId": "7", "status": "completed"}),
            "Updated task #7 status",
            Value::Null,
        ));
        assert_eq!(shown(&list), ["Build:done:"]);
        // No id anywhere: the task still shows.
        list.clear();
        assert!(call(&mut list, CREATE, input, "ok", Value::Null));
        assert_eq!(shown(&list), ["Build:pending:"]);
        // Two calls ended in one record: its one structured result is
        // neither's for sure.
        list.clear();
        list.record(&json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "a", "name": CREATE, "input": {"subject": "A"}},
            {"type": "tool_use", "id": "b", "name": CREATE, "input": {"subject": "B"}},
        ]}}));
        let ended = list.record(
            &json!({"type": "user", "tool_use_result": {"task": {"id": "1", "subject": "A"}},
            "message": {"content": [
                {"type": "tool_result", "tool_use_id": "a", "content": [{"type": "text", "text": "Task #1 created successfully: A"}]},
                {"type": "tool_result", "tool_use_id": "b", "content": [{"type": "text", "text": "Task #2 created successfully: B"}]},
            ]}}),
        );
        assert_eq!(shown(&list), ["A:pending:", "B:pending:"]);
        let sizes: Vec<_> = ended
            .iter()
            .map(|(id, details)| {
                (
                    id.as_str(),
                    details["gentleTodo"]["tasks"].as_array().unwrap().len(),
                )
            })
            .collect();
        assert_eq!(sizes, [("a", 1), ("b", 2)]);
    }

    #[test]
    fn malformed_records_are_ignored() {
        let mut list = TaskList::default();
        assert!(!call(&mut list, CREATE, json!({}), "", Value::Null));
        assert!(!call(&mut list, CREATE, json!("x"), "", json!([1])));
        assert!(!call(
            &mut list,
            UPDATE,
            json!({"status": 3}),
            "",
            json!({})
        ));
        assert!(!call(
            &mut list,
            TODO_WRITE,
            json!({"todos": "[]"}),
            "",
            Value::Null
        ));
        list.record(&Value::Null);
        list.record(&json!({"type": "user", "message": {"content": "hi"}}));
        list.record(&json!({"type": "assistant", "message": 4}));
        assert!(shown(&list).is_empty());
    }

    #[test]
    fn a_saved_conversation_is_read_whole() {
        let lines = [
            json!({"type": "user", "message": {"content": "Use TaskCreate"}}).to_string(),
            "not json TaskCreate".into(),
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "a", "name": CREATE, "input": {"subject": "A"}}]}})
            .to_string(),
            json!({"type": "user", "toolUseResult": {"task": {"id": "1", "subject": "A"}}, "message": {"content": [
                {"type": "tool_result", "tool_use_id": "a", "content": "ok"}]}})
            .to_string(),
        ];
        let mut list = TaskList::default();
        list.read(&lines.join("\n"));
        assert_eq!(shown(&list), ["A:pending:"]);
    }
}
