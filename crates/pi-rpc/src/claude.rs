//! Claude Code as the backend of a [`PiProcess`]: the transport half of its
//! adapter (`gentle_core::claude_code` is the pure half).
//!
//! The child is `claude -p` with JSON lines on both pipes. Its stdout records
//! become the Pi-shaped events the session already reads; the app's Pi
//! commands are answered here, written to Claude Code as a user line, or
//! sent as a control request (`interrupt`, `set_model`). A tool Claude Code
//! asks permission for (`can_use_tool`) becomes a confirm dialog, and the
//! answer goes back as a control response.
//!
//! The control envelope (`control_request`/`control_response` with a
//! `request_id`) is the one the Claude Agent SDK writes; Claude Code does
//! not document it as a public contract.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, anyhow};
use gentle_core::claude_code::{Translator, user_input};
use serde_json::{Value, json};

use crate::{Incoming, LaunchSpec, Response, UiMethod, UiRequest};

/// Set to `claude` to run new tabs on Claude Code instead of Gentle Shell.
pub const ENGINE_ENV: &str = "BATRIX_AI_ENGINE";

/// Whether new tabs run on Claude Code.
pub fn selected() -> bool {
    std::env::var(ENGINE_ENV).is_ok_and(|engine| engine.eq_ignore_ascii_case("claude"))
}

/// The arguments of a headless Claude Code session the app drives.
pub fn args(resume: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--permission-prompts",
        "host",
    ]
    .map(String::from)
    .into();
    if let Some(id) = resume {
        args.extend(["--resume".into(), id.into()]);
    }
    args
}

/// Where Claude Code's own installer puts `claude` under `home`, newest
/// first: `~/.local/bin` (install.ps1 / install.sh), then the older
/// `~/.claude/local`. Those folders are often missing from the login PATH
/// the app reads, while an old npm install there is not.
pub fn native_candidates(home: &Path) -> Vec<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    [
        home.join(".local").join("bin"),
        home.join(".claude").join("local"),
    ]
    .iter()
    .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
    .collect()
}

/// The `claude` the app runs: the native install when there is one, else
/// the first on the PATH.
pub fn program() -> Option<PathBuf> {
    native_candidates(&crate::home::home_dir())
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| crate::find_program("claude"))
}

/// The launch of `claude` for a tab working in `cwd`.
pub fn launch_spec(cwd: &Path, resume: Option<&str>) -> Result<LaunchSpec> {
    let program = program()
        .ok_or_else(|| anyhow!("Claude Code is not installed: `claude` is not on PATH"))?;
    Ok(LaunchSpec {
        launcher: program.clone(),
        program,
        args: args(resume),
        cwd: cwd.to_path_buf(),
        env: Vec::new(),
        bundled: None,
    })
}

/// What the app's command turns into.
#[derive(Debug, PartialEq)]
pub(crate) enum Plan {
    /// Answered here, with this `data`.
    Reply(Value),
    /// Refused, with this error.
    Fail(String),
    /// Written to Claude Code's stdin; answered at once.
    Write(Value),
    /// Sent as a control request; answered by its control response.
    Control(Value),
}

/// A control request still waiting: the app command it answers, the
/// request itself, and where the answer goes (`None` for the app's own
/// `initialize`).
type Waiting = (String, Value, Option<async_channel::Sender<Response>>);

/// The control requests the engine sends as Claude Code starts: its models,
/// commands and permission mode (`initialize`), and the effort it applies
/// (`get_settings`). They may answer in either order.
pub(crate) const STARTUP: [&str; 2] = ["initialize", "get_settings"];

/// The app's reads answered from what the `STARTUP` answers told.
const STARTUP_READS: [&str; 4] = [
    "get_available_models",
    "get_commands",
    "get_state",
    "get_available_thinking_levels",
];

/// A read asked before the `STARTUP` requests answered, and where its
/// answer goes.
type Held = (Value, async_channel::Sender<Response>);

/// The Claude Code side of a running [`crate::PiProcess`].
#[derive(Default)]
pub(crate) struct Engine {
    pub(crate) translator: Mutex<Translator>,
    next: AtomicU64,
    /// Each control request still waiting, by id.
    control: Mutex<HashMap<String, Waiting>>,
    /// Each permission dialog shown: its control request and the tool input.
    prompts: Mutex<HashMap<String, (String, Value)>>,
    /// While a `STARTUP` request is unanswered (`Some`), the
    /// `STARTUP_READS` asked meanwhile; answered once none is (`release`).
    held: Mutex<Option<Vec<Held>>>,
}

impl Engine {
    /// `reply` to answer `command` now, or `None` when `command` reads what
    /// the `STARTUP` requests tell and one has not answered yet: then it is
    /// answered once they have, so a tab that asks for its models right
    /// after starting gets them instead of an empty list.
    pub(crate) fn hold(
        &self,
        command: &Value,
        reply: async_channel::Sender<Response>,
    ) -> Option<async_channel::Sender<Response>> {
        let kind = command["type"].as_str().unwrap_or_default();
        if !STARTUP_READS.contains(&kind) {
            return Some(reply);
        }
        match self.held.lock().unwrap().as_mut() {
            Some(held) => {
                held.push((command.clone(), reply));
                None
            }
            None => Some(reply),
        }
    }

    /// Answer every read `hold` kept, from what the session knows now, and
    /// stop holding.
    fn release(&self) {
        let held = self.held.lock().unwrap().take().unwrap_or_default();
        for (command, reply) in held {
            let kind = command["type"].as_str().unwrap_or_default().to_string();
            let (success, data, error) = match self.plan(&command) {
                Plan::Reply(data) => (true, data, None),
                Plan::Fail(error) => (false, Value::Null, Some(error)),
                Plan::Write(_) | Plan::Control(_) => continue,
            };
            let _ = reply.send_blocking(Response {
                id: None,
                command: kind,
                success,
                data,
                error,
            });
        }
    }

    pub(crate) fn plan(&self, command: &Value) -> Plan {
        let kind = command["type"].as_str().unwrap_or_default();
        let translator = self.translator.lock().unwrap();
        let session = &translator.session;
        match kind {
            "prompt" => {
                let message = command["message"].as_str().unwrap_or_default();
                if message.starts_with("/gentle:") {
                    return Plan::Fail(format!(
                        "{} is a Gentle Shell command; this tab runs on Claude Code",
                        message.split_whitespace().next().unwrap_or(message)
                    ));
                }
                user_input(command).map_or_else(|| Plan::Fail("empty prompt".into()), Plan::Write)
            }
            "abort" => Plan::Control(json!({"subtype": "interrupt"})),
            "set_model" => Plan::Control(json!({
                "subtype": "set_model",
                "model": command["modelId"].as_str().or(command["model"].as_str()),
            })),
            "set_thinking_level" => Plan::Control(json!({
                "subtype": "apply_flag_settings",
                "settings": {"effortLevel": command["level"]},
            })),
            "get_state" => Plan::Reply(json!({
                "model": session.model_info(),
                "thinkingLevel": thinking_level(session),
                "sessionName": null,
                "sessionFile": null,
                "sessionId": session.id,
                "autoCompactionEnabled": true,
            })),
            "get_messages" => Plan::Reply(json!({"messages": []})),
            "get_commands" => Plan::Reply(json!({
                "commands": session.commands.iter().map(|(name, description)| {
                    json!({"name": name, "description": description, "source": "extension"})
                }).collect::<Vec<_>>(),
            })),
            "get_available_models" => {
                let models: Vec<Value> = session
                    .models
                    .iter()
                    .map(|(id, name)| {
                        json!({
                            "provider": gentle_core::claude_code::PROVIDER,
                            "id": id,
                            "name": name,
                            "input": ["text", "image"],
                            "reasoning": !session.effort_levels(Some(id)).is_empty(),
                        })
                    })
                    .collect();
                Plan::Reply(json!({"models": models}))
            }
            "get_available_thinking_levels" => {
                let levels = session.effort_levels(session.model.as_deref());
                Plan::Reply(
                    json!({"levels": if levels.is_empty() { vec!["off".to_string()] } else { levels.to_vec() }}),
                )
            }
            "get_session_stats" => Plan::Reply(json!({"cost": session.cost})),
            "get_last_assistant_text" => Plan::Reply(json!({"text": null})),
            _ => Plan::Fail(format!("`{kind}` is not available on Claude Code yet")),
        }
    }

    /// A control request for `request`, waiting under a fresh id.
    pub(crate) fn control(
        &self,
        command: &str,
        request: Value,
        reply: Option<async_channel::Sender<Response>>,
    ) -> Value {
        let id = format!("fa-{}", self.next.fetch_add(1, Ordering::Relaxed));
        if STARTUP.contains(&command) {
            self.held.lock().unwrap().get_or_insert_with(Vec::new);
        }
        self.control
            .lock()
            .unwrap()
            .insert(id.clone(), (command.to_string(), request.clone(), reply));
        json!({"type": "control_request", "request_id": id, "request": request})
    }

    /// Forget a control request that could not be written; reads held for
    /// a `STARTUP` request that will never answer go through when no other
    /// one is left.
    pub(crate) fn forget(&self, record: &Value) {
        if let Some(id) = record["request_id"].as_str() {
            let forgotten = self.control.lock().unwrap().remove(id);
            if let Some((command, _, _)) = forgotten {
                self.started(&command);
            }
        }
    }

    /// `command` is no longer waiting: when it was the last `STARTUP`
    /// request, the reads held for them get what the session knows.
    fn started(&self, command: &str) {
        if !STARTUP.contains(&command) {
            return;
        }
        let waiting = self
            .control
            .lock()
            .unwrap()
            .values()
            .any(|(other, _, _)| STARTUP.contains(&other.as_str()));
        if !waiting {
            self.release();
        }
    }

    /// What one stdout line means for the app.
    pub(crate) fn line(&self, record: &Value) -> Vec<Incoming> {
        match record["type"].as_str() {
            Some("control_response") => {
                self.answered(&record["response"]);
                Vec::new()
            }
            Some("control_request") => self.asked(record).into_iter().collect(),
            _ => self
                .translator
                .lock()
                .unwrap()
                .record(record)
                .into_iter()
                .map(Incoming::Event)
                .collect(),
        }
    }

    fn answered(&self, response: &Value) {
        let Some(id) = response["request_id"].as_str() else {
            return;
        };
        let Some((command, request, reply)) = self.control.lock().unwrap().remove(id) else {
            return;
        };
        let success = response["subtype"] == "success";
        let data = response["response"].clone();
        if success {
            let mut translator = self.translator.lock().unwrap();
            match command.as_str() {
                "initialize" => translator.session.initialized(&data),
                "get_settings" => translator.session.settings(&data),
                "set_thinking_level" => {
                    translator.session.effort = request["settings"]["effortLevel"]
                        .as_str()
                        .map(str::to_string)
                }
                "set_model" => {
                    translator.session.model = request["model"].as_str().map(str::to_string)
                }
                _ => {}
            }
        }
        // Failed or not, it has answered.
        self.started(&command);
        if let Some(reply) = reply {
            let _ = reply.send_blocking(Response {
                id: Some(id.to_string()),
                command,
                success,
                data,
                error: response["error"].as_str().map(str::to_string),
            });
        }
    }

    /// A control request from Claude Code: a tool waiting for permission
    /// becomes a confirm dialog.
    fn asked(&self, record: &Value) -> Option<Incoming> {
        let request = &record["request"];
        if request["subtype"] != "can_use_tool" {
            return None;
        }
        let request_id = record["request_id"].as_str()?.to_string();
        let tool = request["tool_name"].as_str().unwrap_or("a tool");
        let input = request["input"].clone();
        let id = format!("cc-{request_id}");
        self.prompts
            .lock()
            .unwrap()
            .insert(id.clone(), (request_id, input.clone()));
        Some(Incoming::Ui(UiRequest {
            id,
            timeout: None,
            method: UiMethod::Confirm {
                title: format!("Allow {tool}?"),
                message: subject(&input),
            },
        }))
    }

    /// The control response for a permission dialog's answer; `None` for a
    /// dialog this engine did not show.
    pub(crate) fn decided(&self, id: &str, allow: bool) -> Option<Value> {
        let (request_id, input) = self.prompts.lock().unwrap().remove(id)?;
        let decision = if allow {
            json!({"behavior": "allow", "updatedInput": input})
        } else {
            json!({"behavior": "deny", "message": "The person declined this tool call."})
        };
        Some(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": decision},
        }))
    }
}

/// The effort as Pi's `thinkingLevel`: the one applied, for a model with an
/// effort setting; `off` otherwise.
fn thinking_level(session: &gentle_core::claude_code::Session) -> String {
    let levels = session.effort_levels(session.model.as_deref());
    match &session.effort {
        Some(effort) if !levels.is_empty() => effort.clone(),
        _ => "off".to_string(),
    }
}

/// What a permission dialog says the tool will do.
fn subject(input: &Value) -> String {
    [
        "command",
        "file_path",
        "path",
        "url",
        "pattern",
        "description",
    ]
    .iter()
    .find_map(|key| input[*key].as_str())
    .map(str::to_string)
    .unwrap_or_else(|| {
        let mut text = input.to_string();
        if text.len() > 300 {
            let mut cut = 300;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push('…');
        }
        text
    })
}

/// Read Claude Code's stdout until it closes.
pub(crate) fn read(
    stdout: impl Read,
    engine: &Engine,
    on_line: impl Fn(usize),
    tx: &async_channel::Sender<Incoming>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::with_capacity(4096);
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(n) => on_line(n),
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let incoming = match serde_json::from_slice::<Value>(&line) {
            Ok(record) => engine.line(&record),
            Err(error) => vec![Incoming::Stderr(format!(
                "unparseable Claude Code record: {error}"
            ))],
        };
        for incoming in incoming {
            if tx.send_blocking(incoming).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod program_tests {
    use super::native_candidates;
    use std::path::Path;

    #[test]
    fn the_native_install_comes_before_the_path() {
        let home = Path::new("home");
        let found = native_candidates(home);
        let bin = home.join(".local").join("bin");
        let first = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        assert_eq!(found.first(), Some(&bin.join(first)));
        assert!(
            found
                .iter()
                .any(|p| p.starts_with(home.join(".claude").join("local")))
        );
        assert!(found.iter().all(|p| p.starts_with(home)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_drive_a_headless_session_and_resume_by_id() {
        let args = args(Some("abc"));
        for flag in [
            "-p",
            "--input-format",
            "--output-format",
            "--replay-user-messages",
            "--include-partial-messages",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        assert_eq!(args[args.len() - 2..], ["--resume", "abc"]);
        assert!(!super::args(None).contains(&"--resume".to_string()));
    }

    #[test]
    fn prompts_are_written_and_gentle_commands_refused() {
        let engine = Engine::default();
        let Plan::Write(line) = engine.plan(&json!({"type": "prompt", "message": "hi"})) else {
            panic!("a prompt is written");
        };
        assert_eq!(line["message"]["content"], "hi");
        assert!(matches!(
            engine.plan(&json!({"type": "prompt", "message": "/gentle:desktop {}"})),
            Plan::Fail(_)
        ));
        assert!(matches!(
            engine.plan(&json!({"type": "abort"})),
            Plan::Control(request) if request["subtype"] == "interrupt"
        ));
        assert!(matches!(
            engine.plan(&json!({"type": "fork"})),
            Plan::Fail(_)
        ));
    }

    #[test]
    fn reads_are_answered_from_the_session() {
        let engine = Engine::default();
        let init = engine.control("initialize", json!({"subtype": "initialize"}), None);
        engine.line(&json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": init["request_id"],
                "response": {
                    "models": [{"value": "opus", "displayName": "Opus"}],
                    "commands": [{"name": "review", "description": "Review a change"}],
                },
            },
        }));
        let Plan::Reply(models) = engine.plan(&json!({"type": "get_available_models"})) else {
            panic!();
        };
        assert_eq!(models["models"][0]["id"], "opus");
        let Plan::Reply(commands) = engine.plan(&json!({"type": "get_commands"})) else {
            panic!();
        };
        assert_eq!(commands["commands"][0]["name"], "review");
    }

    /// A tab asks for its models right after starting: asked before
    /// `initialize` answered, the read waits and gets the models, not the
    /// empty list it would have had then.
    #[test]
    fn reads_asked_before_initialize_answers_wait_for_it() {
        let engine = Engine::default();
        let init = engine.control("initialize", json!({"subtype": "initialize"}), None);
        let (tx, rx) = async_channel::bounded(1);
        assert!(
            engine
                .hold(&json!({"type": "get_available_models"}), tx)
                .is_none()
        );
        // Other commands never wait.
        let (other, _) = async_channel::bounded(1);
        assert!(engine.hold(&json!({"type": "abort"}), other).is_some());
        assert!(rx.try_recv().is_err(), "answered before initialize did");

        engine.line(&json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": init["request_id"],
                "response": {"models": [{"value": "opus", "displayName": "Opus"}]},
            },
        }));
        let answer = rx.try_recv().unwrap();
        assert!(answer.success);
        assert_eq!(answer.command, "get_available_models");
        assert_eq!(answer.data["models"][0]["id"], "opus");

        // Once it answered, reads are answered at once.
        let (tx, _) = async_channel::bounded(1);
        assert!(engine.hold(&json!({"type": "get_state"}), tx).is_some());
    }

    /// An `initialize` that failed, or could not be written, still lets the
    /// reads it held through, with what the session knows.
    #[test]
    fn held_reads_are_answered_when_initialize_fails_or_is_forgotten() {
        let engine = Engine::default();
        let init = engine.control("initialize", json!({"subtype": "initialize"}), None);
        let (tx, rx) = async_channel::bounded(1);
        assert!(engine.hold(&json!({"type": "get_commands"}), tx).is_none());
        engine.line(&json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": init["request_id"], "error": "no"},
        }));
        assert_eq!(rx.try_recv().unwrap().data["commands"], json!([]));

        let engine = Engine::default();
        let init = engine.control("initialize", json!({"subtype": "initialize"}), None);
        let (tx, rx) = async_channel::bounded(1);
        assert!(
            engine
                .hold(&json!({"type": "get_available_models"}), tx)
                .is_none()
        );
        engine.forget(&init);
        assert_eq!(rx.try_recv().unwrap().data["models"], json!([]));
    }

    /// Claude Code answers its startup requests in any order: held reads
    /// wait for both, then get the models and the effort applied.
    #[test]
    fn held_reads_wait_for_every_startup_request() {
        let engine = Engine::default();
        let [init, settings] =
            STARTUP.map(|command| engine.control(command, json!({"subtype": command}), None));
        let (tx, rx) = async_channel::bounded(1);
        assert!(engine.hold(&json!({"type": "get_state"}), tx).is_none());
        let answer = |record: &Value, response: Value| {
            engine.line(&json!({
                "type": "control_response",
                "response": {"subtype": "success", "request_id": record["request_id"], "response": response},
            }));
        };
        answer(
            &settings,
            json!({"applied": {"model": "claude-opus-5-5", "effort": "medium"}}),
        );
        assert!(rx.try_recv().is_err(), "answered before initialize did");
        answer(
            &init,
            json!({"models": [{"value": "default", "displayName": "Default",
                "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high"]}]}),
        );
        let state = rx.try_recv().unwrap().data;
        assert_eq!(state["thinkingLevel"], "medium");
        assert_eq!(state["model"]["reasoning"], true);
    }

    /// The effort slider: the model's levels, a level set live with
    /// `apply_flag_settings`, and `off` for a model without an effort
    /// setting.
    #[test]
    fn the_effort_is_listed_and_set_live() {
        let engine = Engine::default();
        let init = engine.control("initialize", json!({"subtype": "initialize"}), None);
        engine.line(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": init["request_id"], "response": {
                "models": [
                    {"value": "default", "displayName": "Default", "supportsEffort": true,
                     "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]},
                    {"value": "claude-haiku-4-5", "displayName": "Haiku 4.5"},
                ],
            }},
        }));
        let Plan::Reply(levels) = engine.plan(&json!({"type": "get_available_thinking_levels"}))
        else {
            panic!();
        };
        assert_eq!(
            levels["levels"],
            json!(["low", "medium", "high", "xhigh", "max"])
        );
        let Plan::Reply(models) = engine.plan(&json!({"type": "get_available_models"})) else {
            panic!();
        };
        assert_eq!(models["models"][0]["reasoning"], true);
        assert_eq!(models["models"][1]["reasoning"], false);

        let Plan::Control(request) =
            engine.plan(&json!({"type": "set_thinking_level", "level": "max"}))
        else {
            panic!("the level is set with a control request");
        };
        assert_eq!(
            request,
            json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": "max"}})
        );
        let (tx, rx) = async_channel::bounded(1);
        let record = engine.control("set_thinking_level", request, Some(tx));
        engine.line(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": record["request_id"]},
        }));
        assert!(rx.try_recv().unwrap().success);
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!();
        };
        assert_eq!(state["thinkingLevel"], "max");

        // A model without an effort setting reads `off`.
        engine.translator.lock().unwrap().session.model = Some("claude-haiku-4-5".into());
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!();
        };
        assert_eq!(state["thinkingLevel"], "off");
        let Plan::Reply(levels) = engine.plan(&json!({"type": "get_available_thinking_levels"}))
        else {
            panic!();
        };
        assert_eq!(levels["levels"], json!(["off"]));
    }

    #[test]
    fn control_answers_reach_the_waiting_command() {
        let engine = Engine::default();
        let (tx, rx) = async_channel::bounded(1);
        let record = engine.control("abort", json!({"subtype": "interrupt"}), Some(tx));
        engine.line(&json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": record["request_id"], "error": "no turn"},
        }));
        let response = rx.try_recv().unwrap();
        assert!(!response.success);
        assert_eq!(response.error.as_deref(), Some("no turn"));
    }

    #[test]
    fn a_permission_request_is_a_dialog_and_its_answer_a_control_response() {
        let engine = Engine::default();
        let shown = engine.line(&json!({
            "type": "control_request",
            "request_id": "r9",
            "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "rm -rf build"}},
        }));
        let [Incoming::Ui(request)] = shown.as_slice() else {
            panic!("{shown:?}");
        };
        let UiMethod::Confirm { title, message } = &request.method else {
            panic!();
        };
        assert_eq!(
            (title.as_str(), message.as_str()),
            ("Allow Bash?", "rm -rf build")
        );
        let allow = engine.decided(&request.id, true).unwrap();
        assert_eq!(allow["response"]["request_id"], "r9");
        assert_eq!(allow["response"]["response"]["behavior"], "allow");
        assert_eq!(
            allow["response"]["response"]["updatedInput"]["command"],
            "rm -rf build"
        );
        assert!(
            engine.decided(&request.id, false).is_none(),
            "answered once"
        );
    }

    #[test]
    fn session_events_are_translated() {
        let engine = Engine::default();
        let events = engine.line(&json!({"type": "result", "subtype": "success", "is_error": false, "total_cost_usd": 0.5}));
        assert!(events.is_empty(), "nothing was running");
        let Plan::Reply(stats) = engine.plan(&json!({"type": "get_session_stats"})) else {
            panic!();
        };
        assert_eq!(stats["cost"], 0.5);
    }
}
