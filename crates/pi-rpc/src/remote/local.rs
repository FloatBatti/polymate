//! Reaching this machine's own server, the one that runs this account's
//! agents, local tabs included: the app runs the `polymate-server` it
//! ships with as `stdio`, which joins the server (starting it when none
//! runs) and passes bytes both ways, as over SSH but without it. A server
//! older than the app is stopped and started again from the app's own
//! program: its sessions come back with their conversations.

use super::connection::Stream;
use super::plain::{check_hello, first_message, hello};
use super::{Connection, Unreachable};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::Read as _;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long starting the server and its `hello` may take.
const HELLO_DEADLINE: Duration = Duration::from_secs(30);

/// How long an older server has to stop its agents and exit.
const STOP_DEADLINE: Duration = Duration::from_secs(60);

/// The most of the bridge's stderr kept to say why it failed.
const STDERR_LIMIT: usize = 8 * 1024;

/// Connect to this machine's server through `program stdio`, with `env`
/// added to its environment (its state folder, for an isolated app), with
/// the server's `hello`. A server older than `version` is replaced first.
pub fn connect(
    program: &Path,
    env: &[(String, OsString)],
    version: &str,
) -> Result<(Connection, Value)> {
    let (connection, hello) = attempt(program, env)?;
    let running = hello["server"].as_str().unwrap_or_default();
    if !older(running, version) {
        return Ok((connection, hello));
    }
    // Its agents stop and the next one brings them back (`sessions.json`).
    connection.send(&json!({"type": "stop_server"}))?;
    while first_message(&connection, STOP_DEADLINE).is_some() {}
    drop(connection);
    let mut last = None;
    for _ in 0..5 {
        match attempt(program, env) {
            Ok(reached) => return Ok(reached),
            Err(error) => last = Some(error),
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err(last.unwrap_or_else(|| anyhow!("the server did not start again")))
}

/// Whether version `running` comes before `ours`, betas included (one that
/// can't be read is never older, so two apps don't replace each other's
/// server).
fn older(running: &str, ours: &str) -> bool {
    gentle_core::version::compare(running, ours) == Some(std::cmp::Ordering::Less)
}

/// Run `program stdio`: the connection past `hello` and the server's
/// `hello`, or why not.
fn attempt(program: &Path, env: &[(String, OsString)]) -> Result<(Connection, Value)> {
    let mut command = crate::command(program);
    command
        // The server goes when nobody uses it: the app starts it again.
        .args(["stdio", "--stop-when-idle"])
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Out of the terminal's process group: Ctrl+C in a terminal that
    // started the app doesn't reach it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|error| {
        anyhow!(Unreachable(format!(
            "could not start {}: {error}",
            program.display()
        )))
    })?;
    let said = Arc::new(Mutex::new(String::new()));
    let stderr = child.stderr.take().map(|mut stderr| {
        let said = said.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 1024];
            while let Ok(read) = stderr.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                let mut said = said.lock().unwrap();
                if said.len() < STDERR_LIMIT {
                    said.push_str(&String::from_utf8_lossy(&chunk[..read]));
                }
            }
        })
    });
    let connection = Connection::plain(Stream::Child(child), "this machine".into())?;
    let reply = connection
        .send(&hello())
        .ok()
        .and_then(|()| first_message(&connection, HELLO_DEADLINE));
    match reply {
        Some(reply) => {
            check_hello(&reply)?;
            Ok((connection, reply))
        }
        None => {
            drop(connection);
            if let Some(stderr) = stderr {
                let _ = stderr.join();
            }
            let said = said.lock().unwrap().trim().to_string();
            let last = said.lines().last().unwrap_or("it said nothing");
            Err(anyhow!(Unreachable(format!(
                "this machine's polymate-server did not answer: {last}"
            ))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_older_version_is_replaced() {
        assert!(older("0.1.29", "0.1.30"));
        assert!(older("0.1.30", "0.2.0"));
        assert!(!older("0.1.30", "0.1.30"));
        assert!(!older("0.2.0", "0.1.30"));
        // One that can't be read is left alone.
        assert!(!older("", "0.1.30"));
        assert!(!older("dev", "0.1.30"));
        assert!(older("0.1.30-rc.1", "0.1.31"));
    }

    /// Two betas share their first three numbers: the server of the one
    /// before still has to go, or the update's fixes never run.
    #[test]
    fn a_newer_beta_replaces_the_server_of_the_one_before() {
        assert!(older("0.3.0-beta.8", "0.3.0-beta.10"));
        assert!(older("0.3.0-beta.10", "0.3.0-rc.1"));
        assert!(older("0.3.0-rc.1", "0.3.0"));
        assert!(!older("0.3.0-beta.10", "0.3.0-beta.10"));
        assert!(!older("0.3.0-beta.10", "0.3.0-beta.8"));
        assert!(!older("0.3.0", "0.3.0-beta.10"));
    }
}
