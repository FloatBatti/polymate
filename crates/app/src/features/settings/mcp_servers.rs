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
    gentle: Option<Result<Vec<Server>, String>>,
    claude: Option<Result<Vec<Server>, String>>,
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

/// Gentle Shell's servers, from its agent home's `mcp.json` where agents
/// run (on this computer, or in the backend chosen for them).
fn read_gentle() -> Result<Vec<Server>, String> {
    let text = match backend::saved() {
        gentle_core::backend::Backend::Local => {
            let file = pi_rpc::resolve_homes().agent.join("mcp.json");
            match std::fs::read_to_string(&file) {
                Ok(text) => Some(text),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(format!("{}: {error}", file.display())),
            }
        }
        choice => crate::features::setup::launcher_home()
            .and_then(|home| backend::read(&choice, &format!("{home}/mcp.json"))),
    };
    parse(text.as_deref())
}

/// A Claude profile's servers, from `.claude.json` in its folder (what
/// `claude mcp add --scope user` writes there).
fn read_claude(profile: &Profile) -> Result<Vec<Server>, String> {
    let file = profile.claude_dir().join(".claude.json");
    match std::fs::read_to_string(&file) {
        Ok(text) => parse(Some(&text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("{}: {error}", file.display())),
    }
}

fn parse(text: Option<&str>) -> Result<Vec<Server>, String> {
    let Some(text) = text.map(|t| t.trim_start_matches('\u{feff}')) else {
        return Ok(Vec::new());
    };
    serde_json::from_str(text)
        .map(|json| mcp_servers::parse_servers(&json))
        .map_err(|error| error.to_string())
}

/// `command` within the deadline: `Ok` when it exits well, else the last
/// line it printed (stderr first) as the reason.
fn run(mut command: std::process::Command) -> Result<(), String> {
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
    let (ok, stdout) = answer.ok_or_else(|| "no answer".to_string())?;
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
        .unwrap_or_else(|| "exit 1".to_string()))
}

/// `gentle-shell` with `args`, where agents run.
fn run_gentle(args: &[String]) -> Result<(), String> {
    let spec = backend::home_shell_spec().map_err(|error| error.to_string())?;
    run(spec.launcher_command(args))
}

/// `claude` with `args`, with `profile`'s folders, in the profile's own
/// folder (a project's `.mcp.json` is never read as the profile's).
fn run_claude(profile: &Profile, args: &[String]) -> Result<(), String> {
    let program = pi_rpc::claude::program().ok_or_else(|| "claude".to_string())?;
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

fn apply(engine: Engine, profile: Option<&Profile>, change: &Change) -> Result<(), String> {
    match (engine, change) {
        (Engine::Gentle, Change::Add(server)) => run_gentle(&mcp_servers::gentle_add_args(server)),
        (Engine::Gentle, Change::Remove(name)) => {
            run_gentle(&mcp_servers::gentle_remove_args(name))
        }
        (Engine::Claude, change) => {
            let profile = profile.ok_or_else(|| "profile".to_string())?;
            let args = match change {
                Change::Add(server) => mcp_servers::claude_add_args(server),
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
                if self.start_mcp_change(self.mcp.target, Change::Add(server), cx) {
                    for field in [&self.mcp.name, &self.mcp.command] {
                        field.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    self.mcp
                        .pairs
                        .update(cx, |state, cx| state.set_value("", window, cx));
                }
            }
        }
    }

    /// Run `change` on `engine`; `false` when another one is running.
    fn start_mcp_change(&mut self, engine: Engine, change: Change, cx: &mut Context<Self>) -> bool {
        if self.mcp.running.is_some() {
            return false;
        }
        let profile = claude_profile::engine_profile(&self.mcp.profile);
        if engine == Engine::Claude && profile.is_none() {
            self.mcp.note = Some((language::text(cx, "settings.plugins.no_profile"), false));
            cx.notify();
            return false;
        }
        self.mcp.removing = None;
        self.mcp.note = None;
        let (doing, done) = match change {
            Change::Add(_) => ("settings.mcp.adding", "settings.mcp.added"),
            Change::Remove(_) => ("settings.mcp.removing", "settings.mcp.removed"),
        };
        let name = change.name().to_string();
        let words = format!("{} {name}", language::text(cx, doing));
        let task = cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { apply(engine, profile.as_ref(), &change) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.mcp.running = None;
                this.mcp.note = Some(match outcome {
                    Ok(()) => (format!("{} {name}", language::text(cx, done)), true),
                    Err(reason) => (
                        format!("{} {reason}", language::text(cx, "settings.mcp.failed")),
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
        true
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
                    language::text(cx, "settings.mcp.claude_title")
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
    servers: &Option<Result<Vec<Server>, String>>,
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
        Some(Err(reason)) => {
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_mcp_change(engine, Change::Remove(confirmed.clone()), cx);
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
    use super::{invalid_key, parse};
    use gentle_core::mcp_servers::Invalid;

    #[test]
    fn a_missing_file_has_no_servers_and_a_broken_one_says_why() {
        assert_eq!(parse(None), Ok(Vec::new()));
        assert_eq!(parse(Some("\u{feff}{}")), Ok(Vec::new()));
        assert!(parse(Some("{ broken")).is_err());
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
        keys.extend([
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
    }
}
