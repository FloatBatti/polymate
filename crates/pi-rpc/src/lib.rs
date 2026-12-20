//! Client for Pi's RPC mode (`pi --mode rpc`, or `gentle-shell --mode rpc`).
//!
//! The protocol is strict JSONL over the child's stdin/stdout: commands go in,
//! `response` records (correlated by `id`), session events and
//! `extension_ui_request` records come out. Records are split on LF only, never
//! on Unicode line separators, which are valid inside JSON strings.

pub mod claude;
pub mod desktop_rpc;
mod engine;
pub mod file_cache;
pub mod genui;
mod home;
mod job;
mod launch;
mod login;
mod process;
mod record;
pub mod remote;

pub use home::{
    Homes, adopt_standalone_config, backend_homes, gentle_pi_root, launcher_config_path,
    pi_package, resolve_homes, use_backend_homes,
};
pub use login::{
    AuthEvent, AuthPrompt, LoginHelper, LoginMessage, LoginRequest, PromptOption, ProviderInfo,
    WITHHELD_SIGN_IN, sign_in_withheld,
};

pub use engine::Engine;
pub use job::{Tree, contain};
#[cfg(windows)]
pub use launch::neutral_dir;
pub use launch::{
    BundledInstall, LaunchOptions, LaunchSpec, PathProbe, backend_version, bundled_install,
    bundled_launcher, child_path, command, find_program, forget_cached, forget_versions,
    login_path_then, managed_install_root, output_within, path_probe, remote_backend,
    resolve_backend, resolve_backend_with, resolve_node, set_extensions, set_extra_path,
    set_login_path_file, set_system_prompt, split_args, version_output, version_stderr,
};
pub use process::process_cwd;
pub use record::{
    ALWAYS, CLAUDE_ALWAYS, Record, Remember, RememberPlace, Remembered, Response, UiMethod,
    UiRequest, claude_always, parse_record,
};

use anyhow::{Context as _, Result, anyhow};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Everything the child process reports that is not a correlated response.
#[derive(Debug, Clone)]
pub enum Incoming {
    /// A session event (`agent_start`, `message_update`, `tool_execution_end`, …).
    Event(Value),
    /// An extension UI request (dialogs and fire-and-forget updates).
    Ui(UiRequest),
    /// The backend withdrew the dialog with this id before it was answered
    /// (Claude Code, when a turn stops while it waits): close it.
    UiWithdrawn(String),
    /// One diagnostic line from stderr. Never protocol data.
    Stderr(String),
    /// The child exited; `None` when it was killed by a signal.
    Exited(Option<i32>),
}

type Pending = Arc<Mutex<HashMap<String, async_channel::Sender<Response>>>>;

/// A running Pi RPC child process.
pub struct PiProcess {
    stdin: Mutex<Option<ChildStdin>>,
    child: Arc<Mutex<Child>>,
    pending: Pending,
    next_id: AtomicU64,
    /// Set by the first [`Self::shutdown`], so Drop after an explicit
    /// shutdown doesn't signal and reap twice.
    stopping: AtomicBool,
    pid: u32,
    /// Its own job ([`job::Tree`]), Claude Code's only: taken by
    /// [`Self::shutdown`], which drops it once the backend is stopped,
    /// ending what it left running.
    tree: Mutex<Option<job::Tree>>,
    traffic: Arc<Traffic>,
    /// Set when the backend is Claude Code ([`Self::spawn_claude`]).
    claude: Option<Arc<claude::Engine>>,
    taps: Arc<Mutex<Taps>>,
}

/// Who copies the backend's records, for a relay; see [`PiProcess::tap`].
#[derive(Default)]
struct Taps {
    sinks: Vec<async_channel::Sender<Value>>,
    /// Ids of [`PiProcess::relay`] requests not answered yet.
    relayed: HashSet<String>,
    /// Dialogs asked and not answered, as the backend wrote them, and when
    /// they expire (their `timeout`).
    open: Vec<(String, Option<Instant>, Value)>,
    /// The backend's stdout closed: nothing more comes.
    ended: bool,
    /// While a relayed read of Claude Code's transcript runs on its own
    /// thread: what reaches the taps meanwhile, after the place its answer
    /// holds (`None`), in order.
    deferred: std::collections::VecDeque<(String, Option<Value>)>,
    /// Sinks that tapped while [`Self::deferred`] held records, and how
    /// many of them came before: those never reach them.
    waiting: Vec<(async_channel::Sender<Value>, usize)>,
}

impl Taps {
    /// Give `record` to every sink; one that is full or whose reader is gone
    /// is closed and dropped.
    fn publish(&mut self, record: &Value) {
        if !self.deferred.is_empty() {
            self.deferred
                .push_back((String::new(), Some(record.clone())));
            return;
        }
        self.send(record);
    }

    /// Whether a sink takes records: tapped, or waiting behind a read.
    fn listening(&self) -> bool {
        !self.sinks.is_empty() || !self.waiting.is_empty()
    }

    /// Hold the place of relayed read `id`'s answer: what is published
    /// from now on waits behind it ([`Self::answer`]).
    fn reserve(&mut self, id: &str) {
        self.deferred.push_back((id.to_string(), None));
    }

    /// Put `record` in the place [`Self::reserve`] held for `id`, then give
    /// the taps whatever no earlier answer still holds back.
    fn answer(&mut self, id: &str, record: Value) {
        self.relayed.remove(id);
        if let Some(slot) = self
            .deferred
            .iter_mut()
            .find(|(held, slot)| held == id && slot.is_none())
        {
            slot.1 = Some(record);
        }
        while let Some((_, Some(_))) = self.deferred.front() {
            self.release_front();
        }
    }

    /// Give the taps the first held record: a sink that tapped after it was
    /// published doesn't get it, and gets every one after it.
    fn release_front(&mut self) {
        let Some((_, record)) = self.deferred.pop_front() else {
            return;
        };
        let (ready, behind): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(_, before)| *before == 0);
        self.sinks.extend(ready.into_iter().map(|(sink, _)| sink));
        self.waiting = behind
            .into_iter()
            .map(|(sink, before)| (sink, before - 1))
            .collect();
        if let Some(record) = record {
            self.send(&record);
        }
        if self.deferred.is_empty() {
            let waiting = std::mem::take(&mut self.waiting);
            self.sinks.extend(waiting.into_iter().map(|(sink, _)| sink));
        }
    }

    /// Add `sink` as [`PiProcess::tap`] says: the open dialogs now, then
    /// what is published from now on.
    fn join(&mut self, sink: async_channel::Sender<Value>) {
        self.expire();
        let fits = !self.ended
            && self
                .open
                .iter()
                .all(|(_, _, record)| sink.try_send(record.clone()).is_ok());
        if fits && self.deferred.is_empty() {
            self.sinks.push(sink);
        } else if fits {
            // Behind a pending read: what is held now came before it.
            let before = self.deferred.len();
            self.waiting.push((sink, before));
        } else {
            sink.close();
        }
    }

    /// The backend's output ended: what is held goes out in order, without
    /// the answers still being read, and every sink is closed.
    fn finish(&mut self) {
        self.ended = true;
        while !self.deferred.is_empty() {
            self.release_front();
        }
        let waiting = std::mem::take(&mut self.waiting);
        for sink in self
            .sinks
            .drain(..)
            .chain(waiting.into_iter().map(|(sink, _)| sink))
        {
            sink.close();
        }
    }

    fn send(&mut self, record: &Value) {
        self.sinks.retain(|sink| {
            let kept = sink.try_send(record.clone()).is_ok();
            if !kept {
                sink.close();
            }
            kept
        });
    }

    /// Forget the dialog `id`; whether it was still open. Nothing is told to
    /// the taps here: callers give them the dialog's end only when this
    /// returns `true`, so it reaches them once.
    fn close(&mut self, id: &str) -> bool {
        let before = self.open.len();
        self.open.retain(|(open, _, _)| open != id);
        self.open.len() < before
    }

    /// The dialog `id` ended unanswered, and Pi resolved it as it does a
    /// cancel: when it was still open, forget it and give the taps the
    /// cancel, as `respond_ui` would have written it.
    fn unanswered(&mut self, id: &str) {
        if self.close(id) && self.listening() {
            self.publish(&json!({"type": "extension_ui_response", "id": id, "cancelled": true}));
        }
    }

    /// Give the taps one of Claude Code's records as Pi would have written
    /// it: its events, its dialogs (kept open until answered, withdrawn or
    /// the run is aborted), and nothing of its stderr.
    fn claude(&mut self, incoming: &Incoming) {
        match incoming {
            Incoming::Event(event) => {
                if self.listening() {
                    self.publish(event);
                }
                if event["type"] == "agent_settled" && event["aborted"] == true {
                    let open: Vec<String> = self.open.iter().map(|(id, _, _)| id.clone()).collect();
                    for id in open {
                        self.unanswered(&id);
                    }
                }
            }
            Incoming::Ui(request) => {
                let dialog = request.method.is_dialog();
                if !dialog && !self.listening() {
                    return;
                }
                let record = request.to_record();
                if dialog {
                    self.expire();
                    let expires = request
                        .timeout
                        .map(|ms| Instant::now() + Duration::from_millis(ms));
                    self.open
                        .push((request.id.clone(), expires, record.clone()));
                }
                self.publish(&record);
            }
            Incoming::UiWithdrawn(id) => self.unanswered(id),
            Incoming::Stderr(_) | Incoming::Exited(_) => {}
        }
    }

    /// End the open dialogs whose timeout has passed: the agent resolved
    /// them itself.
    fn expire(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .open
            .iter()
            .filter(|(_, expires, _)| expires.is_some_and(|at| at <= now))
            .map(|(id, _, _)| id.clone())
            .collect();
        for id in expired {
            self.unanswered(&id);
        }
    }
}

/// The place [`Taps::reserve`] holds for a relayed read's answer: filled
/// with the answer, or with `failed` when it is dropped unfilled.
struct Slot {
    taps: Arc<Mutex<Taps>>,
    id: String,
    failed: Option<Value>,
}

impl Slot {
    fn fill(mut self, record: Value) {
        self.failed = None;
        let mut taps = self.taps.lock().unwrap_or_else(|e| e.into_inner());
        taps.answer(&self.id, record);
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(record) = self.failed.take() {
            let mut taps = self.taps.lock().unwrap_or_else(|e| e.into_inner());
            taps.answer(&self.id, record);
        }
    }
}

/// The JSON object in one stdout line, for the taps.
fn raw(line: &[u8]) -> Option<Value> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    serde_json::from_slice(line.strip_suffix(b"\r").unwrap_or(line)).ok()
}

/// What a backend has sent so far, for the app's diagnostics: two relaxed
/// counters per stdout line, and when the first line came.
#[derive(Debug, Default)]
struct Traffic {
    records: AtomicU64,
    bytes: AtomicU64,
    first: std::sync::OnceLock<Instant>,
}

impl Traffic {
    /// Count one stdout line of `bytes`.
    fn count(&self, bytes: usize) {
        if self.records.fetch_add(1, Ordering::Relaxed) == 0 {
            let _ = self.first.set(Instant::now());
        }
        self.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

impl PiProcess {
    /// Spawn the backend and start the reader threads. `incoming` receives
    /// every event, UI request, stderr line and finally `Exited`.
    pub fn spawn(spec: &LaunchSpec) -> Result<(Arc<Self>, async_channel::Receiver<Incoming>)> {
        Self::start(spec, None)
    }

    /// Spawn Claude Code (`spec` from [`claude::launch_spec`]) behind the
    /// same interface: its records arrive as Pi-shaped events and the app's
    /// Pi commands are answered or translated ([`claude`]).
    pub fn spawn_claude(
        spec: &LaunchSpec,
    ) -> Result<(Arc<Self>, async_channel::Receiver<Incoming>)> {
        Self::spawn_claude_with(spec, claude::host_prompt(), genui::scripts())
    }

    /// [`Self::spawn_claude`] with `host`, the app's instructions for Claude
    /// Code tabs, and `panels`, Agent UI's two files (`(adapter,
    /// extension)`, [`genui::set_scripts`]), instead of the ones the app set
    /// in this process: a server starts tabs for an app that set its own.
    pub fn spawn_claude_with(
        spec: &LaunchSpec,
        host: Option<std::path::PathBuf>,
        panels: Option<(std::path::PathBuf, std::path::PathBuf)>,
    ) -> Result<(Arc<Self>, async_channel::Receiver<Incoming>)> {
        let engine = Arc::new(claude::Engine::default());
        if let Some(id) = claude::resume_of(&spec.args) {
            engine.resuming(id);
        }
        if let Some(at) = claude::branch_of(&spec.args) {
            engine.branching(at);
        }
        if let Some(model) = claude::model_of(&spec.args) {
            engine.starting_on(model);
        }
        engine.set_folder(spec.cwd.clone());
        // Where Claude Code saves its conversations: the folder the launch
        // names, else the one it inherits from the app, else its default.
        let config = spec
            .env
            .iter()
            .find(|(key, _)| key == claude::CONFIG_ENV)
            .map(|(_, dir)| dir.clone())
            .or_else(|| std::env::var_os(claude::CONFIG_ENV))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| home::home_dir().join(".claude"));
        engine.set_config(config.clone());
        // Auto-compaction as Claude Code reads it: the launch's variable,
        // else the one it inherits from the app.
        let compaction = spec
            .env
            .iter()
            .find(|(key, _)| key == claude::AUTO_COMPACT_OFF)
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os(claude::AUTO_COMPACT_OFF));
        engine.set_auto_compaction(!claude::compaction_off(compaction.as_deref()));
        // Agent UI: the tab's gentle_ui server and its channel back, when
        // Node is there to run it and its files can be written; with
        // Gentle Shell installed, it serves its design tools too. The token
        // stays out of the caller's spec and off the command line: only
        // `launch`'s environment carries it.
        let mode = spec
            .env
            .iter()
            .find(|(key, _)| key == gentle_core::genui::mode::ENV)
            .and_then(|(_, value)| value.to_str())
            .unwrap_or("proactive");
        // The app's own instructions (how to make app themes): in Agent
        // UI's prompt file, as Claude Code reads only the last one, else
        // alone.
        let host = host.and_then(|file| Some((std::fs::read_to_string(&file).ok()?, file)));
        let genui = genui::server_with(panels).and_then(|server| {
            let channel = genui::Channel::open().ok()?;
            let text = host.as_ref().map(|(text, _)| text.as_str());
            let design = genui::design_extension(&spec.cwd);
            let extra =
                genui::launch(&server, &channel, mode, &spec.cwd, text, design.as_deref()).ok()?;
            Some((channel, extra))
        });
        let mut launch = spec.clone();
        launch.args.extend(claude::profile_rules_args(&config));
        // Gentle AI's hooks and review rules in the profile call `gentle-ai`
        // by name: the one Gentle Shell's package carries goes first on the
        // tab's PATH.
        if let Some(dir) = crate::resolve_backend(&spec.cwd)
            .ok()
            .as_ref()
            .and_then(gentle_pi_root)
            .and_then(|root| claude::gentle_ai_dir(&root))
        {
            let path = launch
                .env
                .iter()
                .rev()
                .find(|(key, _)| key == "PATH")
                .map(|(_, value)| value.clone())
                .unwrap_or_else(child_path);
            launch
                .env
                .push(("PATH".into(), claude::path_with(&dir, &path)));
        }
        let genui = genui.map(|(channel, extra)| {
            launch.args.extend(extra.args);
            launch.env.extend(extra.env);
            channel
        });
        if genui.is_none()
            && let Some((_, file)) = &host
        {
            launch.args.push("--append-system-prompt-file".into());
            launch.args.push(file.to_string_lossy().into_owned());
        }
        let (process, rx) = Self::start(&launch, Some(engine.clone()))?;
        if let Some(channel) = genui {
            let (engine, process) = (engine.clone(), Arc::downgrade(&process));
            std::thread::Builder::new()
                .name("gentle-ui".into())
                .spawn(move || genui::serve(channel, engine, process))?;
        }
        // Every startup request waits before any is written: an early
        // answer must not let the held reads through while another is due.
        let records: Vec<Value> = claude::STARTUP
            .iter()
            .map(|command| engine.control(command, json!({"subtype": command}), None))
            .collect();
        for (index, record) in records.iter().enumerate() {
            if let Err(error) = process.write(record) {
                for unsent in &records[index..] {
                    engine.forget(unsent);
                }
                return Err(error);
            }
        }
        Ok((process, rx))
    }

    fn start(
        spec: &LaunchSpec,
        claude: Option<Arc<claude::Engine>>,
    ) -> Result<(Arc<Self>, async_channel::Receiver<Incoming>)> {
        let mut command = crate::command(&spec.program);
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own process group, so the final kill in `shutdown` also reaches
        // Pi and the tool processes it started. Interrupts are RPC commands
        // (`abort`), not signals, and the launcher forwards SIGTERM by pid.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        for (key, value) in &spec.env {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("failed to start {}", spec.program.display()))?;
        // Windows: it and every process it starts (tools, an extension's
        // `engram serve`) end with the app even when `shutdown` never runs.
        job::contain(&child);
        // Windows, Claude Code: what it leaves behind once their parent
        // ended (an MCP server's `node` after its `cmd` was killed) ends with
        // it too. Not Gentle Shell: its extensions start helpers meant to
        // outlive the session that started them (the shared `engram serve`).
        let tree = claude.is_some().then(|| job::Tree::of(&child));
        let stdin = child.stdin.take().context("child stdin unavailable")?;
        let stdout = child.stdout.take().context("child stdout unavailable")?;
        let stderr = child.stderr.take().context("child stderr unavailable")?;
        let pid = child.id();
        let traffic = Arc::new(Traffic::default());

        let (tx, rx) = async_channel::unbounded();
        if let Some(engine) = &claude {
            engine.set_incoming(tx.clone());
        }
        let pending: Pending = Arc::default();
        let taps: Arc<Mutex<Taps>> = Arc::default();
        if let Some(engine) = &claude {
            let taps = taps.clone();
            engine.set_tap(Box::new(move |incoming| {
                taps.lock().unwrap().claude(incoming);
            }));
        }
        let child = Arc::new(Mutex::new(child));

        {
            let tx = tx.clone();
            std::thread::Builder::new()
                .name("pi-rpc-stderr".into())
                .spawn(move || read_stderr(stderr, &tx))?;
        }
        {
            let pending = pending.clone();
            let traffic = traffic.clone();
            let child = child.clone();
            let claude = claude.clone();
            let taps = taps.clone();
            std::thread::Builder::new()
                .name("pi-rpc-stdout".into())
                .spawn(move || {
                    // Claude Code's records reach the taps through its
                    // engine ([`Taps::claude`]).
                    match &claude {
                        Some(engine) => claude::read(stdout, engine, |n| traffic.count(n), &tx),
                        None => read_records(stdout, &pending, &traffic, &taps, &tx),
                    }
                    {
                        taps.lock().unwrap().finish();
                    }
                    // Unblock every caller still waiting for a response.
                    pending.lock().unwrap().clear();
                    let code = wait_child(&child);
                    let _ = tx.send_blocking(Incoming::Exited(code));
                })?;
        }

        let process = Arc::new(Self {
            stdin: Mutex::new(Some(stdin)),
            child,
            pending,
            next_id: AtomicU64::new(1),
            stopping: AtomicBool::new(false),
            pid,
            tree: Mutex::new(tree),
            traffic,
            claude,
            taps,
        });
        Ok((process, rx))
    }

    /// The backend's process id (the root of its process tree).
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Records and bytes received from the backend since it started.
    pub fn traffic(&self) -> (u64, u64) {
        (
            self.traffic.records.load(Ordering::Relaxed),
            self.traffic.bytes.load(Ordering::Relaxed),
        )
    }

    /// The Claude Code conversation this backend holds, to `--resume` it
    /// when the tab restarts; `None` for Pi and for a new conversation
    /// Claude Code has not named yet.
    pub fn resume_id(&self) -> Option<String> {
        self.claude.as_ref()?.session_id()
    }

    /// [`Self::resume_id`] once Claude Code itself named the conversation:
    /// what an exited backend leaves to resume, so a conversation it failed
    /// to resume is not tried again.
    pub fn named_resume_id(&self) -> Option<String> {
        self.claude.as_ref()?.named_session_id()
    }

    /// The entry of [`Self::resume_id`] a Claude Code launch goes on from,
    /// while it has not named its new conversation: a restart goes on from
    /// it too.
    pub fn branch_point(&self) -> Option<String> {
        self.claude.as_ref()?.branch_point()
    }

    /// When the backend's first stdout record arrived; `None` before it.
    pub fn first_record(&self) -> Option<Instant> {
        self.traffic.first.get().copied()
    }

    /// Send a command; the future resolves to its correlated response.
    /// `command` must be a JSON object with a `type`; an `id` is assigned
    /// here. The command is written now and the future holds only the
    /// response channel, so a request still waiting (a quiet `bash`, a
    /// compaction) never keeps the process alive.
    pub fn request(&self, command: Value) -> impl Future<Output = Result<Response>> + use<> {
        let sent = self.send(command);
        async move {
            let response = sent?
                .recv()
                .await
                .map_err(|_| anyhow!("gentle-shell exited before answering"))?;
            if response.success {
                Ok(response)
            } else {
                Err(anyhow!(
                    "{}",
                    response.error.unwrap_or_else(|| "command failed".into())
                ))
            }
        }
    }

    /// [`Self::request`] for a thread that may wait: its response, or an
    /// error once `deadline` passes without one (the response, if it comes
    /// later, is dropped).
    pub fn request_blocking(&self, command: Value, deadline: Duration) -> Result<Response> {
        let rx = self.send(command)?;
        let (tx, waited) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(rx.recv_blocking());
        });
        let response = waited
            .recv_timeout(deadline)
            .map_err(|_| anyhow!("gentle-shell did not answer within {deadline:?}"))?
            .map_err(|_| anyhow!("gentle-shell exited before answering"))?;
        if response.success {
            Ok(response)
        } else {
            Err(anyhow!(
                "{}",
                response.error.unwrap_or_else(|| "command failed".into())
            ))
        }
    }

    /// Give `command` a fresh `id`, which it returns.
    fn stamp(&self, command: &mut Value) -> Result<String> {
        let id = format!("gs-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let object = command
            .as_object_mut()
            .ok_or_else(|| anyhow!("RPC command must be a JSON object"))?;
        object.insert("id".into(), Value::String(id.clone()));
        Ok(id)
    }

    /// Write `command` with a fresh `id`; the receiver gets its response.
    fn send(&self, mut command: Value) -> Result<async_channel::Receiver<Response>> {
        if let Some(engine) = &self.claude {
            return self.send_claude(engine, &command);
        }
        let id = self.stamp(&mut command)?;
        let (tx, rx) = async_channel::bounded(1);
        self.pending.lock().unwrap().insert(id.clone(), tx);
        if let Err(error) = self.write(&command) {
            self.pending.lock().unwrap().remove(&id);
            return Err(error);
        }
        Ok(rx)
    }

    /// Claude Code's answer to the app's `command`, as a response channel.
    fn send_claude(
        &self,
        engine: &claude::Engine,
        command: &Value,
    ) -> Result<async_channel::Receiver<Response>> {
        let kind = command["type"].as_str().unwrap_or_default().to_string();
        let (tx, rx) = async_channel::bounded(1);
        let Some(tx) = engine.hold(command, tx) else {
            return Ok(rx);
        };
        let reply = |success: bool, data: Value, error: Option<String>| Response {
            id: None,
            command: kind.clone(),
            success,
            data,
            error,
        };
        match engine.plan(command) {
            claude::Plan::Reply(data) => {
                let _ = tx.try_send(reply(true, data, None));
            }
            claude::Plan::Fail(error) => {
                let _ = tx.try_send(reply(false, Value::Null, Some(error)));
            }
            claude::Plan::Write(line) => {
                self.write(&line)?;
                let _ = tx.try_send(reply(true, Value::Null, None));
            }
            claude::Plan::Hidden(text) => {
                engine.hidden(&text, |line| self.write(line))?;
                let _ = tx.try_send(reply(true, Value::Null, None));
            }
            claude::Plan::Saved => {
                let engine = self.claude.clone();
                let command = command.clone();
                std::thread::Builder::new()
                    .name("claude-transcript".into())
                    .spawn(move || {
                        let answer = engine
                            .map(|engine| engine.saved(&command))
                            .unwrap_or_else(|| Ok(json!({"messages": []})));
                        let (success, data, error) = match answer {
                            Ok(data) => (true, data, None),
                            Err(error) => (false, Value::Null, Some(error)),
                        };
                        let _ = tx.send_blocking(Response {
                            id: None,
                            command: kind.clone(),
                            success,
                            data,
                            error,
                        });
                    })?;
            }
            claude::Plan::GenUi(args) => match engine.genui_event(&args) {
                // As Pi reports an extension command it ran.
                Ok(()) => {
                    let _ = tx.try_send(reply(true, json!({"disposition": "handled"}), None));
                }
                Err(error) => {
                    let _ = tx.try_send(reply(false, Value::Null, Some(error.to_string())));
                }
            },
            claude::Plan::Control(request) => {
                let record = engine.control(&kind, request, Some(tx));
                if let Err(error) = self.write(&record) {
                    engine.forget(&record);
                    return Err(error);
                }
            }
        }
        Ok(rx)
    }

    /// Write `command` with a fresh `id`, numbered like [`Self::request`]'s,
    /// whose response goes to the taps as it is instead of to a caller.
    /// Returns that `id`.
    pub fn relay(&self, mut command: Value) -> Result<String> {
        let id = self.stamp(&mut command)?;
        self.taps.lock().unwrap().relayed.insert(id.clone());
        let sent = match &self.claude {
            Some(engine) => self.relay_claude(engine, &command, id.clone()),
            None => self.write(&command),
        };
        if let Err(error) = sent {
            self.taps.lock().unwrap().relayed.remove(&id);
            return Err(error);
        }
        Ok(id)
    }

    /// Whether a [`Self::relay`] command has no response yet, whoever sent
    /// it still there or not: a `!command` (`bash`) runs until its response.
    pub fn answering(&self) -> bool {
        !self.taps.lock().unwrap().relayed.is_empty()
    }

    /// [`Self::relay`] on Claude Code: its engine answers `command`, and the
    /// answer goes to the taps as the `response` Pi would have written.
    fn relay_claude(&self, engine: &claude::Engine, command: &Value, ours: String) -> Result<()> {
        let kind = command["type"].as_str().unwrap_or_default().to_string();
        let id = ours.clone();
        let record = move |response: Response| {
            let mut record = json!({
                "type": "response",
                "id": id,
                "command": kind,
                "success": response.success,
                "data": response.data,
            });
            if let Some(error) = response.error {
                record["error"] = error.into();
            }
            record
        };
        // A read of the saved conversation takes the place of its answer
        // now, as Pi answers in the order it writes: what the engine emits
        // while the transcript is read on its own thread reaches the taps
        // after that answer, so a client attaching takes the conversation,
        // then every record after it, and nobody waits for the read.
        if claude::SAVED_READS.contains(&command["type"].as_str().unwrap_or_default()) {
            self.taps.lock().unwrap().reserve(&ours);
            // Whatever happens to the read, its place is filled: a failure
            // when it never answers (its thread didn't start, or panicked).
            let slot = Slot {
                taps: self.taps.clone(),
                id: ours,
                failed: Some(record(Response {
                    id: None,
                    command: String::new(),
                    success: false,
                    data: Value::Null,
                    error: Some("the conversation could not be read".into()),
                })),
            };
            let (engine, command) = (self.claude.clone(), command.clone());
            std::thread::Builder::new()
                .name("claude-relay".into())
                .spawn(move || {
                    let read = engine
                        .map(|engine| engine.saved(&command))
                        .unwrap_or_else(|| Err("Claude Code is gone".into()));
                    let (success, data, error) = match read {
                        Ok(data) => (true, data, None),
                        Err(error) => (false, Value::Null, Some(error)),
                    };
                    slot.fill(record(Response {
                        id: None,
                        command: String::new(),
                        success,
                        data,
                        error,
                    }));
                })?;
            return Ok(());
        }
        let answer = self.send_claude(engine, command)?;
        // The state goes with the permission mode as it stands: Claude Code
        // reports it only when it changes, so a client attaching later would
        // not learn it.
        let mode = (command["type"] == "get_state")
            .then(|| engine.current_mode())
            .flatten()
            .and_then(|mode| match mode {
                Incoming::Ui(request) => Some(request.to_record()),
                _ => None,
            });
        // `None` when its engine let go of it: no answer comes any more.
        let publish = move |taps: &Mutex<Taps>, response: Option<Response>| {
            let mut taps = taps.lock().unwrap();
            taps.relayed.remove(&ours);
            let Some(response) = response else {
                return;
            };
            taps.publish(&record(response));
            if let Some(mode) = &mode {
                taps.publish(mode);
            }
        };
        // One answered at once reaches the taps now, in the order asked.
        if let Ok(response) = answer.try_recv() {
            publish(&self.taps, Some(response));
            return Ok(());
        }
        let taps = self.taps.clone();
        std::thread::Builder::new()
            .name("claude-relay".into())
            .spawn(move || publish(&taps, answer.recv_blocking().ok()))?;
        Ok(())
    }

    /// Copy to `sink`, in the order the backend wrote them, the dialogs
    /// still open and then every record from now on: events, UI requests,
    /// the responses to [`Self::relay`] requests, and each
    /// `extension_ui_response` [`Self::respond_ui`] writes. A dialog that
    /// ends unanswered comes as a cancel too, as Pi resolves it: when its
    /// `timeout` passes ([`Self::expire_ui`], or noticed here first), and
    /// when a run is aborted (an `agent_settled` with `aborted`: Pi writes
    /// nothing for the dialog itself). That last is a deliberate
    /// approximation: the record does not tell whether a dialog was asked
    /// with the run's abort signal, so every dialog open then is taken as
    /// ended. One asked without it still waits in Pi: the tab keeps it and
    /// an answer to it (the window's, or a device's through the tab) still
    /// reaches Pi, but the taps already got its cancel, later taps don't get
    /// it, and that answer reaches no tap. Each dialog ends once for the
    /// taps, whichever of these comes first; what follows writes nothing to
    /// them. Nothing is ever waited for: `sink` is closed when it is full,
    /// and when the backend's output ends ([`Self::ended`]). The tab's own
    /// stream is not affected.
    pub fn tap(&self, sink: async_channel::Sender<Value>) {
        self.taps.lock().unwrap().join(sink);
    }

    /// Whether the backend's output has ended: no record comes any more.
    pub fn ended(&self) -> bool {
        self.taps.lock().unwrap().ended
    }

    /// The dialog `id`'s `timeout` passed unanswered: Pi resolved it as a
    /// cancel. Nothing is written; the taps get the cancel unless it already
    /// ended (see [`Self::tap`]), and later taps no longer get the dialog.
    pub fn expire_ui(&self, id: &str) {
        self.taps.lock().unwrap().unanswered(id);
    }

    /// Answer an `extension_ui_request` dialog. The taps get the answer
    /// unless the dialog already ended (see [`Self::tap`]).
    pub fn respond_ui(&self, id: &str, answer: UiAnswer) -> Result<()> {
        if let Some(engine) = &self.claude {
            let record = engine.decided(id, &answer);
            // The dialog ends for the taps even when Claude Code can't be
            // told: a later client is not handed a question nobody holds.
            {
                let mut taps = self.taps.lock().unwrap();
                if taps.close(id) && taps.listening() {
                    taps.publish(&ui_response(id, answer));
                }
            }
            return match record {
                Some(record) => self.write(&record),
                None => Ok(()),
            };
        }
        let record = ui_response(id, answer);
        self.write(&record)?;
        let mut taps = self.taps.lock().unwrap();
        if taps.close(id) && taps.listening() {
            taps.publish(&record);
        }
        Ok(())
    }

    fn write(&self, record: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(record)?;
        line.push(b'\n');
        let mut guard = self.stdin.lock().unwrap();
        let stdin = guard
            .as_mut()
            .ok_or_else(|| anyhow!("gentle-shell is shutting down"))?;
        stdin.write_all(&line)?;
        stdin.flush()?;
        Ok(())
    }

    /// Request an orderly shutdown and return at once. On Unix it sends
    /// SIGTERM: the launcher forwards it to Pi, whose handler stops the
    /// detached processes its agents started. Elsewhere it closes stdin.
    /// Once the backend exits, or after `grace`, whatever is left of it is
    /// killed (see [`kill_tree`]) and the child reaped. Only the first call
    /// acts.
    pub fn shutdown(&self, grace: Duration) {
        if self.stopping.swap(true, Ordering::AcqRel) {
            return;
        }
        // Taken now so nothing more is written.
        let stdin = self.stdin.lock().unwrap().take();
        // Dropped once the backend is stopped: what it left running ends.
        let tree = self.tree.lock().unwrap().take();
        let child = self.child.clone();
        // Under the lock nothing reaps the child, so its pid (and group id)
        // is still its own when signalled. One that already exited was just
        // reaped here; its pid may be reused, so nothing is signalled.
        let mut guard = child.lock().unwrap();
        if !matches!(guard.try_wait(), Ok(None)) {
            // It ended by itself: `tree` ends what it left running.
            return;
        }
        #[cfg(unix)]
        let term = signal("-TERM", &guard.id().to_string());
        // On stdin EOF Pi drops its signal handler and exits without stopping
        // its detached processes, so stdin stays open while SIGTERM does
        // that; it closes with the exit, or after `grace`. Without a signal,
        // EOF is the request.
        #[cfg(unix)]
        let stdin = stdin.filter(|_| term.is_some());
        #[cfg(not(unix))]
        let stdin: Option<ChildStdin> = {
            drop(stdin);
            None
        };
        drop(guard);
        let _ = std::thread::Builder::new()
            .name("pi-rpc-shutdown".into())
            .spawn(move || {
                #[cfg(unix)]
                if let Some(mut term) = term {
                    let _ = term.wait();
                }
                let deadline = Instant::now() + grace;
                while Instant::now() < deadline
                    && matches!(child.lock().unwrap().try_wait(), Ok(None))
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                drop(stdin);
                kill_tree(&mut child.lock().unwrap());
                // Its job holds something only on Windows.
                #[cfg_attr(not(windows), allow(clippy::drop_non_drop))]
                drop(tree);
            });
    }
}

impl Drop for PiProcess {
    fn drop(&mut self) {
        self.shutdown(Duration::from_secs(3));
    }
}

/// The answer to a dialog request.
#[derive(Debug, Clone)]
pub enum UiAnswer {
    Value(String),
    Confirmed(bool),
    Cancelled,
}

/// Every line of the backend's stderr until it closes. A line that isn't
/// UTF-8 is passed on with its bad bytes replaced: stopping there would close
/// the pipe, and the backend's next write to stderr would fail or kill it.
fn read_stderr(stderr: impl Read, tx: &async_channel::Sender<Incoming>) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let text = line.strip_suffix(b"\n").unwrap_or(&line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        let text = String::from_utf8_lossy(text).into_owned();
        if tx.send_blocking(Incoming::Stderr(text)).is_err() {
            return;
        }
    }
}

/// The `extension_ui_response` Pi reads for `answer` to the dialog `id`.
fn ui_response(id: &str, answer: UiAnswer) -> Value {
    match answer {
        UiAnswer::Value(value) => {
            json!({"type": "extension_ui_response", "id": id, "value": value})
        }
        UiAnswer::Confirmed(confirmed) => {
            json!({"type": "extension_ui_response", "id": id, "confirmed": confirmed})
        }
        UiAnswer::Cancelled => {
            json!({"type": "extension_ui_response", "id": id, "cancelled": true})
        }
    }
}

fn read_records(
    stdout: impl Read,
    pending: &Pending,
    traffic: &Traffic,
    taps: &Mutex<Taps>,
    tx: &async_channel::Sender<Incoming>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::with_capacity(4096);
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(n) => traffic.count(n),
        }
        let incoming = match parse_record(&line) {
            Ok(Record::Response(response)) => {
                let sender = response
                    .id
                    .as_ref()
                    .and_then(|id| pending.lock().unwrap().remove(id));
                let relayed = sender.is_none() && {
                    let mut taps = taps.lock().unwrap();
                    let relayed = response
                        .id
                        .as_ref()
                        .is_some_and(|id| taps.relayed.remove(id));
                    if relayed && let Some(record) = raw(&line) {
                        taps.publish(&record);
                    }
                    relayed
                };
                if let Some(sender) = sender {
                    let _ = sender.send_blocking(response);
                } else if !relayed && !response.success {
                    let error = response.error.unwrap_or_default();
                    let _ = tx.send_blocking(Incoming::Stderr(format!(
                        "{} failed: {error}",
                        response.command
                    )));
                }
                continue;
            }
            Ok(Record::Ui(request)) => {
                let mut taps = taps.lock().unwrap();
                let dialog = request.method.is_dialog();
                if (dialog || taps.listening())
                    && let Some(record) = raw(&line)
                {
                    if dialog {
                        taps.expire();
                        let expires = request
                            .timeout
                            .map(|ms| Instant::now() + Duration::from_millis(ms));
                        taps.open
                            .push((request.id.clone(), expires, record.clone()));
                    }
                    taps.publish(&record);
                }
                Incoming::Ui(request)
            }
            Ok(Record::Event(event)) => {
                let mut taps = taps.lock().unwrap();
                if taps.listening() {
                    taps.publish(&event);
                }
                // Taken as ending every open dialog, though one asked
                // without the run's abort signal still waits: a deliberate
                // approximation (see `PiProcess::tap`).
                if event["type"] == "agent_settled" && event["aborted"] == true {
                    let open: Vec<String> = taps.open.iter().map(|(id, _, _)| id.clone()).collect();
                    for id in open {
                        taps.unanswered(&id);
                    }
                }
                Incoming::Event(event)
            }
            Ok(Record::Empty) => continue,
            Err(error) => Incoming::Stderr(format!("unparseable RPC record: {error}")),
        };
        if tx.send_blocking(incoming).is_err() {
            return;
        }
    }
}

fn wait_child(child: &Mutex<Child>) -> Option<i32> {
    loop {
        match child.lock().unwrap().try_wait() {
            Ok(Some(status)) => return status.code(),
            Ok(None) => {}
            Err(_) => return None,
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Kill what is left of a backend (or any child started in its own process
/// group) and reap it: on Unix its whole process group (the launcher, Pi
/// and the tool processes still in it; a leader that exited moments ago
/// keeps its group id while members remain), on Windows its process tree
/// while it runs (an exited one's pid is not looked up). Then the child
/// itself, in case that failed.
pub fn kill_tree(child: &mut Child) {
    let pid = child.id().to_string();
    #[cfg(unix)]
    if let Some(mut kill) = signal("-KILL", &format!("-{pid}")) {
        let _ = kill.wait();
    }
    #[cfg(windows)]
    if matches!(child.try_wait(), Ok(None)) {
        let _ = crate::command("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Stop a child started in its own process group, letting it clean up: on
/// Unix its group is asked to stop (SIGTERM) and given up to `grace` for the
/// child to exit, then whatever is left is killed ([`kill_tree`]); on
/// Windows it is killed at once.
pub fn stop_tree(child: &mut Child, grace: Duration) {
    // One that already exited was just reaped: its pid may be reused, so
    // nothing is asked of it.
    #[cfg(unix)]
    if matches!(child.try_wait(), Ok(None))
        && let Some(mut term) = signal("-TERM", &format!("-{}", child.id()))
    {
        let _ = term.wait();
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(not(unix))]
    let _ = grace;
    kill_tree(child);
}

/// Start `kill <signal> -- <target>` (a negative target is a process
/// group); the caller reaps it. Spawned rather than waited so app quit
/// doesn't wait on it: it delivers the signal even after the app exits.
#[cfg(unix)]
fn signal(signal: &str, target: &str) -> Option<Child> {
    crate::command("kill")
        .args([signal, "--", target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stderr line that isn't UTF-8 (a tool printing in the console's code
    /// page) is passed on and the reading goes on: stopping would close the
    /// pipe, and the backend's next write to stderr would fail.
    #[test]
    fn a_stderr_line_that_is_not_utf8_does_not_end_the_reading() {
        let (tx, rx) = async_channel::unbounded();
        read_stderr(&b"bad \xff byte\r\nafter\n"[..], &tx);
        let lines: Vec<String> = std::iter::from_fn(|| match rx.try_recv() {
            Ok(Incoming::Stderr(line)) => Some(line),
            _ => None,
        })
        .collect();
        assert_eq!(lines, ["bad \u{FFFD} byte", "after"]);
    }

    /// A Claude Code permission prompt reaches the taps as the
    /// `extension_ui_request` Pi would write, with what Always remembers; a
    /// withdrawn one ends as a cancel, once; Claude Code's stderr never.
    #[test]
    fn claude_records_reach_the_taps_as_pi_records() {
        let mut taps = Taps::default();
        let (sink, tapped) = async_channel::bounded(16);
        taps.sinks.push(sink);
        let always = vec![Remembered {
            what: Remember::Rules(vec!["Bash(npm test:*)".into()]),
            place: RememberPlace::Local,
        }];
        let prompt = UiRequest {
            id: "p1".into(),
            timeout: None,
            method: UiMethod::Confirm {
                title: "Bash".into(),
                message: "npm test".into(),
                always: Some(always.clone()),
            },
        };
        taps.claude(&Incoming::Event(json!({"type": "agent_start"})));
        taps.claude(&Incoming::Ui(prompt));
        taps.claude(&Incoming::Stderr("noise".into()));
        taps.claude(&Incoming::UiWithdrawn("p1".into()));
        taps.claude(&Incoming::UiWithdrawn("p1".into()));
        let records: Vec<Value> = std::iter::from_fn(|| tapped.try_recv().ok()).collect();
        assert_eq!(records.len(), 3, "{records:?}");
        assert_eq!(records[0], json!({"type": "agent_start"}));
        let line = serde_json::to_vec(&records[1]).unwrap();
        let Ok(Record::Ui(request)) = parse_record(&line) else {
            panic!("not a dialog: {}", records[1]);
        };
        assert_eq!(request.id, "p1");
        assert!(
            matches!(request.method, UiMethod::Confirm { ref title, ref message, .. }
            if title == "Bash" && message == "npm test")
        );
        assert_eq!(claude_always(&records[1]), Some(always));
        assert_eq!(
            records[2],
            json!({"type": "extension_ui_response", "id": "p1", "cancelled": true})
        );
        assert!(taps.open.is_empty());
    }

    /// What is published while a relayed read's answer is pending waits
    /// behind it, and answers out of order still reach the taps in the
    /// order their reads were asked.
    #[test]
    fn records_wait_behind_a_pending_read_in_order() {
        let mut taps = Taps::default();
        let (sink, tapped) = async_channel::bounded(16);
        taps.sinks.push(sink);
        taps.publish(&json!({"n": 0}));
        taps.reserve("r1");
        taps.publish(&json!({"n": 1}));
        taps.reserve("r2");
        taps.publish(&json!({"n": 2}));
        taps.answer("r2", json!({"id": "r2"}));
        assert_eq!(tapped.len(), 1, "everything waits behind r1");
        taps.answer("r1", json!({"id": "r1"}));
        let records: Vec<Value> = std::iter::from_fn(|| tapped.try_recv().ok()).collect();
        assert_eq!(
            records,
            [
                json!({"n": 0}),
                json!({"id": "r1"}),
                json!({"n": 1}),
                json!({"id": "r2"}),
                json!({"n": 2}),
            ]
        );
        taps.publish(&json!({"n": 3}));
        assert_eq!(tapped.try_recv().unwrap(), json!({"n": 3}));
    }

    /// A tap made while a read is pending gets the open dialogs once and
    /// only what is published after it; a read that never answers leaves a
    /// failure in its place instead of holding everything back; the end
    /// gives out what is held and closes every sink.
    #[test]
    fn a_pending_read_neither_repeats_nor_holds_records_for_good() {
        let taps = Arc::new(Mutex::new(Taps::default()));
        let (first, one) = async_channel::bounded(16);
        taps.lock().unwrap().join(first);
        let dialog = UiRequest {
            id: "p1".into(),
            timeout: None,
            method: UiMethod::Confirm {
                title: "Bash".into(),
                message: "ls".into(),
                always: None,
            },
        };
        {
            let mut taps = taps.lock().unwrap();
            taps.reserve("r1");
            taps.claude(&Incoming::Ui(dialog));
        }
        let (second, two) = async_channel::bounded(16);
        taps.lock().unwrap().join(second);
        assert_eq!(two.try_recv().unwrap()["id"], "p1", "the open dialog, now");
        taps.lock().unwrap().publish(&json!({"n": 1}));
        let slot = Slot {
            taps: taps.clone(),
            id: "r1".into(),
            failed: Some(json!({"id": "r1", "success": false})),
        };
        drop(slot);
        let got: Vec<Value> = std::iter::from_fn(|| one.try_recv().ok()).collect();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0]["id"], "r1");
        assert_eq!(got[0]["success"], false);
        assert_eq!(got[1]["id"], "p1");
        assert_eq!(got[2], json!({"n": 1}));
        let later: Vec<Value> = std::iter::from_fn(|| two.try_recv().ok()).collect();
        assert_eq!(later, [json!({"n": 1})], "nothing from before its tap");
        {
            let mut taps = taps.lock().unwrap();
            taps.reserve("r2");
            taps.publish(&json!({"n": 2}));
            taps.finish();
        }
        assert_eq!(one.try_recv().unwrap(), json!({"n": 2}));
        assert!(one.is_closed() && two.is_closed());
    }

    /// A sink waiting behind a read still gets what comes after it when no
    /// other sink is left.
    #[test]
    fn a_waiting_sink_alone_still_gets_what_follows() {
        let mut taps = Taps::default();
        let (first, one) = async_channel::bounded(16);
        taps.join(first);
        taps.reserve("r1");
        let (second, two) = async_channel::bounded(16);
        taps.join(second);
        taps.reserve("r2");
        drop(one);
        taps.answer("r1", json!({"id": "r1"}));
        assert!(taps.sinks.is_empty() && taps.listening());
        taps.claude(&Incoming::Event(json!({"type": "tick"})));
        taps.answer("r2", json!({"id": "r2"}));
        let got: Vec<Value> = std::iter::from_fn(|| two.try_recv().ok()).collect();
        assert_eq!(got, [json!({"id": "r2"}), json!({"type": "tick"})]);
    }

    /// A tap that comes while a Claude Code dialog is open gets it first; an
    /// aborted run ends it.
    #[test]
    fn an_open_claude_dialog_reaches_a_later_tap_until_the_run_is_aborted() {
        let mut taps = Taps::default();
        let ask = UiRequest {
            id: "p2".into(),
            timeout: None,
            method: UiMethod::Select {
                title: "Pick".into(),
                options: vec!["a".into(), "b".into()],
            },
        };
        taps.claude(&Incoming::Ui(ask));
        assert_eq!(taps.open.len(), 1);
        assert_eq!(taps.open[0].2["options"], json!(["a", "b"]));
        assert!(taps.open[0].2.get(CLAUDE_ALWAYS).is_none());
        taps.claude(&Incoming::Event(
            json!({"type": "agent_settled", "aborted": true}),
        ));
        assert!(taps.open.is_empty());
    }

    /// A command relayed to Claude Code is answered by its engine, and the
    /// answer reaches the taps as Pi's `response` with the relay's id.
    #[test]
    fn a_command_relayed_to_claude_code_answers_on_the_taps() {
        let (program, args) = if cfg!(windows) {
            ("cmd", vec!["/C", "ping -n 30 127.0.0.1 >NUL"])
        } else {
            ("/bin/sh", vec!["-c", "sleep 30"])
        };
        let spec = LaunchSpec {
            program: program.into(),
            args: args.into_iter().map(String::from).collect(),
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: program.into(),
            bundled: None,
        };
        let (process, _incoming) = PiProcess::spawn_claude(&spec).unwrap();
        let (sink, tapped) = async_channel::bounded(16);
        process.tap(sink);
        let id = process.relay(json!({"type": "get_messages"})).unwrap();
        let answer = tapped.recv_blocking().unwrap();
        assert_eq!(answer["type"], "response");
        assert_eq!(answer["id"], json!(id));
        assert_eq!(answer["command"], "get_messages");
        assert_eq!(answer["success"], true);
        assert_eq!(answer["data"]["messages"], json!([]));
        assert!(!process.answering());
        // This one waits for Claude Code, which says nothing here.
        process.relay(json!({"type": "get_state"})).unwrap();
        assert!(process.answering());
        process.shutdown(Duration::ZERO);
    }

    /// A stand-in backend: `ask` raises dialog `q1` and an event,
    /// `ask_timed` dialog `q2` with a 50 ms timeout, `fail` also writes a
    /// failed response nobody asked for, `abort` writes the aborted run's
    /// `agent_settled`; every command but an
    /// `extension_ui_response` is answered with success.
    #[cfg(unix)]
    fn stand_in() -> (Arc<PiProcess>, async_channel::Receiver<Incoming>) {
        let script = r#"while IFS= read -r line; do
  case "$line" in *extension_ui_response*) continue ;; esac
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"ask"'*) printf '{"type":"extension_ui_request","id":"q1","method":"confirm","title":"Go?"}\n{"type":"tick"}\n' ;;
    *'"type":"ask_timed"'*) printf '{"type":"extension_ui_request","id":"q2","method":"confirm","title":"Go?","timeout":50}\n' ;;
    *'"type":"fail"'*) printf '{"type":"response","id":"nobody","command":"fail","success":false,"error":"no"}\n' ;;
    *'"type":"abort"'*) printf '{"type":"agent_settled","aborted":true}\n' ;;
  esac
  printf '{"type":"response","id":"%s","command":"x","success":true,"data":{}}\n' "$id"
done"#;
        let spec = LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        PiProcess::spawn(&spec).unwrap()
    }

    /// Without a tap, requests, events, dialogs and unowned failures reach
    /// the tab as they always did.
    #[cfg(unix)]
    #[test]
    fn without_a_tap_the_tab_gets_every_record_as_before() {
        let (process, rx) = stand_in();
        let asked = pollster::block_on(process.request(json!({"type": "ask"})));
        assert!(asked.unwrap().success);
        assert!(matches!(rx.recv_blocking(), Ok(Incoming::Ui(UiRequest { id, .. })) if id == "q1"));
        assert!(
            matches!(rx.recv_blocking(), Ok(Incoming::Event(event)) if event["type"] == "tick")
        );
        process.respond_ui("q1", UiAnswer::Confirmed(true)).unwrap();
        assert!(pollster::block_on(process.request(json!({"type": "fail"}))).is_ok());
        assert!(
            matches!(rx.recv_blocking(), Ok(Incoming::Stderr(line)) if line == "fail failed: no")
        );
        process.shutdown(Duration::ZERO);
    }

    /// A tap gets the open dialogs, then records in order with its relayed
    /// responses and the answers written; one that is full is closed while
    /// the tab's stream goes on.
    #[cfg(unix)]
    #[test]
    fn a_tap_copies_records_in_order_and_is_closed_when_full() {
        let (process, rx) = stand_in();
        pollster::block_on(process.request(json!({"type": "ask"}))).unwrap();
        let (sink, tapped) = async_channel::bounded(8);
        process.tap(sink);
        assert_eq!(tapped.recv_blocking().unwrap()["id"], "q1");
        let id = process.relay(json!({"type": "ask"})).unwrap();
        let types: Vec<Value> = (0..3).map(|_| tapped.recv_blocking().unwrap()).collect();
        assert_eq!(types[0]["method"], "confirm");
        assert_eq!(types[1]["type"], "tick");
        assert_eq!(
            (&types[2]["type"], &types[2]["id"]),
            (&json!("response"), &json!(id))
        );
        process.respond_ui("q1", UiAnswer::Cancelled).unwrap();
        assert_eq!(
            tapped.recv_blocking().unwrap(),
            json!({"type": "extension_ui_response", "id": "q1", "cancelled": true})
        );
        // Nobody reads the tap: it fills and is closed.
        for _ in 0..8 {
            pollster::block_on(process.request(json!({"type": "ask"}))).unwrap();
        }
        assert!(tapped.is_closed() && !process.ended());
        let tab: Vec<Incoming> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(tab.len(), 4 + 2 * 8, "the tab missed records");
        process.shutdown(Duration::ZERO);
    }

    /// Pi resolves a dialog whose run is aborted without writing anything
    /// for it; the aborted run's `agent_settled` is what the backend writes.
    /// The taps get each open dialog as cancelled, and a later tap no longer
    /// gets it.
    #[cfg(unix)]
    #[test]
    fn an_aborted_run_takes_its_open_dialogs_out_of_the_taps() {
        let (process, _rx) = stand_in();
        let (sink, tapped) = async_channel::bounded(16);
        process.tap(sink);
        pollster::block_on(process.request(json!({"type": "ask"}))).unwrap();
        assert_eq!(next(&tapped)["id"], "q1");
        assert_eq!(next(&tapped)["type"], "tick");
        pollster::block_on(process.request(json!({"type": "abort"}))).unwrap();
        assert_eq!(
            next(&tapped),
            json!({"type": "agent_settled", "aborted": true})
        );
        assert_eq!(
            next(&tapped),
            json!({"type": "extension_ui_response", "id": "q1", "cancelled": true})
        );
        let (later, late) = async_channel::bounded(16);
        process.tap(later);
        let id = process.relay(json!({"type": "noop"})).unwrap();
        assert_eq!(next(&late)["id"], id);
        process.shutdown(Duration::ZERO);
    }

    /// The next record a tap gets within 10 s, or `Null`.
    #[cfg(unix)]
    fn next(tapped: &async_channel::Receiver<Value>) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(record) = tapped.try_recv() {
                return record;
            }
            if Instant::now() > deadline {
                return Value::Null;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A dialog reaches the taps as resolved once, whichever of answer,
    /// expiry and abort comes first: what comes after it resolves nothing.
    #[cfg(unix)]
    #[test]
    fn each_dialog_reaches_the_taps_as_resolved_once() {
        let cancel =
            |id: &str| json!({"type": "extension_ui_response", "id": id, "cancelled": true});
        let (process, _rx) = stand_in();
        let (sink, tapped) = async_channel::bounded(16);
        process.tap(sink);
        // Aborted, then expired by the tab and answered from the window.
        pollster::block_on(process.request(json!({"type": "ask"}))).unwrap();
        assert_eq!(next(&tapped)["id"], "q1");
        assert_eq!(next(&tapped)["type"], "tick");
        pollster::block_on(process.request(json!({"type": "abort"}))).unwrap();
        assert_eq!(next(&tapped)["type"], "agent_settled");
        assert_eq!(next(&tapped), cancel("q1"));
        process.expire_ui("q1");
        process.respond_ui("q1", UiAnswer::Cancelled).unwrap();
        // Its timeout passed, noticed when another tap begins, then expired
        // by the tab.
        pollster::block_on(process.request(json!({"type": "ask_timed"}))).unwrap();
        assert_eq!(next(&tapped)["id"], "q2");
        std::thread::sleep(Duration::from_millis(100));
        let (later, _late) = async_channel::bounded(16);
        process.tap(later);
        assert_eq!(next(&tapped), cancel("q2"));
        process.expire_ui("q2");
        // Answered, then expired by the tab.
        pollster::block_on(process.request(json!({"type": "ask"}))).unwrap();
        assert_eq!(next(&tapped)["id"], "q1");
        assert_eq!(next(&tapped)["type"], "tick");
        process.respond_ui("q1", UiAnswer::Confirmed(true)).unwrap();
        assert_eq!(next(&tapped)["confirmed"], true);
        process.expire_ui("q1");
        let id = process.relay(json!({"type": "noop"})).unwrap();
        assert_eq!(next(&tapped)["id"], id, "a second resolution came first");
        process.shutdown(Duration::ZERO);
    }

    /// The first record's time is when the backend first wrote, not when
    /// it was spawned: a backend that only answers once spoken to has none
    /// until then.
    #[cfg(unix)]
    #[test]
    fn the_first_record_is_stamped_when_the_backend_first_writes() {
        let spec = LaunchSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"read -r line; echo '{"type":"agent_start"}'; exec cat > /dev/null"#.into(),
            ],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        let (process, _rx) = PiProcess::spawn(&spec).unwrap();
        assert_eq!(process.first_record(), None);
        let sent = Instant::now();
        drop(process.request(json!({"type": "get_state"})));
        let deadline = Instant::now() + Duration::from_secs(10);
        while process.first_record().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let first = process.first_record().expect("no record arrived");
        assert!(first >= sent);
        assert_eq!(process.traffic().0, 1);
        process.shutdown(Duration::from_secs(1));
    }
}
