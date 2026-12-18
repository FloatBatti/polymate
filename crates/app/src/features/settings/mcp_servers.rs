//! Configuration › Integrations › MCP servers: the servers Gentle Shell and
//! each Claude profile's Claude Code start, listed one per row (name and
//! what it runs; variables and headers by name only), added from a form
//! and removed after asking. Changes go through each engine's own command
//! (`gentle-shell mcp add|remove`, `claude mcp add|remove --scope user`
//! with the profile's folders), so each writes its own file; lists are read
//! from those files. One change runs at a time.
//!
//! **Bring from your Claude Code** lists the servers and skills of the
//! user's own Claude Code (`~/.claude.json`, `~/.claude/skills`) against the
//! chosen profile's and copies the ones picked over, as they are
//! (`gentle_core::claude_code::config_import`); the user's own files are
//! only read.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::shared::button::ActionButton;
use gentle_core::claude_code::config_import::{
    self, BringError, PlannedServer, PlannedSkill, Scope, State, Unreadable,
};
use gentle_core::mcp_servers::{self, Invalid, NewServer, Server, Transport};
use gpui_kit::assets::IconName;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section_described, setting, stacked};
use crate::features::backend;
use crate::features::claude_profile::{self, DEFAULT, Profile, store::Listed};
use crate::features::session::mcp::McpServer;
use crate::shared::{language, ui};

/// How long `gentle-shell` or `claude` may take to add or remove a server.
const DEADLINE: Duration = Duration::from_secs(120);

/// Which engine a list or a change is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Engine {
    Gentle,
    Claude,
}

/// The MCP servers page's state.
pub(super) struct McpUi {
    profiles: Vec<Listed>,
    /// The Claude profile shown, and the one the form adds to.
    profile: String,
    /// The Claude profile of the Claude Code tab Configuration was opened
    /// from, read on first opening the page (which then shows it); `None`
    /// from any other tab.
    tab_profile: Option<String>,
    /// The page was opened once: the tab's profile was chosen.
    seeded: bool,
    gentle: Option<Result<Vec<Server>, ReadError>>,
    claude: Option<Result<Vec<Server>, ReadError>>,
    /// The engine the form adds to.
    target: Engine,
    /// The form adds a URL (`true`) or a command.
    remote: bool,
    name: Entity<InputState>,
    command: Entity<InputState>,
    pairs: Entity<TextareaState>,
    /// The change running, in words, and its task.
    running: Option<(String, Task<()>)>,
    /// A removal asked for, waiting to be confirmed.
    removing: Option<(Engine, String)>,
    /// The last change's outcome: its text and whether it went well.
    note: Option<(String, bool)>,
    /// The card the running line and the last outcome show in.
    status_at: StatusAt,
    reading: Option<Task<()>>,
    /// What the user's own Claude Code has to bring into the profile, as
    /// read (`None` while it is read), and its reading.
    bring: Option<Bring>,
    bring_reading: Option<Task<()>>,
    /// The servers (by scope and name) and skills picked to bring.
    picked_servers: HashSet<(Scope, String)>,
    picked_skills: HashSet<String>,
}

/// Which card shows the running line and the last outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusAt {
    Add,
    Bring,
}

/// The user's own Claude Code's servers and skills, against the profile's;
/// each list read on its own, so one that can't be read leaves the other.
pub(super) struct Bring {
    servers: Result<Vec<PlannedServer>, Unreadable>,
    skills: Result<Vec<PlannedSkill>, Unreadable>,
}

impl Bring {
    fn is_empty(&self) -> bool {
        matches!((&self.servers, &self.skills), (Ok(servers), Ok(skills)) if servers.is_empty() && skills.is_empty())
    }
}

impl McpUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let input = |key: &'static str, window: &mut Window, cx: &mut Context<SettingsView>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(language::text(cx, key)))
        };
        let name = input("settings.mcp.name_placeholder", window, cx);
        let command = input("settings.mcp.command_placeholder", window, cx);
        let pairs = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder(language::text(cx, "settings.mcp.env_placeholder"))
        });
        Self {
            profiles: Vec::new(),
            profile: DEFAULT.to_string(),
            tab_profile: None,
            seeded: false,
            gentle: None,
            claude: None,
            target: Engine::Gentle,
            remote: false,
            name,
            command,
            pairs,
            running: None,
            removing: None,
            note: None,
            status_at: StatusAt::Add,
            reading: None,
            bring: None,
            bring_reading: None,
            picked_servers: HashSet::new(),
            picked_skills: HashSet::new(),
        }
    }

    /// The picked servers and skills that can be brought.
    fn picked(&self) -> (Vec<PlannedServer>, Vec<PlannedSkill>) {
        let Some(bring) = &self.bring else {
            return (Vec::new(), Vec::new());
        };
        let servers = bring
            .servers
            .iter()
            .flatten()
            .filter(|s| {
                s.state.selectable()
                    && self
                        .picked_servers
                        .contains(&(s.scope.clone(), s.name.clone()))
            })
            .cloned()
            .collect();
        let skills = bring
            .skills
            .iter()
            .flatten()
            .filter(|s| s.state.selectable() && self.picked_skills.contains(&s.name))
            .cloned()
            .collect();
        (servers, skills)
    }

    /// The fields' prompts in the interface language, after it changed.
    pub(super) fn refresh_placeholder(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let (command, pairs) = self.prompts();
        let name = language::text(cx, "settings.mcp.name_placeholder");
        let command = language::text(cx, command);
        let pairs = language::text(cx, pairs);
        self.name
            .update(cx, |state, cx| state.set_placeholder(name, window, cx));
        self.command
            .update(cx, |state, cx| state.set_placeholder(command, window, cx));
        self.pairs
            .update(cx, |state, cx| state.set_placeholder(pairs, window, cx));
    }

    /// The command (or URL) field's and the variables (or headers) field's
    /// prompts, for the kind of server the form adds.
    fn prompts(&self) -> (&'static str, &'static str) {
        if self.remote {
            (
                "settings.mcp.url_placeholder",
                "settings.mcp.headers_placeholder",
            )
        } else {
            (
                "settings.mcp.command_placeholder",
                "settings.mcp.env_placeholder",
            )
        }
    }
}

// ── Reading and changing (blocking: off the interface's thread) ──────────

/// Why a list of servers couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReadError {
    /// Gentle Shell can't be reached where agents run (its agent home
    /// unknown there).
    Unreachable,
    /// The file couldn't be read or parsed: why, as the system or the
    /// parser says it.
    Failed(String),
}

/// Gentle Shell's servers, from its agent home's `mcp.json` where agents
/// run (on this computer, or in the backend chosen for them).
fn read_gentle() -> Result<Vec<Server>, ReadError> {
    let text = match backend::saved() {
        gentle_core::backend::Backend::Local => {
            let file = pi_rpc::resolve_homes().agent.join("mcp.json");
            match std::fs::read_to_string(&file) {
                Ok(text) => Some(text),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(ReadError::Failed(format!("{}: {error}", file.display())));
                }
            }
        }
        choice => {
            let Some(home) = crate::features::setup::launcher_home() else {
                return Err(ReadError::Unreachable);
            };
            // No text back is taken as no file yet (Gentle Shell writes it
            // with its first server): no servers, as a missing file here.
            backend::read(&choice, &format!("{home}/mcp.json"))
        }
    };
    parse(text.as_deref())
}

/// The names of `saved` servers missing from a tab's `live` list, in
/// `saved`'s order; none while the tab has listed nothing yet (its Claude
/// Code has not said).
fn not_loaded(saved: &[Server], live: &[McpServer]) -> Vec<String> {
    if live.is_empty() {
        return Vec::new();
    }
    saved
        .iter()
        .filter(|server| !live.iter().any(|loaded| loaded.name == server.name))
        .map(|server| server.name.clone())
        .collect()
}

/// A Claude profile's servers, from `.claude.json` in its folder (what
/// `claude mcp add --scope user` writes there).
fn read_claude(profile: &Profile) -> Result<Vec<Server>, ReadError> {
    let file = claude_file(profile);
    match std::fs::read_to_string(&file) {
        Ok(text) => parse(Some(&text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(ReadError::Failed(format!("{}: {error}", file.display()))),
    }
}

/// A Claude profile's `.claude.json`.
fn claude_file(profile: &Profile) -> PathBuf {
    profile.claude_dir().join(".claude.json")
}

/// What the user's own Claude Code has to bring into `profile`: its
/// servers (`.claude.json`) and skill folders, each against the profile's.
/// Only reads.
fn read_bring(profile: &Profile) -> Bring {
    read_bring_from(
        claude_profile::import::source_claude_json().as_deref(),
        claude_profile::import::source_skills().as_deref(),
        profile,
    )
}

/// [`read_bring`] from the user's `.claude.json` and `skills` folder given.
fn read_bring_from(
    source_file: Option<&Path>,
    source_skills: Option<&Path>,
    profile: &Profile,
) -> Bring {
    let servers = match source_file {
        Some(file) => config_import::plan_server_files(file, &claude_file(profile)),
        None => Ok(Vec::new()),
    };
    let skills = match source_skills {
        Some(dir) => config_import::plan_skills(dir, &profile.claude_dir().join("skills")),
        None => Ok(Vec::new()),
    };
    Bring { servers, skills }
}

/// The words before why a list couldn't be read: the user's own Claude
/// Code's, or the profile's.
fn unreadable_key(unreadable: &Unreadable) -> &'static str {
    match unreadable {
        Unreadable::Source(..) => "settings.mcp.bring.unreadable",
        Unreadable::Profile(..) => "settings.mcp.bring.profile_unreadable",
    }
}

fn parse(text: Option<&str>) -> Result<Vec<Server>, ReadError> {
    let Some(text) = text.map(|t| t.trim_start_matches('\u{feff}')) else {
        return Ok(Vec::new());
    };
    serde_json::from_str(text)
        .map(|json| mcp_servers::parse_servers(&json))
        .map_err(|error| ReadError::Failed(error.to_string()))
}

/// Why a change failed.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Failure {
    /// The engine didn't start, or didn't finish within the deadline.
    NoAnswer,
    /// No `claude` program to run.
    NoClaude,
    /// Gentle Shell isn't installed, or can't start where agents run.
    NoShell,
    /// The Claude profile is gone.
    NoProfile,
    /// The engine's own last line, kept as it said it.
    Said(String),
    /// It failed and printed nothing.
    Silent,
    /// The profile's own server `name` was removed to replace it, the new
    /// one couldn't be added (`add`) and the profile's own couldn't be put
    /// back (`restore`).
    NotRestored {
        name: String,
        add: Box<Failure>,
        restore: Box<Failure>,
    },
}

/// The text a failure shows after "It didn't work:"; `None` for the
/// engine's own words.
fn failure_key(failure: &Failure) -> Option<&'static str> {
    match failure {
        Failure::NoAnswer => Some("settings.mcp.no_answer"),
        Failure::NoClaude => Some("settings.mcp.no_claude"),
        Failure::NoShell => Some("settings.mcp.no_shell"),
        Failure::NoProfile => Some("settings.plugins.no_profile"),
        Failure::Silent => Some("settings.mcp.silent"),
        Failure::NotRestored { .. } => Some("settings.mcp.bring.not_restored"),
        Failure::Said(_) => None,
    }
}

fn failure_reason(failure: Failure, cx: &App) -> String {
    match failure {
        Failure::Said(line) => line,
        Failure::NotRestored { name, add, restore } => {
            language::text(cx, "settings.mcp.bring.not_restored")
                .replace("{name}", &name)
                .replace("{error}", &failure_reason(*add, cx))
                .replace("{restore}", &failure_reason(*restore, cx))
        }
        other => failure_key(&other)
            .map(|key| language::text(cx, key))
            .unwrap_or_default(),
    }
}

/// `command` within the deadline: `Ok` when it exits well, else the last
/// line it printed (stderr first) as the reason.
fn run(mut command: std::process::Command) -> Result<(), Failure> {
    static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // Its reason for failing goes to stderr: kept in a file of its own, as
    // only stdout is read while it runs.
    let errors = std::env::temp_dir().join(format!(
        "polymate-mcp-{}-{}.txt",
        std::process::id(),
        RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let stderr = std::fs::File::create(&errors)
        .map(std::process::Stdio::from)
        .unwrap_or_else(|_| std::process::Stdio::null());
    command.stdin(std::process::Stdio::null()).stderr(stderr);
    let answer = pi_rpc::output_within(&mut command, DEADLINE);
    let stderr = std::fs::read_to_string(&errors).unwrap_or_default();
    let _ = std::fs::remove_file(&errors);
    let (ok, stdout) = answer.ok_or(Failure::NoAnswer)?;
    if ok {
        return Ok(());
    }
    let last = |text: &str| {
        text.lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_string)
    };
    Err(last(&stderr)
        .or_else(|| last(&stdout))
        .map_or(Failure::Silent, Failure::Said))
}

/// `gentle-shell` with `args`, where agents run.
fn run_gentle(args: &[String]) -> Result<(), Failure> {
    let spec = backend::home_shell_spec().map_err(|_| Failure::NoShell)?;
    run(spec.launcher_command(args))
}

/// Whether `program` only starts through cmd.exe on Windows: a batch file
/// (`.cmd`, `.bat`), or a bare name whose first match on `PATH` (in
/// `PATHEXT` order) is one, or that isn't found (`npx`, `npm`… usually are).
fn needs_cmd(program: &str) -> bool {
    // The PATH the engines get ([`run_claude`]), not only this process's.
    let path = pi_rpc::child_path();
    needs_cmd_in(
        program,
        Some(path.as_os_str()),
        std::env::var_os("PATHEXT").as_deref(),
    )
}

/// [`needs_cmd`] with the `PATH` and `PATHEXT` values given.
fn needs_cmd_in(
    program: &str,
    path: Option<&std::ffi::OsStr>,
    pathext: Option<&std::ffi::OsStr>,
) -> bool {
    let batch = |ext: &str| {
        let ext = ext.trim_start_matches('.');
        ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")
    };
    // A program with an extension: only a batch file needs cmd.exe (a
    // `.ps1` can't start directly either, but `cmd /c` doesn't help it).
    let file_name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    if let Some((_, ext)) = file_name.rsplit_once('.') {
        return batch(ext);
    }
    let pathext = pathext
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
    let bases: Vec<std::path::PathBuf> = if program.contains(['/', '\\']) {
        vec![program.into()]
    } else {
        path.map(|path| {
            std::env::split_paths(path)
                .map(|dir| dir.join(program))
                .collect()
        })
        .unwrap_or_default()
    };
    for base in bases {
        for ext in pathext.split(';').filter(|ext| !ext.is_empty()) {
            // PATHEXT is upper case and Windows ignores case; a file system
            // that doesn't (the tests on Linux and macOS) has `node.exe`.
            for ext in [ext.to_string(), ext.to_ascii_lowercase()] {
                let mut file = base.clone().into_os_string();
                file.push(&ext);
                if std::path::Path::new(&file).is_file() {
                    return batch(&ext);
                }
            }
        }
    }
    // Not found: kept through `cmd /c`, as `npx` and the like need.
    true
}

/// `claude` with `args`, with `profile`'s folders, in the profile's own
/// folder (a project's `.mcp.json` is never read as the profile's).
fn run_claude(profile: &Profile, args: &[String]) -> Result<(), Failure> {
    run_claude_in(profile, &profile.claude_dir(), args)
}

/// [`run_claude`] in `dir` (a project folder, for `--scope local`).
fn run_claude_in(profile: &Profile, dir: &Path, args: &[String]) -> Result<(), Failure> {
    let program = pi_rpc::claude::program().ok_or(Failure::NoClaude)?;
    let env = profile.env();
    let mut claude = pi_rpc::command(program);
    claude
        .current_dir(dir)
        .args(args)
        .env("PATH", pi_rpc::child_path())
        .envs(env);
    run(claude)
}

/// What a change does, for the running line and the outcome.
#[derive(Clone)]
enum Change {
    Add(mcp_servers::Checked),
    Remove(String),
}

impl Change {
    fn name(&self) -> &str {
        match self {
            Change::Add(server) => &server.name,
            Change::Remove(name) => name,
        }
    }
}

/// Whether a command added on Windows (`windows`) starts through `cmd /c`:
/// only a batch file needs it, and a real program could be misread by it.
fn through_cmd(server: &mcp_servers::Checked, windows: bool) -> bool {
    windows
        && !server.remote
        && server
            .words
            .first()
            .is_some_and(|program| needs_cmd(program))
}

fn apply(engine: Engine, profile: Option<&Profile>, change: &Change) -> Result<(), Failure> {
    match (engine, change) {
        (Engine::Gentle, Change::Add(server)) => {
            run_gentle(&mcp_servers::gentle_add_args(
                server,
                // Only where Gentle Shell runs on Windows itself, not in WSL
                // or on another machine.
                through_cmd(
                    server,
                    cfg!(windows) && backend::saved() == gentle_core::backend::Backend::Local,
                ),
            ))
        }
        (Engine::Gentle, Change::Remove(name)) => {
            run_gentle(&mcp_servers::gentle_remove_args(name))
        }
        (Engine::Claude, change) => {
            let profile = profile.ok_or(Failure::NoProfile)?;
            let args = match change {
                Change::Add(server) => {
                    mcp_servers::claude_add_args(server, through_cmd(server, cfg!(windows)))
                }
                Change::Remove(name) => mcp_servers::claude_remove_args(name),
            };
            run_claude(profile, &args)
        }
    }
}

/// What bringing from the user's Claude Code did.
#[derive(Debug, Default, PartialEq, Eq)]
struct Brought {
    copied: usize,
    failed: usize,
    /// The first failure: what it was for, and why.
    error: Option<(String, Failure)>,
}

impl Brought {
    fn tally(&mut self, name: &str, outcome: Result<(), Failure>) {
        match outcome {
            Ok(()) => self.copied += 1,
            Err(failure) => {
                self.failed += 1;
                self.error
                    .get_or_insert_with(|| (name.to_string(), failure));
            }
        }
    }
}

/// Bring `servers` and `skills` into `profile`, a different one replacing
/// the profile's (they were picked so). Servers go through `claude mcp`
/// with the profile's folders, a local one in its project folder; skills
/// are copied as folders. Blocking: call off the UI thread.
fn bring(profile: &Profile, servers: &[PlannedServer], skills: &[PlannedSkill]) -> Brought {
    bring_with(profile, servers, skills, |dir, args| {
        run_claude_in(profile, dir, args)
    })
}

/// [`bring`] with `claude` run by `run`, in the folder given (tests record
/// it).
fn bring_with(
    profile: &Profile,
    servers: &[PlannedServer],
    skills: &[PlannedSkill],
    mut run: impl FnMut(&Path, &[String]) -> Result<(), Failure>,
) -> Brought {
    let mut brought = Brought::default();
    for server in servers {
        let dir = server
            .scope
            .folder()
            .map_or_else(|| profile.claude_dir(), PathBuf::from);
        // A different one was picked to replace the profile's: if its add
        // fails, the profile's own is put back.
        let outcome = config_import::bring_server(server, server.state == State::Differs, |step| {
            run(&dir, &step.args)
        })
        .map(drop)
        .map_err(|error| match error {
            BringError::Failed(failure) => failure,
            BringError::NotRestored { name, add, restore } => Failure::NotRestored {
                name,
                add: Box::new(add),
                restore: Box::new(restore),
            },
        });
        brought.tally(&server.name, outcome);
    }
    for skill in skills {
        let outcome = config_import::copy_skill(skill, skill.state == State::Differs)
            .map(drop)
            .map_err(|error| Failure::Said(error.to_string()));
        brought.tally(&skill.name, outcome);
    }
    brought
}

/// What bringing did, in the interface's language.
fn brought_text(brought: Brought, cx: &App) -> String {
    let mut parts = Vec::new();
    if brought.copied > 0 || brought.failed == 0 {
        parts.push(
            language::text(cx, "settings.mcp.bring.done")
                .replace("{copied}", &brought.copied.to_string()),
        );
    }
    if let Some((name, failure)) = brought.error {
        parts.push(
            language::text(cx, "settings.mcp.bring.failed")
                .replace("{failed}", &brought.failed.to_string())
                .replace(
                    "{error}",
                    &format!("{name}: {}", failure_reason(failure, cx)),
                ),
        );
    }
    parts.join(" ")
}

// ── The page ──────────────────────────────────────────────────────────────

impl SettingsView {
    /// Opening the page lists the profiles and reads both engines' servers.
    pub(super) fn mcp_opened(&mut self, cx: &mut Context<Self>) {
        self.mcp.profiles = claude_profile::profiles_dir()
            .map(|profiles| claude_profile::store::list(&profiles))
            .unwrap_or_default();
        if !self.mcp.seeded {
            self.mcp.seeded = true;
            let claude_tab = self
                .session
                .as_ref()
                .is_some_and(|session| session.read(cx).claude());
            self.mcp.tab_profile = claude_tab
                .then(|| claude_profile::for_folder(&self.cwd))
                .flatten()
                .map(|profile| profile.id().to_string());
            if let Some(id) = &self.mcp.tab_profile {
                self.mcp.profile = id.clone();
            }
        }
        if !self
            .mcp
            .profiles
            .iter()
            .any(|profile| profile.id == self.mcp.profile)
        {
            self.mcp.profile = DEFAULT.to_string();
            self.mcp.removing = None;
        }
        self.read_mcp(cx);
        // The live card: the tab's Claude Code is asked again, since the
        // list it gave on starting predates its first message.
        if let Some(session) = self.session.clone() {
            session.update(cx, |session, cx| session.refresh_mcp_servers(cx));
        }
    }

    /// The servers of the tab's profile that its Claude Code did not list
    /// (`live`): added after the tab started, so only a new tab loads them.
    /// Empty while another profile is shown, or before its list is read.
    pub(super) fn claude_mcp_not_loaded(&self, live: &[McpServer]) -> Vec<String> {
        match (&self.mcp.tab_profile, &self.mcp.claude) {
            (Some(tab), Some(Ok(saved))) if *tab == self.mcp.profile => not_loaded(saved, live),
            _ => Vec::new(),
        }
    }

    fn read_mcp(&mut self, cx: &mut Context<Self>) {
        self.read_bring(cx);
        let profile = claude_profile::engine_profile(&self.mcp.profile);
        let id = self.mcp.profile.clone();
        self.mcp.reading = Some(cx.spawn(async move |this, cx| {
            let (gentle, claude) = cx
                .background_executor()
                .spawn(async move {
                    let claude = match &profile {
                        Some(profile) => read_claude(profile),
                        None => Ok(Vec::new()),
                    };
                    (read_gentle(), claude)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.mcp.gentle = Some(gentle);
                // A profile chosen meanwhile reads its own.
                if this.mcp.profile == id {
                    this.mcp.claude = Some(claude);
                }
                this.mcp.reading = None;
                cx.notify();
            });
        }));
    }

    /// Read what the user's own Claude Code has to bring into the chosen
    /// profile, off the UI thread; new rows come picked.
    fn read_bring(&mut self, cx: &mut Context<Self>) {
        let profile = claude_profile::engine_profile(&self.mcp.profile);
        let id = self.mcp.profile.clone();
        self.mcp.bring_reading = Some(cx.spawn(async move |this, cx| {
            let plan = cx
                .background_executor()
                .spawn(async move {
                    match &profile {
                        Some(profile) => read_bring(profile),
                        None => Bring {
                            servers: Ok(Vec::new()),
                            skills: Ok(Vec::new()),
                        },
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // A profile chosen meanwhile reads its own.
                if this.mcp.profile != id {
                    return;
                }
                this.mcp.picked_servers = plan
                    .servers
                    .iter()
                    .flatten()
                    .filter(|s| s.state.picked_first())
                    .map(|s| (s.scope.clone(), s.name.clone()))
                    .collect();
                this.mcp.picked_skills = plan
                    .skills
                    .iter()
                    .flatten()
                    .filter(|s| s.state.picked_first())
                    .map(|s| s.name.clone())
                    .collect();
                this.mcp.bring = Some(plan);
                this.mcp.bring_reading = None;
                cx.notify();
            });
        }));
    }

    /// Bring the picked servers and skills into the chosen profile, off the
    /// UI thread, then read everything again.
    fn start_bring(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.running.is_some() {
            return;
        }
        let (servers, skills) = self.mcp.picked();
        if servers.is_empty() && skills.is_empty() {
            return;
        }
        self.mcp.status_at = StatusAt::Bring;
        self.mcp.removing = None;
        let Some(profile) = claude_profile::engine_profile(&self.mcp.profile) else {
            self.mcp.note = Some((language::text(cx, "settings.plugins.no_profile"), false));
            cx.notify();
            return;
        };
        self.mcp.note = None;
        let words = language::text(cx, "settings.mcp.bring.running");
        let task = cx.spawn_in(window, async move |this, cx| {
            let brought = cx
                .background_executor()
                .spawn(async move { bring(&profile, &servers, &skills) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.mcp.running = None;
                let ok = brought.failed == 0;
                this.mcp.note = Some((brought_text(brought, cx), ok));
                // The plan is out of date: nothing can be brought again
                // from it while both sides are read again.
                this.mcp.bring = None;
                this.mcp.picked_servers.clear();
                this.mcp.picked_skills.clear();
                this.read_mcp(cx);
                cx.notify();
            });
        });
        self.mcp.running = Some((words, task));
        cx.notify();
    }

    fn choose_mcp_profile(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(profile) = self.mcp.profiles.get(index) else {
            return;
        };
        if profile.id == self.mcp.profile || self.mcp.running.is_some() {
            return;
        }
        self.mcp.profile = profile.id.clone();
        self.mcp.claude = None;
        self.mcp.bring = None;
        self.mcp.removing = None;
        self.mcp.note = None;
        self.read_mcp(cx);
    }

    fn set_mcp_remote(&mut self, remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.remote != remote {
            self.mcp.remote = remote;
            self.mcp.refresh_placeholder(window, cx);
            cx.notify();
        }
    }

    /// Add what the form holds to the engine it targets, once checked.
    fn add_mcp_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp.running.is_some() {
            return;
        }
        let pairs = self.mcp.pairs.read(cx).value().to_string();
        let form = NewServer {
            name: self.mcp.name.read(cx).value().to_string(),
            remote: self.mcp.remote,
            target: self.mcp.command.read(cx).value().to_string(),
            env: if self.mcp.remote {
                String::new()
            } else {
                pairs.clone()
            },
            headers: if self.mcp.remote {
                pairs
            } else {
                String::new()
            },
        };
        self.mcp.status_at = StatusAt::Add;
        match form.check() {
            Err(invalid) => {
                self.mcp.note = Some((language::text(cx, invalid_key(invalid)), false));
                cx.notify();
            }
            Ok(server) => {
                // `claude mcp add` refuses a name it has: said before running
                // it. Gentle Shell replaces a server of the same name.
                let taken = self.mcp.target == Engine::Claude
                    && matches!(
                        &self.mcp.claude,
                        Some(Ok(servers)) if servers.iter().any(|s| s.name == server.name)
                    );
                if taken {
                    let text =
                        language::text(cx, "settings.mcp.exists").replace("{name}", &server.name);
                    self.mcp.note = Some((text, false));
                    cx.notify();
                    return;
                }
                self.start_mcp_change(self.mcp.target, Change::Add(server), window, cx);
            }
        }
    }

    /// Run `change` on `engine`, unless another one is running. An add that
    /// went well empties the form; one that failed keeps what was typed.
    fn start_mcp_change(
        &mut self,
        engine: Engine,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mcp.running.is_some() {
            return;
        }
        let profile = claude_profile::engine_profile(&self.mcp.profile);
        if engine == Engine::Claude && profile.is_none() {
            self.mcp.status_at = StatusAt::Add;
            self.mcp.note = Some((language::text(cx, "settings.plugins.no_profile"), false));
            cx.notify();
            return;
        }
        let adding = matches!(change, Change::Add(_));
        self.mcp.status_at = StatusAt::Add;
        self.mcp.removing = None;
        self.mcp.note = None;
        let (doing, done) = match change {
            Change::Add(_) => ("settings.mcp.adding", "settings.mcp.added"),
            Change::Remove(_) => ("settings.mcp.removing", "settings.mcp.removed"),
        };
        let name = change.name().to_string();
        let words = format!("{} {name}", language::text(cx, doing));
        let task = cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { apply(engine, profile.as_ref(), &change) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.mcp.running = None;
                if adding && outcome.is_ok() {
                    for field in [&this.mcp.name, &this.mcp.command] {
                        field.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    this.mcp
                        .pairs
                        .update(cx, |state, cx| state.set_value("", window, cx));
                }
                this.mcp.note = Some(match outcome {
                    Ok(()) => (format!("{} {name}", language::text(cx, done)), true),
                    Err(failure) => (
                        format!(
                            "{} {}",
                            language::text(cx, "settings.mcp.failed"),
                            failure_reason(failure, cx)
                        ),
                        false,
                    ),
                });
                // It may have done part of its work before failing.
                this.read_mcp(cx);
                cx.notify();
            });
        });
        self.mcp.running = Some((words, task));
        cx.notify();
    }

    pub(super) fn mcp_servers_page(&self, cx: &mut Context<Self>) -> Div {
        let ui_state = &self.mcp;
        let busy = ui_state.running.is_some();
        let default_name = language::text(cx, "settings.profiles.default_name");
        let names: Vec<String> = ui_state
            .profiles
            .iter()
            .map(|profile| profile.label(&default_name))
            .collect();
        let chosen = ui_state
            .profiles
            .iter()
            .position(|profile| profile.id == ui_state.profile);
        let profile_name = chosen
            .and_then(|index| names.get(index).cloned())
            .unwrap_or(default_name);

        let removing = ui_state.removing.clone();
        let gentle = server_list(
            "mcp-gentle",
            Engine::Gentle,
            &ui_state.gentle,
            removing.as_ref(),
            busy,
            cx,
            section_described(
                IconName::Terminal,
                language::text(cx, "settings.mcp.gentle_title"),
                language::text(cx, "settings.mcp.gentle_description"),
            ),
        );
        let claude = server_list(
            "mcp-claude",
            Engine::Claude,
            &ui_state.claude,
            removing.as_ref(),
            busy,
            cx,
            section_described(
                IconName::Bot,
                format!(
                    "{} · {profile_name}",
                    language::text(cx, "settings.mcp.claude_saved_title")
                ),
                language::text(cx, "settings.mcp.claude_description"),
            )
            .when(names.len() > 1, |d| {
                d.child(setting(
                    language::text(cx, "settings.plugins.profile"),
                    None,
                    ui::segmented(
                        "mcp-claude-profile",
                        &names,
                        chosen,
                        cx.listener(|this, index: &usize, _, cx| {
                            this.choose_mcp_profile(*index, cx)
                        }),
                    ),
                ))
            }),
        );
        v_flex()
            .gap_3()
            .child(gentle)
            .child(claude)
            .child(self.mcp_bring_card(&profile_name, busy, cx))
            .child(self.mcp_add_form(&profile_name, busy, cx))
    }

    /// The running line and the last outcome, when they belong to `here`.
    fn mcp_status(&self, here: StatusAt) -> Div {
        let ui_state = &self.mcp;
        let shown = ui_state.status_at == here;
        div()
            .when_some(
                ui_state.running.as_ref().filter(|_| shown),
                |d, (words, _)| {
                    d.child(
                        h_flex()
                            .pt_2()
                            .gap_2()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(Spinner::new().xsmall().color(ui::accent()))
                            .child(format!("{words}…")),
                    )
                },
            )
            .when_some(ui_state.note.clone().filter(|_| shown), |d, (text, ok)| {
                d.child(
                    div()
                        .pt_2()
                        .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
                )
            })
    }

    /// **Bring from your Claude Code**: the user's own servers and skills,
    /// each against the chosen profile's, to pick and copy over.
    fn mcp_bring_card(&self, profile_name: &str, busy: bool, cx: &mut Context<Self>) -> Div {
        let head = section_described(
            IconName::FolderInput,
            format!(
                "{} · {profile_name}",
                language::text(cx, "settings.mcp.bring.title")
            ),
            language::text(cx, "settings.mcp.bring.description"),
        );
        let Some(plan) = &self.mcp.bring else {
            return head
                .child(
                    h_flex()
                        .py_3()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Spinner::new().xsmall().color(ui::muted()))
                        .child(language::text(cx, "settings.mcp.bring.reading")),
                )
                .child(self.mcp_status(StatusAt::Bring));
        };
        if plan.is_empty() {
            return head
                .child(
                    div()
                        .py_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "settings.mcp.bring.empty")),
                )
                .child(self.mcp_status(StatusAt::Bring));
        }
        let global = language::text(cx, "settings.mcp.bring.global");
        let mut servers = v_flex();
        for (index, server) in plan.servers.iter().flatten().enumerate() {
            let scope = server.scope.folder().unwrap_or(&global).to_string();
            let key = (server.scope.clone(), server.name.clone());
            let picked = self.mcp.picked_servers.contains(&key);
            let control = bring_control(
                ("mcp-bring-server", index),
                server.state,
                picked,
                busy,
                cx,
                move |this, checked| {
                    if checked {
                        this.mcp.picked_servers.insert(key.clone());
                    } else {
                        this.mcp.picked_servers.remove(&key);
                    }
                },
            );
            servers = servers.child(setting(
                server.name.clone(),
                Some(format!("{scope} · {}", describe(&server.shown, cx)).into()),
                control,
            ));
        }
        let mut skills = v_flex();
        for (index, skill) in plan.skills.iter().flatten().enumerate() {
            let name = skill.name.clone();
            let picked = self.mcp.picked_skills.contains(&name);
            let control = bring_control(
                ("mcp-bring-skill", index),
                skill.state,
                picked,
                busy,
                cx,
                move |this, checked| {
                    if checked {
                        this.mcp.picked_skills.insert(name.clone());
                    } else {
                        this.mcp.picked_skills.remove(&name);
                    }
                },
            );
            skills = skills.child(setting(skill.name.clone(), None, control));
        }
        // A list's rows, "None." when it has none, or why it couldn't be
        // read (the other list still shows).
        let list = |title: &'static str,
                    rows: Div,
                    read: Result<bool, &Unreadable>,
                    cx: &mut Context<Self>| {
            v_flex()
                .pt_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::muted())
                        .child(language::text(cx, title)),
                )
                .child(match read {
                    Err(unreadable) => div().py_2().child(note(
                        Tone::Danger,
                        format!(
                            "{} {unreadable}",
                            language::text(cx, unreadable_key(unreadable))
                        ),
                    )),
                    Ok(true) => div()
                        .py_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "settings.mcp.bring.none")),
                    Ok(false) => rows,
                })
        };
        let none_picked = {
            let (servers, skills) = self.mcp.picked();
            servers.is_empty() && skills.is_empty()
        };
        head.child(list(
            "settings.mcp.bring.servers",
            servers,
            plan.servers.as_ref().map(Vec::is_empty),
            cx,
        ))
        .child(list(
            "settings.mcp.bring.skills",
            skills,
            plan.skills.as_ref().map(Vec::is_empty),
            cx,
        ))
        .child(
            h_flex().pt_3().child(
                ActionButton::new("mcp-bring")
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Download))
                    .label(language::text(cx, "settings.mcp.bring.button"))
                    .disabled(busy || none_picked)
                    .on_click(cx.listener(|this, _, window, cx| this.start_bring(window, cx))),
            ),
        )
        .child(self.mcp_status(StatusAt::Bring))
        .child(div().pt_2().child(note(
            Tone::Info,
            language::text(cx, "settings.mcp.bring.applies"),
        )))
    }

    fn mcp_add_form(&self, profile_name: &str, busy: bool, cx: &mut Context<Self>) -> Div {
        let ui_state = &self.mcp;
        let targets = [
            language::text(cx, "settings.mcp.gentle_title"),
            format!(
                "{} · {profile_name}",
                language::text(cx, "settings.mcp.claude_title")
            ),
        ];
        let kinds = [
            language::text(cx, "settings.mcp.kind_command"),
            language::text(cx, "settings.mcp.kind_url"),
        ];
        let (command_key, command_hint, pairs_key, pairs_hint) = if ui_state.remote {
            (
                "settings.mcp.url",
                "settings.mcp.url_hint",
                "settings.mcp.headers",
                "settings.mcp.headers_hint",
            )
        } else {
            (
                "settings.mcp.command",
                "settings.mcp.command_hint",
                "settings.mcp.env",
                "settings.mcp.env_hint",
            )
        };
        section_described(
            IconName::Plus,
            language::text(cx, "settings.mcp.add_title"),
            language::text(cx, "settings.mcp.add_description"),
        )
        .child(setting(
            language::text(cx, "settings.mcp.add_to"),
            None,
            ui::segmented(
                "mcp-add-target",
                &targets,
                Some(usize::from(ui_state.target == Engine::Claude)),
                cx.listener(|this, index: &usize, _, cx| {
                    this.mcp.target = if *index == 1 {
                        Engine::Claude
                    } else {
                        Engine::Gentle
                    };
                    cx.notify();
                }),
            ),
        ))
        .child(setting(
            language::text(cx, "settings.mcp.kind"),
            None,
            ui::segmented(
                "mcp-add-kind",
                &kinds,
                Some(usize::from(ui_state.remote)),
                cx.listener(|this, index: &usize, window, cx| {
                    this.set_mcp_remote(*index == 1, window, cx)
                }),
            ),
        ))
        .child(stacked(
            language::text(cx, "settings.mcp.name"),
            None,
            ui::field().child(Input::new(&ui_state.name).appearance(false).small()),
        ))
        .child(stacked(
            language::text(cx, command_key),
            Some(language::text(cx, command_hint).into()),
            ui::field().child(Input::new(&ui_state.command).appearance(false).small()),
        ))
        .child(stacked(
            language::text(cx, pairs_key),
            Some(language::text(cx, pairs_hint).into()),
            div()
                .w_full()
                .px_3()
                .py_2()
                .rounded_lg()
                .bg(ui::well())
                .border_1()
                .border_color(ui::input())
                .child(Textarea::new(&ui_state.pairs).appearance(false)),
        ))
        .child(
            h_flex().pt_3().child(
                ActionButton::new("mcp-add")
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Plus))
                    .label(language::text(cx, "settings.mcp.add"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.add_mcp_server(window, cx))),
            ),
        )
        .child(self.mcp_status(StatusAt::Add))
        .child(
            div()
                .pt_2()
                .child(note(Tone::Info, language::text(cx, "settings.mcp.applies"))),
        )
    }
}

/// An engine's servers, each on its own row with a remove button (which
/// asks first), under `head`.
fn server_list(
    id: &'static str,
    engine: Engine,
    servers: &Option<Result<Vec<Server>, ReadError>>,
    removing: Option<&(Engine, String)>,
    busy: bool,
    cx: &mut Context<SettingsView>,
    head: Div,
) -> Div {
    let servers = match servers {
        None => {
            return head.child(
                h_flex()
                    .py_3()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::muted()))
                    .child(language::text(cx, "settings.mcp.reading")),
            );
        }
        Some(Err(ReadError::Unreachable)) => {
            return head.child(note(
                Tone::Danger,
                language::text(cx, "settings.mcp.unreachable"),
            ));
        }
        Some(Err(ReadError::Failed(reason))) => {
            return head.child(note(
                Tone::Danger,
                format!("{} {reason}", language::text(cx, "settings.mcp.unreadable")),
            ));
        }
        Some(Ok(servers)) => servers,
    };
    if servers.is_empty() {
        return head.child(
            div()
                .py_2()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.mcp.none")),
        );
    }
    let removing = removing
        .filter(|(asked, _)| *asked == engine)
        .map(|(_, name)| name.clone());
    let mut list = v_flex();
    for (index, server) in servers.iter().enumerate() {
        let asked = removing.as_deref() == Some(server.name.as_str());
        let name = server.name.clone();
        let control: AnyElement = if asked {
            let confirmed = name.clone();
            h_flex()
                .gap_2()
                .child(
                    ActionButton::new((id, index * 2))
                        .xsmall()
                        .danger()
                        .label(language::text(cx, "settings.mcp.remove"))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_mcp_change(
                                engine,
                                Change::Remove(confirmed.clone()),
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    ActionButton::new((id, index * 2 + 1))
                        .xsmall()
                        .secondary()
                        .label(language::text(cx, "settings.mcp.keep"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mcp.removing = None;
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            ActionButton::new((id, index * 2))
                .xsmall()
                .secondary()
                .icon(Icon::new(IconName::Trash))
                .tooltip(language::text(cx, "settings.mcp.remove"))
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.mcp.removing = Some((engine, name.clone()));
                    cx.notify();
                }))
                .into_any_element()
        };
        list = list.child(setting(
            server.name.clone(),
            Some(describe(server, cx).into()),
            control,
        ));
    }
    head.child(list)
}

/// A row's control on the bring card: a checkbox for a new or a different
/// one (whose label says it replaces the profile's), else its state.
fn bring_control(
    id: (&'static str, usize),
    state: State,
    picked: bool,
    busy: bool,
    cx: &mut Context<SettingsView>,
    toggle: impl Fn(&mut SettingsView, bool) + 'static,
) -> AnyElement {
    let label = language::text(cx, state_key(state));
    if !state.selectable() {
        return div()
            .text_xs()
            .text_color(ui::muted())
            .child(label)
            .into_any_element();
    }
    Checkbox::new(id)
        .small()
        .checked(picked)
        .disabled(busy)
        .label(label)
        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
            toggle(this, *checked);
            cx.notify();
        }))
        .into_any_element()
}

/// The words for a row's state on the bring card.
fn state_key(state: State) -> &'static str {
    match state {
        State::New => "settings.mcp.bring.new",
        State::Same => "settings.mcp.bring.same",
        State::Differs => "settings.mcp.bring.differs",
        State::FolderGone => "settings.mcp.bring.folder_gone",
        State::Linked => "settings.mcp.bring.linked",
        State::LinkedInProfile => "settings.mcp.bring.linked_in_profile",
    }
}

/// A server's row hint: what it runs (or its URL), the names of its
/// variables or headers, and whether it is off.
fn describe(server: &Server, cx: &App) -> String {
    let mut parts = vec![match server.transport {
        Transport::Stdio => server.target.clone(),
        Transport::Http | Transport::Sse => server.target.clone(),
    }];
    if !server.env.is_empty() {
        parts.push(format!(
            "{}: {}",
            language::text(cx, "settings.mcp.env"),
            server.env.join(", ")
        ));
    }
    if !server.headers.is_empty() {
        parts.push(format!(
            "{}: {}",
            language::text(cx, "settings.mcp.headers"),
            server.headers.join(", ")
        ));
    }
    if !server.enabled {
        parts.push(language::text(cx, "settings.mcp.off"));
    }
    parts.join(" · ")
}

fn invalid_key(invalid: Invalid) -> &'static str {
    match invalid {
        Invalid::Name => "settings.mcp.invalid_name",
        Invalid::Command => "settings.mcp.invalid_command",
        Invalid::Url => "settings.mcp.invalid_url",
        Invalid::Env => "settings.mcp.invalid_env",
        Invalid::Header => "settings.mcp.invalid_header",
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        Brought, Failure, ReadError, bring, bring_with, claude_file, failure_key, invalid_key,
        needs_cmd_in, not_loaded, parse, read_bring_from, state_key, unreadable_key,
    };
    use crate::features::claude_profile::Profile;
    use crate::features::session::mcp::McpServer;
    use gentle_core::claude_code::config_import::{self, Scope, State, Unreadable};
    use gentle_core::mcp_servers::Invalid;

    /// A profile's server the tab's Claude Code did not list was added
    /// after the tab started: it is named, in the profile's order. Nothing
    /// is named while the tab has listed nothing yet, and a server the tab
    /// lists under any status (failed, waiting for sign-in) is loaded.
    #[test]
    fn a_saved_server_the_tab_did_not_list_is_not_loaded() {
        let saved = |name: &str| gentle_core::mcp_servers::Server {
            name: name.into(),
            transport: gentle_core::mcp_servers::Transport::Http,
            target: String::new(),
            env: Vec::new(),
            headers: Vec::new(),
            enabled: true,
        };
        let live = |name: &str, status: &str| McpServer {
            name: name.into(),
            status: status.into(),
            error: None,
        };
        let profile = [
            saved("Blender"),
            saved("klingai"),
            saved("pixellab"),
            saved("zeta"),
        ];
        let tab = [
            live("Blender", "connected"),
            live("pixellab", "failed"),
            live("plugin:design:figma", "needs-auth"),
            live("claude.ai Gmail", "connected"),
        ];
        assert_eq!(not_loaded(&profile, &tab), vec!["klingai", "zeta"]);
        assert_eq!(not_loaded(&profile, &[]), Vec::<String>::new());
        assert_eq!(not_loaded(&[], &tab), Vec::<String>::new());
    }

    /// Only a batch file starts through cmd.exe: by its extension, or by the
    /// first match on PATH (in PATHEXT order); a name not found keeps it.
    #[test]
    fn only_a_batch_file_starts_through_cmd() {
        let dir = std::env::temp_dir().join(format!("polymate-needs-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("npx.cmd"), "").unwrap();
        std::fs::write(dir.join("node.exe"), "").unwrap();
        let path = std::env::join_paths([&dir]).unwrap();
        let pathext = std::ffi::OsStr::new(".COM;.EXE;.BAT;.CMD");
        let needs = |program: &str| needs_cmd_in(program, Some(&path), Some(pathext));
        let npx = needs("npx");
        let node = needs("node");
        let missing = needs("no-such-tool");
        let default_ext = needs_cmd_in("node", Some(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(npx, "npx.cmd found");
        assert!(!node, "node.exe found");
        assert!(!default_ext, "node.exe found with the default PATHEXT");
        assert!(missing, "not found");
        assert!(!needs("C:\\Program Files\\tool.exe"));
        assert!(needs("run.BAT"));
    }

    #[test]
    fn a_missing_file_has_no_servers_and_a_broken_one_says_why() {
        assert_eq!(parse(None), Ok(Vec::new()));
        assert_eq!(parse(Some("\u{feff}{}")), Ok(Vec::new()));
        assert!(matches!(
            parse(Some("{ broken")),
            Err(ReadError::Failed(reason)) if !reason.is_empty()
        ));
        let servers = parse(Some(r#"{"mcpServers":{"a":{"command":"x"}}}"#)).unwrap();
        assert_eq!(servers[0].name, "a");
    }

    #[test]
    fn every_reason_and_label_is_worded_in_both_languages() {
        let catalog = gentle_core::locale::Catalog::builtin();
        let mut keys: Vec<&str> = [
            Invalid::Name,
            Invalid::Command,
            Invalid::Url,
            Invalid::Env,
            Invalid::Header,
        ]
        .into_iter()
        .map(invalid_key)
        .collect();
        keys.extend(
            [
                Failure::NoAnswer,
                Failure::NoClaude,
                Failure::NoShell,
                Failure::NoProfile,
                Failure::Silent,
                Failure::NotRestored {
                    name: "x".into(),
                    add: Box::new(Failure::Silent),
                    restore: Box::new(Failure::Silent),
                },
            ]
            .iter()
            .map(|failure| failure_key(failure).expect("worded")),
        );
        // The engine's own words are shown as it said them.
        assert_eq!(failure_key(&Failure::Said("x".into())), None);
        keys.extend([
            "settings.mcp.exists",
            "settings.mcp.unreachable",
            "settings.mcp.command_hint",
            "settings.mcp.url_hint",
            "settings.mcp.env_hint",
            "settings.mcp.headers_hint",
        ]);
        keys.extend(
            [
                State::New,
                State::Same,
                State::Differs,
                State::FolderGone,
                State::Linked,
                State::LinkedInProfile,
            ]
            .into_iter()
            .map(state_key),
        );
        keys.extend([
            "settings.mcp.bring.title",
            "settings.mcp.bring.description",
            "settings.mcp.bring.reading",
            "settings.mcp.bring.unreadable",
            "settings.mcp.bring.profile_unreadable",
            "settings.mcp.bring.empty",
            "settings.mcp.bring.servers",
            "settings.mcp.bring.skills",
            "settings.mcp.bring.none",
            "settings.mcp.bring.global",
            "settings.mcp.bring.button",
            "settings.mcp.bring.running",
            "settings.mcp.bring.done",
            "settings.mcp.bring.failed",
            "settings.mcp.bring.applies",
        ]);
        for key in keys {
            for lang in ["en", "es"] {
                assert!(catalog.lookup(lang, key).is_some(), "{lang} {key}");
            }
        }
        for lang in ["en", "es"] {
            let exists = catalog
                .lookup(lang, "settings.mcp.exists")
                .unwrap_or_default();
            assert!(exists.contains("{name}"), "{lang}");
            let text = |key| catalog.lookup(lang, key).unwrap_or_default();
            assert!(
                text("settings.mcp.bring.done").contains("{copied}"),
                "{lang}"
            );
            let failed = text("settings.mcp.bring.failed");
            assert!(
                failed.contains("{failed}") && failed.contains("{error}"),
                "{lang}"
            );
            // A different one says picking it replaces the profile's.
            assert_ne!(
                text("settings.mcp.bring.differs"),
                text("settings.mcp.bring.new")
            );
            // A server that couldn't be put back is named, with both whys.
            let lost = text("settings.mcp.bring.not_restored");
            for part in ["{name}", "{error}", "{restore}"] {
                assert!(lost.contains(part), "{lang} {part}");
            }
            // Whose files couldn't be read is said apart.
            assert_ne!(
                text("settings.mcp.bring.unreadable"),
                text("settings.mcp.bring.profile_unreadable")
            );
        }
    }

    /// A profile of its own under a fresh temporary folder.
    fn profile_at(name: &str) -> (PathBuf, Profile) {
        let root = std::env::temp_dir().join(format!("polymate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        std::fs::create_dir_all(profile.claude_dir()).unwrap();
        (root, profile)
    }

    /// A server of the profile that couldn't be read says so in its own
    /// list, with the profile's path; the skills still list. One the user's
    /// own Claude Code can't give says it is the user's.
    #[test]
    fn each_list_says_whose_files_it_couldnt_read() {
        let (root, profile) = profile_at("bring-read");
        let source = root.join("user/.claude.json");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, r#"{"mcpServers":{"a":{"command":"x"}}}"#).unwrap();
        let skills = root.join("user/skills");
        std::fs::create_dir_all(skills.join("tool")).unwrap();
        std::fs::write(skills.join("tool/SKILL.md"), "tool").unwrap();
        std::fs::write(claude_file(&profile), "{ broken").unwrap();

        let bring = read_bring_from(Some(&source), Some(&skills), &profile);
        let Err(unreadable) = &bring.servers else {
            panic!("the profile's file is broken");
        };
        assert!(
            matches!(unreadable, Unreadable::Profile(path, _) if *path == claude_file(&profile))
        );
        assert_eq!(
            unreadable_key(unreadable),
            "settings.mcp.bring.profile_unreadable"
        );
        assert!(
            unreadable
                .to_string()
                .contains(&claude_file(&profile).display().to_string())
        );
        let listed: Vec<String> = bring
            .skills
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| s.name.clone())
            .collect();
        assert_eq!(listed, ["tool"]);
        assert!(!bring.is_empty());

        // The user's own file broken: theirs, and the skills still list.
        std::fs::write(claude_file(&profile), "{}").unwrap();
        std::fs::write(&source, "{ broken").unwrap();
        let bring = read_bring_from(Some(&source), Some(&skills), &profile);
        let Err(unreadable) = &bring.servers else {
            panic!("the user's file is broken");
        };
        assert!(matches!(unreadable, Unreadable::Source(path, _) if path == &source));
        assert_eq!(unreadable_key(unreadable), "settings.mcp.bring.unreadable");
        assert!(bring.skills.is_ok());

        // The user's skills unreadable (a file where the folder goes): the
        // servers still list.
        std::fs::write(&source, r#"{"mcpServers":{"a":{"command":"x"}}}"#).unwrap();
        let bring = read_bring_from(Some(&source), Some(&source), &profile);
        assert_eq!(bring.servers.as_ref().map(Vec::len).ok(), Some(1));
        assert!(matches!(&bring.skills, Err(Unreadable::Source(..))));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A local server's `claude` runs in its project folder, a user one in
    /// the profile's folder; a different one is replaced (removed, then
    /// added), and one that can't be put back says so, naming it.
    #[test]
    fn each_server_runs_claude_in_its_scopes_folder_and_replaces_a_different_one() {
        let (root, profile) = profile_at("bring-servers");
        let game = root.join("game").to_string_lossy().into_owned();
        let source = serde_json::json!({
            "mcpServers": {
                "fresh": {"command": "a"},
                "changed": {"command": "node", "args": ["v2.js"]}
            },
            "projects": {game.clone(): {"mcpServers": {"unity": {"command": "uvx"}}}}
        });
        let theirs = serde_json::json!({
            "mcpServers": {"changed": {"command": "node", "args": ["v1.js"]}}
        });
        let plan = config_import::plan_servers(&source, &theirs, |_| true);
        let states: Vec<(&str, State)> = plan.iter().map(|s| (s.name.as_str(), s.state)).collect();
        assert_eq!(
            states,
            [
                ("changed", State::Differs),
                ("fresh", State::New),
                ("unity", State::New)
            ]
        );
        assert_eq!(plan[2].scope, Scope::Local(game.clone()));

        let mut runs: Vec<(PathBuf, Vec<String>)> = Vec::new();
        let brought = bring_with(&profile, &plan, &[], |dir: &Path, args: &[String]| {
            runs.push((dir.to_path_buf(), args.to_vec()));
            Ok(())
        });
        assert_eq!((brought.copied, brought.failed), (3, 0));
        let seen: Vec<(PathBuf, &str, &str, &str)> = runs
            .iter()
            .map(|(dir, args)| {
                (
                    dir.clone(),
                    args[1].as_str(),
                    args[3].as_str(),
                    args[5].as_str(),
                )
            })
            .collect();
        let home = profile.claude_dir();
        assert_eq!(
            seen,
            [
                (home.clone(), "remove", "user", "changed"),
                (home.clone(), "add-json", "user", "changed"),
                (home.clone(), "add-json", "user", "fresh"),
                (PathBuf::from(&game), "add-json", "local", "unity"),
            ]
        );

        // The add and the put-back both fail: named, both reasons kept.
        let mut count = 0;
        let brought = bring_with(&profile, &plan[..1], &[], |_: &Path, _: &[String]| {
            count += 1;
            match count {
                1 => Ok(()),
                2 => Err(Failure::Said("add failed".into())),
                _ => Err(Failure::Said("put back failed".into())),
            }
        });
        assert_eq!(brought.failed, 1);
        assert_eq!(
            brought.error,
            Some((
                "changed".to_string(),
                Failure::NotRestored {
                    name: "changed".into(),
                    add: Box::new(Failure::Said("add failed".into())),
                    restore: Box::new(Failure::Said("put back failed".into())),
                }
            ))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Picked skills are copied into the profile (a different one
    /// replacing its own), each counted, and a failure says which and why.
    #[test]
    fn bringing_copies_the_picked_skills_and_counts_failures() {
        let root = std::env::temp_dir().join(format!("polymate-bring-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let from = root.join("user/skills");
        for (path, text) in [("new/SKILL.md", "new"), ("changed/SKILL.md", "v2")] {
            let file = from.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        let to = profile.claude_dir().join("skills");
        std::fs::create_dir_all(to.join("changed")).unwrap();
        std::fs::write(to.join("changed/SKILL.md"), "v1").unwrap();
        let plan = config_import::plan_skills(&from, &to).unwrap();
        assert_eq!(
            plan.iter().map(|s| s.state).collect::<Vec<_>>(),
            [State::Differs, State::New]
        );
        let mut gone = plan[1].clone();
        gone.name = "gone".into();
        gone.source = from.join("gone");
        gone.target = to.join("gone");

        let brought = bring(&profile, &[], &[plan[0].clone(), gone, plan[1].clone()]);
        assert_eq!((brought.copied, brought.failed), (2, 1));
        assert!(matches!(
            &brought.error,
            Some((name, Failure::Said(reason))) if name == "gone" && !reason.is_empty()
        ));
        let read = |name: &str| std::fs::read_to_string(to.join(name).join("SKILL.md")).unwrap();
        assert_eq!(
            (read("changed"), read("new")),
            ("v2".to_string(), "new".to_string())
        );
        assert_eq!(bring(&profile, &[], &[]), Brought::default());
        let _ = std::fs::remove_dir_all(&root);
    }
}
