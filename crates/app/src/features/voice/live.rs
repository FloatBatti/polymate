//! The app's end of `voice-live.mjs`, live Poly's continuous listening:
//! starts the script, writes its requests and reads its events. The protocol
//! is the one the script's header describes.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

use serde::Deserialize;

use super::bridge::{self, Launch};

const SOURCE: &str = include_str!("voice-live.mjs");

/// A request the app sends. There is no stop: dropping the [`Listener`] is
/// what cuts the microphone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Start,
    /// The app already ran this utterance.
    Taken(u64),
    /// Drop what the microphone hears (while the app speaks), or hear again.
    Mute(bool),
}

impl Request {
    fn line(self) -> String {
        match self {
            Self::Start => "{\"op\":\"start\"}\n".into(),
            Self::Taken(id) => format!("{{\"op\":\"taken\",\"id\":{id}}}\n"),
            Self::Mute(on) => format!("{{\"op\":\"mute\",\"on\":{on}}}\n"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Checking and loading the model; the microphone is still closed.
    Loading,
    /// The microphone is open.
    Listening,
}

/// An event the script sends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Event {
    State {
        state: State,
    },
    /// How loud the microphone is, 0-100.
    Level {
        level: u8,
    },
    /// Someone started or stopped talking.
    Speech {
        on: bool,
    },
    /// What is being said, while it is said: the whole utterance so far.
    Hearing {
        id: u64,
        text: String,
    },
    /// What an utterance says so far, or all of it once `ended`.
    Heard {
        id: u64,
        text: String,
        #[serde(rename = "final")]
        ended: bool,
    },
    /// A fixed message, safe to show. The microphone is closed.
    Error {
        code: String,
        message: String,
    },
}

/// One line from the script; `None` for anything else.
pub fn parse(line: &str) -> Option<Event> {
    serde_json::from_str(line.trim()).ok()
}

/// What starts the script: dictation's Node, package and environment, with
/// `voice-live.mjs` next to dictation's own script. `None` without Gentle
/// Shell or Node.
pub fn launch() -> Option<Launch> {
    let dictation = bridge::launch()?;
    let script = dictation.script.with_file_name("voice-live.mjs");
    crate::features::genui::extension::write_if_changed(&script, SOURCE)?;
    Some(Launch {
        script,
        ..dictation
    })
}

/// The running script. Its events arrive on the receiver, which closes when
/// it exits; events already queued outlive the listener, so whoever drops it
/// drops the receiver too.
pub struct Listener {
    child: Child,
    stdin: ChildStdin,
}

impl Listener {
    /// Start the script. The microphone stays closed until [`Self::start`].
    pub fn spawn(launch: &Launch) -> std::io::Result<(Self, async_channel::Receiver<Event>)> {
        let mut command = Command::new(&launch.node);
        command
            .arg("--no-warnings")
            .arg("--experimental-strip-types")
            .arg(&launch.script)
            .arg(&launch.package)
            .current_dir(bridge::script_dir(&launch.script))
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        bridge::hide_window(&mut command);
        let mut child = command.spawn()?;
        pi_rpc::contain(&child);
        let stdin = child.stdin.take().ok_or_else(bridge::missing)?;
        let stdout = child.stdout.take().ok_or_else(bridge::missing)?;
        let (tx, rx) = async_channel::unbounded();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(event) = parse(&line)
                    && tx.send_blocking(event).is_err()
                {
                    break;
                }
            }
        });
        Ok((Self { child, stdin }, rx))
    }

    /// Load the model, then open the microphone.
    pub fn start(&mut self) -> std::io::Result<()> {
        self.send(Request::Start)
    }

    /// The app ran utterance `id`: what is said next is another one.
    pub fn taken(&mut self, id: u64) -> std::io::Result<()> {
        self.send(Request::Taken(id))
    }

    /// Drop what the microphone hears, or hear again.
    pub fn mute(&mut self, on: bool) -> std::io::Result<()> {
        self.send(Request::Mute(on))
    }

    fn send(&mut self, request: Request) -> std::io::Result<()> {
        self.stdin.write_all(request.line().as_bytes())?;
        self.stdin.flush()
    }
}

impl Drop for Listener {
    /// Cuts the microphone at once: the process is killed, never asked.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// Whether `node` is on PATH; says so when it isn't.
    fn has_node() -> bool {
        let found = Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success());
        if !found {
            eprintln!("skipped: Node.js is not on PATH");
        }
        found
    }

    #[test]
    fn the_script_passes_its_own_tests() {
        if !has_node() {
            return;
        }
        let tests = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/features/voice")
            .join("voice-live.test.mjs");
        let out = Command::new("node")
            .arg("--test")
            .arg(tests)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    #[test]
    fn requests_arrive_and_dropping_the_listener_ends_a_script_that_ignores_it() {
        if !has_node() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("polymate-voice-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake.mjs");
        // Answers each request with its line, and stays after stdin closes.
        std::fs::write(
            &script,
            r#"import { createInterface } from "node:readline";
setInterval(() => {}, 1000);
createInterface({ input: process.stdin }).on("line", (text) =>
	console.log(JSON.stringify({ event: "heard", id: 1, text, final: true })));
"#,
        )
        .unwrap();
        let (mut listener, events) = Listener::spawn(&Launch {
            node: PathBuf::from("node"),
            script,
            package: dir.clone(),
            env: Vec::new(),
        })
        .unwrap();
        listener.start().unwrap();
        listener.taken(7).unwrap();
        listener.mute(true).unwrap();
        for request in [
            r#"{"op":"start"}"#,
            r#"{"op":"taken","id":7}"#,
            r#"{"op":"mute","on":true}"#,
        ] {
            assert_eq!(
                events.recv_blocking(),
                Ok(Event::Heard {
                    id: 1,
                    text: request.into(),
                    ended: true
                })
            );
        }
        drop(listener);
        // The channel closes only once the process is gone.
        assert!(events.recv_blocking().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_the_script_events() {
        for (line, event) in [
            (
                r#"{"event":"state","state":"loading"}"#,
                Event::State {
                    state: State::Loading,
                },
            ),
            (
                r#"{"event":"state","state":"listening"}"#,
                Event::State {
                    state: State::Listening,
                },
            ),
            (
                r#"{"event":"level","level":42}"#,
                Event::Level { level: 42 },
            ),
            (
                r#"{"event":"speech","on":true}"#,
                Event::Speech { on: true },
            ),
            (
                r#"{"event":"hearing","id":3,"text":"abre el"}"#,
                Event::Hearing {
                    id: 3,
                    text: "abre el".into(),
                },
            ),
            (
                r#"{"event":"heard","id":3,"text":"abre el bloc","final":false}"#,
                Event::Heard {
                    id: 3,
                    text: "abre el bloc".into(),
                    ended: false,
                },
            ),
            (
                r#"{"event":"error","code":"not-installed","message":"Not installed."}"#,
                Event::Error {
                    code: "not-installed".into(),
                    message: "Not installed.".into(),
                },
            ),
        ] {
            assert_eq!(parse(line), Some(event), "{line}");
        }
    }

    #[test]
    fn writes_the_requests_the_script_reads() {
        for (request, line) in [
            (Request::Start, "{\"op\":\"start\"}\n"),
            (Request::Taken(7), "{\"op\":\"taken\",\"id\":7}\n"),
            (Request::Mute(true), "{\"op\":\"mute\",\"on\":true}\n"),
            (Request::Mute(false), "{\"op\":\"mute\",\"on\":false}\n"),
        ] {
            assert_eq!(request.line(), line);
        }
    }

    #[test]
    fn skips_what_is_not_an_event() {
        for line in [
            "",
            "(node:1) ExperimentalWarning: …",
            r#"{"event":"unknown"}"#,
            r#"{"event":"state","state":"recording"}"#,
            r#"{"event":"hearing","id":3}"#,
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }
}
