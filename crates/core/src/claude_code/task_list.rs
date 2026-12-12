//! Claude Code's own task list (`TaskCreate`, `TaskUpdate`, `TaskList`, and
//! the older `TodoWrite`), followed call by call from its records so a Claude
//! Code tab shows the same Tasks list as a Gentle Shell one: the snapshot
//! [`TaskList::details`] gives is the one Gentle Shell's `todo` results carry
//! ([`crate::tools::todo_tasks`]).
//!
//! Each call says only what it changes, so the list is kept here. Stdout
//! records and saved ones differ only in the structured result's key
//! (`tool_use_result`, `toolUseResult`). A failed call changes nothing.

use std::collections::{HashMap, HashSet};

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
    /// Each task call still waiting for its result.
    calls: HashMap<String, Call>,
    /// The highest id known, of a task gone since too.
    highest: Option<u64>,
    /// The ids of the finished tasks that went as the next batch started:
    /// `TaskList` still tells them.
    finished: HashSet<String>,
}

struct Call {
    tool: String,
    input: Value,
    /// [`TaskList::highest`] as the call was made: creates made at once may
    /// end in any order.
    highest: Option<u64>,
}

#[derive(Default)]
struct Task {
    /// Claude Code's id; empty when it gave none (`TodoWrite`).
    id: String,
    subject: String,
    /// As Claude Code says it: `pending`, `in_progress` or `completed`.
    status: String,
    active_form: Option<String>,
    /// [`Call::highest`] of the create that made it, when that was seen: the
    /// creates made at once share it.
    after: Option<Option<u64>>,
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
                        self.calls.insert(
                            id.into(),
                            Call {
                                tool: tool.into(),
                                input: call["input"].clone(),
                                highest: self.highest,
                            },
                        );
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
                    let Some((id, call)) = result["tool_use_id"]
                        .as_str()
                        .and_then(|id| self.calls.remove_entry(id))
                    else {
                        continue;
                    };
                    // A failure's structured result is the error's text.
                    if result["is_error"] != true
                        && !structured.is_string()
                        && self.apply(&call, structured, &result["content"])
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
        !std::mem::take(self).tasks.is_empty()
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
    /// input and the text of its `content` where an older record has none;
    /// whether it said anything about the list.
    fn apply(&mut self, call: &Call, structured: &Value, content: &Value) -> bool {
        let input = &call.input;
        match call.tool.as_str() {
            CREATE => {
                let created = &structured["task"];
                let Some(subject) = text(&created["subject"]).or_else(|| text(&input["subject"]))
                else {
                    return false;
                };
                let id = id(&created["id"])
                    .or_else(|| created_id(&super::helpers::output(content)))
                    .unwrap_or_default();
                // Claude Code counts up: an id not above those known when the
                // call was made means it started its list over. One that is
                // no number does when it is given out again.
                let number = id.parse::<u64>().ok();
                let over = match number {
                    Some(_) => number <= call.highest,
                    None => !id.is_empty() && self.tasks.iter().any(|task| task.id == id),
                };
                if over {
                    // One made with this call that ended first, with an id
                    // past the old list's, is of the new list already.
                    self.tasks.retain(|task| {
                        let past = task.id.parse::<u64>().ok() > call.highest;
                        number.is_some() && past && task.after == Some(call.highest)
                    });
                    self.finished.clear();
                    self.highest = self
                        .tasks
                        .iter()
                        .filter_map(|task| task.id.parse().ok())
                        .max();
                    // The creates made with this one are of the new list.
                    for call in self.calls.values_mut() {
                        call.highest = None;
                    }
                } else {
                    // A `TaskList` made with this call may have told it.
                    if number.is_some() {
                        self.tasks.retain(|task| task.id != id);
                    }
                    // A finished batch goes as the next one starts.
                    if self.tasks.iter().all(|task| task.status == "completed") {
                        self.finished
                            .extend(self.tasks.drain(..).map(|task| task.id));
                    }
                }
                self.highest = self.highest.max(number);
                self.tasks.push(Task {
                    id,
                    subject,
                    status: "pending".into(),
                    active_form: text(&input["activeForm"]),
                    after: Some(call.highest),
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
                        self.highest = self.highest.max(id.parse().ok());
                        let status = text(&task["status"]).unwrap_or_default();
                        // One taken up again is of this batch from now on.
                        if status != "completed" {
                            self.finished.remove(&id);
                        } else if self.finished.contains(&id) {
                            return None;
                        }
                        // The active form is not in the answer.
                        let active_form = known
                            .iter_mut()
                            .find(|task| task.id == id)
                            .and_then(|task| task.active_form.take());
                        Some(Task {
                            id,
                            subject: text(&task["subject"])?,
                            status,
                            active_form,
                            after: None,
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

    /// Make the creates `calls` at once, then end them as `ended`, each a
    /// call and the id its task got.
    fn create_together(list: &mut TaskList, calls: &[&str], ended: &[(&str, &str)]) {
        for call in calls {
            list.record(&json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": call, "name": CREATE, "input": {"subject": call}},
            ]}}));
        }
        for (call, id) in ended {
            list.record(
                &json!({"type": "user", "tool_use_result": {"task": {"id": id, "subject": call}},
                "message": {"content": [{"type": "tool_result", "tool_use_id": call, "content": "ok"}]}}),
            );
        }
    }

    /// A list whose unfinished tasks are 3 and 4.
    fn three_and_four() -> TaskList {
        let mut list = TaskList::default();
        for id in ["1", "2"] {
            create(&mut list, id, "Old");
            update(&mut list, id, json!({"status": "deleted"}));
        }
        create(&mut list, "3", "C");
        create(&mut list, "4", "D");
        assert_eq!(shown(&list), ["C:pending:", "D:pending:"]);
        list
    }

    #[test]
    fn ids_that_start_over_start_a_new_list() {
        let mut list = three_and_four();
        create(&mut list, "1", "E");
        assert_eq!(shown(&list), ["E:pending:"]);
        create(&mut list, "2", "F");
        // The old list's ids come again: nothing is left of it to collide.
        create(&mut list, "3", "G");
        create(&mut list, "4", "H");
        assert_eq!(
            shown(&list),
            ["E:pending:", "F:pending:", "G:pending:", "H:pending:"]
        );
        // The same from creates made at once, in either order.
        for ended in [[("A", "1"), ("B", "2")], [("B", "2"), ("A", "1")]] {
            let mut list = three_and_four();
            create_together(&mut list, &["A", "B"], &ended);
            assert_eq!(
                shown(&list),
                ended.map(|(subject, _)| format!("{subject}:pending:"))
            );
        }
        // Past the old list's ids too, the first one to end is of the new list.
        let mut list = three_and_four();
        create_together(&mut list, &["A", "B"], &[("B", "5"), ("A", "1")]);
        assert_eq!(shown(&list), ["B:pending:", "A:pending:"]);
        create(&mut list, "6", "C");
        assert_eq!(shown(&list), ["B:pending:", "A:pending:", "C:pending:"]);
        // An id that is no number starts over when it is given out again.
        let mut list = TaskList::default();
        create(&mut list, "b", "B");
        create(&mut list, "a", "A");
        assert_eq!(shown(&list), ["B:pending:", "A:pending:"]);
        create(&mut list, "b", "C");
        assert_eq!(shown(&list), ["C:pending:"]);
    }

    #[test]
    fn creates_that_end_out_of_order_do_not_start_over() {
        let mut list = three_and_four();
        create_together(&mut list, &["E", "F"], &[("F", "6"), ("E", "5")]);
        assert_eq!(
            shown(&list),
            ["C:pending:", "D:pending:", "F:pending:", "E:pending:"]
        );
        // A `TaskList` made with a create may already have its task.
        list.record(&json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "G", "name": CREATE, "input": {"subject": "G"}},
        ]}}));
        call(
            &mut list,
            LIST,
            json!({}),
            "",
            json!({"tasks": [
                {"id": "6", "subject": "F", "status": "pending"},
                {"id": "7", "subject": "G", "status": "pending"},
            ]}),
        );
        create_together(&mut list, &[], &[("G", "7")]);
        assert_eq!(shown(&list), ["F:pending:", "G:pending:"]);
    }

    #[test]
    fn a_finished_batch_stays_out_of_the_next_task_list() {
        let mut list = TaskList::default();
        let tasks = |list: &mut TaskList, tasks: &[(&str, &str)]| {
            let tasks: Vec<Value> = tasks
                .iter()
                .map(
                    |(id, status)| json!({"id": id, "subject": format!("T{id}"), "status": status}),
                )
                .collect();
            assert!(call(list, LIST, json!({}), "", json!({"tasks": tasks})));
        };
        for id in ["1", "2"] {
            create(&mut list, id, &format!("T{id}"));
        }
        for id in ["1", "2"] {
            update(&mut list, id, json!({"status": "completed"}));
        }
        tasks(&mut list, &[("1", "completed"), ("2", "completed")]);
        assert_eq!(shown(&list), ["T1:done:", "T2:done:"], "no next one yet");
        create(&mut list, "3", "T3");
        tasks(
            &mut list,
            &[("1", "completed"), ("2", "completed"), ("3", "pending")],
        );
        assert_eq!(shown(&list), ["T3:pending:"]);
        // One taken up again is of this batch from then on.
        tasks(
            &mut list,
            &[("1", "in_progress"), ("2", "completed"), ("3", "pending")],
        );
        assert_eq!(shown(&list), ["T1:in_progress:", "T3:pending:"]);
        tasks(
            &mut list,
            &[("1", "completed"), ("2", "completed"), ("3", "pending")],
        );
        assert_eq!(shown(&list), ["T1:done:", "T3:pending:"]);
        // Ids that start over name other tasks.
        create(&mut list, "1", "T1");
        create(&mut list, "2", "T2");
        tasks(&mut list, &[("1", "pending"), ("2", "completed")]);
        assert_eq!(shown(&list), ["T1:pending:", "T2:done:"]);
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
