//! A session nobody uses rests: its agent stops, it stays listed, and the
//! next client to open it gets it back with its conversation. The agent is
//! a Node stand-in named by `GENTLE_SHELL_BIN`, so it runs on every system.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_polymate-server");

/// A stand-in for `gentle-shell --mode rpc`. It adds a line to `starts` as
/// it starts, with the conversation it resumes, and one to `ends` as it is
/// asked to stop. `run` and `settle` start and end a run, `job` and `done` a
/// background job, `fail` ends it failing, and `save` writes its conversation file; `new` goes on in
/// a conversation with no file, `bash` is answered once `bash-done` exists,
/// and `mode` picks its permission mode, which starts as `yolo`. Its Desktop
/// channel reads and sets that mode, each one set added to `sets`. Files in
/// its folder change what it does: `no-desktop` (it has no such channel),
/// `refuse-read`, `refuse-set`, `hold-set` (the mode is set once it is gone)
/// and `slow-end` (it takes a while to stop).
const STAND_IN: &str = r#"
const fs = require("node:fs");
const path = require("node:path");
const file = path.join(process.cwd(), "conversation.jsonl");
const told = (name) => fs.existsSync(path.join(process.cwd(), name));
const log = (name, line) => fs.appendFileSync(path.join(__dirname, name), line + "\n");
const at = process.argv.indexOf("--session");
const resumed = at < 0 ? "new" : path.basename(process.argv[at + 1]);
log("starts", resumed);
let mode = "yolo";
let sessionFile = file;
const say = (record) => process.stdout.write(JSON.stringify(record) + "\n");
const job = (status) => say({ type: "message_end", message: { role: "custom",
	details: { gentleJobs: { jobId: "1", status } } } });
const once = (ready, then) => ready() ? then() : setTimeout(() => once(ready, then), 20);
const desktop = ({ requestId, method, params }, done) => {
	const answer = (outcome) => {
		say({ type: "extension_ui_request", id: "d", method: "setWidget", widgetKey: "gentle-desktop-rpc",
			widgetLines: [JSON.stringify({ schema: "gentle-shell.desktop-rpc/v1", kind: "response", requestId, ...outcome })] });
		done();
	};
	const refused = { ok: false, error: { code: "permission_denied", message: "not now" } };
	if (method === "get_permission_mode")
		return answer(told("refuse-read") ? refused : { ok: true, data: { mode, default_mode: "yolo" } });
	if (told("refuse-set")) return answer(refused);
	once(() => !told("hold-set"), () => {
		mode = params.mode;
		log("sets", `${mode} persist=${params.persist}`);
		answer({ ok: true, data: { mode, default_mode: "yolo", persisted: false, changed: true } });
	});
};
const lines = require("node:readline").createInterface({ input: process.stdin });
lines.on("line", (line) => {
	const command = JSON.parse(line);
	let data = {};
	const done = () =>
		say({ type: "response", id: command.id, command: command.type, success: true, data });
	if (command.type === "get_messages") data = { messages: [{ role: "user", content: resumed }] };
	if (command.type === "get_state") data = { isStreaming: false, sessionFile, mode };
	if (command.type === "get_commands")
		data = { commands: told("no-desktop") ? [] : [{ name: "gentle:desktop" }] };
	if (command.type === "run") say({ type: "agent_start" });
	if (command.type === "save") fs.writeFileSync(file, "{}\n");
	if (command.type === "settle") say({ type: "agent_settled", aborted: false });
	if (command.type === "job") job("running");
	if (command.type === "done") job("exited");
	if (command.type === "new") sessionFile = undefined;
	if (command.type === "fail") process.exit(3);
	if (command.type === "mode") mode = command.mode;
	if (command.type === "bash") return once(() => told("bash-done"), done);
	const request = (command.message ?? "").split("/gentle:desktop ")[1];
	if (request) return desktop(JSON.parse(request), done);
	done();
});
let ending = false;
const end = () => {
	if (ending) return;
	ending = true;
	log("ends", "end");
	setTimeout(() => process.exit(0), told("slow-end") ? 1500 : 0);
};
lines.on("close", end);
process.on("SIGTERM", end);
"#;

/// A stand-in for Claude Code, as its server runs it: it answers its control
/// requests, saves its conversation as it takes a prompt, and adds the mode
/// it starts in to `claude-starts` and its settings to `claude-settings`,
/// with its PATH in `claude-path`.
const CLAUDE: &str = r#"
const fs = require("node:fs");
const path = require("node:path");
const option = (name) => {
	const at = process.argv.indexOf(name);
	return at < 0 ? undefined : process.argv[at + 1];
};
let mode = option("--permission-mode") ?? "default";
const id = option("--resume") ?? "c1";
fs.appendFileSync(path.join(__dirname, "claude-starts"), mode + "\n");
fs.writeFileSync(path.join(__dirname, "claude-settings"), option("--settings") ?? "");
fs.writeFileSync(path.join(__dirname, "claude-path"), process.env.PATH);
const say = (record) => process.stdout.write(JSON.stringify(record) + "\n");
const lines = require("node:readline").createInterface({ input: process.stdin });
lines.on("line", (line) => {
	const { type, request_id, request } = JSON.parse(line);
	if (type === "control_request") {
		if (request.subtype === "set_permission_mode") mode = request.mode;
		const response = { initialize: { models: [], commands: [], current_permission_mode: mode },
			get_settings: { applied: {} }, set_permission_mode: { mode } }[request.subtype] ?? {};
		return say({ type: "control_response", response: { subtype: "success", request_id, response } });
	}
	const folder = path.join(process.env.CLAUDE_CONFIG_DIR, "projects", "p");
	fs.mkdirSync(folder, { recursive: true });
	fs.appendFileSync(path.join(folder, `${id}.jsonl`), line + "\n");
	say({ type: "system", subtype: "init", session_id: id, model: "opus", permissionMode: mode });
	say({ type: "assistant", parent_tool_use_id: null, message: { id: "m1", role: "assistant",
		content: [{ type: "text", text: "ok" }] } });
	say({ type: "result", subtype: "success", is_error: false });
});
lines.on("close", () => process.exit(0));
process.on("SIGTERM", () => process.exit(0));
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
        program(&dir, "gentle-shell", "agent.js", STAND_IN);
        // Where Claude Code's own installer puts it, in a home of its own.
        program(
            &dir.join("home").join(".local").join("bin"),
            "claude",
            "claude.js",
            CLAUDE,
        );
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
            .env("GENTLE_SHELL_BIN", self.dir.join(agent))
            .env("HOME", self.dir.join("home"))
            .env("USERPROFILE", self.dir.join("home"));
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
        self.client_with(&[])
    }

    /// A client as the app joins this machine's server.
    fn app(&self) -> Connection {
        self.client_with(&["--stop-when-idle"])
    }

    fn client_with(&self, options: &[&str]) -> Connection {
        let child = self
            .command("stdio")
            .args(options)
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
        open(client, &relay::open("o", project.to_str().unwrap()))
    }

    /// Put the file `name`, which tells the stand-in what to do, in the
    /// project.
    fn tell(&self, name: &str) {
        std::fs::write(self.dir.join("project").join(name), "").unwrap();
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
        within(wait, || !self.lines("ends").is_empty())
    }

    /// Whether a server serves here: its endpoint goes with it. Joining it
    /// to ask would be one more visit.
    fn serves(&self) -> bool {
        ["server.sock", "server.port"]
            .iter()
            .any(|name| self.dir.join("state").join(name).exists())
    }

    /// Whether the server stops within `wait`.
    fn stops_within(&self, wait: Duration) -> bool {
        within(wait, || !self.serves())
    }

    /// What `sessions.json` holds; null when it is being replaced.
    fn saved(&self) -> Value {
        let file = self.dir.join("state").join("sessions.json");
        let text = std::fs::read_to_string(file).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Install `script` in `dir` as the program `name`, run by Node.
fn program(dir: &Path, name: &str, file: &str, script: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(file), script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let program = dir.join(name);
        let script = format!("#!/bin/sh\nexec node \"$(dirname \"$0\")/{file}\" \"$@\"\n");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    std::fs::write(
        dir.join(format!("{name}.cmd")),
        format!("@node \"%~dp0{file}\" %*\r\n"),
    )
    .unwrap();
}

/// Whether `done` comes true within `wait`.
fn within(wait: Duration, done: impl Fn() -> bool) -> bool {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The session the `open` message starts, attached: its id.
fn open(client: &Connection, message: &Value) -> String {
    client.send(message).unwrap();
    let session = next(client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(client, "snapshot");
    session
}

/// The session list, as the server answers it now: once it does, it has
/// acted on everything `client` sent before.
fn list(client: &Connection) -> Value {
    client.send(&json!({"type": "list"})).unwrap();
    next(client, "sessions")["sessions"].take()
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
    ask_with(client, session, json!({"type": command}));
}

fn ask_with(client: &Connection, session: &str, command: Value) {
    client.send(&relay::request(session, "r", command)).unwrap();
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

/// A restart and an attach of a resting session, its old agent still
/// stopping: one agent starts, the attach gets it, and the session stays.
#[test]
fn a_restart_and_an_attach_of_a_resting_session_start_one_agent() {
    let scratch = Scratch::new("race", "1");
    scratch.tell("slow-end");
    let app = scratch.client();
    let session = scratch.open(&app);
    drop(app);
    assert!(scratch.ends_within(RESTS));

    let (app, phone) = (scratch.client(), scratch.client());
    let project = scratch.dir.join("project");
    app.send(&relay::restart(
        &session,
        project.to_str().unwrap(),
        None,
        None,
    ))
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    phone.send(&relay::attach(&session)).unwrap();
    next(&phone, "snapshot");
    // Time for an agent too many to stop, and take the session with it.
    std::thread::sleep(Duration::from_secs(2));
    let listed = list(&phone);
    assert_eq!(listed[0]["id"], session, "{listed}");
    assert_eq!(listed[0]["state"], "idle", "{listed}");
    assert_eq!(scratch.lines("starts").len(), 2, "its first, and one more");
    assert_eq!(scratch.lines("ends").len(), 1, "one still runs");
    ask(&phone, &session, "run");
}

/// A session closed without undo while it restarts: whoever followed it is
/// told, as when its agent stops, instead of waiting for it for good.
#[test]
fn a_close_during_a_restart_tells_who_followed_it() {
    let scratch = Scratch::new("gone", "0");
    scratch.tell("slow-end");
    let app = scratch.client();
    let session = scratch.open(&app);
    let phone = scratch.client();
    phone.send(&relay::attach(&session)).unwrap();
    next(&phone, "snapshot");

    let other = scratch.client();
    let project = scratch.dir.join("project");
    app.send(&relay::restart(
        &session,
        project.to_str().unwrap(),
        None,
        None,
    ))
    .unwrap();
    assert!(scratch.ends_within(RESTS), "its first agent is stopping");
    other.send(&relay::close(&session)).unwrap();
    let detached = next(&phone, "detached");
    assert_eq!(detached["session"], session);
    assert_eq!(detached["reason"], "the session was closed");
    assert_eq!(list(&phone), json!([]));
}

/// It went on in another conversation, with nothing written yet: waking it
/// would go back to the one before.
#[test]
fn a_session_on_a_conversation_not_written_yet_never_rests() {
    let scratch = Scratch::new("cleared", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    for command in ["run", "save", "settle"] {
        ask(&app, &session, command);
    }
    let saved = || scratch.saved()[0]["sessionFile"].is_string();
    assert!(within(RESTS, saved));
    ask(&app, &session, "new");
    drop(app);
    assert!(!scratch.ends_within(STAYS));
}

/// A Gentle Shell session wakes in the mode it was left in, set before the
/// first snapshot and never saved as the default; after the server started
/// again too, which leaves it resting.
#[test]
fn a_session_wakes_in_the_permission_mode_it_was_left_in() {
    let scratch = Scratch::new("mode", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    ask_with(&app, &session, json!({"type": "mode", "mode": "normal"}));
    drop(app);
    assert!(scratch.ends_within(RESTS));

    let app = scratch.client();
    app.send(&relay::attach(&session)).unwrap();
    assert_eq!(next(&app, "snapshot")["state"]["mode"], "normal");
    assert_eq!(scratch.lines("sets"), ["normal persist=false"]);
    drop(app);
    let rested = || scratch.lines("ends").len() == 2;
    assert!(within(RESTS, rested));

    assert!(scratch.command("stop").output().unwrap().status.success());
    let app = scratch.client();
    assert_eq!(list(&app)[0]["id"], session);
    app.send(&relay::attach(&session)).unwrap();
    assert_eq!(next(&app, "snapshot")["state"]["mode"], "normal");
    assert_eq!(scratch.lines("sets").len(), 2);
}

/// One that doesn't say its permission mode could not be put back in it.
#[test]
fn a_session_that_does_not_say_its_permission_mode_never_rests() {
    let [refuses, has_none] = ["refuse-read", "no-desktop"].map(|told| {
        let scratch = Scratch::new(told, "1");
        scratch.tell(told);
        let app = scratch.client();
        scratch.open(&app);
        scratch
    });
    assert!(!refuses.ends_within(STAYS));
    assert!(has_none.lines("ends").is_empty());
}

/// An agent that doesn't take its mode back stops: never left running in
/// another one.
#[test]
fn a_session_whose_permission_mode_is_refused_ends_in_error() {
    let scratch = Scratch::new("refused", "1");
    scratch.tell("refuse-set");
    let app = scratch.client();
    let session = scratch.open(&app);
    drop(app);
    assert!(scratch.ends_within(RESTS));

    let app = scratch.client();
    app.send(&relay::attach(&session)).unwrap();
    let refused = loop {
        let message = plain::first_message(&app, RESTS).expect("an answer");
        assert_ne!(message["type"], "snapshot", "{message}");
        if message["type"] == "error" {
            break message;
        }
    };
    let why = refused["message"].as_str().unwrap();
    assert!(why.contains("permission mode"), "{why}");
    assert!(why.contains("not now"), "{why}");
    let listed = list(&app);
    assert_eq!(listed[0]["state"], "error", "{listed}");
    assert_eq!(scratch.lines("starts").len(), 2);
    assert_eq!(scratch.lines("ends").len(), 2, "none runs");
    assert_eq!(scratch.saved()[0]["id"], session, "and it stays saved");
}

/// A `!command` runs on after its client left.
#[test]
fn a_session_still_running_a_command_never_rests_until_it_ends() {
    let scratch = Scratch::new("bash", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    app.send(&relay::request(&session, "b", json!({"type": "bash"})))
        .unwrap();
    list(&app);
    drop(app);
    assert!(!scratch.ends_within(STAYS), "its command runs on");
    scratch.tell("bash-done");
    assert!(scratch.ends_within(RESTS), "its command ended");
}

/// The wait is from the last visit, however short.
#[test]
fn a_visit_starts_the_wait_over() {
    let scratch = Scratch::new("visit", "3");
    let app = scratch.client();
    let session = scratch.open(&app);
    app.send(&relay::detach(&session)).unwrap();
    next(&app, "detached");
    std::thread::sleep(Duration::from_millis(2200));
    app.send(&relay::attach(&session)).unwrap();
    app.send(&relay::detach(&session)).unwrap();
    next(&app, "detached");
    assert!(!scratch.ends_within(Duration::from_millis(2700)));
    assert!(scratch.ends_within(RESTS));
}

/// One slow to wake holds up neither another session nor what the same
/// client asks of it meanwhile, which waits its turn.
#[test]
fn a_session_slow_to_wake_holds_up_no_other() {
    let scratch = Scratch::new("slow", "1");
    let other = scratch.dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let app = scratch.client();
    let slow = scratch.open(&app);
    let quick = open(&app, &relay::open("o", other.to_str().unwrap()));
    drop(app);
    assert!(within(RESTS, || scratch.lines("ends").len() == 2));

    scratch.tell("hold-set");
    let app = scratch.client();
    app.send(&relay::attach(&slow)).unwrap();
    app.send(&relay::request(&slow, "early", json!({"type": "run"})))
        .unwrap();
    app.send(&relay::attach(&quick)).unwrap();
    assert_eq!(next(&app, "snapshot")["session"], quick);
    std::fs::remove_file(scratch.dir.join("project").join("hold-set")).unwrap();
    assert_eq!(next(&app, "snapshot")["session"], slow);
    assert_eq!(next(&app, "response")["id"], "early");
}

/// What a client sent a waking session is done though it left meanwhile, as
/// an app that is quit right after a prompt: nothing sends it again.
#[test]
fn what_a_client_sent_a_waking_session_is_done_after_it_leaves() {
    let scratch = Scratch::new("left", "1");
    let app = scratch.client();
    let session = scratch.open(&app);
    drop(app);
    assert!(scratch.ends_within(RESTS));

    scratch.tell("hold-set");
    let app = scratch.client();
    app.send(&relay::attach(&session)).unwrap();
    app.send(&relay::request(&session, "last", json!({"type": "save"})))
        .unwrap();
    app.send(&relay::close(&session)).unwrap();
    // Answered after them: the server has all three.
    list(&app);
    drop(app);
    std::thread::sleep(Duration::from_millis(500));
    let project = scratch.dir.join("project");
    std::fs::remove_file(project.join("hold-set")).unwrap();
    assert!(
        within(RESTS, || project.join("conversation.jsonl").exists()),
        "its request was lost"
    );
    let app = scratch.client();
    assert!(
        within(RESTS, || list(&app) == json!([])),
        "its close was lost"
    );
}

/// A restart waits for the new agent to take its mode back: meanwhile the
/// same client's other sessions go on.
#[test]
fn a_slow_restart_holds_up_no_other_session() {
    let scratch = Scratch::new("restart", "1");
    let other = scratch.dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let app = scratch.client();
    let slow = scratch.open(&app);
    let quick = open(&app, &relay::open("o", other.to_str().unwrap()));
    drop(app);
    assert!(within(RESTS, || scratch.lines("ends").len() == 2));

    scratch.tell("hold-set");
    let app = scratch.client();
    let project = scratch.dir.join("project");
    app.send(&relay::restart(
        &slow,
        project.to_str().unwrap(),
        None,
        None,
    ))
    .unwrap();
    app.send(&relay::attach(&slow)).unwrap();
    app.send(&relay::attach(&quick)).unwrap();
    assert_eq!(next(&app, "snapshot")["session"], quick);
    std::fs::remove_file(project.join("hold-set")).unwrap();
    assert_eq!(next(&app, "snapshot")["session"], slow);
    assert_eq!(scratch.lines("starts").len(), 4, "one agent each");
}

/// A Claude Code session finds the commands the app installed
/// (`gentle-screen`, …), after its own PATH: they replace no program of the
/// user's.
#[test]
fn a_claude_session_finds_the_app_s_commands() {
    let scratch = Scratch::new("commands", "0");
    let app = scratch.client();
    let commands = scratch.dir.join("toolchain").join("bin");
    let launch = relay::Launch {
        path: vec![commands.to_str().unwrap().into()],
        claude: Some(relay::ClaudeLaunch::default()),
        ..Default::default()
    };
    let project = scratch.dir.join("project");
    let session = open(
        &app,
        &relay::open_with("o", project.to_str().unwrap(), &launch, None),
    );
    ask_with(&app, &session, json!({"type": "prompt", "message": "hi"}));
    let path = std::fs::read_to_string(scratch.dir.join("home/.local/bin/claude-path")).unwrap();
    let folders: Vec<_> = std::env::split_paths(&path).collect();
    assert!(folders.len() > 1, "its own PATH stays: {path}");
    assert_eq!(folders.last(), Some(&commands), "{path}");
}

/// One saved before the app sent their folder finds them too, where the app
/// keeps them beside its instructions.
#[test]
fn a_claude_session_saved_without_the_commands_finds_them() {
    let scratch = Scratch::new("saved-commands", "0");
    let app = scratch.client();
    let data = scratch.dir.join("app data");
    let commands = data.join("toolchain").join("bin");
    std::fs::create_dir_all(&commands).unwrap();
    let told = data.join("claude-instructions.md");
    std::fs::write(&told, "the app's").unwrap();
    let launch = relay::Launch {
        claude: Some(relay::ClaudeLaunch {
            host_prompt: Some(told.to_str().unwrap().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let project = scratch.dir.join("project");
    let session = open(
        &app,
        &relay::open_with("o", project.to_str().unwrap(), &launch, None),
    );
    ask_with(&app, &session, json!({"type": "prompt", "message": "hi"}));
    let path = std::fs::read_to_string(scratch.dir.join("home/.local/bin/claude-path")).unwrap();
    assert_eq!(
        std::env::split_paths(&path).last(),
        Some(commands),
        "{path}"
    );
}

/// A Claude Code session's mode, model and effort are saved as they change,
/// with no run after, and as the server stops: it starts again in them.
#[test]
fn a_claude_session_keeps_the_mode_it_changed_to_while_idle() {
    let scratch = Scratch::new("claude", "0");
    let app = scratch.client();
    let launch = relay::Launch {
        env: vec![(
            "CLAUDE_CONFIG_DIR".into(),
            scratch.dir.join("claude").to_str().unwrap().into(),
        )],
        claude: Some(relay::ClaudeLaunch {
            mode: Some("yolo".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let project = scratch.dir.join("project");
    let session = open(
        &app,
        &relay::open_with("o", project.to_str().unwrap(), &launch, None),
    );
    let other = scratch.open(&app);
    ask_with(&app, &session, json!({"type": "prompt", "message": "hi"}));
    let saved = |field: &str| scratch.saved()[0]["launch"]["claude"][field].clone();
    assert!(within(RESTS, || saved("model") == "opus"));

    let mode = |mode: &str| json!({"type": "set_permission_mode", "mode": mode});
    ask_with(&app, &session, mode("plan"));
    assert!(within(STAYS, || saved("mode") == "plan"));
    let model = json!({"type": "set_model", "provider": "claude-code", "modelId": "sonnet"});
    ask_with(&app, &session, model);
    assert!(within(STAYS, || saved("model") == "sonnet"));
    let effort = json!({"type": "set_thinking_level", "level": "high"});
    ask_with(&app, &session, effort);
    assert!(within(STAYS, || saved("effort") == "high"));

    ask_with(&app, &session, mode("normal"));
    assert!(scratch.command("stop").output().unwrap().status.success());
    assert_eq!(saved("mode"), "normal");
    assert_eq!(scratch.saved()[1]["id"], other, "and no other is lost");

    let app = scratch.client();
    app.send(&relay::attach(&session)).unwrap();
    next(&app, "snapshot");
    let starts = std::fs::read_to_string(scratch.dir.join("home/.local/bin/claude-starts"));
    assert_eq!(starts.unwrap(), "acceptEdits\ndefault\n");

    // In a profile, the user's own global rules stay out, whole through the
    // Windows command file.
    let settings = std::fs::read_to_string(scratch.dir.join("home/.local/bin/claude-settings"));
    let settings: Value = serde_json::from_str(&settings.unwrap()).unwrap();
    let excluded = settings["claudeMdExcludes"].as_array().unwrap();
    for rules in ["/home/.claude/CLAUDE.md", "/home/.claude/rules/**"] {
        let found = excluded
            .iter()
            .any(|e| e.as_str().unwrap().ends_with(rules));
        assert!(found, "{rules} in {excluded:?}");
    }
}

/// The server the app starts goes once nobody uses it, and the next one has
/// its sessions as they were: resting, on their conversation.
#[test]
fn the_server_the_app_starts_stops_when_nobody_uses_it_and_its_sessions_come_back() {
    let scratch = Scratch::new("stop", "1");
    let app = scratch.app();
    let session = scratch.open(&app);
    for command in ["run", "save"] {
        ask(&app, &session, command);
    }
    drop(app);
    assert!(!scratch.stops_within(STAYS), "its agent works");

    let app = scratch.app();
    app.send(&relay::attach(&session)).unwrap();
    next(&app, "snapshot");
    ask(&app, &session, "settle");
    assert!(!scratch.stops_within(STAYS), "a client is here");

    drop(app);
    assert!(scratch.stops_within(RESTS), "nobody uses it");
    assert_eq!(scratch.lines("ends").len(), 1);

    let app = scratch.app();
    let listed = list(&app);
    assert_eq!(listed[0]["id"], session, "{listed}");
    assert_eq!(listed[0]["state"], "idle", "{listed}");
    assert_eq!(scratch.lines("starts"), ["new"], "it came back resting");
    app.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&app, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "conversation.jsonl");
    assert_eq!(scratch.lines("starts"), ["new", "conversation.jsonl"]);
    assert_eq!(scratch.lines("sets"), ["yolo persist=false"]);
}

/// One with nothing to run stops too, and one that was started any other
/// way, or that other devices may reach, never by itself.
#[test]
fn only_a_server_the_app_started_for_itself_stops_by_itself() {
    let empty = Scratch::new("stop-empty", "1");
    drop(empty.app());
    assert!(empty.stops_within(RESTS));

    // `start` after the app's: the person asked for one that stays.
    let made_to_stay = Scratch::new("stop-stay", "1");
    let app = made_to_stay.app();
    let started = made_to_stay.command("start").output().unwrap();
    assert!(String::from_utf8_lossy(&started.stdout).contains("already running"));
    drop(app);
    let over_ssh = Scratch::new("stop-ssh", "1");
    drop(over_ssh.client());
    let by_hand = Scratch::new("stop-start", "1");
    assert!(by_hand.command("start").output().unwrap().status.success());
    drop(by_hand.app());
    let never_rests = Scratch::new("stop-never", "0");
    drop(never_rests.app());
    let for_phones = Scratch::new("stop-web", "1");
    let state = for_phones.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("web.json"), r#"{"enabled":true,"port":47999}"#).unwrap();
    drop(for_phones.app());
    std::thread::sleep(STAYS);
    for server in [
        &made_to_stay,
        &over_ssh,
        &by_hand,
        &never_rests,
        &for_phones,
    ] {
        assert!(server.serves(), "{}", server.dir.display());
    }
}

/// A server that stops by itself loses no session: one whose agent failed
/// comes back listed so, and one whose folder is out of reach for now comes
/// back too, to wake on its conversation once the folder is there.
#[test]
fn a_server_stopping_by_itself_brings_back_failed_sessions_and_missing_folders() {
    let scratch = Scratch::new("stop-failed", "1");
    let app = scratch.app();
    let failed = scratch.open(&app);
    let resting = scratch.open(&app);
    for command in ["run", "save", "settle"] {
        ask(&app, &resting, command);
    }
    app.send(&relay::request(&failed, "f", json!({"type": "fail"})))
        .unwrap();
    let state = |client: &Connection, id: &str| {
        let listed = list(client);
        let found = listed.as_array().unwrap().iter().find(|s| s["id"] == id);
        found.map(|s| (s["state"].clone(), s["error"].clone()))
    };
    assert!(within(RESTS, || {
        state(&app, &failed).is_some_and(|(state, _)| state == "error")
    }));
    let before = state(&app, &failed).unwrap();
    drop(app);
    assert!(scratch.stops_within(RESTS));
    let starts = scratch.lines("starts").len();

    // As a drive that is out.
    let (project, away) = (scratch.dir.join("project"), scratch.dir.join("away"));
    std::fs::rename(&project, &away).unwrap();
    let app = scratch.app();
    assert_eq!(state(&app, &failed).unwrap(), before);
    assert_eq!(state(&app, &resting).unwrap().0, "idle");
    assert_eq!(scratch.lines("starts").len(), starts, "no agent started");

    std::fs::rename(&away, &project).unwrap();
    app.send(&relay::attach(&resting)).unwrap();
    let snapshot = next(&app, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "conversation.jsonl");
}

/// A client that comes as the server stops gets the next server, not a
/// closed door.
#[test]
fn a_client_that_comes_as_the_server_stops_reaches_the_next_one() {
    for start in [false, true] {
        let scratch = Scratch::new(&format!("stop-race-{start}"), "1");
        // The server waits for it, its door still open and nobody answering.
        scratch.tell("slow-end");
        let app = scratch.client();
        let session = scratch.open(&app);
        app.send(&json!({"type": "stop_server"})).unwrap();
        assert!(scratch.ends_within(RESTS));
        assert!(scratch.serves(), "it is still stopping");
        if start {
            let started = scratch.command("start").output().unwrap();
            assert!(started.status.success(), "{started:?}");
            let said = String::from_utf8_lossy(&started.stdout);
            assert!(!said.contains("already running"), "{said}");
        }
        // `client` fails without a `hello`.
        let next_app = scratch.client();
        assert_eq!(list(&next_app)[0]["id"], session);
    }
}
