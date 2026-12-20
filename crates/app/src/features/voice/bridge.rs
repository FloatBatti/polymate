//! The app's end of `voice-bridge.mjs`: finds Node and Gentle Shell's
//! package, starts the bridge, writes its requests and reads its events.
//! The protocol is the one the script's header describes.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

use serde::Deserialize;

const SOURCE: &str = include_str!("voice-bridge.mjs");

/// A request the app sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Status,
    Install,
    Start,
    Stop,
    Cancel,
}

impl Request {
    fn line(self) -> &'static str {
        match self {
            Self::Status => "{\"op\":\"status\"}\n",
            Self::Install => "{\"op\":\"install\"}\n",
            Self::Start => "{\"op\":\"start\"}\n",
            Self::Stop => "{\"op\":\"stop\"}\n",
            Self::Cancel => "{\"op\":\"cancel\"}\n",
        }
    }
}

/// One of the pieces voice downloads, as the consent dialog lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Component {
    /// `installed`, `missing` or `invalid`.
    pub state: String,
    pub bytes: u64,
}

/// A license notice for what voice downloads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Notice {
    pub component: String,
    pub license: String,
    pub source: String,
}

/// What voice needs on this computer and what is there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// `known`, `unproven` or `unsupported`.
    pub support: String,
    /// Why voice can't run here, when it can't.
    pub reason: Option<String>,
    pub limitations: Vec<String>,
    /// The folder the files go to (Gentle Shell's own).
    pub voice_home: String,
    pub runtime: Component,
    pub model: Component,
    pub installed: bool,
    pub notices: Vec<Notice>,
}

impl Status {
    /// Bytes still to download: the pieces that aren't installed.
    pub fn download_bytes(&self) -> u64 {
        [&self.runtime, &self.model]
            .into_iter()
            .filter(|c| c.state != "installed")
            .map(|c| c.bytes)
            .sum()
    }
}

/// An event the bridge sends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Event {
    Status(Status),
    Progress {
        component: String,
        received: u64,
        total: u64,
    },
    Installed,
    /// `starting`, `recording`, `transcribing`, `finished` or `idle`.
    State {
        state: String,
    },
    Transcript {
        text: String,
        truncated: bool,
    },
    /// How loud the microphone is while recording, 0-100, for the waveform.
    Level {
        level: u8,
    },
    /// A fixed message from Gentle Shell's modules, safe to show.
    Error {
        code: String,
        message: String,
    },
}

/// One line from the bridge; `None` for anything else (Node's warnings).
pub fn parse(line: &str) -> Option<Event> {
    serde_json::from_str(line.trim()).ok()
}

/// What starts the bridge: Node, the script and the package.
#[derive(Debug, Clone)]
pub struct Launch {
    pub node: PathBuf,
    pub script: PathBuf,
    pub package: PathBuf,
    pub env: Vec<(String, std::ffi::OsString)>,
}

/// Where Gentle Shell runs on this computer (the microphone is this
/// computer's), its Node and its package, with the script written to the
/// app's data folder. `None` without Gentle Shell or Node.
pub fn launch() -> Option<Launch> {
    let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    let spec = pi_rpc::resolve_backend(&home).ok()?;
    let package = pi_rpc::gentle_pi_root(&spec)?;
    let node = match &spec.bundled {
        Some(bundled) => bundled.node.clone(),
        None => pi_rpc::resolve_node(&home).ok()?,
    };
    let script = crate::shared::data_dir::app()?
        .join("extensions")
        .join("voice-bridge.mjs");
    crate::features::genui::extension::write_if_changed(&script, SOURCE)?;
    Some(Launch {
        node,
        script,
        package,
        env: spec.env,
    })
}

/// A running bridge: requests go to its stdin; its events arrive on the
/// receiver, which closes when it exits.
pub struct Bridge {
    child: Child,
    stdin: ChildStdin,
}

impl Bridge {
    pub fn spawn(launch: &Launch) -> std::io::Result<(Self, async_channel::Receiver<Event>)> {
        let mut command = Command::new(&launch.node);
        command
            .arg("--no-warnings")
            .arg("--experimental-strip-types")
            .arg(&launch.script)
            .arg(&launch.package)
            .current_dir(script_dir(&launch.script))
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        hide_window(&mut command);
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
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

    pub fn send(&mut self, request: Request) -> std::io::Result<()> {
        self.stdin.write_all(request.line().as_bytes())?;
        self.stdin.flush()
    }
}

impl Drop for Bridge {
    /// A cancel first, so a recording or download stops cleanly; the
    /// process is killed if it is still there.
    fn drop(&mut self) {
        let _ = self.send(Request::Cancel);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn script_dir(script: &Path) -> &Path {
    script.parent().unwrap_or(Path::new("."))
}

pub(super) fn missing() -> std::io::Error {
    std::io::Error::other("the voice bridge's pipes are missing")
}

#[cfg(windows)]
pub(super) fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(super) fn hide_window(_: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_bridge_events() {
        let status = r#"{"event":"status","support":"known","reason":null,"limitations":["a"],"voiceHome":"C:\\v","runtime":{"state":"installed","bytes":10,"items":[]},"model":{"state":"missing","bytes":670,"items":[{"name":"x","size":670}]},"installed":false,"notices":[{"component":"m","license":"CC-BY-4.0","source":"https://x"}]}"#;
        let Some(Event::Status(status)) = parse(status) else {
            panic!("status");
        };
        assert_eq!(status.voice_home, "C:\\v");
        assert!(!status.installed);
        assert_eq!(status.download_bytes(), 670);
        assert_eq!(status.notices[0].license, "CC-BY-4.0");

        assert_eq!(
            parse(
                r#"{"event":"progress","component":"model","phase":"download","received":5,"total":9}"#
            ),
            Some(Event::Progress {
                component: "model".into(),
                received: 5,
                total: 9
            })
        );
        assert_eq!(parse(r#"{"event":"installed"}"#), Some(Event::Installed));
        assert_eq!(
            parse(r#"{"event":"level","level":42}"#),
            Some(Event::Level { level: 42 })
        );
        assert_eq!(
            parse(r#"{"event":"state","state":"recording"}"#),
            Some(Event::State {
                state: "recording".into()
            })
        );
        assert_eq!(
            parse(r#"{"event":"transcript","text":"hola","truncated":false}"#),
            Some(Event::Transcript {
                text: "hola".into(),
                truncated: false
            })
        );
        assert_eq!(
            parse(
                r#"{"event":"error","code":"no-input-device","message":"No microphone was found."}"#
            ),
            Some(Event::Error {
                code: "no-input-device".into(),
                message: "No microphone was found.".into()
            })
        );
    }

    #[test]
    fn skips_what_is_not_an_event() {
        assert_eq!(parse("(node:1) ExperimentalWarning: …"), None);
        assert_eq!(parse(r#"{"event":"unknown"}"#), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn requests_are_one_json_line_each() {
        for request in [
            Request::Status,
            Request::Install,
            Request::Start,
            Request::Stop,
            Request::Cancel,
        ] {
            let line = request.line();
            assert!(line.ends_with('\n'));
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            assert!(value["op"].is_string());
        }
    }
}
