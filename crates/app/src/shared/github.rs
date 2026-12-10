//! The user's GitHub session for the app's reads of GitHub's API (release
//! lookups, release notes, the commits API behind avatars and the activity
//! strip). Anonymous, GitHub allows 60 requests an hour per address, shared
//! by every program there; with the session, 5000 an hour for the account.
//!
//! The token is `GH_TOKEN`, else `GITHUB_TOKEN`, else what the GitHub CLI
//! is signed in with (`gh auth token`). It goes only to
//! `https://api.github.com/`, as an `Authorization` header: never to another
//! host, never on downloads, never on a redirect (ureq drops it there, its
//! default `RedirectAuthHeaders::Never`), and it is neither saved nor
//! logged. A token GitHub refuses (401) is not used again this run, and the
//! read is sent again without it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use ureq::http::Response;
use ureq::typestate::WithoutBody;
use ureq::{Body, RequestBuilder};

/// GitHub's API: the only place the token is sent.
const API: &str = "https://api.github.com/";
/// How long a missing session is remembered before the CLI is asked again,
/// so signing in with `gh` while the app runs is picked up.
const RECHECK: Duration = Duration::from_secs(10 * 60);
/// How long `gh auth token` may take.
const CLI_DEADLINE: Duration = Duration::from_secs(5);

enum Known {
    Token(String),
    Missing(Instant),
    Refused,
}

static SESSION: Mutex<Option<Known>> = Mutex::new(None);

/// Whether `url` is GitHub's API, where the session is sent.
pub fn is_api(url: &str) -> bool {
    url.starts_with(API)
}

/// Send the request `build` makes for `url`, with the user's GitHub session
/// when `url` is GitHub's API and there is one. `build` is called again for
/// an anonymous retry when GitHub refuses the token.
pub fn call(
    url: &str,
    build: impl Fn() -> RequestBuilder<WithoutBody>,
) -> Result<Response<Body>, ureq::Error> {
    let token = if is_api(url) { token() } else { None };
    call_with(build, token.as_deref(), refused)
}

/// [`call`] with `token`; `refuse` runs when GitHub answers 401 to it.
fn call_with(
    build: impl Fn() -> RequestBuilder<WithoutBody>,
    token: Option<&str>,
    refuse: impl FnOnce(),
) -> Result<Response<Body>, ureq::Error> {
    let Some(token) = token else {
        return build().call();
    };
    let answer = build()
        .header("Authorization", format!("Bearer {token}"))
        .call();
    let unauthorized = match &answer {
        Ok(response) => response.status().as_u16() == 401,
        Err(ureq::Error::StatusCode(401)) => true,
        Err(_) => false,
    };
    if unauthorized {
        refuse();
        build().call()
    } else {
        answer
    }
}

/// The session's token, looked up once (a missing one again after
/// [`RECHECK`]); `None` without one, or once GitHub refused it.
fn token() -> Option<String> {
    let mut known = SESSION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match &*known {
        Some(Known::Token(token)) => return Some(token.clone()),
        Some(Known::Refused) => return None,
        Some(Known::Missing(at)) if at.elapsed() < RECHECK => return None,
        _ => {}
    }
    let found = from_env().or_else(from_cli);
    *known = Some(match &found {
        Some(token) => Known::Token(token.clone()),
        None => Known::Missing(Instant::now()),
    });
    found
}

/// GitHub refused the token: anonymous for the rest of the run.
fn refused() {
    *SESSION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Known::Refused);
}

fn from_env() -> Option<String> {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().and_then(|token| valid(&token)))
}

/// The GitHub CLI's signed-in account's token; `None` without the CLI, when
/// it isn't signed in, or when it doesn't answer in time.
fn from_cli() -> Option<String> {
    let mut command = pi_rpc::command("gh");
    command
        .args(["auth", "token"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let (ok, out) = pi_rpc::output_within(&mut command, CLI_DEADLINE)?;
    if ok { valid(&out) } else { None }
}

/// `token` trimmed, when it reads as a GitHub token: letters, digits and
/// `_` only, so nothing else can end up in the header.
fn valid(token: &str) -> Option<String> {
    let token = token.trim();
    (!token.is_empty()
        && token.len() <= 255
        && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then(|| token.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Only GitHub's API over HTTPS gets the session: not github.com, not
    /// another host spelled to look like it, not plain HTTP.
    #[test]
    fn only_githubs_api_gets_the_session() {
        assert!(super::is_api(
            "https://api.github.com/repos/FloatBatti/polymate/releases"
        ));
        for other in [
            "https://github.com/FloatBatti/polymate/releases/download/v1/a.zip",
            "https://objects.githubusercontent.com/x",
            "https://api.github.com.evil.example/repos",
            "https://api.github.com@evil.example/repos",
            "http://api.github.com/repos",
            "https://raw.githubusercontent.com/a/b/main/CHANGELOG.md",
        ] {
            assert!(!super::is_api(other), "{other}");
        }
    }

    /// A token is taken only as letters, digits and `_`, trimmed.
    #[test]
    fn a_token_is_only_letters_digits_and_underscores() {
        assert_eq!(super::valid(" gho_Ab12\n").as_deref(), Some("gho_Ab12"));
        for bad in [
            "",
            "  ",
            "gho_a b",
            "gho_a\r\nX-Evil: 1",
            "tok;en",
            &"a".repeat(256),
        ] {
            assert_eq!(super::valid(bad), None, "{bad:?}");
        }
    }

    /// One local answer per connection: 401 to a request with an
    /// `Authorization` header, 200 to one without. What each request
    /// carried is returned.
    fn server(requests: usize) -> (String, std::thread::JoinHandle<Vec<bool>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for stream in listener.incoming().take(requests) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut authorized = false;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    authorized |= line.to_ascii_lowercase().starts_with("authorization:");
                }
                seen.push(authorized);
                let status = if authorized {
                    "401 Unauthorized"
                } else {
                    "200 OK"
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                )
                .unwrap();
            }
            seen
        });
        (url, handle)
    }

    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into()
    }

    /// A token GitHub refuses is reported, and the read goes again without
    /// it; without a token the read goes once, anonymous.
    #[test]
    fn a_refused_token_is_dropped_and_the_read_sent_again() {
        let (url, server_side) = server(2);
        let agent = agent();
        let dropped = AtomicBool::new(false);
        let answer = super::call_with(
            || agent.get(&url),
            Some("gho_bad"),
            || dropped.store(true, Ordering::SeqCst),
        )
        .unwrap();
        assert_eq!(answer.status().as_u16(), 200);
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(server_side.join().unwrap(), [true, false]);

        let (url, server_side) = server(1);
        let answer =
            super::call_with(|| agent.get(&url), None, || panic!("nothing refused")).unwrap();
        assert_eq!(answer.status().as_u16(), 200);
        assert_eq!(server_side.join().unwrap(), [false]);
    }
}
