//! Live Poly's engine: one Claude Code or Gentle Shell process that stays
//! for the whole conversation, so a step doesn't pay its start again. It
//! has no tools, hooks, MCP servers, skills or saved session, as Poly's
//! written answers ([`crate::features::poly::ask`]): it reads a message (with a
//! picture, if there is one) and answers text, and the app decides what to
//! do with that. Dropping it ends the process.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use base64::Engine as _;
use gentle_core::polydrive;
use serde_json::{Value, json};

use crate::features::poly::ask::{self, Engine, Failure};

/// How long one answer may take.
const ANSWER_WITHIN: Duration = Duration::from_secs(120);

/// How often a wait checks whether it was stopped.
const POLL: Duration = Duration::from_millis(50);

/// The Claude Code model that decides each step, and how hard it thinks:
/// steps are small and the person is waiting.
const CLAUDE_MODEL: &str = "sonnet";
const CLAUDE_EFFORT: &str = "low";

pub struct Brain {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    gentle: bool,
    /// Gentle Shell keeps its own system prompt, so Poly's opens the first
    /// message.
    introduced: bool,
}

impl Drop for Brain {
    fn drop(&mut self) {
        pi_rpc::kill_tree(&mut self.child);
    }
}

impl Brain {
    /// Blocking: a Gentle Shell on a backend may be asked for its PATH.
    pub fn start(engine: &Engine) -> Result<Brain, Failure> {
        let (command, gentle) = match engine {
            Engine::Claude { cwd } => (claude(cwd)?, false),
            Engine::Gentle { cwd, model } => (shell(cwd, model.as_deref())?, true),
        };
        Self::run(command, gentle)
    }

    pub(super) fn run(mut command: Command, gentle: bool) -> Result<Brain, Failure> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| Failure::NotStarted(error.to_string()))?;
        pi_rpc::contain(&child);
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            pi_rpc::kill_tree(&mut child);
            return Err(Failure::NotStarted("no pipes".into()));
        };
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Brain {
            child,
            stdin,
            lines,
            gentle,
            introduced: false,
        })
    }

    /// The engine's answer to `message`, shown `picture` (a PNG). Blocking;
    /// `cancel` ends the wait. After an error the process is of no use.
    pub fn answer(
        &mut self,
        message: &str,
        picture: Option<&[u8]>,
        cancel: &AtomicBool,
    ) -> Result<String, Failure> {
        let text = if self.gentle && !self.introduced {
            format!("{}\n\n{message}", polydrive::SYSTEM)
        } else {
            message.to_string()
        };
        self.introduced = true;
        let mut prompt = json!({"type": "prompt", "message": text});
        if let Some(png) = picture {
            prompt["images"] = json!([{
                "type": "image",
                "mimeType": "image/png",
                "data": base64::engine::general_purpose::STANDARD.encode(png),
            }]);
        }
        let line = if self.gentle {
            prompt
        } else {
            gentle_core::claude_code::user_input(&prompt).unwrap_or(Value::Null)
        };
        writeln!(self.stdin, "{line}")
            .and_then(|()| self.stdin.flush())
            .map_err(|_| Failure::Failed(String::new()))?;
        let deadline = Instant::now() + ANSWER_WITHIN;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(Failure::Stopped);
            }
            match self.lines.recv_timeout(POLL) {
                Ok(line) => {
                    let Ok(record) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let answered = if self.gentle {
                        shell_answer(&record)
                    } else {
                        claude_answer(&record)
                    };
                    if let Some(answer) = answered {
                        return answer.map_err(Failure::Failed);
                    }
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                    return Err(Failure::NoAnswer);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Failure::Failed(String::new()));
                }
            }
        }
    }
}

/// Claude Code's answer, once `record` ends the turn.
fn claude_answer(record: &Value) -> Option<Result<String, String>> {
    if record["type"] != "result" {
        return None;
    }
    let text = record["result"].as_str().unwrap_or_default().trim();
    Some(if record["is_error"] == true || text.is_empty() {
        Err(text.to_string())
    } else {
        Ok(text.to_string())
    })
}

/// Gentle Shell's answer, once `record` ends the turn or refuses it.
fn shell_answer(record: &Value) -> Option<Result<String, String>> {
    if record["type"] == "response" && record["success"] == false {
        let why = record["error"].as_str().unwrap_or_default();
        return Some(Err(why.to_string()));
    }
    if record["type"] != "agent_end" {
        return None;
    }
    let last = record["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|message| message["role"] == "assistant")?;
    let text: String = last["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect();
    Some(if text.trim().is_empty() {
        Err(last["errorMessage"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    } else {
        Ok(text.trim().to_string())
    })
}

fn claude(cwd: &Path) -> Result<Command, Failure> {
    let program = pi_rpc::claude::program().ok_or(Failure::Missing)?;
    let folder = ask::neutral_folder();
    // In a file: the prompt has line breaks and quotes, which `claude.cmd`
    // would not take as an argument.
    let system = folder.join("live-system.md");
    std::fs::write(&system, polydrive::SYSTEM)
        .map_err(|error| Failure::NotStarted(error.to_string()))?;
    let mut command = pi_rpc::command(program);
    command
        .args(claude_args())
        .arg("--system-prompt-file")
        .arg(&system)
        .current_dir(folder)
        .env("PATH", pi_rpc::child_path())
        .envs(crate::features::claude_profile::for_folder_env(cwd));
    Ok(command)
}

fn claude_args() -> Vec<&'static str> {
    vec![
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        CLAUDE_MODEL,
        "--effort",
        CLAUDE_EFFORT,
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--setting-sources",
        "user",
        "--settings",
        ask::CLAUDE_SETTINGS,
        // An empty list, closed by the next flag: no tools at all.
        "--tools",
        "",
        "--permission-prompts",
        "none",
    ]
}

fn shell(cwd: &Path, model: Option<&str>) -> Result<Command, Failure> {
    use gentle_core::backend::Backend;
    let spec = match crate::features::backend::for_tab(cwd) {
        Backend::Local => pi_rpc::resolve_backend(&ask::neutral_folder()),
        choice => crate::features::backend::launch_spec(&choice, Path::new("/"), &[], &[]),
    }
    .map_err(|_| Failure::Missing)?;
    // No host answers its dialogs here, as with `--print`.
    Ok(spec.print_command(shell_args(model)))
}

fn shell_args(model: Option<&str>) -> Vec<&str> {
    let mut args = vec![
        "--mode",
        "rpc",
        "--no-session",
        "--no-tools",
        // Extensions stay: a provider one adds may be the tab's model.
        "--no-skills",
        "--no-context-files",
        "--thinking",
        "off",
    ];
    if let Some(model) = model {
        args.extend(["--model", model]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Neither engine gets a tool: what live Poly may do is the app's list.
    #[test]
    fn both_engines_run_without_tools() {
        let args = claude_args();
        let after = |flag: &str| args[args.iter().position(|a| *a == flag).unwrap() + 1];
        assert_eq!(after("--tools"), "");
        assert_eq!(after("--setting-sources"), "user");
        assert_eq!(after("--permission-prompts"), "none");
        let settings: Value = serde_json::from_str(after("--settings")).unwrap();
        assert_eq!(settings["disableAllHooks"], true);
        for flag in [
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
        ] {
            assert!(args.contains(&flag), "{flag}");
        }
        for flag in ["--no-tools", "--no-skills", "--no-context-files"] {
            assert!(shell_args(Some("a/b")).contains(&flag), "{flag}");
        }
    }

    #[test]
    fn an_answer_is_the_end_of_the_turn_on_either_engine() {
        assert_eq!(claude_answer(&json!({"type": "assistant"})), None);
        assert_eq!(
            claude_answer(&json!({"type": "result", "result": " {} "})),
            Some(Ok("{}".into()))
        );
        assert_eq!(
            claude_answer(&json!({"type": "result", "is_error": true, "result": "no"})),
            Some(Err("no".into()))
        );
        assert_eq!(shell_answer(&json!({"type": "message_end"})), None);
        assert_eq!(
            shell_answer(&json!({"type": "response", "success": false, "error": "no model"})),
            Some(Err("no model".into()))
        );
        let end = json!({"type": "agent_end", "messages": [
            {"role": "user", "content": [{"type": "text", "text": "hi"}]},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "…"},
                {"type": "text", "text": "{\"action\":\"windows\"}"},
            ]},
        ]});
        assert_eq!(
            shell_answer(&end),
            Some(Ok("{\"action\":\"windows\"}".into()))
        );
    }

    /// The process answers message after message, a stop ends the wait at
    /// once, and dropping it ends the process.
    #[test]
    fn one_process_answers_the_whole_conversation() {
        let Ok(node) = pi_rpc::find_program("node").ok_or(()) else {
            eprintln!("skipped: Node.js is not on PATH");
            return;
        };
        let script = r#"
            const rl = require("node:readline").createInterface({ input: process.stdin });
            let n = 0;
            rl.on("line", (line) => {
                const content = JSON.parse(line).message.content;
                const text = typeof content === "string" ? content : content.map((b) => b.text ?? b.type).join("+");
                if (text === "hang") return;
                console.log(JSON.stringify({ type: "assistant" }));
                console.log(JSON.stringify({ type: "result", result: `${++n}:${text}` }));
            });
        "#;
        let mut command = Command::new(node);
        command.args(["-e", script]);
        let mut brain = Brain::run(command, false).unwrap();
        let go = AtomicBool::new(false);
        assert_eq!(brain.answer("a", None, &go), Ok("1:a".into()));
        assert_eq!(brain.answer("b", Some(b"png"), &go), Ok("2:image+b".into()));
        let stop = AtomicBool::new(true);
        let before = Instant::now();
        assert_eq!(brain.answer("hang", None, &stop), Err(Failure::Stopped));
        assert!(before.elapsed() < Duration::from_secs(2));
        let pid = brain.child.id();
        drop(brain);
        assert!(crate::features::screen::program(pid).is_none(), "ended");
    }
}
