//! Agents using desktop apps, as they use pages with `gentle-browser`: the
//! operations a `gentle-screen` command (or the `screen` tool) asks for —
//! launch an app, list windows, capture one, click, type and press keys in
//! it — how its command line reads, and how a key chord is named. The app
//! runs them through the OS (`features/screen`); this module only reads and
//! words them.
//!
//! Input only reaches apps `gentle-screen launch` started (and their child
//! processes), never an app the user is using: see [`may_drive`].

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Windows on screen, optionally only an app's (by name) or a process's.
    Windows {
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
    },
    /// Start `command` and wait (up to `wait` seconds, 20 by default) for
    /// its first window, from the process started or a child of it. `app`
    /// (the program's exact name) picks which window when several show.
    Launch {
        command: Vec<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        wait: Option<f64>,
    },
    /// A PNG of a window (by id), of an app's or a process's front window,
    /// or of the whole screen when none is named. Its pixels are the
    /// window's coordinates for `click`.
    Screenshot {
        #[serde(default)]
        window: Option<u64>,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
    },
    /// Click at `x`, `y` in the window (its screenshot's pixels).
    Click {
        window: u64,
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u8,
        /// Click only while the control there is named exactly this, as
        /// `inspect` names it (JSON only).
        #[serde(default)]
        expect: Option<String>,
    },
    /// Type `text` into the window's focused field.
    Type {
        window: u64,
        text: String,
        /// Type only while the system says the focused control takes text
        /// (JSON only).
        #[serde(default)]
        editable: bool,
    },
    /// Press keys: `enter`, `cmd+s`, `ctrl+shift+tab`; several, spaced.
    Key { window: u64, keys: String },
    /// Scroll by `dy` (positive is down) at `x`, `y`, or the window's middle.
    Scroll {
        window: u64,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        dy: f64,
    },
    /// Say which control is at `x`, `y` (both or neither) and whether the
    /// focused one takes text, before input is sent. Reached as input is:
    /// the same approval, focus and in-front rules (JSON only).
    Inspect {
        window: u64,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
    },
    /// Stop an app `launch` started.
    Quit { pid: u32 },
    /// Ask the user, through the running app, to let agents use one of
    /// their own apps (by window, app name or process) for this session.
    Request {
        #[serde(default)]
        window: Option<u64>,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
        /// What the agent wants to do there, shown to the user.
        #[serde(default)]
        reason: Option<String>,
    },
}

fn one() -> u8 {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

impl Op {
    /// The window an input op drives.
    pub fn input_window(&self) -> Option<u64> {
        match self {
            Op::Click { window, .. }
            | Op::Type { window, .. }
            | Op::Key { window, .. }
            | Op::Scroll { window, .. }
            | Op::Inspect { window, .. } => Some(*window),
            _ => None,
        }
    }

    /// The op, checked: a request names exactly one window, app or
    /// process, and its reason fits in the approval dialog; `inspect` takes
    /// a whole point or none.
    pub fn validated(self) -> Result<Op, String> {
        if let Op::Inspect { x, y, .. } = &self
            && x.is_some() != y.is_some()
        {
            return Err("inspect takes x and y together, or neither".into());
        }
        if let Op::Launch { app: Some(app), .. } = &self
            && app.trim().is_empty()
        {
            return Err(
                "--app names the launched program exactly (its executable's name); it can't be empty"
                    .into(),
            );
        }
        if let Op::Request {
            window,
            app,
            pid,
            reason,
        } = &self
        {
            let named = usize::from(window.is_some())
                + usize::from(app.as_deref().is_some_and(|a| !a.trim().is_empty()))
                + usize::from(pid.is_some());
            if named != 1 {
                return Err(
                    "request names one window (--window ID), app (--app NAME) or process (--pid N)"
                        .into(),
                );
            }
            if reason
                .as_deref()
                .is_some_and(|r| r.chars().count() > REASON_MAX)
            {
                return Err(format!("--reason takes at most {REASON_MAX} characters"));
            }
        }
        Ok(self)
    }
}

/// The longest reason a request shows the user.
pub const REASON_MAX: usize = 300;

/// One window, as `windows` lists it. Coordinates are the OS's for input
/// (points on macOS, pixels on Windows and Linux), top-left origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: u64,
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The answer the command prints: `{"ok": …}` or `{"error": {kind, message}}`.
pub fn ok(value: Value) -> Value {
    json!({ "ok": value })
}

pub fn error(kind: &str, message: impl Into<String>) -> Value {
    json!({ "error": { "kind": kind, "message": message.into() } })
}

/// A process `launch` started: its pid and when it started, so a process
/// that later gets the same pid isn't taken for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub pid: u32,
    /// When it started, in the system's own clock (0: the system won't say).
    pub at: u64,
}

/// What the system says about a running process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Process {
    pub parent: Option<u32>,
    /// When it started, in the same clock as [`Started::at`] (0: unknown).
    pub started: u64,
}

/// Whether input may reach a window of `pid`: it is a process `launch`
/// started (the same pid and start), or a descendant of one through
/// parents that started no later than their children (a parent's pid
/// reused by a newer process isn't its parent). `process` reads the
/// process table. Everything else is the user's.
pub fn may_drive(pid: u32, launched: &[Started], process: impl Fn(u32) -> Option<Process>) -> bool {
    launched_by(pid, launched, process).is_some()
}

/// The record in `launched` that lets input reach `pid` ([`may_drive`]):
/// its own, or its nearest ancestor's.
pub fn launched_by(
    pid: u32,
    launched: &[Started],
    process: impl Fn(u32) -> Option<Process>,
) -> Option<Started> {
    let (mut current, Some(mut info)) = (pid, process(pid)) else {
        return None;
    };
    // A process tree is shallow; the bound only guards a cycle.
    for _ in 0..64 {
        if info.started == 0 {
            return None;
        }
        let here = Started {
            pid: current,
            at: info.started,
        };
        if launched.contains(&here) {
            return Some(here);
        }
        if current <= 1 {
            return None;
        }
        let parent = info.parent.filter(|parent| *parent != current)?;
        let above = process(parent)?;
        if above.started > info.started {
            return None;
        }
        (current, info) = (parent, above);
    }
    None
}

/// What a window that showed up during `launch` is to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewWindow {
    /// From the process started, or a descendant of it.
    Launched,
    /// From the program `--app` names, running from before: the user's.
    AlreadyRunning,
    /// Anything else, a program the command handed off to included: never
    /// taken over.
    Other,
}

/// What a new window of `pid` is to a launch that recorded `launched`;
/// `named` when its program is exactly the one `--app` names
/// ([`names_program`]), `before` the processes running when the launch
/// began at `began` (the process table's clock), `process` the table.
/// Only the launched process and its descendants are the launch's; a
/// program the command handed off to (`open -a`, `cmd /c start`, a `.bat`)
/// is never taken over.
pub fn new_window(
    pid: u32,
    named: bool,
    launched: &[Started],
    before: &[Started],
    began: u64,
    process: impl Fn(u32) -> Option<Process>,
) -> NewWindow {
    if may_drive(pid, launched, &process) {
        return NewWindow::Launched;
    }
    if !named {
        return NewWindow::Other;
    }
    let Some(info) = process(pid).filter(|p| p.started != 0) else {
        return NewWindow::Other;
    };
    let here = Started {
        pid,
        at: info.started,
    };
    if before.contains(&here) || here.at < began {
        NewWindow::AlreadyRunning
    } else {
        NewWindow::Other
    }
}

/// Whether `app` (as `launch --app` takes it: an executable's name, with
/// or without `.exe` or `.app`) is exactly the program of a window whose
/// app is `window_app` and whose executable is at `path`, case aside;
/// never a part of a name.
pub fn names_program(app: &str, window_app: &str, path: Option<&str>) -> bool {
    let app = app.trim().to_lowercase();
    let app = app
        .strip_suffix(".exe")
        .or_else(|| app.strip_suffix(".app"))
        .unwrap_or(&app);
    !app.is_empty()
        && (window_app.trim().to_lowercase() == app
            || path.is_some_and(|path| program_names(path).iter().any(|n| n == app)))
}

/// The window `windows` names by app (case-insensitive substring of the
/// app's name) or pid: the first one listed, which is the frontmost.
pub fn pick<'a>(windows: &'a [Window], app: Option<&str>, pid: Option<u32>) -> Option<&'a Window> {
    windows.iter().find(|w| matches(w, app, pid))
}

/// `w` belongs to `app` (case-insensitive substring) and `pid`, when given.
pub fn matches(w: &Window, app: Option<&str>, pid: Option<u32>) -> bool {
    app.is_none_or(|app| w.app.to_lowercase().contains(&app.to_lowercase()))
        && pid.is_none_or(|pid| w.pid == pid)
}

// ── The user's own apps ─────────────────────────────────────────────────────

/// What a program is, for input: some are never driven, whoever approves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// Polymate itself: an agent must not answer its own approval dialog
    /// or change its settings.
    Own,
    /// The system's sign-in, permission and credential prompts.
    Security,
    PasswordManager,
    /// Read only: agents drive pages with `gentle-browser`. Polydrive alone
    /// may have the user's own browser as one of their apps
    /// ([`route_for`]).
    Browser,
    /// Terminals and code editors, read only: agents have their own shell.
    Terminal,
    /// Windows' hosts of Settings, Windows Security and the admin consoles.
    Settings,
    Other,
}

/// The program at `path` (an executable's full path, any OS's separators);
/// `own` is Polymate's own executable. Known by the executable's name and
/// the `.app` bundles around it, never by a part of a word, so an app an
/// agent builds isn't mistaken for one (`chromatic` isn't Chrome).
pub fn program_kind(path: &str, own: Option<&str>) -> Program {
    if own.is_some_and(|own| same_path(path, own)) {
        return Program::Own;
    }
    let names = program_names(path);
    let any = |test: &dyn Fn(&str) -> bool| names.iter().any(|n| test(n));
    let named = |list: &[&str]| any(&|n| list.contains(&n));
    let prefixed = |list: &[&str]| any(&|n| list.iter().any(|p| n.starts_with(p)));
    let worded = |list: &[&str]| any(&|n| spells(n, list));
    let full = normal(path);
    if named(SECURITY) || worded(SECURITY_WORDS) {
        Program::Security
    } else if named(SYSTEM_CONSOLES) {
        Program::Settings
    } else if worded(PASSWORD_MANAGERS) {
        Program::PasswordManager
    } else if named(BROWSERS)
        || prefixed(BROWSER_FAMILIES)
        // Yandex Browser's executable is `browser.exe`.
        || (named(&["browser"]) && full.contains("/yandex/"))
    {
        Program::Browser
    } else if named(TERMINALS)
        || prefixed(&["intellij idea", "visual studio code"])
        || full.contains("/jetbrains/")
    {
        Program::Terminal
    } else {
        Program::Other
    }
}

/// Whether some run of `name`'s words (split at anything but a letter or
/// a digit) spells one of `list`, written without spaces: `Proton Pass`,
/// `proton-pass` and `ProtonPass` all spell `protonpass`; `taskpass`
/// doesn't spell `askpass`.
fn spells(name: &str, list: &[&str]) -> bool {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    (0..words.len()).any(|from| {
        (from + 1..=words.len()).any(|to| list.contains(&words[from..to].concat().as_str()))
    })
}

/// Linux's polkit agents, pinentry and askpass helpers, as whole words of
/// the executable's name (see [`spells`]).
const SECURITY_WORDS: &[&str] = &[
    "polkit",
    "policykit",
    "lxpolkit",
    "hyprpolkitagent",
    "pinentry",
    "askpass",
    "ksshaskpass",
];

/// Windows' hosts of Settings, Windows Security and the admin consoles
/// (`mmc` runs Computer Management, Services, Group Policy…); the packaged
/// apps' shared host, `ApplicationFrameHost`, also shows Settings.
const SYSTEM_CONSOLES: &[&str] = &[
    "applicationframehost",
    "systemsettings",
    "sechealthui",
    "mmc",
];

/// The system's sign-in, permission and credential prompts (Windows'
/// UAC and credential dialogs and its sign-in screen, macOS's
/// authorization and keychain prompts), by executable name. Linux's polkit
/// agents, pinentry and askpass helpers are [`SECURITY_WORDS`].
const SECURITY: &[&str] = &[
    "consent",
    "credentialuibroker",
    "logonui",
    "lockapp",
    "winlogon",
    "useraccountcontrolsettings",
    "securityagent",
    "coreauthd",
    "coreautha",
    "loginwindow",
    "keychain access",
    "gcr-prompter",
];

/// Password managers, as whole words of the executable's name written
/// without spaces (see [`spells`]).
const PASSWORD_MANAGERS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "keepassx",
    "keepassxc",
    "lastpass",
    "dashlane",
    "enpass",
    "nordpass",
    "roboform",
    "protonpass",
    "keeper",
    "keeperpasswordmanager",
    "authy",
    "keeweb",
    "psono",
    "zohovault",
];

const BROWSERS: &[&str] = &[
    "chrome",
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google chrome",
    "msedge",
    "microsoft edge",
    "firefox",
    "firefox-esr",
    "firefox-bin",
    "brave",
    "brave-browser",
    "brave browser",
    "opera",
    "vivaldi",
    "vivaldi-bin",
    "safari",
    "arc",
    "librewolf",
    "waterfox",
    "zen",
    "yandex",
    "yandex-browser",
    "yandex_browser",
    "floorp",
    "thorium",
    "thorium-browser",
];

/// A browser's other editions (`Google Chrome Canary`, `Firefox Nightly`).
const BROWSER_FAMILIES: &[&str] = &[
    "google chrome ",
    "microsoft edge ",
    "firefox ",
    "brave browser ",
    "opera ",
    "vivaldi ",
    "safari technology preview",
];

const TERMINALS: &[&str] = &[
    "windowsterminal",
    "openconsole",
    "conhost",
    "cmd",
    "powershell",
    "powershell_ise",
    "pwsh",
    "wezterm",
    "wezterm-gui",
    "alacritty",
    "iterm",
    "iterm2",
    "terminal",
    "gnome-terminal",
    "gnome-terminal-server",
    "konsole",
    "xterm",
    "xfce4-terminal",
    "kitty",
    "ghostty",
    "hyper",
    "tabby",
    "warp",
    "mintty",
    "tilix",
    "terminator",
    "foot",
    "rxvt",
    "urxvt",
    "code",
    "code - insiders",
    "codium",
    "vscodium",
    "cursor",
    "windsurf",
    "devenv",
    "zed",
    "android studio",
    "studio64",
    "idea",
    "idea64",
    "pycharm",
    "pycharm64",
    "webstorm",
    "webstorm64",
    "clion",
    "clion64",
    "goland",
    "goland64",
    "rider",
    "rider64",
    "rustrover",
    "rustrover64",
    "phpstorm",
    "phpstorm64",
    "datagrip",
    "datagrip64",
    "rubymine",
    "rubymine64",
    "fleet",
];

/// `path` with `/` separators, lowercase: paths compare alike on Windows
/// and macOS, where case doesn't name another file.
fn normal(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

/// The executable's name without `.exe`, and each `.app` bundle's name
/// around it (macOS runs `Visual Studio Code.app/Contents/MacOS/Electron`).
fn program_names(path: &str) -> Vec<String> {
    let path = normal(path);
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let mut names: Vec<String> = Vec::new();
    if let Some(last) = parts.next_back() {
        names.push(last.strip_suffix(".exe").unwrap_or(last).to_string());
    }
    names.extend(
        parts
            .filter_map(|p| p.strip_suffix(".app"))
            .map(str::to_string),
    );
    names
}

/// Programs that run many unrelated windows (the Windows shell and its
/// helpers, script and runtime hosts): allowing one allows them all.
pub fn hosts_many(path: &str) -> bool {
    program_names(path).iter().any(|n| {
        [
            "explorer", "dllhost", "rundll32", "javaw", "java", "node", "wscript", "cscript",
        ]
        .contains(&n.as_str())
            || n.strip_prefix("python").is_some_and(|version| {
                version
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '.' || c == 'w')
            })
    })
}

impl Program {
    /// Never driven, not even when `launch` started it: Polymate, the
    /// system's prompts and consoles, password managers. (Browsers are
    /// screenshots only however they started; terminals and code editors
    /// only among the user's apps.)
    pub fn never_driven(self) -> bool {
        matches!(
            self,
            Program::Own | Program::Security | Program::PasswordManager | Program::Settings
        )
    }

    /// Why input never reaches a window of this program (`name`); `None`
    /// when it may, with the user's approval.
    pub fn refusal(self, name: &str) -> Option<String> {
        Some(match self {
            Program::Other => return None,
            Program::Own => format!(
                "{name} is Polymate itself: agents never use it, so they can't answer its approval dialogs or change its settings"
            ),
            Program::Security => format!(
                "{name} is a sign-in or permission prompt of the system: only the user answers those"
            ),
            Program::PasswordManager => format!(
                "{name} is a password manager: it holds the user's secrets, so agents never use it"
            ),
            Program::Browser => format!(
                "{name} is a browser: screenshots only; drive pages with `gentle-browser` (the `browser` tool), apart from the user's own browser"
            ),
            Program::Terminal => format!(
                "{name} is a terminal or code editor: screenshots only; run commands in your own shell and edit files with your tools"
            ),
            Program::Settings => format!(
                "{name} hosts the system's settings, security or admin consoles: only the user changes those"
            ),
        })
    }

    /// [`Program::refusal`] for one of the user's own programs; with
    /// `browsers` (Polydrive asks, and the user lets it use their browser)
    /// a browser is one of their apps like any other. Every other list
    /// stays.
    pub fn refusal_for(self, name: &str, browsers: bool) -> Option<String> {
        if browsers && self == Program::Browser {
            return None;
        }
        self.refusal(name)
    }
}

/// A program the user let agents use until Polymate quits or Stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub path: String,
    pub name: String,
}

/// `a` and `b` name the same executable (separators and case aside).
pub fn same_path(a: &str, b: &str) -> bool {
    normal(a) == normal(b)
}

/// Who decides whether input reaches a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// An app `launch` started (or a child of one): input goes.
    Launched,
    /// One of the user's own apps: the running app says whether the user
    /// approved it.
    UserApp,
}

/// Whether input may reach a window of the program at `path` (`None`
/// when it can't be read) named `name`: an app `launch` started
/// (`launched`, see [`may_drive`]) unless it is [`Program::never_driven`]
/// or a browser (a browser holds the user's signed-in profile, so it is
/// screenshots only however it started); one of the user's only when it is on no list and its
/// window isn't a console (`console`: a command line's window is
/// screenshots only, like a terminal's), and then only as the running app
/// answers.
pub fn route(
    launched: bool,
    path: Option<&str>,
    name: &str,
    own: Option<&str>,
    console: bool,
) -> Result<Route, String> {
    route_for(launched, path, name, own, console, false)
}

/// [`route`], with `browsers` when Polydrive asks: the user's own browser
/// (not one `launch` started) is then one of their apps, and the running
/// app decides about it as about the others (it checks Polydrive's token
/// and its switch itself: the command's word grants nothing). Every other
/// list stays.
pub fn route_for(
    launched: bool,
    path: Option<&str>,
    name: &str,
    own: Option<&str>,
    console: bool,
    browsers: bool,
) -> Result<Route, String> {
    if let Some(kind) = path.map(|path| program_kind(path, own))
        && (!launched || kind.never_driven() || kind == Program::Browser)
        && let Some(why) = if launched {
            kind.refusal(name)
        } else {
            kind.refusal_for(name, browsers)
        }
    {
        return Err(why);
    }
    match (launched, path) {
        (true, _) => Ok(Route::Launched),
        (false, _) if console => Err(format!(
            "{name} runs in a console window: screenshots only; run commands in your own shell"
        )),
        (false, Some(_)) => Ok(Route::UserApp),
        (false, None) => Err(format!(
            "can't tell which program {name} is, so it can't be approved"
        )),
    }
}

/// The running app's answer for input to the user's program at `path`:
/// with "Agents can use your apps" on (`enabled`) and the user's approval
/// this session (`grants`).
pub fn user_app(enabled: bool, grants: &[Grant], path: &str, name: &str) -> Result<(), String> {
    if !enabled {
        return Err(format!(
            "{name} is the user's, and \"Agents can use your apps\" is off (Polymate → Configuration → Devices); only the user turns it on"
        ));
    }
    if !grants.iter().any(|g| same_path(&g.path, path)) {
        return Err(format!(
            "the user hasn't let agents use {name} this session: run `gentle-screen request --window <id> --reason \"…\"` first; they may say no"
        ));
    }
    Ok(())
}

/// Whether `chord` reaches past the app it's sent to: the system's app
/// switcher, launcher, Start menu or Spotlight, Task Manager, log out or
/// lock. On Windows and Linux any chord with the Windows key, Ctrl+Alt
/// with a letter, a digit, Delete or an F key (Windows' shortcuts on Start
/// menu items, Ctrl+Alt+Del; Linux's new terminal and virtual consoles)
/// and Alt+F2 (Linux's run dialog); `mac` for macOS's.
pub fn leaves_app(chord: &Chord, mac: bool) -> bool {
    let m = chord.modifiers;
    let key = chord.key;
    if mac {
        (m.cmd && matches!(key, Key::Tab | Key::Space | Key::Escape))
            || (m.cmd && (m.shift || m.ctrl) && key == Key::Char('q'))
            || (m.ctrl
                && matches!(
                    key,
                    Key::Space | Key::Up | Key::Down | Key::Left | Key::Right
                ))
    } else {
        m.cmd
            || (m.alt && matches!(key, Key::Tab | Key::Escape | Key::F(2)))
            || (m.ctrl && key == Key::Escape)
            || (m.ctrl
                && m.alt
                && (matches!(key, Key::Delete | Key::F(_))
                    || matches!(key, Key::Char(c) if c.is_alphanumeric())))
    }
}

/// Whether `chord` pastes (`ctrl+v`, `cmd+v`): it types whatever the
/// clipboard holds.
pub fn pastes(chord: &Chord) -> bool {
    (chord.modifiers.ctrl || chord.modifiers.cmd) && chord.key == Key::Char('v')
}

/// Whether `chord` types a character into the focused field, as `type`
/// does: a printable key alone, with Shift or Alt, or with Ctrl+Alt (AltGr
/// on Windows).
pub fn types_text(chord: &Chord) -> bool {
    let m = chord.modifiers;
    matches!(chord.key, Key::Char(_) | Key::Space) && !m.cmd && (!m.ctrl || m.alt)
}

/// `text` cut after each Tab and line break, where focus may move to
/// another field: the field is looked at again before the rest is typed.
pub fn type_segments(text: &str) -> Vec<&str> {
    text.split_inclusive(['\t', '\n']).collect()
}

/// Whether `chord` may move focus to another field (Tab, Enter, the
/// arrows), so the field is looked at again before what follows.
pub fn moves_focus(chord: &Chord) -> bool {
    matches!(
        chord.key,
        Key::Tab | Key::Enter | Key::Up | Key::Down | Key::Left | Key::Right
    )
}

/// Whether a piece of `type` ([`type_segments`]) ends in a Tab or a line
/// break, which may move focus.
pub fn piece_moves_focus(piece: &str) -> bool {
    piece.ends_with(['\t', '\n'])
}

/// How long to wait for focus to leave the field input was sent to.
pub const FOCUS_WAIT: std::time::Duration = std::time::Duration::from_millis(500);
/// How often to look meanwhile.
pub const FOCUS_STEP: std::time::Duration = std::time::Duration::from_millis(25);
/// How long the app gets after focus moved (or the wait ended), before the
/// field is looked at: apps finish moving focus after they tell.
pub const FOCUS_SETTLE: std::time::Duration = std::time::Duration::from_millis(100);

/// After input that may move focus: look (`moved`) every [`FOCUS_STEP`]
/// until focus left the field or [`FOCUS_WAIT`] passed, then wait
/// [`FOCUS_SETTLE`] more (`sleep`). Whether it moved. Windows serves the
/// input queued before it after any question about focus, and browsers
/// and Electron apps tell UI Automation late, so looking at once would see
/// the field before.
pub fn settle_focus(
    mut moved: impl FnMut() -> bool,
    mut sleep: impl FnMut(std::time::Duration),
) -> bool {
    let mut waited = std::time::Duration::ZERO;
    let mut left = moved();
    while !left && waited < FOCUS_WAIT {
        sleep(FOCUS_STEP);
        waited += FOCUS_STEP;
        left = moved();
    }
    sleep(FOCUS_SETTLE);
    left
}

/// Whether a click at a point of the target window (process `target`,
/// named `name`) lands on it: `under` is the process whose window is on
/// top at that point (`None` when the system can't say, then it goes).
pub fn click_lands(target: u32, under: Option<u32>, name: &str) -> Result<(), String> {
    match under {
        Some(pid) if pid != target => Err(format!(
            "another window covers {name} at that point (process {pid}): nothing was clicked; take a screenshot, and bring {name} forward or ask the user"
        )),
        _ => Ok(()),
    }
}

// ── What input would reach ──────────────────────────────────────────────────

/// The control at a point, as `inspect` answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    /// What the system calls the control itself; `None` when that is blank
    /// ([`control_name`]). A parent's name never counts as its own.
    pub name: Option<String>,
    /// The control's own [`role`].
    pub role: String,
    /// Where a nameless control sits: its nearest named parent's name, only
    /// to describe it to the person, never to judge or check a click.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

/// The focused control, as `inspect` answers it: `None` where the system
/// can't say.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Focus {
    /// It takes text ([`takes_text`]).
    pub editable: Option<bool>,
    pub role: Option<String>,
}

/// What `inspect` answers.
pub fn inspected(element: Option<Control>, focus: Focus) -> Value {
    ok(json!({ "element": element, "focus": focus }))
}

/// How many parents may describe where a nameless control sits.
const NAMING_PARENTS: usize = 3;

/// A control's name and context: its `own` name (`None` when blank), and,
/// only when that is blank, the nearest of its first three parents' names
/// (`parents`, read one by one, ends before the window itself: an app's
/// title names no button), which describes where it sits and never names
/// it.
pub fn control_name(
    own: String,
    parents: impl Iterator<Item = String>,
) -> (Option<String>, Option<String>) {
    let blank = |name: &String| name.trim().is_empty();
    if !blank(&own) {
        return (Some(own), None);
    }
    let context = parents.take(NAMING_PARENTS).find(|name| !blank(name));
    (None, context)
}

/// Whether a click that expects the control named `expect` may go to the
/// one `found` there now: only with that exact name, so a "can't say" is a
/// no.
pub fn finds_name(expect: &str, found: Option<&str>) -> Result<(), String> {
    if found == Some(expect) {
        return Ok(());
    }
    let now = found.map_or_else(
        || "a control without a name the system can read".to_string(),
        |name| format!("\"{}\"", one_line(name, TITLE_MAX)),
    );
    Err(format!(
        "\"{}\" was expected at that point and {now} is there: nothing was clicked; look again",
        one_line(expect, TITLE_MAX)
    ))
}

/// Whether text meant for a field may be typed, by what the system says of
/// the focused control ([`Focus::editable`]): a "can't say" is a no.
pub fn finds_field(editable: Option<bool>) -> Result<(), String> {
    let why = match editable {
        Some(true) => return Ok(()),
        Some(false) => "the focused control doesn't take text",
        None => "the system can't say whether the focused control takes text",
    };
    Err(format!(
        "{why}: nothing more was typed; look again and focus a field first"
    ))
}

// UI Automation's control types that take text.
const COMBO_BOX: i32 = 50003;
const EDIT: i32 = 50004;
const DOCUMENT: i32 = 50030;

/// What a UI Automation control type (its `UIA_…ControlTypeId`) is called
/// in `inspect`'s answer.
pub fn role(control_type: i32) -> &'static str {
    match control_type {
        50000 => "button",
        50001 => "calendar",
        50002 => "checkbox",
        COMBO_BOX => "combobox",
        EDIT => "edit",
        50005 => "link",
        50006 => "image",
        50007 => "listitem",
        50008 => "list",
        50009 => "menu",
        50010 => "menubar",
        50011 => "menuitem",
        50012 => "progressbar",
        50013 => "radio",
        50014 => "scrollbar",
        50015 => "slider",
        50016 => "spinner",
        50017 => "statusbar",
        50018 => "tablist",
        50019 => "tab",
        50020 => "text",
        50021 => "toolbar",
        50022 => "tooltip",
        50023 => "tree",
        50024 => "treeitem",
        50026 => "group",
        50028 => "grid",
        50029 => "dataitem",
        DOCUMENT => "document",
        50031 => "splitbutton",
        50032 => "window",
        50033 => "pane",
        50034 => "header",
        50035 => "headeritem",
        50036 => "table",
        50037 => "titlebar",
        _ => "other",
    }
}

/// Whether a control of this UI Automation type takes text: an edit, a
/// document or a combo box, unless its value is `read_only` (`None`: it
/// doesn't say).
pub fn takes_text(control_type: i32, read_only: Option<bool>) -> bool {
    matches!(control_type, EDIT | DOCUMENT | COMBO_BOX) && read_only != Some(true)
}

/// The longest window title a request shows the user.
pub const TITLE_MAX: usize = 120;

/// `text`, as a dialog shows what an agent sent: on one line (control and
/// direction-changing characters read as spaces, runs of spaces as one)
/// and at most `max` characters, the last an ellipsis when cut.
pub fn one_line(text: &str, max: usize) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
    };
    let spaced: String = text
        .chars()
        .map(|c| if hidden(c) { ' ' } else { c })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// What `gentle-screen` asks the running app about the user's apps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// May input reach a window of `pid` now?
    Check { pid: u32 },
    /// Show the user the approval dialog for `pid`'s program.
    Request {
        pid: u32,
        #[serde(default)]
        title: String,
        #[serde(default)]
        reason: Option<String>,
    },
    /// `question`, asked by Polydrive: `token` is the secret the running
    /// app gave it, which alone may let it use the user's browser. The app
    /// compares it itself ([`token_matches`]); one wrapped in another is
    /// refused.
    Polydrive { token: Token, question: Box<Ask> },
}

/// The secret the running app gives Polydrive for one run, carried in an
/// [`Ask`]. Its `Debug` hides it, so a log never shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Token(pub String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(..)")
    }
}

/// Whether `given` is exactly `expected`, compared in a time that doesn't
/// depend on where they differ. An empty `expected` (no token made) matches
/// nothing.
pub fn token_matches(expected: &str, given: &str) -> bool {
    let (expected, given) = (expected.as_bytes(), given.as_bytes());
    if expected.is_empty() || expected.len() != given.len() {
        return false;
    }
    let differ = expected
        .iter()
        .zip(given)
        .fold(0u8, |differ, (a, b)| differ | (a ^ b));
    std::hint::black_box(differ) == 0
}

/// How long `gentle-screen` waits for the running app's answer.
pub fn answer_within(ask: &Ask) -> std::time::Duration {
    std::time::Duration::from_secs(match ask {
        // The user reads the dialog and answers.
        Ask::Request { .. } => 180,
        Ask::Check { .. } => 5,
        Ask::Polydrive { question, .. } => return answer_within(question),
    })
}

// ── Keys ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// ⌘ on macOS; the Windows key elsewhere.
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A character key, lowercase (`a`, `1`, `/`).
    Char(char),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1–F12.
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: Modifiers,
    pub key: Key,
}

/// `cmd+shift+s`, `Enter`, `ctrl+tab`: modifiers then one key, joined by
/// `+`. `meta`/`super`/`win` read as cmd, `option`/`opt` as alt, `control`
/// as ctrl.
pub fn parse_chord(text: &str) -> Result<Chord, String> {
    let bad = || format!("not a key: {text}");
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last().ok_or_else(bad)?;
    let mut modifiers = Modifiers::default();
    for m in mods {
        match m.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "win" => modifiers.cmd = true,
            "ctrl" | "control" => modifiers.ctrl = true,
            "alt" | "option" | "opt" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            _ => return Err(bad()),
        }
    }
    let lower = key.to_lowercase();
    let key = match lower.as_str() {
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "space" => Key::Space,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        f if f.len() >= 2
            && f.starts_with('f')
            && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            Key::F(f[1..].parse().map_err(|_| bad())?)
        }
        _ => {
            let mut chars = lower.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_whitespace() => Key::Char(c),
                _ => return Err(bad()),
            }
        }
    };
    Ok(Chord { modifiers, key })
}

/// Every chord in `keys` (space-separated).
pub fn parse_keys(keys: &str) -> Result<Vec<Chord>, String> {
    let chords: Result<Vec<Chord>, String> = keys.split_whitespace().map(parse_chord).collect();
    match chords {
        Ok(c) if c.is_empty() => Err("no keys given".into()),
        other => other,
    }
}

// ── The command line ────────────────────────────────────────────────────────

pub const USAGE: &str = "\
gentle-screen: launch desktop apps, look at their windows and use them

  gentle-screen launch [--app NAME] [--wait S] [--cwd DIR] -- <command…>
  gentle-screen windows [--app NAME] [--pid N]
  gentle-screen screenshot [--window ID | --app NAME | --pid N]   (the whole screen without one)
  gentle-screen click <window> <x> <y> [--right] [--double]
  gentle-screen type <window> <text>
  gentle-screen key <window> <keys>        enter, cmd+s, ctrl+shift+tab (several, spaced)
  gentle-screen scroll <window> <dy> [--at X,Y]
  gentle-screen quit <pid>
  gentle-screen request (--window ID | --app NAME | --pid N) [--reason TEXT]
  gentle-screen --json '<op>'

x and y are pixels of that window's screenshot. Input reaches the process
`launch` started and its children (launch a program's executable itself,
not a command that hands it off and exits), and an app of the user's only
after `request` and their Allow (never Polymate, password managers,
sign-in prompts or system settings; browsers always, and the user's
terminals, code editors and console windows, only for screenshots). Answers {\"ok\": …} or {\"error\": {\"kind\", \"message\"}} (exit 1).";

/// The op in `gentle-screen`'s arguments.
pub fn parse_args(args: &[String]) -> Result<Op, String> {
    // `launch … -- command`: everything after `--` is the command.
    let (args, command) = match args.iter().position(|a| a == "--") {
        Some(at) => (&args[..at], args[at + 1..].to_vec()),
        None => (args, Vec::new()),
    };
    let mut words: Vec<&str> = Vec::new();
    let mut flags: Vec<(&str, Option<&str>)> = Vec::new();
    let valued = [
        "--app", "--pid", "--window", "--wait", "--cwd", "--at", "--json", "--reason",
    ];
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if valued.contains(&arg) {
            flags.push((arg, args.get(i + 1).map(String::as_str)));
            i += 2;
        } else if arg.starts_with("--") && arg.len() > 2 {
            flags.push((arg, None));
            i += 1;
        } else {
            words.push(arg);
            i += 1;
        }
    }
    let flag = |name: &str| flags.iter().find(|(f, _)| *f == name).and_then(|(_, v)| *v);
    let has = |name: &str| flags.iter().any(|(f, _)| *f == name);
    if let Some(json) = flag("--json") {
        return serde_json::from_str::<Op>(json)
            .map_err(|e| format!("--json: {e}"))?
            .validated();
    }
    let usage = || USAGE.to_string();
    let word = |n: usize| words.get(n).copied().ok_or_else(usage);
    let number = |text: &str, what: &str| -> Result<f64, String> {
        text.parse::<f64>()
            .map_err(|_| format!("{what} must be a number"))
    };
    let window = || -> Result<u64, String> {
        word(1)?
            .parse()
            .map_err(|_| "the window is its id, from `gentle-screen windows`".to_string())
    };
    let pid = |text: Option<&str>| -> Result<Option<u32>, String> {
        text.map(|p| {
            p.parse()
                .map_err(|_| "--pid takes a process id".to_string())
        })
        .transpose()
    };
    match word(0)? {
        "windows" => Ok(Op::Windows {
            app: flag("--app").map(str::to_string),
            pid: pid(flag("--pid"))?,
        }),
        "launch" => {
            if command.is_empty() {
                return Err("launch needs a command after `--`".into());
            }
            Op::Launch {
                command,
                cwd: flag("--cwd").map(str::to_string),
                app: flag("--app").map(str::to_string),
                wait: flag("--wait").map(|w| number(w, "--wait")).transpose()?,
            }
            .validated()
        }
        "screenshot" => Ok(Op::Screenshot {
            window: flag("--window")
                .map(|w| {
                    w.parse()
                        .map_err(|_| "--window takes a window id".to_string())
                })
                .transpose()?,
            app: flag("--app").map(str::to_string),
            pid: pid(flag("--pid"))?,
        }),
        "click" => Ok(Op::Click {
            window: window()?,
            x: number(word(2)?, "x")?,
            y: number(word(3)?, "y")?,
            button: if has("--right") {
                Button::Right
            } else if has("--middle") {
                Button::Middle
            } else {
                Button::Left
            },
            count: if has("--double") { 2 } else { 1 },
            expect: None,
        }),
        "type" => Ok(Op::Type {
            window: window()?,
            text: words
                .get(2..)
                .filter(|w| !w.is_empty())
                .ok_or_else(usage)?
                .join(" "),
            editable: false,
        }),
        "key" => {
            let keys = words
                .get(2..)
                .filter(|w| !w.is_empty())
                .ok_or_else(usage)?
                .join(" ");
            parse_keys(&keys)?;
            Ok(Op::Key {
                window: window()?,
                keys,
            })
        }
        "scroll" => {
            let at = flag("--at")
                .map(|at| {
                    let (x, y) = at.split_once(',').ok_or("--at takes X,Y")?;
                    Ok::<_, String>((number(x.trim(), "x")?, number(y.trim(), "y")?))
                })
                .transpose()?;
            Ok(Op::Scroll {
                window: window()?,
                dy: number(word(2)?, "dy")?,
                x: at.map(|a| a.0),
                y: at.map(|a| a.1),
            })
        }
        "quit" => Ok(Op::Quit {
            pid: word(1)?
                .parse()
                .map_err(|_| "quit takes a process id".to_string())?,
        }),
        "request" => Op::Request {
            window: flag("--window")
                .map(|w| {
                    w.parse()
                        .map_err(|_| "--window takes a window id".to_string())
                })
                .transpose()?,
            app: flag("--app").map(str::to_string),
            pid: pid(flag("--pid"))?,
            reason: flag("--reason")
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(str::to_string),
        }
        .validated(),
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn the_command_line_reads_each_op() {
        assert_eq!(
            parse_args(&args(
                "launch --app Calculator --wait 5 -- open -a Calculator"
            ))
            .unwrap(),
            Op::Launch {
                command: vec!["open".into(), "-a".into(), "Calculator".into()],
                cwd: None,
                app: Some("Calculator".into()),
                wait: Some(5.),
            }
        );
        assert!(parse_args(&args("launch --app X")).is_err());
        assert_eq!(
            parse_args(&args("click 42 10 20.5 --double")).unwrap(),
            Op::Click {
                window: 42,
                x: 10.,
                y: 20.5,
                button: Button::Left,
                count: 2,
                expect: None
            }
        );
        assert_eq!(
            parse_args(&args("type 42 hello world")).unwrap(),
            Op::Type {
                window: 42,
                text: "hello world".into(),
                editable: false
            }
        );
        assert!(parse_args(&args("key 42 cmd+nope+s")).is_err());
        assert_eq!(
            parse_args(&args("scroll 42 300 --at 5,6")).unwrap(),
            Op::Scroll {
                window: 42,
                x: Some(5.),
                y: Some(6.),
                dy: 300.
            }
        );
        assert_eq!(
            parse_args(&args("screenshot --app Safari")).unwrap(),
            Op::Screenshot {
                window: None,
                app: Some("Safari".into()),
                pid: None
            }
        );
        assert!(parse_args(&args("click notanid 1 2")).is_err());
        let json = r#"{"op":"click","window":7,"x":1,"y":2}"#;
        assert_eq!(
            serde_json::from_str::<Op>(json).unwrap(),
            Op::Click {
                window: 7,
                x: 1.,
                y: 2.,
                button: Button::Left,
                count: 1,
                expect: None
            }
        );
    }

    fn op(json: &str) -> Result<Op, String> {
        parse_args(&["--json".to_string(), json.to_string()])
    }

    /// The JSON agents send today reads as before: nothing is checked by
    /// name, and text goes wherever the focus is.
    #[test]
    fn today_s_click_and_type_ask_for_no_new_checks() {
        assert_eq!(
            op(r#"{"op":"click","window":7,"x":1,"y":2.5,"button":"right","count":2}"#),
            Ok(Op::Click {
                window: 7,
                x: 1.,
                y: 2.5,
                button: Button::Right,
                count: 2,
                expect: None,
            })
        );
        assert_eq!(
            op(r#"{"op":"type","window":7,"text":"hi\tthere"}"#),
            Ok(Op::Type {
                window: 7,
                text: "hi\tthere".into(),
                editable: false,
            })
        );
    }

    #[test]
    fn click_and_type_take_what_they_expect_to_find() {
        assert!(matches!(
            op(r#"{"op":"click","window":7,"x":1,"y":2,"expect":"Save"}"#),
            Ok(Op::Click { expect: Some(name), .. }) if name == "Save"
        ));
        assert!(matches!(
            op(r#"{"op":"type","window":7,"text":"a","editable":true}"#),
            Ok(Op::Type { editable: true, .. })
        ));
    }

    #[test]
    fn inspect_takes_a_whole_point_or_none_and_counts_as_input() {
        let focus_only = op(r#"{"op":"inspect","window":7}"#).unwrap();
        assert_eq!(
            focus_only,
            Op::Inspect {
                window: 7,
                x: None,
                y: None
            }
        );
        // The same approval, focus and in-front rules as a click.
        assert_eq!(focus_only.input_window(), Some(7));
        assert!(op(r#"{"op":"inspect","window":7,"x":1,"y":2}"#).is_ok());
        for half in [
            r#"{"op":"inspect","window":7,"x":1}"#,
            r#"{"op":"inspect","window":7,"y":1}"#,
        ] {
            assert!(op(half).unwrap_err().contains("x and y"), "{half}");
        }
        // JSON only: no command line word for it.
        assert!(parse_args(&args("inspect 7 1 2")).is_err());
    }

    #[test]
    fn inspect_answers_the_control_and_the_focus() {
        let control = Control {
            name: Some("Send".into()),
            role: "button".into(),
            context: None,
        };
        let focus = Focus {
            editable: Some(true),
            role: Some("edit".into()),
        };
        assert_eq!(
            inspected(Some(control), focus),
            json!({"ok": {
                "element": {"name": "Send", "role": "button"},
                "focus": {"editable": true, "role": "edit"},
            }})
        );
        // Nothing the system can say.
        assert_eq!(
            inspected(None, Focus::default()),
            json!({"ok": {"element": null, "focus": {"editable": null, "role": null}}})
        );
        let nameless = Control {
            name: None,
            role: "other".into(),
            context: None,
        };
        assert_eq!(
            inspected(Some(nameless), Focus::default())["ok"]["element"],
            json!({"name": null, "role": "other"})
        );
    }

    #[test]
    fn a_nameless_control_has_no_name_and_sits_in_the_nearest_of_three_parents() {
        let named = |own: &str, above: &[&str]| {
            control_name(own.to_string(), above.iter().map(|n| n.to_string()))
        };
        let some = |name: &str| Some(name.to_string());
        assert_eq!(named("Save", &["Toolbar"]), (some("Save"), None));
        assert_eq!(named("", &[" ", "Send"]), (None, some("Send")));
        assert_eq!(named("", &["", "", "Third"]), (None, some("Third")));
        assert_eq!(named("", &["", "", "", "Fourth"]), (None, None));
        assert_eq!(named(" ", &[]), (None, None));
        // The parent's name goes out apart, never as the control's.
        let (name, context) = named(" ", &["Format"]);
        let element = inspected(
            Some(Control {
                name,
                role: "button".into(),
                context,
            }),
            Focus::default(),
        );
        assert_eq!(
            element["ok"]["element"],
            json!({"name": null, "role": "button", "context": "Format"})
        );
    }

    #[test]
    fn an_expected_click_goes_only_to_the_control_of_that_exact_name() {
        assert_eq!(finds_name("Save", Some("Save")), Ok(()));
        for found in [Some("Save as"), Some("save"), Some("Save "), None] {
            let why = finds_name("Save", found).unwrap_err();
            assert!(why.contains("nothing was clicked"), "{why}");
        }
        assert!(finds_name("", None).is_err());
    }

    #[test]
    fn text_goes_only_to_a_field_the_system_says_takes_it() {
        assert_eq!(finds_field(Some(true)), Ok(()));
        for focus in [Some(false), None] {
            let why = finds_field(focus).unwrap_err();
            assert!(why.contains("nothing more was typed"), "{why}");
        }
    }

    #[test]
    fn control_types_read_as_roles_and_say_whether_they_take_text() {
        for (id, name) in [
            (50000, "button"),
            (50002, "checkbox"),
            (50003, "combobox"),
            (50004, "edit"),
            (50005, "link"),
            (50006, "image"),
            (50007, "listitem"),
            (50011, "menuitem"),
            (50019, "tab"),
            (50020, "text"),
            (50030, "document"),
            (50032, "window"),
            (50025, "other"),
            (0, "other"),
        ] {
            assert_eq!(role(id), name, "{id}");
        }
        for id in [50003, 50004, 50030] {
            assert!(takes_text(id, None) && takes_text(id, Some(false)), "{id}");
            assert!(!takes_text(id, Some(true)), "{id}: read only");
        }
        for id in [50000, 50020, 50032, 50025] {
            assert!(
                !takes_text(id, None) && !takes_text(id, Some(false)),
                "{id}"
            );
        }
    }

    #[test]
    fn chords_read_modifiers_then_a_key() {
        let chord = parse_chord("Cmd+Shift+S").unwrap();
        assert!(chord.modifiers.cmd && chord.modifiers.shift && !chord.modifiers.ctrl);
        assert_eq!(chord.key, Key::Char('s'));
        assert_eq!(parse_chord("enter").unwrap().key, Key::Enter);
        assert_eq!(parse_chord("ctrl+F5").unwrap().key, Key::F(5));
        assert_eq!(parse_chord("/").unwrap().key, Key::Char('/'));
        assert!(parse_chord("hyper+a").is_err());
        assert!(parse_chord("abc").is_err());
        assert_eq!(parse_keys("tab tab enter").unwrap().len(), 3);
        assert!(parse_keys("  ").is_err());
    }

    fn process(parent: u32, started: u64) -> Option<Process> {
        Some(Process {
            parent: Some(parent),
            started,
        })
    }

    #[test]
    fn input_reaches_launched_apps_and_their_children_only() {
        // 100 (started at 50) launched 200, which started 300; 500 is the
        // user's.
        let table = |pid: u32| match pid {
            300 => process(200, 70),
            200 => process(100, 60),
            100 => process(1, 50),
            500 => process(1, 10),
            _ => None,
        };
        let launched = [Started { pid: 100, at: 50 }];
        assert!(may_drive(100, &launched, table));
        assert!(may_drive(300, &launched, table));
        assert!(!may_drive(500, &launched, table));
        assert!(!may_drive(500, &[], table));
        // A loop in a broken process table ends.
        assert!(!may_drive(7, &launched, |p| process(p + 1, 1)));
    }

    #[test]
    fn a_reused_pid_is_not_the_process_launch_started() {
        // The launched 100 ended and its pid now runs another program.
        let reused = |pid: u32| (pid == 100).then(|| process(1, 90)).flatten();
        assert!(!may_drive(100, &[Started { pid: 100, at: 50 }], reused));
        // The user's 500 (started at 10) names a parent, 77, that ended long
        // ago; a process launch started later got that pid: 500 isn't its
        // child.
        let table = |pid: u32| match pid {
            500 => process(77, 10),
            77 => process(1, 80),
            _ => None,
        };
        assert!(!may_drive(500, &[Started { pid: 77, at: 80 }], table));
        // A process whose start the system won't say is never one.
        assert!(!may_drive(
            100,
            &[Started { pid: 100, at: 0 }],
            |_| process(1, 0)
        ));
    }

    #[test]
    fn launch_drives_only_the_tree_it_started() {
        // Before the launch: the user's explorer, 40. Launch started 100,
        // which started 101; 120 showed up during the wait (a program the
        // command handed off to).
        let table = |pid: u32| match pid {
            40 => process(1, 5),
            100 => process(1, 50),
            101 => process(100, 51),
            120 => process(2, 55),
            _ => None,
        };
        let before = [Started { pid: 40, at: 5 }];
        let launched = [Started { pid: 100, at: 50 }];
        let new = |pid, named| new_window(pid, named, &launched, &before, 50, table);
        assert_eq!(new(101, false), NewWindow::Launched);
        // A hand-off to a program started meanwhile, even by its exact
        // name, is never taken over.
        assert_eq!(new(120, true), NewWindow::Other);
        assert_eq!(new(120, false), NewWindow::Other);
        // `launch --app explorer -- explorer.exe .`: the user's explorer.
        assert_eq!(new(40, true), NewWindow::AlreadyRunning);
        // A process whose start can't be read isn't the launch's.
        assert_eq!(
            new_window(9, true, &launched, &before, 50, |_| process(1, 0)),
            NewWindow::Other
        );
    }

    #[test]
    fn launched_terminals_and_editors_stay_drivable() {
        let own = Some("/opt/polymate/polymate");
        // An app an agent built, named like a terminal or a code editor.
        for path in [
            "/home/a/src/terminal/target/debug/terminal",
            "/home/a/src/hyper/target/release/hyper",
            "/home/a/src/code/code",
        ] {
            assert_eq!(
                route(true, Some(path), "x", own, false),
                Ok(Route::Launched),
                "{path}"
            );
        }
        for path in [
            "/usr/bin/keepassxc",
            "/usr/bin/pinentry-qt",
            r"C:\Windows\System32\mmc.exe",
        ] {
            assert!(route(true, Some(path), "x", own, false).is_err(), "{path}");
        }
        // The user's: every list.
        assert!(route(false, Some("/usr/bin/firefox"), "firefox", own, false).is_err());
        assert!(route(false, Some("/usr/bin/kitty"), "kitty", own, false).is_err());
    }

    #[test]
    fn a_browser_is_screenshots_only_however_it_started() {
        let own = None;
        for path in [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            "/usr/bin/firefox",
        ] {
            let refused = route(true, Some(path), "x", own, false).unwrap_err();
            assert!(refused.contains("gentle-browser"), "{refused}");
        }
        // From any folder: its own install folder, or one an agent built in.
        for path in [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            "/home/a/src/arc/target/debug/arc",
            "/home/a/Downloads/firefox/firefox",
        ] {
            assert!(route(true, Some(path), "x", own, false).is_err(), "{path}");
        }
        // Never-driven programs stay refused.
        assert!(route(true, Some("/home/a/src/x/keepassxc"), "x", own, false).is_err());
        // The user's browser stays refused.
        assert!(route(false, Some("/usr/bin/firefox"), "x", own, false).is_err());
    }

    #[test]
    fn launch_never_takes_over_a_hand_off_and_names_programs_exactly() {
        assert!(parse_args(&args("launch --app  -- x")).is_err());
        let blank = vec![
            "--json".to_string(),
            r#"{"op":"launch","command":["x"],"app":"  "}"#.to_string(),
        ];
        assert!(parse_args(&blank).is_err());

        let calc = Some("/System/Applications/Calculator.app/Contents/MacOS/Calculator");
        assert!(names_program("calculator", "Calculator", calc));
        assert!(names_program("Calculator.app", "", calc));
        assert!(names_program(
            "notepad.exe",
            "",
            Some(r"C:\Windows\notepad.exe")
        ));
        assert!(names_program("notepad", "Notepad", None));
        assert!(!names_program("calc", "Calculator", calc));
        assert!(!names_program("", "Calculator", calc));
        assert!(!names_program("  ", "", calc));

        // The launch began at 50; 60 started meanwhile; 45 just before.
        let table = |pid: u32| match pid {
            60 => process(2, 60),
            45 => process(2, 45),
            _ => None,
        };
        let launched = [Started { pid: 100, at: 50 }];
        assert_eq!(
            new_window(60, true, &launched, &[], 50, table),
            NewWindow::Other
        );
        assert_eq!(
            new_window(45, true, &launched, &[], 50, table),
            NewWindow::AlreadyRunning
        );
        assert_eq!(
            new_window(60, false, &launched, &[], 50, table),
            NewWindow::Other
        );
    }

    #[test]
    fn focus_is_given_time_to_move_before_the_next_look() {
        let chord = |text: &str| parse_chord(text).unwrap();
        for keys in ["tab", "shift+tab", "enter", "down", "left"] {
            assert!(moves_focus(&chord(keys)), "{keys}");
        }
        for keys in ["a", "ctrl+s", "backspace"] {
            assert!(!moves_focus(&chord(keys)), "{keys}");
        }
        assert!(piece_moves_focus("alice\t") && piece_moves_focus("go\n"));
        assert!(!piece_moves_focus("alice"));

        // Focus moves on the third look: waited for it, then a settle.
        let mut slept = std::time::Duration::ZERO;
        let mut looks = 0;
        let moved = settle_focus(
            || {
                looks += 1;
                looks >= 3
            },
            |d| slept += d,
        );
        assert!(moved);
        assert_eq!(slept, FOCUS_STEP * 2 + FOCUS_SETTLE);
        // It never moves: the whole wait, then the settle.
        let mut slept = std::time::Duration::ZERO;
        assert!(!settle_focus(|| false, |d| slept += d));
        assert!(slept >= FOCUS_WAIT + FOCUS_SETTLE, "{slept:?}");
        assert!(slept <= FOCUS_WAIT + FOCUS_SETTLE + FOCUS_STEP, "{slept:?}");
    }

    #[test]
    fn a_click_goes_only_where_the_target_window_is_on_top() {
        assert_eq!(click_lands(7, Some(7), "Notepad"), Ok(()));
        let covered = click_lands(7, Some(9), "Notepad").unwrap_err();
        assert!(covered.contains("Notepad"), "{covered}");
        // The system can't say what is under the point: goes ahead.
        assert_eq!(click_lands(7, None, "Notepad"), Ok(()));
    }

    #[test]
    fn a_console_window_of_the_user_s_is_screenshots_only() {
        let own = None;
        let python = r"C:\Python312\python.exe";
        let refused = route(false, Some(python), "python", own, true).unwrap_err();
        assert!(refused.contains("screenshots only"), "{refused}");
        assert_eq!(
            route(false, Some(python), "python", own, false),
            Ok(Route::UserApp)
        );
        assert_eq!(
            route(true, Some(python), "python", own, true),
            Ok(Route::Launched)
        );
    }

    #[test]
    fn programs_that_host_many_windows_are_known() {
        for path in [
            r"C:\Windows\explorer.exe",
            r"C:\Windows\System32\dllhost.exe",
            r"C:\Windows\System32\rundll32.exe",
            r"C:\Program Files\Java\jdk-21\bin\javaw.exe",
            "/usr/bin/java",
            r"C:\Python312\pythonw.exe",
            "/usr/bin/python3.12",
            r"C:\Program Files\nodejs\node.exe",
            r"C:\Windows\System32\wscript.exe",
            r"C:\Windows\System32\cscript.exe",
        ] {
            assert!(hosts_many(path), "{path}");
        }
        for path in [r"C:\Windows\System32\notepad.exe", "/usr/bin/pythonista"] {
            assert!(!hosts_many(path), "{path}");
        }
    }

    #[test]
    fn what_an_agent_sends_the_dialog_is_one_short_line() {
        assert_eq!(
            one_line("Untitled\n\n- Notepad\u{202E}txt.exe\t", 120),
            "Untitled - Notepad txt.exe"
        );
        let long = one_line(&"word ".repeat(100), TITLE_MAX);
        assert!(long.chars().count() <= TITLE_MAX, "{long}");
        assert!(long.ends_with('…'), "{long}");
        assert_eq!(one_line("  ", 10), "");
    }

    #[test]
    fn typing_is_checked_again_wherever_focus_may_move() {
        assert_eq!(type_segments("alice\thunter2\n"), ["alice\t", "hunter2\n"]);
        assert_eq!(type_segments("abc"), ["abc"]);
        assert_eq!(type_segments("a\r\nb"), ["a\r\n", "b"]);
        let chord = |text: &str| parse_chord(text).unwrap();
        for keys in ["h", "shift+h", "space", "ctrl+alt+e", "alt+2"] {
            assert!(types_text(&chord(keys)), "{keys}");
        }
        for keys in ["ctrl+a", "cmd+v", "enter", "tab", "f5", "ctrl+shift+s"] {
            assert!(!types_text(&chord(keys)), "{keys}");
        }
    }

    #[test]
    fn windows_are_picked_by_app_or_pid() {
        let w = |id, pid, app: &str| Window {
            id,
            pid,
            app: app.into(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
        };
        let list = [
            w(1, 10, "Finder"),
            w(2, 20, "Calculator"),
            w(3, 20, "Calculator"),
        ];
        assert_eq!(pick(&list, Some("calc"), None).map(|w| w.id), Some(2));
        assert_eq!(pick(&list, None, Some(10)).map(|w| w.id), Some(1));
        assert_eq!(pick(&list, Some("finder"), Some(20)), None);
    }

    #[test]
    fn a_request_names_one_target_and_a_short_reason() {
        assert_eq!(
            parse_args(&args("request --window 42 --reason fill")).unwrap(),
            Op::Request {
                window: Some(42),
                app: None,
                pid: None,
                reason: Some("fill".into())
            }
        );
        assert_eq!(
            parse_args(&args("request --app Notepad")).unwrap(),
            Op::Request {
                window: None,
                app: Some("Notepad".into()),
                pid: None,
                reason: None
            }
        );
        assert!(parse_args(&args("request")).is_err());
        assert!(parse_args(&args("request --window 1 --pid 2")).is_err());
        assert!(parse_args(&args("request --pid nope")).is_err());
        let long = format!("request --pid 7 --reason {}", "x".repeat(REASON_MAX + 1));
        assert!(parse_args(&args(&long)).is_err());
        // The JSON form is checked the same way.
        let both = vec![
            "--json".to_string(),
            r#"{"op":"request","window":1,"app":"x"}"#.to_string(),
        ];
        assert!(parse_args(&both).is_err());
        let one = vec![
            "--json".to_string(),
            r#"{"op":"request","pid":9}"#.to_string(),
        ];
        assert!(matches!(
            parse_args(&one).unwrap(),
            Op::Request { pid: Some(9), .. }
        ));
        assert_eq!(
            Op::Request {
                window: Some(1),
                app: None,
                pid: None,
                reason: None
            }
            .input_window(),
            None
        );
    }

    #[test]
    fn programs_are_known_by_their_executable() {
        let own = Some(r"C:\Program Files\Polymate\polymate.exe");
        let kind = |path: &str| program_kind(path, own);
        assert_eq!(
            kind(r"c:\program files\polymate\POLYMATE.EXE"),
            Program::Own
        );
        assert_eq!(kind("C:/Program Files/Polymate/polymate.exe"), Program::Own);
        // Another build of Polymate (one an agent is working on) is not.
        assert_eq!(
            kind(r"D:\src\polymate\target\debug\polymate.exe"),
            Program::Other
        );
        for path in [
            r"C:\Windows\System32\consent.exe",
            r"C:\Windows\System32\CredentialUIBroker.exe",
            r"C:\Windows\System32\LogonUI.exe",
            "/System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent",
            "/System/Library/Frameworks/LocalAuthentication.framework/Support/coreauthd",
            "/System/Library/CoreServices/loginwindow.app/Contents/MacOS/loginwindow",
            "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1",
            "/usr/lib/x86_64-linux-gnu/libexec/polkit-kde-authentication-agent-1",
            "/usr/bin/lxpolkit",
        ] {
            assert_eq!(kind(path), Program::Security, "{path}");
        }
        for path in [
            r"C:\Users\a\AppData\Local\1Password\app\8\1Password.exe",
            r"C:\Program Files\Bitwarden\Bitwarden.exe",
            r"C:\Program Files\KeePass Password Safe 2\KeePass.exe",
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            "/Applications/1Password.app/Contents/MacOS/1Password",
            "/usr/bin/keepassxc",
            r"C:\Program Files\LastPass\LastPass.exe",
            r"C:\Users\a\AppData\Local\Dashlane\Dashlane.exe",
        ] {
            assert_eq!(kind(path), Program::PasswordManager, "{path}");
        }
        for path in [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Mozilla Firefox\firefox.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
            r"C:\Users\a\AppData\Local\Programs\Opera\opera.exe",
            r"C:\Users\a\AppData\Local\Vivaldi\Application\vivaldi.exe",
            "/Applications/Safari.app/Contents/MacOS/Safari",
            "/Applications/Arc.app/Contents/MacOS/Arc",
            "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
            "/usr/lib/firefox/firefox",
        ] {
            assert_eq!(kind(path), Program::Browser, "{path}");
        }
        for path in [
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.21\WindowsTerminal.exe",
            r"C:\Windows\System32\conhost.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            r"C:\Program Files\WezTerm\wezterm-gui.exe",
            "/usr/bin/alacritty",
            "/Applications/iTerm.app/Contents/MacOS/iTerm2",
            "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
            r"C:\Users\a\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
            r"C:\Program Files\JetBrains\IntelliJ IDEA 2025.1\bin\idea64.exe",
            "/home/a/.local/share/JetBrains/Toolbox/apps/pycharm/bin/pycharm",
        ] {
            assert_eq!(kind(path), Program::Terminal, "{path}");
        }
        for path in [
            r"C:\Windows\System32\notepad.exe",
            "/Applications/Calculator.app/Contents/MacOS/Calculator",
            "/home/a/src/chromatic/target/debug/chromatic",
            "/home/a/src/my-terminal/target/debug/my-terminal",
        ] {
            assert_eq!(kind(path), Program::Other, "{path}");
        }
        assert_eq!(program_kind("/usr/bin/gedit", None), Program::Other);
    }

    #[test]
    fn some_programs_are_never_driven_and_say_why() {
        assert!(Program::Other.refusal("Notepad").is_none());
        for kind in [
            Program::Own,
            Program::Security,
            Program::PasswordManager,
            Program::Browser,
            Program::Terminal,
            Program::Settings,
        ] {
            let why = kind.refusal("X").expect("refused");
            assert!(why.starts_with("X"), "{why}");
        }
        assert!(
            Program::Browser
                .refusal("chrome")
                .unwrap()
                .contains("gentle-browser")
        );
        assert!(Program::Terminal.refusal("pwsh").unwrap().contains("shell"));
    }

    #[test]
    fn input_routes_launched_apps_as_before_and_asks_for_the_user_s() {
        let own = Some("/opt/polymate/polymate");
        // Launched apps: as before, even when the program can't be read.
        assert_eq!(
            route(
                true,
                Some("/home/a/app/target/debug/app"),
                "app",
                own,
                false
            ),
            Ok(Route::Launched)
        );
        assert_eq!(route(true, None, "app", own, false), Ok(Route::Launched));
        // The user's: the running app decides.
        assert_eq!(
            route(false, Some("/usr/bin/gedit"), "gedit", own, false),
            Ok(Route::UserApp)
        );
        assert!(
            route(false, None, "gedit", own, false)
                .unwrap_err()
                .contains("can't tell")
        );
        // Never-driven programs, launched or not.
        assert!(route(true, Some("/usr/bin/keepassxc"), "keepassxc", own, false).is_err());
        assert!(
            route(
                false,
                Some("/opt/polymate/polymate"),
                "polymate",
                own,
                false
            )
            .is_err()
        );
        assert!(route(false, Some("/usr/bin/keepassxc"), "keepassxc", own, false).is_err());
    }

    #[test]
    fn the_user_s_apps_need_the_setting_and_an_approval() {
        let grants = [Grant {
            path: r"C:\Windows\System32\notepad.exe".into(),
            name: "notepad".into(),
        }];
        let notepad = r"c:\windows\system32\NOTEPAD.EXE";
        assert_eq!(user_app(true, &grants, notepad, "notepad"), Ok(()));
        let off = user_app(false, &grants, notepad, "notepad").unwrap_err();
        assert!(off.contains("Agents can use your apps"), "{off}");
        let other = user_app(true, &grants, r"C:\Windows\mspaint.exe", "mspaint").unwrap_err();
        assert!(other.contains("gentle-screen request"), "{other}");
        assert!(user_app(true, &[], notepad, "notepad").is_err());
        assert!(same_path("C:/A/b.exe", r"c:\a\B.EXE"));
        assert!(!same_path("/usr/bin/a", "/usr/bin/b"));
    }

    #[test]
    fn keys_that_leave_the_app_or_paste_are_told_apart() {
        let chord = |text: &str| parse_chord(text).unwrap();
        for keys in [
            "win+r",
            "cmd+d",
            "alt+tab",
            "ctrl+esc",
            "ctrl+shift+esc",
            "alt+esc",
        ] {
            assert!(leaves_app(&chord(keys), false), "{keys}");
        }
        for keys in [
            "cmd+tab",
            "cmd+space",
            "cmd+alt+esc",
            "cmd+shift+q",
            "ctrl+up",
            "ctrl+right",
        ] {
            assert!(leaves_app(&chord(keys), true), "{keys}");
        }
        for keys in ["ctrl+s", "enter", "alt+f4", "ctrl+tab", "shift+tab"] {
            assert!(!leaves_app(&chord(keys), false), "{keys}");
        }
        for keys in ["cmd+s", "cmd+w", "enter", "cmd+q"] {
            assert!(!leaves_app(&chord(keys), true), "{keys}");
        }
        assert!(
            pastes(&chord("ctrl+v")) && pastes(&chord("cmd+v")) && pastes(&chord("ctrl+shift+v"))
        );
        assert!(!pastes(&chord("v")) && !pastes(&chord("ctrl+c")));
    }

    #[test]
    fn system_shortcuts_past_the_app_are_refused_on_every_system() {
        let chord = |text: &str| parse_chord(text).unwrap();
        // Linux: a new terminal, the run dialog, Ctrl+Alt+Del, the virtual
        // consoles; Windows: shortcuts set on Start menu items.
        for keys in [
            "ctrl+alt+t",
            "alt+f2",
            "ctrl+alt+delete",
            "ctrl+alt+f1",
            "ctrl+alt+f12",
            "ctrl+alt+a",
        ] {
            assert!(leaves_app(&chord(keys), false), "{keys}");
        }
        // macOS: lock the screen.
        assert!(leaves_app(&chord("ctrl+cmd+q"), true));
        for keys in ["alt+f4", "ctrl+shift+t", "alt+f", "ctrl+f2", "f2"] {
            assert!(!leaves_app(&chord(keys), false), "{keys}");
        }
    }

    #[test]
    fn hosts_of_system_consoles_and_more_password_managers_and_browsers_are_known() {
        let kind = |path: &str| program_kind(path, None);
        for path in [
            r"C:\Windows\System32\ApplicationFrameHost.exe",
            r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe",
            r"C:\Windows\SystemApps\Microsoft.Windows.SecHealthUI_cw5n1h2txyewy\SecHealthUI.exe",
            r"C:\Windows\System32\mmc.exe",
        ] {
            assert_eq!(kind(path), Program::Settings, "{path}");
        }
        for path in [
            r"C:\Program Files\Proton\Pass\ProtonPass.exe",
            "/Applications/Proton Pass.app/Contents/MacOS/Proton Pass",
            "/usr/bin/proton-pass",
            r"C:\Users\a\AppData\Local\keeperpasswordmanager\keeperpasswordmanager.exe",
            "/Applications/Keeper Password Manager.app/Contents/MacOS/Keeper Password Manager",
            r"C:\Users\a\AppData\Local\authy-electron\Authy Desktop.exe",
            r"C:\Program Files\KeeWeb\KeeWeb.exe",
            "/opt/Psono/psono",
            r"C:\Program Files\Zoho Vault\Zoho Vault.exe",
        ] {
            assert_eq!(kind(path), Program::PasswordManager, "{path}");
        }
        for path in [
            r"C:\Users\a\AppData\Local\Yandex\YandexBrowser\Application\browser.exe",
            "/Applications/Yandex.app/Contents/MacOS/Yandex",
            "/usr/bin/yandex-browser",
            r"C:\Program Files\Ablaze Floorp\floorp.exe",
            r"C:\Users\a\AppData\Local\Thorium\Application\thorium.exe",
        ] {
            assert_eq!(kind(path), Program::Browser, "{path}");
        }
        for path in [
            "/usr/lib/ssh/ssh-askpass",
            "/usr/bin/ksshaskpass",
            "/usr/bin/pinentry-gtk-2",
        ] {
            assert_eq!(kind(path), Program::Security, "{path}");
        }
        // Whole words only: these are someone's own programs.
        for path in [
            "/home/a/src/taskpass/target/debug/taskpass",
            "/home/a/src/goalkeeper/goalkeeper",
            "/home/a/src/polkitty/polkitty",
            "/home/a/src/lastpassage/lastpassage",
            r"D:\tools\browser.exe",
        ] {
            assert_eq!(kind(path), Program::Other, "{path}");
        }
    }

    #[test]
    fn the_app_gets_time_for_the_user_to_answer_a_request() {
        let request = Ask::Request {
            pid: 1,
            title: String::new(),
            reason: None,
        };
        let check = Ask::Check { pid: 1 };
        assert!(answer_within(&request) >= std::time::Duration::from_secs(60));
        assert!(answer_within(&check) <= std::time::Duration::from_secs(10));
        let json = serde_json::to_value(&check).unwrap();
        assert_eq!(json, serde_json::json!({ "ask": "check", "pid": 1 }));
        assert_eq!(serde_json::from_value::<Ask>(json).unwrap(), check);
    }

    const CHROME: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";

    #[test]
    fn polydrive_may_have_the_user_s_browser_as_one_of_their_apps() {
        let own = Some(r"C:\Program Files\Polymate\polymate.exe");
        for path in [
            CHROME,
            "/usr/bin/firefox",
            "/Applications/Safari.app/Contents/MacOS/Safari",
        ] {
            assert_eq!(
                route_for(false, Some(path), "x", own, false, true),
                Ok(Route::UserApp),
                "{path}"
            );
            // Without Polydrive's word, as before.
            assert!(route_for(false, Some(path), "x", own, false, false).is_err());
            assert_eq!(
                route(false, Some(path), "x", own, false),
                route_for(false, Some(path), "x", own, false, false)
            );
            // A browser `launch` started stays screenshots only.
            let launched = route_for(true, Some(path), "x", own, false, true).unwrap_err();
            assert!(launched.contains("gentle-browser"), "{launched}");
        }
    }

    #[test]
    fn polydrive_s_word_opens_no_other_list() {
        let own = Some(r"C:\Program Files\Polymate\polymate.exe");
        for path in [
            r"C:\Program Files\Polymate\polymate.exe",
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            r"C:\Windows\System32\consent.exe",
            r"C:\Windows\System32\SystemSettings.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Users\a\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            "/usr/bin/kitty",
        ] {
            for launched in [false, true] {
                assert_eq!(
                    route_for(launched, Some(path), "x", own, false, true),
                    route_for(launched, Some(path), "x", own, false, false),
                    "{path}"
                );
            }
            assert!(
                route_for(false, Some(path), "x", own, false, true).is_err(),
                "{path}"
            );
        }
        // A console window, and a program that can't be read.
        assert!(route_for(false, Some(r"C:\tools\x.exe"), "x", own, true, true).is_err());
        assert!(route_for(false, None, "x", own, false, true).is_err());
        assert_eq!(
            Program::Browser.refusal_for("Chrome", true),
            None,
            "the browser is the user's app"
        );
        for kind in [
            Program::Own,
            Program::Security,
            Program::PasswordManager,
            Program::Terminal,
            Program::Settings,
        ] {
            assert_eq!(kind.refusal_for("x", true), kind.refusal("x"), "{kind:?}");
        }
    }

    #[test]
    fn a_token_matches_only_exactly() {
        let token = "0123456789abcdef0123456789abcdef";
        assert!(token_matches(token, token));
        assert!(!token_matches(token, "0123456789abcdef0123456789abcdeF"));
        assert!(!token_matches(token, "0123456789abcdef0123456789abcde"));
        assert!(!token_matches(token, &format!("{token}0")));
        assert!(!token_matches(token, ""));
        // No token made yet matches nothing, not even an empty one.
        assert!(!token_matches("", ""));
    }

    #[test]
    fn polydrive_s_asks_carry_its_token_and_old_asks_read_as_before() {
        let request = Ask::Request {
            pid: 3,
            title: "Inbox".into(),
            reason: None,
        };
        let vouched = Ask::Polydrive {
            token: Token("s3cret".into()),
            question: Box::new(request.clone()),
        };
        let json = serde_json::to_value(&vouched).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "ask": "polydrive",
                "token": "s3cret",
                "question": { "ask": "request", "pid": 3, "title": "Inbox", "reason": null },
            })
        );
        assert_eq!(serde_json::from_value::<Ask>(json).unwrap(), vouched);
        assert_eq!(answer_within(&vouched), answer_within(&request));
        let check = Ask::Polydrive {
            token: Token("s3cret".into()),
            question: Box::new(Ask::Check { pid: 3 }),
        };
        assert_eq!(answer_within(&check), answer_within(&Ask::Check { pid: 3 }));
        // The token never shows in a log.
        assert!(!format!("{vouched:?}").contains("s3cret"), "{vouched:?}");
        // What callers from before send.
        let old: Ask =
            serde_json::from_str(r#"{"ask":"request","pid":3,"title":"Inbox"}"#).unwrap();
        assert_eq!(old, request);
        let old: Ask = serde_json::from_str(r#"{"ask":"check","pid":3}"#).unwrap();
        assert_eq!(old, Ask::Check { pid: 3 });
    }
}
