//! Engram's HTTP API: the reads the browser makes, of this computer's
//! Engram (where it listens, blocking GETs) or, for a folder on another
//! machine, of that machine's, through its server (`engram`,
//! [`crate::features::remote::Runner::engram`]). Runs on the background
//! executor.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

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
}

/// Settle this computer's `folder` on Engram `project`, as Engram asks
/// when its memories are under several: `engram init <project>` there,
/// which writes `.engram/config.json` (Engram reads it from then on; the
/// other projects' memories stay where they are), kept out of git
/// ([`keep_out_of_git`]).
pub(super) fn choose_project(folder: &Path, project: &str) -> Result<(), ChooseError> {
    let engram = engram_program().ok_or(ChooseError::NoEngram)?;
    let output = pi_rpc::command(engram)
        .arg("init")
        .arg(project)
        .current_dir(folder)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| ChooseError::Failed(error.to_string()))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.trim();
        return Err(ChooseError::Failed(if said.is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        } else {
            said.to_string()
        }));
    }
    keep_out_of_git(folder);
    Ok(())
}

/// Add `.engram/` to the repository's own `info/exclude` (never committed)
/// when `folder` is in a git repository that doesn't ignore
/// `.engram/config.json` yet; nothing outside one, or when git can't say.
fn keep_out_of_git(folder: &Path) {
    let git = |args: &[&str]| {
        pi_rpc::command("git")
            .arg("-C")
            .arg(folder)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .ok()
    };
    // 0: ignored; 1: not ignored; anything else: not a repository.
    if git(&["check-ignore", "-q", ".engram/config.json"]).and_then(|out| out.status.code())
        != Some(1)
    {
        return;
    }
    let Some(out) = git(&["rev-parse", "--git-path", "info/exclude"]) else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let exclude = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let exclude = if exclude.is_absolute() {
        exclude
    } else {
        folder.join(exclude)
    };
    // Appended, never rewritten: the user's own rules stay as they are,
    // whatever their encoding. One that can't be read is left alone.
    let ends_open = match std::fs::read(&exclude) {
        Ok(bytes) => bytes.last().is_some_and(|last| *last != b'\n'),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return,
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

        super::keep_out_of_git(&repo);
        assert!(ignored());
        let bytes = std::fs::read(&exclude).unwrap();
        assert_eq!(bytes, b"# notas de Jos\xe9\nsecret.txt\n.engram/\n");
        super::keep_out_of_git(&repo);
        assert_eq!(std::fs::read(&exclude).unwrap(), bytes, "once");
        assert!(git(&["status", "--porcelain"]).stdout.is_empty());

        let outside = root.join("plain");
        std::fs::create_dir_all(&outside).unwrap();
        super::keep_out_of_git(&outside);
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
