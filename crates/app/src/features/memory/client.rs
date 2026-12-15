//! Engram's HTTP API: the reads the browser makes, of this computer's
//! Engram (where it listens, blocking GETs) or, for a folder on another
//! machine, of that machine's, through its server (`engram`,
//! [`crate::features::remote::Runner::engram`]). Runs on the background
//! executor.

use std::path::PathBuf;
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
    let Some(machine) = folder.machine() else {
        let (status, body) = here(read, reader)?;
        return answer(status, body, reader);
    };
    let answered = machine.engram(read)?;
    answer(answered.status, answered.body, reader)
        .map_err(|error| format!("{}: {error}", machine.name()))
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

/// The project Engram assigns to `folder` (`GET /project/current`); `None`
/// when it assigns none, and why not when it couldn't be asked.
pub(super) fn current_project(folder: &Folder, reader: &Reader) -> Result<Option<String>, String> {
    let cwd = folder.to_string_lossy().into_owned();
    let json = get(folder, &EngramRead::Project { cwd }, reader)?;
    Ok(json["project"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map(str::to_string))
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

    /// This computer's Engram is asked at `ENGRAM_URL` (trimmed as the
    /// server trims it), with its token, and never through a proxy the
    /// environment names, which would get the token.
    #[test]
    fn local_reads_go_to_engram_url_past_proxy_variables() {
        if std::env::var_os(CHILD).is_some() {
            let folder = Folder::here(std::env::temp_dir());
            assert_eq!(
                super::current_project(&folder, &reader()),
                Ok(Some("shop".to_string()))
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
