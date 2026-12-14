//! `polymate-server stdio`: what SSH runs for Gentle Shell Desktop. It
//! joins the account's server ([`local::connect`]), starting the server in
//! the background when none answers, and passes bytes both ways until
//! either side closes. It never reads the relay itself: the Desktop and the
//! server talk through it as if it weren't there. A server that goes before
//! it said anything (it was stopping as this came) is followed by the next
//! one, which hears what was sent so far.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use pi_rpc::remote::Connection;

use crate::host::Options;
use crate::local::{self, LocalStream};
use crate::paths::Paths;
use crate::service;

/// How long a server started here may take to listen.
const START_DEADLINE: Duration = Duration::from_secs(10);

/// How many servers may go without a word before this gives up.
pub const ATTEMPTS: usize = 3;

pub fn stdio(paths: &Paths, options: &Options) -> Result<()> {
    let mut from_server = reach(paths, options)?;
    let to_server = Arc::new(Mutex::new(ToServer {
        socket: from_server.try_clone()?,
        unanswered: Some(Vec::new()),
        ended: false,
    }));
    let sending = to_server.clone();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let _ = copy(&mut stdin, &mut Sending(&sending));
        // The Desktop (or ssh) closed: the server sees it and lets go.
        let mut to_server = sending.lock().unwrap();
        to_server.ended = true;
        let _ = to_server.socket.shutdown(Shutdown::Write);
    });
    let mut first = [0u8; 4096];
    let mut attempt = 1;
    let read = loop {
        match from_server.read(&mut first) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Ok(read) if read > 0 => break read,
            _ if attempt == ATTEMPTS || to_server.lock().unwrap().ended => return Ok(()),
            _ => {
                attempt += 1;
                from_server = reach(paths, options)?;
                to_server.lock().unwrap().again(from_server.try_clone()?);
            }
        }
    };
    to_server.lock().unwrap().unanswered = None;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&first[..read])?;
    stdout.flush()?;
    let _ = copy(&mut from_server, &mut stdout);
    Ok(())
}

/// The way to the server.
struct ToServer {
    socket: LocalStream,
    /// What it was sent, until it says something.
    unanswered: Option<Vec<u8>>,
    /// Nothing more is coming.
    ended: bool,
}

impl ToServer {
    /// Go on with the server at `socket`, which hears it all from the start.
    /// One that goes as well fails the next read, which tries the next.
    fn again(&mut self, socket: LocalStream) {
        self.socket = socket;
        let unanswered = self.unanswered.as_deref().unwrap_or_default();
        let _ = self.socket.write_all(unanswered);
        if self.ended {
            let _ = self.socket.shutdown(Shutdown::Write);
        }
    }
}

/// Writes to whichever server it is now.
struct Sending<'a>(&'a Mutex<ToServer>);

impl Write for Sending<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut to_server = self.0.lock().unwrap();
        let written = to_server.socket.write_all(bytes);
        match &mut to_server.unanswered {
            // One that went hears nothing: the next one will.
            Some(unanswered) => unanswered.extend_from_slice(bytes),
            None => written?,
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A client connection to the account's server, past `hello` ([`reach`]).
pub fn join(paths: &Paths, options: &Options) -> Result<Connection> {
    let mut attempt = 1;
    loop {
        match service::join(reach(paths, options)?) {
            Err(_) if attempt < ATTEMPTS => attempt += 1,
            joined => return joined,
        }
    }
}

/// Join the account's server, starting it in the background with `options`
/// when none answers (`stdio`, `rpc`). One SSH starts on demand has none: it
/// listens on its endpoint only.
pub fn reach(paths: &Paths, options: &Options) -> Result<LocalStream> {
    match local::connect(paths) {
        Ok(socket) => Ok(socket),
        Err(_) => {
            service::start(paths, options)?;
            wait_for(paths, START_DEADLINE)
        }
    }
}

/// Connect to the server once it listens, within `deadline`.
pub fn wait_for(paths: &Paths, deadline: Duration) -> Result<LocalStream> {
    let until = Instant::now() + deadline;
    loop {
        match local::connect(paths) {
            Ok(socket) => return Ok(socket),
            Err(error) if Instant::now() >= until => {
                return Err(error).with_context(|| {
                    format!(
                        "the server did not start listening at {}; see {}",
                        paths.endpoint.display(),
                        paths.log.display()
                    )
                });
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Copy until `from` ends, flushing after each read: the relay's messages
/// go out as they come instead of waiting in a buffer.
fn copy(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<()> {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = match from.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        to.write_all(&chunk[..read])?;
        to.flush()?;
    }
}
