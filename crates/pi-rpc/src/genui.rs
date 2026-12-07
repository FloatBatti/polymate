//! `gentle_ui` for Claude Code tabs. Pi loads the app's `gentle-ui.ts`
//! extension; Claude Code takes tools only from MCP servers, so each Claude
//! Code tab gets `gentle-ui-mcp.mjs`, a small MCP server that runs the same
//! extension under Node, passed with `--mcp-config` (nothing is written to
//! Claude Code's folders). Its results carry the surface in
//! `_meta.batrix.details`, which the app reads and the model never sees.
//!
//! What the user does in a panel goes back through a local channel: the app
//! listens on `127.0.0.1` (a port per tab), the server connects with the
//! tab's token, and each `/gentle-ui:event` the app sends runs the
//! extension's command, whose messages the engine writes to Claude Code.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::claude::Engine;
use crate::{Incoming, PiProcess, UiMethod, UiRequest};

/// The MCP server's name in the config, and so the tool's prefix.
pub const SERVER: &str = "batrix";

/// The tool as Claude Code names it.
pub const TOOL: &str = gentle_core::claude_code::GENUI_TOOL;

/// How long a tab waits for its server to connect back.
const CONNECT_WITHIN: Duration = Duration::from_secs(60);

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

/// The server for a new tab; `None` without the files or without Node on
/// the PATH the app gives its children (the tab then has no panels).
pub fn server() -> Option<Server> {
    let (adapter, extension) = SCRIPTS.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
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

/// Claude Code's arguments for a tab in `cwd` whose Agent UI is `mode`
/// (`proactive`, `asked` or `off`): the server, the tool allowed without a
/// prompt (it only shows things in the app), and what the model is told.
pub fn args(server: &Server, channel: &Channel, mode: &str, cwd: &Path) -> Vec<String> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let config = json!({"mcpServers": {(SERVER): {
        "type": "stdio",
        "command": text(&server.node),
        "args": ["--experimental-strip-types", "--no-warnings", text(&server.adapter), text(&server.extension)],
        "env": {
            (gentle_core::genui::mode::ENV): mode,
            "BATRIX_GENUI_CWD": text(cwd),
            "BATRIX_GENUI_PORT": channel.port.to_string(),
            "BATRIX_GENUI_TOKEN": channel.token,
        },
    }}});
    vec![
        "--mcp-config".into(),
        config.to_string(),
        "--allowedTools".into(),
        TOOL.into(),
        "--append-system-prompt".into(),
        prompt(mode),
    ]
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

/// The system prompt's addition for Agent UI in `mode`.
pub fn prompt(mode: &str) -> String {
    let policy: Vec<&str> = match mode {
        "off" => return OFF_RULE.to_string(),
        "asked" => vec![ASKED],
        _ => PROACTIVE.to_vec(),
    };
    format!(
        "The user works in the batrix-ai desktop app, which can show interactive panels in the conversation: diagrams, sequence diagrams, data models, state machines, timelines, tables, forms, checklists, kanban boards, charts, change reviews and html pages. Its tool is gentle_ui (`{TOOL}`; load it with ToolSearch before its first use, its description says how to use it).\n{}",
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
    let Ok(writer) = stream.try_clone() else {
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
    channel.listener.set_nonblocking(true).ok()?;
    let deadline = Instant::now() + CONNECT_WITHIN;
    while Instant::now() < deadline {
        match channel.listener.accept() {
            Ok((stream, _)) => {
                if proves(&stream, &channel.token) {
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

/// Whether `stream`'s first line is `{"token": token}`, read within 5 s.
fn proves(stream: &TcpStream, token: &str) -> bool {
    let ready = stream.set_nonblocking(false).is_ok()
        && stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .is_ok();
    let mut line = String::new();
    let read = ready
        && stream
            .try_clone()
            .is_ok_and(|clone| BufReader::new(clone).read_line(&mut line).is_ok());
    let proved =
        read && serde_json::from_str::<Value>(&line).is_ok_and(|hello| hello["token"] == token);
    proved && stream.set_read_timeout(None).is_ok()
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
        assert!(prompt("proactive").contains(PROACTIVE[0]));
        assert!(prompt("proactive").contains(TOOL));
        assert!(prompt("asked").contains(ASKED) && !prompt("asked").contains(PROACTIVE[0]));
        assert_eq!(prompt("off"), OFF_RULE);
    }

    #[test]
    fn the_server_is_passed_to_claude_code_with_its_channel() {
        let channel = Channel::open().unwrap();
        let server = Server {
            node: PathBuf::from("node"),
            adapter: PathBuf::from("gentle-ui-mcp.mjs"),
            extension: PathBuf::from("gentle-ui.ts"),
        };
        let args = args(&server, &channel, "asked", Path::new("project"));
        assert_eq!(args[0], "--mcp-config");
        let config: Value = serde_json::from_str(&args[1]).unwrap();
        let entry = &config["mcpServers"][SERVER];
        assert_eq!(entry["command"], "node");
        assert_eq!(entry["args"][2], "gentle-ui-mcp.mjs");
        assert_eq!(entry["args"][3], "gentle-ui.ts");
        assert_eq!(entry["env"]["GENTLE_UI_MODE"], "asked");
        assert_eq!(entry["env"]["BATRIX_GENUI_CWD"], "project");
        assert_eq!(entry["env"]["BATRIX_GENUI_PORT"], channel.port.to_string());
        assert_eq!(entry["env"]["BATRIX_GENUI_TOKEN"], channel.token.as_str());
        assert_eq!(&args[2..4], ["--allowedTools", TOOL]);
        assert_eq!(args[4], "--append-system-prompt");
        assert_eq!(args[5], prompt("asked"));
        // Tokens are fresh per tab.
        assert_ne!(Channel::open().unwrap().token, channel.token);
        assert_eq!(channel.token.len(), 32);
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
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/src/features/genui");
        let channel = Channel::open().unwrap();
        let mut server = Command::new(node)
            .args(["--experimental-strip-types", "--no-warnings"])
            .arg(dir.join("gentle-ui-mcp.mjs"))
            .arg(dir.join("gentle-ui.ts"))
            .env("GENTLE_UI_MODE", "proactive")
            .env("BATRIX_GENUI_CWD", env!("CARGO_MANIFEST_DIR"))
            .env("BATRIX_GENUI_PORT", channel.port.to_string())
            .env("BATRIX_GENUI_TOKEN", &channel.token)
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
        assert_eq!(listed["result"]["tools"][0]["name"], "gentle_ui");
        let spec = json!({"columns": [{"id": "todo", "label": "To do"}, {"id": "done", "label": "Done"}],
            "cards": [{"id": "login", "title": "Login", "column": "todo"}]});
        let shown = call(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "gentle_ui",
            "arguments": {"action": "show", "id": "sprint", "kind": "kanban", "title": "Sprint", "spec": spec}}}),
        );
        let details = &shown["result"]["_meta"]["batrix"]["details"];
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
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "gentle_ui",
            "arguments": {"action": "update", "id": "sprint", "patch": {"cards": [{"id": "tests", "title": "Tests", "column": "todo"}]}}}}),
        );
        let details = &updated["result"]["_meta"]["batrix"]["details"];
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
}
