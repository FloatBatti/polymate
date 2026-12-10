//! One Poly answer: two model calls, with no tools, on the engine of the
//! tab in front, as the composer's Refine runs it. Claude Code runs
//! `claude -p` with that folder's Claude profile; Gentle Shell runs in
//! print mode. Neither can read a file, run a command or change anything.
//! Both run from a neutral folder ([`neutral_folder`]), never the tab's
//! project, with hooks, project settings and context files off, so nothing
//! of the user's runs and no project's instructions reach the answer. A
//! call ends when the user stops it ([`run`]).

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gentle_core::poly::{self, Section, Turn};

/// How long one call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(180);

/// How often a running call checks whether it was stopped or ended.
const POLL: Duration = Duration::from_millis(100);

/// After a call exits, how long to wait for its stdout to close: a process
/// it left in the background may hold the pipe open for good.
const DRAIN_GRACE: Duration = Duration::from_millis(200);

/// Claude Code's settings for Poly's calls, on top of the profile's: no
/// hook runs.
const CLAUDE_SETTINGS: &str = r#"{"disableAllHooks":true}"#;

/// The Claude Code models: a quick one picks the sections, a stronger one
/// answers.
const CLAUDE_ROUTE_MODEL: &str = "haiku";
const CLAUDE_ANSWER_MODEL: &str = "sonnet";

/// The engine Poly answers with: the tab in front's, else the one new tabs
/// open on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Engine {
    /// `cwd` picks the Claude profile.
    Claude { cwd: PathBuf },
    /// `model` is the tab's (`provider/id`), if it has one.
    Gentle { cwd: PathBuf, model: Option<String> },
}

/// The documentation Poly reads from, built into the app.
pub fn sections() -> &'static [Section] {
    static SECTIONS: OnceLock<Vec<Section>> = OnceLock::new();
    SECTIONS.get_or_init(|| {
        let mut all = poly::sections(
            "features",
            "Polymate features",
            include_str!("../../../../../docs/features.md"),
        );
        all.extend(poly::sections(
            "install",
            "Installing and updating Polymate",
            include_str!("../../../../../docs/install.md"),
        ));
        all.extend(poly::sections(
            "kit",
            "The kit (poly)",
            include_str!("../../../../../kit/README.md"),
        ));
        all
    })
}

/// Why an answer did not come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The engine is not installed or set up here.
    Missing,
    /// It ran past [`CALL_TIMEOUT`].
    NoAnswer,
    /// It could not start (or its request could not be written), with the
    /// error.
    NotStarted(String),
    /// The user stopped it.
    Stopped,
    /// It ended badly, with what it said.
    Failed(String),
}

/// Poly's answer to `question`; setting `cancel` stops it. Blocking: call
/// off the UI thread.
pub fn answer(
    engine: &Engine,
    snapshot: &str,
    history: &[Turn],
    question: &str,
    cancel: &AtomicBool,
) -> Result<String, Failure> {
    let docs = sections();
    let toc = poly::table_of_contents(docs);
    let routed = call(
        engine,
        Step::Route,
        &poly::route_prompt(&toc, snapshot, history, question),
        cancel,
    )?;
    if cancel.load(Ordering::SeqCst) {
        return Err(Failure::Stopped);
    }
    let picked = poly::parse_route(&routed, docs);
    let reply = call(
        engine,
        Step::Answer,
        &poly::answer_prompt(&picked, snapshot, history, question),
        cancel,
    )?;
    let reply = reply.trim();
    if reply.is_empty() {
        return Err(Failure::NoAnswer);
    }
    Ok(reply.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Route,
    Answer,
}

fn call(
    engine: &Engine,
    step: Step,
    request: &str,
    cancel: &AtomicBool,
) -> Result<String, Failure> {
    let mut command = match engine {
        Engine::Claude { cwd } => claude_command(cwd, step, request)?,
        Engine::Gentle { cwd, model } => gentle_command(cwd, model.as_deref(), request)?,
    };
    let errors = ErrorsFile::new();
    command.stderr(errors.stdio());
    let (ok, out) = run(&mut command, CALL_TIMEOUT, cancel)?;
    if ok {
        Ok(out)
    } else {
        let said = errors.read();
        let said = said
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or(out.lines().last().unwrap_or_default())
            .trim()
            .to_string();
        Err(Failure::Failed(said))
    }
}

/// `command` run with its stdout read, ended (with what it started) when
/// `cancel` is set or it runs past `timeout`: whether it succeeded and
/// what it printed. Stdout is read on a thread of its own, so a full pipe
/// never blocks it, and the child is checked every [`POLL`].
fn run(
    command: &mut Command,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<(bool, String), Failure> {
    // Its own process group, so a stop ends what it started too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| Failure::NotStarted(error.to_string()))?;
    // Ends with the app at the latest (Windows; elsewhere a no-op).
    pi_rpc::contain(&child);
    let Some(mut stdout) = child.stdout.take() else {
        pi_rpc::kill_tree(&mut child);
        return Err(Failure::NotStarted("no output pipe".into()));
    };
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let status = loop {
        while let Ok(chunk) = rx.try_recv() {
            out.extend_from_slice(&chunk);
        }
        if cancel.load(Ordering::SeqCst) {
            pi_rpc::kill_tree(&mut child);
            return Err(Failure::Stopped);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                pi_rpc::kill_tree(&mut child);
                return Err(Failure::NoAnswer);
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(error) => {
                pi_rpc::kill_tree(&mut child);
                return Err(Failure::Failed(error.to_string()));
            }
        }
    };
    let drained_by = Instant::now() + DRAIN_GRACE;
    // Until stdout closes (everything it printed is in) or the grace ends.
    while let Ok(chunk) = rx.recv_timeout(drained_by.saturating_duration_since(Instant::now())) {
        out.extend_from_slice(&chunk);
    }
    Ok((status.success(), String::from_utf8_lossy(&out).into_owned()))
}

/// The folder Poly's calls run in, outside any project: `poly` in the
/// app's data folder, else the app's neutral folder (Windows) or the home
/// folder.
fn neutral_folder() -> PathBuf {
    // The app's own data folder, private to the person (never a shared
    // temporary folder, where another account could leave a project's
    // settings or extensions).
    if let Some(dir) = crate::shared::data_dir::app().map(|dir| dir.join("poly"))
        && std::fs::create_dir_all(&dir).is_ok()
    {
        return dir;
    }
    #[cfg(windows)]
    if let Some(dir) = pi_rpc::neutral_dir() {
        return dir.to_path_buf();
    }
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

/// `claude -p` on the folder's Claude profile, as Refine runs it: no tools,
/// MCP servers, slash commands, hooks, project settings or saved session;
/// Poly's system prompt; the request on stdin. It runs from
/// [`neutral_folder`], not `cwd`: `cwd` only picks the profile it signs in
/// with.
fn claude_command(cwd: &Path, step: Step, request: &str) -> Result<Command, Failure> {
    let program = pi_rpc::claude::program().ok_or(Failure::Missing)?;
    let mut command = pi_rpc::command(program);
    command
        .args(claude_args(step))
        .current_dir(neutral_folder())
        .env("PATH", pi_rpc::child_path())
        .envs(crate::features::claude_profile::for_folder_env(cwd))
        .stdin(stdin_of(request)?);
    Ok(command)
}

fn claude_args(step: Step) -> Vec<&'static str> {
    vec![
        "-p",
        "--model",
        match step {
            Step::Route => CLAUDE_ROUTE_MODEL,
            Step::Answer => CLAUDE_ANSWER_MODEL,
        },
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
        // Only the profile's own settings, and no hook from them.
        "--setting-sources",
        "user",
        "--settings",
        CLAUDE_SETTINGS,
        "--system-prompt",
        poly::SYSTEM,
        // An empty list, closed by the next flag: no tools at all.
        "--tools",
        "",
        "--output-format",
        "text",
    ]
}

/// Gentle Shell in print mode with no tools, session, thinking,
/// extensions, skills or context files; Poly's instructions open the
/// request (the system prompt is the Shell's), on stdin.
///
/// It runs on the backend `cwd`'s tabs run on ([`for_tab`]), so a tab in a
/// WSL folder still asks that distro's Gentle Shell, but from a neutral
/// folder there, as [`home_shell_spec`] does: this computer's
/// [`neutral_folder`], or a backend's root, which every backend has. A
/// `current_dir` set on the built command would not reach a backend, which
/// takes its folder as an argument.
///
/// [`for_tab`]: crate::features::backend::for_tab
/// [`home_shell_spec`]: crate::features::backend::home_shell_spec
fn gentle_command(cwd: &Path, model: Option<&str>, request: &str) -> Result<Command, Failure> {
    use gentle_core::backend::Backend;
    let spec = match crate::features::backend::for_tab(cwd) {
        Backend::Local => pi_rpc::resolve_backend(&neutral_folder()),
        choice => crate::features::backend::launch_spec(&choice, Path::new("/"), &[], &[]),
    }
    .map_err(|_| Failure::Missing)?;
    let mut command = spec.print_command(gentle_args(model));
    let request = format!("{}\n\n{request}", poly::SYSTEM);
    command.stdin(stdin_of(&request)?);
    Ok(command)
}

fn gentle_args(model: Option<&str>) -> Vec<&str> {
    let mut args = vec![
        "--print",
        "--no-session",
        "--no-tools",
        // Extensions stay: a provider an extension adds may be the tab's
        // model. Run from the neutral folder, only the person's own load.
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

/// `text` as a child's stdin, through a file opened and removed at once, so
/// a long request never meets the command line's limits.
fn stdin_of(text: &str) -> Result<std::fs::File, Failure> {
    let path = temp_file("request");
    let file = std::fs::write(&path, text).and_then(|()| std::fs::File::open(&path));
    // Removed while open; on Windows the handle keeps it readable.
    let _ = std::fs::remove_file(&path);
    file.map_err(|error| Failure::NotStarted(error.to_string()))
}

fn temp_file(kind: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "polymate-poly-{kind}-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
    ))
}

/// A child's stderr, kept in a file of its own (only stdout is read while
/// it runs) and removed when dropped.
struct ErrorsFile(PathBuf);

impl ErrorsFile {
    fn new() -> Self {
        Self(temp_file("errors"))
    }

    fn stdio(&self) -> std::process::Stdio {
        std::fs::File::create(&self.0)
            .map(std::process::Stdio::from)
            .unwrap_or_else(|_| std::process::Stdio::null())
    }

    fn read(&self) -> String {
        std::fs::read_to_string(&self.0).unwrap_or_default()
    }
}

impl Drop for ErrorsFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Poly never gets a tool, in either engine: it can't read or change
    /// anything on its own.
    #[test]
    fn both_engines_run_without_tools() {
        for step in [Step::Route, Step::Answer] {
            let args = claude_args(step);
            let tools = args.iter().position(|a| *a == "--tools").unwrap();
            assert_eq!(args[tools + 1], "", "an empty tool list");
            for flag in [
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--no-session-persistence",
            ] {
                assert!(args.contains(&flag), "{flag}");
            }
            // No hook runs and only the profile's own settings load.
            let sources = args.iter().position(|a| *a == "--setting-sources").unwrap();
            assert_eq!(args[sources + 1], "user");
            let settings = args.iter().position(|a| *a == "--settings").unwrap();
            let settings: serde_json::Value = serde_json::from_str(args[settings + 1]).unwrap();
            assert_eq!(settings["disableAllHooks"], true);
            assert!(args.contains(&poly::SYSTEM));
        }
        assert!(claude_args(Step::Route).contains(&CLAUDE_ROUTE_MODEL));
        assert!(claude_args(Step::Answer).contains(&CLAUDE_ANSWER_MODEL));
        assert_eq!(
            gentle_args(Some("anthropic/x")),
            [
                "--print",
                "--no-session",
                "--no-tools",
                "--no-skills",
                "--no-context-files",
                "--thinking",
                "off",
                "--model",
                "anthropic/x"
            ]
        );
        assert!(!gentle_args(None).contains(&"--model"));
        assert!(neutral_folder().is_dir());
    }

    /// A slow command in its own shell, so stopping it must end the tree.
    fn slow_command() -> Command {
        if cfg!(windows) {
            let mut command = pi_rpc::command("cmd");
            command.args(["/c", "ping", "-n", "30", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        }
    }

    /// A stopped call ends at once, well before its timeout.
    #[test]
    fn a_set_cancel_flag_ends_a_running_call() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let setter = {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                cancel.store(true, Ordering::SeqCst);
            })
        };
        let started = Instant::now();
        let mut command = slow_command();
        command.stdin(Stdio::null()).stderr(Stdio::null());
        let result = run(&mut command, Duration::from_secs(60), &cancel);
        setter.join().unwrap();
        assert_eq!(result, Err(Failure::Stopped));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    /// A call past its timeout is ended and says no answer came.
    #[test]
    fn a_call_past_its_timeout_gets_no_answer() {
        let mut command = slow_command();
        command.stdin(Stdio::null()).stderr(Stdio::null());
        let started = Instant::now();
        let result = run(
            &mut command,
            Duration::from_millis(300),
            &AtomicBool::new(false),
        );
        assert_eq!(result, Err(Failure::NoAnswer));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A short command's output comes back; one that can't start says why.
    #[test]
    fn a_finished_call_returns_its_output_and_a_missing_program_did_not_start() {
        let mut command = if cfg!(windows) {
            let mut command = pi_rpc::command("cmd");
            command.args(["/c", "echo", "poly-ok"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "echo poly-ok"]);
            command
        };
        command.stdin(Stdio::null()).stderr(Stdio::null());
        let (ok, out) = run(&mut command, CALL_TIMEOUT, &AtomicBool::new(false)).unwrap();
        assert!(ok);
        assert_eq!(out.trim(), "poly-ok");
        let mut missing = Command::new("polymate-no-such-program-here");
        assert!(matches!(
            run(&mut missing, CALL_TIMEOUT, &AtomicBool::new(false)),
            Err(Failure::NotStarted(error)) if !error.is_empty()
        ));
    }

    /// The bundled documentation is there and splits into sections the
    /// router can name.
    #[test]
    fn the_bundled_docs_split_into_named_sections() {
        let all = sections();
        assert!(all.iter().any(|s| {
            s.title
                .contains("Kit — Claude Code and Gentle Shell set up together")
        }));
        assert!(all.iter().any(|s| s.id.starts_with("install:")));
        assert!(all.iter().any(|s| s.id.starts_with("kit:")));
        let ids: std::collections::HashSet<&str> = all.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids.len(), all.len(), "ids are unique");
    }
}
