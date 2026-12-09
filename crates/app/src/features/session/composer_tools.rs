//! The composer's Refine and Handoff buttons.
//!
//! Refine rewrites the draft into a well-structured prompt with one model
//! call outside the conversation, on the tab's own engine: Claude Code
//! tabs run `claude -p` with their Claude profile, Gentle tabs run Gentle
//! Shell in print mode, as the session title does. The draft is replaced
//! only if the person did not change it meanwhile, and Undo brings the
//! original back until the refined text is edited.
//!
//! Handoff asks the agent, out of the chat, to write `handoff.md`
//! (`gentle_core::handoff`), so the work can go on in a fresh conversation.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::input::Position;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Context, Task, Window};
use serde_json::{Value, json};

use super::SessionView;
use crate::shared::language;

/// How long a rewrite may take before the draft stays as it is.
const REFINE_TIMEOUT: Duration = Duration::from_secs(120);

/// The model Claude Code tabs refine with: quick, and enough to rewrite.
const CLAUDE_REFINE_MODEL: &str = "haiku";

/// Where a Refine stands.
#[derive(Default)]
pub(super) enum Refine {
    #[default]
    Idle,
    /// The model is rewriting the draft.
    Running { _task: Task<()> },
    /// The draft was replaced: `original` comes back on Undo while the
    /// composer still holds `refined`.
    Done { original: String, refined: String },
}

/// What the Refine button offers now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RefineButton {
    /// Rewrite the draft (`enabled` when there is one and the tab can).
    Refine {
        enabled: bool,
    },
    Running,
    /// Bring the original draft back.
    Undo,
}

/// Which engine rewrites a draft.
enum Engine {
    Claude { cwd: PathBuf },
    Gentle { cwd: PathBuf, model: Option<String> },
}

impl SessionView {
    /// The Refine button's state for this frame.
    pub(super) fn refine_button(&self, cx: &App) -> RefineButton {
        let draft = self.composer.read(cx).value();
        match &self.refine {
            Refine::Running { .. } => RefineButton::Running,
            Refine::Done { refined, .. } if draft.as_str() == refined => RefineButton::Undo,
            _ => RefineButton::Refine {
                enabled: !draft.trim().is_empty()
                    && self.backend.is_ready()
                    && self.remote.is_none(),
            },
        }
    }

    /// The Refine button was pressed: rewrite the draft, or bring the
    /// original back.
    pub(super) fn press_refine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.refine_button(cx) {
            RefineButton::Refine { enabled: true } => self.start_refine(window, cx),
            RefineButton::Undo => self.undo_refine(window, cx),
            _ => {}
        }
    }

    fn start_refine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.composer.read(cx).value().to_string();
        // Pasted text is sent whole, as a prompt would be.
        let draft = super::attachments::expand(&typed, &self.pasted);
        let engine = if self.claude() {
            Engine::Claude {
                cwd: self.cwd.clone(),
            }
        } else {
            Engine::Gentle {
                cwd: self.cwd.clone(),
                model: self
                    .models
                    .current
                    .as_ref()
                    .map(|m| format!("{}/{}", m.provider, m.id)),
            }
        };
        let asked = gentle_core::prompt_refine::prompt(&draft);
        let task = cx.spawn_in(window, async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move { refine_reply(&engine, &asked) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_refine(&typed, reply.as_deref(), window, cx);
            });
        });
        self.refine = Refine::Running { _task: task };
        cx.notify();
    }

    /// A rewrite of `sent` came back (`None`: it failed). It replaces the
    /// draft unless the person changed the draft meanwhile.
    pub(super) fn finish_refine(
        &mut self,
        sent: &str,
        reply: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refine = Refine::Idle;
        let refined = reply.and_then(gentle_core::prompt_refine::parse);
        let unchanged = self.composer.read(cx).value().as_str() == sent;
        match refined {
            Some(refined) if unchanged => {
                let original = super::attachments::expand(sent, &self.pasted);
                self.put_draft(&refined, window, cx);
                self.refine = Refine::Done { original, refined };
            }
            Some(_) => self.toast(
                Notification::info(language::text(cx, "session.composer.refine_draft_changed")),
                cx,
            ),
            None => self.toast(
                Notification::warning(language::text(cx, "session.composer.refine_failed")),
                cx,
            ),
        }
        cx.notify();
    }

    fn undo_refine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Refine::Done { original, .. } = std::mem::take(&mut self.refine) {
            self.put_draft(&original, window, cx);
        }
        cx.notify();
    }

    /// Replace the whole draft with `text`, the cursor at its end.
    fn put_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let line = text.lines().count().saturating_sub(1) as u32;
        let last = text.rsplit('\n').next().unwrap_or_default();
        let column = last.chars().map(char::len_utf16).sum::<usize>() as u32;
        self.composer.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx);
            state.set_cursor_position(Position::new(line, column), window, cx);
            state.focus(window, cx);
        });
        // The whole text was replaced: no paste's token is left in it.
        self.pasted.clear();
    }

    /// Whether Handoff can be asked now: the agent is up and idle, and no
    /// handoff is waiting for its answer.
    pub(super) fn handoff_ready(&self) -> bool {
        self.backend.is_ready() && !self.busy() && !self.handoff_waiting()
    }

    /// A handoff was asked and the agent has not answered it yet.
    pub(super) fn handoff_waiting(&self) -> bool {
        matches!(self.handoff, Handoff::Asked { .. }) && !self.handoff_written()
    }

    /// The agent answered the handoff and is idle again: Start fresh can
    /// open the next conversation.
    pub(super) fn handoff_written(&self) -> bool {
        match self.handoff {
            Handoff::Asked { items } => !self.busy() && self.transcript.items.len() > items,
            Handoff::None => false,
        }
    }

    /// Ask the agent, out of the chat, to write `handoff.md`.
    pub(super) fn send_handoff(&mut self, cx: &mut Context<Self>) {
        if !self.handoff_ready() {
            return;
        }
        // Until the agent answers, the button waits: no second handoff.
        self.handoff = Handoff::Asked {
            items: self.transcript.items.len(),
        };
        self.request(handoff_command(), cx, |this, result, cx| {
            let note = match result {
                Ok(_) => Notification::success(language::text(cx, "session.composer.handoff_sent")),
                Err(error) => {
                    this.handoff = Handoff::None;
                    Notification::warning(format!(
                        "{} {error:#}",
                        language::text(cx, "session.composer.handoff_failed")
                    ))
                }
            };
            this.toast(note, cx);
        });
        cx.notify();
    }

    /// Start fresh after a handoff: a new conversation (Claude Code starts
    /// again without resuming; Gentle Shell opens a new session), with the
    /// composer asking it to continue from `handoff.md`.
    pub(super) fn start_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.handoff = Handoff::None;
        if self.claude() {
            self.backend.claude_session = None;
            self.backend.claude_branch = None;
            self.backend.pending_session = None;
            self.session_file = None;
            self.conversation += 1;
            self.reset_conversation();
            self.start(window, cx);
        } else {
            self.replace_session(json!({"type": "new_session"}), cx);
        }
        let next = language::text(cx, "session.composer.handoff_continue");
        self.put_draft(&next, window, cx);
        cx.notify();
    }
}

/// Where a Handoff stands.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Handoff {
    #[default]
    None,
    /// Asked when the conversation had `items` items: the agent's answer
    /// adds to them.
    Asked { items: usize },
}

/// The command the Handoff button sends: a prompt out of the chat.
fn handoff_command() -> Value {
    json!({
        "type": "prompt",
        "message": gentle_core::hidden_prompt::command(&gentle_core::handoff::prompt()),
    })
}

/// Run the rewrite once and return the model's reply. Blocking; call off
/// the UI thread.
fn refine_reply(engine: &Engine, asked: &str) -> Option<String> {
    let mut command = match engine {
        Engine::Claude { cwd } => claude_command(cwd, asked)?,
        Engine::Gentle { cwd, model } => {
            let spec = crate::features::backend::shell_spec(cwd).ok()?;
            let mut args = vec!["--print", "--no-session", "--no-tools", "--thinking", "off"];
            if let Some(model) = model {
                args.extend(["--model", model]);
            }
            let mut command = spec.print_command(args);
            command.arg(asked).stdin(std::process::Stdio::null());
            command
        }
    };
    command.stderr(std::process::Stdio::null());
    let (ok, out) = pi_rpc::output_within(&mut command, REFINE_TIMEOUT)?;
    ok.then_some(out)
}

/// `claude -p` on the folder's Claude profile, with no tools, MCP servers,
/// skills or saved session; the request goes in on stdin (from a file), so
/// a long draft never meets the command line's limits.
fn claude_command(cwd: &Path, asked: &str) -> Option<std::process::Command> {
    let program = pi_rpc::claude::program()?;
    let request = std::env::temp_dir().join(format!(
        "polymate-refine-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
    ));
    let written = std::fs::write(&request, asked);
    let stdin = written
        .ok()
        .and_then(|()| std::fs::File::open(&request).ok());
    // Open on Windows too: the file is read through the handle.
    let _ = std::fs::remove_file(&request);
    // No console window of its own (the app is a GUI program on Windows),
    // and the PATH the app's children get.
    let mut command = pi_rpc::command(program);
    command
        .args(claude_args())
        .current_dir(cwd)
        .env("PATH", pi_rpc::child_path())
        .envs(crate::features::claude_profile::for_folder_env(cwd))
        .stdin(stdin?);
    Some(command)
}

/// The flags of a Claude Code refine run.
fn claude_args() -> Vec<&'static str> {
    vec![
        "-p",
        "--model",
        CLAUDE_REFINE_MODEL,
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--system-prompt",
        gentle_core::prompt_refine::SYSTEM,
        // `--tools` takes a list: an empty one, closed by the next flag.
        "--tools",
        "",
        "--output-format",
        "text",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_sends_the_prompt_out_of_the_chat() {
        let command = handoff_command();
        assert_eq!(command["type"], "prompt");
        let message = command["message"].as_str().unwrap();
        assert_eq!(
            gentle_core::hidden_prompt::parse(message),
            Some(gentle_core::handoff::prompt())
        );
    }

    #[test]
    fn claude_refines_without_tools_or_a_saved_session() {
        let args = claude_args();
        let after = |flag: &str| {
            let at = args.iter().position(|arg| *arg == flag).unwrap();
            args[at + 1]
        };
        assert_eq!(args[0], "-p");
        assert_eq!(after("--model"), "haiku");
        assert_eq!(after("--tools"), "");
        assert!(after("--output-format") == "text");
        assert_eq!(after("--system-prompt"), gentle_core::prompt_refine::SYSTEM);
        assert!(args.contains(&"--no-session-persistence"));
        assert!(args.contains(&"--strict-mcp-config"));
    }
}
