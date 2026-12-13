//! A session nobody uses rests: its agent stops, it stays listed, and the
//! next client to open it gets it back with its conversation. The agent is
//! a Node stand-in named by `GENTLE_SHELL_BIN`, so it runs on every system.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_polymate-server");

/// A stand-in for `gentle-shell --mode rpc`. It adds a line to `starts` as
/// it starts, with the conversation it resumes, and one to `ends` as its
/// input closes. `run` and `settle` start and end a run, `job` and `done` a
/// background job, and `save` writes its conversation file.
const STAND_IN: &str = r#"
const fs = require("node:fs");
const path = require("node:path");
const file = path.join(process.cwd(), "conversation.jsonl");
const at = process.argv.indexOf("--session");
const resumed = at < 0 ? "new" : path.basename(process.argv[at + 1]);
fs.appendFileSync(path.join(__dirname, "starts"), resumed + "\n");
const say = (record) => process.stdout.write(JSON.stringify(record) + "\n");
const job = (status) => say({ type: "message_end", message: { role: "custom",
	details: { gentleJobs: { jobId: "1", status } } } });
const lines = require("node:readline").createInterface({ input: process.stdin });
lines.on("line", (line) => {
	const command = JSON.parse(line);
	let data = {};
	if (command.type === "get_messages") data = { messages: [{ role: "user", content: resumed }] };
	if (command.type === "get_state") data = { isStreaming: false, sessionFile: file };
	if (command.type === "run") say({ type: "agent_start" });
	if (command.type === "save") fs.writeFileSync(file, "{}\n");
	if (command.type === "settle") say({ type: "agent_settled", aborted: false });
	if (command.type === "job") job("running");
	if (command.type === "done") job("exited");
	say({ type: "response", id: command.id, command: command.type, success: true, data });
});
lines.on("close", () => {
	fs.appendFileSync(path.join(__dirname, "ends"), "end\n");
	process.exit(0);
});
"#;

/// A temporary home for the server's state, the stand-in and a project; the
/// server is stopped and the folder removed when dropped.
struct Scratch {
    dir: PathBuf,
    rest: &'static str,
}

impl Scratch {
    fn new(name: &str, rest: &'static str) -> Self {
        let dir = std::env::temp_dir().join(format!("gsr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("project")).unwrap();
        std::fs::write(dir.join("agent.js"), STAND_IN).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let agent = dir.join("gentle-shell");
            let script = "#!/bin/sh\nexec node \"$(dirname \"$0\")/agent.js\" \"$@\"\n";
            std::fs::write(&agent, script).unwrap();
            std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        std::fs::write(
            dir.join("gentle-shell.cmd"),
            "@node \"%~dp0agent.js\" %*\r\n",
        )
        .unwrap();
        Self { dir, rest }
    }

    fn command(&self, arg: &str) -> Command {
        let agent = if cfg!(windows) {
            "gentle-shell.cmd"
        } else {
            "gentle-shell"
        };
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("POLYMATE_SERVER_DIR", self.dir.join("state"))
            .env("POLYMATE_SERVER_REST_SECS", self.rest)
            .env("GENTLE_SHELL_BIN", self.dir.join(agent));
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
        let child = self
            .command("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
        plain::check_hello(&hello).unwrap();
        connection
    }

    /// A session opened in the project, attached: its id.
    fn open(&self, client: &Connection) -> String {
        let project = self.dir.join("project");
        client
            .send(&relay::open("o", project.to_str().unwrap()))
            .unwrap();
        let session = next(client, "opened")["session"]
            .as_str()
            .unwrap()
            .to_string();
        client.send(&relay::attach(&session)).unwrap();
        next(client, "snapshot");
        session
    }

    /// The lines of `starts` or `ends`.
    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Whether the agent ends within `wait`.
    fn ends_within(&self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while Instant::now() < until {
            if !self.lines("ends").is_empty() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The next message of `kind` (others skipped), within twenty seconds.
fn next(connection: &Connection, kind: &str) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(20))
            .unwrap_or_else(|| panic!("no {kind} came"));
        assert_ne!(message["type"], "error", "{message}");
        if message["type"] == kind {
            return message;
        }
    }
}

fn ask(client: &Connection, session: &str, command: &str) {
    client
        .send(&relay::request(session, command, json!({"type": command})))
        .unwrap();
    next(client, "response");
}

/// Longer than a one-second rest takes, with room for a slow machine.
const RESTS: Duration = Duration::from_secs(20);
/// Long enough to see that one-second rest not happen.
const STAYS: Duration = Duration::from_secs(4);

#[test]
fn an_idle_session_rests_once_nobody_follows_it_and_wakes_on_its_conversation() {
    let scratch = Scratch::new("wake", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    for command in ["run", "save", "settle"] {
        ask(&app, &session, command);
    }
    assert!(!scratch.ends_within(STAYS), "a client follows it");

    drop(app);
    assert!(scratch.ends_within(RESTS), "nobody follows it");

    // Still listed, as idle and not as ended.
    let next_app = scratch.client();
    next_app.send(&json!({"type": "list"})).unwrap();
    let listed = next(&next_app, "sessions");
    assert_eq!(listed["sessions"][0]["id"], session);
    assert_eq!(listed["sessions"][0]["state"], "idle", "{listed}");
    assert_eq!(scratch.lines("starts"), ["new"], "listing doesn't wake it");

    // Two clients opening it together start one agent.
    let phone = scratch.client();
    next_app.send(&relay::attach(&session)).unwrap();
    phone.send(&relay::attach(&session)).unwrap();
    for client in [&next_app, &phone] {
        let snapshot = next(client, "snapshot");
        assert_eq!(snapshot["messages"][0]["content"], "conversation.jsonl");
    }
    assert_eq!(scratch.lines("starts"), ["new", "conversation.jsonl"]);
    ask(&next_app, &session, "run");
}

#[test]
fn a_session_at_work_never_rests_until_it_ends() {
    let scratch = Scratch::new("work", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    for command in ["run", "save", "job", "settle"] {
        ask(&app, &session, command);
    }
    drop(app);
    assert!(!scratch.ends_within(STAYS), "its job runs on");

    let app = scratch.client();
    app.send(&relay::attach(&session)).unwrap();
    next(&app, "snapshot");
    ask(&app, &session, "done");
    drop(app);
    assert!(scratch.ends_within(RESTS), "its job ended");
}

#[test]
fn a_conversation_with_no_file_to_resume_never_rests() {
    let scratch = Scratch::new("unsaved", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    for command in ["run", "settle"] {
        ask(&app, &session, command);
    }
    drop(app);
    assert!(!scratch.ends_within(STAYS));
}

#[test]
fn a_resting_session_closes_and_rest_can_be_turned_off() {
    let scratch = Scratch::new("close", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    drop(app);
    assert!(scratch.ends_within(RESTS));
    let app = scratch.client();
    app.send(&relay::close(&session)).unwrap();
    while next(&app, "sessions")["sessions"] != json!([]) {}
    assert_eq!(scratch.lines("starts"), ["new"]);

    let never = Scratch::new("never", "0");
    let app = never.client();
    never.open(&app);
    drop(app);
    assert!(!never.ends_within(STAYS));
}
