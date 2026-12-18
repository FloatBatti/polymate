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
    /// its first window. `app` names the app when the command hands off to
    /// another process (`open -a Calculator`).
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
    },
    /// Type `text` into the window's focused field.
    Type { window: u64, text: String },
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
            | Op::Scroll { window, .. } => Some(*window),
            _ => None,
        }
    }

    /// The op, checked: a request names exactly one window, app or
    /// process, and its reason fits in the approval dialog.
    pub fn validated(self) -> Result<Op, String> {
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

/// Whether input may reach a window of `pid`: it is a process `launch`
/// started, or one of their children (`parent` names a process's parent).
/// Everything else is the user's.
pub fn may_drive(pid: u32, launched: &[u32], parent: impl Fn(u32) -> Option<u32>) -> bool {
    let mut current = Some(pid);
    // A process tree is shallow; the bound only guards a cycle.
    for _ in 0..64 {
        let Some(p) = current else {
            return false;
        };
        if launched.contains(&p) {
            return true;
        }
        if p <= 1 {
            return false;
        }
        current = parent(p).filter(|parent| *parent != p);
    }
    false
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
    /// Read only: agents drive pages with `gentle-browser`.
    Browser,
    /// Terminals and code editors, read only: agents have their own shell.
    Terminal,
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
    let containing = |list: &[&str]| any(&|n| list.iter().any(|p| n.contains(p)));
    if named(SECURITY) || containing(&["polkit", "policykit", "askpass"]) || prefixed(&["pinentry"])
    {
        Program::Security
    } else if containing(PASSWORD_MANAGERS) {
        Program::PasswordManager
    } else if named(BROWSERS) || prefixed(BROWSER_FAMILIES) {
        Program::Browser
    } else if named(TERMINALS)
        || prefixed(&["intellij idea", "visual studio code"])
        || normal(path).contains("/jetbrains/")
    {
        Program::Terminal
    } else {
        Program::Other
    }
}

/// The system's sign-in, permission and credential prompts (Windows'
/// UAC and credential dialogs and its sign-in screen, macOS's
/// authorization and keychain prompts), by executable name. Linux's polkit
/// agents, pinentry and askpass helpers are matched in [`program_kind`].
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

/// Part of a password manager's executable name.
const PASSWORD_MANAGERS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "lastpass",
    "dashlane",
    "enpass",
    "nordpass",
    "roboform",
    "proton pass",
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

impl Program {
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
        })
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
/// when it can't be read) named `name`: never for the programs
/// [`Program::refusal`] names, launched or not (`launch --app` can adopt a
/// window of a program already running); as before for an app `launch`
/// started (`launched`); otherwise only as the running app answers.
pub fn route(
    launched: bool,
    path: Option<&str>,
    name: &str,
    own: Option<&str>,
) -> Result<Route, String> {
    if let Some(why) = path.and_then(|path| program_kind(path, own).refusal(name)) {
        return Err(why);
    }
    match (launched, path) {
        (true, _) => Ok(Route::Launched),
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
/// switcher, launcher, Start menu or Spotlight, Task Manager, log out. On
/// Windows and Linux any chord with the Windows key; `mac` for macOS's.
pub fn leaves_app(chord: &Chord, mac: bool) -> bool {
    let m = chord.modifiers;
    let key = chord.key;
    if mac {
        (m.cmd && matches!(key, Key::Tab | Key::Space | Key::Escape))
            || (m.cmd && m.shift && key == Key::Char('q'))
            || (m.ctrl
                && matches!(
                    key,
                    Key::Space | Key::Up | Key::Down | Key::Left | Key::Right
                ))
    } else {
        m.cmd || (m.alt && matches!(key, Key::Tab | Key::Escape)) || (m.ctrl && key == Key::Escape)
    }
}

/// Whether `chord` pastes (`ctrl+v`, `cmd+v`): it types whatever the
/// clipboard holds.
pub fn pastes(chord: &Chord) -> bool {
    (chord.modifiers.ctrl || chord.modifiers.cmd) && chord.key == Key::Char('v')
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
}

/// How long `gentle-screen` waits for the running app's answer.
pub fn answer_within(ask: &Ask) -> std::time::Duration {
    std::time::Duration::from_secs(match ask {
        // The user reads the dialog and answers.
        Ask::Request { .. } => 180,
        Ask::Check { .. } => 5,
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

x and y are pixels of that window's screenshot. Input reaches apps `launch`
started, and an app of the user's only after `request` and their Allow
(never Polymate, password managers or sign-in prompts; browsers, terminals
and code editors only for screenshots). Answers {\"ok\": …} or {\"error\": {\"kind\", \"message\"}} (exit 1).";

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
            Ok(Op::Launch {
                command,
                cwd: flag("--cwd").map(str::to_string),
                app: flag("--app").map(str::to_string),
                wait: flag("--wait").map(|w| number(w, "--wait")).transpose()?,
            })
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
        }),
        "type" => Ok(Op::Type {
            window: window()?,
            text: words
                .get(2..)
                .filter(|w| !w.is_empty())
                .ok_or_else(usage)?
                .join(" "),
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
                count: 2
            }
        );
        assert_eq!(
            parse_args(&args("type 42 hello world")).unwrap(),
            Op::Type {
                window: 42,
                text: "hello world".into()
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
                count: 1
            }
        );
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

    #[test]
    fn input_reaches_launched_apps_and_their_children_only() {
        // 100 launched 200, which started 300; 500 is the user's.
        let parent = |pid: u32| match pid {
            300 => Some(200),
            200 => Some(100),
            100 | 500 => Some(1),
            _ => None,
        };
        assert!(may_drive(100, &[100], parent));
        assert!(may_drive(300, &[100], parent));
        assert!(!may_drive(500, &[100], parent));
        assert!(!may_drive(500, &[], parent));
        // A loop in a broken process table ends.
        assert!(!may_drive(7, &[100], |p| Some(p + 1)));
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
            route(true, Some("/home/a/app/target/debug/app"), "app", own),
            Ok(Route::Launched)
        );
        assert_eq!(route(true, None, "app", own), Ok(Route::Launched));
        // The user's: the running app decides.
        assert_eq!(
            route(false, Some("/usr/bin/gedit"), "gedit", own),
            Ok(Route::UserApp)
        );
        assert!(
            route(false, None, "gedit", own)
                .unwrap_err()
                .contains("can't tell")
        );
        // Never-driven programs, launched or not.
        assert!(route(true, Some("/usr/bin/firefox"), "firefox", own).is_err());
        assert!(route(false, Some("/opt/polymate/polymate"), "polymate", own).is_err());
        assert!(route(false, Some("/usr/bin/keepassxc"), "keepassxc", own).is_err());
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
}
