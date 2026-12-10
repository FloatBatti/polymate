//! Configuration › Integrations › MCP servers: the servers Gentle Shell and
//! each Claude profile's Claude Code start, listed one per row (name and
//! what it runs; variables and headers by name only), added from a form
//! and removed after asking. Changes go through each engine's own command
//! (`gentle-shell mcp add|remove`, `claude mcp add|remove --scope user`
//! with the profile's folders), so each writes its own file; lists are read
//! from those files. One change runs at a time.

use std::time::Duration;

use crate::shared::button::ActionButton;
use gentle_core::mcp_servers::{self, Invalid, NewServer, Server, Transport};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section_described, setting, stacked};
use crate::features::backend;
use crate::features::claude_profile::{self, DEFAULT, Profile, store::Listed};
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
    reading: Option<Task<()>>,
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
            reading: None,
        }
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

/// A Claude profile's servers, from `.claude.json` in its folder (what
/// `claude mcp add --scope user` writes there).
fn read_claude(profile: &Profile) -> Result<Vec<Server>, ReadError> {
    let file = profile.claude_dir().join(".claude.json");
    match std::fs::read_to_string(&file) {
        Ok(text) => parse(Some(&text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(ReadError::Failed(format!("{}: {error}", file.display()))),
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
        Failure::Said(_) => None,
    }
}

fn failure_reason(failure: Failure, cx: &App) -> String {
    match failure {
        Failure::Said(line) => line,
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
    let program = pi_rpc::claude::program().ok_or(Failure::NoClaude)?;
    let env = profile.env();
    let mut claude = pi_rpc::command(program);
    claude
        .current_dir(profile.claude_dir())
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

// ── The page ──────────────────────────────────────────────────────────────

impl SettingsView {
    /// Opening the page lists the profiles and reads both engines' servers.
    pub(super) fn mcp_opened(&mut self, cx: &mut Context<Self>) {
        self.mcp.profiles = claude_profile::profiles_dir()
            .map(|profiles| claude_profile::store::list(&profiles))
            .unwrap_or_default();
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

    fn read_mcp(&mut self, cx: &mut Context<Self>) {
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

    fn choose_mcp_profile(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(profile) = self.mcp.profiles.get(index) else {
            return;
        };
        if profile.id == self.mcp.profile || self.mcp.running.is_some() {
            return;
        }
        self.mcp.profile = profile.id.clone();
        self.mcp.claude = None;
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
            self.mcp.note = Some((language::text(cx, "settings.plugins.no_profile"), false));
            cx.notify();
            return;
        }
        let adding = matches!(change, Change::Add(_));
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
            .child(self.mcp_add_form(&profile_name, busy, cx))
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
        .when_some(ui_state.running.as_ref(), |d, (words, _)| {
            d.child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent()))
                    .child(format!("{words}…")),
            )
        })
        .when_some(ui_state.note.clone(), |d, (text, ok)| {
            d.child(
                div()
                    .pt_2()
                    .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
            )
        })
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
    use super::{Failure, ReadError, failure_key, invalid_key, needs_cmd_in, parse};
    use gentle_core::mcp_servers::Invalid;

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
        }
    }
}
