//! `gentle_ui` for Claude Code tabs. Pi loads the app's `gentle-ui.ts`
//! extension; Claude Code takes tools only from MCP servers, so each Claude
//! Code tab gets `gentle-ui-mcp.mjs`, a small MCP server that runs the same
//! extension under Node, passed with `--mcp-config` (nothing is written to
//! Claude Code's folders). The config and the model's prompt are files
//! next to the server, and the tab's channel is in Claude Code's
//! environment, which the server inherits: the command line carries no
//! JSON, line break or token. Its results carry the surface in
//! `_meta.polymate.details`, which the app reads and the model never sees.
//! With Gentle Shell installed, the server also runs its design extension
//! from Gentle Shell's own package (`design_extension`): `gentle_design` and
//! `gentle_design_comments`, whose canvas the app shows from the result.
//!
//! What the user does in a panel goes back through a local channel: the app
//! listens on `127.0.0.1` (a port per tab), the server connects with the
//! tab's token, and each `/gentle-ui:event` the app sends runs the
//! extension's command, whose messages the engine writes to Claude Code.

use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::claude::Engine;
use crate::{Incoming, PiProcess, UiMethod, UiRequest};

/// The MCP server's name in the config, and so the tool's prefix.
pub const SERVER: &str = "polymate";

/// The tool as Claude Code names it.
pub const TOOL: &str = gentle_core::claude_code::GENUI_TOOL;

/// Gentle Shell's design tools as Claude Code names them.
pub const DESIGN_TOOL: &str = gentle_core::claude_code::DESIGN_TOOL;
pub const DESIGN_COMMENTS_TOOL: &str = gentle_core::claude_code::DESIGN_COMMENTS_TOOL;

/// The extension's `polymate_handoff` as Claude Code names it: served only
/// to a tab whose user let the agent hand tasks off ([`HANDOFF_ENV`]), so
/// allowing it without a prompt allows nothing to any other tab.
pub const HANDOFF_TOOL: &str = "mcp__polymate__handoff";

/// `1` when the user lets the tab's agent hand tasks off to another agent
/// (Configuration › Agent UI); the extension registers its hand-off tool
/// only then. Never set for a tab a hand-off opened.
pub const HANDOFF_ENV: &str = "POLYMATE_HANDOFF";

/// The user's rule for when to hand off, which the tool's description
/// carries.
pub const HANDOFF_WHEN_ENV: &str = "POLYMATE_HANDOFF_WHEN";

/// Where the server finds Gentle Shell's design extension
/// (`extensions/gentle-design.ts` in its npm package), when it is installed.
pub const DESIGN_ENV: &str = "POLYMATE_GENTLE_DESIGN";

/// Gentle Shell's design extension for a tab in `cwd`: in the package of the
/// Gentle Shell the app runs there, when it ships one.
pub fn design_extension(cwd: &Path) -> Option<PathBuf> {
    let spec = crate::resolve_backend(cwd).ok()?;
    let extension = crate::gentle_pi_root(&spec)?
        .join("extensions")
        .join("gentle-design.ts");
    extension.is_file().then_some(extension)
}

/// How long a tab waits for its server to connect back.
const CONNECT_WITHIN: Duration = Duration::from_secs(60);

/// How long one connection has to send its token line.
const PROOF_WITHIN: Duration = Duration::from_secs(5);

/// How long a write to the server may wait for it to read.
const SEND_WITHIN: Duration = Duration::from_secs(2);

/// The longest token line taken: `{"token":"<32 hex>"}` is 44 bytes.
const PROOF_BYTES: usize = 256;

/// The MCP config, written next to the server and the same for every tab.
const CONFIG_FILE: &str = "gentle-ui-mcp.json";

/// The two files the app writes: the MCP server and the extension it runs.
static SCRIPTS: Mutex<Option<(PathBuf, PathBuf)>> = Mutex::new(None);

/// Where the app wrote `gentle-ui-mcp.mjs` (`adapter`) and `gentle-ui.ts`
/// (`extension`); tabs started from now on get the server.
pub fn set_scripts(adapter: PathBuf, extension: PathBuf) {
    *SCRIPTS.lock().unwrap_or_else(|e| e.into_inner()) = Some((adapter, extension));
}

/// What runs a tab's server: Node and the two files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub node: PathBuf,
    pub adapter: PathBuf,
    pub extension: PathBuf,
}

/// The two files [`set_scripts`] set, as `(adapter, extension)`.
pub fn scripts() -> Option<(PathBuf, PathBuf)> {
    SCRIPTS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The server for a new tab; `None` without the files or without Node on
/// the PATH the app gives its children (the tab then has no panels).
pub fn server() -> Option<Server> {
    server_with(scripts())
}

/// [`server`] running `scripts` (`(adapter, extension)`) instead of the
/// ones [`set_scripts`] set: a server starts tabs for an app that wrote its
/// own.
pub fn server_with(scripts: Option<(PathBuf, PathBuf)>) -> Option<Server> {
    let (adapter, extension) = scripts?;
    let node = which::which_in("node", Some(crate::child_path()), ".").ok()?;
    Some(Server {
        node,
        adapter,
        extension,
    })
}

/// A tab's end of the panel-event channel, before its server connects.
pub struct Channel {
    listener: TcpListener,
    pub port: u16,
    pub token: String,
}

impl Channel {
    /// Listen on a free local port, with a fresh token.
    pub fn open() -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            port,
            token: token(),
        })
    }
}

/// 128 random bits as hex, from the standard library's randomly keyed hasher.
fn token() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let half = |salt: u64| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
        );
        hasher.finish()
    };
    format!(
        "{:016x}{:016x}",
        half(1),
        half(u64::from(std::process::id()))
    )
}

/// What a Claude Code tab's launch gains for Agent UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// Claude Code's arguments: file paths only, so no newline and no JSON
    /// go through `claude.cmd` on Windows.
    pub args: Vec<String>,
    /// Claude Code's environment, which the server it starts inherits: the
    /// tab's mode, folder, port and token, kept off the command line.
    pub env: Vec<(String, OsString)>,
}

/// Claude Code's launch for a tab in `cwd` whose Agent UI is `mode`
/// (`proactive`, `asked` or `off`): the server, the tool allowed without a
/// prompt (it only shows things in the app), and what the model is told,
/// after the app's own instructions (`host`), if any: Claude Code reads one
/// `--append-system-prompt-file`, the last. With `design`, Gentle Shell's
/// design extension, the server runs it too: its tools need no prompt
/// either (the canvas is local and the app shows it, never the system
/// browser). The config and the prompt are files written next to the
/// server; an error means they could not be written (the tab then has no
/// panels).
pub fn launch(
    server: &Server,
    channel: &Channel,
    mode: &str,
    cwd: &Path,
    host: Option<&str>,
    design: Option<&Path>,
) -> std::io::Result<Launch> {
    let dir = server
        .adapter
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| std::io::Error::other("the server has no folder"))?;
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let config = json!({"mcpServers": {(SERVER): {
        "type": "stdio",
        "command": text(&server.node),
        "args": ["--experimental-strip-types", "--no-warnings", text(&server.adapter), text(&server.extension)],
    }}});
    let config_path = dir.join(CONFIG_FILE);
    write_atomic(&config_path, &config.to_string())?;
    let policy = match mode {
        "off" | "asked" => mode,
        _ => "proactive",
    };
    let (said, app) = match host {
        Some(host) => (format!("{}\n\n{}", host.trim_end(), prompt(mode)), "-app"),
        None => (prompt(mode), ""),
    };
    let prompt_path = dir.join(format!("gentle-ui-prompt-{policy}{app}.md"));
    write_atomic(&prompt_path, &said)?;
    // The hand-off tool too: the extension serves it only to a tab whose
    // user turned the hand-off on (their consent), so nothing else has it.
    let allowed = match design {
        Some(_) => format!("{TOOL},{HANDOFF_TOOL},{DESIGN_TOOL},{DESIGN_COMMENTS_TOOL}"),
        None => format!("{TOOL},{HANDOFF_TOOL}"),
    };
    let args = vec![
        "--mcp-config".into(),
        text(&config_path),
        "--allowedTools".into(),
        allowed,
        "--append-system-prompt-file".into(),
        text(&prompt_path),
    ];
    if args.iter().any(|arg| arg.contains(['\n', '\r'])) {
        return Err(std::io::Error::other("a path holds a line break"));
    }
    let mut env: Vec<(String, OsString)> = vec![
        (gentle_core::genui::mode::ENV.into(), mode.into()),
        ("POLYMATE_GENUI_CWD".into(), cwd.as_os_str().to_owned()),
        (
            "POLYMATE_GENUI_PORT".into(),
            channel.port.to_string().into(),
        ),
        ("POLYMATE_GENUI_TOKEN".into(), channel.token.clone().into()),
    ];
    if let Some(design) = design {
        env.push((DESIGN_ENV.into(), design.as_os_str().to_owned()));
        env.push(("GENTLE_DESIGN_OPEN_BROWSER".into(), "0".into()));
    }
    Ok(Launch { args, env })
}

/// Write `content` to `path` unless it is there already, through a
/// temporary file in the same folder renamed over it: tabs launching at the
/// same time never read half a file.
fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let current = || std::fs::read(path).is_ok_and(|old| old == content.as_bytes());
    if current() {
        return Ok(());
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = std::fs::write(&temp, content).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        // Another tab may have just written the same (Windows refuses to
        // replace a file someone has open).
        if current() {
            return Ok(());
        }
    }
    written
}

/// What `gentle-ui.ts` puts first among the tool's rules in each mode
/// (`POLICY`, `OFF_RULE`): the model needs it before it loads the tool,
/// whose description carries the rest.
const PROACTIVE: [&str; 2] = [
    "Use gentle_ui on your own initiative, without being asked, whenever a surface clearly beats prose: a system with 4+ interacting parts you explain or propose → diagram (with refs to the code); calls between components over time → sequence; a schema or migration → erd; a workflow or lifecycle → state; dated work with dependencies → timeline; a plan of 4+ steps or work you are about to execute → checklist with run: true; 3+ options or items compared on 2+ attributes → table; 2+ decisions you need from the user at once → one form instead of a string of questions; numbers over time or by category → chart; multi-file or risky edits → review before writing them.",
    "Don't use gentle_ui for simple answers, one-liners, small edits, when the user wants text only, or to decorate. When a gentle_ui surface for the same thing is already open, update it instead of showing another. At most one new gentle_ui surface per reply unless the user asks for more; keep the prose around it short.",
];
const ASKED: &str = "The user wants gentle_ui surfaces only on request: use gentle_ui only when they ask for one (a diagram, table, form, chart, review… or to see, map, draw or plan something visually), or to update a surface already open; otherwise answer in text.";
const OFF_RULE: &str = "The user turned Agent UI off: gentle_ui is unavailable. Answer in text; gentle_ui surfaces earlier in the conversation are read-only for you.";
/// How plan mode ends in the app: ExitPlanMode reaches the user as a
/// dialog with the plan (`claude::Engine::asked`).
const PLAN_RULE: &str = "The user picks the permission mode in the app. In plan mode, explore without editing; when the plan is ready, call ExitPlanMode with it: the app shows it to the user, who starts you on it or keeps you planning.";

/// What fills the app's Tasks list on a Claude Code tab: Claude Code's task
/// tools are deferred, and the model hardly ever calls them unasked.
const TASKS_RULE: &str = "For work of three or more steps, keep a task list with TaskCreate and TaskUpdate (load them with ToolSearch if they are deferred): one task per TaskCreate call, with a subject and a description. Mark each task in_progress when you start it and completed when it is done: the app shows the list to the user as Tasks, so don't also show those steps as a checklist. Skip it for small requests.";

/// The system prompt's addition for Agent UI in `mode`.
pub fn prompt(mode: &str) -> String {
    // The rules are the extension's own words; the tool goes by the name
    // Claude Code knows it by.
    let named = |rule: &str| rule.replace(gentle_core::genui::TOOL, TOOL);
    let policy: Vec<String> = match mode {
        "off" => return format!("{}\n{PLAN_RULE}\n{TASKS_RULE}", named(OFF_RULE)),
        "asked" => vec![named(ASKED)],
        _ => PROACTIVE.iter().map(|rule| named(rule)).collect(),
    };
    format!(
        "The user works in the polymate desktop app, which can show interactive panels in the conversation: diagrams, sequence diagrams, data models, state machines, timelines, tables, forms, checklists, kanban boards, charts, change reviews and html pages. Its tool is `{TOOL}` (load it with ToolSearch before its first use; its description says how to use it).\n{}\n{PLAN_RULE}\n{TASKS_RULE}",
        policy.join("\n")
    )
}

/// Wait for the tab's server on `channel`, then relay: the engine sends
/// panel events down it, and every answer coming up is shown or written to
/// Claude Code. Returns when the server or the tab goes away.
pub(crate) fn serve(channel: Channel, engine: Arc<Engine>, process: Weak<PiProcess>) {
    let Some(stream) = accept(&channel) else {
        return;
    };
    let Ok(writer) = writer(&stream) else {
        return;
    };
    engine.connect_genui(writer);
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let Ok(answer) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(process) = process.upgrade() else {
            break;
        };
        for incoming in engine.genui_answer(&answer, |line| process.write(line).is_ok()) {
            if !engine.emit(incoming) {
                return;
            }
        }
    }
    engine.disconnect_genui();
}

/// The first connection that proves it is the tab's server, within
/// `CONNECT_WITHIN`; others are dropped.
fn accept(channel: &Channel) -> Option<TcpStream> {
    accept_within(channel, CONNECT_WITHIN, PROOF_WITHIN)
}

/// [`accept`] within `within`, giving each connection at most `proof`
/// (never past `within`) to send its token line, so no client holds the
/// loop.
fn accept_within(channel: &Channel, within: Duration, proof: Duration) -> Option<TcpStream> {
    channel.listener.set_nonblocking(true).ok()?;
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        match channel.listener.accept() {
            Ok((stream, _)) => {
                let until = (Instant::now() + proof).min(deadline);
                if proves(&stream, &channel.token, until) {
                    return Some(stream);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
    None
}

/// Whether `stream`'s first line is `{"token": token}`, at most
/// `PROOF_BYTES` long and read by `until`. Read a byte at a time, so
/// nothing after the line is taken from the stream.
fn proves(stream: &TcpStream, token: &str, until: Instant) -> bool {
    if stream.set_nonblocking(false).is_err() {
        return false;
    }
    let mut reader = stream;
    let mut line = Vec::with_capacity(64);
    let mut byte = [0u8; 1];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        match reader.read(&mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) if line.len() < PROOF_BYTES => line.push(byte[0]),
            // Closed, failed, timed out or too long.
            _ => return false,
        }
    }
    let proved = serde_json::from_slice::<Value>(&line).is_ok_and(|hello| hello["token"] == token);
    proved && stream.set_read_timeout(None).is_ok()
}

/// The writing end of the server's `stream`: a write the server does not
/// read within `SEND_WITHIN` fails, so a stalled server never holds the
/// thread that tells it a turn's state (the one reading Claude Code).
fn writer(stream: &TcpStream) -> std::io::Result<TcpStream> {
    let writer = stream.try_clone()?;
    writer.set_write_timeout(Some(SEND_WITHIN))?;
    Ok(writer)
}

/// One panel event for the server: the command's arguments, and whether
/// the agent is between turns (a message then starts one).
pub(crate) fn event_line(seq: u64, args: &str, idle: bool) -> Vec<u8> {
    let mut line = json!({"seq": seq, "args": args, "idle": idle})
        .to_string()
        .into_bytes();
    line.push(b'\n');
    line
}

/// The tab's turn started (`idle` false) or ended, for the server: what
/// Gentle Shell's design tools take for Pi's `isIdle`.
pub(crate) fn state_line(idle: bool) -> Vec<u8> {
    let mut line = json!({"type": "state", "idle": idle})
        .to_string()
        .into_bytes();
    line.push(b'\n');
    line
}

/// Write `line` to the server.
pub(crate) fn send(writer: &mut TcpStream, line: &[u8]) -> std::io::Result<()> {
    writer.write_all(line)?;
    writer.flush()
}

/// A widget update from the server (the outcome line the card waits for).
pub(crate) fn widget(id: String, key: &str, lines: Option<Vec<String>>) -> Incoming {
    Incoming::Ui(UiRequest {
        id,
        timeout: None,
        method: UiMethod::SetWidget {
            key: key.to_string(),
            lines,
            placement: None,
        },
    })
}

/// A notice from the server.
pub(crate) fn notice(id: String, message: String, level: Option<String>) -> Incoming {
    Incoming::Ui(UiRequest {
        id,
        timeout: None,
        method: UiMethod::Notify {
            message,
            notify_type: level,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The policy here is the extension's own, word for word.
    #[test]
    fn the_policy_matches_the_extension() {
        let extension = include_str!("../../app/src/features/genui/gentle-ui.ts");
        for rule in PROACTIVE.iter().chain([&ASKED, &OFF_RULE]) {
            assert!(extension.contains(rule), "gentle-ui.ts lost: {rule}");
        }
    }

    #[test]
    fn each_mode_tells_the_model_its_policy() {
        let named = |rule: &str| rule.replace("gentle_ui", TOOL);
        assert!(prompt("proactive").contains(&named(PROACTIVE[0])));
        assert!(prompt("asked").contains(&named(ASKED)));
        assert!(!prompt("asked").contains(&named(PROACTIVE[0])));
        assert_eq!(
            prompt("off"),
            format!(
                "{}
{PLAN_RULE}
{TASKS_RULE}",
                named(OFF_RULE)
            )
        );
        // Plan mode has no exit tool in a headless session: the model is
        // told how the app leaves it, whatever Agent UI's mode.
        for mode in ["proactive", "asked", "off"] {
            assert!(prompt(mode).contains(PLAN_RULE), "{mode}");
            // So is how to fill the app's Tasks list.
            assert!(prompt(mode).contains(TASKS_RULE), "{mode}");
        }
        // The model only ever reads the name Claude Code gives the tool.
        for mode in ["proactive", "asked", "off"] {
            let text = prompt(mode);
            assert!(text.contains(TOOL), "{mode}");
            assert!(
                !text.replace(TOOL, "").contains("gentle_ui"),
                "{mode}: {text}"
            );
        }
    }

    /// A fresh folder outside the repository for a test's files.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pi-rpc-genui-{name}-{}-{}",
            std::process::id(),
            token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The value of `key` in a launch's environment.
    fn env_of<'a>(launch: &'a Launch, key: &str) -> Option<&'a str> {
        launch
            .env
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| value.to_str())
    }

    #[test]
    fn the_server_is_passed_to_claude_code_with_its_channel() {
        let dir = scratch("launch");
        let channel = Channel::open().unwrap();
        let server = Server {
            node: PathBuf::from("node"),
            adapter: dir.join("gentle-ui-mcp.mjs"),
            extension: dir.join("gentle-ui.ts"),
        };
        let tab = launch(&server, &channel, "asked", Path::new("project"), None, None).unwrap();
        let args = &tab.args;
        assert_eq!(args[0], "--mcp-config");
        assert_eq!(Path::new(&args[1]), dir.join(CONFIG_FILE));
        let text = std::fs::read_to_string(&args[1]).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        let entry = &config["mcpServers"][SERVER];
        assert_eq!(entry["command"], "node");
        assert_eq!(entry["args"][2], server.adapter.to_str().unwrap());
        assert_eq!(entry["args"][3], server.extension.to_str().unwrap());
        // Nothing of the tab's is in the config: no environment, port or token.
        assert_eq!(entry.get("env"), None);
        assert!(!text.contains(&channel.token) && !text.contains("POLYMATE_GENUI"));
        assert_eq!(args[2], "--allowedTools");
        assert_eq!(args[3], format!("{TOOL},{HANDOFF_TOOL}"));
        assert_eq!(args[4], "--append-system-prompt-file");
        assert_eq!(std::fs::read_to_string(&args[5]).unwrap(), prompt("asked"));
        // The command line has no line break, JSON or token for `claude.cmd`.
        for arg in args {
            assert!(!arg.contains(['\n', '\r', '{', '"']), "{arg}");
            assert!(!arg.contains(&channel.token), "{arg}");
        }
        // The tab's channel is in Claude Code's environment.
        assert_eq!(env_of(&tab, "GENTLE_UI_MODE"), Some("asked"));
        assert_eq!(env_of(&tab, "POLYMATE_GENUI_CWD"), Some("project"));
        let port = channel.port.to_string();
        assert_eq!(env_of(&tab, "POLYMATE_GENUI_PORT"), Some(port.as_str()));
        assert_eq!(
            env_of(&tab, "POLYMATE_GENUI_TOKEN"),
            Some(channel.token.as_str())
        );

        // Another tab shares the config, with its own prompt and token.
        let other = Channel::open().unwrap();
        let off = launch(&server, &other, "off", Path::new("elsewhere"), None, None).unwrap();
        assert_eq!(off.args[1], args[1]);
        assert_eq!(std::fs::read_to_string(&off.args[1]).unwrap(), text);
        assert_eq!(
            std::fs::read_to_string(&off.args[5]).unwrap(),
            prompt("off")
        );
        assert_eq!(
            env_of(&off, "POLYMATE_GENUI_TOKEN"),
            Some(other.token.as_str())
        );
        // Tokens are fresh per tab.
        assert_ne!(other.token, channel.token);

        // The app's own instructions come first, in the one file Claude
        // Code reads; the panels' rules follow.
        let third = Channel::open().unwrap();
        let hosted = launch(
            &server,
            &third,
            "asked",
            Path::new("p"),
            Some(
                "App rules.
",
            ),
            None,
        )
        .unwrap();
        assert_eq!(hosted.args[4], "--append-system-prompt-file");
        let text = std::fs::read_to_string(&hosted.args[5]).unwrap();
        assert_eq!(
            text,
            format!(
                "App rules.

{}",
                prompt("asked")
            )
        );
        assert_eq!(
            std::fs::read_to_string(&args[5]).unwrap(),
            prompt("asked"),
            "a tab without them keeps its own file"
        );
        assert_eq!(channel.token.len(), 32);

        // Without a folder for the files there is no launch (and no panels).
        let nowhere = Server {
            adapter: PathBuf::from("gentle-ui-mcp.mjs"),
            ..server
        };
        assert!(
            launch(
                &nowhere,
                &channel,
                "asked",
                Path::new("project"),
                None,
                None
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With Gentle Shell installed, a tab's server also runs its design
    /// extension, named in the environment, and its tools need no prompt;
    /// the canvas never opens the system browser (the app shows it).
    #[test]
    fn a_tab_with_gentle_shell_gets_its_design_tools() {
        let dir = scratch("design-launch");
        let channel = Channel::open().unwrap();
        let server = Server {
            node: PathBuf::from("node"),
            adapter: dir.join("gentle-ui-mcp.mjs"),
            extension: dir.join("gentle-ui.ts"),
        };
        let design = dir.join("gentle-pi/extensions/gentle-design.ts");
        let tab = launch(
            &server,
            &channel,
            "asked",
            Path::new("project"),
            None,
            Some(&design),
        )
        .unwrap();
        assert_eq!(
            &tab.args[2..4],
            [
                "--allowedTools",
                &format!("{TOOL},{HANDOFF_TOOL},{DESIGN_TOOL},{DESIGN_COMMENTS_TOOL}")
            ]
        );
        assert_eq!(env_of(&tab, DESIGN_ENV), design.to_str());
        assert_eq!(env_of(&tab, "GENTLE_DESIGN_OPEN_BROWSER"), Some("0"));
        // The config stays the same for every tab.
        let plain = launch(&server, &channel, "asked", Path::new("project"), None, None).unwrap();
        assert_eq!(plain.args[1], tab.args[1]);
        assert_eq!(
            &plain.args[2..4],
            ["--allowedTools", &format!("{TOOL},{HANDOFF_TOOL}")]
        );
        assert_eq!(env_of(&plain, DESIGN_ENV), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The server starts on every Node the app accepts (22.6 and later):
    /// `stripTypeScriptTypes` (Node 22.13 and 23.2) is looked up, never
    /// imported by name, which would fail the whole module on an older one.
    #[test]
    fn the_server_imports_no_newer_node_api_by_name() {
        let source = include_str!("../../app/src/features/genui/gentle-ui-mcp.mjs");
        for line in source.lines() {
            assert!(
                !(line.trim_start().starts_with("import") && line.contains("stripTypeScriptTypes")),
                "{line}"
            );
        }
        assert!(source.contains("typeof nodeModule.stripTypeScriptTypes === \"function\""));
    }

    /// Node 22.6 or later on this machine's PATH, else `None` (the test
    /// that needs it says so and passes).
    fn node() -> Option<PathBuf> {
        let node = which::which("node").ok()?;
        let version = std::process::Command::new(&node)
            .arg("--version")
            .output()
            .ok()?;
        let version = String::from_utf8_lossy(&version.stdout);
        let mut parts = version.trim().trim_start_matches('v').split('.');
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next()?.parse().ok()?;
        (major > 22 || (major == 22 && minor >= 6)).then_some(node)
    }

    /// A design extension where Gentle Shell installs it (under
    /// `node_modules`, whose TypeScript Node does not strip itself), with
    /// what the server takes from the real one: its tools, the canvas URL in
    /// a result, a comment for the session, the prompt hint and the stop at
    /// shutdown.
    fn fake_design(root: &Path) -> PathBuf {
        let package = root.join("node_modules/gentle-pi");
        std::fs::create_dir_all(package.join("extensions")).unwrap();
        std::fs::create_dir_all(package.join("lib")).unwrap();
        std::fs::write(
            package.join("lib/gentle-design.ts"),
            "export const DESIGN_PROMPT_HINT: string = \"Gentle Design: use the gentle-design skill; call the gentle_design tool (action \\\"list\\\") first.\";\n",
        )
        .unwrap();
        let extension = package.join("extensions/gentle-design.ts");
        std::fs::write(
            &extension,
            r#"import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { Type } from "typebox";
type Pi = { registerTool(tool: unknown): void; on(event: string, handler: () => void): void; sendUserMessage(content: unknown, options?: unknown): void };
export default function gentleDesign(pi: Pi, deps: { env?: Record<string, string | undefined> } = {}): void {
	const env = deps.env ?? process.env;
	let cwd = "";
	// As the real one, it keeps the context of a call and asks it later.
	let latest: { isIdle(): boolean } | undefined;
	pi.registerTool({
		name: "gentle_design",
		description: "Drive the canvas; then call gentle_design_comments.",
		parameters: Type.Object({ action: Type.Union([Type.Literal("open"), Type.Literal("stop"), Type.Literal("idle")]), ids: Type.Optional(Type.Array(Type.String())) }),
		async execute(_id: string, params: { action: string }, _signal: unknown, _update: unknown, ctx: { cwd: string; isIdle(): boolean }) {
			if (params.action === "idle") return { content: [{ type: "text", text: "idle" }], details: { idle: ctx.isIdle(), stored: latest?.isIdle() ?? null } };
			cwd = ctx.cwd;
			latest = ctx;
			const url = "http://127.0.0.1:5000/t/d/login/";
			pi.sendUserMessage([{ type: "text", text: "Canvas comment: bigger button. Resolve it with gentle_design_comments." }, { type: "image", data: "AAAA", mimeType: "image/png" }]);
			return { content: [{ type: "text", text: `Design canvas: ${url} (gentle_design)` }], details: { url, opened: false, browserDisabled: env.GENTLE_DESIGN_OPEN_BROWSER === "0" } };
		},
	});
	pi.registerTool({ name: "gentle_design_comments", description: "Comments.", parameters: Type.Object({ action: Type.String() }), async execute() { return { content: [{ type: "text", text: "none" }], details: {} }; } });
	pi.on("session_shutdown", () => { if (cwd) writeFileSync(join(cwd, "stopped"), "yes"); });
}
"#,
        )
        .unwrap();
        extension
    }

    /// The server with Gentle Shell's design extension: its tools served as
    /// `design` and `design_comments` beside `ui`, every text naming them as
    /// Claude Code does, the design skill's hint as instructions only while
    /// the skill is installed, the canvas in `_meta`, a canvas comment sent
    /// to the app as the user's message, the turn's state as the app reports
    /// it, and the canvas stopped when the tab ends.
    #[test]
    fn the_server_runs_gentle_shells_design_and_relays_its_comments() {
        use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

        let Some(node) = node() else {
            eprintln!("skipped: Node.js 22.6+ is not on PATH");
            return;
        };
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/src/features/genui");
        let dir = scratch("design-node");
        for file in ["gentle-ui-mcp.mjs", "gentle-ui.ts"] {
            std::fs::copy(source.join(file), dir.join(file)).unwrap();
        }
        let design = fake_design(&dir);
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        // Claude Code's folder, with the design skill and without it.
        let with_skill = dir.join("claude");
        std::fs::create_dir_all(with_skill.join("skills/design")).unwrap();
        std::fs::write(
            with_skill.join("skills/design/SKILL.md"),
            "---\nname: design\n---\n",
        )
        .unwrap();
        let without_skill = dir.join("claude-bare");
        std::fs::create_dir_all(&without_skill).unwrap();
        let mcp = Server {
            node,
            adapter: dir.join("gentle-ui-mcp.mjs"),
            extension: dir.join("gentle-ui.ts"),
        };
        // Run it as Claude Code does, with Claude Code's folder `claude`.
        let start = |channel: &Channel,
                     claude: &Path|
         -> (Child, ChildStdin, BufReader<ChildStdout>) {
            let tab = launch(&mcp, channel, "proactive", &project, None, Some(&design)).unwrap();
            let config: Value =
                serde_json::from_str(&std::fs::read_to_string(&tab.args[1]).unwrap()).unwrap();
            let entry = &config["mcpServers"][SERVER];
            let mut child = Command::new(entry["command"].as_str().unwrap())
                .args(
                    entry["args"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|arg| arg.as_str().unwrap()),
                )
                .envs(tab.env.iter().map(|(key, value)| (key, value)))
                .env("CLAUDE_CONFIG_DIR", claude)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take().unwrap();
            let stdout = BufReader::new(child.stdout.take().unwrap());
            (child, stdin, stdout)
        };
        let ask = |stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>, request: Value| {
            writeln!(stdin, "{request}").unwrap();
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };

        // Without the design skill the model gets no hint about it.
        let bare = Channel::open().unwrap();
        let (mut other, mut other_in, mut other_out) = start(&bare, &without_skill);
        let started = ask(
            &mut other_in,
            &mut other_out,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        );
        assert_eq!(started["result"].get("instructions"), None, "{started}");
        drop(other_in);
        let _ = other.wait();

        let channel = Channel::open().unwrap();
        let (mut server, mut stdin, mut stdout) = start(&channel, &with_skill);
        let mut call = |request: Value| ask(&mut stdin, &mut stdout, request);

        let started =
            call(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
        let hint = started["result"]["instructions"].as_str().unwrap();
        assert!(
            hint.contains(DESIGN_TOOL) && hint.contains("the design skill"),
            "{hint}"
        );
        assert!(
            !hint.contains("gentle_design") && !hint.contains("gentle-design"),
            "{hint}"
        );
        let listed = call(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
        let tools = listed["result"]["tools"].as_array().unwrap();
        let names: Vec<_> = tools.iter().map(|tool| tool["name"].clone()).collect();
        assert_eq!(
            names,
            [json!("ui"), json!("design"), json!("design_comments")]
        );
        let described = tools[1]["description"].as_str().unwrap();
        assert!(described.contains(DESIGN_COMMENTS_TOOL), "{described}");
        assert!(!described.contains("gentle_design"), "{described}");
        assert_eq!(
            tools[1]["inputSchema"]["properties"]["action"]["anyOf"][0]["const"],
            "open"
        );

        let opened = call(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "design", "arguments": {"action": "open"}}}));
        let details = &opened["result"]["_meta"]["polymate"]["details"];
        assert_eq!(details["url"], "http://127.0.0.1:5000/t/d/login/");
        assert_eq!(
            details["browserDisabled"], true,
            "the system browser stays closed"
        );
        let text = opened["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains(DESIGN_TOOL) && !text.contains("gentle_design"),
            "{text}"
        );

        // The comment goes up the channel as the user's message.
        let link = accept(&channel).expect("the server connects with its token");
        let mut line = String::new();
        BufReader::new(link.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let message: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(message["type"], "message");
        let said = message["content"][0]["text"].as_str().unwrap();
        assert!(
            said.contains(DESIGN_COMMENTS_TOOL) && !said.contains("gentle_design"),
            "{said}"
        );
        assert_eq!(
            message["content"][1],
            json!({"type": "image", "data": "AAAA", "mimeType": "image/png"})
        );

        // Idle until the app says a turn runs, and again once it ends: in a
        // new call's context and in the one kept from the `open` call, which
        // reads the state when asked, as Pi's does.
        let mut id = 10;
        let mut idle = || {
            id += 1;
            let answer = call(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "design", "arguments": {"action": "idle"}}}));
            let details = &answer["result"]["_meta"]["polymate"]["details"];
            (details["idle"].clone(), details["stored"].clone())
        };
        assert_eq!(idle(), (json!(true), json!(true)));
        let mut writer = link.try_clone().unwrap();
        for state in [false, true] {
            writeln!(writer, "{}", json!({"type": "state", "idle": state})).unwrap();
            let heard = (0..100).any(|_| {
                if idle() == (json!(state), json!(state)) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
                false
            });
            assert!(
                heard,
                "the server takes the app's state, in kept contexts too: idle {state}"
            );
        }

        // The tab ends: the canvas stops before the server exits.
        drop(stdin);
        let _ = server.wait();
        assert_eq!(
            std::fs::read_to_string(project.join("stopped"))
                .ok()
                .as_deref(),
            Some("yes")
        );
        // A state line is no panel event: nothing answered it.
        let mut rest = String::new();
        let _ = BufReader::new(link).read_to_string(&mut rest);
        assert_eq!(rest, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real server under Node: a kanban shown by the model carries its
    /// surface in `_meta`, and a card the user moves comes back over the
    /// channel as the extension's message for the agent.
    #[test]
    fn the_server_runs_the_extension_and_relays_panel_events() {
        use std::process::{Command, Stdio};

        let Some(node) = node() else {
            eprintln!("skipped: Node.js 22.6+ is not on PATH");
            return;
        };
        // The app writes both files to its own folder; a scratch one here.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/src/features/genui");
        let dir = scratch("node");
        for file in ["gentle-ui-mcp.mjs", "gentle-ui.ts"] {
            std::fs::copy(source.join(file), dir.join(file)).unwrap();
        }
        let channel = Channel::open().unwrap();
        let tab = launch(
            &Server {
                node,
                adapter: dir.join("gentle-ui-mcp.mjs"),
                extension: dir.join("gentle-ui.ts"),
            },
            &channel,
            "proactive",
            Path::new(env!("CARGO_MANIFEST_DIR")),
            None,
            None,
        )
        .unwrap();
        // Run it as Claude Code does: the config's command, with Claude
        // Code's environment.
        let config: Value =
            serde_json::from_str(&std::fs::read_to_string(&tab.args[1]).unwrap()).unwrap();
        let entry = &config["mcpServers"][SERVER];
        let mut server = Command::new(entry["command"].as_str().unwrap())
            .args(
                entry["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap()),
            )
            .envs(tab.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = server.stdin.take().unwrap();
        let mut stdout = BufReader::new(server.stdout.take().unwrap());
        let mut call = |request: Value| {
            writeln!(stdin, "{request}").unwrap();
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };

        let listed = call(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
        let listed_tool = &listed["result"]["tools"][0];
        // Served as `ui`, and its description names it as Claude Code does.
        assert_eq!(listed_tool["name"], "ui");
        let description = listed_tool["description"].as_str().unwrap();
        assert!(description.contains(TOOL), "{description}");
        assert!(
            !description.replace(TOOL, "").contains("gentle_ui"),
            "{description}"
        );
        let spec = json!({"columns": [{"id": "todo", "label": "To do"}, {"id": "done", "label": "Done"}],
            "cards": [{"id": "login", "title": "Login", "column": "todo"}]});
        let shown = call(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "ui",
            "arguments": {"action": "show", "id": "sprint", "kind": "kanban", "title": "Sprint", "spec": spec}}}),
        );
        let details = &shown["result"]["_meta"]["polymate"]["details"];
        assert_eq!(
            (&details["id"], &details["version"], &details["kind"]),
            (&json!("sprint"), &json!(1), &json!("kanban"))
        );
        assert!(
            shown["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Sprint")
        );
        // An html page the agent names is kept as that artifact (the name
        // cleaned); a name that isn't text is refused.
        let named = call(
            json!({"jsonrpc": "2.0", "id": 90, "method": "tools/call", "params": {"name": "ui",
            "arguments": {"action": "show", "id": "budget", "kind": "html", "title": "Budget",
            "spec": {"html": "<p>budget</p>", "artifact": "  Budget   tracker "}}}}),
        );
        assert_eq!(
            named["result"]["_meta"]["polymate"]["details"]["spec"]["artifact"],
            "Budget tracker"
        );
        let unnamed = call(
            json!({"jsonrpc": "2.0", "id": 91, "method": "tools/call", "params": {"name": "ui",
            "arguments": {"action": "show", "id": "bad", "kind": "html", "title": "Bad",
            "spec": {"html": "<p>x</p>", "artifact": 3}}}}),
        );
        assert_eq!(unnamed["result"]["isError"], true, "{unnamed}");

        // The user drags Login to Done in the app.
        let mut link = accept(&channel).expect("the server connects with its token");
        let mut moved = spec.clone();
        moved["cards"][0]["column"] = json!("done");
        let args = json!({"id": "sprint", "version": 1, "changes": [{"op": "move", "card": "login", "to": "done"}],
            "summary": ["Moved Login to Done"], "spec": moved}).to_string();
        send(&mut link, &event_line(1, &args, true)).unwrap();
        let mut line = String::new();
        BufReader::new(link.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["type"], "event");
        assert_eq!(answer["seq"], 1);
        assert_eq!(answer["error"], Value::Null, "{answer}");
        let message = &answer["messages"][0];
        assert!(
            message["content"]
                .as_str()
                .unwrap()
                .contains("Moved Login to Done"),
            "{message}"
        );
        assert!(
            !message["content"].as_str().unwrap().contains("gentle_ui"),
            "the model reads the served name: {message}"
        );
        assert_eq!(message["details"]["version"], 2);
        assert_eq!(message["trigger"], true);
        let outcome: Value =
            serde_json::from_str(answer["widgets"][0]["lines"][0].as_str().unwrap()).unwrap();
        assert_eq!(
            (&outcome["ok"], &outcome["current"]),
            (&json!(true), &json!(2))
        );

        // The agent's next update builds on the user's version.
        let updated = call(
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "ui",
            "arguments": {"action": "update", "id": "sprint", "patch": {"cards": [{"id": "tests", "title": "Tests", "column": "todo"}]}}}}),
        );
        let details = &updated["result"]["_meta"]["polymate"]["details"];
        assert_eq!(details["version"], 3);
        let column = |id: &str| {
            details["spec"]["cards"]
                .as_array()
                .unwrap()
                .iter()
                .find(|card| card["id"] == id)
                .map(|card| card["column"].clone())
        };
        assert_eq!(column("login"), Some(json!("done")), "{details}");
        assert_eq!(column("tests"), Some(json!("todo")), "{details}");

        drop(stdin);
        let _ = server.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A running `gentle-ui-mcp.mjs`, spoken to as Claude Code does.
    struct Mcp {
        child: std::process::Child,
        stdin: std::process::ChildStdin,
        stdout: BufReader<std::process::ChildStdout>,
    }

    impl Mcp {
        fn send(&mut self, request: Value) {
            writeln!(self.stdin, "{request}").unwrap();
        }

        fn read(&mut self) -> Value {
            let mut line = String::new();
            self.stdout.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
        }

        fn call(&mut self, request: Value) -> Value {
            self.send(request);
            self.read()
        }

        fn end(self) {
            let Mcp {
                mut child, stdin, ..
            } = self;
            drop(stdin);
            let _ = child.wait();
        }
    }

    /// One line from the server over the app's channel.
    fn line_from(link: &TcpStream) -> Value {
        link.set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut line = String::new();
        BufReader::new(link.try_clone().unwrap())
            .read_line(&mut line)
            .expect("a line from the server");
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    /// The hand-off tool is served only to a tab the app lets hand off
    /// (`POLYMATE_HANDOFF=1`), its description carries the user's rule for
    /// when (and no cap of its own: the app keeps it). A call asks the app
    /// over the tab's channel and answers only once the app did: opened
    /// (with the hand-off id and the tab), refused (with the app's reason),
    /// or not reachable when no app answers; nothing then is queued.
    #[test]
    fn the_handoff_tool_answers_only_once_the_app_decided() {
        use std::process::{Command, Stdio};

        let Some(node) = node() else {
            eprintln!("skipped: Node.js 22.6+ is not on PATH");
            return;
        };
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/src/features/genui");
        let dir = scratch("handoff");
        for file in ["gentle-ui-mcp.mjs", "gentle-ui.ts"] {
            std::fs::copy(source.join(file), dir.join(file)).unwrap();
        }
        let tab = launch(
            &Server {
                node,
                adapter: dir.join("gentle-ui-mcp.mjs"),
                extension: dir.join("gentle-ui.ts"),
            },
            &Channel::open().unwrap(),
            "proactive",
            Path::new(env!("CARGO_MANIFEST_DIR")),
            None,
            None,
        )
        .unwrap();
        // Allowed without a prompt: only a tab whose user turned the
        // hand-off on has the tool at all.
        assert!(tab.args[3].split(',').any(|tool| tool == HANDOFF_TOOL));
        let config: Value =
            serde_json::from_str(&std::fs::read_to_string(&tab.args[1]).unwrap()).unwrap();
        let entry = config["mcpServers"][SERVER].clone();
        // The server with `extra` variables, on `channel` (none: no app).
        let start = |extra: &[(&str, &str)], channel: Option<&Channel>| {
            let mut command = Command::new(entry["command"].as_str().unwrap());
            command
                .args(
                    entry["args"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|arg| arg.as_str().unwrap()),
                )
                .envs(tab.env.iter().map(|(key, value)| (key, value)))
                .env_remove(HANDOFF_ENV)
                .env_remove(HANDOFF_WHEN_ENV)
                .envs(extra.iter().copied())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            match channel {
                Some(channel) => command
                    .env("POLYMATE_GENUI_PORT", channel.port.to_string())
                    .env("POLYMATE_GENUI_TOKEN", &channel.token),
                None => command
                    .env_remove("POLYMATE_GENUI_PORT")
                    .env_remove("POLYMATE_GENUI_TOKEN"),
            };
            let mut child = command.spawn().unwrap();
            Mcp {
                stdin: child.stdin.take().unwrap(),
                stdout: BufReader::new(child.stdout.take().unwrap()),
                child,
            }
        };
        let listed = |server: &mut Mcp| {
            let listed = server.call(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == "handoff")
                .cloned()
        };
        let task = "Goal: fix the parser. Files: src/parse.rs";
        let hand_off = |id: u64| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "handoff",
                "arguments": {"agent": "gentle", "task": task}}})
        };
        let text = |result: &Value| result["content"][0]["text"].as_str().unwrap().to_string();

        for extra in [&[][..], &[(HANDOFF_ENV, "0")][..]] {
            let mut server = start(extra, None);
            assert_eq!(listed(&mut server), None, "not served without consent");
            server.end();
        }

        // No app at all: an honest error at once, nothing queued.
        let rule = "Only when the task touches the database";
        let on = [(HANDOFF_ENV, "1"), (HANDOFF_WHEN_ENV, rule)];
        let mut alone = start(&on, None);
        assert!(listed(&mut alone).is_some());
        let result = alone.call(hand_off(2))["result"].clone();
        assert_eq!(result["isError"], true, "{result}");
        assert!(text(&result).contains("not reachable"), "{result}");
        alone.end();

        let channel = Channel::open().unwrap();
        let mut server = start(&on, Some(&channel));
        let tool = listed(&mut server).expect("served with POLYMATE_HANDOFF=1");
        let description = tool["description"].as_str().unwrap();
        assert!(description.contains(rule), "{description}");
        assert!(!description.contains("polymate_handoff"), "{description}");
        assert!(
            !description.chars().any(|c| c.is_ascii_digit()),
            "the cap is the app's: {description}"
        );
        assert_eq!(&tool["inputSchema"]["required"], &json!(["agent", "task"]));

        // The app opens the tab: the call says so, with the hand-off id
        // the result will carry and the tab's title.
        server.send(hand_off(3));
        let mut link = accept(&channel).expect("the server connects with its token");
        let asked = line_from(&link);
        assert_eq!(asked["type"], "update", "{asked}");
        let request = &asked["details"]["handoff"];
        assert_eq!(request["status"], "asking", "{asked}");
        assert_eq!(request["agent"], "gentle");
        assert_eq!(request["task"], task);
        // No clock of the agent's for the app to compare with its own.
        assert!(request.get("deadline").is_none(), "{asked}");
        let id = request["id"].as_str().expect("an id").to_string();
        assert!(id.starts_with("handoff-"), "{id}");
        let opened =
            json!({"op": "handoff", "id": id, "status": "opened", "tab": "Fix the parser"});
        send(&mut link, &event_line(1, &opened.to_string(), false)).unwrap();
        let result = server.read()["result"].clone();
        assert_ne!(result["isError"], true, "{result}");
        let said = text(&result);
        assert!(
            said.contains(&id) && said.contains("Fix the parser"),
            "{said}"
        );
        assert!(
            said.contains("later") && said.contains("new message"),
            "{said}"
        );
        let details = &result["_meta"]["polymate"]["details"]["handoff"];
        assert_eq!(details["status"], "opened");
        assert_eq!(details["id"], id.as_str());
        assert_eq!(details["tab"], "Fix the parser");
        // The answer to the app's event line.
        assert_eq!(line_from(&link)["type"], "event");

        // The app refuses: the call fails with the app's reason.
        server.send(hand_off(4));
        let asked = line_from(&link);
        let second = asked["details"]["handoff"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(second, id, "an id per call");
        let reason = "3 hand-offs are still waiting for their results.";
        let refused = json!({"op": "handoff", "id": second, "status": "refused", "reason": reason});
        send(&mut link, &event_line(2, &refused.to_string(), false)).unwrap();
        let result = server.read()["result"].clone();
        assert_eq!(result["isError"], true, "{result}");
        assert!(text(&result).contains(reason), "{result}");
        assert!(!text(&result).contains("polymate_handoff"), "{result}");
        assert_eq!(line_from(&link)["type"], "event");

        // The call is stopped before the app answered: it tells the app it
        // cancelled that id (the app closes a tab it opened for it), and
        // the agent hears the hand-off was not made.
        server.send(hand_off(6));
        let asked = line_from(&link);
        let third = asked["details"]["handoff"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        server.send(
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": {"requestId": 6}}),
        );
        let cancel = line_from(&link);
        assert_eq!(cancel["type"], "update", "{cancel}");
        assert_eq!(
            cancel["details"]["handoff"]["status"], "cancelled",
            "{cancel}"
        );
        assert_eq!(
            cancel["details"]["handoff"]["id"],
            third.as_str(),
            "{cancel}"
        );
        let result = server.read()["result"].clone();
        assert_eq!(result["isError"], true, "{result}");
        let said = text(&result);
        assert!(said.contains(&third) && said.contains("not made"), "{said}");
        assert!(!said.contains("still comes back"), "{said}");

        // The app goes away before answering: not reachable, at once.
        server.send(hand_off(5));
        let asked = line_from(&link);
        assert_eq!(asked["details"]["handoff"]["status"], "asking");
        drop(link);
        let result = server.read()["result"].clone();
        assert_eq!(result["isError"], true, "{result}");
        assert!(text(&result).contains("not reachable"), "{result}");
        server.end();

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only a connection that sends the tab's token is the server.
    #[test]
    fn the_server_must_prove_its_token() {
        let channel = Channel::open().unwrap();
        let port = channel.port;
        let token = channel.token.clone();
        let accepted = std::thread::spawn(move || accept(&channel).is_some());
        let mut stranger = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stranger.write_all(b"{\"token\":\"wrong\"}\n").unwrap();
        let mut server = TcpStream::connect(("127.0.0.1", port)).unwrap();
        server
            .write_all(format!("{{\"token\":\"{token}\"}}\n").as_bytes())
            .unwrap();
        assert!(accepted.join().unwrap());
    }

    /// A server that stops reading does not hold whoever writes to it (the
    /// thread reading Claude Code's output tells it a turn's state): the
    /// write fails after a short while instead.
    #[test]
    fn a_server_that_stops_reading_does_not_hold_the_writer() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stalled = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut writer = writer(&stream).unwrap();
        let (done, outcome) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let chunk = vec![b'x'; 1 << 20];
            let failed = (0..1024).any(|_| send(&mut writer, &chunk).is_err());
            let _ = done.send(failed);
        });
        let failed = outcome.recv_timeout(SEND_WITHIN * 10);
        assert_eq!(failed, Ok(true), "the write gives up");
        drop(stalled);
    }

    /// A line longer than a token's is refused as soon as it passes the
    /// cap, without waiting for a newline.
    #[test]
    fn an_over_long_token_line_is_refused() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.write_all(&[b'a'; 4 * PROOF_BYTES]).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let started = Instant::now();
        assert!(!proves(&stream, "token", started + Duration::from_secs(10)));
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(client);
    }

    /// A client that sends nothing holds the loop only for its proof time,
    /// and never past the deadline.
    #[test]
    fn a_silent_client_does_not_hold_the_channel() {
        let channel = Channel::open().unwrap();
        let port = channel.port;
        let token = channel.token.clone();
        let silent = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let started = Instant::now();
        let accepted = std::thread::spawn(move || {
            accept_within(&channel, Duration::from_secs(5), Duration::from_millis(300)).is_some()
        });
        let mut server = TcpStream::connect(("127.0.0.1", port)).unwrap();
        server
            .write_all(format!("{{\"token\":\"{token}\"}}\n").as_bytes())
            .unwrap();
        assert!(accepted.join().unwrap());
        assert!(started.elapsed() < Duration::from_secs(3));
        drop(silent);

        // Alone, a silent client is dropped at the deadline, not after its
        // whole proof time.
        let channel = Channel::open().unwrap();
        let silent = TcpStream::connect(("127.0.0.1", channel.port)).unwrap();
        let started = Instant::now();
        assert!(
            accept_within(
                &channel,
                Duration::from_millis(300),
                Duration::from_secs(10)
            )
            .is_none()
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(silent);
    }
}
