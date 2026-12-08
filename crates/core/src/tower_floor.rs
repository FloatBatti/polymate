//! A Claude Code tab as a floor of Gentle Tower: the snapshot Gentle Shell's
//! tower extension writes for its own sessions (gentle-pi
//! `lib/tower-snapshot.ts`, version 1), built from what the app knows about
//! the tab, with the same bounds, so the web tower draws it beside Gentle
//! Shell's floors. Also the actions the tower's inbox may hold for it.
//! Pure: no I/O and no clock of its own.

use serde_json::{Map, Value, json};

/// The snapshot format this writes.
pub const VERSION: u64 = 1;
/// The hub refuses a larger file; the snapshot is cut to fit under it.
pub const MAX_BYTES: usize = 64 * 1024;
/// The inbox drops a larger action unread.
pub const ACTION_MAX_BYTES: usize = 8 * 1024;
/// A message from the tower longer than this is refused.
pub const MESSAGE_MAX_CHARS: usize = 4000;
/// Conversation turns kept, and characters per turn.
pub const CHAT_TURNS: usize = 12;
pub const CHAT_TEXT_MAX: usize = 1200;

const NAME_MAX: usize = 200;
const TITLE_MAX: usize = 300;
const NOTE_MAX: usize = 400;
const STEP_MAX: usize = 300;
const MODEL_MAX: usize = 160;
const NOTICE_MAX: usize = 400;
const WORD_MAX: usize = 80;
const TODOS_MAX: usize = 200;
const SUBAGENTS_MAX: usize = 40;

/// One task of the tab's list.
#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    pub title: String,
    /// `pending`, `in_progress`, `blocked`, `done` or `dropped`.
    pub status: String,
    pub note: Option<String>,
}

/// One helper (subagent) of the tab.
#[derive(Debug, Clone, PartialEq)]
pub struct Helper {
    pub id: String,
    /// Its agent type (`gentle-ai-worker`, `Explore`).
    pub agent: String,
    pub label: Option<String>,
    pub status: String,
    pub last_step: Option<String>,
    pub cost: f64,
    pub tokens: u64,
}

/// Who spoke in a conversation turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    You,
    Agent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub speaker: Speaker,
    pub text: String,
    /// Milliseconds since the epoch; 0 when unknown.
    pub at: u64,
}

/// The result of the last action the tower asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub text: String,
    pub ok: bool,
    pub at: u64,
}

/// What the app knows about the tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Floor {
    pub session_id: String,
    pub name: String,
    pub cwd: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_percent: Option<f64>,
    pub context_window: u64,
    pub cost: f64,
    pub todos: Vec<Todo>,
    pub helpers: Vec<Helper>,
    /// `normal`, `auto`, `yolo` or `super-yolo`.
    pub permission: Option<String>,
    /// A question waits for the person in the app.
    pub waiting: bool,
    pub notice: Option<Notice>,
    pub chat: Vec<Turn>,
    /// The app's process: a snapshot whose process is gone is stale.
    pub pid: u32,
    pub now: u64,
}

/// A session id the hub accepts as a file name.
pub fn safe_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let mut cut: String = text.chars().take(max - 1).collect();
        cut.push('…');
        cut
    } else {
        text.to_string()
    }
}

fn base_name(path: &str) -> &str {
    path.split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .unwrap_or(path)
}

const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "to", "for", "of", "and", "in", "on", "with", "write", "run", "make", "do",
    "add", "fix", "check",
];

fn role_of(agent: &str) -> String {
    let role: String = agent
        .trim_start_matches("gentle-ai-")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_lowercase();
    if role.is_empty() {
        "helper".into()
    } else {
        role
    }
}

fn task_word(helper: &Helper) -> String {
    let label = helper.label.as_deref().unwrap_or_default().to_lowercase();
    label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| w.len() > 1 && !STOP_WORDS.contains(w))
        .map(str::to_string)
        .unwrap_or_else(|| {
            let id: String = helper
                .id
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_lowercase();
            let tail = id[id.len().saturating_sub(4)..].to_string();
            if tail.is_empty() { "x".into() } else { tail }
        })
}

/// Gentle Shell's snapshot of this floor, cut to fit [`MAX_BYTES`].
pub fn snapshot(floor: &Floor) -> Value {
    let project = clip(base_name(&floor.cwd), NAME_MAX);
    let name = if floor.name.trim().is_empty() {
        project.clone()
    } else {
        clip(floor.name.trim(), NAME_MAX)
    };
    let mut roles = std::collections::HashMap::<String, usize>::new();
    let helpers: Vec<&Helper> = floor.helpers.iter().take(SUBAGENTS_MAX).collect();
    for helper in &helpers {
        *roles.entry(role_of(&helper.agent)).or_default() += 1;
    }
    let subagents: Vec<Value> = helpers
        .iter()
        .map(|helper| {
            let role = role_of(&helper.agent);
            let name = if roles[&role] > 1 {
                format!("{role}-{}", task_word(helper))
            } else {
                role.clone()
            };
            let mut agent = json!({
                "id": helper.id,
                "role": clip(&role, WORD_MAX),
                "name": clip(&name, WORD_MAX),
                "status": clip(if helper.status.is_empty() { "unknown" } else { &helper.status }, WORD_MAX),
                "cost": helper.cost,
                "tokens": helper.tokens,
            });
            if let Some(step) = &helper.last_step {
                agent["lastStep"] = clip(step, STEP_MAX).into();
            }
            agent
        })
        .collect();
    let todos: Vec<Value> = floor
        .todos
        .iter()
        .take(TODOS_MAX)
        .enumerate()
        .map(|(i, todo)| {
            let mut task = json!({
                "id": i + 1,
                "title": clip(&todo.title, TITLE_MAX),
                "status": todo.status,
            });
            if let Some(note) = todo.note.as_deref().filter(|n| !n.is_empty()) {
                task["note"] = clip(note, NOTE_MAX).into();
            }
            task
        })
        .collect();
    let chat: Vec<Value> = floor
        .chat
        .iter()
        .skip(floor.chat.len().saturating_sub(CHAT_TURNS))
        .map(|turn| {
            json!({
                "role": match turn.speaker { Speaker::You => "you", Speaker::Agent => "agent" },
                "text": clip(&turn.text, CHAT_TEXT_MAX),
                "at": turn.at,
            })
        })
        .collect();
    let mut s = Map::new();
    s.insert("version".into(), VERSION.into());
    s.insert("sessionId".into(), floor.session_id.clone().into());
    s.insert("name".into(), name.into());
    s.insert(
        "project".into(),
        json!({ "cwd": floor.cwd, "name": project }),
    );
    s.insert(
        "model".into(),
        clip(floor.model.as_deref().unwrap_or("no-model"), MODEL_MAX).into(),
    );
    if let Some(effort) = floor.effort.as_deref().filter(|e| !e.is_empty()) {
        s.insert("effort".into(), clip(effort, WORD_MAX).into());
    }
    s.insert(
        "context".into(),
        json!({ "percent": floor.context_percent, "window": floor.context_window }),
    );
    s.insert(
        "cost".into(),
        json!({ "total": floor.cost, "input": 0.0, "output": 0.0 }),
    );
    s.insert("todos".into(), todos.into());
    s.insert("subagents".into(), subagents.into());
    if let Some(permission) = floor.permission.as_deref().filter(|p| !p.is_empty()) {
        s.insert("permission".into(), clip(permission, WORD_MAX).into());
    }
    if floor.waiting {
        s.insert("waiting".into(), true.into());
    }
    if let Some(notice) = &floor.notice {
        s.insert(
            "notice".into(),
            json!({ "text": clip(&notice.text, NOTICE_MAX), "ok": notice.ok, "at": notice.at }),
        );
    }
    if !chat.is_empty() {
        s.insert("chat".into(), chat.into());
    }
    s.insert("pid".into(), floor.pid.into());
    s.insert("updatedAt".into(), floor.now.into());
    let mut value = Value::Object(s);
    fit(
        &mut value,
        floor.todos.len(),
        floor.helpers.len(),
        floor.chat.len().min(CHAT_TURNS),
    );
    value
}

fn bytes(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

fn list(value: &Value, key: &str) -> Vec<Value> {
    value[key].as_array().cloned().unwrap_or_default()
}

/// Cuts lists until the snapshot fits, as Gentle Shell does: the oldest
/// chat turns first, then notes and steps, then finished tasks, then half
/// of the longest list at a time. What was cut is counted in `omitted`.
fn fit(s: &mut Value, todos: usize, subagents: usize, chat: usize) {
    let record = |s: &mut Value| {
        let mut omitted = Map::new();
        for (key, had) in [("todos", todos), ("subagents", subagents), ("chat", chat)] {
            let kept = s[key].as_array().map_or(0, Vec::len);
            if had > kept {
                omitted.insert(key.into(), (had - kept).into());
            }
        }
        let object = s.as_object_mut().expect("snapshot is an object");
        if omitted.is_empty() {
            object.remove("omitted");
        } else {
            object.insert("omitted".into(), omitted.into());
        }
    };
    let fits = |s: &mut Value| {
        record(s);
        bytes(s) <= MAX_BYTES
    };
    if fits(s) {
        return;
    }
    while let Some(turns) = s.get("chat").and_then(Value::as_array).cloned() {
        let rest: Vec<Value> = turns.into_iter().skip(1).collect();
        let object = s.as_object_mut().expect("snapshot is an object");
        if rest.is_empty() {
            object.remove("chat");
        } else {
            object.insert("chat".into(), rest.into());
        }
        if fits(s) {
            return;
        }
    }
    let mut todos_list = list(s, "todos");
    for todo in &mut todos_list {
        if let Some(object) = todo.as_object_mut() {
            object.remove("note");
        }
    }
    s["todos"] = todos_list.into();
    if fits(s) {
        return;
    }
    let mut agents = list(s, "subagents");
    for agent in &mut agents {
        if let Some(object) = agent.as_object_mut() {
            object.remove("lastStep");
        }
    }
    s["subagents"] = agents.into();
    if fits(s) {
        return;
    }
    let open: Vec<Value> = list(s, "todos")
        .into_iter()
        .filter(|t| !matches!(t["status"].as_str(), Some("done" | "dropped")))
        .collect();
    s["todos"] = open.into();
    for _ in 0..64 {
        if fits(s) {
            return;
        }
        let key = if bytes(&s["todos"]) >= bytes(&s["subagents"]) {
            "todos"
        } else {
            "subagents"
        };
        let mut items = list(s, key);
        items.truncate(items.len() / 2);
        s[key] = items.into();
    }
}

/// The conversation's visible turns, oldest first: what the person typed
/// and the agent's text (no thinking, tools or notices), as Gentle Shell's
/// intercom shows them. The transcript keeps no times, so `at` is 0.
pub fn chat(items: &[crate::transcript::Item]) -> Vec<Turn> {
    use crate::transcript::{Block, Item};
    items
        .iter()
        .filter_map(|item| match item {
            Item::User { text, .. } => Some((Speaker::You, text.trim().to_string())),
            Item::Assistant { blocks, .. } => Some((
                Speaker::Agent,
                blocks
                    .iter()
                    .filter_map(|block| match block {
                        Block::Text(text) => Some(text.trim()),
                        _ => None,
                    })
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    ),
            )),
            _ => None,
        })
        .filter(|(_, text)| !text.is_empty())
        .map(|(speaker, text)| Turn {
            speaker,
            text,
            at: 0,
        })
        .collect()
}

/// An action the tower's inbox holds for a tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send `text` to the tab as the person's message.
    Message(String),
    /// Stop the helper with this id.
    CancelHelper(String),
    /// A valid action a Claude Code tab does not take from the tower
    /// (`permission`, `review`): raising the permission needs the person in
    /// the app.
    Unsupported(&'static str),
}

fn exact_keys(object: &Map<String, Value>, keys: &[&str]) -> bool {
    object.len() == keys.len() && keys.iter().all(|k| object.contains_key(*k))
}

/// One inbox file's action for `session_id`, checked as Gentle Shell
/// checks it; `None` for anything malformed or for another session.
pub fn parse_action(raw: &str, session_id: &str) -> Option<Action> {
    if raw.len() > ACTION_MAX_BYTES {
        return None;
    }
    let value: Value = serde_json::from_str(raw).ok()?;
    let object = value.as_object()?;
    if object.get("sessionId")?.as_str()? != session_id {
        return None;
    }
    match object.get("type")?.as_str()? {
        "message" => {
            let text = object.get("text")?.as_str()?.trim();
            (exact_keys(object, &["type", "sessionId", "text"])
                && !text.is_empty()
                && object["text"].as_str()?.chars().count() <= MESSAGE_MAX_CHARS)
                .then(|| Action::Message(text.to_string()))
        }
        "cancel-helper" => {
            let id = object.get("helperId")?.as_str()?;
            (exact_keys(object, &["type", "sessionId", "helperId"]) && safe_id(id))
                .then(|| Action::CancelHelper(id.to_string()))
        }
        "permission" if exact_keys(object, &["type", "sessionId", "mode"]) => {
            Some(Action::Unsupported("permission"))
        }
        "review" if exact_keys(object, &["type", "sessionId", "enabled"]) => {
            Some(Action::Unsupported("review"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor() -> Floor {
        Floor {
            session_id: "batrix-7-3".into(),
            name: "Fix the login".into(),
            cwd: "C:\\work\\shop".into(),
            model: Some("claude-opus-4-1".into()),
            effort: Some("high".into()),
            context_percent: Some(12.5),
            context_window: 200_000,
            cost: 0.42,
            todos: vec![
                Todo {
                    title: "Read the form".into(),
                    status: "done".into(),
                    note: None,
                },
                Todo {
                    title: "Write the test".into(),
                    status: "in_progress".into(),
                    note: Some("red first".into()),
                },
            ],
            helpers: vec![Helper {
                id: "task-abc1".into(),
                agent: "gentle-ai-worker".into(),
                label: Some("write the login test".into()),
                status: "running".into(),
                last_step: Some("Edit".into()),
                cost: 0.1,
                tokens: 900,
            }],
            permission: Some("auto".into()),
            waiting: true,
            notice: None,
            chat: vec![
                Turn {
                    speaker: Speaker::You,
                    text: "fix the login".into(),
                    at: 1,
                },
                Turn {
                    speaker: Speaker::Agent,
                    text: "On it.".into(),
                    at: 2,
                },
            ],
            pid: 7,
            now: 99,
        }
    }

    #[test]
    fn writes_gentle_shells_snapshot_fields() {
        let s = snapshot(&floor());
        assert_eq!(s["version"], 1);
        assert_eq!(s["sessionId"], "batrix-7-3");
        assert_eq!(s["name"], "Fix the login");
        assert_eq!(s["project"]["name"], "shop");
        assert_eq!(s["project"]["cwd"], "C:\\work\\shop");
        assert_eq!(s["model"], "claude-opus-4-1");
        assert_eq!(s["effort"], "high");
        assert_eq!(s["context"]["percent"], 12.5);
        assert_eq!(s["context"]["window"], 200_000);
        assert_eq!(s["cost"]["total"], 0.42);
        assert_eq!(s["todos"][1]["id"], 2);
        assert_eq!(s["todos"][1]["status"], "in_progress");
        assert_eq!(s["todos"][1]["note"], "red first");
        assert!(s["todos"][0].get("note").is_none());
        assert_eq!(s["subagents"][0]["role"], "worker");
        assert_eq!(s["subagents"][0]["name"], "worker");
        assert_eq!(s["subagents"][0]["lastStep"], "Edit");
        assert_eq!(s["permission"], "auto");
        assert_eq!(s["waiting"], true);
        assert_eq!(s["chat"][0]["role"], "you");
        assert_eq!(s["chat"][1]["role"], "agent");
        assert_eq!(s["pid"], 7);
        assert_eq!(s["updatedAt"], 99);
        assert!(s.get("omitted").is_none());
    }

    #[test]
    fn a_tab_without_a_name_is_named_after_its_folder() {
        let mut f = floor();
        f.name = "  ".into();
        f.model = None;
        f.waiting = false;
        f.chat.clear();
        let s = snapshot(&f);
        assert_eq!(s["name"], "shop");
        assert_eq!(s["model"], "no-model");
        assert!(s.get("waiting").is_none());
        assert!(s.get("chat").is_none());
    }

    #[test]
    fn helpers_of_one_role_get_a_word_from_their_task() {
        let mut f = floor();
        let mut second = f.helpers[0].clone();
        second.id = "task-zz99".into();
        second.label = Some("check the docs".into());
        f.helpers.push(second);
        let s = snapshot(&f);
        assert_eq!(s["subagents"][0]["name"], "worker-login");
        assert_eq!(s["subagents"][1]["name"], "worker-docs");
    }

    #[test]
    fn keeps_the_last_turns_and_cuts_long_text() {
        let mut f = floor();
        f.chat = (0..20)
            .map(|i| Turn {
                speaker: Speaker::Agent,
                text: "x".repeat(2000),
                at: i,
            })
            .collect();
        let s = snapshot(&f);
        let chat = s["chat"].as_array().unwrap();
        assert_eq!(chat.len(), CHAT_TURNS);
        assert_eq!(chat[0]["at"], 8);
        assert_eq!(
            chat[0]["text"].as_str().unwrap().chars().count(),
            CHAT_TEXT_MAX
        );
    }

    #[test]
    fn a_huge_floor_is_cut_to_fit_and_says_what_it_left_out() {
        let mut f = floor();
        f.todos = (0..200)
            .map(|i| Todo {
                title: format!("{i} {}", "t".repeat(400)),
                status: if i % 2 == 0 { "done" } else { "pending" }.into(),
                note: Some("n".repeat(500)),
            })
            .collect();
        let s = snapshot(&f);
        assert!(serde_json::to_string(&s).unwrap().len() <= MAX_BYTES);
        assert!(s["omitted"]["todos"].as_u64().unwrap() > 0);
        assert!(s.get("chat").is_none());
        assert!(s["todos"][0].get("note").is_none());
    }

    #[test]
    fn the_chat_is_what_was_said() {
        use crate::transcript::{Block, Item};
        let items = vec![
            Item::User {
                text: " fix it ".into(),
                images: vec![],
            },
            Item::Assistant {
                blocks: vec![Block::Thinking("hmm".into()), Block::Text("Done.".into())],
                streaming: false,
                error: None,
            },
            Item::Assistant {
                blocks: vec![Block::Thinking("only thinking".into())],
                streaming: false,
                error: None,
            },
        ];
        let turns = chat(&items);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].speaker, Speaker::You);
        assert_eq!(turns[0].text, "fix it");
        assert_eq!(turns[1].speaker, Speaker::Agent);
        assert_eq!(turns[1].text, "Done.");
    }

    #[test]
    fn only_safe_ids_name_files() {
        assert!(safe_id("batrix-123-45"));
        assert!(!safe_id(".hidden"));
        assert!(!safe_id("../up"));
        assert!(!safe_id(""));
        assert!(!safe_id(&"a".repeat(129)));
    }

    #[test]
    fn reads_the_actions_a_tab_takes() {
        let id = "batrix-7-3";
        assert_eq!(
            parse_action(
                r#"{"type":"message","sessionId":"batrix-7-3","text":"  hola  "}"#,
                id
            ),
            Some(Action::Message("hola".into()))
        );
        assert_eq!(
            parse_action(
                r#"{"type":"cancel-helper","sessionId":"batrix-7-3","helperId":"task-abc1"}"#,
                id
            ),
            Some(Action::CancelHelper("task-abc1".into()))
        );
        assert_eq!(
            parse_action(
                r#"{"type":"permission","sessionId":"batrix-7-3","mode":"yolo"}"#,
                id
            ),
            Some(Action::Unsupported("permission"))
        );
        assert_eq!(
            parse_action(
                r#"{"type":"review","sessionId":"batrix-7-3","enabled":true}"#,
                id
            ),
            Some(Action::Unsupported("review"))
        );
    }

    #[test]
    fn refuses_what_gentle_shell_refuses() {
        let id = "batrix-7-3";
        for raw in [
            r#"{"type":"message","sessionId":"other","text":"hi"}"#,
            r#"{"type":"message","sessionId":"batrix-7-3","text":"   "}"#,
            r#"{"type":"message","sessionId":"batrix-7-3","text":"hi","extra":1}"#,
            r#"{"type":"cancel-helper","sessionId":"batrix-7-3","helperId":"../x"}"#,
            r#"{"type":"new-floor","project":"C:\\x"}"#,
            r#"{"type":"unknown","sessionId":"batrix-7-3"}"#,
            "not json",
        ] {
            assert_eq!(parse_action(raw, id), None, "{raw}");
        }
        let long = format!(
            r#"{{"type":"message","sessionId":"batrix-7-3","text":"{}"}}"#,
            "a".repeat(MESSAGE_MAX_CHARS + 1)
        );
        assert_eq!(parse_action(&long, id), None);
    }
}
