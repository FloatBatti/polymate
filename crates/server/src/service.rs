//! Running the server: in the background on demand (`start`, which `stdio`
//! uses too), stopping it, asking how it is, and starting it with the
//! machine or the session (`install`):
//!
//! - Linux: a systemd user service, at boot and, with linger, while the
//!   account is logged out.
//! - macOS: a launchd agent in `~/Library/LaunchAgents`, at login, kept
//!   alive.
//! - Windows: `polymate-server start` in the account's `Run` key, at
//!   sign-in. No administrator is needed for any of them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use pi_rpc::remote::{Connection, plain, relay};
use serde_json::json;

use crate::bridge;
use crate::host::Options;
use crate::local;
use crate::paths::{self, Paths};

/// The systemd user unit (Linux).
const UNIT: &str = "polymate-server.service";
/// The launchd agent's label (macOS).
const LABEL: &str = "dev.floatbatti.polymate.server";
/// The `Run` value (Windows).
const RUN_VALUE: &str = "polymate Server";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// What `batrix-ai-server install` registered before the server was renamed
/// polymate-server: [`UNIT`], [`LABEL`] and [`RUN_VALUE`] then.
const FORMER_UNIT: &str = "batrix-ai-server.service";
const FORMER_LABEL: &str = "dev.floatbatti.batrix-ai.server";
const FORMER_RUN_VALUE: &str = "batrix-ai Server";

/// How long the server may take to answer a client here.
const ANSWER_DEADLINE: Duration = Duration::from_secs(10);

/// Start a server with `options` in the background unless one answers at
/// the endpoint (whatever its options; one that would stop by itself stays
/// from now on, unless `options` ask for such a one too). `true` when this
/// started one; it listens once this returns.
pub fn start(paths: &Paths, options: &Options) -> Result<bool> {
    paths.create()?;
    let mut attempt = 1;
    while let Ok(socket) = local::connect(paths) {
        if options.stop_when_idle {
            return Ok(false);
        }
        match stay(socket) {
            Ok(()) => return Ok(false),
            // It was stopping as this came: the next one is started here.
            Err(_) if attempt < bridge::ATTEMPTS => attempt += 1,
            Err(error) => return Err(error),
        }
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log)
        .with_context(|| format!("could not open {}", paths.log.display()))?;
    let exe = std::env::current_exe()?;
    let mut command = Command::new(exe);
    command
        .arg("run")
        .args(options.args())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    let mut child = spawn_detached(&mut command).context("could not start the server")?;
    let until = Instant::now() + ANSWER_DEADLINE;
    while Instant::now() < until {
        if local::connect(paths).is_ok() {
            return Ok(true);
        }
        if let Some(status) = child.try_wait()? {
            bail!(
                "the server stopped at once ({status}); see {}",
                paths.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bridge::wait_for(paths, Duration::ZERO).map(|_| true)
}

/// Tell the server at `socket` to stay; it has once this returns.
fn stay(socket: local::LocalStream) -> Result<()> {
    let connection = join(socket)?;
    connection.send(&json!({"type": relay::STAY}))?;
    // Answered after what came before it.
    connection.send(&json!({"type": "list"}))?;
    plain::first_message(&connection, ANSWER_DEADLINE)
        .ok_or_else(|| anyhow!("the server that runs here did not answer"))?;
    Ok(())
}

/// Open the app at `program`, which outlives this server.
#[cfg(windows)]
pub fn open_app(program: &Path) -> std::io::Result<()> {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(home) = paths::home() {
        command.current_dir(home);
    }
    spawn_detached(&mut command).map(drop)
}

/// Start `command` so that it outlives what started it: an SSH session or a
/// terminal ending doesn't take it along.
fn spawn_detached(command: &mut Command) -> std::io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        command.spawn()
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // Out of the job OpenSSH (or a terminal) closes with the session,
        // when the job allows it; otherwise as before.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        keep_std_handles_here();
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        command.spawn().or_else(|_| {
            command.creation_flags(flags);
            command.spawn()
        })
    }
}

/// Keep this process's stdin, stdout and stderr out of the server it starts.
/// `Command` starts a child with `bInheritHandles`, so Windows gives it every
/// inheritable handle of this process, not only the three it is handed, and
/// ours are inheritable: an SSH session's channel (`stdio`), or the pipes of
/// whoever reads this command's output (`start`). The server would hold them
/// open as long as it runs, and that reader would never see them end. This
/// process goes on using them. A handle that fails to change (none, with no
/// console) has no reader to keep waiting.
#[cfg(windows)]
fn keep_std_handles_here() {
    use std::os::windows::io::AsRawHandle as _;
    use std::os::windows::raw::HANDLE;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: HANDLE, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // SAFETY: the call only clears the inheritance flag of a handle; one
        // that isn't open (null, or none) makes it fail and changes nothing.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// Ask the server to stop its sessions and exit, and wait until it has.
pub fn stop(paths: &Paths) -> Result<()> {
    let Ok(connection) = connect(paths) else {
        println!("not running");
        return Ok(());
    };
    connection.send(&json!({"type": "stop_server"}))?;
    let until = Instant::now() + ANSWER_DEADLINE;
    while local::connect(paths).is_ok() {
        if Instant::now() >= until {
            bail!("the server did not stop within {ANSWER_DEADLINE:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("stopped");
    Ok(())
}

pub fn status(paths: &Paths) -> Result<()> {
    let connection = match connect(paths) {
        Ok(connection) => connection,
        Err(error) => {
            println!("not running ({error:#})");
            return Ok(());
        }
    };
    connection.send(&json!({"type": "list"}))?;
    let list = plain::first_message(&connection, ANSWER_DEADLINE)
        .ok_or_else(|| anyhow!("the server did not list its sessions"))?;
    let sessions = list["sessions"].as_array().cloned().unwrap_or_default();
    println!(
        "running; endpoint {}; {} session(s)",
        paths.endpoint.display(),
        sessions.len()
    );
    for session in sessions {
        println!(
            "  {}  {}  {}",
            session["id"].as_str().unwrap_or_default(),
            session["title"].as_str().unwrap_or_default(),
            session["cwd"].as_str().unwrap_or_default()
        );
    }
    // Whether it serves the phone, never where: the prefix is secret, and
    // this output ends up pasted in bug reports. `phone-url` says where.
    if let Ok(web) = web_status(&connection) {
        match (web.on, web.error) {
            (false, _) => {}
            (true, Some(error)) => println!("phone access: not serving ({error})"),
            (true, None) => {
                println!("phone access: serving; `polymate-server phone-url` says how to reach it")
            }
        }
    }
    Ok(())
}

/// `phone-url`: how the phone reaches this machine (the `tailscale serve`
/// command with the secret prefix, then the address to open on it), or why
/// it can't. It fails when no server answers, and never starts one.
pub fn phone_url(paths: &Paths) -> Result<()> {
    let connection = connect(paths).map_err(|error| {
        anyhow!(
            "no server runs here ({error:#}); `polymate-server start --web` starts one \
             serving the phone"
        )
    })?;
    let web = web_status(&connection)?;
    if !web.on {
        bail!(
            "phone access is off; start the server with --web, or switch it on in Gentle Shell \
             Desktop under Configuration > Remote access > Tailnet > Phone access"
        );
    }
    if let Some(error) = web.error {
        bail!("phone access is not serving: {error}");
    }
    // `tailscale serve --bg` serves HTTPS on this machine's MagicDNS name.
    let open = crate::tailnet::Tailscale::find()
        .and_then(|tailscale| tailscale.status())
        .ok()
        .and_then(|status| status.name)
        .map_or_else(
            || "this machine's tailnet address (https://<machine>.<tailnet>.ts.net/)".to_string(),
            |name| format!("https://{name}/"),
        );
    println!(
        "Run this once on this machine:\n  tailscale serve --bg http://127.0.0.1:{}/{}",
        web.port, web.prefix
    );
    println!(
        "Then open {open} on your phone, on the same tailnet, signed in to Tailscale as this \
         machine's owner."
    );
    Ok(())
}

/// How the server says phone access stands.
fn web_status(connection: &Connection) -> Result<relay::WebStatus> {
    connection.send(&relay::web(None))?;
    loop {
        let message = plain::first_message(connection, ANSWER_DEADLINE)
            .ok_or_else(|| anyhow!("the server did not say how phone access stands"))?;
        if message["type"] == "hosting" {
            return relay::WebStatus::parse(&message)
                .ok_or_else(|| anyhow!("the server did not say how phone access stands"));
        }
    }
}

/// `list`: this machine's sessions (id, state, title, folder), as a table
/// or, with `json`, a JSON array. It fails when no server answers, and
/// never starts one. Sessions closed with undo are out of it, as out of
/// every list a person sees.
pub fn list(paths: &Paths, json: bool) -> Result<()> {
    let connection = connect(paths).map_err(|error| {
        anyhow!("no server runs here ({error:#}); `polymate-server start` starts one")
    })?;
    connection.send(&json!({"type": "list"}))?;
    let listed = loop {
        let message = plain::first_message(&connection, ANSWER_DEADLINE)
            .ok_or_else(|| anyhow!("the server did not list its sessions"))?;
        if message["type"] == "sessions" {
            break message;
        }
    };
    let sessions: Vec<relay::SessionInfo> = relay::parse_sessions(&listed)
        .into_iter()
        .filter(|session| !session.closed)
        .collect();
    let state = |session: &relay::SessionInfo| session.activity.map_or("", |a| a.as_str());
    if json {
        let entries: Vec<serde_json::Value> = sessions
            .iter()
            .map(|session| {
                json!({"id": session.id, "state": session.activity.map(|a| a.as_str()),
                    "title": session.title, "cwd": session.cwd})
            })
            .collect();
        println!("{}", serde_json::Value::Array(entries));
        return Ok(());
    }
    if sessions.is_empty() {
        println!("no sessions");
        return Ok(());
    }
    let width = |header: &str, column: &dyn Fn(&relay::SessionInfo) -> usize| {
        sessions
            .iter()
            .map(column)
            .chain([header.len()])
            .max()
            .unwrap_or(0)
    };
    let id = width("ID", &|s| s.id.chars().count());
    let states = width("STATE", &|s| state(s).len());
    let title = width("TITLE", &|s| s.title.chars().count());
    println!("{:id$}  {:states$}  {:title$}  CWD", "ID", "STATE", "TITLE");
    for session in &sessions {
        println!(
            "{:id$}  {:states$}  {:title$}  {}",
            session.id,
            state(session),
            session.title,
            session.cwd.as_deref().unwrap_or_default()
        );
    }
    Ok(())
}

/// A client connection to the running server, past `hello`.
fn connect(paths: &Paths) -> Result<Connection> {
    join(local::connect(paths)?)
}

/// A client connection over `socket`, the server's endpoint, past `hello`.
pub fn join(socket: local::LocalStream) -> Result<Connection> {
    let connection = Connection::plain(local::relay_stream(socket), "local".into())?;
    plain::greet(&connection, ANSWER_DEADLINE)?
        .ok_or_else(|| anyhow!("the server did not answer"))?;
    Ok(connection)
}

/// Start the server with `options` with the machine or the session, and
/// now; return once it listens. One started by hand is stopped first: it
/// would keep the endpoint.
pub fn install(paths: &Paths, options: &Options) -> Result<()> {
    let exe = dunce_exe()?;
    // Otherwise the server would start twice at sign-in, once by its former
    // name.
    if let Err(error) = retire_former() {
        eprintln!("could not remove the batrix-ai-server registration: {error:#}");
    }
    if local::connect(paths).is_ok() {
        stop(paths)?;
    }
    paths.create()?;
    if cfg!(target_os = "linux") {
        install_systemd(paths, &exe, options)?;
    } else if cfg!(target_os = "macos") {
        install_launchd(paths, &exe, options)?;
    } else if cfg!(windows) {
        install_run_key(paths, &exe, options)?;
    } else {
        bail!(
            "install knows systemd, launchd and Windows. Here, have your service manager \
             run `{} run`",
            exe.display()
        );
    }
    // The service manager returns once it started the process, before it
    // listens: `status` right after would say it isn't running.
    bridge::wait_for(paths, ANSWER_DEADLINE)?;
    println!("listening at {}", paths.endpoint.display());
    Ok(())
}

pub fn uninstall(paths: &Paths) -> Result<()> {
    let removed = if cfg!(target_os = "linux") {
        uninstall_systemd()?
    } else if cfg!(target_os = "macos") {
        uninstall_launchd()?
    } else if cfg!(windows) {
        uninstall_run_key()
    } else {
        None
    };
    let former = retire_former()?.map(|former| former.what);
    for what in removed.iter().chain(&former) {
        println!("removed {what}");
    }
    if removed.is_none() && former.is_none() {
        println!("no service installed");
    }
    if local::connect(paths).is_ok() {
        stop(paths)?;
    }
    Ok(())
}

/// When `batrix-ai-server install` registered the server to start with the
/// machine or the session, register this one instead, with the options that
/// one ran with, so the person keeps it starting there; the former one is
/// removed. When this server is registered already, its registration is
/// kept as it is and only the former one is removed: a removal that keeps
/// failing never brings the former options back over the person's own.
/// Called as the server starts serving: the new registration applies from
/// the next sign-in or boot, and this server goes on. A failure is said on
/// stderr and never stops the server. A server given its own state folder
/// (`POLYMATE_SERVER_DIR`: a test, a second copy) leaves the account's
/// registrations alone, as it leaves the former state folder.
pub fn adopt_former(paths: &Paths) {
    if std::env::var_os("POLYMATE_SERVER_DIR").is_some_and(|dir| !dir.is_empty()) {
        return;
    }
    let adopted = (|| -> Result<Option<(Adoption, String)>> {
        let Some(former) = find_former()? else {
            return Ok(None);
        };
        let adoption = adoption(registered()?, true);
        if adoption == Adoption::RegisterAndRetire {
            register(paths, &dunce_exe()?, &former.options)?;
        }
        if adoption != Adoption::Nothing {
            retire_former()?;
        }
        Ok(Some((adoption, former.what)))
    })();
    match adopted {
        Ok(Some((Adoption::RegisterAndRetire, what))) => {
            eprintln!("replaced {what} with this server's registration")
        }
        Ok(Some((Adoption::Retire, what))) => eprintln!("removed {what}"),
        Ok(_) => {}
        Err(error) => eprintln!("could not replace the batrix-ai-server registration: {error:#}"),
    }
}

/// What [`adopt_former`] does with a former registration.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Adoption {
    /// There is none.
    Nothing,
    /// Remove it; this server's own registration stays as it is.
    Retire,
    /// Register this server with its options, then remove it.
    RegisterAndRetire,
}

/// What to do given whether this server is registered and whether a former
/// registration was found.
fn adoption(registered: bool, former: bool) -> Adoption {
    match (registered, former) {
        (_, false) => Adoption::Nothing,
        (true, true) => Adoption::Retire,
        (false, true) => Adoption::RegisterAndRetire,
    }
}

/// Whether the person set the server up to always run (`install`): one
/// registered, unless this is a second copy with its own state folder, which
/// is none of the account's. Not knowing counts as yes.
pub fn keeps_running() -> bool {
    if std::env::var_os("POLYMATE_SERVER_DIR").is_some_and(|dir| !dir.is_empty()) {
        return false;
    }
    registered().unwrap_or_else(|error| {
        eprintln!("could not tell whether this server is installed: {error:#}");
        true
    })
}

/// Whether this server is registered to start with the machine or the
/// session: what `install` writes, where `uninstall` looks for it.
fn registered() -> Result<bool> {
    if cfg!(target_os = "linux") {
        // A unit file `install` wrote but could not enable does not start
        // anything: it is no registration to keep.
        if !config_dir()?.join("systemd/user").join(UNIT).exists() {
            return Ok(false);
        }
        let enabled = Command::new("systemctl")
            .args(["--user", "is-enabled", "--quiet", UNIT])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("could not run systemctl")?;
        Ok(enabled.success())
    } else if cfg!(target_os = "macos") {
        Ok(launch_agent()?.exists())
    } else if cfg!(windows) {
        let status = pi_rpc::command("reg")
            .args(["query", RUN_KEY, "/v", RUN_VALUE])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("could not run reg")?;
        Ok(status.success())
    } else {
        Ok(false)
    }
}

/// A registration `batrix-ai-server install` made: where it is, and the
/// options it ran the server with (the defaults when they can't be read
/// back).
#[derive(Debug, PartialEq)]
struct Former {
    what: String,
    options: Options,
}

/// The registration `batrix-ai-server install` made, if it is still there.
fn find_former() -> Result<Option<Former>> {
    if cfg!(target_os = "linux") {
        let unit = config_dir()?.join("systemd/user").join(FORMER_UNIT);
        if !unit.exists() {
            return Ok(None);
        }
        let args = std::fs::read_to_string(&unit)
            .ok()
            .and_then(|text| unit_args(&text));
        Ok(Some(Former {
            what: unit.display().to_string(),
            options: former_options(args),
        }))
    } else if cfg!(target_os = "macos") {
        let plist = former_launch_agent()?;
        if !plist.exists() {
            return Ok(None);
        }
        let args = std::fs::read_to_string(&plist)
            .ok()
            .and_then(|text| plist_args(&text));
        Ok(Some(Former {
            what: plist.display().to_string(),
            options: former_options(args),
        }))
    } else if cfg!(windows) {
        let output = pi_rpc::command("reg")
            .args(["query", RUN_KEY, "/v", FORMER_RUN_VALUE])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .context("could not run reg")?;
        if !output.status.success() {
            return Ok(None);
        }
        let args = run_value_args(&String::from_utf8_lossy(&output.stdout));
        Ok(Some(Former {
            what: format!(r"{RUN_KEY}\{FORMER_RUN_VALUE}"),
            options: former_options(args),
        }))
    } else {
        Ok(None)
    }
}

/// Remove the registration `batrix-ai-server install` made, as `uninstall`
/// removes this one, stopping what it runs (the former binary, never this
/// one); `None` when there was none.
fn retire_former() -> Result<Option<Former>> {
    let Some(former) = find_former()? else {
        return Ok(None);
    };
    if cfg!(target_os = "linux") {
        let _ = systemctl(&["disable", "--now", FORMER_UNIT]);
        std::fs::remove_file(&former.what)?;
        let _ = systemctl(&["daemon-reload"]);
    } else if cfg!(target_os = "macos") {
        let domain = launchd_domain()?;
        let _ = run(
            "launchctl",
            &["bootout", &format!("{domain}/{FORMER_LABEL}")],
        );
        std::fs::remove_file(&former.what)?;
    } else if cfg!(windows) {
        run("reg", &["delete", RUN_KEY, "/v", FORMER_RUN_VALUE, "/f"])?;
    }
    Ok(Some(former))
}

/// The options a former registration's arguments give; the defaults when
/// they could not be read or are not options this server knows.
fn former_options(args: Option<Vec<String>>) -> Options {
    args.and_then(|args| Options::parse(&args).ok())
        .unwrap_or_default()
}

/// The arguments after `verb` in `line`, a command line that starts with the
/// quoted program, as [`unit_text`] and [`run_line`] write it.
fn args_after(line: &str, verb: &str) -> Option<Vec<String>> {
    let (_, rest) = line.trim().strip_prefix('"')?.split_once('"')?;
    let mut words = rest.split_whitespace();
    (words.next()? == verb).then(|| words.map(String::from).collect())
}

/// The server's arguments in a unit [`unit_text`] wrote.
fn unit_args(text: &str) -> Option<Vec<String>> {
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="))?;
    args_after(line, "run")
}

/// The server's arguments in a launch agent [`plist_text`] wrote.
fn plist_args(text: &str) -> Option<Vec<String>> {
    let (_, rest) = text.split_once("<key>ProgramArguments</key>")?;
    let (array, _) = rest.split_once("</array>")?;
    let strings: Vec<String> = array
        .split("<string>")
        .skip(1)
        .filter_map(|item| item.split_once("</string>"))
        .map(|(item, _)| {
            item.replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&")
        })
        .collect();
    match strings.as_slice() {
        [_, verb, args @ ..] if verb == "run" => Some(args.to_vec()),
        _ => None,
    }
}

/// The server's arguments in what `reg query` prints for a `Run` value
/// [`run_line`] wrote.
fn run_value_args(output: &str) -> Option<Vec<String>> {
    let line = output
        .lines()
        .find_map(|line| line.split_once("REG_SZ").map(|(_, value)| value))?;
    args_after(line, "start")
}

/// Register the server to start with the machine or the session, without
/// starting it now.
fn register(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    if cfg!(target_os = "linux") {
        register_systemd(paths, exe, options).map(|_| ())
    } else if cfg!(target_os = "macos") {
        register_launchd(paths, exe, options).map(|_| ())
    } else if cfg!(windows) {
        register_run_key(exe, options)
    } else {
        Ok(())
    }
}

/// This program, as the service should run it.
fn dunce_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(std::fs::canonicalize(&exe)
        .map(|path| strip_verbatim(&path))
        .unwrap_or(exe))
}

/// `\\?\C:\…` (what Windows' canonicalize gives) as `C:\…`, which the
/// `Run` key and `cmd` take.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Write and enable the unit, which runs the server from the next boot.
fn register_systemd(paths: &Paths, exe: &Path, options: &Options) -> Result<PathBuf> {
    systemctl(&["--version"]).context("systemd's systemctl is not available")?;
    let dir = config_dir()?.join("systemd/user");
    std::fs::create_dir_all(&dir)?;
    let unit = dir.join(UNIT);
    std::fs::write(&unit, unit_text(exe, &options.args(), &paths.log))
        .with_context(|| format!("could not write {}", unit.display()))?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    Ok(unit)
}

fn install_systemd(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    let unit = register_systemd(paths, exe, options)?;
    // `enable --now` leaves a running server as it was: restart it, so a new
    // binary or new options apply, as launchd's bootout and bootstrap do.
    systemctl(&["restart", UNIT])?;
    println!(
        "installed {}; the server runs now and at boot",
        unit.display()
    );
    let linger = Command::new("loginctl")
        .arg("enable-linger")
        .status()
        .is_ok_and(|status| status.success());
    if !linger {
        println!(
            "To keep it running while you are logged out, run: sudo loginctl enable-linger {}",
            std::env::var("USER").unwrap_or_else(|_| "$USER".into())
        );
    }
    Ok(())
}

fn uninstall_systemd() -> Result<Option<String>> {
    let unit = config_dir()?.join("systemd/user").join(UNIT);
    if !unit.exists() {
        return Ok(None);
    }
    // Already stopped or never enabled is fine.
    let _ = systemctl(&["disable", "--now", UNIT]);
    std::fs::remove_file(&unit)?;
    let _ = systemctl(&["daemon-reload"]);
    Ok(Some(unit.display().to_string()))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let mut all = vec!["--user"];
    all.extend_from_slice(args);
    run("systemctl", &all)
}

fn config_dir() -> Result<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| paths::home().map(|home| home.join(".config")))
        .ok_or_else(|| anyhow!("no home folder"))
}

/// The unit that runs `exe` as the server with `args`, its output in `log`
/// (as `start` and launchd write it; the journal has systemd's own lines).
/// systemd ends the sessions' agents with it (they are in its cgroup). A
/// server that can't listen yet (Tailscale still connecting at boot) exits
/// and is tried again every 5 seconds.
fn unit_text(exe: &Path, args: &[String], log: &Path) -> String {
    let mut command = format!("\"{}\" run", exe.display());
    for arg in args {
        command.push(' ');
        command.push_str(arg);
    }
    let log = log.display();
    format!(
        "[Unit]\n\
         Description=polymate server (agent sessions for polymate)\n\
         \n\
         [Service]\n\
         ExecStart={command}\n\
         StandardOutput=append:{log}\n\
         StandardError=append:{log}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

fn launch_agent() -> Result<PathBuf> {
    let home = paths::home().ok_or_else(|| anyhow!("no home folder"))?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist")))
}

fn former_launch_agent() -> Result<PathBuf> {
    Ok(launch_agent()?.with_file_name(format!("{FORMER_LABEL}.plist")))
}

/// `gui/<uid>`, the launchd domain of this account's login session.
fn launchd_domain() -> Result<String> {
    let output = Command::new("id").arg("-u").output()?;
    let uid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if uid.is_empty() {
        bail!("could not read this account's user id");
    }
    Ok(format!("gui/{uid}"))
}

/// Write the launch agent, which launchd loads at the next login.
fn register_launchd(paths: &Paths, exe: &Path, options: &Options) -> Result<PathBuf> {
    let plist = launch_agent()?;
    if let Some(dir) = plist.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut args = vec![exe.display().to_string(), "run".into()];
    args.extend(options.args());
    std::fs::write(&plist, plist_text(&args, &paths.log))
        .with_context(|| format!("could not write {}", plist.display()))?;
    Ok(plist)
}

fn install_launchd(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    let plist = register_launchd(paths, exe, options)?;
    let domain = launchd_domain()?;
    // A previous install is replaced.
    let _ = run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
    run(
        "launchctl",
        &["bootstrap", &domain, &plist.to_string_lossy()],
    )?;
    println!(
        "installed {}; the server runs now and at login",
        plist.display()
    );
    Ok(())
}

fn uninstall_launchd() -> Result<Option<String>> {
    let plist = launch_agent()?;
    if !plist.exists() {
        return Ok(None);
    }
    let domain = launchd_domain()?;
    let _ = run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
    std::fs::remove_file(&plist)?;
    Ok(Some(plist.display().to_string()))
}

/// The launchd agent running `args`, restarted when it fails, its output
/// in `log`.
fn plist_text(args: &[String], log: &Path) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let args: String = args
        .iter()
        .map(|arg| format!("    <string>{}</string>\n", escape(arg)))
        .collect();
    let log = escape(&log.display().to_string());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \x20 <key>Label</key>\n\
         \x20 <string>{LABEL}</string>\n\
         \x20 <key>ProgramArguments</key>\n\
         \x20 <array>\n\
         {args}\
         \x20 </array>\n\
         \x20 <key>RunAtLoad</key>\n\
         \x20 <true/>\n\
         \x20 <key>KeepAlive</key>\n\
         \x20 <dict>\n\
         \x20   <key>SuccessfulExit</key>\n\
         \x20   <false/>\n\
         \x20 </dict>\n\
         \x20 <key>ThrottleInterval</key>\n\
         \x20 <integer>5</integer>\n\
         \x20 <key>StandardOutPath</key>\n\
         \x20 <string>{log}</string>\n\
         \x20 <key>StandardErrorPath</key>\n\
         \x20 <string>{log}</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

/// Write the `Run` value, which starts the server at the next sign-in.
fn register_run_key(exe: &Path, options: &Options) -> Result<()> {
    let line = run_line(exe, &options.args());
    run(
        "reg",
        &[
            "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &line, "/f",
        ],
    )
}

fn install_run_key(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    register_run_key(exe, options)?;
    // A running server keeps its old binary and options: replace it, as
    // systemd's restart and launchd's bootout and bootstrap do.
    stop(paths)?;
    start(paths, options)?;
    println!("installed; the server runs now and when you sign in to Windows");
    Ok(())
}

fn uninstall_run_key() -> Option<String> {
    run("reg", &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
        .ok()
        .map(|()| format!(r"{RUN_KEY}\{RUN_VALUE}"))
}

/// The `Run` value: `start`, which detaches the server and exits.
fn run_line(exe: &Path, args: &[String]) -> String {
    let mut line = format!("\"{}\" start", exe.display());
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// Run `program` with `args`; its stderr is the error when it fails.
fn run(program: &str, args: &[&str]) -> Result<()> {
    let output = pi_rpc::command(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run {program}"))?;
    if output.status.success() {
        Ok(())
    } else {
        bail!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            tailnet: Some(47471),
            allow_identified: true,
            ..Options::default()
        }
    }

    #[test]
    fn the_unit_runs_the_installed_binary_with_its_options_logs_and_restarts_it() {
        let exe = Path::new("/home/me/.local/bin/polymate-server");
        let log = Path::new("/home/me/.local/state/polymate-server/server.log");
        let text = unit_text(exe, &[], log);
        assert!(text.contains("ExecStart=\"/home/me/.local/bin/polymate-server\" run\n"));
        assert!(
            text.contains(
                "StandardOutput=append:/home/me/.local/state/polymate-server/server.log\n"
            )
        );
        assert!(text.contains("StandardError=append:"));
        assert!(text.contains("Restart=on-failure"));
        assert!(text.contains("WantedBy=default.target"));
        assert!(
            unit_text(exe, &options().args(), log)
                .contains("run --tailnet=47471 --tailnet-allow-identified\n")
        );
    }

    #[test]
    fn the_launch_agent_runs_the_server_with_its_options_and_logs() {
        let args = [
            "/Users/me/.local/bin/polymate-server".to_string(),
            "run".into(),
        ]
        .into_iter()
        .chain(options().args())
        .collect::<Vec<_>>();
        let text = plist_text(&args, Path::new("/Users/me/Library/A & B/server.log"));
        assert!(text.contains("<string>dev.floatbatti.polymate.server</string>"));
        assert!(text.contains("<string>--tailnet=47471</string>"));
        assert!(text.contains("<string>/Users/me/Library/A &amp; B/server.log</string>"));
        assert!(text.contains("<key>SuccessfulExit</key>"));
    }

    #[test]
    fn the_former_registration_names_are_those_batrix_ai_server_used() {
        assert_eq!(FORMER_UNIT, "batrix-ai-server.service");
        assert_eq!(FORMER_LABEL, "dev.floatbatti.batrix-ai.server");
        assert_eq!(FORMER_RUN_VALUE, "batrix-ai Server");
        let agent = former_launch_agent().unwrap();
        assert_eq!(
            agent.file_name().unwrap(),
            "dev.floatbatti.batrix-ai.server.plist"
        );
        assert_eq!(agent.parent(), launch_agent().unwrap().parent());
    }

    /// What `batrix-ai-server install` wrote reads back as the options it
    /// ran with, so the new registration keeps them.
    #[test]
    fn a_former_registration_gives_back_its_options() {
        let exe = Path::new("/home/me/.local/bin/batrix-ai-server");
        let log = Path::new("/home/me/.local/state/batrix-ai-server/server.log");
        let unit = unit_text(exe, &options().args(), log);
        assert_eq!(former_options(unit_args(&unit)), options());
        assert_eq!(
            former_options(unit_args(&unit_text(exe, &[], log))),
            Options::default()
        );

        let args = ["/Users/me/A & B/batrix-ai-server".to_string(), "run".into()]
            .into_iter()
            .chain(options().args())
            .collect::<Vec<_>>();
        let plist = plist_text(&args, log);
        assert_eq!(former_options(plist_args(&plist)), options());

        let line = run_line(
            Path::new(r"C:\Users\Ana Li\batrix-ai-server.exe"),
            &options().args(),
        );
        let query = format!(
            "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    batrix-ai Server    REG_SZ    {line}\r\n\r\n"
        );
        assert_eq!(former_options(run_value_args(&query)), options());

        // Unreadable or unknown arguments give the defaults.
        assert_eq!(former_options(None), Options::default());
        assert_eq!(
            former_options(Some(vec!["--fly".into()])),
            Options::default()
        );
        assert_eq!(unit_args("ExecStart=/bin/true"), None);
        assert_eq!(run_value_args("ERROR: not found"), None);
    }

    /// A registration of this server is never written over with the former
    /// one's options, however often removing the former one fails.
    #[test]
    fn a_former_registration_is_only_retired_when_this_server_is_registered() {
        assert_eq!(adoption(true, true), Adoption::Retire);
        assert_eq!(adoption(false, true), Adoption::RegisterAndRetire);
        assert_eq!(adoption(true, false), Adoption::Nothing);
        assert_eq!(adoption(false, false), Adoption::Nothing);
    }

    #[test]
    fn the_run_key_starts_the_server_detached() {
        let exe = Path::new(
            r"C:\Users\Ana Li\AppData\Local\Programs\polymate-server\polymate-server.exe",
        );
        assert_eq!(
            run_line(exe, &["--tailnet=47471".into()]),
            r#""C:\Users\Ana Li\AppData\Local\Programs\polymate-server\polymate-server.exe" start --tailnet=47471"#
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\C:\Tools\gss.exe")),
            PathBuf::from(r"C:\Tools\gss.exe")
        );
    }
}
