//! float-ai, run from the app: finds its `float.ps1` and PowerShell 7, reads
//! and saves the choices (`float-ai api state` / `api save`) and runs its
//! actions with `FLOAT_EVENTS=json`, one event per output line. The models
//! and parsing are `gentle_core::float_ai`; Configuration › Agents ›
//! float-ai is the screen (`settings::float_ai`).
//!
//! Every function here blocks: call them on the background executor.

use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gentle_core::float_ai::{self, Action, Choices, Event, State};

/// A `float.ps1` to run instead of the one the `float-ai` command opens.
const SCRIPT_ENV: &str = "FLOAT_AI_SCRIPT";

/// float-ai on this machine: PowerShell 7 and the script it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloatAi {
    pub pwsh: PathBuf,
    pub script: PathBuf,
}

/// What is missing when float-ai cannot run here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    /// No `float.ps1`: float-ai is not installed, or its command was not
    /// added (`float-ai link`).
    Script,
    /// No PowerShell 7 (`pwsh`).
    Pwsh,
}

/// Finds float-ai: `FLOAT_AI_SCRIPT`, else the script the `float-ai`
/// command opens.
pub fn locate() -> Result<FloatAi, Missing> {
    let script = std::env::var_os(SCRIPT_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(script_from_command)
        .ok_or(Missing::Script)?;
    let pwsh = find_pwsh().ok_or(Missing::Pwsh)?;
    Ok(FloatAi { pwsh, script })
}

/// The `float-ai` command float-ai's `link` writes: on the PATH, else where
/// `link` puts it by default.
fn script_from_command() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "float-ai.cmd"
    } else {
        "float-ai"
    };
    let default = if cfg!(windows) {
        dirs::data_local_dir().map(|dir| dir.join("float-ai").join("bin").join(name))
    } else {
        dirs::home_dir().map(|dir| dir.join(".local").join("bin").join(name))
    };
    pi_rpc::find_program("float-ai")
        .into_iter()
        .chain(default)
        .filter_map(|command| std::fs::read_to_string(command).ok())
        .find_map(|text| script_in_command(&text))
        .filter(|path| path.is_file())
}

/// The `float.ps1` path inside a `float-ai` command file:
/// `pwsh -NoProfile -File "<path>" %*` on Windows (`%` doubled),
/// `exec pwsh -NoProfile -File '<path>' "$@"` elsewhere (`'` as `'\''`).
pub fn script_in_command(text: &str) -> Option<PathBuf> {
    let rest = &text[text.find("-File ")? + "-File ".len()..];
    let path = if let Some(quoted) = rest.strip_prefix('"') {
        quoted[..quoted.find('"')?].replace("%%", "%")
    } else {
        let quoted = rest.strip_prefix('\'')?;
        let mut out = String::new();
        let mut tail = quoted;
        loop {
            let end = tail.find('\'')?;
            out.push_str(&tail[..end]);
            tail = &tail[end + 1..];
            match tail.strip_prefix("\\''") {
                Some(more) => {
                    out.push('\'');
                    tail = more;
                }
                None => break,
            }
        }
        out
    };
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn find_pwsh() -> Option<PathBuf> {
    pi_rpc::find_program("pwsh").or_else(|| {
        if !cfg!(windows) {
            return None;
        }
        std::env::var_os("ProgramFiles")
            .map(|dir| {
                PathBuf::from(dir)
                    .join("PowerShell")
                    .join("7")
                    .join("pwsh.exe")
            })
            .filter(|path| path.is_file())
    })
}

impl FloatAi {
    /// float-ai with `args`, in the app's language, printing JSON events.
    fn command(&self, args: &[String], language: &str) -> Command {
        let mut command = pi_rpc::command(&self.pwsh);
        command
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(&self.script)
            .args(args)
            .env("FLOAT_EVENTS", "json")
            .env("FLOAT_LANG", language)
            .env("NO_COLOR", "1")
            .env("PATH", pi_rpc::child_path());
        if let Some(dir) = self.script.parent() {
            command.current_dir(dir);
        }
        command
    }

    /// `float-ai api state`.
    pub fn state(&self, project: Option<&Path>, language: &str) -> Result<State, String> {
        let project = project.map(|p| p.to_string_lossy().into_owned());
        let output = self
            .command(&float_ai::api_args("state", project.as_deref()), language)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        float_ai::parse_state(&stdout)
            .map_err(|error| failure(&output.stderr, &stdout).unwrap_or(error))
    }

    /// `float-ai api save`, the choices on stdin.
    pub fn save(
        &self,
        choices: &Choices,
        project: Option<&Path>,
        language: &str,
    ) -> Result<String, String> {
        let project = project.map(|p| p.to_string_lossy().into_owned());
        let mut child = self
            .command(&float_ai::api_args("save", project.as_deref()), language)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(choices.to_save().to_string().as_bytes())
                .map_err(|e| e.to_string())?;
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        float_ai::parse_save(&stdout)
            .map_err(|error| failure(&output.stderr, &stdout).unwrap_or(error))
    }

    /// Runs `action`, handing each event to `on_event` as it is printed.
    /// An error says how it ended when float-ai failed.
    pub fn run(
        &self,
        action: &Action,
        project: Option<&Path>,
        language: &str,
        on_event: &(dyn Fn(Event) + Send + Sync),
    ) -> Result<(), String> {
        let project = project.map(|p| p.to_string_lossy().into_owned());
        let mut child = self
            .command(&action.args(project.as_deref()), language)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        std::thread::scope(|scope| {
            if let Some(out) = stdout {
                scope.spawn(move || pump(out, on_event));
            }
            if let Some(err) = stderr {
                scope.spawn(move || pump(err, on_event));
            }
        });
        let status = child.wait().map_err(|e| e.to_string())?;
        match status.code() {
            Some(0) => Ok(()),
            Some(code) => Err(format!("exit {code}")),
            None => Err("stopped".into()),
        }
    }
}

fn pump(stream: impl Read, on_event: &(dyn Fn(Event) + Send + Sync)) {
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        if let Some(event) = float_ai::parse_event(&line) {
            on_event(event);
        }
    }
}

/// Why a JSON answer did not come: an `error` event float-ai printed, else
/// the first line of stderr, else the start of what it printed.
fn failure(stderr: &[u8], stdout: &str) -> Option<String> {
    stdout
        .lines()
        .filter_map(float_ai::parse_event)
        .find(|event| event.kind == float_ai::EventKind::Error)
        .map(|event| event.text)
        .or_else(|| {
            String::from_utf8_lossy(stderr)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            let start: String = stdout.trim().chars().take(200).collect();
            (!start.is_empty()).then_some(start)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_windows_command_names_its_script() {
        let text =
            "@echo off\r\npwsh -NoProfile -File \"C:\\Users\\a b\\float-ai\\float.ps1\" %*\r\n";
        assert_eq!(
            script_in_command(text),
            Some(PathBuf::from("C:\\Users\\a b\\float-ai\\float.ps1"))
        );
        let percent = "pwsh -NoProfile -File \"C:\\100%%\\float.ps1\" %*";
        assert_eq!(
            script_in_command(percent),
            Some(PathBuf::from("C:\\100%\\float.ps1"))
        );
    }

    #[test]
    fn the_unix_command_names_its_script() {
        let text = "#!/bin/sh\nexec pwsh -NoProfile -File '/home/a/it'\\''s/float.ps1' \"$@\"\n";
        assert_eq!(
            script_in_command(text),
            Some(PathBuf::from("/home/a/it's/float.ps1"))
        );
    }

    #[test]
    fn other_files_name_no_script() {
        assert_eq!(script_in_command("#!/bin/sh\necho hi\n"), None);
        assert_eq!(script_in_command("pwsh -File \"\" %*"), None);
    }

    #[test]
    fn a_failure_prefers_the_error_event() {
        let stdout = "{\"type\":\"error\",\"text\":\"float.json is not valid\"}\n";
        assert_eq!(
            failure(b"warning", stdout),
            Some("float.json is not valid".to_string())
        );
        assert_eq!(
            failure(b"\n  pwsh: bad\n", ""),
            Some("pwsh: bad".to_string())
        );
        assert_eq!(failure(b"", ""), None);
    }
}

/// Runs against the float-ai installed on this machine (read-only:
/// `api state` and `doctor`): `cargo test -p float-ai-ui --bin float-ai-ui
/// float_ai::live -- --ignored`.
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore = "needs float-ai and PowerShell 7 on this machine"]
    fn reads_the_state_and_streams_doctor() {
        let found = locate().expect("float-ai is installed");
        let state = found.state(None, "en").expect("api state answers");
        assert!(!state.options.personas.is_empty());
        assert!(!state.choices.persona.is_empty());
        let events = std::sync::Mutex::new(Vec::new());
        let result = found.run(&Action::Doctor, None, "en", &|event| {
            events.lock().unwrap().push(event)
        });
        let events = events.into_inner().unwrap();
        eprintln!("doctor: {result:?}, {} events", events.len());
        for event in events.iter().take(12) {
            eprintln!("  {:?} {}", event.kind, event.text);
        }
        assert!(
            events
                .iter()
                .any(|e| e.kind == float_ai::EventKind::Section)
        );
        assert!(
            events.iter().all(|e| e.kind != float_ai::EventKind::Raw),
            "{events:?}"
        );
    }
}
