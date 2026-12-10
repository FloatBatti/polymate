//! poly, run from the app: finds its `poly.ps1` and PowerShell 7, reads
//! and saves the choices (`poly api state` / `api save`) and runs its
//! actions with `POLYMATE_EVENTS=json`, one event per output line. The models
//! and parsing are `gentle_core::kit`; Configuration › Agents ›
//! poly is the screen (`settings::kit`).
//!
//! The kit sets up Claude Code and Gentle Shell together, whatever engine
//! the tabs run: every run installs into a Claude profile
//! (`claude_profile::kit_profile`), never `~/.claude`, and is told where
//! Gentle Shell keeps its agent dir and its `gentle-pi` package
//! (`POLYMATE_GENTLE_DIR`, `POLYMATE_GENTLE_PACKAGE`; see `GentlePaths`).
//!
//! Every function here blocks: call them on the background executor.

use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gentle_core::kit::{self, Action, Choices, Event, State};

/// A `poly.ps1` to run instead of the one the `poly` command opens.
const SCRIPT_ENV: &str = "POLYMATE_SCRIPT";

/// Gentle Shell's agent dir, where the kit installs for Gentle Shell tabs.
const GENTLE_DIR_ENV: &str = "POLYMATE_GENTLE_DIR";

/// The installed `gentle-pi` package, whose own skills and agents the kit
/// copies for Claude Code tabs.
const GENTLE_PACKAGE_ENV: &str = "POLYMATE_GENTLE_PACKAGE";

/// poly on this machine: PowerShell 7 and the script it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kit {
    pub pwsh: PathBuf,
    pub script: PathBuf,
    /// The kit ships with the app (`bundled`): it updates with the app, so
    /// it is never told to pull its own folder.
    pub bundled: bool,
    /// The Claude profile it installs into and keeps choices for, whatever
    /// the engine (`claude_profile::kit_profile`); `locate` gives the
    /// default one, the Kit screen the one it shows.
    pub profile: Option<crate::features::claude_profile::Profile>,
}

/// Where Gentle Shell keeps what the kit sets up for it, each `None` when
/// it is not found on this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GentlePaths {
    /// Gentle Shell's agent dir (`pi_rpc::resolve_homes().agent`), while it
    /// exists: the kit never creates it for a Gentle Shell that was never
    /// set up.
    pub agent_dir: Option<PathBuf>,
    /// The installed `gentle-pi` package folder.
    pub package: Option<PathBuf>,
}

impl GentlePaths {
    /// Looks both up, resolving the launcher from `cwd` as a tab in that
    /// folder would. Blocking: it reads Gentle Shell's config and package.
    pub fn find(cwd: &Path) -> Self {
        Self {
            agent_dir: Some(pi_rpc::resolve_homes().agent).filter(|dir| dir.is_dir()),
            package: pi_rpc::resolve_backend(cwd)
                .ok()
                .and_then(|spec| pi_rpc::gentle_pi_root(&spec)),
        }
    }

    /// Sets `POLYMATE_GENTLE_DIR` and `POLYMATE_GENTLE_PACKAGE` on `command`, or
    /// removes the one not found, so a value the app inherited never
    /// reaches the kit.
    pub fn apply(&self, command: &mut Command) {
        for (key, value) in [
            (GENTLE_DIR_ENV, &self.agent_dir),
            (GENTLE_PACKAGE_ENV, &self.package),
        ] {
            match value {
                Some(path) => command.env(key, path),
                None => command.env_remove(key),
            };
        }
    }
}

/// What is missing when poly cannot run here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    /// No `poly.ps1`: poly is not installed, or its command was not
    /// added (`poly link`).
    Script,
    /// No PowerShell 7 (`pwsh`).
    Pwsh,
}

/// Finds the kit: `POLYMATE_SCRIPT`, else the kit that ships with the app,
/// else the script the `poly` command opens.
pub fn locate() -> Result<Kit, Missing> {
    let (script, bundled) = match std::env::var_os(SCRIPT_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_file())
    {
        Some(script) => (script, false),
        None => match std::env::current_exe().ok().and_then(|exe| bundled(&exe)) {
            Some(script) => (script, true),
            None => (script_from_command().ok_or(Missing::Script)?, false),
        },
    };
    let pwsh = find_pwsh().ok_or(Missing::Pwsh)?;
    Ok(Kit {
        pwsh,
        script,
        bundled,
        profile: crate::features::claude_profile::kit_profile(
            crate::features::claude_profile::DEFAULT,
        ),
    })
}

/// The kit that ships with the app at `exe`: `kit/poly.ps1` next to it
/// (an install), in `Contents/Resources/` when `exe` sits in a macOS
/// bundle's `Contents/MacOS/`, else, for a build in `target/` of a
/// checkout, in the checkout's root: the nearest folder above it whose
/// `Cargo.toml` is the workspace's. Never anywhere else above the exe, where
/// a folder such as `C:\kit` or `C:\Resources\kit` may be anyone's.
pub fn bundled(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let named = |path: &Path, name: &str| path.file_name().is_some_and(|n| n == name);
    let contents = dir
        .parent()
        .filter(|up| named(dir, "MacOS") && named(up, "Contents"));
    let checkout = dir.ancestors().find(|dir| {
        std::fs::read_to_string(dir.join("Cargo.toml"))
            .is_ok_and(|text| text.lines().any(|line| line.trim() == "[workspace]"))
    });
    [
        Some(dir.join("kit")),
        contents.map(|up| up.join("Resources").join("kit")),
        checkout.map(|root| root.join("kit")),
    ]
    .into_iter()
    .flatten()
    .map(|kit| kit.join("poly.ps1"))
    .find(|script| script.is_file())
}

/// The `poly` command the kit's `link` writes: on the PATH, else where
/// `link` puts it by default.
fn script_from_command() -> Option<PathBuf> {
    let name = if cfg!(windows) { "poly.cmd" } else { "poly" };
    let default = if cfg!(windows) {
        dirs::data_local_dir().map(|dir| dir.join("poly").join("bin").join(name))
    } else {
        dirs::home_dir().map(|dir| dir.join(".local").join("bin").join(name))
    };
    pi_rpc::find_program("poly")
        .into_iter()
        .chain(default)
        .filter_map(|command| std::fs::read_to_string(command).ok())
        .find_map(|text| script_in_command(&text))
        .filter(|path| path.is_file())
}

/// The `poly.ps1` path inside a `poly` command file:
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

impl Kit {
    /// poly with `args`, in the app's language, printing JSON events,
    /// for the kit's Claude profile and the Gentle Shell found here (looked
    /// up from the kit's own folder, where it runs).
    fn command(&self, args: &[String], language: &str) -> Command {
        use crate::features::claude_profile::{DEFAULT, adopt_kit_choices};
        // The bundled kit kept the machine's choices in the app's data
        // folder before profiles: the default profile starts from them.
        if let (true, Some(profile), Some(data)) =
            (self.bundled, &self.profile, crate::shared::data_dir::app())
            && profile.id() == DEFAULT
        {
            adopt_kit_choices(profile, &data.join("kit"));
        }
        let cwd = self
            .script
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let gentle = GentlePaths::find(&cwd);
        self.command_in(args, language, self.profile.as_ref(), &gentle)
    }

    /// `command` for `profile` and `gentle`: the kit installs into the
    /// profile's Claude Code folder and keeps its choices there, whatever
    /// kit it is, and into Gentle Shell's agent dir when one was found.
    fn command_in(
        &self,
        args: &[String],
        language: &str,
        profile: Option<&crate::features::claude_profile::Profile>,
        gentle: &GentlePaths,
    ) -> Command {
        let mut command = pi_rpc::command(&self.pwsh);
        command
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(&self.script)
            .args(args)
            .env("POLYMATE_EVENTS", "json")
            .env("POLYMATE_LANG", language)
            .env("NO_COLOR", "1")
            .env("PATH", pi_rpc::child_path());
        if self.bundled {
            command.env("POLYMATE_BUNDLED", "1");
        } else {
            command.env_remove("POLYMATE_BUNDLED");
        }
        gentle.apply(&mut command);
        // A profile's choices go with its own Claude Code folder. Without
        // one, the bundled kit keeps the machine's choices and update check
        // in the app's data folder, never inside the app (a signed bundle,
        // replaced on update), and any other kit is the user's own checkout,
        // whose choices the terminal `poly` shares, so it keeps them.
        match profile {
            Some(profile) => {
                command.envs(profile.env());
            }
            None if self.bundled => {
                match crate::shared::data_dir::app() {
                    Some(dir) => command.env("POLYMATE_STATE_DIR", dir.join("kit")),
                    None => command.env_remove("POLYMATE_STATE_DIR"),
                };
            }
            None => {
                command.env_remove("POLYMATE_STATE_DIR");
            }
        }
        if let Some(dir) = self.script.parent() {
            command.current_dir(dir);
        }
        command
    }

    /// `poly api state`.
    pub fn state(&self, project: Option<&Path>, language: &str) -> Result<State, String> {
        let project = project.map(|p| p.to_string_lossy().into_owned());
        let output = self
            .command(&kit::api_args("state", project.as_deref()), language)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        state_result(output.status.success(), &stdout, &output.stderr)
    }

    /// `poly api save`, the choices on stdin.
    pub fn save(
        &self,
        choices: &Choices,
        project: Option<&Path>,
        language: &str,
    ) -> Result<String, String> {
        let project = project.map(|p| p.to_string_lossy().into_owned());
        let mut child = self
            .command(&kit::api_args("save", project.as_deref()), language)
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
        kit::parse_save(&stdout).map_err(|error| failure(&output.stderr, &stdout).unwrap_or(error))
    }

    /// Runs `action`, handing each event to `on_event` as it is printed.
    /// An error says how it ended when poly failed.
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
        if let Some(event) = kit::parse_event(&line) {
            on_event(event);
        }
    }
}

/// Why a JSON answer did not come: an `error` event poly printed, else
/// the first line of stderr, else the start of what it printed.
/// `poly api state`'s answer: a run that failed is an error, with what it
/// said, even when it printed JSON (an error event).
fn state_result(ok: bool, stdout: &str, stderr: &[u8]) -> Result<State, String> {
    if !ok {
        return Err(failure(stderr, stdout).unwrap_or_else(|| "exit 1".to_string()));
    }
    kit::parse_state(stdout).map_err(|error| failure(stderr, stdout).unwrap_or(error))
}

fn failure(stderr: &[u8], stdout: &str) -> Option<String> {
    stdout
        .lines()
        .filter_map(kit::parse_event)
        .find(|event| event.kind == kit::EventKind::Error)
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

    /// A folder whose choices can't be read makes the kit print an error
    /// event and exit 1: the page shows that error, not empty choices.
    #[test]
    fn a_failed_state_read_is_an_error() {
        let event = r#"{"type":"error","text":"JSON conversion failed"}"#;
        assert_eq!(
            state_result(false, event, b""),
            Err("JSON conversion failed".to_string())
        );
        assert_eq!(
            state_result(true, event, b""),
            Err("JSON conversion failed".to_string())
        );
        assert_eq!(
            state_result(false, "", b"pwsh: boom\n"),
            Err("pwsh: boom".to_string())
        );
        assert!(state_result(true, r#"{"version":"main @ 1"}"#, b"").is_ok());
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("poly-kit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn kit_at(dir: &Path) -> PathBuf {
        let script = dir.join("kit").join("poly.ps1");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "").unwrap();
        script
    }

    #[test]
    fn the_bundled_kit_is_found_next_to_the_app_or_in_its_checkout() {
        let root = scratch("bundled");
        let exe = root.join("target").join("debug").join("polymate.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        assert_eq!(bundled(&exe), None);
        let script = kit_at(&root);
        assert_eq!(bundled(&exe), Some(script));

        // An install: next to the exe.
        let install = root.join("install");
        std::fs::create_dir_all(&install).unwrap();
        let next = kit_at(&install);
        assert_eq!(bundled(&install.join("polymate.exe")), Some(next));

        // A macOS bundle: Contents/Resources/kit.
        let contents = root.join("Polymate.app").join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        let resources = kit_at(&contents.join("Resources"));
        assert_eq!(
            bundled(&contents.join("MacOS").join("polymate")),
            Some(resources)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_kit_above_the_checkout_root_or_outside_a_checkout_is_never_found() {
        let above = scratch("above");
        kit_at(&above);
        let checkout = above.join("checkout");
        let exe = checkout.join("target").join("release").join("polymate.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(checkout.join("Cargo.toml"), "[workspace]\n").unwrap();
        assert_eq!(bundled(&exe), None);
        // A portable exe in no checkout looks only next to itself, not in
        // a `Resources/kit` above it outside a macOS bundle.
        let portable = above.join("apps").join("tools").join("polymate.exe");
        std::fs::create_dir_all(portable.parent().unwrap()).unwrap();
        kit_at(&above.join("apps").join("Resources"));
        assert_eq!(bundled(&portable), None);
        let _ = std::fs::remove_dir_all(&above);
    }

    #[test]
    fn only_the_bundled_kit_keeps_its_state_in_the_app_data_folder() {
        let own = Kit {
            pwsh: PathBuf::from("pwsh"),
            script: PathBuf::from("poly.ps1"),
            bundled: false,
            profile: None,
        };
        let command = own.command_in(&[], "en", None, &GentlePaths::default());
        let env = |key: &str| {
            command
                .get_envs()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.map(|v| v.to_os_string()))
        };
        // Removed, so the user's checkout keeps its own poly.local.json.
        assert_eq!(env("POLYMATE_STATE_DIR"), Some(None));
        assert_eq!(env("POLYMATE_BUNDLED"), Some(None));
    }

    #[test]
    fn a_profile_gets_the_kit_s_choices_and_claude_code_folder() {
        let profiles =
            std::env::temp_dir().join(format!("poly-kit-profile-{}", std::process::id()));
        let profile = crate::features::claude_profile::Profile::at(&profiles, "unity").unwrap();
        let gentle = GentlePaths {
            agent_dir: Some(PathBuf::from("gentle-agent")),
            package: Some(PathBuf::from("gentle-pi")),
        };
        for bundled in [false, true] {
            let kit = Kit {
                pwsh: PathBuf::from("pwsh"),
                script: PathBuf::from("poly.ps1"),
                bundled,
                profile: None,
            };
            let command = kit.command_in(&[], "en", Some(&profile), &gentle);
            let env = |key: &str| {
                command
                    .get_envs()
                    .find(|(name, _)| *name == key)
                    .and_then(|(_, value)| value.map(PathBuf::from))
            };
            assert_eq!(env("CLAUDE_CONFIG_DIR"), Some(profile.claude_dir()));
            assert_eq!(env("POLYMATE_STATE_DIR"), Some(profile.kit_dir()));
            assert_eq!(env("POLYMATE_GENTLE_DIR"), gentle.agent_dir);
            assert_eq!(env("POLYMATE_GENTLE_PACKAGE"), gentle.package);
        }
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn the_kit_is_told_where_gentle_shell_keeps_its_agent_and_package() {
        let env = |command: &Command, key: &str| {
            command
                .get_envs()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.map(PathBuf::from))
        };
        let found = GentlePaths {
            agent_dir: Some(PathBuf::from("agent")),
            package: Some(PathBuf::from("package")),
        };
        let mut command = Command::new("pwsh");
        found.apply(&mut command);
        assert_eq!(
            env(&command, "POLYMATE_GENTLE_DIR"),
            Some(Some(PathBuf::from("agent")))
        );
        assert_eq!(
            env(&command, "POLYMATE_GENTLE_PACKAGE"),
            Some(Some(PathBuf::from("package")))
        );
        // Not found: removed, so a value the app inherited never reaches
        // the kit.
        let mut command = Command::new("pwsh");
        GentlePaths::default().apply(&mut command);
        assert_eq!(env(&command, "POLYMATE_GENTLE_DIR"), Some(None));
        assert_eq!(env(&command, "POLYMATE_GENTLE_PACKAGE"), Some(None));
        let mut command = Command::new("pwsh");
        GentlePaths {
            agent_dir: Some(PathBuf::from("agent")),
            package: None,
        }
        .apply(&mut command);
        assert_eq!(
            env(&command, "POLYMATE_GENTLE_DIR"),
            Some(Some(PathBuf::from("agent")))
        );
        assert_eq!(env(&command, "POLYMATE_GENTLE_PACKAGE"), Some(None));
    }

    #[test]
    fn the_windows_command_names_its_script() {
        let text = "@echo off\r\npwsh -NoProfile -File \"C:\\Users\\a b\\poly\\poly.ps1\" %*\r\n";
        assert_eq!(
            script_in_command(text),
            Some(PathBuf::from("C:\\Users\\a b\\poly\\poly.ps1"))
        );
        let percent = "pwsh -NoProfile -File \"C:\\100%%\\poly.ps1\" %*";
        assert_eq!(
            script_in_command(percent),
            Some(PathBuf::from("C:\\100%\\poly.ps1"))
        );
    }

    #[test]
    fn the_unix_command_names_its_script() {
        let text = "#!/bin/sh\nexec pwsh -NoProfile -File '/home/a/it'\\''s/poly.ps1' \"$@\"\n";
        assert_eq!(
            script_in_command(text),
            Some(PathBuf::from("/home/a/it's/poly.ps1"))
        );
    }

    #[test]
    fn other_files_name_no_script() {
        assert_eq!(script_in_command("#!/bin/sh\necho hi\n"), None);
        assert_eq!(script_in_command("pwsh -File \"\" %*"), None);
    }

    #[test]
    fn a_failure_prefers_the_error_event() {
        let stdout = "{\"type\":\"error\",\"text\":\"poly.json is not valid\"}\n";
        assert_eq!(
            failure(b"warning", stdout),
            Some("poly.json is not valid".to_string())
        );
        assert_eq!(
            failure(b"\n  pwsh: bad\n", ""),
            Some("pwsh: bad".to_string())
        );
        assert_eq!(failure(b"", ""), None);
    }
}

/// Runs against the poly installed on this machine (read-only:
/// `api state` and `doctor`): `cargo test -p polymate --bin polymate
/// kit::live -- --ignored`.
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore = "needs poly and PowerShell 7 on this machine"]
    fn reads_the_state_and_streams_doctor() {
        let found = locate().expect("poly is installed");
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
        assert!(events.iter().any(|e| e.kind == kit::EventKind::Section));
        assert!(
            events.iter().all(|e| e.kind != kit::EventKind::Raw),
            "{events:?}"
        );
    }
}
