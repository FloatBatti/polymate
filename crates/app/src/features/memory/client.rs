//! Engram's HTTP API: the reads the browser makes, of this computer's
//! Engram (where it listens, blocking GETs) or, for a folder on another
//! machine, of that machine's, through its server (`engram`,
//! [`crate::features::remote::Runner::engram`]). Runs on the background
//! executor.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use gentle_core::backend::Backend;
use gentle_core::engram::{
    Observation, ProjectSummary, parse_observations, parse_projects, recent_page,
};
use pi_rpc::remote::relay::EngramRead;
use serde_json::Value;

use crate::features::backend::Folder;

/// Where this computer's Engram is asked, and the text an error the screen
/// shows is made of. These requests run on the background executor, where
/// there is no `&App` to read the interface language from, so the screen
/// builds them before handing the job over.
#[derive(Clone)]
pub(super) struct Reader {
    /// Its base URL ([`base_url`]).
    pub(super) at: String,
    pub(super) not_running: String,
    pub(super) answered: String,
    pub(super) without_json: String,
}

/// `ENGRAM_URL`, else `ENGRAM_PORT` on loopback, else Engram's default port.
pub(super) fn base_url() -> String {
    if let Ok(url) = std::env::var("ENGRAM_URL")
        && !url.trim().is_empty()
    {
        return url.trim().trim_end_matches('/').to_string();
    }
    let port = std::env::var("ENGRAM_PORT")
        .ok()
        .filter(|p| p.parse::<u16>().is_ok())
        .unwrap_or_else(|| "7437".into());
    format!("http://127.0.0.1:{port}")
}

/// What `folder`'s Engram answers `read`: its JSON, or why not. Another
/// machine's says which machine it was.
fn get(folder: &Folder, read: &EngramRead, reader: &Reader) -> Result<Value, String> {
    let (status, body) = asked(folder, read, reader)?;
    judged(folder, status, body, reader)
}

/// The status and JSON body `folder`'s Engram answers `read` with (`None`
/// when the body isn't JSON), or why it couldn't be asked.
fn asked(
    folder: &Folder,
    read: &EngramRead,
    reader: &Reader,
) -> Result<(u16, Option<Value>), String> {
    match folder.machine() {
        None => here(read, reader),
        Some(machine) => {
            let answered = machine.engram(read)?;
            Ok((answered.status, answered.body))
        }
    }
}

/// [`answer`], with another machine's error naming that machine.
fn judged(
    folder: &Folder,
    status: u16,
    body: Option<Value>,
    reader: &Reader,
) -> Result<Value, String> {
    let judged = answer(status, body, reader);
    match folder.machine() {
        None => judged,
        Some(machine) => judged.map_err(|error| format!("{}: {error}", machine.name())),
    }
}

/// This computer's Engram's status and JSON body for `read` (`None` when
/// the body isn't JSON): straight there, never through a proxy the
/// environment names, which would get the token.
fn here(read: &EngramRead, reader: &Reader) -> Result<(u16, Option<Value>), String> {
    let agent: ureq::Agent = crate::shared::http::config()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .into();
    let mut request = agent.get(format!("{}{}", reader.at, read.path()));
    if let Ok(token) = std::env::var("ENGRAM_HTTP_TOKEN")
        && !token.is_empty()
    {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.call().map_err(|_| reader.not_running.clone())?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    Ok((status, serde_json::from_str(&body).ok()))
}

/// Whether `folder`'s Engram can be asked yet. This computer's starts with
/// the first agent, which can be seconds after the app; another machine's
/// answers through its server, which says what is wrong itself. A short
/// wait: Windows takes two seconds to refuse a port nothing listens on.
pub(super) fn running(folder: &Folder, reader: &Reader) -> bool {
    if folder.is_remote() {
        return true;
    }
    let agent: ureq::Agent = crate::shared::http::config()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(1)))
        .build()
        .into();
    agent.get(format!("{}/health", reader.at)).call().is_ok()
}

/// The Engram server this app started, while it may still run.
static SERVER: Mutex<Option<Child>> = Mutex::new(None);

/// Start this computer's Engram server, the one these reads ask, when
/// nothing serves it yet. Gentle Shell starts it with its first session,
/// but a Claude Code tab runs `engram mcp`, which serves no HTTP, so with
/// only Claude Code tabs nothing would. Not again while the one it started
/// runs; on Windows it ends with the app, elsewhere it keeps running as
/// Engram's own daemon does. One already listening, or started by an agent
/// meanwhile, keeps the port, and the new one exits.
pub(super) fn start(reader: &Reader) {
    let Some(mut command) = serve_command(&reader.at, engram_program()) else {
        return;
    };
    let mut server = SERVER.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(child) = server.as_mut()
        && matches!(child.try_wait(), Ok(None))
    {
        return;
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(child) = command.spawn() {
        pi_rpc::contain(&child);
        *server = Some(child);
    }
}

/// `engram serve <port>` for the Engram at `at`, run with `engram`; `None`
/// when `at` is not on this computer (that one is not this app's to start)
/// or there is no Engram to run.
fn serve_command(at: &str, engram: Option<PathBuf>) -> Option<Command> {
    let port = local_port(at)?;
    let mut command = pi_rpc::command(engram?);
    command.arg("serve").arg(port.to_string());
    Some(command)
}

/// The port of `at` when it names this computer: `127.0.0.1`, `localhost`
/// or `[::1]` over plain HTTP.
fn local_port(at: &str) -> Option<u16> {
    let host_port = at.strip_prefix("http://")?.split('/').next()?;
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.contains(']') => (host, port.parse().ok()?),
        _ => (host_port, 80),
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]").then_some(port)
}

/// The Engram to start: `ENGRAM_BIN`, else `engram` on the PATH. None in
/// tests, which never start one (`ENGRAM_BIN` may name the real one).
fn engram_program() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("ENGRAM_BIN")
        .filter(|bin| !bin.is_empty())
        .map(PathBuf::from)
        .or_else(|| pi_rpc::find_program("engram"))
}

/// Engram's answer as the screen takes it: the JSON of a success, else its
/// `error`, or why there is none.
fn answer(status: u16, body: Option<Value>, reader: &Reader) -> Result<Value, String> {
    let json =
        body.ok_or_else(|| format!("{} {status} {}", reader.answered, reader.without_json))?;
    if !(200..300).contains(&status) {
        return Err(json["error"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{} {status}", reader.answered)));
    }
    Ok(json)
}

/// What Engram says of a folder's project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Current {
    /// The folder's project.
    One(String),
    /// It assigns none.
    None,
    /// The folder's memories are under several projects (Engram's
    /// `available_projects`, as when the git remote names one and earlier
    /// memories another), and Engram waits for one to be chosen
    /// ([`choose_project`]).
    Choose(Vec<String>),
}

/// The project Engram assigns to `folder` (`GET /project/current`), or the
/// ones it asks to choose from, and why not when it couldn't be asked.
pub(super) fn current_project(folder: &Folder, reader: &Reader) -> Result<Current, String> {
    let cwd = folder.to_string_lossy().into_owned();
    let (status, body) = asked(folder, &EngramRead::Project { cwd }, reader)?;
    if let Some(projects) = choices(status, body.as_ref()) {
        return Ok(Current::Choose(projects));
    }
    let json = judged(folder, status, body, reader)?;
    Ok(json["project"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map_or(Current::None, |p| Current::One(p.to_string())))
}

/// The projects a refused `/project/current` (`status`, `body`) asks to
/// choose from: its `available_projects`, when it names any.
fn choices(status: u16, body: Option<&Value>) -> Option<Vec<String>> {
    if (200..300).contains(&status) {
        return None;
    }
    let projects: Vec<String> = body?["available_projects"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    (!projects.is_empty()).then_some(projects)
}

/// Why [`choose_project`] couldn't settle a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ChooseError {
    /// No Engram to run here.
    NoEngram,
    /// `engram init` failed: what it said (empty when nothing).
    Failed(String),
    /// `engram init` ran past its limit.
    TimedOut,
    /// Git ran past its limit.
    GitTimedOut,
}

/// Settle this computer's `folder` on Engram `project`, as Engram asks
/// when its memories are under several: `engram init <project>` there,
/// which writes `.engram/config.json` (Engram reads it from then on; the
/// other projects' memories stay where they are), kept out of git
/// ([`keep_out_of_git`]). It runs this computer's Engram, the one these
/// reads ask, also for a folder in a WSL distro (through its share).
pub(super) fn choose_project(folder: &Path, project: &str) -> Result<(), ChooseError> {
    let engram = engram_program().ok_or(ChooseError::NoEngram)?;
    let mut init = pi_rpc::command(engram);
    init.arg("init").arg(project);
    settle(init, folder, INIT_LIMIT)
}

/// How long `engram init` may take before it is stopped.
pub(super) const INIT_LIMIT: Duration = Duration::from_secs(30);
/// How long each git call may take: a stopped WSL distro boots first.
pub(super) const GIT_LIMIT: Duration = Duration::from_secs(10);

/// Run `init` (`engram init <project>`) in `folder`, stopped past `limit`,
/// then keep its config out of git.
fn settle(mut init: Command, folder: &Path, limit: Duration) -> Result<(), ChooseError> {
    init.current_dir(folder);
    let output = match run_within(&mut init, limit) {
        Ran::Ended(output) => output,
        Ran::Hung => return Err(ChooseError::TimedOut),
        Ran::Unstarted(why) => return Err(ChooseError::Failed(why)),
    };
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.trim();
        return Err(ChooseError::Failed(if said.is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        } else {
            said.to_string()
        }));
    }
    keep_out_of_git(folder)
}

/// What a command run within a limit did.
enum Ran {
    /// It ended: its status and output.
    Ended(std::process::Output),
    /// It ran past the limit, and was stopped with what it started.
    Hung,
    /// It couldn't start: why.
    Unstarted(String),
}

/// Run `command`, with no input, stopping it (and what it started) once it
/// runs past `limit`. Its output is read on threads of their own, so a full
/// pipe can't stall it, and a process it left behind holding the pipes
/// can't keep the caller waiting.
fn run_within(command: &mut Command, limit: Duration) -> Ran {
    use std::sync::mpsc;
    use std::time::Instant;

    fn drained<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<Vec<u8>> {
        let (sent, read) = mpsc::channel();
        if let Some(mut pipe) = pipe {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sent.send(bytes);
            });
        }
        read
    }

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Ran::Unstarted(error.to_string()),
    };
    pi_rpc::contain(&child);
    let stdout = drained(child.stdout.take());
    let stderr = drained(child.stderr.take());
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                pi_rpc::kill_tree(&mut child);
                return Ran::Hung;
            }
            Err(error) => {
                pi_rpc::kill_tree(&mut child);
                return Ran::Unstarted(error.to_string());
            }
        }
    };
    let read = |pipe: mpsc::Receiver<Vec<u8>>| {
        pipe.recv_timeout(Duration::from_millis(500))
            .unwrap_or_default()
    };
    Ran::Ended(std::process::Output {
        status,
        stdout: read(stdout),
        stderr: read(stderr),
    })
}

/// The argv that runs git on `folder`'s repository (the git arguments
/// follow): for a folder in a WSL distro (`\\wsl$\<distro>\…`,
/// `\\wsl.localhost\<distro>\…`), that distro's git on its Linux path,
/// as the Git panel's runs there; this computer's git trips over the
/// share (its owner isn't this computer's user) and refuses it. Any other
/// folder, this computer's git.
fn git_argv(folder: &Path) -> Vec<String> {
    let host = folder.to_string_lossy();
    if let Some(wsl) = Backend::for_folder(&host)
        && let (Backend::Wsl { distro }, Some(linux)) = (&wsl, wsl.distro_path(&host))
    {
        return ["wsl.exe", "-d", distro, "--exec", "git", "-C", &linux]
            .map(str::to_string)
            .to_vec();
    }
    vec!["git".into(), "-C".into(), host.into_owned()]
}

/// Git, as [`git_argv`] runs it on `folder`, within [`GIT_LIMIT`]: what it
/// did, `None` when it couldn't start, and an error when it hung.
fn git(folder: &Path, args: &[&str]) -> Result<Option<std::process::Output>, ChooseError> {
    let argv = git_argv(folder);
    let (program, rest) = argv.split_first().expect("git_argv names a program");
    let mut command = pi_rpc::command(program);
    command.args(rest).args(args);
    match run_within(&mut command, GIT_LIMIT) {
        Ran::Ended(output) => Ok(Some(output)),
        Ran::Hung => Err(ChooseError::GitTimedOut),
        Ran::Unstarted(_) => Ok(None),
    }
}

/// Where this computer finds the exclude file git printed for `folder`'s
/// repository: a Linux path in a WSL distro through its share, a relative
/// one under `folder` (a part at a time: a verbatim `\\?\` folder takes
/// no `/`).
fn exclude_on_host(folder: &Path, printed: &str) -> PathBuf {
    if printed.starts_with('/')
        && let Some(wsl) = Backend::for_folder(&folder.to_string_lossy())
    {
        return PathBuf::from(wsl.host_path(printed));
    }
    let exclude = Path::new(printed);
    if exclude.is_absolute() {
        return exclude.to_path_buf();
    }
    printed
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .fold(folder.to_path_buf(), |path, part| path.join(part))
}

/// Whether `folder`'s repository tracks its `.engram/config.json`, which
/// choosing a project rewrites for everyone who pulls it. Not outside a
/// repository, or when git can't say.
pub(super) fn config_tracked(folder: &Path) -> Result<bool, ChooseError> {
    Ok(git(folder, &["ls-files", "--", ".engram/config.json"])?
        .is_some_and(|out| out.status.success() && !out.stdout.trim_ascii().is_empty()))
}

/// Add `.engram/` to the repository's own `info/exclude` (never committed)
/// when `folder` is in a git repository that doesn't ignore
/// `.engram/config.json` yet; nothing outside one, or when git can't say,
/// and nothing when the repository tracks it (exclude rules don't apply to
/// a tracked file: the choice is the repository's, as the card said). An
/// error only when git hung.
fn keep_out_of_git(folder: &Path) -> Result<(), ChooseError> {
    if config_tracked(folder)? {
        return Ok(());
    }
    // 0: ignored; 1: not ignored; anything else: not a repository.
    let ignored = git(folder, &["check-ignore", "-q", ".engram/config.json"])?;
    if ignored.and_then(|out| out.status.code()) != Some(1) {
        return Ok(());
    }
    let Some(out) = git(folder, &["rev-parse", "--git-path", "info/exclude"])? else {
        return Ok(());
    };
    if !out.status.success() {
        return Ok(());
    }
    let exclude = exclude_on_host(folder, String::from_utf8_lossy(&out.stdout).trim());
    // Appended, never rewritten: the user's own rules stay as they are,
    // whatever their encoding. One that can't be read is left alone.
    let ends_open = match std::fs::read(&exclude) {
        Ok(bytes) => bytes.last().is_some_and(|last| *last != b'\n'),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Ok(()),
    };
    if let Some(dir) = exclude.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let line = if ends_open {
        "\n.engram/\n"
    } else {
        ".engram/\n"
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)
    {
        use std::io::Write as _;
        let _ = file.write_all(line.as_bytes());
    }
    Ok(())
}

/// The `shown` newest observations for an empty search, else `/search`'s best
/// matches, and whether Engram holds more to browse. Neither route takes an
/// offset; `/search` also stops at Engram's result cap, so only the empty
/// search browses further (by asking again for more).
pub(super) fn load(
    folder: &Folder,
    project: Option<&str>,
    query: &str,
    shown: usize,
    reader: &Reader,
) -> Result<(Vec<Observation>, bool), String> {
    let recent = query.trim().is_empty();
    let project_owned = project.map(str::to_string);
    let read = if recent {
        EngramRead::Recent {
            project: project_owned,
            limit: shown + 1,
        }
    } else {
        EngramRead::Search {
            query: query.trim().to_string(),
            project: project_owned,
            limit: 40,
        }
    };
    match get(folder, &read, reader) {
        Ok(value) if recent => Ok(recent_page(parse_observations(value), shown)),
        Ok(value) => Ok((parse_observations(value), false)),
        // A project Engram has never seen simply has no memories yet.
        Err(error) if project.is_some() && error.contains("not found") => Ok((Vec::new(), false)),
        Err(error) => Err(error),
    }
}

/// Every project Engram holds memories of (`GET /projects`), most memories
/// first, for the project picker.
pub(super) fn projects(folder: &Folder, reader: &Reader) -> Result<Vec<ProjectSummary>, String> {
    get(folder, &EngramRead::Projects, reader).map(parse_projects)
}

/// One observation (`GET /observations/{id}`), for a memory the session
/// status points at that the loaded page doesn't hold.
pub(super) fn observation(folder: &Folder, id: i64, reader: &Reader) -> Option<Observation> {
    serde_json::from_value(get(folder, &EngramRead::Observation { id }, reader).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::sync::mpsc;

    use crate::features::backend::Folder;

    /// Set in the copy of the test binary a test reads Engram in, with the
    /// environment it gives it.
    const CHILD: &str = "GENTLE_TEST_ENGRAM_CHILD";

    fn reader() -> super::Reader {
        super::Reader {
            at: super::base_url(),
            not_running: "not running".into(),
            answered: "answered".into(),
            without_json: "without JSON".into(),
        }
    }

    /// A loopback listener recording each request's first line and
    /// `Authorization` header, answering `{"project":"shop"}`. Its port, and
    /// what it heard.
    fn listening() -> (u16, mpsc::Receiver<(String, Option<String>)>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (heard, hearing) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(first)) = lines.next() else {
                    continue;
                };
                let mut auth = None;
                for line in lines.map_while(Result::ok).take_while(|l| !l.is_empty()) {
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("authorization")
                    {
                        auth = Some(value.trim().to_string());
                    }
                }
                let _ = heard.send((first, auth));
                let body = r#"{"project":"shop"}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (port, hearing)
    }

    /// Only an Engram on this computer is started, on the port it is
    /// asked at; one elsewhere, or no Engram, starts nothing.
    #[test]
    fn starts_only_an_engram_on_this_computer() {
        let engram = || Some(std::path::PathBuf::from("engram"));
        let args = |at: &str| {
            super::serve_command(at, engram()).map(|command| {
                command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            args("http://127.0.0.1:7437"),
            Some(vec!["serve".into(), "7437".into()])
        );
        assert_eq!(
            args("http://localhost:9000/"),
            Some(vec!["serve".into(), "9000".into()])
        );
        assert_eq!(
            args("http://[::1]:7440"),
            Some(vec!["serve".into(), "7440".into()])
        );
        assert_eq!(
            args("http://localhost"),
            Some(vec!["serve".into(), "80".into()])
        );
        assert_eq!(args("http://10.0.0.5:7437"), None);
        assert_eq!(args("https://127.0.0.1:7437"), None);
        assert_eq!(args("http://127.0.0.1.example.com:7437"), None);
        assert_eq!(args("http://127.0.0.1:notaport"), None);
        assert!(super::serve_command("http://127.0.0.1:7437", None).is_none());
    }

    /// A folder whose memories are under several projects: Engram refuses
    /// to name one and lists them (`available_projects`), which asks to
    /// choose. Any other refusal, or one naming none, stays an error; an
    /// answer names the project.
    #[test]
    fn engram_listing_several_projects_asks_to_choose() {
        let conflict = serde_json::json!({
            "available_projects": ["pixelhero", "proyecthero"],
            "candidate_project": "proyecthero",
            "code": "project_transition_conflict",
            "error": "project resolution failed",
        });
        assert_eq!(
            super::choices(409, Some(&conflict)),
            Some(vec!["pixelhero".to_string(), "proyecthero".to_string()])
        );
        let none = serde_json::json!({"available_projects": null, "error": "no"});
        assert_eq!(super::choices(409, Some(&none)), None);
        assert_eq!(super::choices(409, None), None);
        let empty = serde_json::json!({"available_projects": [], "error": "no"});
        assert_eq!(super::choices(500, Some(&empty)), None);
        let answered = serde_json::json!({"available_projects": ["a", "b"], "project": "a"});
        assert_eq!(super::choices(200, Some(&answered)), None);
    }

    /// A command that runs far past any limit the tests give it, whatever
    /// arguments follow.
    fn hanging() -> std::process::Command {
        if cfg!(windows) {
            let mut command = pi_rpc::command("ping");
            command.args(["-n", "60", "127.0.0.1"]);
            command
        } else {
            let mut command = pi_rpc::command("sleep");
            command.arg("60");
            command
        }
    }

    /// An `engram init` that never ends is stopped at its limit, and the
    /// choice says it timed out instead of waiting for ever.
    #[test]
    fn choosing_gives_up_on_an_engram_that_hangs() {
        let folder = std::env::temp_dir();
        let started = std::time::Instant::now();
        let chosen = super::settle(hanging(), &folder, std::time::Duration::from_millis(300));
        assert_eq!(chosen, Err(super::ChooseError::TimedOut));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "waited {:?}",
            started.elapsed()
        );
    }

    /// A folder in a WSL distro runs git there, on its Linux path (Windows'
    /// git trips over the share's ownership); any other folder runs this
    /// computer's git. A path git prints there reads through the share.
    #[test]
    fn wsl_folders_run_git_in_their_distro() {
        let wsl = |distro: &str| {
            [
                "wsl.exe",
                "-d",
                distro,
                "--exec",
                "git",
                "-C",
                "/home/ana/api",
            ]
            .map(str::to_string)
            .to_vec()
        };
        for folder in [
            r"\\wsl$\Ubuntu\home\ana\api",
            r"\\wsl.localhost\Ubuntu\home\ana\api",
            r"\\?\UNC\wsl.localhost\Ubuntu\home\ana\api",
            "//wsl.localhost/Ubuntu/home/ana/api",
        ] {
            assert_eq!(
                super::git_argv(std::path::Path::new(folder)),
                wsl("Ubuntu"),
                "{folder}"
            );
        }
        assert_eq!(
            super::git_argv(std::path::Path::new(r"\\wsl$\Debian\home\ana\api")),
            wsl("Debian")
        );
        for folder in [r"C:\work\api", "/home/ana/api", r"\\server\share\api"] {
            assert_eq!(
                super::git_argv(std::path::Path::new(folder)),
                ["git", "-C", folder].map(str::to_string).to_vec()
            );
        }

        let api = std::path::Path::new(r"\\wsl$\Ubuntu\home\ana\api");
        assert_eq!(
            super::exclude_on_host(api, "/home/ana/api/.git/info/exclude"),
            std::path::PathBuf::from(r"\\wsl.localhost\Ubuntu\home\ana\api\.git\info\exclude")
        );
        let here = std::env::temp_dir().join("api");
        assert_eq!(
            super::exclude_on_host(&here, ".git/info/exclude"),
            here.join(".git").join("info").join("exclude")
        );
    }

    /// A repository that tracks `.engram/config.json` shares it: Memory
    /// says so before choosing, and choosing never adds it to the
    /// repository's exclude file.
    #[test]
    fn a_tracked_engram_config_is_left_to_the_repository() {
        let root =
            std::env::temp_dir().join(format!("polymate-engram-tracked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".engram")).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "-q"]).status.success());
        let none = root.join("no-excludes");
        std::fs::write(&none, "").unwrap();
        let none = none.to_string_lossy().into_owned();
        assert!(
            git(&["config", "core.excludesFile", &none])
                .status
                .success()
        );
        assert_eq!(super::config_tracked(&repo), Ok(false), "not yet");
        std::fs::write(repo.join(".engram/config.json"), "{\"project\":\"shop\"}\n").unwrap();
        assert_eq!(super::config_tracked(&repo), Ok(false), "only there");
        assert!(git(&["add", ".engram/config.json"]).status.success());
        assert_eq!(super::config_tracked(&repo), Ok(true));

        let exclude = repo.join(".git/info/exclude");
        std::fs::write(&exclude, "secret.txt\n").unwrap();
        assert_eq!(super::keep_out_of_git(&repo), Ok(()));
        assert_eq!(std::fs::read(&exclude).unwrap(), b"secret.txt\n");

        let outside = root.join("plain");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(super::config_tracked(&outside), Ok(false));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Choosing a project keeps Engram's `.engram/` out of git through the
    /// repository's own exclude file, once; a folder outside a repository,
    /// or one that ignores it already, is left as it was.
    #[test]
    fn a_chosen_project_stays_out_of_git() {
        let root = std::env::temp_dir().join(format!("polymate-engram-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "-q"]).status.success());
        // Not the developer's own global excludes.
        let none = root.join("no-excludes");
        std::fs::write(&none, "").unwrap();
        let none = none.to_string_lossy().into_owned();
        assert!(
            git(&["config", "core.excludesFile", &none])
                .status
                .success()
        );
        let ignored = || {
            git(&["check-ignore", "-q", ".engram/config.json"])
                .status
                .success()
        };
        assert!(!ignored());
        // The user's own rules, not UTF-8 and without a last newline.
        let exclude = repo.join(".git/info/exclude");
        std::fs::write(&exclude, b"# notas de Jos\xe9\nsecret.txt").unwrap();

        assert_eq!(super::keep_out_of_git(&repo), Ok(()));
        assert!(ignored());
        let bytes = std::fs::read(&exclude).unwrap();
        assert_eq!(bytes, b"# notas de Jos\xe9\nsecret.txt\n.engram/\n");
        assert_eq!(super::keep_out_of_git(&repo), Ok(()));
        assert_eq!(std::fs::read(&exclude).unwrap(), bytes, "once");
        assert!(git(&["status", "--porcelain"]).stdout.is_empty());

        let outside = root.join("plain");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(super::keep_out_of_git(&outside), Ok(()));
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// This computer's Engram is asked at `ENGRAM_URL` (trimmed as the
    /// server trims it), with its token, and never through a proxy the
    /// environment names, which would get the token.
    #[test]
    fn local_reads_go_to_engram_url_past_proxy_variables() {
        if std::env::var_os(CHILD).is_some() {
            let folder = Folder::here(std::env::temp_dir());
            assert_eq!(
                super::current_project(&folder, &reader()),
                Ok(super::Current::One("shop".to_string()))
            );
            return;
        }
        let (engram, heard) = listening();
        let (proxy, proxied) = listening();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "features::memory::client::tests::local_reads_go_to_engram_url_past_proxy_variables",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("ENGRAM_URL", format!(" http://127.0.0.1:{engram}/ "))
            .env("ENGRAM_HTTP_TOKEN", "secret");
        for key in [
            "ALL_PROXY",
            "all_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
        ] {
            child.env(key, format!("http://127.0.0.1:{proxy}"));
        }
        for key in ["NO_PROXY", "no_proxy"] {
            child.env_remove(key);
        }
        let output = child.output().unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let (first, auth) = heard
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(first.starts_with("GET /project/current?cwd="), "{first}");
        assert_eq!(auth.as_deref(), Some("Bearer secret"));
        assert!(
            proxied
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "the proxy was asked"
        );
    }
}
