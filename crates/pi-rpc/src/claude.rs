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

use crate::{Incoming, LaunchSpec, Response, UiAnswer, UiMethod, UiRequest};

/// Set to `claude` to start new tabs on Claude Code when nothing else says
/// which engine they take (a tab opened from no other one, a canvas agent).
pub const ENGINE_ENV: &str = "POLYMATE_ENGINE";

/// Claude Code's own setting for its folder, where it saves conversations.
pub const CONFIG_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Claude Code's variable that turns its auto-compaction off: read as it
/// starts, so the switch restarts the tab.
pub const AUTO_COMPACT_OFF: &str = "DISABLE_AUTO_COMPACT";

static HOST_PROMPT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The app's own instructions for Claude Code tabs (how to make app
/// themes), a file appended to every new tab's system prompt; `None` for
/// none. Tabs already running keep what they started with, and a resumed
/// conversation the prompt it was first sent with.
pub fn set_host_prompt(file: Option<PathBuf>) {
    *HOST_PROMPT.lock().unwrap_or_else(|e| e.into_inner()) = file;
}

/// The file [`set_host_prompt`] set.
pub(crate) fn host_prompt() -> Option<PathBuf> {
    HOST_PROMPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Whether `value` of [`AUTO_COMPACT_OFF`] turns auto-compaction off: any
/// value but none, empty, `0` or `false`.
pub(crate) fn compaction_off(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty() && value != "0" && value != "false")
}

/// Whether tabs with nothing else to go by start on Claude Code (see
/// [`crate::Engine::for_new_tabs`]).
pub fn selected() -> bool {
    crate::Engine::for_new_tabs().is_claude()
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
        // Permission prompts reach the app as `can_use_tool` control
        // requests; `--permission-prompts host` alone denies them, as if
        // nobody could be asked.
        "--permission-prompt-tool",
        "stdio",
    ]
    .map(String::from)
    .into();
    args.extend(bypass_args(bypass_allowed()));
    if let Some(id) = resume {
        args.extend(["--resume".into(), id.into()]);
    }
    args
}

/// The transcript Claude Code saved for conversation `id` under `config`:
/// `projects/<folder>/<id>.jsonl`, whichever folder (named after the
/// conversation's working folder) holds it. An id that is not a plain
/// conversation id (letters, digits and dashes) names no file.
pub(crate) fn transcript_file(config: &Path, id: &str) -> Option<PathBuf> {
    if !is_conversation_id(id) {
        return None;
    }
    let name = format!("{id}.jsonl");
    std::fs::read_dir(config.join("projects"))
        .ok()?
        .flatten()
        .map(|folder| folder.path().join(&name))
        .find(|file| file.is_file())
}

/// Whether `id` can name a Claude Code conversation: letters, digits and
/// dashes, as its ids are (never a path).
pub(crate) fn is_conversation_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The Claude Code conversation a saved transcript (`<id>.jsonl`) holds.
pub fn conversation_id(file: &Path) -> Option<String> {
    if file.extension()? != "jsonl" {
        return None;
    }
    let id = file.file_stem()?.to_str()?;
    is_conversation_id(id).then(|| id.to_string())
}

/// Claude Code's folder for a launch with `env` ([`CONFIG_ENV`]), else the
/// one the app passes on, else its default (`~/.claude`).
pub fn config_dir(env: &[(String, String)]) -> PathBuf {
    env.iter()
        .find(|(key, _)| key == CONFIG_ENV)
        .map(|(_, dir)| PathBuf::from(dir))
        .or_else(|| std::env::var_os(CONFIG_ENV).map(PathBuf::from))
        .unwrap_or_else(|| crate::home::home_dir().join(".claude"))
}

/// What keeps the user's own `~/.claude` rules out of a tab whose Claude
/// Code folder is `config`, a profile's: none when that is `~/.claude`.
///
/// Claude Code reads `CLAUDE.md` and the rules of every `.claude` folder
/// above the project, and `~/.claude` is one for a project in the home
/// folder. So a tab would follow two sets of global rules, the second one
/// naming agents and skills the profile doesn't have: those it reads only
/// from the profile and the project.
pub(crate) fn profile_rules_args(config: &Path) -> Vec<String> {
    let homes = ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from);
    profile_rules_args_in(config, homes)
}

fn profile_rules_args_in(config: &Path, homes: impl Iterator<Item = PathBuf>) -> Vec<String> {
    let real = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let config = real(config);
    let mut excluded: Vec<String> = Vec::new();
    for home in homes.filter(|home| home.is_absolute()) {
        let own = home.join(".claude");
        if real(&own) == config {
            return Vec::new();
        }
        // A pattern: what it would read as more than a character stands for
        // any one, as Windows takes no escapes.
        let own: String = own
            .to_string_lossy()
            .chars()
            .map(|c| match c {
                '\\' if cfg!(windows) => '/',
                '*' | '?' | '[' | ']' | '{' | '}' | '(' | ')' | '!' | '+' | '@' | '|' | '\\' => '?',
                c => c,
            })
            .collect();
        for file in ["CLAUDE.md", "rules/**"] {
            let pattern = format!("{own}/{file}");
            if !excluded.contains(&pattern) {
                excluded.push(pattern);
            }
        }
    }
    if excluded.is_empty() {
        return Vec::new();
    }
    // Added to the ones the profile's settings exclude.
    let settings = json!({"claudeMdExcludes": excluded});
    vec!["--settings".into(), settings.to_string()]
}

/// The conversation a launch with these `args` resumes.
pub(crate) fn resume_of(args: &[String]) -> Option<String> {
    let at = args.iter().position(|arg| arg == "--resume")?;
    args.get(at + 1).cloned()
}

/// Keeps Claude Code's copies of the files it edits, so a rewind can put
/// them back ([`rewind_files_spec`]): headless sessions keep none unless
/// asked.
pub const CHECKPOINTS_ENV: &str = "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING";

/// What a launch resuming a conversation adds to go on from entry `at`
/// instead of its end: a new conversation holding `at` and the entries it
/// follows, the one resumed left as it was.
pub fn branch_args(at: &str) -> Vec<String> {
    vec![
        "--resume-session-at".into(),
        at.into(),
        "--fork-session".into(),
    ]
}

/// The entry a launch with these `args` goes on from ([`branch_args`]).
pub(crate) fn branch_of(args: &[String]) -> Option<String> {
    let at = args.iter().position(|arg| arg == "--resume-session-at")?;
    args.get(at + 1).cloned()
}

/// The model a launch with these `args` starts on ([`pick_args`]).
pub(crate) fn model_of(args: &[String]) -> Option<String> {
    let at = args.iter().position(|arg| arg == "--model")?;
    args.get(at + 1).cloned()
}

/// The run of `claude` that puts the files conversation `id` edited, in
/// `cwd`, back as they were when the person sent `prompt` (its entry), and
/// exits: an error on stderr and a failing exit when it cannot (no copies
/// were kept, as before [`CHECKPOINTS_ENV`]).
pub fn rewind_files_spec(cwd: &Path, id: &str, prompt: &str) -> Result<LaunchSpec> {
    let program = program()
        .ok_or_else(|| anyhow!("Claude Code is not installed: `claude` is not on PATH"))?;
    Ok(LaunchSpec {
        launcher: program.clone(),
        program,
        args: ["-p", "--resume", id, "--rewind-files", prompt]
            .map(String::from)
            .into(),
        cwd: cwd.to_path_buf(),
        env: vec![(CHECKPOINTS_ENV.into(), "1".into())],
        bundled: None,
    })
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

/// The flag that lets Bypass permissions be picked, where Claude Code
/// accepts it (`allowed`). It does not start the session in it: the start
/// mode is `--permission-mode`'s, else the Claude profile's settings'.
fn bypass_args(allowed: bool) -> Vec<String> {
    if allowed {
        vec!["--allow-dangerously-skip-permissions".into()]
    } else {
        Vec::new()
    }
}

/// Whether Claude Code accepts its skip-permissions flags: not as `root`
/// outside a sandbox (`IS_SANDBOX`), where it refuses to start at all.
fn allows_bypass(root: bool, sandbox: bool) -> bool {
    !root || sandbox
}

/// [`allows_bypass`] for this process.
fn bypass_allowed() -> bool {
    allows_bypass(running_as_root(), std::env::var_os("IS_SANDBOX").is_some())
}

#[cfg(unix)]
fn running_as_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    // `/proc/self` belongs to the process's user (Linux); elsewhere the
    // login name says.
    std::fs::metadata("/proc/self")
        .map(|meta| meta.uid() == 0)
        .unwrap_or_else(|_| std::env::var("USER").is_ok_and(|user| user == "root"))
}

#[cfg(not(unix))]
fn running_as_root() -> bool {
    false
}

/// The arguments that start Claude Code in the picker's `mode`; none for a
/// mode it does not know.
pub(crate) fn mode_args(mode: Option<&str>) -> Vec<String> {
    mode_args_with(mode, bypass_allowed())
}

/// [`mode_args`] where Bypass permissions is `allowed` or not: a restart
/// does not ask for a mode Claude Code would refuse to start in.
fn mode_args_with(mode: Option<&str>, allowed: bool) -> Vec<String> {
    match mode.and_then(claude_mode) {
        Some("bypassPermissions") if !allowed => Vec::new(),
        Some(mode) => vec!["--permission-mode".into(), mode.into()],
        None => Vec::new(),
    }
}

/// The arguments that start Claude Code on the `model` and `effort` a
/// conversation was left with; none for its default.
pub fn pick_args(model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(model) = model.filter(|model| *model != "default") {
        args.extend(["--model".into(), model.into()]);
    }
    if let Some(effort) = effort {
        args.extend(["--effort".into(), effort.into()]);
    }
    args
}

/// The launch of `claude` for a tab working in `cwd`: on the conversation
/// it `resume`s, if any, in the picker's `mode`, if one is known.
pub fn launch_spec(cwd: &Path, resume: Option<&str>, mode: Option<&str>) -> Result<LaunchSpec> {
    let program = program()
        .ok_or_else(|| anyhow!("Claude Code is not installed: `claude` is not on PATH"))?;
    let mut args = args(resume);
    args.extend(mode_args(mode));
    Ok(LaunchSpec {
        launcher: program.clone(),
        program,
        args,
        cwd: cwd.to_path_buf(),
        env: tab_env(std::env::var_os(MCP_TIMEOUT_ENV).is_some()),
        bundled: None,
    })
}

/// How long Claude Code gives each MCP server to connect, in milliseconds.
const MCP_TIMEOUT_ENV: &str = "MCP_TIMEOUT";

/// What a tab gives them: Claude Code's own 30 s is short for one that `npx`
/// downloads or looks up first while others start too, and it gives up on
/// that one for the whole conversation. The first message doesn't wait for
/// them. The person's own value stays: theirs in the environment
/// (`mcp_timeout`), and the profile's `settings.json`, which Claude Code
/// puts over this one.
const MCP_TIMEOUT_MS: &str = "120000";

/// The variables every tab's launch adds.
fn tab_env(mcp_timeout: bool) -> Vec<(String, std::ffi::OsString)> {
    let mut env = vec![(CHECKPOINTS_ENV.into(), "1".into())];
    if !mcp_timeout {
        env.push((MCP_TIMEOUT_ENV.into(), MCP_TIMEOUT_MS.into()));
    }
    env
}

/// Why [`rewind_files`] did not put the files back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewindFailure {
    /// Claude Code said it could not, and changed nothing: what it said.
    Refused(String),
    /// It ran past the deadline and was stopped: some files may be back.
    TimedOut,
}

/// Run `spec` ([`rewind_files_spec`]) with `env` on top, for at most a
/// minute.
pub fn rewind_files(
    spec: &LaunchSpec,
    env: &[(String, String)],
) -> std::result::Result<(), RewindFailure> {
    use std::io::Read as _;
    use std::process::Stdio;
    let refused = |said: String| RewindFailure::Refused(said);
    let mut command = crate::command(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env("PATH", crate::child_path())
        .envs(spec.env.iter().map(|(key, value)| (key, value)))
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| refused(error.to_string()))?;
    crate::job::contain(&child);
    // Read as it comes, so a long error never fills the pipe and stalls it.
    let stderr = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut said = String::new();
            let _ = stderr.read_to_string(&mut said);
            said
        })
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RewindFailure::TimedOut);
            }
            Err(error) => return Err(refused(error.to_string())),
        }
    };
    if status.success() {
        return Ok(());
    }
    let said = stderr
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    let said = said.trim();
    let said = said.strip_prefix("Error: ").unwrap_or(said);
    Err(refused(if said.is_empty() {
        format!("Claude Code exited with {status}")
    } else {
        said.to_string()
    }))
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
    /// A panel event (`/gentle-ui:event <args>`) for the tab's gentle_ui
    /// server ([`crate::genui`]); answered once it is sent.
    GenUi(String),
    /// A prompt out of the chat (the Handoff button), sent with
    /// [`Engine::hidden`].
    Hidden(String),
    /// Read from the saved conversation (`get_messages`, and `/fork`'s
    /// `get_fork_messages` and `fork`): off the caller's thread, as a long
    /// transcript takes a while ([`Engine::saved`]).
    Saved,
}

/// A control request still waiting: the app command it answers, the
/// request itself, and where the answer goes (`None` for the app's own
/// `initialize`).
type Waiting = (String, Value, Option<async_channel::Sender<Response>>);

/// The control requests the engine sends as Claude Code starts: its models,
/// commands and permission mode (`initialize`), and the effort it applies
/// (`get_settings`). They may answer in either order.
pub(crate) const STARTUP: [&str; 2] = ["initialize", "get_settings"];

/// The commands answered from Claude Code's saved transcript
/// ([`Plan::Saved`]).
pub(crate) const SAVED_READS: [&str; 3] = ["get_messages", "get_fork_messages", "fork"];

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

/// Copies a record for the taps ([`Engine::set_tap`]).
pub(crate) type Tap = Box<dyn Fn(&Incoming) + Send + Sync>;

/// The Claude Code side of a running [`crate::PiProcess`].
#[derive(Default)]
pub(crate) struct Engine {
    pub(crate) translator: Mutex<Translator>,
    next: AtomicU64,
    /// Each control request still waiting, by id.
    control: Mutex<HashMap<String, Waiting>>,
    /// Each dialog shown for a `can_use_tool` request, by its id.
    prompts: Mutex<HashMap<String, Prompt>>,
    /// While a `STARTUP` request is unanswered (`Some`), the
    /// `STARTUP_READS` asked meanwhile; answered once none is (`release`).
    held: Mutex<Option<Vec<Held>>>,
    /// The tab's gentle_ui server, once it connected ([`crate::genui`]).
    genui: Mutex<Genui>,
    genui_seq: AtomicU64,
    /// Canvas messages Claude Code did not take, for their notices' ids.
    genui_lost: AtomicU64,
    /// Where events the engine makes itself go (set as the process starts).
    incoming: std::sync::OnceLock<async_channel::Sender<Incoming>>,
    /// What copies every record for the taps, as Pi would have written it
    /// (set as the process starts; see `PiProcess::tap`).
    tap: std::sync::OnceLock<Tap>,
    /// Panel messages the engine wrote to Claude Code: their echo
    /// (`--replay-user-messages`) is not a prompt the user typed.
    quiet: Mutex<Vec<String>>,
    /// Panel messages for the agent that wait for the next prompt (a saved
    /// UI the user inserted between turns, as Pi's `triggerTurn: false`).
    deferred: Mutex<Vec<String>>,
    /// Prompts sent with deferred panel text before them, and what the user
    /// typed: their echo shows the typed part alone.
    typed: Mutex<Vec<(String, String)>>,
    /// What the user typed while a turn ran: Claude Code keeps it until it
    /// takes it (its echo), and the tab shows it waiting, as Gentle Shell's
    /// `queue_update` does.
    queued: Mutex<Vec<String>>,
    /// The permission mode last sent to the picker.
    shown_mode: Mutex<Option<String>>,
    /// The conversation this process was launched to resume.
    resumed: Mutex<Option<String>>,
    /// The entry of [`Self::resumed`] it goes on from ([`branch_args`]):
    /// until Claude Code names the new conversation, its history is the
    /// resumed one's cut there.
    branch: Mutex<Option<String>>,
    /// Whether the translator took what the resumed conversation left
    /// ([`Self::go_on`]).
    went_on: std::sync::atomic::AtomicBool,
    /// Claude Code's folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`): its
    /// `projects` hold each conversation's transcript.
    config: std::sync::OnceLock<PathBuf>,
    /// The folder the tab works in: its repository's skills are found
    /// from there.
    folder: std::sync::OnceLock<PathBuf>,
    /// The transcript last found, by conversation id: asked after every
    /// turn, it is looked up once per conversation.
    found: Mutex<Option<(String, PathBuf)>>,
    /// Whether this process started with auto-compaction off
    /// ([`AUTO_COMPACT_OFF`]).
    compaction_off: std::sync::atomic::AtomicBool,
}

impl Engine {
    /// Where the engine's own events go.
    pub(crate) fn set_incoming(&self, tx: async_channel::Sender<Incoming>) {
        let _ = self.incoming.set(tx);
    }

    /// Where the engine's records are copied for the taps.
    pub(crate) fn set_tap(&self, tap: Tap) {
        let _ = self.tap.set(tap);
    }

    /// Give the taps `incoming` before the app gets it.
    pub(crate) fn tapped(&self, incoming: &Incoming) {
        if let Some(tap) = self.tap.get() {
            tap(incoming);
        }
    }

    /// Hand `incoming` to the app; `false` once the app stopped listening.
    pub(crate) fn emit(&self, incoming: Incoming) -> bool {
        self.tapped(&incoming);
        self.incoming
            .get()
            .is_some_and(|tx| tx.send_blocking(incoming).is_ok())
    }

    /// The tab's gentle_ui server connected; `writer` reaches it. It takes
    /// the tab for idle until told otherwise, so a running turn is said.
    pub(crate) fn connect_genui(&self, writer: std::net::TcpStream) {
        let mut server = self.genui.lock().unwrap();
        *server = Genui {
            writer: Some(writer),
            dropped: false,
        };
        if self.translator.lock().unwrap().running() {
            let _ = send_or_drop(&mut server, &crate::genui::state_line(false));
        }
    }

    /// Tell the tab's server, when connected, that a turn started or ended.
    fn genui_state(&self, idle: bool) {
        let mut server = self.genui.lock().unwrap();
        if server.writer.is_some() {
            let _ = send_or_drop(&mut server, &crate::genui::state_line(idle));
        }
    }

    /// The tab's gentle_ui server went away.
    pub(crate) fn disconnect_genui(&self) {
        *self.genui.lock().unwrap() = Genui::default();
    }

    /// Send a panel event (`/gentle-ui:event <args>`) to the tab's server.
    pub(crate) fn genui_event(&self, args: &str) -> Result<()> {
        let idle = !self.translator.lock().unwrap().running();
        let mut server = self.genui.lock().unwrap();
        if server.dropped {
            return Err(anyhow!(
                "Agent UI panels stopped in this tab: a write to its gentle_ui server failed, so the app stopped writing to it (its canvas comments still arrive). Run /reload to restart Claude Code in this tab and get them back"
            ));
        }
        if server.writer.is_none() {
            return Err(anyhow!(
                "Agent UI is not available in this tab: Node.js was not found when it started, or its gentle_ui server stopped"
            ));
        }
        let seq = self.genui_seq.fetch_add(1, Ordering::Relaxed) + 1;
        send_or_drop(&mut server, &crate::genui::event_line(seq, args, idle))
            .map_err(|error| anyhow!("Agent UI could not reach its gentle_ui server: {error}"))
    }

    /// What one line from the tab's gentle_ui server means: events and
    /// notices for the app, and the messages for the agent, written to
    /// Claude Code with `write` (or kept for the next prompt). A `message`
    /// line (a comment left on Gentle Shell's design canvas) is the user's:
    /// written as their message, images included, and shown when echoed;
    /// an empty or blank one is dropped, and one Claude Code did not take is
    /// a notice.
    pub(crate) fn genui_answer(
        &self,
        answer: &Value,
        write: impl Fn(&Value) -> bool,
    ) -> Vec<Incoming> {
        let mut out = Vec::new();
        match answer["type"].as_str() {
            Some("message") => {
                let content = user_content(&answer["content"]);
                // Blank text says nothing: only images or words are sent.
                let blank = |text: &str| text.trim().is_empty();
                let empty = match &content {
                    Value::Array(blocks) => blocks
                        .iter()
                        .all(|block| block["text"].as_str().is_some_and(blank)),
                    Value::String(text) => blank(text),
                    _ => true,
                };
                if !empty
                    && !write(&json!({
                        "type": "user",
                        "message": {"role": "user", "content": content},
                        "parent_tool_use_id": null,
                    }))
                {
                    let n = self.genui_lost.fetch_add(1, Ordering::Relaxed) + 1;
                    out.push(crate::genui::notice(
                        format!("genui-message-{n}"),
                        "A message from the design canvas could not reach Claude Code".into(),
                        Some("error".into()),
                    ));
                }
            }
            // The agent's hand-off asks the app to open its tab while the
            // call waits for the answer (`/gentle-ui:event {"op":"handoff"}`):
            // the request names itself, so no call id is needed.
            Some("update") if answer["details"]["handoff"].is_object() => {
                out.push(Incoming::Event(json!({
                    "type": "tool_execution_update",
                    "toolName": crate::genui::HANDOFF_TOOL,
                    "partialResult": {"content": [], "details": answer["details"]},
                })));
            }
            // A review waiting for the user's decisions shows meanwhile.
            Some("update") => {
                if let Some(call) = self.translator.lock().unwrap().open_genui_call() {
                    out.push(Incoming::Event(json!({
                        "type": "tool_execution_update",
                        "toolCallId": call,
                        "toolName": gentle_core::genui::TOOL,
                        "partialResult": {"content": [], "details": answer["details"]},
                    })));
                }
            }
            Some("event") => {
                let seq = answer["seq"].as_u64().unwrap_or_default();
                for (n, widget) in answer["widgets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let lines = widget["lines"].as_array().map(|lines| {
                        lines
                            .iter()
                            .filter_map(|line| line.as_str().map(str::to_string))
                            .collect()
                    });
                    out.push(crate::genui::widget(
                        format!("genui-{seq}-w{n}"),
                        widget["key"].as_str().unwrap_or_default(),
                        lines,
                    ));
                }
                let notes = answer["notes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|note| {
                        (
                            note["message"].as_str().unwrap_or_default().to_string(),
                            note["level"].as_str().map(str::to_string),
                        )
                    });
                let failed = answer["error"]
                    .as_str()
                    .map(|error| (format!("gentle_ui: {error}"), Some("error".to_string())));
                for (n, (message, level)) in notes.chain(failed).enumerate() {
                    out.push(crate::genui::notice(
                        format!("genui-{seq}-n{n}"),
                        message,
                        level,
                    ));
                }
                for message in answer["messages"].as_array().into_iter().flatten() {
                    let content = message["content"].as_str().unwrap_or_default().to_string();
                    out.push(Incoming::Event(json!({
                        "type": "message_end",
                        "message": {
                            "role": "custom",
                            "customType": gentle_core::genui::EVENT_MESSAGE,
                            "content": content,
                            "display": true,
                            "details": message["details"],
                        },
                    })));
                    if message["trigger"] == true || message["steer"] == true {
                        self.quiet.lock().unwrap().push(content.clone());
                        let line = json!({
                            "type": "user",
                            "message": {"role": "user", "content": content},
                            "parent_tool_use_id": null,
                        });
                        if !write(&line) {
                            self.quiet.lock().unwrap().retain(|quiet| *quiet != content);
                        }
                    } else {
                        self.deferred.lock().unwrap().push(content);
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// Send `text` as the user's message through `write`, its echo
    /// dropped; nothing is left waiting for an echo if the write fails.
    pub(crate) fn hidden(
        &self,
        text: &str,
        write: impl FnOnce(&Value) -> Result<()>,
    ) -> Result<()> {
        self.quiet.lock().unwrap().push(text.to_string());
        let written = write(&json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
        }));
        if written.is_err() {
            let mut quiet = self.quiet.lock().unwrap();
            if let Some(at) = quiet.iter().position(|waiting| waiting == text) {
                quiet.remove(at);
            }
        }
        written
    }

    /// Whether `record` echoes a panel message the engine wrote; the echo
    /// is dropped (once) instead of showing as the user's prompt.
    /// A prompt's echo (`--replay-user-messages`) while some typed during
    /// a turn wait: Claude Code took the oldest, and the queue says so.
    fn take_queued(&self, record: &Value) -> Option<Value> {
        if record["type"] != "user"
            || !record["parent_tool_use_id"].is_null()
            || record["isMeta"] == true
            || record["isSynthetic"] == true
            || gentle_core::claude_code::own_note(record)
        {
            return None;
        }
        let tool_result = record["message"]["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"));
        if tool_result {
            return None;
        }
        let mut queued = self.queued.lock().unwrap();
        if queued.is_empty() {
            return None;
        }
        queued.remove(0);
        Some(queue_update(&queued))
    }

    fn quiet_echo(&self, record: &Value) -> bool {
        let Some(text) = record["message"]["content"].as_str() else {
            return false;
        };
        if !record["parent_tool_use_id"].is_null() {
            return false;
        }
        let mut quiet = self.quiet.lock().unwrap();
        match quiet.iter().position(|written| written == text) {
            Some(index) => {
                quiet.remove(index);
                true
            }
            None => false,
        }
    }

    /// `command` with the panel messages waiting for the next prompt put
    /// before what the user typed.
    /// A slash command is Claude Code's to run: the panel text keeps
    /// waiting for the next prompt.
    fn with_deferred(&self, command: &Value) -> Value {
        let typed = command["message"].as_str().unwrap_or_default().to_string();
        if typed.trim_start().starts_with('/') {
            return command.clone();
        }
        let deferred = std::mem::take(&mut *self.deferred.lock().unwrap());
        if deferred.is_empty() {
            return command.clone();
        }
        let sent = format!("{}\n\n{typed}", deferred.join("\n\n"));
        self.typed.lock().unwrap().push((sent.clone(), typed));
        let mut command = command.clone();
        command["message"] = json!(sent);
        command
    }

    /// The echo of a prompt sent with deferred panel text, showing only what
    /// the user typed (once); `None` for any other record.
    fn as_typed(&self, record: &Value) -> Option<Value> {
        if record["type"] != "user" || !record["parent_tool_use_id"].is_null() {
            return None;
        }
        let content = &record["message"]["content"];
        let mut typed = self.typed.lock().unwrap();
        let sent_text = |text: &str| typed.iter().position(|(sent, _)| sent == text);
        let (index, block) = match content {
            Value::String(text) => (sent_text(text)?, None),
            Value::Array(blocks) => blocks.iter().enumerate().find_map(|(at, block)| {
                let text = block["text"].as_str().filter(|_| block["type"] == "text")?;
                Some((sent_text(text)?, Some(at)))
            })?,
            _ => return None,
        };
        let (_, shown) = typed.remove(index);
        let mut record = record.clone();
        let content = &mut record["message"]["content"];
        match (block, content.as_array_mut()) {
            (None, _) => *content = Value::String(shown),
            (Some(at), Some(blocks)) if shown.is_empty() => {
                blocks.remove(at);
            }
            (Some(at), Some(blocks)) => blocks[at]["text"] = Value::String(shown),
            (Some(_), None) => {}
        }
        Some(record)
    }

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
                Plan::Write(_)
                | Plan::Hidden(_)
                | Plan::Control(_)
                | Plan::GenUi(_)
                | Plan::Saved => {
                    continue;
                }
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
        if SAVED_READS.contains(&kind) {
            return Plan::Saved;
        }
        // The skills' files are looked up with the translator free: the
        // reader thread needs it for every line Claude Code writes.
        if kind == "get_commands" {
            let (commands, aliases) = {
                let translator = self.translator.lock().unwrap();
                let session = &translator.session;
                (session.commands.clone(), session.aliases.clone())
            };
            let none = Vec::new();
            return Plan::Reply(json!({
                "commands": commands.iter()
                    .map(|(name, description)| {
                        self.command_row(name, description, aliases.get(name).unwrap_or(&none))
                    })
                    .collect::<Vec<_>>(),
            }));
        }
        // Found before the translator is held: the conversation's id is
        // the translator's.
        // A launch going on from an entry has none until Claude Code names
        // its new conversation: the file it resumed is the original's, which
        // the tab must not take for its own (nor save, to resume all of it).
        let transcript = (kind == "get_state" && self.branch_point().is_none())
            .then(|| self.transcript())
            .flatten();
        // Its latest title (`/rename`, Claude Desktop, or the one Claude Code
        // generated): what the tab is called, as with Gentle Shell's name.
        let name = transcript
            .as_deref()
            .and_then(gentle_core::claude_code::conversations::read)
            .and_then(|conversation| conversation.name);
        let translator = self.translator.lock().unwrap();
        let session = &translator.session;
        match kind {
            "prompt" => {
                let message = command["message"].as_str().unwrap_or_default();
                // Out of the chat (the Handoff button): its echo is dropped.
                if let Some(text) = gentle_core::hidden_prompt::parse(message) {
                    return Plan::Hidden(text);
                }
                let event = format!("/{}", gentle_core::genui::EVENT_COMMAND);
                if let Some(args) = message.strip_prefix(&event)
                    && (args.is_empty() || args.starts_with(char::is_whitespace))
                {
                    return Plan::GenUi(args.trim().to_string());
                }
                if message.starts_with("/gentle:") {
                    return Plan::Fail(format!(
                        "{} is a Gentle Shell command; this tab runs on Claude Code",
                        message.split_whitespace().next().unwrap_or(message)
                    ));
                }
                let plan = user_input(&self.with_deferred(command))
                    .map_or_else(|| Plan::Fail("empty prompt".into()), Plan::Write);
                if matches!(plan, Plan::Write(_)) && translator.running() {
                    let mut queued = self.queued.lock().unwrap();
                    queued.push(message.to_string());
                    self.emit(Incoming::Event(queue_update(&queued)));
                }
                plan
            }
            // The context panel's Compact: Claude Code's own `/compact`, whose
            // progress and result come back as its compaction records.
            "compact" => {
                let instructions = command["customInstructions"]
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                let message = match instructions {
                    Some(text) => format!("/compact {text}"),
                    None => "/compact".to_string(),
                };
                user_input(&json!({"type": "prompt", "message": message}))
                    .map_or_else(|| Plan::Fail("empty prompt".into()), Plan::Write)
            }
            "abort" => Plan::Control(json!({"subtype": "interrupt"})),
            // A helper's Stop, by the task id its widget entry carries.
            "stop_subagent" => match command["id"].as_str() {
                Some(id) => Plan::Control(json!({"subtype": "stop_task", "task_id": id})),
                None => Plan::Fail("stop_subagent needs the helper's id".into()),
            },
            "set_permission_mode" => match command["mode"].as_str().and_then(claude_mode) {
                Some(mode) => {
                    Plan::Control(json!({"subtype": "set_permission_mode", "mode": mode}))
                }
                None => Plan::Fail(format!("unknown permission mode {}", command["mode"])),
            },
            // The session's MCP servers as they are now (`get_state` has the
            // ones it started with), and connecting one again or signing in
            // to it without a restart.
            "get_mcp_servers" => Plan::Control(json!({"subtype": "mcp_status"})),
            "reconnect_mcp_server" | "sign_in_mcp_server" => match command["name"].as_str() {
                Some(name) => {
                    let subtype = if kind == "reconnect_mcp_server" {
                        "mcp_reconnect"
                    } else {
                        "mcp_authenticate"
                    };
                    Plan::Control(json!({"subtype": subtype, "serverName": name}))
                }
                None => Plan::Fail(format!("{kind} needs the server's name")),
            },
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
                "sessionName": name,
                "sessionFile": transcript,
                "sessionId": session.id,
                "autoCompactionEnabled": !self.compaction_off.load(Ordering::Relaxed),
                // What its server starts it again with, and whether it may
                // stop it at all (`host.rs`).
                "claude": {
                    "mode": session.permission_mode.as_deref()
                        .map(|mode| picker_mode(mode).to_ascii_lowercase()),
                    "model": session.model,
                    "effort": session.effort,
                    // Panel text waiting for the next prompt is only here.
                    "worksOn": translator.works_on()
                        || !self.deferred.lock().unwrap().is_empty(),
                },
                "mcpServers": session.mcp_servers.iter()
                    .map(|(name, status)| json!({"name": name, "status": status}))
                    .collect::<Vec<_>>(),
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
            // The context use comes from Claude Code; the cost from its results.
            "get_session_stats" => Plan::Control(json!({"subtype": "get_context_usage"})),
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

    /// Claude Code's permission mode for the picker, as Gentle Shell reports
    /// its own (the `gentle:mode` status), when it changed since last sent.
    fn mode_status(&self) -> Option<Incoming> {
        let mode = self.permission_mode()?;
        let mut shown = self.shown_mode.lock().unwrap();
        if shown.as_deref() == Some(mode.as_str()) {
            return None;
        }
        *shown = Some(mode.clone());
        Some(mode_record(&mode))
    }

    /// The permission mode Claude Code reported last.
    fn permission_mode(&self) -> Option<String> {
        self.translator
            .lock()
            .unwrap()
            .session
            .permission_mode
            .clone()
    }

    /// The `gentle:mode` status as it stands, sent or not: what a client
    /// that attaches after it was sent is told with the session's state.
    pub(crate) fn current_mode(&self) -> Option<Incoming> {
        self.permission_mode().map(|mode| mode_record(&mode))
    }
}

/// What `get_mcp_servers` answers of Claude Code's `mcp_status`: each
/// server's name, its status and why it failed. Never its `config`, which
/// carries its variables and headers, secrets among them.
fn mcp_servers(status: &Value) -> Value {
    let servers = status["mcpServers"].as_array().into_iter().flatten();
    let servers = servers.filter(|server| server["name"].is_string());
    json!({"mcpServers": servers
        .map(|server| json!({
            "name": server["name"],
            "status": server["status"].as_str().unwrap_or("unknown"),
            "error": server["error"].as_str(),
        }))
        .collect::<Vec<_>>()})
}

/// The status that says an agent's permission mode, Gentle Shell's own too.
pub const MODE_STATUS: &str = "gentle:mode";

/// The [`MODE_STATUS`] for Claude Code's permission `mode`.
fn mode_record(mode: &str) -> Incoming {
    Incoming::Ui(UiRequest {
        id: "cc-mode".into(),
        timeout: None,
        method: UiMethod::SetStatus {
            key: MODE_STATUS.into(),
            text: Some(format!("Permissions: {}", picker_mode(mode))),
        },
    })
}

impl Engine {
    /// The conversation this engine's launch resumes: a restart before
    /// Claude Code names it again still resumes it.
    pub(crate) fn resuming(&self, id: String) {
        *self.resumed.lock().unwrap() = Some(id);
    }

    /// The entry of the resumed conversation this launch goes on from.
    pub(crate) fn branching(&self, at: String) {
        *self.branch.lock().unwrap() = Some(at);
    }

    /// The entry this launch goes on from while Claude Code has not named
    /// the new conversation yet: a restart before that goes on from it too.
    pub(crate) fn branch_point(&self) -> Option<String> {
        if self.named_session_id().is_some() {
            return None;
        }
        self.branch.lock().unwrap().clone()
    }

    /// Claude Code's folder, where it saves its conversations.
    pub(crate) fn set_config(&self, dir: PathBuf) {
        let _ = self.config.set(dir);
    }

    /// Whether this process compacts by itself, as it was started.
    pub(crate) fn set_auto_compaction(&self, enabled: bool) {
        self.compaction_off.store(!enabled, Ordering::Relaxed);
    }

    /// The model it was launched on, until Claude Code names its own.
    pub(crate) fn starting_on(&self, model: String) {
        self.translator.lock().unwrap().session.model = Some(model);
    }

    /// The folder the tab works in.
    pub(crate) fn set_folder(&self, dir: PathBuf) {
        let _ = self.folder.set(dir);
    }

    /// A row of `get_commands`: a skill found on disk says where it comes
    /// from, as Pi's skill rows do; anything else is the extension row it
    /// always was.
    fn command_row(&self, name: &str, description: &str, aliases: &[String]) -> Value {
        use gentle_core::claude_code::skills::{Place, source_info};
        let home = crate::home::home_dir();
        let found = self
            .folder
            .get()
            .zip(self.config.get())
            .and_then(|(folder, config)| {
                let place = Place {
                    folder,
                    config,
                    home: Some(home.as_path()),
                };
                source_info(name, aliases, &place)
            });
        match found {
            Some(info) => json!({
                "name": name, "description": description, "source": "skill", "sourceInfo": info,
            }),
            None => json!({"name": name, "description": description, "source": "extension"}),
        }
    }

    /// The saved transcript of this engine's conversation
    /// (`<config>/projects/<folder>/<id>.jsonl`), once there is one.
    pub(crate) fn transcript(&self) -> Option<PathBuf> {
        let id = self.session_id()?;
        let mut found = self.found.lock().unwrap();
        if let Some((known, file)) = found.as_ref()
            && *known == id
        {
            return Some(file.clone());
        }
        let file = transcript_file(self.config.get()?, &id)?;
        *found = Some((id, file.clone()));
        Some(file)
    }

    /// What the saved transcript holds, as Pi messages: none while there is
    /// no transcript, or it cannot be read.
    pub(crate) fn saved_messages(&self) -> Vec<Value> {
        self.saved_text()
            .map(|text| gentle_core::claude_code::transcript_messages(&text))
            .unwrap_or_default()
    }

    /// The saved transcript's text: cut at [`Self::branch_point`] while
    /// there is one.
    fn saved_text(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.transcript()?).ok()?;
        Some(match self.branch_point() {
            Some(at) => gentle_core::claude_code::branch::until(&text, &at),
            None => text,
        })
    }

    /// The answer to a command read from the saved transcript (see
    /// [`Plan::Saved`]).
    pub(crate) fn saved(&self, command: &Value) -> std::result::Result<Value, String> {
        use gentle_core::claude_code::branch::prompts;
        match command["type"].as_str().unwrap_or_default() {
            // `/fork`'s list: every prompt sent, by its entry.
            "get_fork_messages" => {
                let prompts = self
                    .saved_text()
                    .map(|text| prompts(&text))
                    .unwrap_or_default();
                Ok(json!({"messages": prompts.iter()
                    .map(|prompt| json!({"entryId": prompt.id, "text": prompt.text}))
                    .collect::<Vec<_>>()}))
            }
            // Where a new launch goes on from, to send that prompt again:
            // the entry before it, in the same conversation (none for the
            // first prompt, which a new conversation sends again). The app
            // starts that launch; this process is left as it is.
            "fork" => {
                let id = command["entryId"].as_str().unwrap_or_default();
                let session = self
                    .session_id()
                    .ok_or("this conversation is not saved yet")?;
                let prompt = self
                    .saved_text()
                    .map(|text| prompts(&text))
                    .unwrap_or_default()
                    .into_iter()
                    .find(|prompt| prompt.id == id)
                    .ok_or_else(|| format!("no prompt {id} in this conversation"))?;
                Ok(json!({
                    "cancelled": false,
                    "text": prompt.text,
                    "claude": {"session": session, "at": prompt.parent, "entryId": prompt.id},
                }))
            }
            _ => Ok(json!({"messages": self.saved_messages()})),
        }
    }

    /// The conversation to resume after a restart: the one Claude Code
    /// named, else the one its launch resumes.
    pub(crate) fn session_id(&self) -> Option<String> {
        self.named_session_id()
            .or_else(|| self.resumed.lock().unwrap().clone())
    }

    /// The conversation's id once Claude Code named it: a process that
    /// exits before that may have failed to resume it.
    pub(crate) fn named_session_id(&self) -> Option<String> {
        self.translator.lock().unwrap().session.id.clone()
    }

    /// Before its first record, the translator takes the task list the
    /// conversation this launch resumes left: until Claude Code names its
    /// own, the saved transcript is that one's. A new conversation has none.
    fn go_on(&self) {
        if self.went_on.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Some(text) = self.saved_text() {
            // A fork or rewind goes on in a conversation of its own.
            let same = self
                .branch_point()
                .is_none()
                .then(|| self.session_id())
                .flatten();
            self.translator
                .lock()
                .unwrap()
                .resume(&text, same.as_deref());
        }
    }

    /// What one stdout line means for the app.
    pub(crate) fn line(&self, record: &Value) -> Vec<Incoming> {
        self.go_on();
        match record["type"].as_str() {
            Some("control_response") => {
                self.answered(&record["response"]);
                self.mode_status().into_iter().collect()
            }
            Some("control_request") => self.asked(record).into_iter().collect(),
            Some("control_cancel_request") => self.withdrawn(record).into_iter().collect(),
            Some("user") if self.quiet_echo(record) => Vec::new(),
            _ => {
                let taken = self.take_queued(record);
                let shown = self.as_typed(record);
                let mut translator = self.translator.lock().unwrap();
                let was_running = translator.running();
                let mut out: Vec<Incoming> = translator
                    .record(shown.as_ref().unwrap_or(record))
                    .into_iter()
                    .map(Incoming::Event)
                    .collect();
                let running = translator.running();
                drop(translator);
                // The tab's server hears a turn start or end, once.
                if running != was_running {
                    self.genui_state(!running);
                }
                out.extend(taken.map(Incoming::Event));
                out.extend(self.mode_status());
                let mut translator = self.translator.lock().unwrap();
                // Subagents reach the Helpers chip and the Agents panel as
                // the `gentle-agents` widget Gentle Shell publishes for Pi.
                if let Some(document) = translator.take_helpers() {
                    out.push(Incoming::Ui(UiRequest {
                        id: "cc-agents".into(),
                        timeout: None,
                        method: UiMethod::SetWidget {
                            key: gentle_core::activity::WIDGET.into(),
                            lines: Some(vec![document]),
                            placement: None,
                        },
                    }));
                }
                out
            }
        }
    }

    fn answered(&self, response: &Value) {
        let Some(id) = response["request_id"].as_str() else {
            return;
        };
        let Some((command, request, reply)) = self.control.lock().unwrap().remove(id) else {
            return;
        };
        let mut success = response["subtype"] == "success";
        let mut data = response["response"].clone();
        if command == "get_session_stats" {
            // A Claude Code without `get_context_usage` still has the cost.
            let cost = self.translator.lock().unwrap().session.cost;
            data = session_stats(cost, success.then_some(&data));
            success = true;
        }
        if command == "get_mcp_servers" && success {
            data = mcp_servers(&data);
        }
        if success {
            let mut translator = self.translator.lock().unwrap();
            match command.as_str() {
                "get_mcp_servers" => {
                    let servers = data["mcpServers"].as_array().into_iter().flatten();
                    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
                    translator.session.mcp_servers = servers
                        .map(|server| (text(&server["name"]), text(&server["status"])))
                        .collect();
                }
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
                "set_permission_mode" => {
                    translator.session.permission_mode = data["mode"]
                        .as_str()
                        .or(request["mode"].as_str())
                        .map(str::to_string)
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

    /// A control request from Claude Code: a tool waiting for the user
    /// becomes a dialog. AskUserQuestion asks its questions, one dialog
    /// each; ExitPlanMode shows the plan to start on; any other tool asks
    /// for permission.
    fn asked(&self, record: &Value) -> Option<Incoming> {
        let request = &record["request"];
        if request["subtype"] != "can_use_tool" {
            return None;
        }
        let request_id = record["request_id"].as_str()?.to_string();
        let tool = request["tool_name"].as_str().unwrap_or("a tool");
        let input = request["input"].clone();
        let id = format!("cc-{request_id}");
        let (kind, method) = match tool {
            "AskUserQuestion" if !questions(&input).is_empty() => (
                Ask::Questions {
                    at: 0,
                    answers: serde_json::Map::new(),
                    typing: false,
                },
                question_dialog(&questions(&input)[0], false),
            ),
            "ExitPlanMode" => (
                Ask::Plan,
                UiMethod::Confirm {
                    title: "Leave plan mode and start on this plan?".into(),
                    message: cut(input["plan"].as_str().unwrap_or_default(), 4000),
                    always: None,
                },
            ),
            _ => (
                Ask::Permission,
                UiMethod::Confirm {
                    title: format!("Allow {tool}?"),
                    message: subject(&input),
                    always: remembered(&request["permission_suggestions"]),
                },
            ),
        };
        let prompt = Prompt {
            request_id,
            input,
            kind,
            step: 0,
            suggestions: request["permission_suggestions"].clone(),
        };
        self.prompts.lock().unwrap().insert(id.clone(), prompt);
        Some(Incoming::Ui(UiRequest {
            id,
            timeout: None,
            method,
        }))
    }

    /// Claude Code withdrew a request (the turn stopped while its dialog
    /// was open): the app closes the dialog, and it can't be answered.
    fn withdrawn(&self, record: &Value) -> Option<Incoming> {
        let request_id = record["request_id"].as_str()?;
        let mut prompts = self.prompts.lock().unwrap();
        let id = prompts
            .iter()
            .find(|(_, prompt)| prompt.request_id == request_id)
            .map(|(id, _)| id.clone())?;
        prompts.remove(&id);
        Some(Incoming::UiWithdrawn(id))
    }

    /// Answer dialog `id`: the control response to write to Claude Code,
    /// or `None` once the next question's dialog is sent (and for a dialog
    /// this engine did not show, or one already answered). That dialog is
    /// sent before the prompts are unlocked, so a withdrawal of its request
    /// ([`Self::withdrawn`], on the reader thread) always reaches the app
    /// after it and closes it.
    pub(crate) fn decided(&self, id: &str, answer: &UiAnswer) -> Option<Value> {
        let mut prompts = self.prompts.lock().unwrap();
        match step(&mut prompts, id, answer)? {
            Answered::Write(record) => Some(record),
            Answered::Ask(next) => {
                // The channel is unbounded: sending never waits.
                self.emit(next);
                None
            }
        }
    }
}

/// What allowing from now on remembers, for Claude Code's
/// `permission_suggestions`: `None` when it offers nothing, or anything but
/// allow rules, accepting edits and more folders, which the dialog does not
/// offer.
fn remembered(suggestions: &Value) -> Option<Vec<crate::record::Remembered>> {
    use crate::record::{Remember, RememberPlace, Remembered};
    let strings = |list: &Value| -> Option<Vec<String>> {
        list.as_array()
            .filter(|list| !list.is_empty())?
            .iter()
            .map(|item| item.as_str().map(str::to_string))
            .collect()
    };
    let suggestions = suggestions.as_array().filter(|list| !list.is_empty())?;
    suggestions
        .iter()
        .map(|suggestion| {
            let what = match suggestion["type"].as_str()? {
                "addRules" if suggestion["behavior"] == "allow" => Remember::Rules(
                    suggestion["rules"]
                        .as_array()
                        .filter(|rules| !rules.is_empty())?
                        .iter()
                        .map(|rule| {
                            let tool = rule["toolName"].as_str()?;
                            Some(match rule["ruleContent"].as_str() {
                                Some(content) => format!("{tool}({content})"),
                                None => tool.to_string(),
                            })
                        })
                        .collect::<Option<Vec<_>>>()?,
                ),
                "setMode" if suggestion["mode"] == "acceptEdits" => Remember::AcceptEdits,
                "addDirectories" => Remember::Folders(strings(&suggestion["directories"])?),
                _ => return None,
            };
            let place = match suggestion["destination"].as_str()? {
                "session" => RememberPlace::Session,
                "localSettings" => RememberPlace::Local,
                "projectSettings" => RememberPlace::Project,
                "userSettings" => RememberPlace::User,
                _ => return None,
            };
            Some(Remembered { what, place })
        })
        .collect()
}

/// Gentle Shell's `queue_update` for what waits behind the running turn.
fn queue_update(queued: &[String]) -> Value {
    json!({"type": "queue_update", "steering": [], "followUp": queued})
}

/// What answering dialog `id` leads to: the control response for Claude
/// Code, or the next question's dialog; `None` for a dialog not in
/// `prompts`.
fn step(prompts: &mut HashMap<String, Prompt>, id: &str, answer: &UiAnswer) -> Option<Answered> {
    let mut prompt = prompts.remove(id)?;
    let respond = |prompt: &Prompt, decision: Value| {
        Answered::Write(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": prompt.request_id, "response": decision},
        }))
    };
    let allow = |input: Value| json!({"behavior": "allow", "updatedInput": input});
    let deny = |message: &str| json!({"behavior": "deny", "message": message});
    let given = match answer {
        UiAnswer::Value(value) => Some(value.clone()),
        UiAnswer::Confirmed(true) => Some(String::new()),
        UiAnswer::Confirmed(false) | UiAnswer::Cancelled => None,
    };
    let Ask::Questions {
        at,
        answers,
        typing,
    } = &mut prompt.kind
    else {
        let decision = match (&prompt.kind, given) {
            (Ask::Permission, Some(value))
                if value == crate::record::ALWAYS && remembered(&prompt.suggestions).is_some() =>
            {
                let mut decision = allow(prompt.input.clone());
                decision["updatedPermissions"] = prompt.suggestions.clone();
                decision
            }
            (_, Some(_)) => allow(prompt.input.clone()),
            (Ask::Plan, None) => deny("The person wants to keep planning: refine the plan."),
            _ => deny("The person declined this tool call."),
        };
        return Some(respond(&prompt, decision));
    };
    let Some(value) = given else {
        return Some(respond(&prompt, deny("The person dismissed the question.")));
    };
    let asked = questions(&prompt.input);
    let question = asked.get(*at)?;
    let multi = question["multiSelect"] == true;
    let next = if !*typing && !multi && value == OTHER {
        *typing = true;
        Some(question_dialog(question, true))
    } else {
        let text = if *typing || multi {
            value.trim().to_string()
        } else {
            option_label(question, &value)
        };
        let key = question["question"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        answers.insert(key, Value::String(text));
        *at += 1;
        *typing = false;
        asked
            .get(*at)
            .map(|question| question_dialog(question, false))
    };
    match next {
        Some(method) => {
            prompt.step += 1;
            let next_id = format!("cc-{}-{}", prompt.request_id, prompt.step);
            prompts.insert(next_id.clone(), prompt);
            Some(Answered::Ask(Incoming::Ui(UiRequest {
                id: next_id,
                timeout: None,
                method,
            })))
        }
        None => {
            let Ask::Questions { answers, .. } = &prompt.kind else {
                return None;
            };
            let mut input = prompt.input.clone();
            input["answers"] = Value::Object(answers.clone());
            Some(respond(&prompt, allow(input)))
        }
    }
}

/// A dialog shown for one of Claude Code's `can_use_tool` requests.
struct Prompt {
    request_id: String,
    input: Value,
    kind: Ask,
    /// How many dialogs came before this one for the same request.
    step: usize,
    /// What Claude Code offers to remember with an allow
    /// (`permission_suggestions`): sent back as `updatedPermissions` when
    /// the person allows from now on.
    suggestions: Value,
}

/// What a [`Prompt`] asks.
enum Ask {
    /// Whether the tool may run.
    Permission,
    /// Whether to leave plan mode and start on the plan (ExitPlanMode).
    Plan,
    /// AskUserQuestion's questions, `at` the one shown; `typing` once its
    /// "Other…" was picked, for the user's own answer.
    Questions {
        at: usize,
        answers: serde_json::Map<String, Value>,
        typing: bool,
    },
}

/// What answering a dialog leads to.
#[derive(Debug)]
enum Answered {
    /// The control response to write to Claude Code.
    Write(Value),
    /// The next dialog to show.
    Ask(Incoming),
}

/// The choice that lets the user type their own answer.
const OTHER: &str = "Other…";

/// AskUserQuestion's questions.
fn questions(input: &Value) -> Vec<Value> {
    input["questions"].as_array().cloned().unwrap_or_default()
}

/// How an option reads in the list: its label, then its description.
fn option_text(option: &Value) -> String {
    let label = option["label"].as_str().unwrap_or_default();
    match option["description"].as_str().filter(|d| !d.is_empty()) {
        Some(description) => format!("{label} — {description}"),
        None => label.to_string(),
    }
}

/// The label of the option shown as `picked`, else `picked` itself.
fn option_label(question: &Value, picked: &str) -> String {
    question["options"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option_text(option) == picked)
        .and_then(|option| option["label"].as_str())
        .unwrap_or(picked)
        .to_string()
}

/// The dialog for one question: its options and "Other…" to pick from,
/// or a field to type in (`typing`, or a question that takes several
/// options: comma-separated, as Claude Code reads them).
fn question_dialog(question: &Value, typing: bool) -> UiMethod {
    let title = question["question"]
        .as_str()
        .unwrap_or("Question")
        .to_string();
    let options: Vec<String> = question["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(option_text)
        .collect();
    if question["multiSelect"] == true {
        let labels: Vec<&str> = question["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| option["label"].as_str())
            .collect();
        return UiMethod::Input {
            title,
            placeholder: Some(format!(
                "One or more, comma-separated: {}",
                labels.join(", ")
            )),
        };
    }
    if typing || options.is_empty() {
        return UiMethod::Input {
            title,
            placeholder: Some("Your answer".into()),
        };
    }
    let mut options = options;
    options.push(OTHER.into());
    UiMethod::Select { title, options }
}

/// `text` cut to `max` bytes at a character boundary, with an ellipsis.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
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

/// Pi's session stats from the session's cost and Claude Code's
/// `get_context_usage` answer: the tokens in context, of the window it
/// compacts at, as Claude Code's `/context` counts them.
fn session_stats(cost: f64, usage: Option<&Value>) -> Value {
    let tokens = usage.and_then(|usage| usage["totalTokens"].as_u64());
    let window = usage
        .and_then(|usage| usage["maxTokens"].as_u64())
        .filter(|window| *window > 0);
    let percent = match (tokens, window) {
        (Some(tokens), Some(window)) => Some(tokens as f64 * 100.0 / window as f64),
        _ => usage.and_then(|usage| usage["percentage"].as_f64()),
    };
    json!({
        "cost": cost,
        "contextUsage": {"tokens": tokens, "contextWindow": window, "percent": percent},
    })
}

/// Claude Code's permission mode for the picker's: Manual (`normal`),
/// Auto, Accept edits (`yolo`), Plan and Bypass permissions (`super-yolo`).
fn claude_mode(picked: &str) -> Option<&'static str> {
    match picked {
        "normal" => Some("default"),
        "auto" => Some("auto"),
        "yolo" => Some("acceptEdits"),
        "plan" => Some("plan"),
        "super-yolo" => Some("bypassPermissions"),
        _ => None,
    }
}

/// The picker's name for Claude Code's mode; a mode it has none for
/// (`dontAsk`) keeps its own and shows as no picker mode.
fn picker_mode(mode: &str) -> String {
    match mode {
        "default" => "NORMAL".into(),
        "auto" => "AUTO".into(),
        "acceptEdits" => "YOLO".into(),
        "plan" => "PLAN".into(),
        "bypassPermissions" => "SUPER-YOLO".into(),
        other => other.to_ascii_uppercase(),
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
            engine.tapped(&incoming);
            if tx.send_blocking(incoming).is_err() {
                return;
            }
        }
    }
}

/// The folder of the newest `gentle-ai` (Gentle AI's installer and review
/// authority) the Gentle Shell package at `root` carries, under
/// `.gentle-ai/v<version>/`: Gentle AI's hooks and review rules in the
/// Claude Code profile call it by name, so a tab puts it on its PATH.
pub(crate) fn gentle_ai_dir(root: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "gentle-ai.exe"
    } else {
        "gentle-ai"
    };
    let version = |dir: &str| -> Option<Vec<u64>> {
        dir.strip_prefix('v')?
            .split('.')
            .map(|part| part.parse().ok())
            .collect()
    };
    std::fs::read_dir(root.join(".gentle-ai"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let number = version(entry.file_name().to_str()?)?;
            let dir = entry.path();
            dir.join(name).is_file().then_some((number, dir))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, dir)| dir)
}

/// `path` with `dir` first.
pub(crate) fn path_with(dir: &Path, path: &std::ffi::OsStr) -> std::ffi::OsString {
    let rest = std::env::split_paths(path).filter(|part| !part.as_os_str().is_empty());
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(rest))
        .unwrap_or_else(|_| path.to_os_string())
}

/// The app's side of the channel to the tab's gentle_ui server.
#[derive(Default)]
struct Genui {
    /// Writes to the server; `None` before it connects, after it goes away,
    /// or after a failed write.
    writer: Option<std::net::TcpStream>,
    /// A write failed and the app stopped writing, while the server stays
    /// connected.
    dropped: bool,
}

/// Write `line` to the tab's server; a failed write (it may have stopped
/// partway, on the write timeout) drops the app's writer, so no later line is
/// glued to the half written one. The socket is not shut down: the app's
/// serve-loop reader keeps it open, so canvas comments still come up.
fn send_or_drop(server: &mut Genui, line: &[u8]) -> std::io::Result<()> {
    let Some(writer) = server.writer.as_mut() else {
        return Err(std::io::Error::from(std::io::ErrorKind::NotConnected));
    };
    let sent = crate::genui::send(writer, line);
    if sent.is_err() {
        server.writer = None;
        server.dropped = true;
    }
    sent
}

/// A Pi message's content as Claude Code's: text as it is, and Pi's image
/// blocks (`{type, data, mimeType}`) as Claude Code's base64 ones.
fn user_content(content: &Value) -> Value {
    let Some(blocks) = content.as_array() else {
        return Value::String(content.as_str().unwrap_or_default().to_string());
    };
    Value::Array(
        blocks
            .iter()
            .filter_map(|block| match block["type"].as_str()? {
                "text" => Some(json!({"type": "text", "text": block["text"].as_str()?})),
                "image" => Some(json!({"type": "image", "source": {
                    "type": "base64",
                    "media_type": block["mimeType"].as_str()?,
                    "data": block["data"].as_str()?,
                }})),
                _ => None,
            })
            .collect(),
    )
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
        // Permission prompts come to the app over stdio (`can_use_tool`):
        // without it Claude Code denies them, as nobody could be asked.
        let tool = args.iter().position(|a| a == "--permission-prompt-tool");
        assert_eq!(tool.map(|at| args[at + 1].as_str()), Some("stdio"));
        // Bypass permissions can be picked, where Claude Code allows it;
        // nothing on the command line starts the session in it.
        assert_eq!(
            args.iter()
                .any(|a| a == "--allow-dangerously-skip-permissions"),
            bypass_allowed()
        );
        assert!(!args.iter().any(|a| a == "--dangerously-skip-permissions"));
    }

    #[test]
    fn only_a_set_variable_turns_auto_compaction_off() {
        for (value, off) in [
            (None, false),
            (Some(""), false),
            (Some("0"), false),
            (Some("false"), false),
            (Some("1"), true),
            (Some("true"), true),
        ] {
            let value = value.map(std::ffi::OsStr::new);
            assert_eq!(compaction_off(value), off, "{value:?}");
        }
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
            engine.plan(&json!({"type": "navigate_tree"})),
            Plan::Fail(_)
        ));
        for kind in ["get_fork_messages", "fork"] {
            assert_eq!(engine.plan(&json!({"type": kind})), Plan::Saved, "{kind}");
        }
    }

    #[test]
    fn fork_lists_the_prompts_and_goes_on_from_the_entry_before_the_chosen_one() {
        let config =
            std::env::temp_dir().join(format!("pi-rpc-claude-fork-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&config);
        let folder = config.join("projects").join("C--work");
        std::fs::create_dir_all(&folder).unwrap();
        let id = "5c0f5b1e-1111-4c0a-a6f8-ebf23c162a12";
        let lines = [
            json!({"type": "user", "uuid": "u1", "parentUuid": null, "message": {"role": "user", "content": "first"}}),
            json!({"type": "assistant", "uuid": "a1", "parentUuid": "u1", "message": {"id": "m1", "content": [{"type": "text", "text": "one"}]}}),
            json!({"type": "user", "uuid": "u2", "parentUuid": "a1", "message": {"role": "user", "content": "second"}}),
            json!({"type": "assistant", "uuid": "a2", "parentUuid": "u2", "message": {"id": "m2", "content": [{"type": "text", "text": "two"}]}}),
        ];
        let text: String = lines
            .iter()
            .map(|line| {
                format!(
                    "{line}
"
                )
            })
            .collect();
        std::fs::write(folder.join(format!("{id}.jsonl")), text).unwrap();

        let engine = Engine::default();
        engine.set_config(config.clone());
        assert!(
            engine
                .saved(&json!({"type": "fork", "entryId": "u2"}))
                .is_err(),
            "nothing saved yet"
        );
        engine.resuming(id.into());
        let listed = engine.saved(&json!({"type": "get_fork_messages"})).unwrap();
        assert_eq!(
            listed["messages"],
            json!([{"entryId": "u1", "text": "first"}, {"entryId": "u2", "text": "second"}])
        );
        let fork = engine
            .saved(&json!({"type": "fork", "entryId": "u2"}))
            .unwrap();
        assert_eq!(fork["cancelled"], false);
        assert_eq!(fork["text"], "second");
        assert_eq!(
            fork["claude"],
            json!({"session": id, "at": "a1", "entryId": "u2"})
        );
        let first = engine
            .saved(&json!({"type": "fork", "entryId": "u1"}))
            .unwrap();
        assert_eq!(
            first["claude"]["at"],
            Value::Null,
            "the first prompt follows nothing"
        );
        assert!(
            engine
                .saved(&json!({"type": "fork", "entryId": "a1"}))
                .is_err()
        );

        // A launch going on from `a1` shows the conversation cut there until
        // Claude Code names the new one, and a restart goes on from it too.
        let branched = Engine::default();
        branched.set_config(config.clone());
        branched.resuming(id.into());
        branched.branching("a1".into());
        assert_eq!(branched.branch_point().as_deref(), Some("a1"));
        let roles: Vec<String> = branched
            .saved_messages()
            .iter()
            .filter_map(|m| m["role"].as_str().map(String::from))
            .collect();
        assert_eq!(roles, ["user", "assistant"]);
        let listed = branched
            .saved(&json!({"type": "get_fork_messages"}))
            .unwrap();
        assert_eq!(
            listed["messages"],
            json!([{"entryId": "u1", "text": "first"}])
        );
        let Plan::Reply(state) = branched.plan(&json!({"type": "get_state"})) else {
            panic!("get_state is answered here");
        };
        assert_eq!(
            state["sessionFile"],
            Value::Null,
            "the original is not the copy's"
        );
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!("get_state is answered here");
        };
        assert!(state["sessionFile"].is_string());
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn putting_files_back_reports_what_claude_code_said_when_it_cannot() {
        let spec = |script: &str| LaunchSpec {
            program: if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into(),
            args: vec![
                if cfg!(windows) { "/C" } else { "-c" }.into(),
                script.into(),
            ],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: PathBuf::new(),
            bundled: None,
        };
        assert_eq!(rewind_files(&spec("exit 0"), &[]), Ok(()));
        assert_eq!(
            rewind_files(
                &spec(
                    "echo Error: Failed to rewind: No file checkpoint found for this message. 1>&2 && exit 1"
                ),
                &[]
            ),
            Err(RewindFailure::Refused(
                "Failed to rewind: No file checkpoint found for this message.".into()
            ))
        );
        assert!(matches!(
            rewind_files(&spec("exit 3"), &[]),
            Err(RewindFailure::Refused(said)) if said.contains('3')
        ));
    }

    /// A slow MCP server gets two minutes, unless the person said how long.
    #[test]
    fn a_tab_gives_mcp_servers_longer_to_connect() {
        let limit = |own: bool| {
            let env = tab_env(own);
            assert!(env.contains(&(CHECKPOINTS_ENV.into(), "1".into())));
            env.iter().any(|(name, _)| name == MCP_TIMEOUT_ENV)
        };
        assert!(limit(false));
        assert!(!limit(true));
    }

    #[test]
    fn a_profile_s_tab_leaves_out_the_user_s_own_global_rules() {
        let home = std::env::temp_dir().join("Ana (Work)");
        let homes = || [home.clone(), home.clone(), PathBuf::from("relative")].into_iter();
        let args = profile_rules_args_in(&home.join("polymate").join("claude"), homes());
        assert_eq!(args[0], "--settings");
        let settings: Value = serde_json::from_str(&args[1]).unwrap();
        let excluded = settings["claudeMdExcludes"].as_array().unwrap();
        assert_eq!(excluded.len(), 2, "each once: {excluded:?}");
        let rules = excluded[0].as_str().unwrap();
        assert!(rules.ends_with("/Ana ?Work?/.claude/CLAUDE.md"), "{rules}");
        assert!(!rules.contains('\\'), "{rules}");
        let more = excluded[1].as_str().unwrap();
        assert!(more.ends_with("/.claude/rules/**"), "{more}");

        // On the user's own folder those are the rules to follow.
        let own = home.join(".claude");
        assert!(profile_rules_args_in(&own, homes()).is_empty());
    }

    #[test]
    fn a_launch_keeps_file_copies_and_can_go_on_from_an_entry() {
        let mut args = args(Some("s1"));
        args.extend(branch_args("a1"));
        assert_eq!(
            args[args.len() - 3..],
            ["--resume-session-at", "a1", "--fork-session"]
        );
        assert_eq!(branch_of(&args).as_deref(), Some("a1"));
        assert_eq!(resume_of(&args).as_deref(), Some("s1"));
        assert_eq!(branch_of(&super::args(Some("s1"))), None);
        if let Ok(spec) = launch_spec(Path::new("."), None, None) {
            assert!(spec.env.contains(&(CHECKPOINTS_ENV.into(), "1".into())));
        }
        if let Ok(spec) = rewind_files_spec(Path::new("."), "s1", "u2") {
            assert_eq!(spec.args, ["-p", "--resume", "s1", "--rewind-files", "u2"]);
            assert!(spec.env.contains(&(CHECKPOINTS_ENV.into(), "1".into())));
        }
    }

    #[test]
    fn a_resumed_conversation_reports_its_transcript_and_messages() {
        let config =
            std::env::temp_dir().join(format!("pi-rpc-claude-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&config);
        let folder = config.join("projects").join("C--work");
        std::fs::create_dir_all(&folder).unwrap();
        let id = "4101518f-899d-4c0a-a6f8-ebf23c162a12";
        let file = folder.join(format!("{id}.jsonl"));
        let lines = [
            json!({"type": "user", "message": {"role": "user", "content": "hola"}}),
            json!({"type": "assistant", "message": {"id": "m1", "content": [{"type": "text", "text": "¡Hola!"}]}}),
        ];
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(
            &file,
            text.join(
                "
",
            ),
        )
        .unwrap();

        let fresh = Engine::default();
        fresh.set_config(config.clone());
        assert!(matches!(
            fresh.plan(&json!({"type": "get_messages"})),
            Plan::Saved
        ));
        assert!(
            fresh.saved_messages().is_empty(),
            "a new conversation has none"
        );

        let engine = Engine::default();
        engine.set_config(config.clone());
        engine.resuming(id.into());
        assert_eq!(engine.transcript(), Some(file.clone()));
        let messages = engine.saved_messages();
        let roles: Vec<&str> = messages.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(roles, ["user", "assistant"]);
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!("state is a reply");
        };
        assert_eq!(state["sessionFile"], json!(file));
        assert_eq!(state["sessionName"], Value::Null, "never named");
        assert_eq!(
            state["autoCompactionEnabled"], true,
            "on unless started off"
        );
        // Its latest title names the tab, not its first message (which may
        // be a harness note such as `<task-notification>`).
        let mut named = std::fs::read_to_string(&file).unwrap();
        for title in [
            json!({"type": "custom-title", "customTitle": "First name"}),
            json!({"type": "custom-title", "customTitle": "Quitar mod en Claude"}),
        ] {
            named.push('\n');
            named.push_str(&title.to_string());
        }
        std::fs::write(&file, named).unwrap();
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!("state is a reply");
        };
        assert_eq!(state["sessionName"], "Quitar mod en Claude");
        engine.set_auto_compaction(false);
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!("state is a reply");
        };
        assert_eq!(state["autoCompactionEnabled"], false);

        assert_eq!(transcript_file(&config, "../etc"), None, "not an id");
        assert_eq!(transcript_file(&config, "missing"), None);
        assert_eq!(conversation_id(&file).as_deref(), Some(id));
        assert_eq!(
            conversation_id(Path::new("2026-12-07T10-00_ab.jsonl")),
            None
        );
        assert_eq!(conversation_id(Path::new("s1.json")), None);
        let _ = std::fs::remove_dir_all(&config);
    }

    /// A resumed conversation goes on with its task list, as it stood at the
    /// entry a fork or rewind goes on from; a new one starts with none.
    #[test]
    fn a_resumed_conversation_goes_on_with_its_tasks() {
        let config =
            std::env::temp_dir().join(format!("pi-rpc-claude-tasks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&config);
        let folder = config.join("projects").join("C--work");
        std::fs::create_dir_all(&folder).unwrap();
        let id = "4101518f-899d-4c0a-a6f8-ebf23c162a12";
        let create = |n: u32, subject: &str, after: Value| {
            [
                json!({"type": "assistant", "uuid": format!("a{n}"), "parentUuid": after, "message": {"id": format!("m{n}"), "content": [
                    {"type": "tool_use", "id": format!("c{n}"), "name": "TaskCreate", "input": {"subject": subject, "description": "d"}}]}}),
                json!({"type": "user", "uuid": format!("r{n}"), "parentUuid": format!("a{n}"),
                    "toolUseResult": {"task": {"id": n.to_string(), "subject": subject}},
                    "message": {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": format!("c{n}"), "content": "ok"}]}}),
            ]
        };
        let text: Vec<String> = [
            create(1, "Build", Value::Null),
            create(2, "Test", json!("r1")),
        ]
        .concat()
        .iter()
        .map(Value::to_string)
        .collect();
        std::fs::write(folder.join(format!("{id}.jsonl")), text.join("\n")).unwrap();

        // The list after task 1 is completed, live, in a launch `set` up.
        let completed = |set: &dyn Fn(&Engine)| {
            let engine = Engine::default();
            engine.set_config(config.clone());
            set(&engine);
            engine.line(&json!({"type": "system", "subtype": "init", "session_id": id}));
            engine.line(&json!({"type": "assistant", "message": {"id": "m9", "content": [
                {"type": "tool_use", "id": "u1", "name": "TaskUpdate", "input": {"taskId": "1", "status": "completed"}}]}}));
            let events = engine.line(&json!({"type": "user",
                "tool_use_result": {"success": true, "taskId": "1", "updatedFields": ["status"]},
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "u1", "content": "ok"}]}}));
            events
                .iter()
                .find_map(|event| match event {
                    Incoming::Event(event) if event["type"] == "tool_execution_end" => {
                        gentle_core::tools::todo_tasks(&event["result"]["details"])
                    }
                    _ => None,
                })
                .unwrap_or_default()
                .into_iter()
                .map(|task| format!("{}:{}", task.title, task.status))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            completed(&|engine| engine.resuming(id.into())),
            ["Build:done", "Test:pending"]
        );
        assert_eq!(
            completed(&|engine| {
                engine.resuming(id.into());
                engine.branching("r1".into());
            }),
            ["Build:done"]
        );
        assert!(completed(&|_| ()).is_empty(), "a new conversation");

        // What the first init tells the app when it names conversation `s2`:
        // after `/clear` the list goes, while a fork's copy keeps it.
        let cleared = |at: Option<&str>| {
            let engine = Engine::default();
            engine.set_config(config.clone());
            engine.resuming(id.into());
            if let Some(at) = at {
                engine.branching(at.into());
            }
            engine
                .line(&json!({"type": "system", "subtype": "init", "session_id": "s2"}))
                .iter()
                .any(|event| {
                    matches!(event, Incoming::Event(event)
                        if event["type"] == gentle_core::claude_code::TASKS_EVENT
                            && event["details"]["gentleTodo"]["tasks"] == json!([]))
                })
        };
        assert!(cleared(None), "`/clear` as the first message");
        assert!(!cleared(Some("r2")), "a fork");
        let _ = std::fs::remove_dir_all(&config);
    }

    /// A skill Claude Code lists says where its `SKILL.md` is, as Pi's skill
    /// rows do; a built-in command stays a plain row.
    #[test]
    fn a_claude_code_skill_row_says_where_it_comes_from() {
        let dir = std::env::temp_dir().join(format!("gs-claude-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (config, repo) = (dir.join("profile"), dir.join("repo"));
        let skill = config.join("skills").join("docs").join("SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "---\nname: docs\n---\n").unwrap();
        // Named apart from its folder: Claude Code gives the folder as an alias.
        let renamed = repo
            .join(".claude")
            .join("skills")
            .join("review-folder")
            .join("SKILL.md");
        std::fs::create_dir_all(renamed.parent().unwrap()).unwrap();
        std::fs::write(&renamed, "---\nname: review\n---\n").unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let engine = Engine::default();
        engine.set_config(config);
        engine.set_folder(repo);
        let init = engine.control("initialize", json!({"subtype": "initialize"}), None);
        engine.line(&json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": init["request_id"],
                "response": {"commands": [
                    {"name": "docs", "description": "Writes docs"},
                    {"name": "compact", "description": "Compact the conversation"},
                    {"name": "review", "description": "Reviews", "aliases": ["review-folder"]},
                ]},
            },
        }));
        let Plan::Reply(commands) = engine.plan(&json!({"type": "get_commands"})) else {
            panic!();
        };
        let rows = commands["commands"].as_array().unwrap();
        assert_eq!(rows[0]["source"], "skill");
        assert_eq!(rows[0]["sourceInfo"]["scope"], "user");
        assert_eq!(
            rows[0]["sourceInfo"]["path"],
            skill.to_string_lossy().as_ref()
        );
        assert_eq!(rows[0]["description"], "Writes docs");
        assert_eq!(rows[1]["source"], "extension");
        assert!(rows[1].get("sourceInfo").is_none());
        assert_eq!(rows[2]["sourceInfo"]["scope"], "project");
        assert_eq!(
            rows[2]["sourceInfo"]["path"],
            renamed.to_string_lossy().as_ref()
        );
        let _ = std::fs::remove_dir_all(&dir);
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

    /// Its server starts it again in the mode, on the model and with the
    /// effort `get_state` says, by the picker's own names.
    #[test]
    fn the_state_says_what_to_start_it_again_with() {
        let engine = Engine::default();
        engine.line(
            &json!({"type": "system", "subtype": "init", "session_id": "s1",
            "model": "claude-opus-5-5", "permissionMode": "bypassPermissions"}),
        );
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!("a reply");
        };
        assert_eq!(
            state["claude"],
            json!({"mode": "super-yolo", "model": "claude-opus-5-5", "effort": null, "worksOn": false})
        );
        assert_eq!(super::claude_mode("super-yolo"), Some("bypassPermissions"));
        assert_eq!(
            super::pick_args(Some("claude-opus-5-5"), Some("high")),
            ["--model", "claude-opus-5-5", "--effort", "high"]
        );
        assert!(super::pick_args(Some("default"), None).is_empty());

        // Claude Code names its model with the first turn: until then it is
        // the one it was started on.
        let engine = Engine::default();
        let model = super::model_of(&super::pick_args(Some("sonnet"), None)).unwrap();
        engine.starting_on(model);
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!("a reply");
        };
        assert_eq!(state["claude"]["model"], "sonnet");
        assert_eq!(state["model"]["id"], "sonnet");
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

    /// A panel event the app sends as `/gentle-ui:event <json>` goes to the
    /// tab's gentle_ui server, not to the model; a look-alike does not.
    #[test]
    fn panel_events_go_to_the_gentle_ui_server() {
        let engine = Engine::default();
        assert_eq!(
            engine.plan(&json!({"type": "prompt", "message": "/gentle-ui:event {\"id\":\"a\"}"})),
            Plan::GenUi("{\"id\":\"a\"}".into())
        );
        assert!(matches!(
            engine.plan(&json!({"type": "prompt", "message": "/gentle-ui:eventful"})),
            Plan::Write(_)
        ));
        // Without a server connected the app hears why.
        let error = engine.genui_event("{}").unwrap_err().to_string();
        assert!(error.contains("Agent UI is not available"), "{error}");

        // Connected: one line per event, with the turn's state.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        engine.connect_genui(std::net::TcpStream::connect(("127.0.0.1", port)).unwrap());
        let (server, _) = listener.accept().unwrap();
        engine.genui_event("{\"id\":\"a\"}").unwrap();
        let mut line = String::new();
        BufReader::new(server).read_line(&mut line).unwrap();
        let sent: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            sent,
            json!({"seq": 1, "args": "{\"id\":\"a\"}", "idle": true})
        );
        engine.disconnect_genui();
        assert!(engine.genui_event("{}").is_err());
    }

    /// The server's answer to an edit: the outcome line and a notice for
    /// the app, the event card in the conversation, and the message written
    /// to Claude Code, whose echo is not shown as the user's prompt.
    #[test]
    fn a_panel_answer_reaches_the_app_and_the_agent() {
        let engine = Engine::default();
        let written = std::sync::Mutex::new(Vec::new());
        let incoming = engine.genui_answer(
            &json!({"type": "event", "seq": 3,
                "widgets": [{"key": "gentle-ui.outcome", "lines": ["{\"ok\":true}"]}, {"key": "gentle-ui.outcome", "lines": null}],
                "notes": [{"message": "careful", "level": "warning"}],
                "messages": [{"content": "The user moved Login to Done", "details": {"id": "sprint", "version": 2}, "trigger": true, "steer": false}]}),
            |line| {
                written.lock().unwrap().push(line.clone());
                true
            },
        );
        let widgets: Vec<_> = incoming
            .iter()
            .filter_map(|incoming| match incoming {
                Incoming::Ui(UiRequest {
                    method: UiMethod::SetWidget { key, lines, .. },
                    ..
                }) => Some((key.clone(), lines.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            widgets,
            [
                (
                    "gentle-ui.outcome".to_string(),
                    Some(vec!["{\"ok\":true}".to_string()])
                ),
                ("gentle-ui.outcome".to_string(), None),
            ]
        );
        assert!(incoming.iter().any(|incoming| matches!(incoming,
            Incoming::Ui(UiRequest { method: UiMethod::Notify { message, .. }, .. }) if message == "careful")));
        let card = incoming
            .iter()
            .find_map(|incoming| match incoming {
                Incoming::Event(event) if event["type"] == "message_end" => Some(event),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            card["message"]["customType"],
            gentle_core::genui::EVENT_MESSAGE
        );
        assert_eq!(card["message"]["details"]["version"], 2);
        let written = written.lock().unwrap().clone();
        assert_eq!(written.len(), 1);
        assert_eq!(
            written[0]["message"]["content"],
            "The user moved Login to Done"
        );

        // Claude Code echoes it back: dropped once, a later echo shows.
        let echo = json!({"type": "user", "parent_tool_use_id": null,
            "message": {"role": "user", "content": "The user moved Login to Done"}});
        assert!(engine.line(&echo).is_empty());
        assert!(!engine.line(&echo).is_empty());
    }

    /// The tab's PATH starts with the folder of the newest `gentle-ai` the
    /// Gentle Shell package carries, so Gentle AI's hooks and review
    /// commands, which call it by name, find it; folders without one, or
    /// not named for a version, are passed over.
    #[test]
    fn a_tab_finds_the_newest_gentle_ai_of_the_package() {
        let root = std::env::temp_dir().join(format!("gentle-ai-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let name = if cfg!(windows) {
            "gentle-ai.exe"
        } else {
            "gentle-ai"
        };
        for version in ["v5.1.0", "v5.10.0", "v5.9.2", "latest"] {
            let dir = root.join(".gentle-ai").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(name), "").unwrap();
        }
        std::fs::create_dir_all(root.join(".gentle-ai").join("v6.0.0")).unwrap();
        let dir = gentle_ai_dir(&root).expect("a gentle-ai");
        assert_eq!(dir, root.join(".gentle-ai").join("v5.10.0"));
        let path = path_with(&dir, std::ffi::OsStr::new(""));
        assert_eq!(std::env::split_paths(&path).next(), Some(dir.clone()));
        let before = std::env::join_paths([Path::new("a"), Path::new("b")]).unwrap();
        let after: Vec<PathBuf> = std::env::split_paths(&path_with(&dir, &before)).collect();
        assert_eq!(after, vec![dir, PathBuf::from("a"), PathBuf::from("b")]);
        assert_eq!(gentle_ai_dir(&root.join("missing")), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A send that fails (a server that stopped reading, whose write timed
    /// out partway) drops the channel: no later line is glued to the half
    /// written one, and panel events say a write failed, not that Node.js
    /// is missing.
    #[test]
    fn a_failed_send_drops_the_channel() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stalled = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_write_timeout(Some(std::time::Duration::from_millis(200)))
            .unwrap();
        let engine = Engine::default();
        engine.connect_genui(stream);
        let args = "x".repeat(1 << 20);
        let failed = (0..1024).find_map(|_| engine.genui_event(&args).err());
        assert!(failed.is_some(), "the write gives up");
        let after = engine.genui_event("{}").unwrap_err().to_string();
        assert!(
            after.contains("a write to its gentle_ui server failed"),
            "{after}"
        );
        assert!(!after.contains("Node.js"), "{after}");
        assert!(
            !after.contains("are off"),
            "not the user's off mode: {after}"
        );
        assert!(
            after.contains("/reload"),
            "says how to get them back: {after}"
        );
        drop(stalled);
    }

    /// Dropping the channel after a failed send leaves the server's way up
    /// open: the server is not told the connection ended, so its canvas
    /// comments still reach the tab's reader.
    #[test]
    fn a_dropped_channel_still_hears_the_server() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut server = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut reader = stream.try_clone().unwrap();
        reader
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(std::time::Duration::from_millis(200)))
            .unwrap();
        let engine = Engine::default();
        engine.connect_genui(stream);
        let args = "x".repeat(1 << 20);
        let failed = (0..1024).find_map(|_| engine.genui_event(&args).err());
        assert!(failed.is_some(), "the write gives up");
        server
            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        let mut buf = vec![0; 1 << 16];
        let quiet = loop {
            match server.read(&mut buf) {
                Ok(0) => panic!("the server must not see the connection end"),
                Ok(_) => continue,
                Err(error) => break error,
            }
        };
        assert!(
            matches!(
                quiet.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "the connection must stay open, not reset: {quiet}"
        );
        server.write_all(b"{\"type\":\"message\"}\n").unwrap();
        let mut line = [0; 19];
        reader.read_exact(&mut line).unwrap();
        assert_eq!(&line, b"{\"type\":\"message\"}\n");
    }

    /// A comment left on Gentle Shell's design canvas reaches Claude Code as
    /// the user's message, screenshot included, and shows as one when Claude
    /// Code echoes it.
    #[test]
    fn a_canvas_comment_reaches_claude_code_as_the_users_message() {
        let engine = Engine::default();
        let written = std::sync::Mutex::new(Vec::new());
        let write = |line: &Value| {
            written.lock().unwrap().push(line.clone());
            true
        };
        let incoming = engine.genui_answer(
            &json!({"type": "message", "content": [
                {"type": "text", "text": "Canvas comment on login/01-calm.html: bigger button"},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"}]}),
            write,
        );
        assert!(incoming.is_empty(), "{incoming:?}");
        engine.genui_answer(
            &json!({"type": "message", "content": "Two comments on login"}),
            write,
        );
        let written = written.lock().unwrap().clone();
        assert_eq!(
            written[0],
            json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
                {"type": "text", "text": "Canvas comment on login/01-calm.html: bigger button"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}]}})
        );
        assert_eq!(written[1]["message"]["content"], "Two comments on login");
        // The echo shows: it is the user's message, not a panel's.
        let echo = json!({"type": "user", "parent_tool_use_id": null,
            "message": {"role": "user", "content": "Two comments on login"}});
        assert!(!engine.line(&echo).is_empty());
    }

    /// A canvas message Claude Code did not take is not lost silently: the
    /// app hears it, once per message.
    #[test]
    fn a_canvas_message_that_does_not_reach_claude_code_is_reported() {
        let engine = Engine::default();
        let comment = json!({"type": "message", "content": "bigger button"});
        let notices: Vec<_> = (0..2)
            .flat_map(|_| engine.genui_answer(&comment, |_| false))
            .map(|incoming| match incoming {
                Incoming::Ui(UiRequest {
                    id,
                    method:
                        UiMethod::Notify {
                            message,
                            notify_type,
                        },
                    ..
                }) => (id, message, notify_type),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(notices.len(), 2);
        assert_ne!(notices[0].0, notices[1].0, "each notice has its own id");
        assert!(notices[0].1.contains("Claude Code"), "{:?}", notices[0]);
        assert_eq!(notices[0].2.as_deref(), Some("error"));
    }

    /// A canvas message with nothing Claude Code can read (no text, no
    /// image; blank text counts as none) is not written, and says nothing.
    #[test]
    fn an_empty_canvas_message_is_not_written() {
        let engine = Engine::default();
        for content in [
            json!(""),
            json!(" \n\t"),
            json!([]),
            json!([{"type": "thinking", "thinking": "x"}]),
            json!([{"type": "text", "text": ""}, {"type": "text", "text": "  \n"}]),
            Value::Null,
        ] {
            let incoming = engine
                .genui_answer(&json!({"type": "message", "content": content}), |line| {
                    panic!("nothing is written: {line}")
                });
            assert!(incoming.is_empty(), "{content}: {incoming:?}");
        }
    }

    /// The tab's server hears when a turn starts and ends (what its design
    /// tools take for Pi's `isIdle`), once per change, and the state at
    /// connecting when a turn is already running.
    #[test]
    fn the_server_hears_when_a_turn_starts_and_ends() {
        let engine = Engine::default();
        let prompt = json!({"type": "user", "parent_tool_use_id": null,
            "message": {"role": "user", "content": "hi"}});
        let result = json!({"type": "result", "subtype": "success", "is_error": false});
        // No server yet: nothing to tell, and nothing fails.
        engine.line(&prompt);
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        engine.connect_genui(std::net::TcpStream::connect(("127.0.0.1", port)).unwrap());
        let (server, _) = listener.accept().unwrap();
        server
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut server = BufReader::new(server);
        let mut next = || {
            let mut line = String::new();
            server.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        assert_eq!(next(), json!({"type": "state", "idle": false}));
        engine.line(&result);
        assert_eq!(next(), json!({"type": "state", "idle": true}));
        engine.line(&result);
        engine.line(&prompt);
        engine.line(&prompt);
        assert_eq!(next(), json!({"type": "state", "idle": false}));
        engine.line(&result);
        assert_eq!(next(), json!({"type": "state", "idle": true}));
    }

    /// The tab learns its MCP servers and claude.ai connectors, with their
    /// status, from the session's `init`.
    /// The servers as they are now, by name and status, never with what
    /// starts them; the state has them too from then on. Connecting one
    /// again and signing in to it name it as Claude Code does.
    #[test]
    fn mcp_servers_are_asked_connected_again_and_signed_in_to() {
        let engine = Engine::default();
        let asks = |command: Value| match engine.plan(&command) {
            Plan::Control(request) => request,
            _ => panic!("{command}"),
        };
        assert_eq!(
            asks(json!({"type": "reconnect_mcp_server", "name": "Unity MCP"})),
            json!({"subtype": "mcp_reconnect", "serverName": "Unity MCP"})
        );
        assert_eq!(
            asks(json!({"type": "sign_in_mcp_server", "name": "Jira"})),
            json!({"subtype": "mcp_authenticate", "serverName": "Jira"})
        );
        assert!(matches!(
            engine.plan(&json!({"type": "reconnect_mcp_server"})),
            Plan::Fail(_)
        ));

        let (tx, rx) = async_channel::bounded(1);
        let status = asks(json!({"type": "get_mcp_servers"}));
        let record = engine.control("get_mcp_servers", status, Some(tx));
        engine.line(&json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": record["request_id"],
                "response": {"mcpServers": [
                    {"name": "Unity", "status": "failed", "error": "Connection closed",
                        "config": {"command": "node", "env": {"TOKEN": "secret"}}},
                    {"status": "connected"},
                ]},
            },
        }));
        let answer = rx.try_recv().unwrap();
        assert!(answer.success);
        assert_eq!(
            answer.data,
            json!({"mcpServers": [
                {"name": "Unity", "status": "failed", "error": "Connection closed"},
            ]})
        );
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!();
        };
        assert_eq!(
            state["mcpServers"],
            json!([{"name": "Unity", "status": "failed"}])
        );
    }

    #[test]
    fn the_state_lists_the_session_s_mcp_servers() {
        let engine = Engine::default();
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!();
        };
        assert_eq!(state["mcpServers"], json!([]));
        engine.line(
            &json!({"type": "system", "subtype": "init", "session_id": "s1",
            "mcp_servers": [{"name": "claude.ai Gmail", "status": "needs-auth"}]}),
        );
        let Plan::Reply(state) = engine.plan(&json!({"type": "get_state"})) else {
            panic!();
        };
        assert_eq!(
            state["mcpServers"],
            json!([{"name": "claude.ai Gmail", "status": "needs-auth"}])
        );
    }

    /// What the user types while a turn runs shows as queued until Claude
    /// Code takes it.
    #[test]
    fn a_prompt_typed_during_a_turn_waits_in_the_queue_until_taken() {
        let engine = Engine::default();
        let (tx, rx) = async_channel::unbounded();
        engine.set_incoming(tx);
        let queue = || {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|incoming| match incoming {
                    Incoming::Event(event) if event["type"] == "queue_update" => Some(event),
                    _ => None,
                })
                .last()
        };
        let echo = |text: &str| {
            json!({"type": "user", "parent_tool_use_id": null,
                "message": {"role": "user", "content": text}})
        };
        let in_line = |incoming: Vec<Incoming>| {
            incoming.into_iter().find_map(|incoming| match incoming {
                Incoming::Event(event) if event["type"] == "queue_update" => Some(event),
                _ => None,
            })
        };
        // Idle: a prompt starts the turn, nothing waits.
        let Plan::Write(_) = engine.plan(&json!({"type": "prompt", "message": "first"})) else {
            panic!();
        };
        assert_eq!(queue(), None);
        assert_eq!(in_line(engine.line(&echo("first"))), None);
        // Running: two prompts wait, in order.
        let Plan::Write(_) = engine.plan(&json!({"type": "prompt", "message": "second"})) else {
            panic!();
        };
        let Plan::Write(_) = engine.plan(&json!({"type": "prompt", "message": "third"})) else {
            panic!();
        };
        assert_eq!(queue().unwrap()["followUp"], json!(["second", "third"]));
        // A tool result is not a prompt taken.
        let result = json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "ok"}]}});
        assert_eq!(in_line(engine.line(&result)), None);
        // Nor are Claude Code's own notes: what a model change prints, a
        // background task that finished.
        for note in [
            "<local-command-stdout>Set model to `opus`</local-command-stdout>",
            "<task-notification>\n<task-id>b1</task-id>\n</task-notification>",
        ] {
            assert_eq!(in_line(engine.line(&echo(note))), None);
        }
        // Claude Code takes them one by one.
        let taken = in_line(engine.line(&echo("second"))).unwrap();
        assert_eq!(taken["followUp"], json!(["third"]));
        let taken = in_line(engine.line(&echo("third"))).unwrap();
        assert_eq!(taken["followUp"], json!([]));
    }

    /// A message that must not start a turn (a template inserted between
    /// turns) waits and goes before the user's next prompt.
    #[test]
    fn a_panel_message_can_wait_for_the_next_prompt() {
        let engine = Engine::default();
        engine.genui_answer(
            &json!({"type": "event", "seq": 1, "widgets": [], "notes": [],
                "messages": [{"content": "The user inserted a board", "details": null, "trigger": false, "steer": false}]}),
            |_| panic!("nothing is written now"),
        );
        // Only this process holds it: its server may not stop it meanwhile.
        let works_on = || match engine.plan(&json!({"type": "get_state"})) {
            Plan::Reply(state) => state["claude"]["worksOn"] == true,
            _ => panic!("a reply"),
        };
        assert!(works_on());
        let Plan::Write(line) = engine.plan(&json!({"type": "prompt", "message": "go on"})) else {
            panic!();
        };
        assert!(!works_on());
        assert_eq!(
            line["message"]["content"],
            "The user inserted a board

go on"
        );
        let Plan::Write(line) = engine.plan(&json!({"type": "prompt", "message": "again"})) else {
            panic!();
        };
        assert_eq!(line["message"]["content"], "again");
    }

    /// The prompt bubble shows what the user typed: the panel text that
    /// went with it already has its own card.
    #[test]
    fn the_prompt_shows_without_the_panel_text_sent_with_it() {
        let engine = Engine::default();
        let prompt_of = |incoming: &[Incoming]| {
            incoming
                .iter()
                .find_map(|incoming| match incoming {
                    Incoming::Event(event) if event["type"] == "message_start" => {
                        Some(event.clone())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no prompt in {incoming:?}"))
        };
        let wait = |text: &str| {
            engine.genui_answer(
                &json!({"type": "event", "seq": 1, "widgets": [], "notes": [],
                    "messages": [{"content": text, "details": null, "trigger": false, "steer": false}]}),
                |_| panic!("nothing is written now"),
            );
        };
        wait("The user inserted a board");
        let Plan::Write(line) = engine.plan(&json!({"type": "prompt", "message": "go on"})) else {
            panic!();
        };
        let echo = json!({"type": "user", "parent_tool_use_id": null, "message": line["message"]});
        let shown = engine.line(&echo);
        let event = prompt_of(&shown);
        assert_eq!(event["message"]["content"], "go on");
        // Only that echo: the same text typed again shows whole.
        let again = engine.line(&echo);
        let event = prompt_of(&again);
        assert_eq!(
            event["message"]["content"],
            line["message"]["content"].clone()
        );

        // With an image, the text block is the one that shows typed text.
        wait("The user inserted a table");
        let Plan::Write(line) = engine.plan(&json!({"type": "prompt", "message": "look",
            "images": [{"type": "image", "data": "aGk=", "mimeType": "image/png"}]}))
        else {
            panic!();
        };
        let shown = engine
            .line(&json!({"type": "user", "parent_tool_use_id": null, "message": line["message"]}));
        let event = prompt_of(&shown);
        let blocks = event["message"]["content"].as_array().unwrap();
        assert!(
            blocks
                .iter()
                .any(|block| block["type"] == "text" && block["text"] == "look"),
            "{blocks:?}"
        );
    }

    /// A slash command is Claude Code's, not a message: panel text waiting
    /// for the next prompt goes with the next real one instead.
    #[test]
    fn a_slash_command_runs_while_panel_text_waits() {
        let engine = Engine::default();
        engine.genui_answer(
            &json!({"type": "event", "seq": 1, "widgets": [], "notes": [],
                "messages": [{"content": "The user inserted a board", "details": null, "trigger": false, "steer": false}]}),
            |_| panic!("nothing is written now"),
        );
        let Plan::Write(line) = engine.plan(&json!({"type": "prompt", "message": "/compact"}))
        else {
            panic!();
        };
        assert_eq!(line["message"]["content"], "/compact");
        let Plan::Write(line) = engine.plan(&json!({"type": "prompt", "message": "go on"})) else {
            panic!();
        };
        assert_eq!(
            line["message"]["content"],
            "The user inserted a board\n\ngo on"
        );
    }

    /// The context panel's Compact runs Claude Code's `/compact`, with the
    /// instructions given; it is never refused as unavailable.
    #[test]
    fn compact_runs_claude_code_s_own_compact() {
        let engine = Engine::default();
        let Plan::Write(line) = engine.plan(&json!({"type": "compact"})) else {
            panic!("compact is written to Claude Code");
        };
        assert_eq!(line["message"]["content"], "/compact");
        let Plan::Write(line) =
            engine.plan(&json!({"type": "compact", "customInstructions": "keep the API notes"}))
        else {
            panic!();
        };
        assert_eq!(line["message"]["content"], "/compact keep the API notes");
    }

    /// A review waiting for the user's decisions shows from its partial
    /// result while the call is open.
    #[test]
    fn a_waiting_review_shows_while_its_call_is_open() {
        let engine = Engine::default();
        let update =
            json!({"type": "update", "details": {"id": "r", "version": 1, "kind": "review"}});
        assert!(
            engine.genui_answer(&update, |_| true).is_empty(),
            "no call open"
        );
        engine.line(&json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m",
            "content": [{"type": "tool_use", "id": "call-9", "name": gentle_core::claude_code::GENUI_TOOL, "input": {"action": "show", "wait": true}}]}}));
        let incoming = engine.genui_answer(&update, |_| true);
        let [Incoming::Event(event)] = incoming.as_slice() else {
            panic!("one update");
        };
        assert_eq!(event["type"], "tool_execution_update");
        assert_eq!(event["toolCallId"], "call-9");
        assert_eq!(event["toolName"], gentle_core::genui::TOOL);
        assert_eq!(event["partialResult"]["details"]["kind"], "review");
    }

    /// The agent's hand-off asks the app to open its tab while the call
    /// waits: the request reaches the app as the hand-off tool's update,
    /// whatever gentle_ui call is open (or none), with the request whole.
    #[test]
    fn a_hand_off_request_reaches_the_app_while_its_call_waits() {
        let engine = Engine::default();
        let ask = json!({"type": "update", "details": {"handoff": {"id": "handoff-1-x",
            "agent": "gentle", "task": "Fix src/parse.rs", "status": "asking"}}});
        let incoming = engine.genui_answer(&ask, |_| true);
        let [Incoming::Event(event)] = incoming.as_slice() else {
            panic!("one request: {incoming:?}");
        };
        assert_eq!(event["type"], "tool_execution_update");
        assert_eq!(event["toolName"], crate::genui::HANDOFF_TOOL);
        assert_eq!(
            event["partialResult"]["details"]["handoff"]["id"],
            "handoff-1-x"
        );
        assert_eq!(
            event["partialResult"]["details"]["handoff"]["task"],
            "Fix src/parse.rs"
        );
    }

    /// A subagent's records publish the helpers widget; a Stop for it is
    /// Claude Code's `stop_task`.
    #[test]
    fn subagents_show_as_helpers_and_stop_by_task_id() {
        let engine = Engine::default();
        let incoming = engine.line(&json!({"type": "system", "subtype": "task_started",
            "task_id": "a1", "tool_use_id": "call-1", "subagent_type": "Explore", "task_type": "local_agent"}));
        let [Incoming::Ui(request)] = incoming.as_slice() else {
            panic!("{incoming:?}");
        };
        let UiMethod::SetWidget { key, lines, .. } = &request.method else {
            panic!("{request:?}");
        };
        assert_eq!(key, "gentle-agents");
        let activity = gentle_core::activity::parse(lines.as_deref().unwrap()).unwrap();
        assert_eq!(activity.tasks[0].summary.id, "a1");
        assert!(
            engine
                .line(&json!({"type": "system", "subtype": "task_progress", "task_id": "other"}))
                .is_empty(),
            "an unknown task changes nothing"
        );

        let Plan::Control(stop) = engine.plan(&json!({"type": "stop_subagent", "id": "a1"})) else {
            panic!("a control request");
        };
        assert_eq!(stop, json!({"subtype": "stop_task", "task_id": "a1"}));
        assert!(matches!(
            engine.plan(&json!({"type": "stop_subagent"})),
            Plan::Fail(_)
        ));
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
        let UiMethod::Confirm {
            title,
            message,
            always,
        } = &request.method
        else {
            panic!();
        };
        assert_eq!(*always, None, "nothing suggested, nothing to remember");
        assert_eq!(
            (title.as_str(), message.as_str()),
            ("Allow Bash?", "rm -rf build")
        );
        let allow = written(engine.decided(&request.id, &UiAnswer::Confirmed(true)));
        assert_eq!(allow["response"]["request_id"], "r9");
        assert_eq!(allow["response"]["response"]["behavior"], "allow");
        assert_eq!(
            allow["response"]["response"]["updatedInput"]["command"],
            "rm -rf build"
        );
        assert!(
            engine
                .decided(&request.id, &UiAnswer::Confirmed(false))
                .is_none(),
            "answered once"
        );
    }

    /// The control response an answer writes to Claude Code.
    fn written(answered: Option<Value>) -> Value {
        answered.expect("a control response")
    }

    /// An engine whose own events (the next question's dialog) land in
    /// the receiver.
    fn listening() -> (Engine, async_channel::Receiver<Incoming>) {
        let engine = Engine::default();
        let (tx, rx) = async_channel::unbounded();
        engine.set_incoming(tx);
        (engine, rx)
    }

    /// The next dialog answering `id` shows: sent by the time the answer
    /// returns, with nothing written to Claude Code yet.
    fn next_dialog(
        engine: &Engine,
        shown: &async_channel::Receiver<Incoming>,
        id: &str,
        answer: UiAnswer,
    ) -> UiRequest {
        assert!(engine.decided(id, &answer).is_none(), "nothing written yet");
        match shown.try_recv() {
            Ok(Incoming::Ui(request)) => request,
            other => panic!("{other:?}"),
        }
    }

    fn can_use_tool(engine: &Engine, id: &str, tool: &str, input: Value) -> UiRequest {
        let shown = engine.line(&json!({
            "type": "control_request",
            "request_id": id,
            "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input},
        }));
        let [Incoming::Ui(request)] = shown.as_slice() else {
            panic!("{shown:?}");
        };
        request.clone()
    }

    /// A prompt sent out of the chat (the Handoff button) reaches Claude
    /// Code as the user's message; its echo shows nowhere, once.
    #[test]
    fn a_hidden_prompt_is_sent_without_its_echo() {
        let engine = Engine::default();
        let line = gentle_core::hidden_prompt::command("Write handoff.md.");
        let Plan::Hidden(text) = engine.plan(&json!({"type": "prompt", "message": line})) else {
            panic!("not a hidden prompt");
        };
        let mut sent = Vec::new();
        engine
            .hidden(&text, |line| {
                sent.push(line.clone());
                Ok(())
            })
            .unwrap();
        let [written] = sent.as_slice() else {
            panic!("{sent:?}");
        };
        assert_eq!(written["type"], "user");
        assert_eq!(written["message"]["content"], "Write handoff.md.");
        let echo = json!({
            "type": "user",
            "message": {"role": "user", "content": "Write handoff.md."},
            "parent_tool_use_id": null,
        });
        assert!(engine.line(&echo).is_empty(), "the echo is dropped");
        assert!(!engine.line(&echo).is_empty(), "only once");

        // Not written: no echo is waited for, so a later one shows.
        assert!(engine.hidden("Again.", |_| Err(anyhow!("gone"))).is_err());
        let again = json!({
            "type": "user",
            "message": {"role": "user", "content": "Again."},
            "parent_tool_use_id": null,
        });
        assert!(!engine.line(&again).is_empty());

        // A malformed one is an ordinary prompt.
        let typed = "/gentle-ui:prompt not json";
        let Plan::Write(written) = engine.plan(&json!({"type": "prompt", "message": typed})) else {
            panic!("not written");
        };
        assert_eq!(written["message"]["content"], typed);
    }

    /// A request Claude Code withdraws (a turn stopped mid-prompt) closes
    /// its dialog, which can no longer be answered.
    #[test]
    fn a_withdrawn_permission_request_closes_its_dialog() {
        let engine = Engine::default();
        let request = can_use_tool(&engine, "r1", "Bash", json!({"command": "ls"}));
        let closed = engine.line(&json!({"type": "control_cancel_request", "request_id": "r1"}));
        assert!(
            matches!(closed.as_slice(), [Incoming::UiWithdrawn(id)] if *id == request.id),
            "{closed:?}"
        );
        assert!(
            engine
                .decided(&request.id, &UiAnswer::Confirmed(true))
                .is_none()
        );
        let unknown = engine.line(&json!({"type": "control_cancel_request", "request_id": "zz"}));
        assert!(unknown.is_empty(), "{unknown:?}");
    }

    /// The next question is on its way to the app before Claude Code can
    /// withdraw it, so the withdrawal that follows closes it.
    #[test]
    fn a_follow_up_question_is_shown_before_its_withdrawal() {
        let (engine, shown) = listening();
        let input = json!({"questions": [
            {"question": "First?", "multiSelect": false, "options": [{"label": "a"}]},
            {"question": "Second?", "multiSelect": false, "options": [{"label": "b"}]},
        ]});
        let first = can_use_tool(&engine, "q1", "AskUserQuestion", input);
        let second = next_dialog(&engine, &shown, &first.id, UiAnswer::Value("a".into()));
        let closed = engine.line(&json!({"type": "control_cancel_request", "request_id": "q1"}));
        assert!(
            matches!(closed.as_slice(), [Incoming::UiWithdrawn(id)] if *id == second.id),
            "{closed:?}"
        );
        assert!(
            engine
                .decided(&second.id, &UiAnswer::Value("b".into()))
                .is_none()
        );
        assert!(shown.try_recv().is_err(), "nothing more to show");
    }

    /// The next question is sent while the prompts are still locked, so
    /// Claude Code's withdrawal (on the reader thread) can't run between
    /// the two. A full channel holds the send to look at the lock then.
    #[test]
    fn the_next_question_is_sent_before_the_prompts_unlock() {
        let engine = Engine::default();
        let (tx, shown) = async_channel::bounded(1);
        tx.send_blocking(Incoming::UiWithdrawn("filler".into()))
            .unwrap();
        engine.set_incoming(tx);
        let input = json!({"questions": [
            {"question": "First?", "multiSelect": false, "options": [{"label": "a"}]},
            {"question": "Second?", "multiSelect": false, "options": [{"label": "b"}]},
        ]});
        let first = can_use_tool(&engine, "q1", "AskUserQuestion", input);
        std::thread::scope(|scope| {
            let answering = scope.spawn(|| engine.decided(&first.id, &UiAnswer::Value("a".into())));
            // By now the answer waits on the full channel.
            std::thread::sleep(std::time::Duration::from_millis(200));
            let locked = engine.prompts.try_lock().is_err();
            // Free the channel before asserting, so a failure can't hang.
            assert!(matches!(
                shown.recv_blocking(),
                Ok(Incoming::UiWithdrawn(filler)) if filler == "filler"
            ));
            assert!(answering.join().unwrap().is_none());
            assert!(
                locked,
                "the prompts stay locked until the next question is sent"
            );
        });
        assert!(
            matches!(shown.try_recv(), Ok(Incoming::Ui(UiRequest { id, .. })) if id == "cc-q1-1")
        );
    }

    /// AskUserQuestion asks each question in turn, with its options (and
    /// Other… to type one's own); the answers go back as Claude Code
    /// reads them, question text to answer.
    #[test]
    fn ask_user_question_asks_each_question_and_returns_the_answers() {
        let (engine, shown) = listening();
        let input = json!({"questions": [
            {"question": "Which theme?", "header": "Theme", "multiSelect": false, "options": [
                {"label": "EVA-01", "description": "Purple and green"},
                {"label": "Matrix", "description": ""},
            ]},
            {"question": "Which parts?", "header": "Parts", "multiSelect": true, "options": [
                {"label": "Colors"}, {"label": "Scene"},
            ]},
            {"question": "Name?", "header": "Name", "multiSelect": false, "options": [
                {"label": "eva"},
            ]},
        ]});
        let first = can_use_tool(&engine, "q1", "AskUserQuestion", input.clone());
        let UiMethod::Select { title, options } = &first.method else {
            panic!("{first:?}");
        };
        assert_eq!(title, "Which theme?");
        assert_eq!(options, &["EVA-01 — Purple and green", "Matrix", OTHER]);

        let second = next_dialog(
            &engine,
            &shown,
            &first.id,
            UiAnswer::Value("EVA-01 — Purple and green".into()),
        );
        assert!(
            matches!(&second.method, UiMethod::Input { title, placeholder: Some(hint) }
                if title == "Which parts?" && hint.contains("Colors, Scene")),
            "several options are typed: {second:?}"
        );
        let third = next_dialog(
            &engine,
            &shown,
            &second.id,
            UiAnswer::Value(" Colors, Scene ".into()),
        );
        // Other… lets the user type their own answer.
        let typed = next_dialog(&engine, &shown, &third.id, UiAnswer::Value(OTHER.into()));
        assert!(matches!(&typed.method, UiMethod::Input { title, .. } if title == "Name?"));
        let done = written(engine.decided(&typed.id, &UiAnswer::Value("unit-01".into())));
        let decision = &done["response"]["response"];
        assert_eq!(done["response"]["request_id"], "q1");
        assert_eq!(decision["behavior"], "allow");
        assert_eq!(decision["updatedInput"]["questions"], input["questions"]);
        assert_eq!(
            decision["updatedInput"]["answers"],
            json!({"Which theme?": "EVA-01", "Which parts?": "Colors, Scene", "Name?": "unit-01"})
        );

        // Dismissing a question answers none of them.
        let asked = can_use_tool(&engine, "q2", "AskUserQuestion", input);
        let dismissed = written(engine.decided(&asked.id, &UiAnswer::Cancelled));
        assert_eq!(dismissed["response"]["response"]["behavior"], "deny");
    }

    /// A permission prompt Claude Code suggests a rule for offers to allow
    /// from now on: that answer sends the suggestion back to be saved; a
    /// plain yes saves nothing; a suggestion the dialog cannot word (a deny
    /// rule, another kind) offers nothing.
    #[test]
    fn allowing_from_now_on_sends_back_what_claude_code_suggested() {
        let engine = Engine::default();
        let suggestions = json!([
            {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm test:*"}],
             "behavior": "allow", "destination": "localSettings"},
            {"type": "addDirectories", "directories": ["/tmp/out"], "destination": "session"},
        ]);
        let ask = |id: &str, suggestions: &Value| {
            let shown = engine.line(&json!({
                "type": "control_request",
                "request_id": id,
                "request": {"subtype": "can_use_tool", "tool_name": "Bash",
                    "input": {"command": "npm test"}, "permission_suggestions": suggestions},
            }));
            let [Incoming::Ui(request)] = shown.as_slice() else {
                panic!("{shown:?}");
            };
            request.clone()
        };
        let shown = ask("r1", &suggestions);
        let UiMethod::Confirm { always, .. } = &shown.method else {
            panic!();
        };
        use crate::record::{Remember, RememberPlace, Remembered};
        assert_eq!(
            always.as_deref(),
            Some(
                &[
                    Remembered {
                        what: Remember::Rules(vec!["Bash(npm test:*)".into()]),
                        place: RememberPlace::Local,
                    },
                    Remembered {
                        what: Remember::Folders(vec!["/tmp/out".into()]),
                        place: RememberPlace::Session,
                    },
                ][..]
            )
        );
        let answer = UiAnswer::Value(crate::record::ALWAYS.into());
        let always = written(engine.decided(&shown.id, &answer));
        assert_eq!(always["response"]["response"]["behavior"], "allow");
        assert_eq!(
            always["response"]["response"]["updatedPermissions"],
            suggestions
        );

        let once = ask("r2", &suggestions);
        let once = written(engine.decided(&once.id, &UiAnswer::Confirmed(true)));
        assert_eq!(
            once["response"]["response"]["updatedPermissions"],
            Value::Null
        );

        for odd in [
            json!([{"type": "addRules", "rules": [{"toolName": "Bash"}], "behavior": "deny", "destination": "session"}]),
            json!([{"type": "removeRules", "rules": [], "behavior": "allow", "destination": "session"}]),
            json!([{"type": "setMode", "mode": "bypassPermissions", "destination": "session"}]),
            json!([]),
        ] {
            let shown = ask("r3", &odd);
            assert!(
                matches!(&shown.method, UiMethod::Confirm { always: None, .. }),
                "{odd}"
            );
            let sent = written(engine.decided(&shown.id, &answer));
            assert_eq!(
                sent["response"]["response"]["updatedPermissions"],
                Value::Null,
                "{odd}"
            );
        }
    }

    /// ExitPlanMode shows the plan; yes starts on it, no keeps planning.
    #[test]
    fn exit_plan_mode_shows_the_plan_to_start_on() {
        let engine = Engine::default();
        let plan = json!({"plan": "1. Add the theme file."});
        let shown = can_use_tool(&engine, "p1", "ExitPlanMode", plan.clone());
        assert!(
            matches!(&shown.method, UiMethod::Confirm { title, message, .. }
            if title.starts_with("Leave plan mode") && message == "1. Add the theme file.")
        );
        let start = written(engine.decided(&shown.id, &UiAnswer::Confirmed(true)));
        assert_eq!(start["response"]["response"]["updatedInput"], plan);
        let again = can_use_tool(&engine, "p2", "ExitPlanMode", plan);
        let keep = written(engine.decided(&again.id, &UiAnswer::Confirmed(false)));
        assert_eq!(keep["response"]["response"]["behavior"], "deny");
        assert!(
            keep["response"]["response"]["message"]
                .as_str()
                .unwrap()
                .contains("keep planning")
        );
    }

    #[test]
    fn session_events_are_translated() {
        let engine = Engine::default();
        let events = engine.line(&json!({"type": "result", "subtype": "success", "is_error": false, "total_cost_usd": 0.5}));
        assert!(events.is_empty(), "nothing was running");
        let stats = stats_answered(&engine, json!({"subtype": "error", "error": "unknown"}));
        assert!(stats.success, "the cost still answers");
        assert_eq!(stats.data["cost"], 0.5);
        assert!(stats.data["contextUsage"]["percent"].is_null());
    }

    /// The session stats Claude Code's `get_context_usage` `response` makes.
    fn stats_answered(engine: &Engine, response: Value) -> Response {
        let Plan::Control(request) = engine.plan(&json!({"type": "get_session_stats"})) else {
            panic!("the stats ask Claude Code");
        };
        assert_eq!(request["subtype"], "get_context_usage");
        let (tx, rx) = async_channel::bounded(1);
        let record = engine.control("get_session_stats", request, Some(tx));
        let mut response = response;
        response["request_id"] = record["request_id"].clone();
        engine.line(&json!({"type": "control_response", "response": response}));
        rx.try_recv().unwrap()
    }

    /// The permission mode a batch of events shows in the picker.
    fn mode_shown(events: &[Incoming]) -> Option<String> {
        events.iter().find_map(|event| match event {
            Incoming::Ui(UiRequest {
                method: UiMethod::SetStatus { key, text },
                ..
            }) if key == "gentle:mode" => text.clone(),
            _ => None,
        })
    }

    #[test]
    fn claude_codes_permission_mode_reaches_the_picker() {
        let engine = Engine::default();
        let init = engine.line(&json!({"type": "system", "subtype": "init", "session_id": "s1", "permissionMode": "acceptEdits"}));
        assert_eq!(mode_shown(&init).as_deref(), Some("Permissions: YOLO"));
        let again = engine
            .line(&json!({"type": "system", "subtype": "status", "permissionMode": "acceptEdits"}));
        assert_eq!(
            mode_shown(&again),
            None,
            "an unchanged mode is not sent again"
        );
        let auto =
            engine.line(&json!({"type": "system", "subtype": "status", "permissionMode": "auto"}));
        assert_eq!(mode_shown(&auto).as_deref(), Some("Permissions: AUTO"));
        // Plan mode is a picker mode of its own.
        let plan =
            engine.line(&json!({"type": "system", "subtype": "status", "permissionMode": "plan"}));
        assert_eq!(mode_shown(&plan).as_deref(), Some("Permissions: PLAN"));
    }

    #[test]
    fn the_picker_switches_claude_codes_mode_live() {
        let engine = Engine::default();
        for (picked, claude) in [
            ("normal", "default"),
            ("auto", "auto"),
            ("yolo", "acceptEdits"),
            ("plan", "plan"),
            ("super-yolo", "bypassPermissions"),
        ] {
            let Plan::Control(request) =
                engine.plan(&json!({"type": "set_permission_mode", "mode": picked}))
            else {
                panic!("{picked} is a control request");
            };
            assert_eq!(
                request,
                json!({"subtype": "set_permission_mode", "mode": claude})
            );
        }
        assert!(matches!(
            engine.plan(&json!({"type": "set_permission_mode", "mode": "sideways"})),
            Plan::Fail(_)
        ));
        // Claude Code's answer moves the picker.
        let Plan::Control(request) =
            engine.plan(&json!({"type": "set_permission_mode", "mode": "auto"}))
        else {
            panic!();
        };
        let (tx, rx) = async_channel::bounded(1);
        let record = engine.control("set_permission_mode", request, Some(tx));
        let events = engine.line(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": record["request_id"], "response": {"mode": "auto"},
        }}));
        assert!(rx.try_recv().unwrap().success);
        assert_eq!(mode_shown(&events).as_deref(), Some("Permissions: AUTO"));
    }

    #[test]
    fn the_conversation_id_is_known_once_claude_code_names_it() {
        let engine = Engine::default();
        assert_eq!(engine.session_id(), None);
        engine.line(&json!({"type": "system", "subtype": "init", "session_id": "s1", "model": "claude-opus-5"}));
        assert_eq!(engine.session_id().as_deref(), Some("s1"));
        assert_eq!(args(Some("s1"))[args(None).len()..], ["--resume", "s1"]);
    }

    #[test]
    fn a_resumed_launch_knows_its_conversation_before_claude_code_names_it() {
        assert_eq!(resume_of(&args(Some("s1"))).as_deref(), Some("s1"));
        assert_eq!(resume_of(&args(None)), None);
        let engine = Engine::default();
        engine.resuming("s1".into());
        assert_eq!(
            engine.session_id().as_deref(),
            Some("s1"),
            "a second restart resumes it too"
        );
        assert_eq!(
            engine.named_session_id(),
            None,
            "an exit before Claude Code names it does not resume it again"
        );
        engine.line(&json!({"type": "system", "subtype": "init", "session_id": "s2"}));
        assert_eq!(
            engine.session_id().as_deref(),
            Some("s2"),
            "Claude Code's own id wins"
        );
        assert_eq!(engine.named_session_id().as_deref(), Some("s2"));
    }

    /// Claude Code refuses its skip-permissions flags as root outside a
    /// sandbox and would start no tab: there Bypass permissions is not
    /// offered at launch, and a restart does not ask for it.
    #[test]
    fn bypass_permissions_is_allowed_unless_root_outside_a_sandbox() {
        assert!(allows_bypass(false, false));
        assert!(allows_bypass(true, true));
        assert!(!allows_bypass(true, false));
        assert_eq!(bypass_args(true), ["--allow-dangerously-skip-permissions"]);
        assert!(bypass_args(false).is_empty());
        assert!(mode_args_with(Some("super-yolo"), false).is_empty());
        assert_eq!(
            mode_args_with(Some("plan"), false),
            ["--permission-mode", "plan"]
        );
    }

    #[test]
    fn a_restart_starts_claude_code_in_the_picked_mode() {
        assert_eq!(mode_args(Some("auto")), ["--permission-mode", "auto"]);
        assert_eq!(
            mode_args(Some("yolo")),
            ["--permission-mode", "acceptEdits"]
        );
        assert_eq!(mode_args(Some("normal")), ["--permission-mode", "default"]);
        assert_eq!(mode_args(Some("plan")), ["--permission-mode", "plan"]);
        // Where tabs launch allowing it, a restart keeps it too.
        assert_eq!(
            mode_args_with(Some("super-yolo"), true),
            ["--permission-mode", "bypassPermissions"]
        );
        assert!(mode_args(Some("sideways")).is_empty());
        assert!(mode_args(None).is_empty());
    }

    #[test]
    fn session_stats_carry_the_context_use() {
        let engine = Engine::default();
        engine.line(&json!({"type": "result", "subtype": "success", "is_error": false, "total_cost_usd": 0.25}));
        let stats = stats_answered(
            &engine,
            json!({"subtype": "success", "response": {
                "totalTokens": 48079, "maxTokens": 400000, "rawMaxTokens": 1000000, "percentage": 12,
            }}),
        );
        assert!(stats.success);
        assert_eq!(stats.data["cost"], 0.25);
        let context = &stats.data["contextUsage"];
        assert_eq!(context["tokens"], 48079);
        assert_eq!(context["contextWindow"], 400000);
        let percent = context["percent"].as_f64().unwrap();
        assert!((percent - 12.019_75).abs() < 1e-6, "{percent}");
    }
}
