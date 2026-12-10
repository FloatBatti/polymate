//! One Poly answer: two model calls, with no tools, on the engine of the
//! tab in front, as the composer's Refine runs it. Claude Code runs
//! `claude -p` with that folder's Claude profile; Gentle Shell runs in
//! print mode. Neither can read a file, run a command or change anything.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use gentle_core::poly::{self, Section, Turn};

/// How long one call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(180);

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
    /// It ran past [`CALL_TIMEOUT`] or could not start.
    NoAnswer,
    /// It ended badly, with what it said.
    Failed(String),
}

/// Poly's answer to `question`. Blocking: call off the UI thread.
pub fn answer(
    engine: &Engine,
    snapshot: &str,
    history: &[Turn],
    question: &str,
) -> Result<String, Failure> {
    let docs = sections();
    let toc = poly::table_of_contents(docs);
    let routed = call(
        engine,
        Step::Route,
        &poly::route_prompt(&toc, snapshot, history, question),
    )?;
    let picked = poly::parse_route(&routed, docs);
    let reply = call(
        engine,
        Step::Answer,
        &poly::answer_prompt(&picked, snapshot, history, question),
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

fn call(engine: &Engine, step: Step, request: &str) -> Result<String, Failure> {
    let mut command = match engine {
        Engine::Claude { cwd } => claude_command(cwd, step, request)?,
        Engine::Gentle { cwd, model } => gentle_command(cwd, model.as_deref(), request)?,
    };
    let errors = ErrorsFile::new();
    command.stderr(errors.stdio());
    let (ok, out) = pi_rpc::output_within(&mut command, CALL_TIMEOUT).ok_or(Failure::NoAnswer)?;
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

/// `claude -p` on the folder's Claude profile, as Refine runs it: no tools,
/// MCP servers, slash commands or saved session; Poly's system prompt; the
/// request on stdin.
fn claude_command(cwd: &Path, step: Step, request: &str) -> Result<std::process::Command, Failure> {
    let program = pi_rpc::claude::program().ok_or(Failure::Missing)?;
    let mut command = pi_rpc::command(program);
    command
        .args(claude_args(step))
        .current_dir(cwd)
        .env("PATH", pi_rpc::child_path())
        .envs(crate::features::claude_profile::for_folder_env(cwd))
        .stdin(stdin_of(request).ok_or(Failure::NoAnswer)?);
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
        "--system-prompt",
        poly::SYSTEM,
        // An empty list, closed by the next flag: no tools at all.
        "--tools",
        "",
        "--output-format",
        "text",
    ]
}

/// Gentle Shell in print mode with no tools, session or thinking; Poly's
/// instructions open the request (the system prompt is the Shell's), on
/// stdin.
fn gentle_command(
    cwd: &Path,
    model: Option<&str>,
    request: &str,
) -> Result<std::process::Command, Failure> {
    let spec = crate::features::backend::shell_spec(cwd).map_err(|_| Failure::Missing)?;
    let mut command = spec.print_command(gentle_args(model));
    let request = format!("{}\n\n{request}", poly::SYSTEM);
    command.stdin(stdin_of(&request).ok_or(Failure::NoAnswer)?);
    Ok(command)
}

fn gentle_args(model: Option<&str>) -> Vec<&str> {
    let mut args = vec!["--print", "--no-session", "--no-tools", "--thinking", "off"];
    if let Some(model) = model {
        args.extend(["--model", model]);
    }
    args
}

/// `text` as a child's stdin, through a file opened and removed at once, so
/// a long request never meets the command line's limits.
fn stdin_of(text: &str) -> Option<std::fs::File> {
    let path = temp_file("request");
    let written = std::fs::write(&path, text);
    let file = written.ok().and_then(|()| std::fs::File::open(&path).ok());
    // Removed while open; on Windows the handle keeps it readable.
    let _ = std::fs::remove_file(&path);
    file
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
                "--thinking",
                "off",
                "--model",
                "anthropic/x"
            ]
        );
        assert!(!gentle_args(None).contains(&"--model"));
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
