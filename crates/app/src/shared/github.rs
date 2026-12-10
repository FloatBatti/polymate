//! The user's GitHub session for the app's reads of GitHub's API (release
//! lookups, release notes, the commits API behind avatars and the activity
//! strip). Anonymous, GitHub allows 60 requests an hour per address, shared
//! by every program there; with the session, 5000 an hour for the account.
//!
//! The token is `GH_TOKEN`, else `GITHUB_TOKEN`, else what the GitHub CLI
//! is signed in with for github.com (`gh auth token --hostname github.com`,
//! never another host's, such as a GitHub Enterprise one). It goes only to
//! `https://api.github.com/`, as an `Authorization` header: never to another
//! host, never on downloads, never on a redirect (ureq drops it there, its
//! default `RedirectAuthHeaders::Never`), and it is neither saved nor
//! logged. A token GitHub refuses (401) is not used again, and the read is
//! sent again without it; after [`RECHECK`] another token is looked for.
//!
//! The first lookup holds the session lock while `gh` answers (at most
//! [`CLI_DEADLINE`]), so concurrent reads wait for it rather than each
//! starting `gh`.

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
    /// GitHub refused this token at that time.
    Refused(String, Instant),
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
    call_with(build, token.as_deref(), || {
        if let Some(token) = &token {
            refused(token);
        }
    })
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

/// The session's token, looked up once (again after [`RECHECK`] when there
/// was none or GitHub refused it); `None` without one.
fn token() -> Option<String> {
    let mut known = SESSION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (state, found) = lookup(known.take(), Instant::now(), || [from_env(), from_cli()]);
    *known = Some(state);
    found
}

/// The next session state from `known` at `now`, asking `sources` (in order)
/// only when it is due, and the token to send. A refused token is passed
/// over: the next source's is taken, if any.
fn lookup<const N: usize>(
    known: Option<Known>,
    now: Instant,
    sources: impl FnOnce() -> [Option<String>; N],
) -> (Known, Option<String>) {
    let refused = match known {
        Some(Known::Token(token)) => return (Known::Token(token.clone()), Some(token)),
        Some(Known::Missing(at)) if now.duration_since(at) < RECHECK => {
            return (Known::Missing(at), None);
        }
        Some(Known::Refused(token, at)) if now.duration_since(at) < RECHECK => {
            return (Known::Refused(token, at), None);
        }
        Some(Known::Refused(token, _)) => Some(token),
        _ => None,
    };
    let found = sources()
        .into_iter()
        .flatten()
        .find(|token| Some(token) != refused.as_ref());
    let state = match (&found, refused) {
        (Some(token), _) => Known::Token(token.clone()),
        (None, Some(token)) => Known::Refused(token, now),
        (None, None) => Known::Missing(now),
    };
    (state, found)
}

/// GitHub refused `token`: the reads go without it until [`RECHECK`].
fn refused(token: &str) {
    *SESSION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(Known::Refused(token.to_string(), Instant::now()));
}

fn from_env() -> Option<String> {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().and_then(|token| valid(&token)))
}

/// What `gh` is asked for: github.com's token, whichever host `gh`
/// defaults to.
const CLI_ARGS: [&str; 4] = ["auth", "token", "--hostname", "github.com"];

/// The GitHub CLI's github.com account's token; `None` without the CLI, when
/// it isn't signed in there, or when it doesn't answer in time.
fn from_cli() -> Option<String> {
    let mut command = pi_rpc::command("gh");
    command
        .args(CLI_ARGS)
        // The login shell's PATH, as for the app's other tools: an app
        // opened from the Dock doesn't have Homebrew's folders.
        .env("PATH", pi_rpc::child_path())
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

    /// `gh` is asked for github.com's token, never its default host's.
    #[test]
    fn gh_is_asked_for_githubs_token() {
        assert_eq!(
            super::CLI_ARGS,
            ["auth", "token", "--hostname", "github.com"]
        );
    }

    /// The token is looked up once; a missing or refused one again after
    /// RECHECK, when a different token is taken and the refused one passed
    /// over.
    #[test]
    fn a_missing_or_refused_session_is_looked_up_again_later() {
        use super::{Known, RECHECK, lookup};
        let start = std::time::Instant::now();
        let some = |t: &str| Some(t.to_string());
        let (state, token) = lookup::<2>(None, start, || [None, some("gho_a")]);
        assert_eq!(token.as_deref(), Some("gho_a"));
        let (_, token) = lookup::<2>(Some(state), start, || panic!("asked again"));
        assert_eq!(token.as_deref(), Some("gho_a"));

        let refused = Known::Refused("gho_a".into(), start);
        let (state, token) = lookup::<2>(Some(refused), start, || panic!("asked early"));
        assert_eq!(token, None);
        let later = start + RECHECK;
        // The same token again stays refused; another one is taken.
        let (state, token) = lookup::<2>(Some(state), later, || [some("gho_a"), None]);
        assert!(matches!(state, Known::Refused(ref t, at) if t == "gho_a" && at == later));
        assert_eq!(token, None);
        let (_, token) = lookup::<2>(Some(state), later + RECHECK, || {
            [some("gho_a"), some("gho_b")]
        });
        assert_eq!(token.as_deref(), Some("gho_b"));

        let (state, token) = lookup::<2>(None, start, || [None, None]);
        assert!(matches!(state, Known::Missing(at) if at == start));
        assert_eq!(token, None);
        let (_, token) = lookup::<2>(Some(state), later, || [None, some("gho_c")]);
        assert_eq!(token.as_deref(), Some("gho_c"));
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

    /// A redirect from GitHub's API reaches its target without the token.
    #[test]
    fn a_redirect_drops_the_token() {
        let (target, target_side) = server(1);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let redirect = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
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
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            authorized
        });
        let agent = agent();
        let answer = super::call_with(
            || agent.get(&url),
            Some("gho_good"),
            || panic!("nothing refused"),
        )
        .unwrap();
        assert_eq!(answer.status().as_u16(), 200);
        assert!(
            redirect.join().unwrap(),
            "the API request carries the token"
        );
        assert_eq!(target_side.join().unwrap(), [false]);
    }
}
