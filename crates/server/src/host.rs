//! The server proper: agent sessions with no window, served to clients over
//! the session relay (`pi_rpc::remote::relay`).
//!
//! A session is one `gentle-shell --mode rpc` the server started in a
//! folder a client chose (`open`). It runs until a client closes it, its
//! agent exits or the server stops; clients come and go meanwhile. The
//! server is the only reader of each agent's stream: it keeps the dialogs
//! the agent is waiting on (so the first answer, from any client, wins and
//! one that times out is resolved for everyone) and logs its stderr.
//!
//! Clients attach the way devices attach to a window's tab: a tap on the
//! agent's records (`PiProcess::tap`), a snapshot made of `get_messages`
//! and `get_state`, then every record in order, each through a forwarder
//! thread per attachment that never makes the agent or another client
//! wait. A client [`BACKLOG`] records behind is dropped. Requests go to the
//! agent with ids it numbers itself (`PiProcess::relay`), and each response
//! goes back to its client under the client's id.
//!
//! Who may connect is who can open its local endpoint (`local.rs`): a
//! socket in a folder that is the owner's alone, or on Windows a loopback
//! port whose token only the owner can read. SSH clients arrive through
//! `stdio` as that same account. With `--tailnet`, or switched on from
//! this machine (`tailnet`), the server also listens on its machine's
//! tailnet addresses and lets in whom the machine's Tailscale says the
//! caller is, when [`crate::tailnet`]'s policy allows it. A client admitted
//! as the machine's owner (this machine's programs, SSH, a paired device,
//! the owner over the tailnet) may also run a program here ([`crate::exec`])
//! and, on Unix, open a terminal here ([`crate::terminal`]), read this
//! machine's Engram the way the app's Memory does ([`crate::engram`]), and
//! list and read its files, read-only, the way the app's Files does
//! ([`crate::files`]), and sign in to model providers here, on this
//! machine's `auth.json`, the way the app's Sign in does ([`crate::login`]);
//! anyone else is refused all of them
//! ([`Via::runs_programs`]). Made host
//! (`make_host`), it keeps the owner's machine list ([`crate::role`]),
//! keeps those machines connected ([`crate::hub`]) and, switched on
//! (`--web`, or `web` from this machine), serves the phone on loopback
//! ([`crate::web`]).

use std::collections::{HashMap, VecDeque};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use pi_rpc::desktop_rpc::{self, DesktopRecord, DesktopRequest, DesktopResponse};
use pi_rpc::remote::relay::{
    self as wire, Activity, ClaudeLaunch, DeviceMessage, Launch, SessionInfo,
};
use pi_rpc::remote::{Connection, Stream, plain};
use pi_rpc::{Incoming, PiProcess, UiAnswer, UiMethod, UiRequest};
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::local;
use crate::pairing::Pairing;
use crate::paths::{self, Paths};
use crate::role::Role;
use crate::saved::{self, Saved};
use crate::tailnet::{self, Tailscale};
use crate::web;

/// How the server listens besides its socket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Listen on the machine's tailnet addresses on this port.
    pub tailnet: Option<u16>,
    /// Let in anyone Tailscale identifies, not only the machine's owner.
    pub allow_identified: bool,
    /// Serve the phone on this loopback port while this machine is host.
    pub web: Option<u16>,
    /// Serve the phone requests without `Tailscale-User-Login` too.
    pub web_local: bool,
    /// Stop once nobody uses it ([`Server::unused`]): the app starts this
    /// machine's server so, and starts it again when it opens.
    pub stop_when_idle: bool,
}

impl Options {
    /// Parse options for `run`, `start` and `install`, in any order.
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self::default();
        let port = |arg: &str, port: &str| {
            let port = port.parse::<u16>().ok().filter(|port| *port > 0);
            port.with_context(|| format!("{arg}: not a port"))
        };
        for arg in args {
            match arg.as_str() {
                "--tailnet" => options.tailnet = Some(pi_rpc::remote::tailnet::DEFAULT_PORT),
                "--tailnet-allow-identified" => options.allow_identified = true,
                "--web" => options.web = Some(web::DEFAULT_PORT),
                "--web-local" => options.web_local = true,
                "--stop-when-idle" => options.stop_when_idle = true,
                other => {
                    if let Some(given) = other.strip_prefix("--tailnet=") {
                        options.tailnet = Some(port(other, given)?);
                    } else if let Some(given) = other.strip_prefix("--web=") {
                        options.web = Some(port(other, given)?);
                    } else {
                        bail!("unknown option {other:?}; see polymate-server help");
                    }
                }
            }
        }
        if options.allow_identified && options.tailnet.is_none() {
            bail!("--tailnet-allow-identified needs --tailnet");
        }
        Ok(options)
    }

    /// The arguments that give these options again.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(port) = self.tailnet {
            args.push(format!("--tailnet={port}"));
        }
        if self.allow_identified {
            args.push("--tailnet-allow-identified".into());
        }
        if let Some(port) = self.web {
            args.push(format!("--web={port}"));
        }
        if self.web_local {
            args.push("--web-local".into());
        }
        if self.stop_when_idle {
            args.push("--stop-when-idle".into());
        }
        args
    }
}

/// Why phone access is off although it is switched on.
const NOT_HOST: &str = "this machine isn't the host: make it the host to serve phone access";

/// How often phone access switched on, on the host, but not serving (its
/// port taken) is tried again, until it serves, is switched off, the
/// machine steps down or the server stops.
const WEB_RETRY: Duration = Duration::from_secs(30);

/// How many of a session's records may wait for one client. One that falls
/// this far behind is dropped: its connection closes.
const BACKLOG: usize = 256;

/// Bytes a client may have unread before its forwarder waits for it.
const WINDOW: usize = 1024 * 1024;

/// How often a forwarder waiting on its client looks again.
const WAIT_STEP: Duration = Duration::from_millis(20);

/// Bytes of conversation one snapshot or `get_messages` answer carries at
/// most. A message may be 32 MiB and a connection may queue 64: past that
/// the connection closes, and every tab on that machine shares it, so a
/// longer conversation keeps its newest messages that fit. Small enough for
/// several tabs attaching at once to stay under the queue's bound.
const CONVERSATION_BUDGET: usize = 8 * 1024 * 1024;

/// The newest message is kept up to this size even past the budget, so a
/// tab never opens on an empty conversation while one message still fits
/// in a line.
const NEWEST_MESSAGE_LIMIT: usize = 24 * 1024 * 1024;

/// How long a tailnet listener sleeps with nothing to accept: its stop's wait.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// How often a tailnet switched on but not listening at start (Tailscale
/// not running yet) is tried again, at first and then after
/// [`TAILNET_RETRY_FAST_FOR`].
const TAILNET_RETRY: Duration = Duration::from_secs(5);
const TAILNET_RETRY_FAST_FOR: Duration = Duration::from_secs(180);
const TAILNET_RETRY_SLOW: Duration = Duration::from_secs(60);

/// How long a client has to say `hello`.
const HELLO_DEADLINE: Duration = Duration::from_secs(10);

/// How long an agent has to exit after it is asked to.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// How long a session stays idle with nobody following it before its agent
/// rests, and a server with nothing left to run stops
/// ([`Options::stop_when_idle`]): long enough for the app to restart or
/// update onto a running one.
const REST_AFTER: Duration = Duration::from_secs(60);

const NOT_ATTACHED: &str = "this client is not attached to that session";
const NO_SESSION: &str = "there is no such session";
const NOT_OWNER_EXEC: &str = "only this machine's owner may run commands on it";
const NOT_OWNER_ENGRAM: &str = "only this machine's owner may read its memory";
const NOT_OWNER_FILES: &str = "only this machine's owner may read its files";
const NOT_OWNER_LOGIN: &str = "only this machine's owner may sign in to its providers";

/// How long an agent has to say which conversation file it writes, or which
/// permission mode it is in.
const FILE_DEADLINE: Duration = Duration::from_secs(5);

/// How long a Gentle Shell woken has to take its permission mode back: it
/// answers only once it has started.
const MODE_DEADLINE: Duration = Duration::from_secs(60);

/// The commands that change what a Claude Code session starts again with
/// and that only their response tells ([`Server::remember_file`]).
const PICKS: [&str; 2] = ["set_model", "set_thinking_level"];

/// Serve at the endpoint in `paths`, and on the tailnet when `options` say
/// so, until a client asks the server to stop.
pub fn serve(paths: &Paths, options: &Options) -> Result<()> {
    paths.create()?;
    // With --tailnet it listens there or doesn't start; else as this
    // machine's programs last switched it.
    let mut switch = tailnet::Switch::load(&paths.dir);
    let tailnet = match options.tailnet {
        Some(port) => {
            let bound = listen_on_tailnet(port, options.allow_identified)?;
            // Its port is kept, for when the switch is turned on later.
            if switch.port != port {
                let kept = tailnet::Switch { port, ..switch };
                if let Err(error) = kept.save(&paths.dir) {
                    eprintln!("could not save the tailnet switch: {error:#}");
                }
            }
            switch = tailnet::Switch {
                enabled: true,
                port,
            };
            Some(bound)
        }
        None => None,
    };
    // With --web it serves the phone while host; else as last switched.
    let web_file = paths.dir.join("web.json");
    let mut web_switch = tailnet::Switch::read(&web_file, web::DEFAULT_PORT);
    if let Some(port) = options.web {
        web_switch = tailnet::Switch {
            enabled: true,
            port,
        };
        if let Err(error) = web_switch.write(&web_file) {
            eprintln!("could not save the phone access switch: {error:#}");
        }
    }
    let listener = local::Listener::bind(paths)?;
    eprintln!(
        "polymate-server {} listening at {}",
        crate::VERSION,
        listener.describe()
    );
    // Without them it still serves everything else, and says it has none.
    #[cfg(unix)]
    let terminals = crate::terminal::Terminals::start()
        .inspect_err(|error| eprintln!("serving without terminals: {error}"))
        .ok();
    #[cfg(unix)]
    let has_terminals = terminals.is_some();
    #[cfg(not(unix))]
    let has_terminals = false;
    let server = Arc::new(Server {
        paths: paths.clone(),
        state: Mutex::default(),
        counter: AtomicU64::new(0),
        pairing: Mutex::new(Pairing::load(&paths.dir, hello(has_terminals))),
        tailnet: Mutex::new(Tailnet {
            switch,
            allow_identified: options.allow_identified,
            listening: None,
            error: None,
        }),
        role: Mutex::new(Role::load(&paths.dir)),
        instance: saved::new_id(),
        hub: Mutex::default(),
        #[cfg(unix)]
        terminals,
        logins: Arc::default(),
        web: Mutex::new(Web {
            switch: web_switch,
            local: options.web_local,
            running: None,
            error: None,
            retry: None,
        }),
    });
    server.restore();
    if let Some(after) = rest_after(std::env::var("POLYMATE_SERVER_REST_SECS").ok().as_deref()) {
        server.rest_quiet_later(after, options.stop_when_idle);
    }
    server.apply_hosting(None);
    // Its own endpoint listens: the hub reaches this machine there.
    server.apply_web(None, None);
    match tailnet {
        Some(bound) => {
            let listening = server.run_tailnet(bound);
            server.tailnet.lock().unwrap().listening = Some(listening);
        }
        None if switch.enabled => {
            server.apply_tailnet(None);
            if server.tailnet.lock().unwrap().listening.is_none() {
                server.retry_tailnet();
            }
        }
        None => {}
    }
    #[cfg(windows)]
    let tray = crate::tray::wanted().then(|| crate::tray::Tray::show(server.clone()));
    let token: Option<Arc<str>> = listener.token().map(Arc::from);
    loop {
        let socket = listener.accept();
        // Counted before anything else, or the server is stopping: one that
        // comes as it stops finds it gone and starts the next (`bridge.rs`).
        let Some(visit) = server.visit() else {
            #[cfg(windows)]
            drop(tray);
            server.stop();
            break;
        };
        let Ok(socket) = socket else {
            continue;
        };
        let (server, token) = (server.clone(), token.clone());
        let spawned = std::thread::Builder::new()
            .name("client".into())
            .spawn(move || {
                let _visit = visit;
                let Ok(connection) = Connection::plain(local::relay_stream(socket), "local".into())
                else {
                    return;
                };
                // Windows: the token first, or nothing.
                if let Some(token) = token {
                    let first = plain::first_message(&connection, HELLO_DEADLINE);
                    if !first.is_some_and(|first| local::presents(&first, &token)) {
                        return;
                    }
                }
                server.admit(connection, Via::Local, None);
            });
        if let Err(error) = spawned {
            eprintln!("could not serve a client: {error}");
        }
    }
    // Dropping the listener removes the endpoint.
    drop(listener);
    eprintln!("stopped");
    Ok(())
}

/// The `hello` the server answers every client with: its version, what it
/// does (`terminals`: whether it has terminals) and the system it runs on.
/// Its pairing host answers paired devices with it as it is (`pairing.rs`);
/// the other clients' adds the machine list's role and this run's id, which
/// a paired device may not read.
pub fn hello(terminals: bool) -> Value {
    let mut hello = plain::hello();
    hello["server"] = json!(crate::VERSION);
    // `close` with `undo` keeps the agent that long (plain::closes_with_undo).
    hello["closeUndo"] = json!(true);
    // It runs `exec` for the machine's owner (plain::runs_exec), reads its
    // Engram (plain::runs_engram) and its files (plain::runs_files) for the
    // same clients, and when it has terminals (Unix) opens them for them
    // too (plain::supports_terminal_sessions).
    hello["exec"] = json!(true);
    hello["engram"] = json!(true);
    hello["files"] = json!(true);
    // It signs in to providers here for the same clients (plain::runs_login).
    hello["login"] = json!(true);
    if terminals {
        hello["terminalSessions"] = json!(true);
    }
    hello["os"] = json!(std::env::consts::OS);
    hello
}

/// The tailnet listeners bound, with who may come in that way and, when
/// MagicDNS names the machine, its address there.
type Bound = (Tailscale, tailnet::Policy, Vec<TcpListener>, Option<String>);

/// Bind `port` on each of this machine's tailnet addresses, and read who
/// may come in that way and, when MagicDNS names the machine, its address
/// there (`tailscale://<name>:<port>`).
fn listen_on_tailnet(port: u16, allow_identified: bool) -> Result<Bound> {
    let tailscale = Tailscale::find()?;
    let status = tailscale.status()?;
    let policy = tailnet::Policy::new(&status, allow_identified)?;
    let mut listeners = Vec::new();
    for ip in &status.addresses {
        let listener = TcpListener::bind((*ip, port))
            .with_context(|| format!("could not listen on {ip} port {port}"))?;
        eprintln!("listening on the tailnet at {}", listener.local_addr()?);
        // Polled, so a stop needs no caller to wake it.
        listener.set_nonblocking(true)?;
        listeners.push(listener);
    }
    eprintln!("{}", policy.describe());
    let reached = status
        .name
        .as_ref()
        .map(|name| format!("tailscale://{name}:{port}"));
    Ok((tailscale, policy, listeners, reached))
}

struct Server {
    /// Where it listens, to wake the accept loop when it stops.
    paths: Paths,
    state: Mutex<State>,
    /// Numbers clients and attachments; sessions have saved ids.
    counter: AtomicU64,
    /// Its pairing host, for devices that pair with a code.
    pairing: Mutex<Pairing>,
    tailnet: Mutex<Tailnet>,
    /// Whether it keeps the machine list.
    role: Mutex<Role>,
    /// This run of the server, in `hello`: a host tells itself by it.
    instance: String,
    /// While host, its machines kept connected.
    hub: Mutex<Option<Arc<Hub>>>,
    /// Phone access.
    web: Mutex<Web>,
    /// Terminals ([`crate::terminal`]), for whoever may run a program here;
    /// `None` when they couldn't start.
    #[cfg(unix)]
    terminals: Option<crate::terminal::Terminals>,
    /// Sign-in helpers ([`crate::login`]), for the same clients.
    logins: Arc<crate::login::Logins>,
}

/// Phone access: how it is switched, and while it serves, where.
struct Web {
    switch: tailnet::Switch,
    /// `--web-local`.
    local: bool,
    running: Option<web::Running>,
    /// Why it doesn't serve although it is switched on.
    error: Option<String>,
    /// While it is tried again ([`WEB_RETRY`]); dropped to stop that.
    retry: Option<mpsc::Sender<()>>,
}

/// The tailnet listener: how it is switched, and while it listens, where.
struct Tailnet {
    switch: tailnet::Switch,
    /// `--tailnet-allow-identified`.
    allow_identified: bool,
    listening: Option<Listening>,
    /// Why it isn't listening although it is switched on.
    error: Option<String>,
}

/// A tailnet listener running: a thread per address.
struct Listening {
    /// Where the tailnet reaches it, with MagicDNS.
    address: Option<String>,
    /// Tells its threads to stop, which they check between callers.
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Listening {
    /// Stop listening: once this returns, nothing listens on its port.
    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

/// How a client came in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Via {
    /// The local endpoint: a program of this account on this machine (the
    /// app, or `stdio` over SSH).
    Local,
    /// The tailnet listener, as whom its policy lets in: the machine's
    /// owner in Tailscale, or not (`--tailnet-allow-identified`).
    Tailnet { owner: bool },
    /// The pairing host, as a paired device.
    Paired,
}

impl Via {
    fn is_owner(self) -> bool {
        matches!(self, Self::Local | Self::Tailnet { owner: true })
    }

    /// Whether it may run a program here (`exec`), open a terminal, read
    /// this machine's Engram or files, or sign in to providers here: this
    /// machine's own programs
    /// (SSH comes in as one), a device the owner paired and confirmed, and
    /// the owner over the tailnet; not someone let in only by
    /// `--tailnet-allow-identified`.
    fn runs_programs(self) -> bool {
        matches!(
            self,
            Self::Local | Self::Paired | Self::Tailnet { owner: true }
        )
    }
}

#[derive(Default)]
struct State {
    sessions: Vec<Session>,
    clients: Vec<Client>,
    /// Connections open at the local endpoint, its clients' and those not
    /// past `hello` yet, and when the last one ended ([`Visit`]).
    visits: usize,
    left: Option<Instant>,
    /// The interface language of the app that came last ([`wire::app`]),
    /// for the icon.
    #[cfg_attr(not(windows), allow(dead_code))]
    language: Option<String>,
    /// Someone asked for a server that stays (`start`), and this one runs:
    /// it never stops by itself.
    stays: bool,
    /// It stops by itself: a session that failed is saved with why, to come
    /// back as it was. Any other stop starts its agent again, as ever.
    keeps_failed: bool,
    stopping: bool,
}

/// A connection at the local endpoint, from when it is accepted until it
/// ends.
struct Visit(Arc<Server>);

impl Drop for Visit {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap();
        state.visits -= 1;
        state.left = Some(Instant::now());
    }
}

struct Session {
    id: String,
    title: String,
    cwd: PathBuf,
    /// Its agent; none yet when it came back resting ([`Server::restore`]).
    process: Option<Arc<PiProcess>>,
    /// Held while its agent rests, wakes or restarts, from the start to what
    /// `state` then says, so it never has two. Taken before `state`, never
    /// while holding it.
    turn: Arc<Mutex<()>>,
    /// Bumped each time the agent is replaced (`restart`), so the follower
    /// of an agent that was replaced leaves the session alone.
    generation: u64,
    /// How its agent was started, when a client on this machine chose
    /// (`open` with `launch`): a restart starts it the same way.
    launch: Option<Launch>,
    /// The dialogs the agent waits on, oldest first.
    questions: Vec<UiRequest>,
    /// A run is going: from `agent_start` to `agent_settled`.
    running: bool,
    /// Subagents and background jobs it started that still run (`agent:` or
    /// `job:` and their id): it works on while they do, its turn over.
    background: std::collections::BTreeSet<String>,
    /// Why the agent stopped on its own, failing. The session stays listed
    /// with it until a client closes it.
    ended: Option<String>,
    /// A client closed it, so its agent's exit is no failure.
    closing: bool,
    /// A client closed it with an undo window: its agent runs on, listed
    /// `closed` and not saved, until the close is undone by an attach or
    /// its window ends ([`Server::close_later`]). Dropping it (an undo, a
    /// newer close, the session gone) ends that close's timer at once.
    closed: Option<mpsc::Sender<()>>,
    /// What the list last said it was doing, and since when (Unix ms).
    activity: Activity,
    since: u64,
    /// Its conversation file, as `get_state` last said: what a restart
    /// resumes.
    session_file: Option<String>,
    /// Brought back after a restart, and no run since.
    restored: bool,
    /// Its agent was stopped because nobody used it ([`Server::rest`]), or
    /// is being replaced ([`Server::restart`]): it stays listed, and an
    /// attach starts it again, or waits for the new one.
    resting: bool,
    /// The permission mode a Gentle Shell session was left in as it rested,
    /// until an agent is back in it. Claude Code's is in its `launch`.
    mode: Option<String>,
    /// Since when it is idle and nobody follows it, as last looked. An
    /// attach or a run clears it, and the wait starts over.
    quiet: Option<Instant>,
    /// Number what [`Server::remember_file`] asks, and the newest answer
    /// taken: an older one that comes after it changes nothing.
    asked: u64,
    told: u64,
    /// Its agent had a run since it started.
    ran: bool,
}

impl Session {
    /// Whether its agent runs with nothing to do and nothing pending.
    fn idle(&self) -> bool {
        self.current() == Activity::Idle && !self.resting && !self.closing && self.closed.is_none()
    }

    /// Whether starting its agent again gives the same conversation: from
    /// its file, or there is none yet.
    fn resumes(&self) -> bool {
        !self.ran
            || self
                .session_file
                .as_ref()
                .is_some_and(|file| std::path::Path::new(file).is_file())
    }

    /// What it is doing now: a failure, then a question, then a run or
    /// work it left running in the background.
    fn current(&self) -> Activity {
        if self.ended.is_some() {
            Activity::Error
        } else if !self.questions.is_empty() {
            Activity::Waiting
        } else if self.running || !self.background.is_empty() {
            Activity::Working
        } else {
            Activity::Idle
        }
    }
}

/// Keep `background` up to date with a tool result's or notice's `details`:
/// a Gentle Agents subagent (`gentleAgents`, by `taskId`) or a background
/// job (`gentleJobs`, by `jobId`) runs while its status says so. Whether it
/// changed.
fn note_background(background: &mut std::collections::BTreeSet<String>, details: &Value) -> bool {
    let (key, live) = if let Some(agent) = details.get("gentleAgents") {
        let Some(id) = agent["taskId"].as_str() else {
            return false;
        };
        let status = agent["status"].as_str().unwrap_or_default();
        (
            format!("agent:{id}"),
            matches!(
                status,
                "running" | "queued" | "starting" | "started" | "pending"
            ),
        )
    } else if let Some(job) = details.get("gentleJobs") {
        let Some(id) = job["jobId"].as_str() else {
            return false;
        };
        (format!("job:{id}"), job["status"] == "running")
    } else {
        return false;
    };
    if live {
        background.insert(key)
    } else {
        background.remove(&key)
    }
}

/// Keep in `claude` the mode, model and effort Claude Code last said it is
/// on (`get_state`'s `claude`); whether one changed. An engine that doesn't
/// say leaves them, and one a saved launch can't hold is not kept.
fn keep_picks(claude: &mut ClaudeLaunch, said: &Value) -> bool {
    let before = claude.clone();
    let holds_id: fn(&str) -> bool = ClaudeLaunch::holds_id;
    for (kept, field, holds) in [
        (&mut claude.mode, "mode", holds_id),
        (&mut claude.model, "model", ClaudeLaunch::holds_model),
        (&mut claude.effort, "effort", holds_id),
    ] {
        if let Some(value) = said[field].as_str() {
            *kept = holds(value).then(|| value.to_string());
        }
    }
    *claude != before
}

/// Whether an agent that answered `get_state` with `data` has work that
/// stopping it would lose, though no run is going.
fn works_on(data: &Value) -> bool {
    data["claude"]["worksOn"] == true
        || data["isStreaming"] == true
        || data["isCompacting"] == true
        || data["pendingMessageCount"].as_u64().unwrap_or(0) > 0
}

/// What `process`, a Gentle Shell, answers `request` on its Desktop channel,
/// asked as the attachment `tag` would (no client has it); why not, when it
/// has no such channel or says nothing within `deadline`.
fn ask_desktop(
    process: &PiProcess,
    request: &DesktopRequest,
    tag: u64,
    deadline: Duration,
) -> Result<DesktopResponse, String> {
    let until = Instant::now() + deadline;
    let ask = |command: Value| {
        process
            .request_blocking(command, until.saturating_duration_since(Instant::now()))
            .map_err(|error| format!("{error:#}"))
    };
    // One without the channel would take the request for a prompt.
    let commands = ask(json!({"type": "get_commands"}))?.data;
    let channel = desktop_rpc::PROMPT_COMMAND.trim_start_matches('/');
    let mut names = commands["commands"].as_array().into_iter().flatten();
    if !names.any(|command| {
        command["name"]
            .as_str()
            .is_some_and(|name| name.trim_start_matches('/') == channel)
    }) {
        return Err("this Gentle Shell has no Desktop channel".into());
    }
    let (sink, records) = async_channel::unbounded();
    process.tap(sink);
    ask(wire::desktop_command(request.payload(), tag)?)?;
    loop {
        let record = match records.try_recv() {
            Ok(record) => record,
            Err(async_channel::TryRecvError::Closed) => return Err("the agent stopped".into()),
            Err(_) if Instant::now() >= until => return Err("the agent did not answer".into()),
            Err(_) => {
                std::thread::sleep(WAIT_STEP);
                continue;
            }
        };
        let answer = wire::desktop_record(record, tag)
            .and_then(|record| serde_json::from_value::<UiRequest>(record).ok())
            .and_then(|widget| desktop_rpc::decode_widget(&widget).ok().flatten());
        if let Some(DesktopRecord::Response(response)) = answer
            && response.request_id() == Some(request.request_id())
        {
            return Ok(response);
        }
    }
}

/// Wait for an agent asked to stop, for as long as it is given.
fn wait_for_exit(process: &PiProcess) {
    for _ in 0..(STOP_GRACE.as_millis() / 50 + 20) {
        if process.ended() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How long a session stays idle and unfollowed before its agent rests:
/// `POLYMATE_SERVER_REST_SECS`, else [`REST_AFTER`]; `None` (0) for never.
fn rest_after(set: Option<&str>) -> Option<Duration> {
    let after = set
        .and_then(|secs| secs.trim().parse().ok())
        .map_or(REST_AFTER, Duration::from_secs);
    (!after.is_zero()).then_some(after)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

struct Client {
    number: u64,
    connection: Arc<Connection>,
    attached: Vec<Attachment>,
    /// For each session it opened or restarted whose agent is still
    /// starting, what it sent that session since, in order ([`Server::answer_waking`]).
    waking: HashMap<String, VecDeque<Value>>,
    /// Only one that came in through the local endpoint may choose how an
    /// agent starts; a paired device may not touch the machine list.
    via: Via,
    /// It said it is the app ([`wire::app`]).
    app: bool,
    /// Held by an exec's, an Engram read's or a file read's answer from
    /// waiting for the client to catch up
    /// until it is sent, so answers go one at a time: however many end
    /// together, at most one large answer is queued beyond [`WINDOW`].
    exec_turn: Arc<Mutex<()>>,
}

/// What starting a session's agent takes.
struct Start {
    id: String,
    title: String,
    cwd: PathBuf,
    launch: Option<Launch>,
    resume: Option<String>,
    restored: bool,
    /// It rested: it is listed, and an attach starts its agent.
    resting: bool,
    /// It had failed, and why: it is listed so, without an agent.
    error: Option<String>,
    /// The permission mode it rested in ([`Session::mode`]).
    mode: Option<String>,
}

struct Attachment {
    session: String,
    number: u64,
    /// The client's id of each request in flight, by the agent's.
    pending: Pending,
    gate: Gate,
    process: Weak<PiProcess>,
    /// Its forwarder's records: closed when it ends, so a forwarder waiting
    /// on a quiet agent stops now and lets go of the client's connection.
    records: async_channel::Receiver<Value>,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        self.gate.close();
        self.records.close();
    }
}

type Pending = Arc<Mutex<HashMap<String, String>>>;

/// Whether an attachment's forwarder may still send. A send holds it, and
/// it is closed before the client is told it was detached, so nothing the
/// forwarder sends follows that message.
#[derive(Clone, Default)]
struct Gate(Arc<Mutex<bool>>);

impl Gate {
    fn close(&self) {
        *self.0.lock().unwrap() = true;
    }

    fn send(&self, connection: &Connection, message: &Value) -> Result<(), End> {
        let closed = self.0.lock().unwrap();
        if *closed {
            return Err(End::Detached);
        }
        connection.send(message).map_err(|_| End::Behind)
    }
}

/// Why a forwarder stopped.
enum End {
    /// The client fell [`BACKLOG`] records behind, or its connection closed.
    Behind,
    /// The session's agent stopped.
    Stopped,
    /// The attachment is gone: its gate closed.
    Detached,
}

impl State {
    fn client(&mut self, number: u64) -> Option<&mut Client> {
        self.clients
            .iter_mut()
            .find(|client| client.number == number)
    }

    /// Session `id` while generation `generation` of its agent runs.
    fn live(&mut self, id: &str, generation: u64) -> Option<&mut Session> {
        self.session(id)
            .filter(|session| session.generation == generation)
    }

    fn session(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }

    /// Whether nothing runs and nobody is here, nor was for `after`: every
    /// session rests, or failed.
    fn unused(&self, after: Duration) -> bool {
        !self.stays
            && self.visits == 0
            && self.clients.is_empty()
            && self.left.is_some_and(|left| left.elapsed() >= after)
            && self
                .sessions
                .iter()
                .all(|s| s.closed.is_none() && (s.resting || s.ended.is_some()))
    }

    /// The sessions some client is attached to.
    fn followed(&self) -> std::collections::HashSet<String> {
        self.clients
            .iter()
            .flat_map(|client| client.attached.iter().map(|a| a.session.clone()))
            .collect()
    }

    fn sessions(&self) -> Value {
        let list: Vec<SessionInfo> = self
            .sessions
            .iter()
            .map(|s| SessionInfo {
                id: s.id.clone(),
                title: s.title.clone(),
                cwd: Some(s.cwd.display().to_string()),
                activity: Some(s.activity),
                since: Some(s.since),
                error: s.ended.clone(),
                restored: s.restored,
                closed: s.closed.is_some(),
                claude: s.launch.as_ref().is_some_and(|l| l.claude.is_some()),
                hand_off: launched_with_hand_off(s.launch.as_ref()),
            })
            .collect();
        wire::sessions(&list)
    }

    /// Bring session `id`'s listed activity up to date; whether it changed,
    /// so the list must be sent again.
    fn refresh(&mut self, id: &str) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        let now = session.current();
        if now == session.activity {
            return false;
        }
        session.activity = now;
        session.since = now_ms();
        true
    }

    /// [`Self::refresh`], then send the list when it changed.
    fn touched(&mut self, id: &str) {
        if self.refresh(id) {
            self.announce();
        }
    }

    /// Send every client the session list, after it changed.
    fn announce(&self) {
        let sessions = self.sessions();
        for client in &self.clients {
            let _ = client.connection.send(&sessions);
        }
    }

    /// Save the sessions to bring back after a restart, at `path`. While
    /// stopping, their agents exit and they are taken out, and must stay
    /// saved: then only the entries of those still here change.
    fn persist(&self, path: &std::path::Path) {
        // One closed and waiting to stop doesn't come back after a restart.
        let list: Vec<Saved> = self
            .sessions
            .iter()
            .filter(|s| s.closed.is_none())
            .map(|s| Saved {
                id: s.id.clone(),
                title: s.title.clone(),
                cwd: s.cwd.display().to_string(),
                session_file: s.session_file.clone(),
                launch: s.launch.clone(),
                mode: s.mode.clone(),
                resting: s.resting,
                error: s.ended.clone().filter(|_| self.keeps_failed),
            })
            .collect();
        let written = if self.stopping {
            saved::update(path, &list)
        } else {
            saved::write(path, &list)
        };
        if let Err(error) = written {
            eprintln!("could not save the sessions: {error:#}");
        }
    }
}

#[cfg(windows)]
impl crate::tray::Host for Arc<Server> {
    fn running(&self) -> crate::tray::Running {
        let reachable = self.reachable();
        let state = self.state.lock().unwrap();
        let doing = |activity: Activity| {
            let listed = state.sessions.iter().filter(|s| s.closed.is_none());
            listed.filter(|s| s.current() == activity).count()
        };
        crate::tray::Running {
            working: doing(Activity::Working),
            waiting: doing(Activity::Waiting),
            others: state
                .clients
                .iter()
                .filter(|client| !client.app && matches!(client.via, Via::Local))
                .count(),
            reachable,
            language: state.language.clone(),
        }
    }

    fn quit(&self) {
        Server::quit(self);
    }
}

impl Server {
    fn next(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Where the sessions to bring back after a restart are saved.
    fn saved_path(&self) -> PathBuf {
        self.paths.dir.join("sessions.json")
    }

    /// Start again the sessions saved by a previous run, with their ids and
    /// conversations; one that rested stays resting, until an attach, and
    /// one that had failed when the server stopped by itself is listed so.
    /// Any other whose folder is gone, or whose agent can't start, is
    /// dropped, and the log says why.
    fn restore(self: &Arc<Self>) {
        let saved = match saved::read(&self.saved_path()) {
            Ok(saved) => saved,
            Err(error) => {
                eprintln!("no sessions restored: {error:#}");
                return;
            }
        };
        for entry in saved {
            let cwd = PathBuf::from(&entry.cwd);
            // No agent starts now for these: their folder and conversation
            // are looked at when one does (a drive may be out for now).
            let resting = entry.resting || entry.mode.is_some();
            let waits = resting || entry.error.is_some();
            // A conversation file that is gone starts the agent afresh.
            let resume = entry
                .session_file
                .filter(|file| waits || std::path::Path::new(file).is_file());
            let started = if waits || cwd.is_dir() {
                self.start(Start {
                    id: entry.id.clone(),
                    title: entry.title,
                    cwd,
                    launch: entry.launch,
                    resume,
                    restored: true,
                    resting: resting && entry.error.is_none(),
                    error: entry.error,
                    mode: entry.mode,
                })
            } else {
                Err(format!("its folder {} is gone", entry.cwd))
            };
            match started {
                Ok(()) => eprintln!("session {}: restored", entry.id),
                Err(why) => eprintln!("session {}: not restored: {why}", entry.id),
            }
        }
        self.state.lock().unwrap().persist(&self.saved_path());
    }

    /// Ask session `id`'s agent for its conversation file, on a thread of
    /// its own, and save it when it changed.
    fn remember_file_later(self: &Arc<Self>, id: &str) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        let _ = std::thread::Builder::new()
            .name("session-file".into())
            .spawn(move || {
                if let Some(server) = server.upgrade() {
                    server.remember_file(&id);
                }
            });
    }

    /// [`Self::remember_file_later`], waiting for the answer here; a Claude
    /// Code session's mode, model and effort too, so it starts again as it
    /// was left. The state the agent answered, if it did.
    fn remember_file(&self, id: &str) -> Option<Value> {
        let (process, generation, asked) = {
            let mut state = self.state.lock().unwrap();
            let session = state.session(id).filter(|session| !session.resting)?;
            session.asked += 1;
            (session.process.clone()?, session.generation, session.asked)
        };
        let data = match process.request_blocking(json!({"type": "get_state"}), FILE_DEADLINE) {
            Ok(response) => response.data,
            Err(error) => {
                eprintln!("session {id}: could not read its conversation file: {error:#}");
                return None;
            }
        };
        let mut state = self.state.lock().unwrap();
        let session = state.live(id, generation)?;
        if asked < session.told {
            return Some(data);
        }
        session.told = asked;
        let mut changed = false;
        let file = data["sessionFile"].as_str().map(str::to_string);
        if file.is_some() && session.session_file != file {
            session.session_file = file;
            changed = true;
        }
        if let Some(launch) = &mut session.launch
            && let Some(claude) = &mut launch.claude
        {
            changed |= keep_picks(claude, &data["claude"]);
        }
        if changed {
            state.persist(&self.saved_path());
        }
        Some(data)
    }

    /// Rest the sessions that stay idle with no client following them for
    /// `after`, until the server goes: their agents (and the programs those
    /// run) stop, and the next attach starts them again ([`Self::wake`]).
    /// With `stop`, the server stops too once nobody uses it for as long.
    fn rest_quiet_later(self: &Arc<Self>, after: Duration, stop: bool) {
        let server = Arc::downgrade(self);
        let step = (after / 4).clamp(Duration::from_millis(50), Duration::from_secs(10));
        let _ = std::thread::Builder::new()
            .name("rest".into())
            .spawn(move || {
                // One the person registered to start with the machine stays,
                // whoever started this run.
                let stop = stop && !crate::service::keeps_running();
                loop {
                    std::thread::sleep(step);
                    let Some(server) = server.upgrade().filter(|server| !server.stopping()) else {
                        return;
                    };
                    if stop && server.stop_unused(after) {
                        return;
                    }
                    for (id, quiet) in server.quiet_for(after) {
                        // Each on its own: one slow to answer holds up no
                        // other.
                        let server = server.clone();
                        let _ = std::thread::Builder::new()
                            .name("resting".into())
                            .spawn(move || server.rest(&id, quiet));
                    }
                }
            });
    }

    /// Stop the server when it is unused: nothing runs, nobody was here for
    /// `after`, and no other device may come (phone access, paired devices
    /// and the tailnet are switched off). Whether it stops.
    fn stop_unused(&self, after: Duration) -> bool {
        #[cfg(unix)]
        if self.terminals.as_ref().is_some_and(|t| t.any()) {
            return false;
        }
        if self.reachable() {
            return false;
        }
        {
            // Only a client switches those on, and none is here.
            let mut state = self.state.lock().unwrap();
            if !state.unused(after) {
                return false;
            }
            if state.sessions.iter().any(|s| s.ended.is_some()) {
                state.keeps_failed = true;
                state.persist(&self.saved_path());
            }
            state.stopping = true;
        }
        eprintln!("nobody uses this server");
        self.wake_accept_loop();
        true
    }

    /// Whether other devices may reach this server: phone access, paired
    /// devices or the tailnet is switched on, serving or not.
    fn reachable(&self) -> bool {
        self.web.lock().unwrap().switch.enabled
            || self.tailnet.lock().unwrap().switch.enabled
            || self.pairing.lock().unwrap().status().setting.enabled
    }

    /// The accept loop is blocked: one more connection wakes it, and it
    /// stops the server, which must be `stopping`.
    fn wake_accept_loop(&self) {
        let _ = local::connect(&self.paths);
    }

    /// Count a connection at the local endpoint; `None` while stopping.
    fn visit(self: &Arc<Self>) -> Option<Visit> {
        let mut state = self.state.lock().unwrap();
        if state.stopping {
            return None;
        }
        state.visits += 1;
        Some(Visit(self.clone()))
    }

    /// The sessions quiet for `after`, each with the new start of its wait:
    /// one that can't rest is asked again only after as long.
    fn quiet_for(&self, after: Duration) -> Vec<(String, Instant)> {
        let mut state = self.state.lock().unwrap();
        let followed = state.followed();
        let mut quiet = Vec::new();
        for session in &mut state.sessions {
            if !session.idle() || followed.contains(&session.id) {
                session.quiet = None;
            } else if session.quiet.get_or_insert_with(Instant::now).elapsed() >= after {
                let now = Instant::now();
                session.quiet = Some(now);
                quiet.push((session.id.clone(), now));
            }
        }
        quiet
    }

    /// The turn of session `id`'s agent ([`Session::turn`]), to hold.
    fn turn(&self, id: &str) -> Option<Arc<Mutex<()>>> {
        let mut state = self.state.lock().unwrap();
        state.session(id).map(|session| session.turn.clone())
    }

    /// Stop session `id`'s agent while nobody follows it, keeping it listed,
    /// unless a visit or a run ended the wait that began at `quiet`. Not
    /// when it has work of its own, a conversation it could not be started
    /// on again, or a permission mode it doesn't say.
    fn rest(&self, id: &str, quiet: Instant) {
        let Some(turn) = self.turn(id) else {
            return;
        };
        // Taken: its agent is being stopped or started already.
        let Ok(_turn) = turn.try_lock() else {
            return;
        };
        let Some(data) = self.remember_file(id) else {
            return;
        };
        if works_on(&data) {
            return;
        }
        let (process, claude) = {
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.session(id) else {
                return;
            };
            let Some(process) = session.process.clone() else {
                return;
            };
            let launch = session.launch.as_ref();
            (process, launch.is_some_and(|l| l.claude.is_some()))
        };
        let mode = if claude {
            None
        } else {
            let Ok(mode) = self.permission_mode(&process) else {
                return;
            };
            Some(mode)
        };
        {
            let mut state = self.state.lock().unwrap();
            let followed = state.followed().contains(id);
            let Some(session) = state.session(id).filter(|session| {
                session.idle()
                    && session.quiet == Some(quiet)
                    && !followed
                    && session.resumes()
                    // On another conversation, with nothing written yet.
                    && !(session.session_file.is_some() && data["sessionFile"].is_null())
                    && !process.answering()
            }) else {
                return;
            };
            session.resting = true;
            session.mode = mode;
            // Its follower leaves the session alone as the agent exits.
            session.generation += 1;
            state.persist(&self.saved_path());
        }
        eprintln!("session {id}: resting");
        process.shutdown(STOP_GRACE);
    }

    /// The permission mode a Gentle Shell agent says it is in.
    fn permission_mode(&self, process: &PiProcess) -> Result<String, String> {
        let request =
            DesktopRequest::get_permission_mode("server").map_err(|error| error.to_string())?;
        let answer = ask_desktop(process, &request, self.next(), FILE_DEADLINE)?;
        let state = answer
            .permission_mode()
            .map_err(|error| error.to_string())?;
        Ok(state.mode.to_string())
    }

    /// Put a Gentle Shell agent in permission `mode`, for its session only:
    /// the saved default stays.
    fn set_permission_mode(&self, process: &PiProcess, mode: &str) -> Result<(), String> {
        let mode: desktop_rpc::PermissionMode = mode
            .parse()
            .map_err(|error: desktop_rpc::DesktopRpcError| error.to_string())?;
        let request = DesktopRequest::set_permission_mode("server", mode, Some(false))
            .map_err(|error| error.to_string())?;
        let answer = ask_desktop(process, &request, self.next(), MODE_DEADLINE)?;
        let now = answer
            .set_permission_mode()
            .map_err(|error| error.to_string())?
            .mode;
        if now == mode {
            Ok(())
        } else {
            Err(format!("it is in {now}"))
        }
    }

    /// Start a session's agent again ([`Self::spawn_agent`]), back in the
    /// permission `mode` a Gentle Shell one rested in. One that doesn't take
    /// it has stopped when this returns why: never left running in another.
    fn spawn_again(
        &self,
        cwd: &std::path::Path,
        launch: Option<&Launch>,
        resume: Option<&str>,
        mode: Option<&str>,
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>), String> {
        let (process, incoming) = Self::spawn_agent(cwd, launch, resume)?;
        let claude = launch.is_some_and(|launch| launch.claude.is_some());
        if let Some(mode) = mode.filter(|_| !claude)
            && let Err(why) = self.set_permission_mode(&process, mode)
        {
            process.shutdown(STOP_GRACE);
            wait_for_exit(&process);
            return Err(format!(
                "it could not be put back in its permission mode ({mode}): {why}"
            ));
        }
        Ok((process, incoming))
    }

    /// Start the agent of session `id` again if it rests. One that can't
    /// start leaves the session listed as `error`, with why.
    fn wake(self: &Arc<Self>, id: &str) -> Result<(), String> {
        // One at a time: the app and a phone may open it together.
        let turn = self.turn(id).ok_or(NO_SESSION)?;
        let _turn = turn.lock().unwrap();
        let (cwd, launch, resume, mode, generation, old) = {
            let mut state = self.state.lock().unwrap();
            let Some(session) = state.session(id).filter(|session| session.resting) else {
                return Ok(());
            };
            (
                session.cwd.clone(),
                session.launch.clone(),
                session.session_file.clone(),
                session.mode.clone(),
                session.generation,
                session.process.clone(),
            )
        };
        // The conversation file is written by one agent at a time.
        if let Some(old) = &old {
            wait_for_exit(old);
        }
        let resume = resume.filter(|file| std::path::Path::new(file).is_file());
        let spawned = self.spawn_again(&cwd, launch.as_ref(), resume.as_deref(), mode.as_deref());
        let mut state = self.state.lock().unwrap();
        let Some(session) = state.live(id, generation).filter(|session| session.resting) else {
            // Closed meanwhile.
            if let Ok((process, _)) = spawned {
                process.shutdown(STOP_GRACE);
            }
            return Ok(());
        };
        session.resting = false;
        match spawned {
            Ok((process, incoming)) => {
                session.process = Some(process);
                session.ran = false;
                session.mode = None;
                state.persist(&self.saved_path());
                drop(state);
                eprintln!("session {id}: awake");
                self.follow_later(id, generation, incoming)?;
                self.remember_file_later(id);
                Ok(())
            }
            Err(why) => {
                let why = format!("could not start the agent again: {why}");
                session.ended = Some(why.clone());
                state.refresh(id);
                state.announce();
                Err(why)
            }
        }
    }

    fn stopping(&self) -> bool {
        self.state.lock().unwrap().stopping
    }

    /// Listen on the tailnet listeners `bound`, a thread each.
    fn run_tailnet(self: &Arc<Self>, bound: Bound) -> Listening {
        let (tailscale, policy, listeners, address) = bound;
        let tailscale = Arc::new(tailscale);
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for listener in listeners {
            let (server, tailscale, stop) = (self.clone(), tailscale.clone(), stop.clone());
            match std::thread::Builder::new()
                .name("tailnet".into())
                .spawn(move || server.serve_tailnet(&listener, &tailscale, policy, &stop))
            {
                Ok(thread) => threads.push(thread),
                Err(error) => eprintln!("could not listen on the tailnet: {error}"),
            }
        }
        Listening {
            address,
            stop,
            threads,
        }
    }

    /// Switched on but not listening at start: try again in the background,
    /// every [`TAILNET_RETRY`] and after [`TAILNET_RETRY_FAST_FOR`] every
    /// [`TAILNET_RETRY_SLOW`], until it listens, the switch is turned off or
    /// the server stops. Each try tells this machine's clients how it stands.
    fn retry_tailnet(self: &Arc<Self>) {
        let server = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("tailnet-retry".into())
            .spawn(move || {
                let started = Instant::now();
                loop {
                    std::thread::sleep(if started.elapsed() < TAILNET_RETRY_FAST_FOR {
                        TAILNET_RETRY
                    } else {
                        TAILNET_RETRY_SLOW
                    });
                    let Some(server) = server.upgrade() else {
                        return;
                    };
                    let waiting = {
                        let tailnet = server.tailnet.lock().unwrap();
                        tailnet.switch.enabled && tailnet.listening.is_none()
                    };
                    if !waiting || server.stopping() {
                        return;
                    }
                    server.apply_tailnet(None);
                }
            });
        if let Err(error) = spawned {
            eprintln!("could not try the tailnet again: {error}");
        }
    }

    /// Listen on the tailnet as `enabled` switches it (saved), or as it is
    /// switched; how it stands then. Switched off, the listener stops and
    /// whoever came in that way is let go. Every local client is told.
    fn apply_tailnet(self: &Arc<Self>, enabled: Option<bool>) -> wire::Hosting {
        let (on, stopped) = {
            let mut tailnet = self.tailnet.lock().unwrap();
            if let Some(enabled) = enabled {
                tailnet.switch.enabled = enabled;
                if let Err(error) = tailnet.switch.save(&self.paths.dir) {
                    eprintln!("could not save the tailnet switch: {error:#}");
                }
            }
            let mut stopped = None;
            if !tailnet.switch.enabled {
                tailnet.error = None;
                stopped = tailnet.listening.take();
            } else if tailnet.listening.is_none() {
                match listen_on_tailnet(tailnet.switch.port, tailnet.allow_identified) {
                    Ok(bound) => {
                        tailnet.error = None;
                        tailnet.listening = Some(self.run_tailnet(bound));
                    }
                    Err(error) => {
                        eprintln!("could not listen on the tailnet: {error:#}");
                        tailnet.error = Some(format!("{error:#}"));
                    }
                }
            }
            (tailnet.switch.enabled, stopped)
        };
        // Out of the lock: how it stands is read meanwhile.
        if let Some(listening) = stopped {
            listening.stop();
            eprintln!("stopped listening on the tailnet");
        }
        if !on {
            for client in &self.state.lock().unwrap().clients {
                if matches!(client.via, Via::Tailnet { .. }) {
                    client.connection.finish();
                }
            }
        }
        let status = self.hosting();
        self.tell_local(&self.hosting_message());
        status
    }

    /// Take tailnet callers on `listener`: each is served once the
    /// machine's Tailscale names it and `policy` lets it in, and refused
    /// with why otherwise. Ends within a pause of `stop`.
    fn serve_tailnet(
        self: Arc<Self>,
        listener: &TcpListener,
        tailscale: &Arc<Tailscale>,
        policy: tailnet::Policy,
        stop: &AtomicBool,
    ) {
        while !stop.load(Ordering::SeqCst) {
            let Ok((socket, _)) = listener.accept() else {
                std::thread::sleep(ACCEPT_PAUSE);
                continue;
            };
            // Accepted sockets may inherit the listener's non-blocking mode.
            if socket.set_nonblocking(false).is_err() {
                continue;
            }
            let (server, tailscale) = (self.clone(), tailscale.clone());
            let _ = std::thread::Builder::new()
                .name("tailnet-client".into())
                .spawn(move || {
                    let Ok(peer) = socket.peer_addr() else {
                        return;
                    };
                    let caller = tailscale.whois(peer);
                    let refusal = match &caller {
                        Ok(caller) => policy.admits(caller).err(),
                        Err(error) => {
                            Some(format!("Tailscale could not say who {peer} is: {error:#}"))
                        }
                    };
                    let owner = caller.as_ref().is_ok_and(|caller| policy.is_owner(caller));
                    let label = match &caller {
                        Ok(caller) => format!("{} on {}", caller.login, caller.node),
                        Err(_) => peer.to_string(),
                    };
                    eprintln!(
                        "tailnet: {label} {}",
                        refusal
                            .as_deref()
                            .map_or("connected".into(), |why| format!("refused: {why}"))
                    );
                    if let Ok(connection) = Connection::plain(Stream::Tcp(socket), label) {
                        server.admit(connection, Via::Tailnet { owner }, refusal);
                    }
                });
        }
    }

    /// Serve `connection` until it closes: `hello`, then its messages in
    /// order. With a `refusal`, it is told why after its `hello`, and closed.
    fn admit(self: Arc<Self>, connection: Connection, via: Via, refusal: Option<String>) {
        let hello = plain::first_message(&connection, HELLO_DEADLINE);
        if hello
            .as_ref()
            .is_none_or(|hello| plain::check_hello(hello).is_err())
        {
            let _ = connection.send(&wire::refused("a client starts with hello in version 1"));
            connection.finish();
            return;
        }
        if let Some(refusal) = refusal {
            let _ = connection.send(&wire::refused(&refusal));
            connection.finish();
            return;
        }
        #[cfg(unix)]
        let mut hello = self::hello(self.terminals.is_some());
        #[cfg(not(unix))]
        let mut hello = self::hello(false);
        // A launch's `claude` starts Claude Code (plain::runs_claude). Only
        // this machine's clients may choose how an agent starts, so paired
        // devices are not told.
        hello["claude"] = json!(true);
        let role = wire::machine_list(self.role.lock().unwrap().list());
        hello["host"] = role["host"].clone();
        hello["hostMoved"] = role["hostMoved"].clone();
        hello["instance"] = json!(self.instance);
        if connection.send(&hello).is_err() {
            return;
        }
        self.serve_client(connection, via);
    }

    /// Serve `connection`, past `hello`, until it closes: its messages in
    /// order.
    fn serve_client(self: Arc<Self>, connection: Connection, via: Via) {
        let local = via == Via::Local;
        let messages = connection.incoming();
        let number = self.next();
        self.state.lock().unwrap().clients.push(Client {
            number,
            connection: Arc::new(connection),
            attached: Vec::new(),
            via,
            app: false,
            exec_turn: Arc::default(),
            waking: HashMap::new(),
        });
        while let Ok(message) = messages.recv_blocking() {
            // Only this machine's own programs stop the server.
            if message["type"] == "stop_server" && local {
                self.state.lock().unwrap().stopping = true;
                self.wake_accept_loop();
                break;
            }
            if message["type"] == wire::STAY && local {
                self.state.lock().unwrap().stays = true;
                continue;
            }
            if message["type"] == "app" && local {
                let mut state = self.state.lock().unwrap();
                state.language = message["language"].as_str().map(str::to_string);
                if let Some(client) = state.client(number) {
                    client.app = true;
                }
                continue;
            }
            if !self.handle(number, &message) {
                break;
            }
        }
        // What it sent a waking session is still done, as anything it sent
        // before it left: nothing sends it again.
        while self.waits(number) {
            std::thread::sleep(WAIT_STEP);
        }
        #[cfg(unix)]
        if let Some(terminals) = &self.terminals {
            terminals.detach(number);
        }
        // Its sign-in helpers stop with it.
        self.logins.detach(number);
        self.state
            .lock()
            .unwrap()
            .clients
            .retain(|client| client.number != number);
    }

    /// Quit the app, which stops this server (`stop_server`) as it goes:
    /// it may ask first about what else it would lose, and a "no" there
    /// leaves both as they are. Without the app, stop now.
    #[cfg(any(windows, test))]
    fn quit(&self) {
        {
            let mut state = self.state.lock().unwrap();
            let apps = state.clients.iter().filter(|client| client.app);
            let told = apps
                .filter(|app| {
                    app.connection
                        .send(&json!({"type": wire::QUIT_APP}))
                        .is_ok()
                })
                .count();
            eprintln!("asked to quit; the app: {}", told > 0);
            if told > 0 {
                return;
            }
            state.stopping = true;
        }
        self.wake_accept_loop();
    }

    /// Listen for paired devices as `setting` says (saved), or as the saved
    /// setting does; how the pairing host stands then. Every local client
    /// is told.
    fn apply_hosting(self: &Arc<Self>, setting: Option<wire::HostSetting>) -> wire::Hosting {
        let incoming = self.pairing.lock().unwrap().apply(setting);
        let status = self.hosting();
        if let Some((incoming, requests)) = incoming {
            let server = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("pairing-requests".into())
                .spawn(move || {
                    // A device asks to pair, or its request ends: this
                    // machine's clients show it, or stop.
                    while requests.recv_blocking().is_ok() {
                        let Some(server) = server.upgrade() else {
                            return;
                        };
                        server.tell_local(&server.hosting_message());
                    }
                });
            let server = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("paired".into())
                .spawn(move || {
                    // Ends when the listener goes (a new setting, or off).
                    while let Ok(connection) = incoming.recv_blocking() {
                        let Some(server) = server.upgrade() else {
                            return;
                        };
                        // A device that just paired is in the list now.
                        server.announce_devices();
                        let _ = std::thread::Builder::new()
                            .name("device".into())
                            .spawn(move || server.serve_client(connection, Via::Paired));
                    }
                });
        }
        self.tell_local(&self.hosting_message());
        status
    }

    /// `hosting`, with how phone access stands (`web`).
    fn hosting_message(&self) -> Value {
        let mut message = wire::hosting(&self.hosting());
        let web = self.web.lock().unwrap();
        message["web"] = wire::WebStatus {
            on: web.switch.enabled,
            port: web.switch.port,
            error: web.error.clone(),
            prefix: web
                .running
                .as_ref()
                .map(|running| running.prefix.clone())
                .unwrap_or_default(),
        }
        .to_json();
        message
    }

    /// Keep the hub as the role and phone access (`on`) say: while host with
    /// phone access on, it follows the machine list; otherwise it doesn't run,
    /// so no machine is connected (and its server started again) for a phone
    /// that can't come. The hub, while it runs.
    fn apply_role(&self, on: bool) -> Option<Arc<Hub>> {
        let list = self.role.lock().unwrap().list().clone();
        let stale = {
            let mut hub = self.hub.lock().unwrap();
            match hub.as_ref() {
                Some(hub) if list.host && on => {
                    hub.set_machines(&list.machines);
                    None
                }
                None if list.host && on => {
                    let started =
                        Hub::start(self.paths.clone(), self.instance.clone(), &list.machines);
                    *hub = Some(started);
                    None
                }
                _ => hub.take(),
            }
        };
        if let Some(hub) = stale {
            hub.stop();
        }
        self.hub.lock().unwrap().clone()
    }

    /// Serve the phone as `enabled` and `port` switch it (saved), or as it
    /// is switched, while this machine is the host. Its hub runs only while
    /// it serves; failing to (its port taken), it is tried again every
    /// [`WEB_RETRY`]. Every local client is told how it stands.
    fn apply_web(self: &Arc<Self>, enabled: Option<bool>, port: Option<u16>) {
        let stopped = {
            let mut web = self.web.lock().unwrap();
            let before = web.switch;
            if let Some(enabled) = enabled {
                web.switch.enabled = enabled;
            }
            if let Some(port) = port {
                web.switch.port = port;
            }
            if web.switch != before
                && let Err(error) = web.switch.write(&self.paths.dir.join("web.json"))
            {
                eprintln!("could not save the phone access switch: {error:#}");
            }
            let (port, local) = (web.switch.port, web.local);
            let host = self.role.lock().unwrap().list().host;
            if !(web.switch.enabled && host) {
                self.apply_role(false);
                web.retry = None;
                web.error = web.switch.enabled.then(|| NOT_HOST.to_string());
                web.running.take()
            } else if web
                .running
                .as_ref()
                .is_some_and(|running| running.port == port)
            {
                self.apply_role(true);
                None
            } else {
                let stale = web.running.take();
                // The port first: the hub starts only once it is taken.
                let started = web::bind(port, &self.paths.dir).and_then(|bound| {
                    let hub = self
                        .apply_role(true)
                        .ok_or_else(|| anyhow::anyhow!(NOT_HOST))?;
                    bound.serve(hub, local)
                });
                match started {
                    Ok(running) => {
                        web.running = Some(running);
                        web.error = None;
                        web.retry = None;
                    }
                    Err(error) => {
                        eprintln!("phone access: {error:#}");
                        self.apply_role(false);
                        web.error = Some(format!("{error:#}"));
                        if web.retry.is_none() {
                            web.retry = self.retry_web();
                        }
                    }
                }
                stale
            }
        };
        // Out of the lock: how it stands is read meanwhile.
        if let Some(stopped) = stopped {
            stopped.stop();
            eprintln!("phone access: stopped");
        }
        self.tell_local(&self.hosting_message());
    }

    /// Try phone access again every [`WEB_RETRY`] until the sender returned
    /// is dropped (it serves, is switched off, or this machine steps down)
    /// or the server stops.
    fn retry_web(self: &Arc<Self>) -> Option<mpsc::Sender<()>> {
        let (cancel, cancelled) = mpsc::channel::<()>();
        let server = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("web-retry".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) = cancelled.recv_timeout(WEB_RETRY) {
                    let Some(server) = server.upgrade() else {
                        return;
                    };
                    if server.stopping() {
                        return;
                    }
                    server.apply_web(None, None);
                }
            });
        match spawned {
            Ok(_) => Some(cancel),
            Err(error) => {
                eprintln!("could not try phone access again: {error}");
                None
            }
        }
    }

    /// How its pairing host stands, and its tailnet listener.
    fn hosting(&self) -> wire::Hosting {
        let tailnet = self.tailnet.lock().unwrap();
        wire::Hosting {
            tailnet: tailnet.switch.enabled.then(|| wire::TailnetStatus {
                address: tailnet
                    .listening
                    .as_ref()
                    .and_then(|listening| listening.address.clone()),
                error: tailnet.error.clone(),
            }),
            ..self.pairing.lock().unwrap().status()
        }
    }

    /// Send `message` to every client on this machine.
    fn tell_local(&self, message: &Value) {
        self.tell(message, |via| via == Via::Local);
    }

    /// Send `message` to every client that came in a way `to` takes.
    fn tell(&self, message: &Value, to: impl Fn(Via) -> bool) {
        for client in &self.state.lock().unwrap().clients {
            if to(client.via) {
                let _ = client.connection.send(message);
            }
        }
    }

    /// Change the machine list with `change`; every client but paired
    /// devices hears the list that follows, and the hub follows it.
    fn change_role(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Role) -> Result<(), String>,
    ) -> Result<Option<Value>, String> {
        let list = {
            let mut role = self.role.lock().unwrap();
            change(&mut role)?;
            wire::machine_list(role.list())
        };
        self.tell(&list, |via| via != Via::Paired);
        self.apply_web(None, None);
        Ok(None)
    }

    /// The paired devices, to every client on this machine.
    fn announce_devices(&self) {
        let devices = self.pairing.lock().unwrap().devices();
        match devices {
            Ok(devices) => self.tell_local(&wire::devices(&devices)),
            Err(error) => eprintln!("could not read the paired devices: {error}"),
        }
    }

    /// Stop every session, once the server is stopping: clients are told,
    /// and the agents asked to exit. The sessions stay saved, with their
    /// latest conversation files, for the next run. The accept loop runs it
    /// before `serve` returns, so the process outlives it: `stop` (the
    /// command) wakes that loop again each time it checks whether the server
    /// is gone.
    fn stop(&self) {
        #[cfg(unix)]
        if let Some(terminals) = &self.terminals {
            terminals.stop();
        }
        // Before the local endpoint closes and `stop` (the command) returns,
        // so a server started next can listen on the same port.
        self.pairing.lock().unwrap().close();
        let serving = {
            let mut web = self.web.lock().unwrap();
            web.retry = None;
            web.running.take()
        };
        if let Some(serving) = serving {
            serving.stop();
        }
        let hub = self.hub.lock().unwrap().take();
        if let Some(hub) = hub {
            hub.stop();
        }
        let ids: Vec<String> = {
            let state = self.state.lock().unwrap();
            state.sessions.iter().map(|s| s.id.clone()).collect()
        };
        for id in &ids {
            self.remember_file(id);
        }
        let (sessions, clients) = {
            let mut state = self.state.lock().unwrap();
            (
                std::mem::take(&mut state.sessions),
                std::mem::take(&mut state.clients),
            )
        };
        for client in &clients {
            for attachment in &client.attached {
                attachment.gate.close();
                let _ = client
                    .connection
                    .send(&wire::detached(&attachment.session, "the server stopped"));
            }
            client.connection.finish();
        }
        let processes = || sessions.iter().filter_map(|s| s.process.as_ref());
        for process in processes() {
            process.shutdown(STOP_GRACE);
        }
        // Wait for them, so a service manager stopping the server next
        // finds nothing left to kill.
        for process in processes() {
            wait_for_exit(process);
        }
        // `finish` only queues what the clients were told: it goes out on
        // each connection's writer thread, which ends with this process.
        let until = Instant::now() + STOP_GRACE;
        for client in &clients {
            while client.connection.unsent() > 0 && Instant::now() < until {
                std::thread::sleep(WAIT_STEP);
            }
        }
    }

    /// Whether something client `number` sent a waking session is not done.
    fn waits(&self, number: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        state
            .client(number)
            .is_some_and(|client| !client.waking.is_empty())
    }

    /// [`Self::answer`] one message from client `number`, or leave it to
    /// [`Self::answer_waking`] when it opens a resting session, restarts
    /// one, or comes while that goes on. `false` once the client is gone, or
    /// too much of it waits.
    fn handle(self: &Arc<Self>, number: u64, message: &Value) -> bool {
        if let Some(session) = message["session"].as_str() {
            let mut state = self.state.lock().unwrap();
            let wakes = match message["type"].as_str() {
                Some("attach") => state.session(session).is_some_and(|found| found.resting),
                Some("restart") => true,
                _ => false,
            };
            let Some(client) = state.client(number) else {
                return false;
            };
            if let Some(waiting) = client.waking.get_mut(session) {
                waiting.push_back(message.clone());
                return waiting.len() <= BACKLOG;
            }
            if wakes {
                let first = VecDeque::from([message.clone()]);
                client.waking.insert(session.to_string(), first);
                drop(state);
                self.answer_waking(number, session);
                return true;
            }
        }
        self.answer(number, message)
    }

    /// Answer what client `number` sends `session`, its attach or restart
    /// first, on a thread of its own until nothing waits: an agent may take as long to
    /// wake as to start, and the client's other sessions share its
    /// connection.
    fn answer_waking(self: &Arc<Self>, number: u64, session: &str) {
        let (server, id) = (self.clone(), session.to_string());
        let answer = move || {
            loop {
                let message = {
                    let mut state = server.state.lock().unwrap();
                    let Some(client) = state.client(number) else {
                        return;
                    };
                    let next = client.waking.get_mut(&id).and_then(VecDeque::pop_front);
                    let Some(message) = next else {
                        client.waking.remove(&id);
                        return;
                    };
                    message
                };
                server.answer(number, &message);
            }
        };
        let spawned = std::thread::Builder::new()
            .name("waking".into())
            .spawn(answer.clone());
        if spawned.is_err() {
            answer();
        }
    }

    /// Act on one message from client `number` and answer it: an error, and
    /// nothing changed, when it is malformed or can't be done. `false` once
    /// the client is gone.
    fn answer(self: &Arc<Self>, number: u64, message: &Value) -> bool {
        if self.state.lock().unwrap().client(number).is_none() {
            return false;
        }
        let reply = match DeviceMessage::parse(message) {
            Ok(parsed) => self.act(number, parsed),
            Err(reason) => Err(reason),
        };
        let reply = match reply {
            Ok(None) => return true,
            Ok(Some(reply)) => reply,
            Err(reason) => wire::error(message, &reason),
        };
        if let Some(client) = self.state.lock().unwrap().client(number) {
            let _ = client.connection.send(&reply);
        }
        true
    }

    fn act(self: &Arc<Self>, number: u64, message: DeviceMessage) -> Result<Option<Value>, String> {
        // How an agent starts is for this machine's own programs to choose.
        let via = || {
            let mut state = self.state.lock().unwrap();
            state.client(number).map(|client| client.via)
        };
        let local = || via() == Some(Via::Local);
        // The machine list is the owner's: read by any client but a
        // paired device, changed only by this machine's programs or its
        // owner over the tailnet.
        let unpaired = |what: &str| {
            if via() == Some(Via::Paired) {
                Err(format!("a paired device may not {what}"))
            } else {
                Ok(())
            }
        };
        let owner = |what: &str| {
            unpaired(what)?;
            if via().is_some_and(Via::is_owner) {
                Ok(())
            } else {
                Err(format!("only this machine's owner may {what}"))
            }
        };
        let choose = |launch: &Option<Launch>, resume: &Option<String>| {
            if (launch.is_some() || resume.is_some()) && !local() {
                Err("only a client on this machine may choose how an agent starts".to_string())
            } else {
                Ok(())
            }
        };
        let only_here = |what: &str| {
            if local() {
                Ok(())
            } else {
                Err(format!("only a client on this machine may {what}"))
            }
        };
        match message {
            DeviceMessage::List => Ok(Some(self.state.lock().unwrap().sessions())),
            DeviceMessage::TerminalList { .. }
            | DeviceMessage::TerminalOpen { .. }
            | DeviceMessage::TerminalAttach { .. }
            | DeviceMessage::TerminalInput { .. }
            | DeviceMessage::TerminalResize { .. }
            | DeviceMessage::TerminalClose { .. } => {
                // A shell runs programs: whoever may `exec`, refused alike.
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_EXEC.into());
                }
                #[cfg(unix)]
                if let Some(terminals) = &self.terminals {
                    let connection = self
                        .state
                        .lock()
                        .unwrap()
                        .client(number)
                        .map(|client| client.connection.clone())
                        .ok_or("terminal connection is closed")?;
                    return terminals.act(number, &connection, message);
                }
                Err("terminal sessions are unavailable".into())
            }
            DeviceMessage::Host { setting } => {
                only_here("change how devices pair")?;
                if let Some(setting) = setting {
                    self.apply_hosting(Some(setting));
                }
                Ok(Some(self.hosting_message()))
            }
            DeviceMessage::Pair { id, reach } => {
                only_here("change how devices pair")?;
                let link = self.pairing.lock().unwrap().pair(&reach)?;
                Ok(Some(wire::pairing(&id, &link)))
            }
            DeviceMessage::Devices => {
                only_here("change how devices pair")?;
                let devices = self.pairing.lock().unwrap().devices()?;
                Ok(Some(wire::devices(&devices)))
            }
            DeviceMessage::Revoke { key } => {
                only_here("change how devices pair")?;
                self.pairing.lock().unwrap().revoke(&key)?;
                self.announce_devices();
                Ok(None)
            }
            // Every local client hears the `hosting` that follows.
            DeviceMessage::Decide { key, confirmed } => {
                only_here("change how devices pair")?;
                self.pairing.lock().unwrap().decide(&key, confirmed)?;
                Ok(None)
            }
            DeviceMessage::Open {
                id,
                cwd,
                launch,
                resume,
            } => {
                choose(&launch, &resume)?;
                let session = self.open(&cwd, launch, resume)?;
                Ok(Some(wire::opened(&id, &session)))
            }
            DeviceMessage::Restart {
                session,
                cwd,
                launch,
                resume,
            } => {
                choose(&launch, &resume)?;
                self.restart(&session, &cwd, launch, resume).map(|()| None)
            }
            DeviceMessage::Browse { id, path } => {
                let (path, entries) = browse(&path)?;
                Ok(Some(wire::folder(&id, &path, &entries)))
            }
            DeviceMessage::Close { session, undo } => {
                let mut state = self.state.lock().unwrap();
                // Another client still follows it: a close it could undo
                // only lets go of this client, as a detach.
                let followed = state.clients.iter().any(|client| {
                    client.number != number && client.attached.iter().any(|a| a.session == session)
                });
                let found = state.session(&session).ok_or(NO_SESSION)?;
                if found.ended.is_some() || (found.resting && undo.is_none()) {
                    // Its agent is gone already: closing only unlists it.
                    state.sessions.retain(|s| s.id != session);
                    state.persist(&self.saved_path());
                    state.announce();
                } else if undo.is_some() && followed {
                    drop(state);
                    return Ok(self.detach(number, &session).unwrap_or(None));
                } else if let Some(secs) = undo {
                    // A newer close replaces the timer of an older one.
                    let (pending, cancelled) = mpsc::channel();
                    found.closed = Some(pending);
                    state.persist(&self.saved_path());
                    state.announce();
                    drop(state);
                    eprintln!("session {session}: closed, undoable for {secs} s");
                    self.close_later(&session, cancelled, Duration::from_secs(secs));
                } else {
                    found.closing = true;
                    if let Some(process) = &found.process {
                        process.shutdown(STOP_GRACE);
                    }
                }
                Ok(None)
            }
            DeviceMessage::Attach { session } => self.attach(number, session).map(|()| None),
            DeviceMessage::Detach { session } => self.detach(number, &session),
            DeviceMessage::Request {
                session,
                id,
                command,
            } => self.request(number, &session, id, |tag| {
                wire::tagged_command(command, tag)
            }),
            // Tagged with the attachment, so its answer reaches only it.
            DeviceMessage::Desktop {
                session,
                id,
                payload,
            } => self.request(number, &session, id, |tag| {
                wire::desktop_command(&payload, tag)
            }),
            DeviceMessage::Answer {
                session,
                id,
                answer,
            } => {
                let mut state = self.state.lock().unwrap();
                let attached = state
                    .client(number)
                    .is_some_and(|client| client.attached.iter().any(|a| a.session == session));
                if !attached {
                    return Err(NOT_ATTACHED.into());
                }
                let found = state.session(&session).ok_or(NO_SESSION)?;
                answer_question(found, &id, answer)?;
                state.touched(&session);
                Ok(None)
            }
            DeviceMessage::Tailnet { enabled } => {
                only_here("switch listening on the tailnet")?;
                match enabled {
                    // Every local client hears the `hosting` that follows.
                    Some(enabled) => {
                        self.apply_tailnet(Some(enabled));
                        Ok(None)
                    }
                    None => Ok(Some(self.hosting_message())),
                }
            }
            DeviceMessage::Web { enabled, port } => {
                only_here("switch phone access")?;
                if enabled.is_none() && port.is_none() {
                    return Ok(Some(self.hosting_message()));
                }
                // Every local client hears the `hosting` that follows.
                self.apply_web(enabled, port);
                Ok(None)
            }
            // Asks this machine's Tailscale, which may take seconds: on a
            // thread of its own, so the shared connection never waits.
            DeviceMessage::PhoneSetup { run } => {
                only_here("set up phone access")?;
                let url = {
                    let web = self.web.lock().unwrap();
                    web.running.as_ref().map(|running| {
                        format!("http://127.0.0.1:{}/{}", running.port, running.prefix)
                    })
                };
                self.answer_apart(number, "phone-setup", move |_| {
                    crate::tailnet::phone_setup(run, url.as_deref()).to_json()
                })
                .map(|()| None)
                .map_err(|error| format!("could not ask Tailscale: {error}"))
            }
            DeviceMessage::MakeHost { machines } => {
                owner("make this machine the host")?;
                self.change_role(|role| role.make_host(machines))
            }
            DeviceMessage::Machines => {
                unpaired("read the machine list")?;
                Ok(Some(wire::machine_list(self.role.lock().unwrap().list())))
            }
            DeviceMessage::PutMachines { machines } => {
                owner("change the machine list")?;
                self.change_role(|role| role.put(machines))
            }
            DeviceMessage::StepDown { host } => {
                owner("change which machine is the host")?;
                self.change_role(|role| role.step_down(host))
            }
            // An ntfy topic's URL is as good as a password: read only by
            // whoever may change it.
            DeviceMessage::Notify { ntfy } => {
                owner("change its notifications")?;
                let dir = &self.paths.dir;
                let mut channels = crate::notify::Channels::load(dir);
                if let Some(ntfy) = ntfy {
                    channels = channels.with_ntfy(ntfy);
                    channels.save(dir).map_err(|error| format!("{error:#}"))?;
                }
                let phones = crate::push::Store::load(dir).list().len();
                Ok(Some(wire::notify_status(&channels.status(phones))))
            }
            // Running a program here is the owner's (`Via::runs_programs`).
            DeviceMessage::Exec { id, exec } => {
                if via().is_some_and(Via::runs_programs) {
                    Ok(self.exec(number, id, exec))
                } else {
                    Ok(Some(wire::exec_error(&id, NOT_OWNER_EXEC)))
                }
            }
            // This machine's memory is its owner's, as running a program
            // here is; read on a thread of its own, as an exec runs.
            DeviceMessage::Engram { id, read } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_ENGRAM.into());
                }
                self.answer_apart(number, "engram", move |_| {
                    match crate::engram::read(&read) {
                        Ok(answer) => wire::engram_result(&id, &answer),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| format!("could not read Engram: {error}"))
            }
            // This machine's files are its owner's too: listed and read,
            // never written, on a thread of their own.
            DeviceMessage::FsList {
                id,
                path,
                show_ignored,
            } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_FILES.into());
                }
                self.answer_apart(number, "fs-list", move |_| {
                    match crate::files::list(&path, show_ignored) {
                        Ok(entries) => wire::fs_list_result(&id, &entries),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| format!("could not list it: {error}"))
            }
            DeviceMessage::FsRead { id, path, limit } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_FILES.into());
                }
                self.answer_apart(number, "fs-read", move |_| {
                    match crate::files::read(&path, limit) {
                        Ok(file) => wire::fs_read_result(&id, &file),
                        Err(error) => json!({"type": "error", "id": id, "message": error}),
                    }
                })
                .map(|()| None)
                .map_err(|error| format!("could not read it: {error}"))
            }
            // Signing in to a provider here writes this machine's
            // credentials: the owner's, as running a program here is.
            DeviceMessage::LoginOpen { id } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                let connection = self
                    .state
                    .lock()
                    .unwrap()
                    .client(number)
                    .map(|client| client.connection.clone())
                    .ok_or("the client's connection is closed")?;
                self.logins.open(number, &id, connection).map(|()| None)
            }
            DeviceMessage::LoginInput { id, request } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                self.logins.input(number, &id, &request).map(|()| None)
            }
            DeviceMessage::LoginClose { id } => {
                if !via().is_some_and(Via::runs_programs) {
                    return Err(NOT_OWNER_LOGIN.into());
                }
                self.logins.close(number, &id).map(|()| None)
            }
            // Sent on a thread of its own: a slow service holds up nothing
            // else this client asked for.
            DeviceMessage::NotifyTest { channel } => {
                owner("change its notifications")?;
                let server = self.clone();
                std::thread::Builder::new()
                    .name("notify-test".into())
                    .spawn(move || {
                        let outcome = crate::notify::test(&server.paths.dir, channel);
                        let reply = wire::notify_tested(channel, &outcome);
                        if let Some(client) = server.state.lock().unwrap().client(number) {
                            let _ = client.connection.send(&reply);
                        }
                    })
                    .map_err(|error| format!("could not send a test: {error}"))?;
                Ok(None)
            }
        }
    }

    /// Run `exec` for client `number` on a thread of its own, so its other
    /// messages go on meanwhile, and answer it under `id` once it ends;
    /// `exec_error` now when no thread can run it. It is stopped when the
    /// client's connection closes (it left, or was revoked).
    fn exec(self: &Arc<Self>, number: u64, id: String, exec: wire::Exec) -> Option<Value> {
        let answer_id = id.clone();
        let spawned = self.answer_apart(number, "exec", move |connection| {
            let gone = || connection.incoming().is_closed();
            match crate::exec::run(&exec, gone) {
                Ok(output) => wire::exec_result(&answer_id, &output),
                Err(error) => wire::exec_error(&answer_id, &error),
            }
        });
        match spawned {
            Ok(()) => None,
            Err(error) => Some(wire::exec_error(&id, &format!("could not run it: {error}"))),
        }
    }

    /// Make client `number`'s answer with `work` on a thread named `name`,
    /// so its other messages go on meanwhile, and send it once made; why
    /// not when no thread can make it. Nothing when the client is gone.
    fn answer_apart(
        self: &Arc<Self>,
        number: u64,
        name: &str,
        work: impl FnOnce(&Connection) -> Value + Send + 'static,
    ) -> std::io::Result<()> {
        let client = {
            let mut state = self.state.lock().unwrap();
            state
                .client(number)
                .map(|client| (client.connection.clone(), client.exec_turn.clone()))
        };
        let Some((connection, turn)) = client else {
            return Ok(());
        };
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let reply = work(&connection);
                // Its turn, then once the client caught up, as a forwarder
                // waits: answers ending together never pile up unread
                // past the connection's bound, which would close it.
                let _turn = turn.lock().unwrap();
                while connection.unsent() > WINDOW && !connection.incoming().is_closed() {
                    std::thread::sleep(WAIT_STEP);
                }
                let _ = connection.send(&reply);
            })
            .map(drop)
    }

    /// Write client `number`'s command to attached `session`'s agent, its
    /// response to come back under the client's `id`; `command` is given
    /// the attachment's number.
    fn request(
        &self,
        number: u64,
        session: &str,
        id: String,
        command: impl FnOnce(u64) -> Result<Value, String>,
    ) -> Result<Option<Value>, String> {
        let mut state = self.state.lock().unwrap();
        let attachment = state
            .client(number)
            .and_then(|client| client.attached.iter().find(|a| a.session == session))
            .ok_or(NOT_ATTACHED)?;
        let command = command(attachment.number)?;
        let process = attachment
            .process
            .upgrade()
            .ok_or("that session's agent stopped")?;
        // Held while the command is written, so its response can't reach
        // the forwarder before its id is known.
        let mut pending = attachment.pending.lock().unwrap();
        let ours = process.relay(command).map_err(|err| format!("{err:#}"))?;
        pending.insert(ours, id);
        Ok(None)
    }

    /// Start an agent in `cwd` (`~` is this account's home), by `launch`
    /// when given, resuming `resume`; list it and save it.
    fn open(
        self: &Arc<Self>,
        cwd: &str,
        launch: Option<Launch>,
        resume: Option<String>,
    ) -> Result<String, String> {
        let cwd = folder(cwd)?;
        let title = cwd
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| cwd.display().to_string());
        let id = saved::new_id();
        eprintln!("session {id}: started in {}", cwd.display());
        self.start(Start {
            id: id.clone(),
            title,
            cwd,
            launch,
            resume,
            restored: false,
            resting: false,
            error: None,
            mode: None,
        })?;
        Ok(id)
    }

    /// Start an agent in `cwd` as the server resolves `gentle-shell`, with
    /// what a local tab's `launch` adds (its allowed variables, the app's
    /// instructions, extensions and toolchain folders), resuming the
    /// conversation in `resume`.
    fn spawn_agent(
        cwd: &std::path::Path,
        launch: Option<&Launch>,
        resume: Option<&str>,
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>), String> {
        if let Some(launch) = launch
            && let Some(claude) = &launch.claude
        {
            return Self::spawn_claude(cwd, launch, claude, resume);
        }
        let mut spec = match launch {
            Some(launch) => pi_rpc::resolve_backend_with(cwd, &launch.options()),
            None => pi_rpc::resolve_backend(cwd),
        }
        .map_err(|err| format!("{err:#}"))?;
        if let Some(launch) = launch {
            spec.env.extend(
                launch
                    .env
                    .iter()
                    .map(|(key, value)| (key.clone(), value.into())),
            );
        }
        if let Some(file) = resume {
            spec.args.push("--session".into());
            spec.args.push(file.to_string());
        }
        PiProcess::spawn(&spec).map_err(|err| format!("{err:#}"))
    }

    /// Start Claude Code in `cwd` for a Claude Code tab: on the conversation
    /// the session's `resume` file holds (what it saved last), else on the
    /// launch's own `session`, from its `at` entry when it names one.
    fn spawn_claude(
        cwd: &std::path::Path,
        launch: &Launch,
        claude: &pi_rpc::remote::relay::ClaudeLaunch,
        resume: Option<&str>,
    ) -> Result<(Arc<PiProcess>, async_channel::Receiver<Incoming>), String> {
        let (session, at) = claude_start(claude, resume);
        let mut spec = pi_rpc::claude::launch_spec(cwd, session.as_deref(), claude.mode.as_deref())
            .map_err(|err| format!("{err:#}"))?;
        if let Some(at) = &at {
            spec.args.extend(pi_rpc::claude::branch_args(at));
        }
        spec.args.extend(pi_rpc::claude::pick_args(
            claude.model.as_deref(),
            claude.effort.as_deref(),
        ));
        spec.env.extend(
            launch
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.into())),
        );
        let host = claude.host_prompt.as_ref().map(std::path::PathBuf::from);
        // The app's commands (`gentle-screen`, …). A session saved before
        // the app sent their folders has them beside its instructions.
        let mut commands: Vec<_> = launch.path.iter().map(std::path::PathBuf::from).collect();
        if commands.is_empty() {
            let data = host.as_ref().and_then(|file| file.parent());
            commands.extend(
                data.map(|data| data.join("toolchain").join("bin"))
                    .filter(|dir| dir.is_dir()),
            );
        }
        if !commands.is_empty() {
            spec.env
                .push(("PATH".into(), pi_rpc::login_path_then(&commands)));
        }
        let panels = claude.panels.as_ref().map(|(adapter, extension)| {
            (
                std::path::PathBuf::from(adapter),
                std::path::PathBuf::from(extension),
            )
        });
        PiProcess::spawn_claude_with(&spec, host, panels).map_err(|err| format!("{err:#}"))
    }

    /// Start a session's agent as `start` says, then list and save it and
    /// follow its agent; one that rests or failed is only listed and saved.
    fn start(self: &Arc<Self>, start: Start) -> Result<(), String> {
        let resting = start.resting;
        let (process, incoming) = if resting || start.error.is_some() {
            (None, None)
        } else {
            let resume = start.resume.as_deref();
            let started = Self::spawn_agent(&start.cwd, start.launch.as_ref(), resume)?;
            (Some(started.0), Some(started.1))
        };
        let id = start.id;
        {
            let mut state = self.state.lock().unwrap();
            if state.stopping {
                if let Some(process) = process {
                    process.shutdown(STOP_GRACE);
                }
                return Err("the server is stopping".into());
            }
            state.sessions.push(Session {
                id: id.clone(),
                title: start.title,
                cwd: start.cwd,
                process,
                turn: Arc::default(),
                generation: 0,
                launch: start.launch,
                questions: Vec::new(),
                running: false,
                background: Default::default(),
                ended: start.error,
                closing: false,
                closed: None,
                activity: Activity::Idle,
                since: now_ms(),
                session_file: start.resume,
                restored: start.restored,
                resting,
                mode: start.mode,
                quiet: None,
                asked: 0,
                told: 0,
                ran: false,
            });
            state.refresh(&id);
            state.persist(&self.saved_path());
            state.announce();
        }
        if let Some(incoming) = incoming {
            self.follow_later(&id, 0, incoming)?;
            self.remember_file_later(&id);
        }
        Ok(())
    }

    /// Follow generation `generation` of session `id`'s agent on a thread.
    fn follow_later(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        incoming: async_channel::Receiver<Incoming>,
    ) -> Result<(), String> {
        let server = self.clone();
        let session = id.to_string();
        std::thread::Builder::new()
            .name(format!("session-{id}"))
            .spawn(move || server.follow(&session, generation, &incoming))
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Stop session `id`'s agent and start it again in `cwd`, by `launch`
    /// (else as it was started), resuming `resume`, under the same id.
    /// Every client attached is told `detached` once the new agent runs, so
    /// it attaches again to it, and one that attaches meanwhile waits for
    /// it. One that failed to start leaves the session listed as `error`,
    /// with why.
    fn restart(
        self: &Arc<Self>,
        id: &str,
        cwd: &str,
        launch: Option<Launch>,
        resume: Option<String>,
    ) -> Result<(), String> {
        let cwd = folder(cwd)?;
        let turn = self.turn(id).ok_or(NO_SESSION)?;
        let _turn = turn.lock().unwrap();
        // Out of the way first: the attachments end quietly, and the old
        // agent's exit is no failure.
        let (old, launch, mode, attached) = {
            let mut state = self.state.lock().unwrap();
            let session = state.session(id).ok_or(NO_SESSION)?;
            session.closing = true;
            session.resting = true;
            // Restarted: a close waiting to stop it is undone.
            session.closed = None;
            session.generation += 1;
            let launch = launch.or_else(|| session.launch.clone());
            let old = session.process.clone();
            let mode = session.mode.clone();
            let mut attached = Vec::new();
            for client in &mut state.clients {
                client.attached.retain(|attachment| {
                    if attachment.session != id {
                        return true;
                    }
                    attachment.gate.close();
                    attached.push(client.connection.clone());
                    false
                });
            }
            (old, launch, mode, attached)
        };
        // The conversation file is written by one agent at a time.
        if let Some(old) = &old {
            old.shutdown(STOP_GRACE);
            wait_for_exit(old);
        }
        let spawned = self.spawn_again(&cwd, launch.as_ref(), resume.as_deref(), mode.as_deref());
        let mut state = self.state.lock().unwrap();
        let Some(session) = state.session(id) else {
            // Closed meanwhile: whoever followed it is told, as when its
            // agent stops.
            for connection in attached {
                let _ = connection.send(&wire::detached(id, "the session was closed"));
            }
            if let Ok((process, _)) = spawned {
                process.shutdown(STOP_GRACE);
            }
            return Err(NO_SESSION.into());
        };
        session.closing = false;
        session.questions.clear();
        session.running = false;
        session.restored = false;
        session.resting = false;
        session.ran = false;
        session.cwd = cwd;
        session.launch = launch;
        let generation = session.generation;
        let started = match spawned {
            Ok((process, incoming)) => {
                session.process = Some(process);
                session.ended = None;
                session.mode = None;
                session.session_file = resume;
                Some(incoming)
            }
            Err(why) => {
                session.ended = Some(format!("could not start the agent again: {why}"));
                None
            }
        };
        state.refresh(id);
        state.persist(&self.saved_path());
        state.announce();
        for connection in attached {
            let _ = connection.send(&wire::detached(id, "the session's agent restarted"));
        }
        drop(state);
        eprintln!("session {id}: restarted");
        if let Some(incoming) = started {
            self.follow_later(id, generation, incoming)?;
            self.remember_file_later(id);
        }
        Ok(())
    }

    /// Read session `id`'s agent stream until it exits: its dialogs, its
    /// stderr to the log, and its end.
    fn follow(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        incoming: &async_channel::Receiver<Incoming>,
    ) {
        let mut exit = None;
        while let Ok(item) = incoming.recv_blocking() {
            match item {
                Incoming::Ui(request) if request.method.is_dialog() => {
                    if let Some(timeout) = request.timeout {
                        self.expire_later(id, request.id.clone(), timeout);
                    }
                    let mut state = self.state.lock().unwrap();
                    if let Some(session) = state.live(id, generation) {
                        session.questions.push(request);
                        state.touched(id);
                    }
                }
                // A question the agent withdrew before it was answered.
                Incoming::UiWithdrawn(question) => {
                    let mut state = self.state.lock().unwrap();
                    if let Some(session) = state.live(id, generation) {
                        session.questions.retain(|asked| asked.id != question);
                        state.touched(id);
                    }
                }
                // Its mode changed: saved now, as no run may follow.
                Incoming::Ui(UiRequest {
                    method: UiMethod::SetStatus { key, .. },
                    ..
                }) if key == pi_rpc::claude::MODE_STATUS => self.remember_file_later(id),
                Incoming::Event(event) => {
                    let mut state = self.state.lock().unwrap();
                    if let Some(session) = state.live(id, generation) {
                        match event["type"].as_str() {
                            Some("agent_start") => {
                                session.running = true;
                                session.ran = true;
                                session.quiet = None;
                                // It runs again: no longer just restored.
                                // The list goes out below, as it starts
                                // working.
                                session.restored = false;
                            }
                            // A subagent or job it started, or one ending:
                            // its tool's result, then its notice.
                            Some("tool_execution_end")
                                if note_background(
                                    &mut session.background,
                                    &event["result"]["details"],
                                ) => {}
                            Some("message_end")
                                if event["message"]["role"] == "custom"
                                    && note_background(
                                        &mut session.background,
                                        &event["message"]["details"],
                                    ) => {}
                            Some("agent_settled") => {
                                session.running = false;
                                // An aborted run ends its dialogs, as the
                                // taps take it (`PiProcess::tap`).
                                if event["aborted"] == true {
                                    session.questions.clear();
                                }
                                // A run may have started its conversation
                                // file, or another one (`/new`, `/resume`).
                                self.remember_file_later(id);
                            }
                            _ => continue,
                        }
                        state.touched(id);
                    }
                }
                Incoming::Stderr(line) => eprintln!("session {id}: {line}"),
                Incoming::Exited(code) => {
                    eprintln!("session {id}: agent exited ({code:?})");
                    exit = Some(code);
                    break;
                }
                Incoming::Ui(_) => {}
            }
        }
        let mut state = self.state.lock().unwrap();
        let stopping = state.stopping;
        // Gone already when the server stops.
        let Some(session) = state.live(id, generation) else {
            return;
        };
        match ended_by(exit, session.closing || stopping) {
            None => {
                state.sessions.retain(|session| session.id != id);
                state.persist(&self.saved_path());
            }
            Some(why) => {
                session.ended = Some(why);
                session.running = false;
                session.background.clear();
                session.questions.clear();
                state.refresh(id);
            }
        }
        state.announce();
    }

    /// Client `number` stops following `session`, which runs on.
    fn detach(&self, number: u64, session: &str) -> Result<Option<Value>, String> {
        let mut state = self.state.lock().unwrap();
        let client = state.client(number).ok_or(NOT_ATTACHED)?;
        let at = client
            .attached
            .iter()
            .position(|attachment| attachment.session == session)
            .ok_or(NOT_ATTACHED)?;
        client.attached.remove(at);
        Ok(Some(wire::detached(session, "the client detached")))
    }

    /// Stop session `id`'s agent once `after` passes, unless its close was
    /// undone meanwhile (an attach, a restart), replaced, or overtaken by a
    /// close without undo. Undone or replaced, the close's sender is
    /// dropped, which wakes this timer to end at once.
    fn close_later(self: &Arc<Self>, id: &str, cancelled: mpsc::Receiver<()>, after: Duration) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        std::thread::spawn(move || {
            if !matches!(
                cancelled.recv_timeout(after),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                return;
            }
            let Some(server) = server.upgrade() else {
                return;
            };
            let mut state = server.state.lock().unwrap();
            // Still its close: undone or replaced since, the sender is gone.
            let current = matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty));
            let pending = state.session(&id).filter(|s| current && !s.closing);
            let Some(session) = pending else {
                return;
            };
            eprintln!("session {id}: closed");
            if session.ended.is_some() || session.resting {
                // Its agent stopped on its own meanwhile, or rested.
                state.sessions.retain(|s| s.id != id);
                state.announce();
            } else {
                session.closing = true;
                if let Some(process) = &session.process {
                    process.shutdown(STOP_GRACE);
                }
            }
        });
    }

    /// Resolve the dialog `question` of session `id` as unanswered once its
    /// `timeout` (ms) passes, as the agent itself does then.
    fn expire_later(self: &Arc<Self>, id: &str, question: String, timeout: u64) {
        let server = Arc::downgrade(self);
        let id = id.to_string();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(timeout));
            let Some(server) = server.upgrade() else {
                return;
            };
            let mut state = server.state.lock().unwrap();
            if let Some(session) = state.session(&id) {
                let open = session.questions.len();
                session.questions.retain(|q| q.id != question);
                if session.questions.len() < open
                    && let Some(process) = &session.process
                {
                    process.expire_ui(&question);
                    state.touched(&id);
                }
            }
        });
    }

    /// Attach client `number` to `session`: a tap on its agent, and the
    /// requests whose answers make the snapshot, before any record goes.
    fn attach(self: &Arc<Self>, number: u64, session: String) -> Result<(), String> {
        // Awake, and still so once the state is held: it may rest between.
        let (mut state, process) = loop {
            let mut state = self.state.lock().unwrap();
            match state.session(&session) {
                None => return Err(NO_SESSION.into()),
                Some(found) => match &found.ended {
                    Some(why) => return Err(format!("that session's agent stopped: {why}")),
                    None if found.resting => {}
                    None => {
                        let process = found.process.clone().ok_or(NO_SESSION)?;
                        break (state, process);
                    }
                },
            }
            drop(state);
            self.wake(&session)?;
        };
        let client = state.client(number).ok_or(NOT_ATTACHED)?;
        if client.attached.iter().any(|a| a.session == session) {
            return Err("this client is already attached to that session".into());
        }
        let (sink, records) = async_channel::bounded(BACKLOG);
        process.tap(sink);
        let asked = (|| {
            let messages = process.relay(json!({"type": "get_messages"}))?;
            anyhow::Ok((messages, process.relay(json!({"type": "get_state"}))?))
        })();
        let (messages, state_id) = asked.map_err(|err| format!("{err:#}"))?;
        let serial = self.next();
        let pending = Pending::default();
        let gate = Gate::default();
        let forwarder = Forwarder {
            session: session.clone(),
            tag: serial,
            connection: client.connection.clone(),
            server: Arc::downgrade(self),
            records: records.clone(),
            pending: pending.clone(),
            gate: gate.clone(),
            process: Arc::downgrade(&process),
        };
        client.attached.push(Attachment {
            session: session.clone(),
            number: serial,
            pending,
            gate,
            process: Arc::downgrade(&process),
            records,
        });
        if let Some(found) = state.session(&session) {
            found.quiet = None;
        }
        // Attached again: a close waiting to stop it is undone.
        if let Some(found) = state.session(&session)
            && found.closed.take().is_some()
        {
            eprintln!("session {session}: close undone");
            state.persist(&self.saved_path());
            state.announce();
        }
        drop(state);
        let server = self.clone();
        std::thread::Builder::new()
            .name("forward".into())
            .spawn(move || {
                let end = forwarder.run(&messages, &state_id);
                server.ended(number, serial, end);
            })
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Attachment `serial` of client `number` stopped forwarding: a client
    /// that fell behind is dropped, one whose agent stopped is told.
    fn ended(&self, number: u64, serial: u64, end: End) {
        let mut state = self.state.lock().unwrap();
        let Some(client) = state.client(number) else {
            return;
        };
        let Some(at) = client.attached.iter().position(|a| a.number == serial) else {
            return;
        };
        let attachment = client.attached.remove(at);
        match end {
            End::Stopped => {
                let detached = wire::detached(&attachment.session, "the session's agent stopped");
                let _ = client.connection.send(&detached);
            }
            End::Behind => state.clients.retain(|client| client.number != number),
            End::Detached => {}
        }
    }
}

/// `cwd` as typed, `~` expanded, if it is a folder.
pub(super) fn folder(cwd: &str) -> Result<PathBuf, String> {
    wire::resolve_folder(cwd, paths::home().as_deref())
}

/// What `browse` answers for `path` (empty is the home).
fn browse(path: &str) -> Result<(String, Vec<wire::FolderEntry>), String> {
    wire::read_folder(path, paths::home().as_deref())
}

/// Why an agent that stopped failed, or `None` when its end is no failure:
/// a client closed it, the server is stopping, or it exited with 0.
fn ended_by(exit: Option<Option<i32>>, asked: bool) -> Option<String> {
    match exit {
        _ if asked => None,
        Some(Some(0)) => None,
        Some(Some(code)) => Some(format!("the agent exited with code {code}")),
        Some(None) => Some("the agent was stopped by a signal".into()),
        None => Some("the agent's output ended".into()),
    }
}
/// Answer `session`'s open question `id`, when `answer` fits it.
fn answer_question(session: &mut Session, id: &str, answer: UiAnswer) -> Result<(), String> {
    let index = session
        .questions
        .iter()
        .position(|question| question.id == id)
        .ok_or("that question was already answered, or it expired")?;
    if !session.questions[index].method.accepts(&answer) {
        return Err("that answer does not fit the question".into());
    }
    session.questions.remove(index);
    let process = session.process.as_ref().ok_or(NO_SESSION)?;
    process
        .respond_ui(id, answer)
        .map_err(|err| format!("{err:#}"))
}

/// Moves one session's records to one client, on a thread of its own.
struct Forwarder {
    session: String,
    /// The attachment's number: its Desktop requests' tag.
    tag: u64,
    connection: Arc<Connection>,
    /// Told when one of [`PICKS`] is answered.
    server: Weak<Server>,
    records: async_channel::Receiver<Value>,
    pending: Pending,
    gate: Gate,
    process: Weak<PiProcess>,
}

impl Forwarder {
    /// Send the snapshot, then every record, until the client falls behind
    /// or the agent stops. `messages` and `state` are the ids of the
    /// `get_messages` and `get_state` requests sent after the tap began.
    fn run(self, messages: &str, state: &str) -> End {
        if let Err(end) = self.join(messages, state) {
            return end;
        }
        loop {
            let sent = match self.next() {
                Ok(record) => self.forward(record),
                Err(end) => Err(end),
            };
            if let Err(end) = sent {
                return end;
            }
        }
    }

    /// Records before the `get_messages` answer are in it, except the
    /// questions, which go in the snapshot; those after it wait until the
    /// `get_state` answer completes the snapshot, then follow it.
    fn join(&self, messages: &str, state: &str) -> Result<(), End> {
        let mut questions: Vec<Value> = Vec::new();
        let mut conversation = None;
        let mut held = Vec::new();
        loop {
            let record = self.next()?;
            let answers = |id: &str| record["type"] == "response" && record["id"] == id;
            match &conversation {
                None if answers(messages) => {
                    let mut record = record;
                    let all = record["data"]["messages"].take();
                    conversation = Some(self.within_budget(all));
                }
                None if is_question(&record) => questions.push(record),
                None if record["type"] == "extension_ui_response" => {
                    questions.retain(|question| question["id"] != record["id"]);
                }
                None if record["type"] != "response" => {}
                Some(conversation) if answers(state) => {
                    let snapshot = wire::snapshot(
                        &self.session,
                        conversation.clone(),
                        record["data"].clone(),
                        questions,
                    );
                    self.send(&snapshot)?;
                    for record in held {
                        self.forward(record)?;
                    }
                    return Ok(());
                }
                _ if held.len() == BACKLOG => return Err(End::Behind),
                _ => held.push(record),
            }
        }
    }

    /// The next record, or why there is none: a tap closed while its agent
    /// runs was full.
    fn next(&self) -> Result<Value, End> {
        if self.records.is_closed() && !self.stopped() {
            return Err(End::Behind);
        }
        self.records.recv_blocking().map_err(|_| {
            if self.stopped() {
                End::Stopped
            } else {
                End::Behind
            }
        })
    }

    fn stopped(&self) -> bool {
        self.process.upgrade().is_none_or(|process| process.ended())
    }

    /// Send `record` as the relay message it makes: a response to one of
    /// this client's requests with its id back, an answer as `resolved`,
    /// anything else as an event. Other clients' responses are not sent.
    fn forward(&self, record: Value) -> Result<(), End> {
        let message = match record["type"].as_str() {
            Some("response") => {
                let ours = record["id"].as_str().unwrap_or_default();
                let Some(id) = self.pending.lock().unwrap().remove(ours) else {
                    return Ok(());
                };
                let command = record["command"].as_str().unwrap_or_default();
                if PICKS.contains(&command)
                    && let Some(server) = self.server.upgrade()
                {
                    server.remember_file_later(&self.session);
                }
                let mut record = record;
                if record["command"] == "get_messages" && record["data"]["messages"].is_array() {
                    let all = record["data"]["messages"].take();
                    record["data"]["messages"] = self.within_budget(all);
                }
                wire::response(&self.session, &id, record)
            }
            Some("extension_ui_response") => {
                wire::resolved(&self.session, record["id"].as_str().unwrap_or_default())
            }
            // A Desktop answer, or an Agent UI event's outcome, reaches only
            // the attachment that asked.
            Some("extension_ui_request") => match wire::desktop_record(record, self.tag)
                .and_then(|record| wire::ui_outcome_record(record, self.tag))
            {
                Some(record) => wire::event(&self.session, record),
                None => return Ok(()),
            },
            _ => wire::event(&self.session, record),
        };
        self.send(&message)
    }

    /// `messages`, a conversation, cut to its newest messages within
    /// [`CONVERSATION_BUDGET`]; the server's log says how many it left out.
    fn within_budget(&self, messages: Value) -> Value {
        let (kept, left_out) = newest_that_fit(messages, CONVERSATION_BUDGET, NEWEST_MESSAGE_LIMIT);
        if left_out > 0 {
            eprintln!(
                "session {}: sent without its {left_out} oldest messages, too big for one message",
                self.session
            );
        }
        kept
    }

    /// Send `message` once the client has caught up to [`WINDOW`], unless
    /// its backlog overflows or its connection closes first.
    fn send(&self, message: &Value) -> Result<(), End> {
        while self.connection.unsent() > WINDOW {
            if self.connection.incoming().is_closed()
                || (self.records.is_closed() && !self.stopped())
            {
                return Err(End::Behind);
            }
            std::thread::sleep(WAIT_STEP);
        }
        self.gate.send(&self.connection, message)
    }
}

/// The newest of `messages` whose JSON fits in `budget` bytes, oldest
/// first, and how many older ones were left out. The tail is contiguous: it
/// stops at the first message that does not fit. The newest message is
/// kept alone when it passes the budget but not `newest_limit`. Anything
/// but an array is kept as it is.
fn newest_that_fit(messages: Value, budget: usize, newest_limit: usize) -> (Value, usize) {
    let Value::Array(messages) = messages else {
        return (messages, 0);
    };
    let mut used = 0usize;
    let mut first_kept = messages.len();
    for (index, message) in messages.iter().enumerate().rev() {
        let size = serde_json::to_vec(message).map_or(usize::MAX, |json| json.len() + 1);
        let newest = index + 1 == messages.len();
        match used.checked_add(size) {
            Some(total) if total <= budget => used = total,
            _ if newest && size <= newest_limit => {
                first_kept = index;
                break;
            }
            _ => break,
        }
        first_kept = index;
    }
    let kept = messages.into_iter().skip(first_kept).collect();
    (Value::Array(kept), first_kept)
}

/// Whether `record` is a question the agent waits on: a dialog request.
fn is_question(record: &Value) -> bool {
    record["type"] == "extension_ui_request"
        && serde_json::from_value::<UiRequest>(record.clone())
            .is_ok_and(|request| request.method.is_dialog())
}

/// The conversation a Claude Code session starts on, and the entry it goes
/// on from: the one its saved `resume` transcript holds (what Claude Code
/// named last), else the launch's own, from its `at` entry.
fn claude_start(
    claude: &pi_rpc::remote::relay::ClaudeLaunch,
    resume: Option<&str>,
) -> (Option<String>, Option<String>) {
    match resume.and_then(|file| pi_rpc::claude::conversation_id(std::path::Path::new(file))) {
        Some(id) => (Some(id), None),
        None => (
            claude.session.clone(),
            claude.session.as_ref().and(claude.at.clone()),
        ),
    }
}

/// Whether an agent started by `launch` got the agent's hand-off tool:
/// its variables set `POLYMATE_HANDOFF` to `1`, the only value the tool
/// registers on. The app trusts this for its own server's sessions only.
fn launched_with_hand_off(launch: Option<&Launch>) -> bool {
    launch.is_some_and(|launch| {
        launch
            .env
            .iter()
            .any(|(key, value)| key == pi_rpc::genui::HANDOFF_ENV && value == "1")
    })
}

#[cfg(test)]
mod tests {

    /// A session is listed as launched with the agent's hand-off tool only
    /// when its launch set `POLYMATE_HANDOFF=1`: not without a launch, not
    /// without the variable, not with another value.
    #[test]
    fn only_a_launch_with_the_hand_off_variable_lists_the_tool() {
        use pi_rpc::remote::relay::Launch;
        let with = |env: &[(&str, &str)]| Launch {
            env: env
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            ..Launch::default()
        };
        let on = with(&[("GENTLE_UI_MODE", "full"), ("POLYMATE_HANDOFF", "1")]);
        assert!(super::launched_with_hand_off(Some(&on)));
        assert!(!super::launched_with_hand_off(None));
        assert!(!super::launched_with_hand_off(Some(&with(&[]))));
        for value in ["0", "", "true", " 1"] {
            let other = with(&[("POLYMATE_HANDOFF", value)]);
            assert!(!super::launched_with_hand_off(Some(&other)), "{value:?}");
        }
        let when_only = with(&[("POLYMATE_HANDOFF_WHEN", "1")]);
        assert!(!super::launched_with_hand_off(Some(&when_only)));
    }

    /// Only this machine's clients may choose how an agent starts, so the
    /// `hello` paired devices get says nothing of Claude Code.
    #[test]
    fn a_paired_device_is_not_told_about_claude_code() {
        assert!(super::hello(false).get("claude").is_none());
        assert!(super::hello(true).get("claude").is_none());
    }

    /// A conversation too big for one message keeps its newest messages that
    /// fit, in order, and says how many older ones it left out; the newest
    /// one is kept even past the budget, up to its own limit.
    #[test]
    fn a_huge_conversation_keeps_its_newest_messages_that_fit() {
        let message =
            |n: u32| serde_json::json!({"role": "user", "text": format!("message {n:04}")});
        let size = serde_json::to_vec(&message(0)).unwrap().len() + 1;
        let all = serde_json::Value::Array((0..10).map(message).collect());

        let fit = |budget, newest_limit| super::newest_that_fit(all.clone(), budget, newest_limit);

        let (kept, left_out) = fit(size * 3, size * 3);
        assert_eq!(left_out, 7);
        assert_eq!(
            kept,
            serde_json::json!([message(7), message(8), message(9)])
        );

        assert_eq!(fit(usize::MAX, usize::MAX), (all.clone(), 0));

        // The newest message alone passes the budget: it is still kept,
        // up to its own limit, and nothing older comes with it.
        assert_eq!(fit(size - 1, size), (serde_json::json!([message(9)]), 9));
        assert_eq!(fit(size - 1, size - 1), (serde_json::json!([]), 10));

        let not_a_list = serde_json::json!({"messages": "?"});
        assert_eq!(
            super::newest_that_fit(not_a_list.clone(), 1, 1),
            (not_a_list, 0)
        );
    }

    /// A Claude Code session starts again in the mode, on the model and with
    /// the effort it was left with, not the ones it first started with.
    #[test]
    fn a_claude_session_keeps_what_it_was_last_on() {
        use pi_rpc::remote::relay::ClaudeLaunch;
        let mut launch = ClaudeLaunch {
            mode: Some("super-yolo".into()),
            ..Default::default()
        };
        let said = json!({"mode": "plan", "model": "opus[1m]", "effort": null, "worksOn": false});
        assert!(super::keep_picks(&mut launch, &said));
        assert_eq!(launch.mode.as_deref(), Some("plan"));
        assert_eq!(launch.model.as_deref(), Some("opus[1m]"));
        assert_eq!(launch.effort, None);
        assert!(!super::keep_picks(&mut launch, &said), "nothing new");
        assert!(!super::keep_picks(&mut launch, &Value::Null));
        assert_eq!(launch.mode.as_deref(), Some("plan"));
    }

    /// A name a saved launch can't hold would leave all of it unreadable, so
    /// it isn't kept, nor the older one the session is no longer on.
    #[test]
    fn a_pick_that_can_not_be_saved_leaves_the_launch_readable() {
        use pi_rpc::remote::relay::ClaudeLaunch;
        let mut launch = Launch {
            claude: Some(ClaudeLaunch {
                model: Some("opus".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let said = json!({"mode": "plan", "model": "my model", "effort": "very high"});
        let claude = launch.claude.as_mut().unwrap();
        assert!(super::keep_picks(claude, &said));
        assert_eq!((&claude.model, &claude.effort), (&None, &None));
        let read = Launch::parse(&launch.to_json()).expect("readable");
        assert_eq!(read.claude.unwrap().mode.as_deref(), Some("plan"));
    }

    #[test]
    fn an_agent_with_work_of_its_own_may_not_rest() {
        assert!(!super::works_on(
            &json!({"isStreaming": false, "claude": {"worksOn": false}})
        ));
        assert!(super::works_on(&json!({"claude": {"worksOn": true}})));
        assert!(super::works_on(&json!({"isCompacting": true})));
        assert!(super::works_on(&json!({"pendingMessageCount": 1})));
    }

    #[test]
    fn the_rest_wait_is_a_minute_unless_set_and_zero_is_never() {
        let secs = |set| super::rest_after(set).map(|after| after.as_secs());
        assert_eq!(secs(None), Some(60));
        assert_eq!(secs(Some("5")), Some(5));
        assert_eq!(secs(Some("0")), None);
        assert_eq!(secs(Some("soon")), Some(60));
    }

    /// A Claude Code session resumes the transcript it saved last; without
    /// one, the launch's conversation, from its entry when it names one.
    #[test]
    fn a_claude_session_starts_on_its_saved_conversation_first() {
        use pi_rpc::remote::relay::ClaudeLaunch;
        let launch = ClaudeLaunch {
            session: Some("s1".into()),
            at: Some("e7".into()),
            ..Default::default()
        };
        let saved = "/p/projects/x/0557f077-5c99-474d-900d-14f21e6dbdf2.jsonl";
        assert_eq!(
            super::claude_start(&launch, Some(saved)),
            (Some("0557f077-5c99-474d-900d-14f21e6dbdf2".into()), None)
        );
        assert_eq!(
            super::claude_start(&launch, None),
            (Some("s1".into()), Some("e7".into()))
        );
        assert_eq!(
            super::claude_start(&ClaudeLaunch::default(), Some("/p/not-a-transcript.txt")),
            (None, None)
        );
    }
    use super::*;

    #[test]
    fn a_session_works_while_a_subagent_or_job_it_started_runs() {
        let mut background = std::collections::BTreeSet::new();
        let agent = |status: &str| json!({"gentleAgents": {"taskId": "t1", "agent": "gentle-ai-worker", "status": status, "mode": "background"}});
        let job = |status: &str| json!({"gentleJobs": {"jobId": "job-1", "kind": "command", "status": status, "exitCode": null}});
        assert!(note_background(&mut background, &agent("running")));
        assert!(note_background(&mut background, &job("running")));
        assert!(
            !note_background(&mut background, &job("running")),
            "no change"
        );
        assert_eq!(background.len(), 2);
        assert!(note_background(&mut background, &agent("completed")));
        assert!(note_background(&mut background, &job("exited")));
        assert!(background.is_empty());
        // A subagent run to its end in the turn is never counted.
        assert!(!note_background(&mut background, &agent("failed")));
        assert!(!note_background(&mut background, &json!({"other": 1})));
    }

    #[test]
    fn a_folder_is_absolute_existing_and_may_start_at_home() {
        let temp = std::env::temp_dir();
        assert_eq!(
            folder(temp.to_str().unwrap()),
            Ok(dunce::canonicalize(&temp).unwrap())
        );
        assert!(folder("relative/dir").is_err());
        assert!(folder("/definitely/not/here/gentle").is_err());
        if let Some(home) = paths::home() {
            let home = dunce::canonicalize(home).unwrap();
            assert_eq!(folder("~"), Ok(home.clone()));
            assert_eq!(folder(" ~/ "), Ok(home));
        }
        // `~user` is not expanded.
        assert!(folder("~root-nobody-here").is_err());
    }

    /// A server for tests in `gss-<name>-<pid>`, with `terminals`.
    fn test_server(
        name: &str,
        #[cfg(unix)] terminals: Option<crate::terminal::Terminals>,
    ) -> Arc<Server> {
        #[cfg(unix)]
        let has_terminals = terminals.is_some();
        #[cfg(not(unix))]
        let has_terminals = false;
        let paths =
            Paths::in_dir(&std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id())));
        Arc::new(Server {
            state: Mutex::default(),
            counter: AtomicU64::default(),
            pairing: Mutex::new(Pairing::load(&paths.dir, hello(has_terminals))),
            tailnet: Mutex::new(Tailnet {
                switch: tailnet::Switch::load(&paths.dir),
                allow_identified: true,
                listening: None,
                error: None,
            }),
            role: Mutex::new(Role::load(&paths.dir)),
            instance: "test".into(),
            hub: Mutex::default(),
            #[cfg(unix)]
            terminals,
            logins: Arc::default(),
            web: Mutex::new(Web {
                switch: tailnet::Switch::read(&paths.dir.join("web.json"), web::DEFAULT_PORT),
                local: false,
                running: None,
                error: None,
                retry: None,
            }),
            paths,
        })
    }

    /// A client of `server` on this machine, over loopback, the app when
    /// `app`.
    fn local_client(server: &Arc<Server>, app: bool) -> (Connection, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let accepted = Stream::Tcp(listener.accept().unwrap().0);
        let client = Connection::plain(Stream::Tcp(peer), "test".into()).unwrap();
        let accepted = Connection::plain(accepted, "test".into()).unwrap();
        let server = server.clone();
        let task = std::thread::spawn(move || server.admit(accepted, Via::Local, None));
        plain::greet(&client, HELLO_DEADLINE).unwrap().unwrap();
        if app {
            client.send(&wire::app("es")).unwrap();
        }
        // Answered once what came before it is done.
        client.send(&json!({"type": "list"})).unwrap();
        let listed = plain::first_message(&client, HELLO_DEADLINE).unwrap();
        assert_eq!(listed["type"], "sessions");
        (client, task)
    }

    /// Quitting from the icon asks the app, which stops the server as it
    /// goes. An app that answered "no" may go later, or lose its connection:
    /// the server stays, with its agents. Without an app it stops at once.
    #[test]
    fn quitting_leaves_it_to_the_app_and_stops_without_one() {
        #[cfg(unix)]
        let server = |name| test_server(name, None);
        #[cfg(not(unix))]
        let server = test_server;

        let waits = server("quit-app");
        let (app, serving) = local_client(&waits, true);
        waits.quit();
        let asked = plain::first_message(&app, HELLO_DEADLINE).unwrap();
        assert_eq!(asked["type"], wire::QUIT_APP);
        drop(app);
        serving.join().unwrap();
        assert!(!waits.stopping(), "the app didn't say to stop");

        let (app, serving) = local_client(&waits, true);
        waits.quit();
        app.send(&json!({"type": "stop_server"})).unwrap();
        serving.join().unwrap();
        assert!(waits.stopping());
        assert!(waits.visit().is_none(), "nobody comes in any more");

        let alone = server("quit-alone");
        alone.quit();
        assert!(alone.stopping());
    }

    /// A client admitted to `server` as `via`: its connection, the `hello`
    /// it got and the task serving it.
    #[cfg(unix)]
    fn join(server: &Arc<Server>, via: Via) -> (Connection, Value, std::thread::JoinHandle<()>) {
        let (peer, accepted) = std::os::unix::net::UnixStream::pair().unwrap();
        let client = Connection::plain(Stream::Unix(peer), "test".into()).unwrap();
        let accepted = Connection::plain(Stream::Unix(accepted), "test".into()).unwrap();
        let server = server.clone();
        let task = std::thread::spawn(move || server.admit(accepted, via, None));
        let hello = plain::greet(&client, HELLO_DEADLINE).unwrap().unwrap();
        (client, hello, task)
    }

    /// Every terminal request, for a terminal nobody has.
    #[cfg(unix)]
    fn terminal_requests() -> [Value; 6] {
        [
            json!({"type":"terminal_list", "id":"list"}),
            json!({"type":"terminal_open", "id":"open", "cwd":"/", "rows":24, "cols":80}),
            json!({"type":"terminal_attach", "id":"attach", "terminal":"missing"}),
            json!({"type":"terminal_input", "id":"input", "terminal":"missing", "data":"Cg=="}),
            json!({"type":"terminal_resize", "id":"resize", "terminal":"missing", "rows":30, "cols":90}),
            json!({"type":"terminal_close", "id":"close", "terminal":"missing"}),
        ]
    }

    /// Terminals are for whoever may run a program here (`exec`): this
    /// machine's programs, a paired device, the owner over the tailnet;
    /// someone let in only by `--tailnet-allow-identified` is refused as
    /// `exec` refuses them. Every client's `hello` says the server has them.
    #[cfg(unix)]
    #[test]
    fn terminal_sessions_are_for_whoever_may_run_a_program_here() {
        let server = test_server(
            "terminal-via",
            Some(crate::terminal::Terminals::start().unwrap()),
        );

        {
            let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
            assert_eq!(hello["terminalSessions"], true, "as `exec`: {hello}");
            for message in terminal_requests() {
                client.send(&message).unwrap();
                assert_eq!(
                    plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":message["id"], "message":NOT_OWNER_EXEC})
                );
            }
            drop(client);
            task.join().unwrap();
        }

        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, hello, task) = join(&server, via);
            assert_eq!(hello["terminalSessions"], true);
            owner
                .send(&json!({"type":"terminal_list", "id":"list"}))
                .unwrap();
            assert_eq!(
                plain::first_message(&owner, HELLO_DEADLINE).unwrap(),
                json!({"type":"terminals", "id":"list", "terminals":[]}),
                "{via:?}"
            );
            drop(owner);
            task.join().unwrap();
        }
    }

    /// Reading this machine's Engram is for whoever may run a program here:
    /// someone let in only by `--tailnet-allow-identified` is refused before
    /// anything is read. Every client's `hello` says the server reads it.
    #[cfg(unix)]
    #[test]
    fn engram_reads_are_for_whoever_may_run_a_program_here() {
        let server = test_server("engram-via", None);
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["engram"], true, "{hello}");
        let read = json!({"type":"engram", "id":"m1", "read":{"kind":"recent", "limit":5}});
        client.send(&read).unwrap();
        assert_eq!(
            plain::first_message(&client, HELLO_DEADLINE).unwrap(),
            json!({"type":"error", "id":"m1",
                "message":"only this machine's owner may read its memory"})
        );
        drop(client);
        task.join().unwrap();
    }

    /// Reading this machine's files is for whoever may run a program here:
    /// someone let in only by `--tailnet-allow-identified` is refused before
    /// anything is read. Every client's `hello` says the server reads them.
    #[cfg(unix)]
    #[test]
    fn file_reads_are_for_whoever_may_run_a_program_here() {
        let server = test_server("files-via", None);
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["files"], true, "{hello}");
        for read in [
            wire::fs_list("l1", "/", true),
            wire::fs_read("r1", "/etc/hosts", 10),
        ] {
            client.send(&read).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":read["id"],
                    "message":"only this machine's owner may read its files"})
            );
        }
        drop(client);
        task.join().unwrap();
        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, _, task) = join(&server, via);
            owner.send(&wire::fs_read("r1", "/", 10)).unwrap();
            let answer = plain::first_message(&owner, HELLO_DEADLINE).unwrap();
            assert_eq!(
                (&answer["type"], &answer["id"]),
                (&json!("error"), &json!("r1")),
                "{via:?}: a folder isn't read, but it was asked: {answer}"
            );
            assert_ne!(
                answer["message"],
                "only this machine's owner may read its files"
            );
            drop(owner);
            task.join().unwrap();
        }
    }

    /// Signing in to providers on this machine is for whoever may run a
    /// program here: someone let in only by `--tailnet-allow-identified` is
    /// refused every sign-in message before any helper starts. Every
    /// client's `hello` says the server signs in.
    #[cfg(unix)]
    #[test]
    fn sign_ins_are_for_whoever_may_run_a_program_here() {
        let server = test_server("login-via", None);
        let requests = [
            wire::login_open("s1"),
            wire::login_input("s1", &pi_rpc::LoginRequest::List),
            wire::login_close("s1"),
        ];
        let (client, hello, task) = join(&server, Via::Tailnet { owner: false });
        assert_eq!(hello["login"], true, "{hello}");
        for message in &requests {
            client.send(message).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":"s1",
                    "message":"only this machine's owner may sign in to its providers"})
            );
        }
        drop(client);
        task.join().unwrap();
        // The owner is past the gate: no helper is open by that name.
        for via in [Via::Local, Via::Paired, Via::Tailnet { owner: true }] {
            let (owner, hello, task) = join(&server, via);
            assert_eq!(hello["login"], true, "{via:?}");
            for message in &requests[1..] {
                owner.send(message).unwrap();
                assert_eq!(
                    plain::first_message(&owner, HELLO_DEADLINE).unwrap(),
                    json!({"type":"error", "id":"s1", "message":"there is no such sign-in helper"}),
                    "{via:?}"
                );
            }
            drop(owner);
            task.join().unwrap();
        }
    }

    /// A Unix server whose terminals couldn't start serves without them:
    /// its `hello` doesn't say it has them, and every terminal request is
    /// refused as on Windows.
    #[cfg(unix)]
    #[test]
    fn a_server_whose_terminals_could_not_start_serves_without_them() {
        assert!(hello(false).get("terminalSessions").is_none());
        let server = test_server("terminal-none", None);
        let (client, hello, task) = join(&server, Via::Local);
        assert!(hello.get("terminalSessions").is_none(), "{hello}");
        assert_eq!(hello["exec"], true, "{hello}");
        for message in terminal_requests() {
            client.send(&message).unwrap();
            assert_eq!(
                plain::first_message(&client, HELLO_DEADLINE).unwrap(),
                json!({"type":"error", "id":message["id"], "message":"terminal sessions are unavailable"})
            );
        }
        drop(client);
        task.join().unwrap();
    }

    #[test]
    fn tailnet_options_parse_and_give_back_the_same_arguments() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let idle = Options::parse(&args(&["--stop-when-idle"])).unwrap();
        assert!(idle.stop_when_idle && !Options::default().stop_when_idle);
        assert_eq!(idle.args(), ["--stop-when-idle"]);
        assert_eq!(Options::parse(&[]).unwrap(), Options::default());
        let default = Options::parse(&args(&["--tailnet"])).unwrap();
        assert_eq!(default.tailnet, Some(pi_rpc::remote::tailnet::DEFAULT_PORT));
        let open =
            Options::parse(&args(&["--tailnet-allow-identified", "--tailnet=7297"])).unwrap();
        assert_eq!(Options::parse(&open.args()).unwrap(), open);
        assert_eq!(
            Options::parse(&args(&["--web"])).unwrap().web,
            Some(web::DEFAULT_PORT)
        );
        let phone = Options::parse(&args(&["--web-local", "--web=8080", "--tailnet"])).unwrap();
        assert_eq!((phone.web, phone.web_local), (Some(8080), true));
        assert_eq!(Options::parse(&phone.args()).unwrap(), phone);
        for wrong in [
            &["--web=0"][..],
            &["--tailnet=0"],
            &["--tailnet=x"],
            &["--tailnet-allow-identified"],
            &["--listen"],
        ] {
            assert!(Options::parse(&args(wrong)).is_err(), "{wrong:?}");
        }
    }
}
