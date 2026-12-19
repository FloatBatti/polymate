//! Claude Code as the agent engine: the pure half of its adapter.
//!
//! Claude Code runs headless (`claude -p --input-format stream-json
//! --output-format stream-json`) and speaks JSON lines. The app's session
//! layer was written against Pi's RPC events, so [`Translator`] turns Claude
//! Code's records into the Pi-shaped events [`crate::transcript::Transcript`]
//! already applies, and [`user_input`] turns the app's `prompt` command into
//! the user line Claude Code reads. No processes here: the transport lives
//! in `pi-rpc`.

use std::collections::HashMap;

use serde_json::{Value, json};

pub mod branch;
pub mod config_import;
pub mod conversations;
mod helpers;
pub mod rules;
mod schedules;
pub mod skills;
mod task_list;

/// The provider name the app shows for Claude Code's models.
pub const PROVIDER: &str = "anthropic";

/// The app's `gentle_ui` tool as Claude Code names it: served to each tab as
/// `ui` by the app's MCP server `polymate`. The transcript shows it under Pi's
/// name, `gentle_ui`, so both engines draw the same panels.
pub const GENUI_TOOL: &str = "mcp__polymate__ui";

/// Gentle Shell's `gentle_design` and `gentle_design_comments`, served by
/// the same server as `design` and `design_comments` when Gentle Shell is
/// installed; the transcript shows them under Pi's names too.
pub const DESIGN_TOOL: &str = "mcp__polymate__design";
pub const DESIGN_COMMENTS_TOOL: &str = "mcp__polymate__design_comments";

/// Whether `name` is a tool of the app's MCP server, whose results carry
/// what the app shows in `_meta.polymate.details`.
fn served(name: &str) -> bool {
    matches!(name, GENUI_TOOL | DESIGN_TOOL | DESIGN_COMMENTS_TOOL)
}

/// The app's MCP server was `batrix` before the app was renamed polymate:
/// transcripts saved then name its tools and their `_meta` under it.
const FORMER_SERVER: &str = "batrix";

/// `name` as the app names it today: a tool of the former server becomes
/// the same tool of `polymate`.
fn current_name(name: &str) -> &str {
    match name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.strip_prefix(FORMER_SERVER))
    {
        Some("__ui") => GENUI_TOOL,
        Some("__design") => DESIGN_TOOL,
        Some("__design_comments") => DESIGN_COMMENTS_TOOL,
        _ => name,
    }
}

/// What a served tool's `result` carries for the app, under today's server
/// name or the former one.
fn served_details(result: &Value) -> Value {
    let meta = &result["_meta"];
    if meta["polymate"]["details"].is_null() {
        meta[FORMER_SERVER]["details"].clone()
    } else {
        meta["polymate"]["details"].clone()
    }
}

/// Claude Code's stdin line for the app's `prompt` command
/// (`{"type":"prompt","message":…,"images":[{"type":"image","data":…,"mimeType":…}]}`).
/// `None` for any other command.
pub fn user_input(command: &Value) -> Option<Value> {
    if command["type"] != "prompt" {
        return None;
    }
    let text = command["message"].as_str().unwrap_or_default();
    let images: Vec<Value> = command["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|image| {
            Some(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": image["mimeType"].as_str()?,
                    "data": image["data"].as_str()?,
                },
            }))
        })
        .collect();
    let content = if images.is_empty() {
        Value::String(text.to_string())
    } else {
        let mut blocks = images;
        if !text.is_empty() {
            blocks.push(json!({"type": "text", "text": text}));
        }
        Value::Array(blocks)
    };
    Some(json!({
        "type": "user",
        "message": {"role": "user", "content": content},
        "parent_tool_use_id": null,
    }))
}

/// Pi's name for a Claude Code tool where Pi has the same tool, else Claude
/// Code's own.
pub fn tool_name(name: &str) -> &str {
    match name {
        GENUI_TOOL => crate::genui::TOOL,
        DESIGN_TOOL => "gentle_design",
        DESIGN_COMMENTS_TOOL => "gentle_design_comments",
        "Bash" => "bash",
        "Read" => "read",
        "Write" => "write",
        "Edit" => "edit",
        "Grep" => "grep",
        "Glob" => "find",
        "TaskCreate" | "TaskUpdate" | "TaskList" | "TodoWrite" => "todo",
        _ => name,
    }
}

/// A Claude Code tool call as the app's tool cards know it: Pi's tool name
/// ([`tool_name`]) and argument keys where Pi has the same tool, else Claude
/// Code's own.
pub fn tool_call(name: &str, input: &Value) -> (String, Value) {
    let path = || input["file_path"].clone();
    let args = match name {
        "Bash" => json!({"command": input["command"], "description": input["description"]}),
        "Read" | "Edit" => json!({"path": path()}),
        "Write" => json!({"path": path(), "content": input["content"]}),
        "Grep" | "Glob" => json!({"pattern": input["pattern"], "path": input["path"]}),
        _ => match task_list::action(name, input) {
            Some(action) => json!({"action": action}),
            None => input.clone(),
        },
    };
    (tool_name(name).to_string(), args)
}

/// The diff an `Edit` card shows: the old lines removed, the new ones added.
fn edit_diff(input: &Value) -> Option<String> {
    let old = input["old_string"].as_str()?;
    let new = input["new_string"].as_str()?;
    let lines = old
        .lines()
        .map(|line| format!("-{line}"))
        .chain(new.lines().map(|line| format!("+{line}")));
    Some(lines.collect::<Vec<_>>().join("\n"))
}

/// Claude Code content blocks as Pi content: text stays, images take Pi's
/// `{"type":"image","data","mimeType"}` shape, anything else is dropped.
fn pi_content(content: &Value) -> Value {
    match content {
        Value::String(text) => json!([{"type": "text", "text": text}]),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| match block["type"].as_str() {
                Some("text") => Some(json!({"type": "text", "text": block["text"]})),
                Some("image") => Some(json!({
                    "type": "image",
                    "data": block["source"]["data"],
                    "mimeType": block["source"]["media_type"],
                })),
                _ => None,
            })
            .collect(),
        _ => json!([]),
    }
}

/// A background command as Gentle Shell's job records it.
fn shell_job(id: &str, label: &str, status: &str, output: Option<&str>) -> Value {
    json!({"type": "job_update", "details": {"gentleJobs": {
        "jobId": id,
        "kind": "bash",
        "label": label,
        "status": status,
        "outputPath": output,
    }}})
}

/// Claude Code's note that a background task finished (a subagent or a
/// shell), sent to the model as a user turn: `origin.kind` names it, and
/// older versions only start the text with `<task-notification>`. The
/// tab's background tasks already show the outcome, so it is never drawn
/// as the user's message.
fn task_notification(record: &Value) -> bool {
    record["origin"]["kind"] == "task-notification"
        || first_text(record)
            .trim_start()
            .starts_with("<task-notification>")
}

/// What a command Claude Code ran itself printed, saved and echoed as a user
/// message: a model change leaves one (`Set model to …`) while nothing runs.
/// It is not the user's and no turn answers it.
fn command_output(record: &Value) -> bool {
    let text = first_text(record).trim();
    ["local-command-stdout", "local-command-stderr"]
        .iter()
        .any(|tag| text.starts_with(&format!("<{tag}>")) && text.ends_with(&format!("</{tag}>")))
}

/// Whether user message `record` is a note of Claude Code's own rather than
/// something the user sent: the tab doesn't show it, so neither may what
/// counts the user's messages (a rewind, the queue).
pub fn own_note(record: &Value) -> bool {
    task_notification(record) || command_output(record)
}

/// The text of user message `record`, or its first text block's.
fn first_text(record: &Value) -> &str {
    match &record["message"]["content"] {
        Value::String(text) => text.as_str(),
        Value::Array(blocks) => blocks
            .iter()
            .find(|block| block["type"] == "text")
            .and_then(|block| block["text"].as_str())
            .unwrap_or_default(),
        _ => "",
    }
}

/// The tags Claude Code echoes a slash command as, in place of the prompt.
const COMMAND_TAGS: [&str; 3] = ["command-name", "command-message", "command-args"];

/// A slash command's echo (`<command-name>/review</command-name>` with its
/// `<command-message>` and `<command-args>`, as a string or text blocks) as
/// the user typed it: `/review PR 12`. `None` for any other prompt, and for
/// text that holds anything besides those tags.
fn typed_command(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let mut text = String::new();
            for block in blocks {
                text.push_str(block["text"].as_str().filter(|_| block["type"] == "text")?);
            }
            text
        }
        _ => return None,
    };
    let mut rest = text;
    let mut tags: Vec<(&str, String)> = Vec::new();
    for tag in COMMAND_TAGS {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        let Some(start) = rest.find(&open) else {
            continue;
        };
        let inner = start + open.len();
        let end = inner + rest[inner..].find(&close)?;
        tags.push((tag, rest[inner..end].trim().to_string()));
        rest.replace_range(start..end + close.len(), "");
    }
    let value = |name: &str| tags.iter().find(|(tag, _)| *tag == name).map(|(_, v)| v);
    let name = value("command-name").filter(|name| !name.is_empty())?;
    if !rest.trim().is_empty() {
        return None;
    }
    let name = if name.starts_with('/') {
        name.clone()
    } else {
        format!("/{name}")
    };
    Some(
        match value("command-args").filter(|args| !args.is_empty()) {
            Some(args) => format!("{name} {args}"),
            None => name,
        },
    )
}

/// An assistant message's blocks as Pi's: `text`, `thinking`, and a
/// `toolCall` placeholder that keeps the block indices.
fn pi_blocks(content: &Value) -> Vec<Value> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .map(|block| match block["type"].as_str() {
            Some("text") => json!({"type": "text", "text": block["text"]}),
            Some("thinking") => json!({"type": "thinking", "thinking": block["thinking"]}),
            _ => json!({"type": "toolCall"}),
        })
        .collect()
}

/// Anthropic's usage as Pi's (`input`, `output`, `cacheRead`, `cacheWrite`).
fn pi_usage(usage: &Value) -> Value {
    json!({
        "input": usage["input_tokens"].as_u64().unwrap_or(0),
        "output": usage["output_tokens"].as_u64().unwrap_or(0),
        "cacheRead": usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
        "cacheWrite": usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
    })
}

/// What the session learned from Claude Code's `system`/`init` record and
/// its `initialize` answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: Option<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    /// `(value, display name)` of each model the account can pick.
    pub models: Vec<(String, String)>,
    /// `(name, description)` of each slash command.
    pub commands: Vec<(String, String)>,
    /// The other names a command answers to, by name (a skill's folder,
    /// when its frontmatter names it differently).
    pub aliases: HashMap<String, Vec<String>>,
    /// `(model, effort levels low to high)` of each model with an effort
    /// setting, under its value (`opus`) and its resolved id
    /// (`claude-opus-5-5`), as the `initialize` answer lists them.
    pub efforts: Vec<(String, Vec<String>)>,
    /// The effort Claude Code applies: what `get_settings` reported, or the
    /// level set since.
    pub effort: Option<String>,
    /// What the session has cost so far, as Claude Code estimates it (USD).
    pub cost: f64,
    /// `(name, status)` of each MCP server the session started with, as the
    /// `init` record lists them: the user's own and the connectors of their
    /// claude.ai account (`claude.ai Gmail`). Status is Claude Code's:
    /// `connected`, `failed`, `needs-auth`, `pending`.
    pub mcp_servers: Vec<(String, String)>,
}

impl Session {
    /// Fill in from the `initialize` answer.
    pub fn initialized(&mut self, answer: &Value) {
        let models = answer["models"].as_array().into_iter().flatten();
        self.models = models
            .clone()
            .filter_map(|model| {
                let value = model["value"].as_str()?;
                let name = model["displayName"].as_str().unwrap_or(value);
                Some((value.to_string(), name.to_string()))
            })
            .collect();
        self.efforts = models
            .filter(|model| model["supportsEffort"] == true)
            .flat_map(|model| {
                let levels: Vec<String> = model["supportedEffortLevels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|level| level.as_str().map(str::to_string))
                    .collect();
                [model["value"].as_str(), model["resolvedModel"].as_str()]
                    .into_iter()
                    .flatten()
                    .map(move |id| (id.to_string(), levels.clone()))
            })
            .filter(|(_, levels)| !levels.is_empty())
            .collect();
        self.commands = commands(&answer["commands"]);
        self.aliases = aliases(&answer["commands"]);
        if let Some(mode) = answer["current_permission_mode"].as_str() {
            self.permission_mode = Some(mode.to_string());
        }
    }

    /// Fill in from the `get_settings` answer: the effort applied.
    pub fn settings(&mut self, answer: &Value) {
        if let Some(effort) = answer["applied"]["effort"].as_str() {
            self.effort = Some(effort.to_string());
        }
    }

    /// The effort levels of `model` (a value or a resolved id), low to
    /// high, or of the default model before one is known; none for a model
    /// without an effort setting.
    pub fn effort_levels(&self, model: Option<&str>) -> &[String] {
        let model = model.unwrap_or("default");
        self.efforts
            .iter()
            .find(|(id, _)| id == model)
            .map_or(&[], |(_, levels)| levels.as_slice())
    }

    /// The model as Pi's `get_state` names it. Before the first turn names
    /// one (and before any is picked), the session runs the account's
    /// default model, listed as `default`.
    pub fn model_info(&self) -> Value {
        let listed_default = self
            .models
            .iter()
            .any(|(value, _)| value == "default")
            .then_some("default");
        match self.model.as_deref().or(listed_default) {
            Some(id) => {
                let name = self
                    .models
                    .iter()
                    .find(|(value, _)| value == id)
                    .map_or(id, |(_, name)| name.as_str());
                json!({
                    "provider": PROVIDER,
                    "id": id,
                    "name": name,
                    "input": ["text", "image"],
                    "reasoning": !self.effort_levels(Some(id)).is_empty(),
                })
            }
            None => Value::Null,
        }
    }
}

/// The `init` record's `mcp_servers`: `{name, status}` each.
fn mcp_servers(list: &Value) -> Vec<(String, String)> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|server| {
            let name = server["name"].as_str().filter(|name| !name.is_empty())?;
            let status = server["status"].as_str().unwrap_or("unknown");
            Some((name.to_string(), status.to_string()))
        })
        .collect()
}

fn commands(list: &Value) -> Vec<(String, String)> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|command| match command {
            Value::String(name) => Some((name.clone(), String::new())),
            _ => Some((
                command["name"].as_str()?.to_string(),
                command["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )),
        })
        .collect()
}

/// Each command's `aliases`, for those that have some.
fn aliases(list: &Value) -> HashMap<String, Vec<String>> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|command| {
            let names: Vec<String> = command["aliases"]
                .as_array()?
                .iter()
                .filter_map(|alias| alias.as_str().map(str::to_string))
                .collect();
            let name = command["name"].as_str()?.to_string();
            (!names.is_empty()).then_some((name, names))
        })
        .collect()
}

/// The streamed assistant message being built from `stream_event`s.
#[derive(Default)]
struct Live {
    blocks: Vec<Value>,
    usage: Value,
    stop_reason: Option<String>,
}

/// Turns Claude Code's stdout records into Pi-shaped session events.
#[derive(Default)]
pub struct Translator {
    pub session: Session,
    running: bool,
    live: Option<Live>,
    /// Ids of assistant messages already shown from their stream.
    streamed: Vec<String>,
    /// Each tool call's Claude Code name and input, for its result.
    calls: HashMap<String, (String, Value)>,
    /// The gentle_ui call still waiting for its result (a review waiting
    /// for the user's decisions shows meanwhile).
    open_genui: Option<String>,
    /// Subagents, for the Helpers chip and the Agents panel.
    helpers: helpers::Helpers,
    /// Background shell commands (`Bash` with `run_in_background`) still
    /// known by task id: their label, for the job they end as.
    shell_tasks: HashMap<String, String>,
    /// Where each background command writes its output, by task id, as the
    /// `Bash` call's result says (`backgroundTaskId`, `outputPath`).
    shell_output: HashMap<String, String>,
    /// It asked to be woken later (a `/loop`, a schedule): only its own
    /// process remembers that.
    schedules: schedules::Schedules,
    /// A compaction runs: Claude Code says `compacting` again while it does
    /// (as its hooks run, as it starts, every 30 seconds), and the
    /// conversation says it once.
    compacting: bool,
    /// The conversation's task list, for the Tasks list.
    tasks: task_list::TaskList,
    /// The conversation `tasks` came from ([`Self::resume`]), until the
    /// first init names the one it is.
    resumed: Option<String>,
}

impl Translator {
    /// Go on from the saved conversation `text`: its task list is the one
    /// the next task calls change. `conversation` is its id when it is the
    /// one that goes on, `None` for a fork of it, which gets an id of its
    /// own. What it scheduled that is not known to be over counts here too: Claude
    /// Code takes it up again as it resumes. Call it before the first record.
    pub fn resume(&mut self, text: &str, conversation: Option<&str>) {
        self.tasks.read(text);
        self.schedules.read(text);
        self.resumed = conversation.map(str::to_string);
    }

    /// Whether a turn is running.
    pub fn running(&self) -> bool {
        self.running
    }

    /// Whether its process has work of its own with no turn running, which
    /// stopping it would lose: a subagent, a background command, a
    /// compaction, or something it scheduled that is not known to be over.
    pub fn works_on(&self) -> bool {
        self.helpers.active()
            || !self.shell_tasks.is_empty()
            || self.compacting
            || self.schedules.pending()
    }

    /// The gentle_ui call still waiting for its result, if any.
    pub fn open_genui_call(&self) -> Option<String> {
        self.open_genui.clone()
    }

    /// The `gentle-agents` activity document (one widget line) when the
    /// subagents changed since it was last taken.
    pub fn take_helpers(&mut self) -> Option<String> {
        self.helpers.take()
    }

    /// The Pi events for one Claude Code record. Control records are the
    /// transport's business and give none.
    pub fn record(&mut self, record: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        let lists = self.tasks.record(record);
        match record["type"].as_str() {
            Some("rate_limit_event") => out.extend(plan_limits(&record["rate_limit_info"])),
            Some("system") => self.system(record, &mut out),
            Some("stream_event") if record["parent_tool_use_id"].is_null() => {
                self.stream(&record["event"], &mut out)
            }
            Some("assistant") if record["parent_tool_use_id"].is_null() => {
                self.assistant(&record["message"], &mut out)
            }
            Some("user") if record["parent_tool_use_id"].is_null() => {
                self.user(record, &lists, &mut out)
            }
            // A subagent's own messages show in its thread, not the transcript.
            Some("assistant" | "user") => {
                if let Some(parent) = record["parent_tool_use_id"].as_str() {
                    self.helpers.child(parent, record);
                }
                // The task list is the session's, though.
                if let Some((_, details)) = lists.last() {
                    out.push(json!({"type": TASKS_EVENT, "details": details}));
                }
            }
            Some("result") => {
                // A compaction cut short ends no later than its turn, so the
                // next one is announced again.
                self.compacting = false;
                if let Some(cost) = record["total_cost_usd"].as_f64() {
                    self.session.cost = cost;
                }
                if record["is_error"] == true {
                    let text = record["result"]
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            record["errors"]
                                .as_array()
                                .and_then(|errors| errors.first())
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                        .unwrap_or_else(|| format!("Claude Code stopped: {}", record["subtype"]));
                    out.push(json!({
                        "type": "message_end",
                        "message": {"role": "custom", "customType": "error", "content": text},
                    }));
                }
                self.settle(&mut out);
            }
            _ => {}
        }
        out
    }

    fn start(&mut self, out: &mut Vec<Value>) {
        if !self.running {
            self.running = true;
            self.schedules.started();
            out.push(json!({"type": "agent_start"}));
        }
    }

    fn settle(&mut self, out: &mut Vec<Value>) {
        if self.live.take().is_some() {
            out.push(json!({"type": "message_end", "message": {"role": "assistant", "stopReason": "aborted", "content": []}}));
        }
        if self.running {
            self.running = false;
            out.push(json!({"type": "agent_settled"}));
        }
    }

    fn system(&mut self, record: &Value, out: &mut Vec<Value>) {
        match record["subtype"].as_str() {
            Some("init") => {
                let id = record["session_id"].as_str().map(str::to_string);
                // Another conversation than the one named before, or resumed
                // (`/clear`), starts with no tasks.
                let before = self.session.id.take().or(self.resumed.take());
                if id.is_some() && before.is_some() && before != id && self.tasks.clear() {
                    out.push(json!({"type": TASKS_EVENT, "details": self.tasks.details()}));
                }
                let session = &mut self.session;
                session.id = id;
                session.model = record["model"].as_str().map(str::to_string);
                session.permission_mode = record["permissionMode"].as_str().map(str::to_string);
                if session.commands.is_empty() {
                    session.commands = commands(&record["slash_commands"]);
                }
                session.mcp_servers = mcp_servers(&record["mcp_servers"]);
            }
            Some("api_retry") => out.push(json!({
                "type": "auto_retry_start",
                "attempt": record["attempt"],
                "maxAttempts": record["max_retries"],
                "errorMessage": record["error"],
            })),
            Some("status") => {
                if let Some(mode) = record["permissionMode"].as_str() {
                    self.session.permission_mode = Some(mode.to_string());
                }
                if record["status"] == "compacting" && !self.compacting {
                    self.compacting = true;
                    out.push(json!({"type": "compaction_start"}));
                }
                // A failed compaction ends it too, or the tab would keep
                // saying it is compacting. A successful one ends with its
                // `compact_boundary`.
                if let Some(result) = record["compact_result"].as_str()
                    && result != "success"
                {
                    self.compacting = false;
                    let reason = record["compact_error"]
                        .as_str()
                        .filter(|reason| !reason.is_empty())
                        .map_or_else(
                            || format!("Claude Code could not compact ({result})"),
                            str::to_string,
                        );
                    out.push(json!({"type": "compaction_end", "errorMessage": reason}));
                }
            }
            Some("task_started" | "task_progress" | "task_updated" | "task_notification") => {
                self.shell_task(record, out);
                self.helpers.system(record)
            }
            // The context before and after: the notice says both, and the
            // context ring drops to the second at once.
            Some("compact_boundary") => {
                self.compacting = false;
                out.push(json!({
                    "type": "compaction_end",
                    "result": {
                        "tokensBefore": record["compact_metadata"]["pre_tokens"],
                        "estimatedTokensAfter": record["compact_metadata"]["post_tokens"],
                    },
                }));
            }
            _ => {}
        }
    }

    /// A background shell command reaches the Jobs list as Gentle Shell's
    /// jobs do (`details.gentleJobs`): running when it starts, then how it
    /// ended. Subagents are helpers instead.
    fn shell_task(&mut self, record: &Value, out: &mut Vec<Value>) {
        let Some(id) = record["task_id"].as_str() else {
            return;
        };
        let agent = record["task_type"] == "local_agent" || record["subagent_type"].is_string();
        let status = match record["subtype"].as_str() {
            Some("task_started") if !agent => {
                let label = record["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                self.shell_tasks.insert(id.to_string(), label);
                "running"
            }
            Some("task_notification") if self.shell_tasks.contains_key(id) => {
                match record["status"].as_str() {
                    Some("completed") => "completed",
                    Some("failed") => "failed",
                    Some("stopped" | "killed") => "stopped",
                    _ => return,
                }
            }
            _ => return,
        };
        let Some(label) = self.shell_tasks.get(id).cloned() else {
            return;
        };
        let output = record["output_file"]
            .as_str()
            .or_else(|| self.shell_output.get(id).map(String::as_str))
            .map(str::to_string);
        if status != "running" {
            self.shell_tasks.remove(id);
            self.shell_output.remove(id);
        }
        out.push(shell_job(id, &label, status, output.as_deref()));
    }

    /// A `Bash` call's result that sent its command to the background names
    /// where its output goes: the running job takes it, so its output can be
    /// read while it runs.
    fn shell_output(&mut self, result: &Value, out: &mut Vec<Value>) {
        let (Some(id), Some(path)) = (
            result["backgroundTaskId"].as_str(),
            result["outputPath"].as_str(),
        ) else {
            return;
        };
        self.shell_output.insert(id.to_string(), path.to_string());
        if let Some(label) = self.shell_tasks.get(id) {
            out.push(shell_job(id, label, "running", Some(path)));
        }
    }

    fn stream(&mut self, event: &Value, out: &mut Vec<Value>) {
        match event["type"].as_str() {
            Some("message_start") => {
                self.start(out);
                if let Some(id) = event["message"]["id"].as_str() {
                    self.streamed.push(id.to_string());
                }
                self.live = Some(Live {
                    usage: event["message"]["usage"].clone(),
                    ..Live::default()
                });
                out.push(json!({"type": "message_start", "message": {"role": "assistant", "content": []}}));
            }
            Some("content_block_start") => {
                let Some(live) = &mut self.live else { return };
                let index = event["index"].as_u64().unwrap_or(0) as usize;
                let block = &event["content_block"];
                let (kind, pi) = match block["type"].as_str() {
                    Some("text") => ("text_start", json!({"type": "text", "text": ""})),
                    Some("thinking") => (
                        "thinking_start",
                        json!({"type": "thinking", "thinking": ""}),
                    ),
                    _ => ("toolcall_start", json!({"type": "toolCall"})),
                };
                while live.blocks.len() <= index {
                    live.blocks.push(json!({"type": "toolCall"}));
                }
                live.blocks[index] = pi;
                out.push(update(json!({"type": kind, "contentIndex": index})));
            }
            Some("content_block_delta") => {
                let Some(live) = &mut self.live else { return };
                let index = event["index"].as_u64().unwrap_or(0) as usize;
                let delta = &event["delta"];
                let (kind, key, text) = match delta["type"].as_str() {
                    Some("text_delta") => ("text_delta", "text", &delta["text"]),
                    Some("thinking_delta") => ("thinking_delta", "thinking", &delta["thinking"]),
                    _ => return,
                };
                let text = text.as_str().unwrap_or_default();
                if let Some(block) = live.blocks.get_mut(index)
                    && let Some(so_far) = block[key].as_str()
                {
                    block[key] = Value::String(format!("{so_far}{text}"));
                }
                out.push(update(
                    json!({"type": kind, "contentIndex": index, "delta": text}),
                ));
            }
            Some("message_delta") => {
                if let Some(live) = &mut self.live {
                    if let Some(output) = event["usage"]["output_tokens"].as_u64() {
                        live.usage["output_tokens"] = output.into();
                    }
                    live.stop_reason = event["delta"]["stop_reason"].as_str().map(str::to_string);
                }
            }
            Some("message_stop") => {
                if let Some(live) = self.live.take() {
                    let stop = match live.stop_reason.as_deref() {
                        Some("tool_use") => "toolUse",
                        Some("max_tokens") => "length",
                        _ => "stop",
                    };
                    out.push(json!({
                        "type": "message_end",
                        "message": {
                            "role": "assistant",
                            "content": live.blocks,
                            "usage": pi_usage(&live.usage),
                            "stopReason": stop,
                        },
                    }));
                }
            }
            _ => {}
        }
    }

    fn assistant(&mut self, message: &Value, out: &mut Vec<Value>) {
        self.start(out);
        let id = message["id"].as_str().unwrap_or_default();
        // Without a stream (no partial messages) the message shows whole.
        if !self.streamed.iter().any(|seen| seen == id) {
            let blocks: Vec<Value> = pi_blocks(&message["content"])
                .into_iter()
                .filter(|block| block["type"] != "toolCall")
                .collect();
            if !blocks.is_empty() {
                let message = json!({
                    "role": "assistant",
                    "content": blocks,
                    "usage": pi_usage(&message["usage"]),
                    "stopReason": "stop",
                });
                out.push(json!({"type": "message_start", "message": message}));
                out.push(json!({"type": "message_end", "message": message}));
            }
        }
        for block in message["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_use" {
                continue;
            }
            let Some(call_id) = block["id"].as_str() else {
                continue;
            };
            if self.calls.contains_key(call_id) {
                continue;
            }
            let name = current_name(block["name"].as_str().unwrap_or_default());
            if name == GENUI_TOOL {
                self.open_genui = Some(call_id.to_string());
            }
            self.schedules.call(block);
            let (pi_name, args) = tool_call(name, &block["input"]);
            self.calls.insert(
                call_id.to_string(),
                (name.to_string(), block["input"].clone()),
            );
            out.push(json!({
                "type": "tool_execution_start",
                "toolCallId": call_id,
                "toolName": pi_name,
                "args": args,
            }));
        }
    }

    /// `lists` holds what each task call `record` ends left
    /// ([`task_list::TaskList::record`]).
    fn user(&mut self, record: &Value, lists: &[(String, Value)], out: &mut Vec<Value>) {
        let content = &record["message"]["content"];
        let results: Vec<&Value> = content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "tool_result")
            .collect();
        if results.is_empty() {
            // Claude Code's own messages to the model (a skill's
            // instructions, a local command's caveat) are not the user's.
            if record["isMeta"] == true {
                return;
            }
            // Nor is the summary a compaction leaves (`isSynthetic`) or what
            // `/compact` prints: the compaction notices say what happened.
            if record["isSynthetic"] == true
                || record["isCompactSummary"] == true
                || record["local_command_run"]["command"] == "compact"
            {
                return;
            }
            // Nothing runs for what a command printed: a turn started here
            // would never end.
            if command_output(record) {
                return;
            }
            // A background task's note starts a turn of its own, but it is
            // not something the user wrote.
            if task_notification(record) {
                self.start(out);
                return;
            }
            // The prompt, echoed back by `--replay-user-messages`.
            self.start(out);
            let content = match (content, typed_command(content)) {
                (_, Some(typed)) => Value::String(typed),
                (Value::String(_), None) => content.clone(),
                _ => pi_content(content),
            };
            out.push(
                json!({"type": "message_start", "message": {"role": "user", "content": content}}),
            );
            return;
        }
        self.shell_output(&record["tool_use_result"], out);
        for result in results {
            self.schedules.result(result);
            let call_id = result["tool_use_id"].as_str().unwrap_or_default();
            let details = match self.calls.get(call_id) {
                Some((name, input)) if name == "Edit" => {
                    edit_diff(input).map_or(Value::Null, |diff| json!({"diff": diff}))
                }
                // The surface (or the design canvas), from the server's
                // `_meta` (the model never sees it); the app draws from it.
                Some((name, _)) if served(name) => {
                    if self.open_genui.as_deref() == Some(call_id) {
                        self.open_genui = None;
                    }
                    served_details(&record["tool_use_result"])
                }
                _ => list_of(lists, call_id),
            };
            let name = self.calls.get(call_id).map(|(name, _)| tool_name(name));
            out.push(json!({
                "type": "tool_execution_end",
                "toolCallId": call_id,
                "toolName": name,
                "isError": result["is_error"].as_bool().unwrap_or(false),
                "result": {"content": pi_content(&result["content"]), "details": details},
            }));
        }
    }
}

fn update(event: Value) -> Value {
    json!({"type": "message_update", "assistantMessageEvent": event})
}

/// The task list in `lists` that call `id` left, as its result's details.
fn list_of(lists: &[(String, Value)], id: &str) -> Value {
    lists
        .iter()
        .find(|(call, _)| call == id)
        .map_or(Value::Null, |(_, details)| details.clone())
}

/// A saved Claude Code conversation (`<config>/projects/<folder>/<id>.jsonl`,
/// one record a line) as the Pi messages `get_messages` answers, so a tab
/// that resumes it shows what was said: the user's prompts as typed, the
/// assistant's text, thinking and tool calls, and each tool's result.
/// Claude Code's own messages to the model, the summary a compaction
/// leaves (the messages before it stay in the file), helpers' threads and
/// the file's other records stay out; a line that is not JSON is skipped.
pub fn transcript_messages(text: &str) -> Vec<Value> {
    let mut messages: Vec<Value> = Vec::new();
    // Each tool call by id: its Claude Code name and input.
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    // The assistant message the last records added to, by its id.
    let mut open: Option<String> = None;
    let mut tasks = task_list::TaskList::default();
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let lists = tasks.record(&record);
        if record["isSidechain"] == true
            || !record["parent_tool_use_id"].is_null()
            || record["isCompactSummary"] == true
            || record["isVisibleInTranscriptOnly"] == true
        {
            continue;
        }
        let message = &record["message"];
        match record["type"].as_str() {
            Some("assistant") => {
                let id = message["id"].as_str().map(str::to_string);
                let blocks = transcript_blocks(&message["content"], &mut calls);
                let continues = id.is_some() && id == open;
                match messages.last_mut() {
                    Some(last) if continues => {
                        if let Some(content) = last["content"].as_array_mut() {
                            content.extend(blocks);
                        }
                        last["usage"] = pi_usage(&message["usage"]);
                    }
                    _ => {
                        messages.push(json!({
                            "role": "assistant",
                            "content": blocks,
                            "usage": pi_usage(&message["usage"]),
                            "stopReason": "stop",
                        }));
                        open = id;
                    }
                }
            }
            Some("user") => {
                open = None;
                let content = &message["content"];
                let results: Vec<&Value> = content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|block| block["type"] == "tool_result")
                    .collect();
                if results.is_empty() {
                    // The Handoff button's prompt was sent out of the chat.
                    if record["isMeta"] == true
                        || own_note(&record)
                        || content.as_str().is_some_and(crate::handoff::is_prompt)
                    {
                        continue;
                    }
                    let content = match (content, typed_command(content)) {
                        (_, Some(typed)) => Value::String(typed),
                        (Value::String(_), None) => content.clone(),
                        _ => pi_content(content),
                    };
                    messages.push(json!({"role": "user", "content": content}));
                    continue;
                }
                for result in results {
                    let call_id = result["tool_use_id"].as_str().unwrap_or_default();
                    let call = calls.get(call_id);
                    let details = match call {
                        Some((name, input)) if name == "Edit" => {
                            edit_diff(input).map_or(Value::Null, |diff| json!({"diff": diff}))
                        }
                        Some((name, _)) if served(name) => {
                            let saved = served_details(&record["toolUseResult"]);
                            if saved.is_null() {
                                served_details(&record["tool_use_result"])
                            } else {
                                saved
                            }
                        }
                        _ => list_of(&lists, call_id),
                    };
                    let tool_name =
                        call.map_or_else(String::new, |(name, input)| tool_call(name, input).0);
                    messages.push(json!({
                        "role": "toolResult",
                        "toolCallId": call_id,
                        "toolName": tool_name,
                        "isError": result["is_error"].as_bool().unwrap_or(false),
                        "content": pi_content(&result["content"]),
                        "details": details,
                    }));
                }
            }
            _ => {}
        }
    }
    messages
}

/// An assistant record's blocks as Pi's saved ones: `text`, non-empty
/// `thinking`, and each `tool_use` as a `toolCall` with Pi's name and
/// arguments ([`tool_call`]), kept in `calls` for its result.
fn transcript_blocks(content: &Value, calls: &mut HashMap<String, (String, Value)>) -> Vec<Value> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => Some(json!({"type": "text", "text": block["text"]})),
            Some("thinking") => block["thinking"]
                .as_str()
                .filter(|thinking| !thinking.is_empty())
                .map(|thinking| json!({"type": "thinking", "thinking": thinking})),
            Some("tool_use") => {
                let id = block["id"].as_str()?;
                let name = current_name(block["name"].as_str().unwrap_or_default());
                calls.insert(id.to_string(), (name.to_string(), block["input"].clone()));
                let (pi_name, arguments) = tool_call(name, &block["input"]);
                Some(json!({
                    "type": "toolCall",
                    "id": id,
                    "name": pi_name,
                    "arguments": arguments,
                }))
            }
            _ => None,
        })
        .collect()
}

/// The event a Claude Code tab gets when its task list changed outside the
/// calls it shows (a subagent's call, `/clear`): `details` holds the list as
/// a task call's result does ([`crate::tools::todo_tasks`]).
pub const TASKS_EVENT: &str = "claude_tasks";

/// The event a Claude Code tab gets with its subscription's windows: `usage`
/// is one provider entry of Desktop RPC's subscription usage.
pub const PLAN_LIMITS_EVENT: &str = "claude_plan_limits";

/// The subscription usage in a `rate_limit_event`'s `rate_limit_info`: each
/// of its `unifiedWindows` (`utilization` 0 to 1, `resetsAt` in seconds),
/// the 5-hour and weekly ones first. `None` when it names no window.
fn plan_limits(info: &Value) -> Option<Value> {
    let windows = info["unifiedWindows"].as_object()?;
    let order = |name: &str| match name {
        "five_hour" => 0,
        "seven_day" => 1,
        _ => 2,
    };
    let mut names: Vec<&String> = windows.keys().collect();
    names.sort_by_key(|name| (order(name), name.to_string()));
    let mut reached = false;
    let rows: Vec<Value> = names
        .into_iter()
        .filter_map(|name| {
            let window = &windows[name];
            let used = window["utilization"].as_f64()?;
            reached |= window["status"] == "rejected";
            let (label, seconds) = match name.as_str() {
                "five_hour" => ("5h".to_string(), 5 * 3600),
                "seven_day" => ("week".to_string(), 7 * 24 * 3600),
                // A model's own weekly window: named, so it never reads as
                // the all-models one.
                other => match other.strip_prefix("seven_day_") {
                    // The share of the week that Fable models may use: after
                    // it they go on with usage credits, hence the name.
                    Some("overage_included") => ("Weekly · Fable".to_string(), 0),
                    Some(model) => (format!("Weekly · {}", model.replace('_', " ")), 0),
                    None => (other.replace('_', " "), 0),
                },
            };
            let reset = window["resetsAt"]
                .as_f64()
                .map_or(Value::Null, |at| json!((at * 1000.0) as u64));
            Some(json!({
                "label": label,
                "usedPercent": (used * 100.0 * 100.0).round() / 100.0,
                "windowSeconds": seconds,
                "resetAt": reset,
            }))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64);
    Some(json!({
        "type": PLAN_LIMITS_EVENT,
        "usage": {
            "provider": PROVIDER,
            "status": "ok",
            "fetchedAt": now,
            "plan": null,
            "limits": [{"name": "Claude", "limitReached": reached, "windows": rows}],
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Transcript;

    fn feed(translator: &mut Translator, records: &[Value]) -> Vec<Value> {
        records.iter().flat_map(|r| translator.record(r)).collect()
    }

    fn stream(event: Value) -> Value {
        json!({"type": "stream_event", "event": event, "parent_tool_use_id": null})
    }

    #[test]
    fn prompt_becomes_a_user_line_with_images_first() {
        let line = user_input(&json!({
            "type": "prompt",
            "message": "what is this?",
            "images": [{"type": "image", "data": "AAA", "mimeType": "image/png"}],
        }))
        .unwrap();
        assert_eq!(line["type"], "user");
        assert_eq!(line["parent_tool_use_id"], Value::Null);
        let content = &line["message"]["content"];
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[0]["source"]["data"], "AAA");
        assert_eq!(content[1]["text"], "what is this?");
        assert_eq!(
            user_input(&json!({"type": "prompt", "message": "hi"})).unwrap()["message"]["content"],
            "hi"
        );
        assert!(user_input(&json!({"type": "abort"})).is_none());
    }

    /// No window shows under the name Claude Code gives it inside.
    #[test]
    fn a_weekly_window_of_some_models_is_named_in_words() {
        let window = json!({"utilization": 0.01, "resetsAt": 1796986800});
        let event = plan_limits(&json!({"unifiedWindows": {
            "seven_day_overage_included": window,
            "seven_day_oauth_apps": window,
        }}))
        .unwrap();
        let text = event.to_string();
        assert!(text.contains("\"Weekly · Fable\""), "{text}");
        assert!(text.contains("\"Weekly · oauth apps\""), "{text}");
    }

    /// Claude Code's `rate_limit_event`, exactly as 2.1.337 prints it,
    /// becomes the subscription usage the plan-limits chip shows: each
    /// window's use in percent and its reset in milliseconds.
    #[test]
    fn a_rate_limit_event_reports_the_plan_s_windows() {
        let mut t = Translator::default();
        let out = feed(
            &mut t,
            &[json!({
                "type": "rate_limit_event",
                "rate_limit_info": {
                    "status": "allowed", "resetsAt": 1796797800,
                    "rateLimitType": "five_hour", "overageStatus": "rejected",
                    "isUsingOverage": false,
                    "unifiedWindows": {
                        "five_hour": {"utilization": 0.75, "resetsAt": 1796797800, "status": "allowed"},
                        "seven_day": {"utilization": 0.45, "resetsAt": 1796986800, "status": "allowed"},
                        "seven_day_opus": {"utilization": 1.0, "resetsAt": 1796986800, "status": "rejected"},
                    },
                },
                "session_id": "s1",
            })],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["type"], PLAN_LIMITS_EVENT);
        let usage = &out[0]["usage"];
        assert_eq!(usage["provider"], PROVIDER);
        assert_eq!(usage["status"], "ok");
        let limit = &usage["limits"][0];
        assert_eq!(limit["limitReached"], true, "a window said rejected");
        let windows = limit["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 3);
        assert_eq!(
            windows[0],
            json!({"label": "5h", "usedPercent": 75.0, "windowSeconds": 18000, "resetAt": 1796797800000u64})
        );
        assert_eq!(windows[1]["label"], "week");
        assert_eq!(windows[1]["usedPercent"], 45.0);
        assert_eq!(windows[1]["windowSeconds"], 604800);
        assert_eq!(windows[2]["label"], "Weekly · opus");
        assert_eq!(windows[2]["usedPercent"], 100.0);

        // A record without windows reports nothing.
        assert!(
            feed(
                &mut t,
                &[json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed"}})]
            )
            .is_empty()
        );
    }

    /// A compaction, as Claude Code 2.1.337 reports `/compact` or its own:
    /// it starts, then ends with the context before and after, which is what
    /// the transcript's notice and the context ring show. A failure ends it
    /// too, with the reason.
    #[test]
    fn a_compaction_starts_and_ends_with_its_sizes_or_its_failure() {
        let mut t = Translator::default();
        let status = |extra: Value| {
            let mut record = json!({"type": "system", "subtype": "status", "status": null});
            for (key, value) in extra.as_object().unwrap() {
                record[key] = value.clone();
            }
            record
        };
        let out = feed(
            &mut t,
            &[
                status(json!({"status": "compacting"})),
                status(json!({"compact_result": "success"})),
                json!({"type": "system", "subtype": "compact_boundary",
                    "compact_metadata": {"trigger": "manual", "pre_tokens": 49370, "post_tokens": 8280}}),
            ],
        );
        assert_eq!(
            out,
            vec![
                json!({"type": "compaction_start"}),
                json!({"type": "compaction_end",
                    "result": {"tokensBefore": 49370, "estimatedTokensAfter": 8280}}),
            ]
        );

        let out = feed(
            &mut t,
            &[
                status(json!({"status": "compacting"})),
                status(
                    json!({"compact_result": "failed", "compact_error": "Not enough messages to compact."}),
                ),
            ],
        );
        assert_eq!(out[1]["type"], "compaction_end");
        assert_eq!(out[1]["errorMessage"], "Not enough messages to compact.");

        // The summary it leaves and `/compact`'s own output are Claude
        // Code's, not the user's: the notices say what happened.
        let echoes = feed(
            &mut t,
            &[
                json!({"type": "user", "isReplay": false, "isSynthetic": true, "parent_tool_use_id": null,
                    "message": {"role": "user", "content": "This session is being continued from a previous conversation…"}}),
                json!({"type": "user", "isReplay": true, "parent_tool_use_id": null,
                    "local_command_run": {"command": "compact", "args": ""},
                    "message": {"role": "user", "content": "<local-command-stdout>Compacted </local-command-stdout>"}}),
            ],
        );
        assert!(echoes.is_empty(), "{echoes:?}");
        let out = feed(
            &mut t,
            &[
                status(json!({"status": "compacting"})),
                status(json!({"compact_result": "failed"})),
            ],
        );
        assert_eq!(out[1]["type"], "compaction_end");
        assert!(
            out[1]["errorMessage"]
                .as_str()
                .is_some_and(|e| !e.is_empty()),
            "a reason anyway"
        );
    }

    /// Claude Code says `compacting` again while one compaction runs: as it
    /// runs the pre-compact hooks, as it starts, and every 30 seconds after.
    /// The conversation says it once; the next compaction says it again.
    #[test]
    fn a_compaction_starts_once_however_often_claude_code_repeats_it() {
        let mut t = Translator::default();
        let compacting = json!({"type": "system", "subtype": "status", "status": "compacting"});
        let mode = json!({"type": "system", "subtype": "status", "status": "compacting",
            "permissionMode": "default"});
        let boundary = json!({"type": "system", "subtype": "compact_boundary",
            "compact_metadata": {"trigger": "auto", "pre_tokens": 469684, "post_tokens": 39236}});
        let kinds = |out: Vec<Value>| -> Vec<String> {
            out.iter()
                .map(|event| event["type"].as_str().unwrap_or_default().to_string())
                .collect()
        };
        let out = feed(
            &mut t,
            &[
                compacting.clone(),
                compacting.clone(),
                mode,
                compacting.clone(),
                boundary.clone(),
            ],
        );
        assert_eq!(kinds(out), ["compaction_start", "compaction_end"]);
        let out = feed(&mut t, &[compacting.clone(), compacting.clone(), boundary]);
        assert_eq!(kinds(out), ["compaction_start", "compaction_end"]);
        // One cut short with no result of its own ends with its turn.
        let result = json!({"type": "result", "subtype": "success", "is_error": false});
        let out = feed(&mut t, &[compacting.clone(), result]);
        assert_eq!(kinds(out)[0], "compaction_start");
        let out = feed(&mut t, &[compacting]);
        assert_eq!(kinds(out), ["compaction_start"]);
    }

    #[test]
    fn tools_take_pi_names_and_keys() {
        let (name, args) = tool_call("Edit", &json!({"file_path": "src/a.rs"}));
        assert_eq!((name.as_str(), &args["path"]), ("edit", &json!("src/a.rs")));
        assert_eq!(tool_call("Glob", &json!({"pattern": "*.rs"})).0, "find");
        let (name, args) = tool_call("WebFetch", &json!({"url": "u"}));
        assert_eq!((name.as_str(), &args["url"]), ("WebFetch", &json!("u")));
    }

    #[test]
    fn init_names_the_session_and_initialize_the_models() {
        let mut t = Translator::default();
        t.record(&json!({
            "type": "system", "subtype": "init", "session_id": "s1",
            "model": "claude-opus-5", "permissionMode": "default",
            "slash_commands": ["review", "compact"],
            "mcp_servers": [
                {"name": "engram", "status": "connected"},
                {"name": "claude.ai Gmail", "status": "needs-auth"},
                {"status": "failed"}
            ],
        }));
        assert_eq!(
            t.session.mcp_servers,
            vec![
                ("engram".into(), "connected".into()),
                ("claude.ai Gmail".into(), "needs-auth".into())
            ]
        );
        t.session.initialized(&json!({
            "models": [{"value": "claude-opus-5", "displayName": "Opus"}],
            "commands": [{"name": "review", "description": "Review"}],
            "current_permission_mode": "acceptEdits",
        }));
        assert_eq!(t.session.id.as_deref(), Some("s1"));
        assert_eq!(t.session.model_info()["name"], "Opus");
        assert_eq!(t.session.model_info()["provider"], PROVIDER);
        assert_eq!(t.session.commands, vec![("review".into(), "Review".into())]);
        assert_eq!(t.session.permission_mode.as_deref(), Some("acceptEdits"));
    }

    /// The `initialize` answer of Claude Code 2.x, trimmed: each model says
    /// whether it has an effort setting and its levels.
    fn models_with_effort() -> Value {
        json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)",
             "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5",
             "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
            {"value": "claude-sonnet-4-6", "resolvedModel": "claude-sonnet-4-6", "displayName": "Sonnet 4.6",
             "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "max"]},
            {"value": "claude-haiku-4-5", "displayName": "Haiku 4.5"},
        ]})
    }

    #[test]
    fn each_model_has_the_effort_levels_initialize_lists() {
        let mut session = Session::default();
        session.initialized(&models_with_effort());
        let five = ["low", "medium", "high", "xhigh", "max"];
        // Before a model is known: the default one's.
        assert_eq!(session.effort_levels(None), five);
        // By value or by resolved id.
        assert_eq!(session.effort_levels(Some("opus")), five);
        assert_eq!(session.effort_levels(Some("claude-opus-5-5")), five);
        assert_eq!(
            session.effort_levels(Some("claude-sonnet-4-6")),
            ["low", "medium", "high", "max"]
        );
        // No effort setting, or a model it never listed.
        assert!(session.effort_levels(Some("claude-haiku-4-5")).is_empty());
        assert!(session.effort_levels(Some("unknown")).is_empty());
    }

    #[test]
    fn the_model_says_whether_it_has_an_effort_setting() {
        let mut session = Session::default();
        session.initialized(&models_with_effort());
        // Before the first turn: the account's default model.
        assert_eq!(session.model_info()["id"], "default");
        assert_eq!(session.model_info()["name"], "Default (recommended)");
        assert_eq!(session.model_info()["reasoning"], true);
        session.model = Some("claude-haiku-4-5".into());
        assert_eq!(session.model_info()["reasoning"], false);
        // Without a model list there is no default to name.
        assert_eq!(Session::default().model_info(), Value::Null);
    }

    #[test]
    fn get_settings_tells_the_effort_applied() {
        let mut session = Session::default();
        session.settings(&json!({"applied": {"model": "claude-opus-5-5", "effort": "medium"}}));
        assert_eq!(session.effort.as_deref(), Some("medium"));
        // An answer without one keeps what was known.
        session.settings(&json!({"applied": {}}));
        assert_eq!(session.effort.as_deref(), Some("medium"));
    }

    #[test]
    fn a_streamed_turn_with_a_tool_reads_as_pi_events_in_the_transcript() {
        let mut t = Translator::default();
        let events = feed(
            &mut t,
            &[
                json!({"type": "user", "message": {"role": "user", "content": "fix it"}, "parent_tool_use_id": null}),
                stream(
                    json!({"type": "message_start", "message": {"id": "m1", "usage": {"input_tokens": 10}}}),
                ),
                stream(
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                ),
                stream(
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "On "}}),
                ),
                stream(
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "it."}}),
                ),
                stream(
                    json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use"}}),
                ),
                stream(
                    json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 7}}),
                ),
                stream(json!({"type": "message_stop"})),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m1", "content": [
                    {"type": "text", "text": "On it."},
                    {"type": "tool_use", "id": "t1", "name": "Edit", "input": {"file_path": "a.rs", "old_string": "x", "new_string": "y"}},
                ]}}),
                json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "done"},
                ]}}),
                json!({"type": "result", "subtype": "success", "is_error": false}),
            ],
        );
        let kinds: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        assert_eq!(kinds.first(), Some(&"agent_start"));
        assert_eq!(kinds.last(), Some(&"agent_settled"));
        assert_eq!(kinds.iter().filter(|k| **k == "agent_start").count(), 1);

        let mut transcript = Transcript::default();
        for event in &events {
            transcript.apply(event);
        }
        let text = format!("{:?}", transcript.items);
        assert!(text.contains("fix it"), "{text}");
        assert!(text.contains("On it."), "{text}");
        assert!(text.contains("-x\\n+y"), "{text}");
        let end = events
            .iter()
            .find(|e| e["type"] == "message_end" && e["message"]["role"] == "assistant")
            .unwrap();
        assert_eq!(end["message"]["usage"]["output"], 7);
        assert_eq!(end["message"]["stopReason"], "toolUse");
    }

    /// What the transcript shows as the user's prompts for `records`.
    fn prompts(records: &[Value]) -> Vec<Value> {
        feed(&mut Translator::default(), records)
            .into_iter()
            .filter(|e| e["type"] == "message_start" && e["message"]["role"] == "user")
            .map(|e| e["message"]["content"].clone())
            .collect()
    }

    fn echo(content: Value) -> Value {
        json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": content}})
    }

    #[test]
    fn a_slash_command_shows_as_typed_not_as_claude_codes_tags() {
        let skill = echo(json!(
            "<command-message>find-skills</command-message>\n<command-name>/find-skills</command-name>"
        ));
        assert_eq!(prompts(&[skill]), vec![json!("/find-skills")]);
        // Its arguments follow it; the tags may come in any order.
        let with_args = echo(json!(
            "<command-name>/review</command-name>\n            <command-message>review</command-message>\n            <command-args>PR 12</command-args>"
        ));
        assert_eq!(prompts(&[with_args]), vec![json!("/review PR 12")]);
        // As text blocks too.
        let blocks = echo(
            json!([{"type": "text", "text": "<command-name>/compact</command-name>\n<command-args></command-args>"}]),
        );
        assert_eq!(prompts(&[blocks]), vec![json!("/compact")]);
    }

    #[test]
    fn a_prompt_that_only_mentions_the_tags_stays_as_typed() {
        let text = "Why does <command-name>/x</command-name> show up raw?";
        assert_eq!(prompts(&[echo(json!(text))]), vec![json!(text)]);
    }

    #[test]
    fn claude_codes_own_messages_to_the_model_stay_out_of_the_transcript() {
        // A skill's instructions and a local command's caveat are marked isMeta.
        let mut skill_body =
            echo(json!([{"type": "text", "text": "Base directory for this skill: ..."}]));
        skill_body["isMeta"] = json!(true);
        let mut caveat = echo(json!(
            "<local-command-caveat>The command below was run directly in Claude Code.</local-command-caveat>"
        ));
        caveat["isMeta"] = json!(true);
        assert!(prompts(&[skill_body, caveat]).is_empty());
    }

    /// A background task's note reaches the model as a user turn; it starts
    /// the turn that answers it but is never drawn as the user's message.
    #[test]
    fn a_background_tasks_note_is_not_the_users_message() {
        let note = "<task-notification>\n<task-id>a1</task-id>\n<status>completed</status>\n</task-notification>";
        let mut tagged = echo(json!(note));
        tagged["origin"] = json!({"kind": "task-notification", "producer": "session-task"});
        let untagged = echo(json!([{"type": "text", "text": note}]));
        assert!(prompts(&[tagged.clone(), untagged]).is_empty());
        let events = feed(&mut Translator::default(), &[tagged]);
        assert_eq!(
            events.iter().filter(|e| e["type"] == "agent_start").count(),
            1,
            "the turn answering it starts"
        );
        // A prompt that only quotes the tag later on is the user's.
        let quoted = "What does <task-notification> mean?";
        assert_eq!(prompts(&[echo(json!(quoted))]), vec![json!(quoted)]);
    }

    /// What a model change prints comes as a user message while nothing
    /// runs: it is not the user's, and no turn starts, as none would end.
    #[test]
    fn what_a_command_prints_is_not_the_users_message_and_starts_no_turn() {
        let printed = |tag: &str, text: &str| format!("<{tag}>{text}</{tag}>");
        let mut model = echo(json!(printed(
            "local-command-stdout",
            "Set model to `claude-fable-5-2`"
        )));
        model["isReplay"] = json!(true);
        let failed = echo(json!([{"type": "text", "text":
            printed("local-command-stderr", "Unknown model")}]));
        let mut t = Translator::default();
        assert_eq!(feed(&mut t, &[model.clone(), failed]), Vec::<Value>::new());
        assert!(!t.running());

        // During a turn it changes nothing either: the turn goes on and ends.
        let events = feed(
            &mut t,
            &[
                echo(json!("go on")),
                model,
                json!({"type": "result", "subtype": "success", "is_error": false}),
            ],
        );
        let kinds: Vec<&str> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        assert_eq!(kinds, ["agent_start", "message_start", "agent_settled"]);

        // A prompt that quotes the tag is the user's, also at its start.
        for quoted in [
            "What does <local-command-stdout> mean?",
            "<local-command-stdout>x</local-command-stdout> shows up in my chat",
        ] {
            assert_eq!(prompts(&[echo(json!(quoted))]), vec![json!(quoted)]);
        }
    }

    #[test]
    fn a_message_without_a_stream_shows_whole_and_subagents_stay_out() {
        let mut t = Translator::default();
        let events = feed(
            &mut t,
            &[
                json!({"type": "assistant", "parent_tool_use_id": "agent1", "message": {"id": "s", "content": [{"type": "text", "text": "inside"}]}}),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [{"type": "text", "text": "hello"}]}}),
            ],
        );
        let shown: Vec<&Value> = events
            .iter()
            .filter(|e| e["type"] == "message_end")
            .collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0]["message"]["content"][0]["text"], "hello");
    }

    /// The records Claude Code wrote for a real foreground subagent, in
    /// order: started, its prompt, a progress line, one tool and its result,
    /// its answer, then done.
    fn subagent_run() -> Vec<Value> {
        let child = |kind: &str, content: Value| json!({"type": kind, "parent_tool_use_id": "toolu_agent", "message": {"id": "msg_s1", "model": "claude-haiku-4-5-20251001", "content": content}});
        vec![
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m1", "content": [
                {"type": "tool_use", "id": "toolu_agent", "name": "Agent", "input": {"description": "List files", "subagent_type": "Explore", "prompt": "Count the files."}}
            ]}}),
            json!({"type": "system", "subtype": "task_started", "task_id": "a9ae", "tool_use_id": "toolu_agent", "description": "List files", "subagent_type": "Explore", "is_backgrounded": false, "task_type": "local_agent", "prompt": "Count the files."}),
            child(
                "user",
                json!([{"type": "text", "text": "Count the files."}]),
            ),
            json!({"type": "system", "subtype": "task_progress", "task_id": "a9ae", "description": "Finding *", "usage": {"total_tokens": 41124, "tool_uses": 1}, "last_tool_name": "Glob"}),
            child(
                "assistant",
                json!([{"type": "tool_use", "id": "toolu_glob", "name": "Glob", "input": {"pattern": "*"}}]),
            ),
            child(
                "user",
                json!([{"type": "tool_result", "tool_use_id": "toolu_glob", "content": "a.rs\nb.rs"}]),
            ),
            json!({"type": "assistant", "parent_tool_use_id": "toolu_agent", "message": {"id": "msg_s2", "content": [{"type": "text", "text": "There are 2 files."}]}}),
            json!({"type": "system", "subtype": "task_updated", "task_id": "a9ae", "patch": {"status": "completed", "end_time": 1796620790639_u64}}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "a9ae", "tool_use_id": "toolu_agent", "status": "completed", "summary": "There are 2 files."}),
        ]
    }

    /// A subagent shows as a helper with its own thread, from the records
    /// Claude Code writes, and its messages stay out of the transcript.
    #[test]
    fn a_subagent_becomes_a_helper_with_its_thread() {
        let mut t = Translator::default();
        let records = subagent_run();
        let events = feed(&mut t, &records[..2]);
        assert!(events.iter().all(|e| e["type"] != "message_end"));
        let started = crate::activity::parse(&[t.take_helpers().expect("a document")]).unwrap();
        let [task] = started.tasks.as_slice() else {
            panic!("one helper: {started:?}")
        };
        assert_eq!(task.summary.id, "a9ae");
        assert_eq!(task.summary.agent, "Explore");
        assert_eq!(task.summary.label.as_deref(), Some("List files"));
        assert_eq!(task.summary.prompt.as_deref(), Some("Count the files."));
        assert_eq!(task.summary.status, "running");
        assert!(task.summary.started_at.is_some());
        assert_eq!(started.summary.running, 1);
        assert!(t.take_helpers().is_none(), "nothing changed since");

        // The subagent's messages never reach the transcript.
        let events = feed(&mut t, &records[2..]);
        assert!(
            events
                .iter()
                .all(|e| e["type"] != "message_end" && e["type"] != "message_start"),
            "{events:?}"
        );
        let done = crate::activity::parse(&[t.take_helpers().unwrap()]).unwrap();
        let task = &done.tasks[0];
        assert_eq!(task.summary.status, "completed");
        assert_eq!(task.summary.ended_at, Some(1796620790639));
        assert_eq!((task.summary.turns, task.summary.tool_calls), (2, 1));
        // The model its messages name, and the tokens its progress counted.
        assert_eq!(
            task.summary.model.as_deref(),
            Some("claude-haiku-4-5-20251001")
        );
        assert_eq!(task.summary.tokens, Some(41124));
        assert_eq!(done.summary.finished, 1);
        assert_eq!(done.summary.running, 0);
        match task.thread.items.as_slice() {
            [
                crate::activity::ThreadItem::Tool {
                    name,
                    args,
                    running,
                    is_error,
                    output,
                },
                crate::activity::ThreadItem::Text { text },
            ] => {
                assert_eq!(name, "Glob");
                assert_eq!(args, r#"{"pattern":"*"}"#);
                assert!(!running && !is_error);
                assert_eq!(output.as_deref(), Some("a.rs\nb.rs"));
                assert_eq!(text, "There are 2 files.");
            }
            other => panic!("tool then answer: {other:?}"),
        }
    }

    /// Claude Code often sends a subagent's answer only in its final
    /// notice: it ends the thread then.
    #[test]
    fn a_helpers_answer_from_its_final_notice_ends_its_thread() {
        let mut t = Translator::default();
        let mut records = subagent_run();
        records.remove(6);
        feed(&mut t, &records);
        let activity = crate::activity::parse(&[t.take_helpers().unwrap()]).unwrap();
        match activity.tasks[0].thread.items.as_slice() {
            [
                crate::activity::ThreadItem::Tool { .. },
                crate::activity::ThreadItem::Text { text },
            ] => assert_eq!(text, "There are 2 files."),
            other => panic!("tool then answer: {other:?}"),
        }
    }

    /// Stopping its process would lose a background command, a subagent or a
    /// wake-up it scheduled; with none, nothing.
    #[test]
    fn background_work_and_schedules_count_as_work() {
        let task = |subtype: &str, agent: bool| {
            let mut record = json!({"type": "system", "subtype": subtype, "task_id": "b1",
                "tool_use_id": "t1", "status": "completed", "description": "npm run dev",
                "task_type": if agent { "local_agent" } else { "local_bash" }});
            if agent {
                record["subagent_type"] = "worker".into();
            }
            record
        };
        for agent in [false, true] {
            let mut t = Translator::default();
            assert!(!t.works_on());
            t.record(&task("task_started", agent));
            assert!(t.works_on(), "agent: {agent}");
            t.record(&task("task_notification", agent));
            assert!(!t.works_on(), "agent: {agent}");
        }
        for tool in ["ScheduleWakeup", "CronCreate"] {
            let mut t = Translator::default();
            t.record(
                &json!({"type": "assistant", "message": {"id": "m1", "role": "assistant",
                "content": [{"type": "tool_use", "id": "t1", "name": tool, "input": {}}]}}),
            );
            assert!(t.works_on(), "{tool}");
        }
    }

    /// Claude Code takes up the schedules of a conversation it resumes, with
    /// no call made again: the saved conversation says it has them.
    #[test]
    fn a_resumed_conversation_that_scheduled_counts_as_work() {
        let call = |tool: &str| {
            json!({"type": "assistant", "message": {"role": "assistant",
                "content": [{"type": "tool_use", "id": "t1", "name": tool, "input": {}}]}})
            .to_string()
        };
        let resumed = |text: &str| {
            let mut t = Translator::default();
            t.resume(text, Some("s1"));
            t.works_on()
        };
        assert!(resumed(&format!(
            "{}\n{}",
            call("Bash"),
            call("CronCreate")
        )));
        assert!(resumed(&call("ScheduleWakeup")));
        assert!(!resumed(&call("Bash")));
        // Talking about one is not scheduling.
        let said =
            json!({"type": "user", "message": {"role": "user", "content": "what is CronCreate?"}});
        assert!(!resumed(&said.to_string()));
    }

    /// What a conversation scheduled stops counting once something shows it
    /// is over: a turn after its time, or it was stopped, deleted or
    /// refused. The clock alone doesn't: a computer that slept past a
    /// wake-up's time still has it to come. A saved conversation keeps its
    /// calls for good.
    #[test]
    fn a_schedule_that_is_over_is_no_work() {
        let call = |at: &str, id: &str, tool: &str, input: Value| {
            json!({"type": "assistant",
                "message": {"role": "assistant", "content": [
                    {"type": "tool_use", "id": id, "name": tool, "input": input}]}, "timestamp": format!("2026-01-05T{at}:00.000Z")})
            .to_string()
        };
        let answer = |at: &str, id: &str, text: &str, failed: bool| {
            json!({"type": "user", "timestamp": format!("2026-01-05T{at}:00.000Z"),
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": id, "content": text, "is_error": failed}]}})
            .to_string()
        };
        let said = |at: &str| call(at, "t", "Bash", json!({"command": "ls"}));
        let works = |lines: &[&String]| {
            let text: Vec<&str> = lines.iter().map(|line| line.as_str()).collect();
            let mut t = Translator::default();
            t.resume(&text.join("\n"), Some("s1"));
            t.works_on()
        };

        // Twenty minutes from its result, forty after the call: a slow tool
        // before it, or a permission that waited.
        let wake = call(
            "10:00",
            "w",
            "ScheduleWakeup",
            json!({"delaySeconds": 1200}),
        );
        let set = answer("10:40", "w", "Next wakeup scheduled", false);
        assert!(works(&[&wake]), "not answered yet");
        assert!(
            works(&[&wake, &set]),
            "long past, but nothing says it fired"
        );
        assert!(
            works(&[&wake, &set, &said("10:59")]),
            "a turn before its time"
        );
        assert!(!works(&[&wake, &set, &said("11:00")]), "a turn after it");
        let input = json!({"timestamp": "2999-01-01T00:00:00.000Z"});
        let about_time = call("10:50", "t", "mcp__log__find", input);
        assert!(
            works(&[&wake, &set, &about_time]),
            "a time in a tool's input"
        );
        let mut helper: Value = serde_json::from_str(&said("11:00")).unwrap();
        helper["isSidechain"] = json!(true);
        assert!(works(&[&wake, &set, &helper.to_string()]), "a subagent's");
        let refused = answer("10:00", "w", "not in a loop", true);
        assert!(!works(&[&wake, &refused]), "refused");
        let stop = call("10:41", "x", "ScheduleWakeup", json!({"stop": true}));
        let stopped = answer("10:41", "x", "Loop ended", false);
        assert!(works(&[&wake, &set, &stop]), "not stopped yet");
        assert!(!works(&[&wake, &set, &stop, &stopped]), "stopped");
        let next = call("10:41", "n", "ScheduleWakeup", json!({"delaySeconds": 60}));
        let next_set = answer("10:41", "n", "Next wakeup scheduled", false);
        let both = [&wake, &set, &stop, &next, &stopped, &next_set];
        assert!(works(&both), "one made after the stop stays");

        let cron = call(
            "10:00",
            "c",
            "CronCreate",
            json!({"cron": "7 9 * * *", "prompt": "p"}),
        );
        let made = answer("10:00", "c", "Scheduled job 1a2b3c4d (every day)", false);
        let delete = |id: &str| call("10:01", "d", "CronDelete", json!({"id": id}));
        let deleted = answer("10:01", "d", "Cancelled", false);
        assert!(works(&[&cron, &made, &said("23:00")]));
        assert!(!works(&[&cron, &made, &delete("1a2b3c4d"), &deleted]));
        assert!(
            works(&[&cron, &made, &delete("1a2b"), &deleted]),
            "another's id"
        );
        let failed = answer("10:01", "d", "no such job", true);
        assert!(works(&[&cron, &made, &delete("1a2b3c4d"), &failed]));
    }

    /// The same while its process runs: a wake-up holds until the turn it
    /// starts, or one of the user's after its time.
    #[test]
    fn a_wake_up_is_over_once_a_turn_starts_after_its_time() {
        let mut t = Translator::default();
        t.record(
            &json!({"type": "assistant", "message": {"id": "m1", "role": "assistant", "content": [
                {"type": "tool_use", "id": "w", "name": "ScheduleWakeup", "input": {"delaySeconds": 60}}]}}),
        );
        t.record(
            &json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "w", "content": "ok"}]}}),
        );
        t.record(&json!({"type": "result", "subtype": "success", "is_error": false}));
        let prompt = json!({"type": "user", "message": {"role": "user", "content": "go on"}});
        t.record(&prompt);
        t.record(&json!({"type": "result", "subtype": "success", "is_error": false}));
        assert!(t.works_on(), "a turn before its time");
        t.schedules.make_due();
        assert!(t.works_on(), "due, and nothing started");
        t.record(&prompt);
        assert!(!t.works_on());
    }

    /// A background shell command is a job: running from its start, then
    /// how it ended, with its output file when Claude Code names one.
    #[test]
    fn a_background_command_is_a_job_from_start_to_end() {
        let mut t = Translator::default();
        let jobs = |out: Vec<Value>| -> Vec<Value> {
            out.into_iter()
                .filter(|event| event["type"] == "job_update")
                .map(|event| event["details"]["gentleJobs"].clone())
                .collect()
        };
        let started = jobs(t.record(&json!({"type": "system", "subtype": "task_started",
            "task_id": "b1", "tool_use_id": "t1", "task_type": "local_bash", "description": "npm run dev"})));
        assert_eq!(
            started,
            [
                json!({"jobId": "b1", "kind": "bash", "label": "npm run dev", "status": "running", "outputPath": null})
            ]
        );
        // A subagent is no job.
        let helper = jobs(
            t.record(&json!({"type": "system", "subtype": "task_started",
            "task_id": "s1", "task_type": "local_agent", "subagent_type": "worker"})),
        );
        assert!(helper.is_empty());
        assert!(
            jobs(
                t.record(&json!({"type": "system", "subtype": "task_notification",
            "task_id": "s1", "status": "completed"}))
            )
            .is_empty()
        );
        // The `Bash` call's result says where its output goes.
        let told = jobs(t.record(&json!({"type": "user",
            "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": "Command running in background"}]},
            "tool_use_result": {"backgroundTaskId": "b1", "outputPath": "/tmp/b1.output"}})));
        assert_eq!(told[0]["status"], "running");
        assert_eq!(told[0]["outputPath"], "/tmp/b1.output");
        let ended = jobs(
            t.record(&json!({"type": "system", "subtype": "task_notification",
            "task_id": "b1", "status": "failed"})),
        );
        assert_eq!(ended[0]["status"], "failed");
        assert_eq!(ended[0]["label"], "npm run dev");
        assert_eq!(ended[0]["outputPath"], "/tmp/b1.output");
        let job = crate::gentle_state::job_from_details(&json!({"gentleJobs": ended[0].clone()}))
            .unwrap();
        assert_eq!(job.outcome(), crate::gentle_state::JobOutcome::Failed);
        // Ended once: a repeated notice adds nothing.
        assert!(
            jobs(
                t.record(&json!({"type": "system", "subtype": "task_notification",
            "task_id": "b1", "status": "failed"}))
            )
            .is_empty()
        );
    }

    /// A stopped subagent reads as cancelled, a failed one keeps why, and a
    /// background shell command is no helper.
    #[test]
    fn a_helper_ends_stopped_or_failed_and_shell_tasks_stay_out() {
        let mut t = Translator::default();
        feed(
            &mut t,
            &[
                json!({"type": "system", "subtype": "task_started", "task_id": "b1", "tool_use_id": "t1", "task_type": "local_bash", "description": "npm test"}),
                json!({"type": "system", "subtype": "task_started", "task_id": "s1", "tool_use_id": "t2", "subagent_type": "worker", "task_type": "local_agent"}),
                json!({"type": "system", "subtype": "task_started", "task_id": "f1", "tool_use_id": "t3", "subagent_type": "worker", "task_type": "local_agent"}),
                json!({"type": "assistant", "parent_tool_use_id": "t2", "message": {"id": "x", "content": [{"type": "tool_use", "id": "long", "name": "Bash", "input": {"command": "sleep 99"}}]}}),
                json!({"type": "system", "subtype": "task_notification", "task_id": "s1", "status": "stopped"}),
                json!({"type": "system", "subtype": "task_notification", "task_id": "f1", "status": "failed", "summary": "API error"}),
            ],
        );
        let activity = crate::activity::parse(&[t.take_helpers().unwrap()]).unwrap();
        let ids: Vec<&str> = activity
            .tasks
            .iter()
            .map(|t| t.summary.id.as_str())
            .collect();
        assert_eq!(ids, ["s1", "f1"]);
        let stopped = &activity.tasks[0];
        assert_eq!(stopped.summary.status, "cancelled");
        assert!(stopped.summary.ended_at.is_some());
        assert!(
            matches!(
                stopped.thread.items.as_slice(),
                [crate::activity::ThreadItem::Tool { running: false, .. }]
            ),
            "a stopped helper's tool no longer runs"
        );
        let failed = &activity.tasks[1];
        assert_eq!(failed.summary.status, "failed");
        assert_eq!(failed.summary.error.as_deref(), Some("API error"));
    }

    /// A gentle_ui call through the app's MCP server shows as Pi's
    /// `gentle_ui` call, and its result's `_meta` (which the model never
    /// sees) carries the surface the panel is drawn from.
    #[test]
    fn a_gentle_ui_call_by_mcp_becomes_a_panel() {
        let mut t = Translator::default();
        let mut transcript = Transcript::default();
        let input = json!({"action": "show", "id": "sprint", "kind": "kanban", "spec": {"columns": [], "cards": []}});
        let surface = json!({"id": "sprint", "version": 1, "kind": "kanban", "title": "Sprint",
            "spec": {"columns": [{"id": "todo", "label": "To do"}], "cards": []}});
        let start = t.record(&json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m",
            "content": [{"type": "tool_use", "id": "call-1", "name": GENUI_TOOL, "input": input}]}}));
        let started = start
            .iter()
            .find(|e| e["type"] == "tool_execution_start")
            .unwrap();
        assert_eq!(started["toolName"], crate::genui::TOOL);
        assert_eq!(started["args"], input);
        assert_eq!(t.open_genui_call().as_deref(), Some("call-1"));

        let end = t.record(&json!({"type": "user", "parent_tool_use_id": null,
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "call-1",
                "content": [{"type": "text", "text": "Board \"Sprint\" (sprint, v1) is shown"}]}]},
            "tool_use_result": {"content": "Board", "_meta": {"polymate": {"details": surface}}}}));
        assert_eq!(end[0]["result"]["details"], surface);
        assert_eq!(t.open_genui_call(), None);

        for event in start.iter().chain(&end) {
            transcript.apply(event);
        }
        let panel = transcript.items.iter().find_map(|item| match item {
            crate::transcript::Item::Tool { name, details, .. } if name == crate::genui::TOOL => {
                crate::genui::snapshot(details)
            }
            _ => None,
        });
        let panel = panel.expect("the transcript holds the panel");
        assert_eq!(
            (panel.id.as_str(), panel.kind.as_str(), panel.version),
            ("sprint", "kanban", 1)
        );
    }

    /// A real turn recorded from Claude Code 2.1.337 (Haiku, one Bash call),
    /// stripped to the records the translator reads.
    #[test]
    fn a_recorded_turn_ends_settled_with_its_tool_and_answer() {
        let mut t = Translator::default();
        let mut transcript = Transcript::default();
        let mut kinds = Vec::new();
        for line in include_str!("../tests/fixtures/claude_code_turn.jsonl").lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            for event in t.record(&record) {
                kinds.push(event["type"].as_str().unwrap_or_default().to_string());
                transcript.apply(&event);
            }
        }
        assert_eq!(kinds.first().map(String::as_str), Some("agent_start"));
        assert_eq!(kinds.last().map(String::as_str), Some("agent_settled"));
        assert!(!transcript.running);
        assert_eq!(transcript.running_tools(), 0);
        let items = format!("{:?}", transcript.items);
        assert!(items.contains("float-probe"), "{items}");
        assert!(items.contains("Done") || items.contains("done"), "{items}");
        assert!(t.session.cost > 0.0);
    }

    #[test]
    fn a_failed_turn_says_why_and_settles() {
        let mut t = Translator::default();
        t.record(&stream(
            json!({"type": "message_start", "message": {"id": "m"}}),
        ));
        let events = t.record(&json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true,
            "result": "", "errors": ["Interrupted"],
        }));
        assert_eq!(events[0]["message"]["content"], "Interrupted");
        assert_eq!(events[1]["message"]["stopReason"], "aborted");
        assert_eq!(events[2]["type"], "agent_settled");
    }

    /// The records of one finished task call.
    fn task_call(id: &str, tool: &str, input: Value, result: Value) -> [Value; 2] {
        [
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": format!("m-{id}"), "content": [
                {"type": "tool_use", "id": id, "name": tool, "input": input}]}}),
            json!({"type": "user", "parent_tool_use_id": null, "tool_use_result": result, "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id, "content": "ok"}]}}),
        ]
    }

    /// A conversation that created two tasks and started the first.
    fn two_tasks() -> Vec<Value> {
        [
            task_call(
                "c1",
                "TaskCreate",
                json!({"subject": "Build", "description": "d", "activeForm": "Building"}),
                json!({"task": {"id": "1", "subject": "Build"}}),
            ),
            task_call(
                "c2",
                "TaskCreate",
                json!({"subject": "Test", "description": "d"}),
                json!({"task": {"id": "2", "subject": "Test"}}),
            ),
            task_call(
                "u1",
                "TaskUpdate",
                json!({"taskId": "1", "status": "in_progress"}),
                json!({"success": true, "taskId": "1", "updatedFields": ["status"],
                    "statusChange": {"from": "pending", "to": "in_progress"}}),
            ),
        ]
        .concat()
    }

    fn finish(id: &str, task: &str) -> [Value; 2] {
        task_call(
            id,
            "TaskUpdate",
            json!({"taskId": task, "status": "completed"}),
            json!({"success": true, "taskId": task, "updatedFields": ["status"]}),
        )
    }

    /// `title:status` of the list a result's (or event's) details carry.
    fn listed(details: &Value) -> Option<Vec<String>> {
        let tasks = crate::tools::todo_tasks(details)?;
        Some(
            tasks
                .iter()
                .map(|task| format!("{}:{}", task.title, task.status))
                .collect(),
        )
    }

    #[test]
    fn a_task_call_ends_with_the_list_live_and_saved() {
        let events = feed(&mut Translator::default(), &two_tasks());
        let ends: Vec<&Value> = events
            .iter()
            .filter(|event| event["type"] == "tool_execution_end")
            .collect();
        let lists: Vec<_> = ends
            .iter()
            .map(|end| listed(&end["result"]["details"]).unwrap())
            .collect();
        assert_eq!(
            lists,
            [
                vec!["Build:pending"],
                vec!["Build:pending", "Test:pending"],
                vec!["Build:in_progress", "Test:pending"],
            ]
        );
        assert_eq!(
            crate::tools::todo_tasks(&ends[2]["result"]["details"]).unwrap()[0].note,
            Some("Building".into())
        );

        // The saved records name the result `toolUseResult`.
        let mut records = two_tasks();
        for record in &mut records {
            let result = record["tool_use_result"].take();
            record["toolUseResult"] = result;
        }
        let messages = transcript_messages(&saved(&records));
        let last = messages.last().unwrap();
        assert_eq!(last["role"], "toolResult");
        assert_eq!(listed(&last["details"]).unwrap(), lists[2]);
    }

    #[test]
    fn a_failed_task_call_carries_no_list() {
        let mut records = two_tasks();
        records[5]["tool_use_result"] = json!("Error: no");
        records[5]["message"]["content"][0]["is_error"] = json!(true);
        let events = feed(&mut Translator::default(), &records);
        let end = events.last().unwrap();
        assert_eq!(end["isError"], true);
        assert!(end["result"]["details"].is_null());
        let messages = transcript_messages(&saved(&records));
        assert!(messages.last().unwrap()["details"].is_null());
    }

    #[test]
    fn a_resumed_conversation_goes_on_with_its_list() {
        let mut t = Translator::default();
        t.resume(&saved(&two_tasks()), Some("s1"));
        // Naming the conversation keeps it.
        let init = |id: &str| json!({"type": "system", "subtype": "init", "session_id": id});
        assert!(t.record(&init("s1")).is_empty());
        assert!(t.record(&init("s1")).is_empty(), "each turn says it again");
        let events = feed(&mut t, &finish("u2", "1"));
        assert_eq!(
            listed(&events.last().unwrap()["result"]["details"]).unwrap(),
            ["Build:done", "Test:pending"]
        );
        // `/clear` goes on in another conversation, whose list is empty.
        let events = t.record(&init("s2"));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], TASKS_EVENT);
        assert_eq!(listed(&events[0]["details"]), Some(Vec::new()));
        assert!(t.record(&init("s3")).is_empty(), "nothing left to clear");

        // `/clear` as the first message: no turn named the conversation.
        let mut t = Translator::default();
        t.resume(&saved(&two_tasks()), Some("s1"));
        let events = t.record(&init("s2"));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], TASKS_EVENT);
        assert_eq!(listed(&events[0]["details"]), Some(Vec::new()));

        // A fork's copy always has a name of its own: it keeps the list.
        let mut t = Translator::default();
        t.resume(&saved(&two_tasks()), None);
        assert!(t.record(&init("s2")).is_empty());
        assert_eq!(t.record(&init("s3")).len(), 1, "`/clear` in the fork");
    }

    #[test]
    fn a_subagents_task_calls_change_the_list_without_showing() {
        let mut t = Translator::default();
        feed(&mut t, &two_tasks());
        let [call, mut result] = finish("h1", "1");
        let mut call = call;
        call["parent_tool_use_id"] = json!("agent");
        result["parent_tool_use_id"] = json!("agent");
        assert!(t.record(&call).is_empty());
        let events = t.record(&result);
        assert_eq!(events.len(), 1, "no card for its call");
        assert_eq!(events[0]["type"], TASKS_EVENT);
        assert_eq!(
            listed(&events[0]["details"]).unwrap(),
            ["Build:done", "Test:pending"]
        );
    }

    #[test]
    fn task_calls_read_as_gentle_shells_todo() {
        let card = |tool: &str, input: Value| {
            let (name, args) = tool_call(tool, &input);
            let summary = crate::tools::summarize(&name, &args, &Value::Null);
            format!("{} {}", summary.title, summary.subject)
        };
        assert_eq!(
            card(
                "TaskCreate",
                json!({"subject": "Write the tests", "description": "d"})
            ),
            "Todo create · Write the tests"
        );
        assert_eq!(
            card(
                "TaskUpdate",
                json!({"taskId": "3", "status": "in_progress"})
            ),
            "Todo #3 · in progress"
        );
        assert_eq!(
            card("TaskUpdate", json!({"taskId": "3", "addBlockedBy": ["1"]})),
            "Todo #3"
        );
        assert_eq!(card("TaskList", json!({})), "Todo list");
        assert_eq!(card("TodoWrite", json!({"todos": []})), "Todo write");
        // Background tasks are something else.
        assert_eq!(
            tool_call("TaskStop", &json!({"task_id": "b1"})).0,
            "TaskStop"
        );
    }

    fn saved(records: &[Value]) -> String {
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(
                "
",
            )
    }

    #[test]
    fn a_saved_conversation_reads_back_as_pi_messages() {
        let text = saved(&[
            json!({"type": "session-owner", "sessionId": "s1"}),
            json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "<local-command-caveat>x</local-command-caveat>"}}),
            json!({"type": "user", "message": {"role": "user", "content": "<command-message>review</command-message>
<command-name>/review</command-name>
<command-args>PR 12</command-args>"}}),
            json!({"type": "user", "message": {"role": "user", "content": "Edit the file"}}),
            json!({"type": "user", "origin": {"kind": "task-notification"},
                "message": {"role": "user", "content": "<task-notification>\n<task-id>b1</task-id>\n</task-notification>"}}),
            json!({"type": "user", "isCompactSummary": true, "isVisibleInTranscriptOnly": true,
                "message": {"role": "user", "content": "This session is being continued"}}),
            json!({"type": "user", "message": {"role": "user",
                "content": "<local-command-stdout>Set model to `claude-fable-5-2`</local-command-stdout>"}}),
            json!({"type": "system", "subtype": "local_command", "content": "<local-command-stdout>x</local-command-stdout>"}),
            json!({"type": "assistant", "message": {"id": "m1", "content": [{"type": "thinking", "thinking": "", "signature": "x"}]}}),
            json!({"type": "assistant", "message": {"id": "m1", "content": [{"type": "text", "text": "On it."}]}}),
            json!({"type": "assistant", "message": {"id": "m1", "content": [{"type": "tool_use", "id": "t1", "name": "Edit", "input": {"file_path": "a.rs", "old_string": "a", "new_string": "b"}}], "usage": {"input_tokens": 3, "output_tokens": 4}}}),
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "Updated", "is_error": false}]}, "toolUseResult": {}}),
            json!({"type": "assistant", "isSidechain": true, "message": {"id": "h1", "content": [{"type": "text", "text": "helper"}]}}),
            json!({"type": "assistant", "message": {"id": "m2", "content": [{"type": "text", "text": "Done."}]}}),
            "not json".into(),
        ]);
        let messages = transcript_messages(&text);
        let roles: Vec<&str> = messages.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(
            roles,
            ["user", "user", "assistant", "toolResult", "assistant"]
        );
        assert_eq!(messages[0]["content"], "/review PR 12");
        assert_eq!(messages[1]["content"], "Edit the file");
        assert_eq!(
            messages[2]["content"],
            json!([
                {"type": "text", "text": "On it."},
                {"type": "toolCall", "id": "t1", "name": "edit", "arguments": {"path": "a.rs"}},
            ])
        );
        assert_eq!(messages[2]["usage"]["output"], 4);
        assert_eq!(messages[3]["toolCallId"], "t1");
        assert_eq!(messages[3]["toolName"], "edit");
        assert_eq!(
            messages[3]["details"]["diff"],
            "-a
+b"
        );
        assert_eq!(messages[4]["content"][0]["text"], "Done.");

        let mut transcript = crate::transcript::Transcript::default();
        transcript.load_messages(&messages);
        let items = format!("{:?}", transcript.items);
        assert!(
            items.contains("Edit the file") && items.contains("Done."),
            "{items}"
        );
        assert!(items.contains("Done") && items.contains("a.rs"), "{items}");
        assert!(!items.contains("helper"), "{items}");
    }

    /// Gentle Shell's design tools through the app's MCP server go by Pi's
    /// names, and their results end with the tool's name and the canvas
    /// `details` from `_meta`, which open the canvas in the app.
    #[test]
    fn a_design_call_by_mcp_ends_with_its_canvas() {
        let mut t = Translator::default();
        let canvas = json!({"url": "http://127.0.0.1:5000/t/d/login/", "opened": false, "browserDisabled": true});
        let start = t.record(&json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m",
            "content": [{"type": "tool_use", "id": "d-1", "name": DESIGN_TOOL, "input": {"action": "open", "slug": "login"}},
                {"type": "tool_use", "id": "c-1", "name": DESIGN_COMMENTS_TOOL, "input": {"action": "list"}}]}}));
        let names: Vec<_> = start
            .iter()
            .filter(|e| e["type"] == "tool_execution_start")
            .map(|e| e["toolName"].clone())
            .collect();
        assert_eq!(
            names,
            [json!("gentle_design"), json!("gentle_design_comments")]
        );
        assert_eq!(
            t.open_genui_call(),
            None,
            "only gentle_ui waits for panel updates"
        );
        let end = t.record(&json!({"type": "user", "parent_tool_use_id": null,
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "d-1",
                "content": [{"type": "text", "text": "Design canvas: http://127.0.0.1:5000/t/d/login/"}]}]},
            "tool_use_result": {"content": "Design canvas", "_meta": {"polymate": {"details": canvas}}}}));
        assert_eq!(end[0]["toolName"], "gentle_design");
        assert_eq!(end[0]["result"]["details"], canvas);
        // Every tool's end names it, as Pi's do.
        let bash = t.record(&json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m2",
            "content": [{"type": "tool_use", "id": "b-1", "name": "Bash", "input": {"command": "ls"}}]}}));
        assert!(!bash.is_empty());
        let ended = t.record(&json!({"type": "user", "parent_tool_use_id": null,
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "b-1", "content": "ok"}]}}));
        assert_eq!(ended[0]["toolName"], "bash");
        assert_eq!(ended[0]["result"]["details"], Value::Null);

        let text = saved(&[
            json!({"type": "assistant", "message": {"id": "m1", "content": [
                {"type": "tool_use", "id": "d1", "name": DESIGN_TOOL, "input": {"action": "open"}}]}}),
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "d1", "content": [{"type": "text", "text": "open"}]}]},
                "toolUseResult": {"_meta": {"polymate": {"details": canvas}}}}),
        ]);
        let messages = transcript_messages(&text);
        assert_eq!(messages[0]["content"][0]["name"], "gentle_design");
        assert_eq!(messages[1]["details"], canvas);
    }

    #[test]
    fn a_saved_gentle_ui_call_keeps_its_panel_and_a_missing_result_fails() {
        let text = saved(&[
            json!({"type": "assistant", "message": {"id": "m1", "content": [
                {"type": "tool_use", "id": "g1", "name": GENUI_TOOL, "input": {"title": "T"}},
                {"type": "tool_use", "id": "b1", "name": "Bash", "input": {"command": "ls"}},
            ]}}),
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "g1", "content": [{"type": "text", "text": "shown"}]}]},
                "toolUseResult": {"_meta": {"polymate": {"details": {"surface": 1}}}}}),
        ]);
        let messages = transcript_messages(&text);
        assert_eq!(messages[0]["content"][0]["name"], crate::genui::TOOL);
        assert_eq!(messages[0]["content"][1]["name"], "bash");
        assert_eq!(messages[1]["details"], json!({"surface": 1}));
        assert_eq!(messages.len(), 2, "the Bash call has no result");
    }

    /// The Handoff button's prompt went out of the chat: a restored
    /// conversation leaves it out too, and keeps the agent's reply.
    #[test]
    fn a_restored_conversation_leaves_the_handoff_prompt_out() {
        let records = [
            json!({"type": "user", "message": {"role": "user", "content": "Fix the login."}}),
            json!({"type": "user", "message": {"role": "user", "content": crate::handoff::prompt()}}),
            // One sent by an earlier version, worded differently after its opening.
            json!({"type": "user", "message": {"role": "user",
                "content": format!("{} Write handoff.md.", crate::handoff::OPENING)}}),
            json!({"type": "assistant", "message": {"id": "m1", "role": "assistant",
                "content": [{"type": "text", "text": "handoff.md is written."}]}}),
        ];
        let text: Vec<String> = records.iter().map(Value::to_string).collect();
        let messages = transcript_messages(&text.join(
            "
",
        ));
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert_eq!(messages[0]["content"], "Fix the login.");
        assert_eq!(messages[1]["role"], "assistant");
    }

    #[test]
    fn a_session_saved_before_the_rename_keeps_its_panels_and_designs() {
        let text = saved(&[
            json!({"type": "assistant", "message": {"id": "m1", "content": [
                {"type": "tool_use", "id": "g1", "name": "mcp__batrix__ui", "input": {"title": "T"}},
                {"type": "tool_use", "id": "d1", "name": "mcp__batrix__design_comments", "input": {"action": "list"}},
            ]}}),
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "g1", "content": [{"type": "text", "text": "shown"}]}]},
                "toolUseResult": {"_meta": {"batrix": {"details": {"surface": 1}}}}}),
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "d1", "content": [{"type": "text", "text": "none"}]}]},
                "toolUseResult": {"_meta": {"batrix": {"details": {"comments": []}}}}}),
        ]);
        let messages = transcript_messages(&text);
        assert_eq!(messages[0]["content"][0]["name"], crate::genui::TOOL);
        assert_eq!(messages[0]["content"][1]["name"], "gentle_design_comments");
        assert_eq!(messages[1]["details"], json!({"surface": 1}));
        assert_eq!(messages[2]["details"], json!({"comments": []}));
        // Another server's tool keeps its own name.
        assert_eq!(current_name("mcp__batrixx__ui"), "mcp__batrixx__ui");
        assert_eq!(current_name("mcp__other__ui"), "mcp__other__ui");
    }

    #[test]
    fn an_empty_or_unreadable_file_has_no_messages() {
        assert!(transcript_messages("").is_empty());
        assert!(
            transcript_messages(
                "{\"type\": \"summary\"}
nope"
            )
            .is_empty()
        );
    }
}
