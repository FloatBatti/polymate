//! Gentle Shell itself: the launcher (Gentle Shell's own installer for a new
//! install on Windows, otherwise `npm install -g gentle-pi`), its one-time
//! `setup`, and the npm prefix decision that keeps sudo out of it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::probe::{Version, go_version, output_of, parse_version, run_logged, show_version};
use super::{
    Fix, Log, MIN_GENTLE_SHELL, MIN_GO, MIN_PI, Status, Words, prefix_bin, refresh_paths,
    toolchain_dir, user_home,
};

/// The first launcher with `gentle-shell upgrade`: an older install is
/// replaced with npm instead.
const UPGRADE_SINCE: Version = (4, 1, 0);

/// What `gentle-shell --version` reported.
#[derive(Debug, Clone, PartialEq)]
pub struct LauncherVersion {
    pub gentle_shell: String,
    pub pi: Option<String>,
    pub home_mode: Option<String>,
    pub home_dir: Option<PathBuf>,
}

/// `gentle-shell 4.6.0` / `pi 1.5.0|not found` / `home <mode> <dir>`.
pub fn parse_launcher_version(text: &str) -> Option<LauncherVersion> {
    let mut version = LauncherVersion {
        gentle_shell: String::new(),
        pi: None,
        home_mode: None,
        home_dir: None,
    };
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("gentle-shell ") {
            version.gentle_shell = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("pi ") {
            version.pi = Some(v.trim().to_string()).filter(|v| v != "not found");
        } else if let Some(rest) = line.strip_prefix("home ") {
            let (mode, dir) = rest.split_once(' ').unwrap_or((rest, ""));
            version.home_mode = Some(mode.to_string());
            version.home_dir =
                Some(PathBuf::from(dir.trim())).filter(|d| !d.as_os_str().is_empty());
        }
    }
    (!version.gentle_shell.is_empty()).then_some(version)
}

/// The resolved launcher and what it reports, probed once per check run.
pub struct Launcher {
    pub spec: pi_rpc::LaunchSpec,
    pub version: Option<LauncherVersion>,
}

pub fn launcher() -> Result<Launcher, String> {
    let spec = crate::features::backend::home_shell_spec().map_err(|e| format!("{e:#}"))?;
    let version = pi_rpc::version_output(&spec)
        .as_deref()
        .and_then(parse_launcher_version);
    Ok(Launcher { spec, version })
}

pub fn check_gentle_shell(launcher: &Result<Launcher, String>, words: &Words) -> (Status, Fix) {
    let launcher = match launcher {
        Ok(launcher) => launcher,
        Err(_) => {
            return (Status::Missing(words.shell_missing.clone()), Fix::Auto);
        }
    };
    let Some(version) = &launcher.version else {
        let stderr = pi_rpc::version_stderr(&launcher.spec);
        return (
            Status::Failed(gentle_core::setup::failed_version(
                &launcher.spec.launcher,
                stderr.as_deref(),
                &|key| words.text(key),
            )),
            Fix::Auto,
        );
    };
    launcher_status(version, words)
}

/// What a launcher's `--version` says about it: Pi next to it, Pi's floor,
/// and Gentle Shell's own floor (Gentle Desktop). A version that doesn't
/// parse (a source checkout) is not called outdated.
fn launcher_status(version: &LauncherVersion, words: &Words) -> (Status, Fix) {
    let Some(pi) = &version.pi else {
        return (Status::Failed(words.shell_no_pi.clone()), Fix::Auto);
    };
    let shell = &version.gentle_shell;
    if parse_version(shell).is_some_and(|v| v < MIN_GENTLE_SHELL) {
        return (
            Status::Outdated(format!(
                "gentle-shell {shell} — {} {} {} {}",
                words.needs,
                show_version(MIN_GENTLE_SHELL),
                words.or_newer,
                words.for_desktop
            )),
            Fix::Auto,
        );
    }
    match parse_version(pi) {
        Some(v) if v >= MIN_PI => (
            Status::Ok(format!("gentle-shell {shell} · pi {pi}")),
            Fix::None,
        ),
        _ => (
            Status::Outdated(format!(
                "pi {pi} — {} {} {}",
                words.needs,
                show_version(MIN_PI),
                words.or_newer
            )),
            Fix::Auto,
        ),
    }
}

// ── npm prefix ─────────────────────────────────────────────────────────────

/// Where `npm install -g` should go: `None` for npm's own global prefix (the
/// managed Node's is always writable), else the app's user prefix.
pub fn choose_prefix(
    npm: &Path,
    managed_node: Option<&Path>,
    global_writable: impl FnOnce() -> bool,
    user_prefix: &Path,
) -> Option<PathBuf> {
    if managed_node.is_some_and(|dir| npm.starts_with(dir)) || global_writable() {
        None
    } else {
        Some(user_prefix.to_path_buf())
    }
}

fn writable(dir: &Path) -> bool {
    // The nearest existing folder decides: npm creates the rest.
    let Some(dir) = dir.ancestors().find(|d| d.is_dir()) else {
        return false;
    };
    let probe = dir.join(format!(".gentle-shell-write-test-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Whether `npm install -g` can write npm's global prefix without sudo.
fn global_prefix_writable(npm: &Path) -> bool {
    let Some(prefix) = output_of(npm, &["prefix", "-g"]).map(PathBuf::from) else {
        return false;
    };
    let dirs = if cfg!(windows) {
        vec![prefix.join("node_modules"), prefix]
    } else {
        vec![prefix.join("lib").join("node_modules"), prefix.join("bin")]
    };
    dirs.iter().all(|d| writable(d))
}

/// The prefix a global npm install should use (see `choose_prefix`).
pub fn install_prefix(npm: &Path) -> Option<PathBuf> {
    let toolchain = toolchain_dir()?;
    choose_prefix(
        npm,
        Some(&toolchain.join("node")),
        || global_prefix_writable(npm),
        &toolchain.join("npm-global"),
    )
}

/// Install with npm or upgrade the chosen launcher, but never put a second
/// copy behind a broken self-contained or managed launcher.
pub fn install_gentle_shell(log: &Log, words: &Words) -> Result<(), String> {
    install_found(launcher().ok(), log, words)
}

fn installation_action(
    found: Option<&Launcher>,
    words: &Words,
) -> Result<gentle_core::setup::InstallAction, String> {
    let protected = found.is_some_and(|launcher| {
        launcher.version.is_none() && launcher.spec.requires_installer_repair()
    });
    let stderr = found
        .filter(|_| protected)
        .and_then(|launcher| pi_rpc::version_stderr(&launcher.spec));
    gentle_core::setup::install_action(
        found.map(|launcher| gentle_core::setup::Launcher {
            path: &launcher.spec.launcher,
            can_upgrade: launcher.version.as_ref().map(|version| {
                parse_version(&version.gentle_shell).is_some_and(|v| v >= UPGRADE_SINCE)
            }),
            protected,
            stderr: stderr.as_deref(),
        }),
        &|key| words.text(key),
    )
}

/// How Gentle Shell is installed or brought up to date.
#[derive(Debug, PartialEq)]
enum Route {
    /// `gentle-shell upgrade`, along the launcher's own channel.
    Upgrade,
    /// Gentle Shell's own installer: a new install on Windows.
    Installer,
    /// `npm install -g gentle-pi`.
    Npm,
}

fn route(action: gentle_core::setup::InstallAction, found: bool, windows: bool) -> Route {
    match action {
        gentle_core::setup::InstallAction::Upgrade => Route::Upgrade,
        gentle_core::setup::InstallAction::Npm if windows && !found => Route::Installer,
        gentle_core::setup::InstallAction::Npm => Route::Npm,
    }
}

fn install_found(found: Option<Launcher>, log: &Log, words: &Words) -> Result<(), String> {
    let action = installation_action(found.as_ref(), words)?;
    match (
        route(action, found.is_some(), cfg!(windows)),
        found.as_ref(),
    ) {
        (Route::Upgrade, Some(launcher)) => {
            return upgrade_gentle_shell(&launcher.spec, log, words);
        }
        (Route::Upgrade, None) => unreachable!("an upgrade requires a resolved launcher"),
        (Route::Installer, _) => return install_with_installer(log, words),
        (Route::Npm, _) => {}
    }
    if cfg!(windows) {
        let go = pi_rpc::find_program("go")
            .and_then(|go| output_of(&go, &["version"]))
            .and_then(|out| go_version(&out));
        if go.is_none_or(|v: Version| v < MIN_GO) {
            return Err(format!(
                "{} {} {}",
                words.shell_needs_go_prefix,
                show_version(MIN_GO),
                words.shell_needs_go_suffix
            ));
        }
    }
    let npm = pi_rpc::find_program("npm").ok_or_else(|| words.shell_no_npm.clone())?;
    let mut command = pi_rpc::command(&npm);
    command.args([
        "install",
        "-g",
        "gentle-pi",
        "--allow-scripts=gentle-pi",
        "--foreground-scripts",
    ]);
    if let Some(prefix) = install_prefix(&npm) {
        log(format!(
            "{} {} {}",
            words.shell_admin_prefix,
            prefix.display(),
            words.shell_admin_suffix
        ));
        std::fs::create_dir_all(prefix_bin(&prefix, cfg!(windows)))
            .map_err(|e| format!("{} {}: {e}", words.error_create, prefix.display()))?;
        command.arg("--prefix").arg(&prefix);
    }
    log(words.shell_npm_installing.clone());
    run_logged(command, "npm install -g gentle-pi", log, words)?;
    refresh_paths();
    let spec = pi_rpc::resolve_backend(&user_home())
        .map_err(|_| words.shell_installed_off_path.clone())?;
    log(format!("{} {}.", words.shell_at, spec.launcher.display()));
    Ok(())
}

/// Gentle Shell's own installer, for a Windows computer with no Gentle
/// Shell yet: it brings its own Node.js, pnpm and Go into
/// `%LOCALAPPDATA%\gentle-shell` and runs `gentle-shell setup`, so neither
/// npm nor Go is needed here. It asks for the user's OK in the browser.
fn install_with_installer(log: &Log, words: &Words) -> Result<(), String> {
    let (staging, bootstrap) = super::fetch::shell_installer(log, words)?;
    run_installer(&bootstrap, log, words)?;
    drop(staging);
    refresh_paths();
    let spec = pi_rpc::resolve_backend(&user_home())
        .map_err(|_| words.shell_installer_not_found.clone())?;
    log(format!("{} {}.", words.shell_at, spec.launcher.display()));
    Ok(())
}

/// CMD's switch that stops it from running programs found in the current
/// folder. Gentle Shell's bootstrap models CMD's search itself and refuses
/// to run while it is set; a shell the app was started from may set it.
const CWD_SEARCH: &str = "NoDefaultCurrentDirectoryInExePath";

/// The bootstrap's command: the merged PATH, stdin closed, its output
/// piped, and none of CMD's own search switch.
fn installer_command(bootstrap: &Path) -> std::process::Command {
    let mut command = pi_rpc::command(bootstrap);
    // CMD looks for programs in the current folder first once that switch
    // is gone: start where a double-click on `Install Gentle Shell.cmd`
    // does: the verified installer's own folder, three levels above
    // `installer/scripts/bootstrap.cmd`, not the profile folder
    // `pi_rpc::command` picks.
    if let Some(folder) = installer_folder(bootstrap) {
        command.current_dir(folder);
    }
    command
        .env("PATH", pi_rpc::child_path())
        .env_remove(CWD_SEARCH)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// The folder holding `Install Gentle Shell.cmd`, for its bootstrap.
fn installer_folder(bootstrap: &Path) -> Option<&Path> {
    bootstrap.ancestors().nth(3)
}

/// Run the installer's bootstrap until its wizard is done, with its output
/// in the log. The wizard waits for the user as long as it takes. The step
/// ends when the bootstrap exits, not when its output closes: a process it
/// started (Gentle Shell's own) may keep that open for longer.
fn run_installer(bootstrap: &Path, log: &Log, words: &Words) -> Result<(), String> {
    const WHAT: &str = "Gentle Shell installer";
    const POLL: Duration = Duration::from_millis(100);
    /// After the exit, the output still in flight: until it is quiet this
    /// long, and never longer than `DRAIN_AT_MOST` in all.
    const QUIET: Duration = Duration::from_millis(300);
    const DRAIN_AT_MOST: Duration = Duration::from_secs(3);
    log(words.shell_installer_opening.clone());
    let mut child = installer_command(bootstrap)
        .spawn()
        .map_err(|e| format!("{} {WHAT}: {e}", words.error_start))?;
    let didnt_finish = |e: std::io::Error| format!("{WHAT} {} {e}", words.error_didnt_finish);
    // Detached readers: one blocked on a pipe a descendant still holds must
    // not hold this step.
    let (sender, lines) = mpsc::channel::<String>();
    if let Some(out) = child.stdout.take() {
        let sender = sender.clone();
        std::thread::spawn(move || send_lines(out, &sender));
    }
    if let Some(err) = child.stderr.take() {
        std::thread::spawn(move || send_lines(err, &sender));
    }
    let status = loop {
        if let Some(status) = child.try_wait().map_err(didnt_finish)? {
            break status;
        }
        match lines.recv_timeout(POLL) {
            Ok(line) => log(line),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break child.wait().map_err(didnt_finish)?,
        }
    };
    let drain_until = Instant::now() + DRAIN_AT_MOST;
    while Instant::now() < drain_until
        && let Ok(line) = lines.recv_timeout(QUIET)
    {
        log(line);
    }
    if status.success() {
        Ok(())
    } else {
        Err(match status.code() {
            Some(code) => format!("{WHAT} {} {code}).", words.error_failed_exit),
            None => format!("{WHAT} {}", words.error_was_stopped),
        })
    }
}

/// Every line of `stream`, cleaned as `run_logged` cleans it, sent until
/// the stream closes.
fn send_lines(stream: impl Read, lines: &mpsc::Sender<String>) {
    super::probe::pump(stream, &|line| {
        let _ = lines.send(line);
    });
}

/// `gentle-shell upgrade` along the launcher's own channel, then the same
/// check again against the launcher the app resolves now.
fn upgrade_gentle_shell(spec: &pi_rpc::LaunchSpec, log: &Log, words: &Words) -> Result<(), String> {
    log(format!(
        "{} {} {}",
        words.shell_upgrading_prefix,
        spec.launcher.display(),
        words.shell_upgrading_suffix
    ));
    run_logged(
        spec.launcher_command(["upgrade"]),
        "gentle-shell upgrade",
        log,
        words,
    )?;
    refresh_paths();
    match check_gentle_shell(&launcher(), words) {
        (Status::Ok(found), _) => {
            log(format!("{} {found}.", words.shell_now_running));
            Ok(())
        }
        (Status::Missing(why) | Status::Outdated(why) | Status::Failed(why), _) => {
            Err(format!("{} {why}", words.shell_upgrade_failed))
        }
    }
}

// ── Setup marker ───────────────────────────────────────────────────────────

/// How `~/.gentle-shell/config.json` `provisioned[<home>]` compares with the
/// installed gentle-pi (launcher `needsProvisioning`).
#[derive(Debug, Clone, PartialEq)]
pub enum Marker {
    Match { at: String },
    Missing,
    StalePin { recorded: String },
    StaleGentlePi { recorded: Option<String> },
}

/// `pin` is `None` when it can't be read; then only gentle-pi is compared.
pub fn marker_state(config: &Value, home_key: &str, pin: Option<&str>, gentle_pi: &str) -> Marker {
    let entry = &config["provisioned"][home_key];
    let (Some(gentle_ai), Some(at)) = (entry["gentleAi"].as_str(), entry["at"].as_str()) else {
        return Marker::Missing;
    };
    if pin.is_some_and(|pin| pin != gentle_ai) {
        return Marker::StalePin {
            recorded: gentle_ai.to_string(),
        };
    }
    match entry["gentlePi"].as_str() {
        Some(v) if v == gentle_pi => Marker::Match { at: at.to_string() },
        recorded => Marker::StaleGentlePi {
            recorded: recorded.map(str::to_string),
        },
    }
}

/// `export const INSTALLER_VERSION = "4.3.1";` → `4.3.1`.
pub fn installer_pin(source: &str) -> Option<String> {
    let re = regex::Regex::new(r#"INSTALLER_VERSION\s*=\s*["']([^"']+)["']"#).ok()?;
    Some(re.captures(source)?[1].to_string())
}

/// The gentle-ai pin of the installed gentle-pi (launcher `resolveSetupGentleAiPin`).
fn gentle_ai_pin(root: Option<&Path>) -> Option<String> {
    if let Ok(pin) = std::env::var("GENTLE_SHELL_GENTLE_AI_PIN")
        && !pin.is_empty()
    {
        return Some(pin);
    }
    let root = root?;
    if let Ok(source) =
        std::fs::read_to_string(root.join("scripts").join("gentle-ai-installer.mjs"))
        && let Some(pin) = installer_pin(&source)
    {
        return Some(pin);
    }
    std::fs::read_dir(root.join(".gentle-ai"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_prefix('v')
                .map(str::to_string)
        })
        .max_by_key(|v| parse_version(v))
}

/// Node's `realpath` of the home (no `\\?\` prefix on Windows).
fn home_key(dir: &Path) -> String {
    dunce::canonicalize(dir)
        .unwrap_or_else(|_| dunce::simplified(dir).to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// `settings.json` `packages` lists `name` (string or `{source}` entries).
pub fn lists_package(agent: &Path, name: &str) -> bool {
    read_json(&agent.join("settings.json")).is_some_and(|settings| settings_list(&settings, name))
}

/// Whether a `settings.json` value's `packages` lists `name`.
pub fn settings_list(settings: &Value, name: &str) -> bool {
    settings["packages"].as_array().is_some_and(|packages| {
        packages
            .iter()
            .filter_map(|p| p.as_str().or(p["source"].as_str()))
            .any(|source| crate::features::settings::npm_name(source) == Some(name))
    })
}

pub fn check_setup(launcher: &Result<Launcher, String>, words: &Words) -> (Status, Fix) {
    let Some((launcher, version)) = launcher
        .as_ref()
        .ok()
        .and_then(|l| Some((l, l.version.as_ref()?)))
    else {
        return (Status::Missing(words.setup_needs_shell.clone()), Fix::Auto);
    };
    let home = version
        .home_dir
        .clone()
        .unwrap_or_else(|| pi_rpc::resolve_homes().agent);
    // `--link` homes are the user's own Pi home: setup runs but records nothing.
    if version.home_mode.as_deref() == Some("link") {
        return if lists_package(&home, "gentle-engram") {
            (
                Status::Ok(format!("{} {}", words.setup_linked, home.display())),
                Fix::None,
            )
        } else {
            (
                Status::Missing(format!("{} {}", home.display(), words.setup_isnt_set_up)),
                Fix::Auto,
            )
        };
    }
    let config = read_json(&pi_rpc::launcher_config_path()).unwrap_or(Value::Null);
    let root = pi_rpc::gentle_pi_root(&launcher.spec);
    let pin = gentle_ai_pin(root.as_deref());
    match marker_state(
        &config,
        &home_key(&home),
        pin.as_deref(),
        &version.gentle_shell,
    ) {
        Marker::Match { at } => (
            Status::Ok(format!(
                "Gentle AI {} {} {}",
                pin.as_deref().unwrap_or(&words.setup_companion),
                words.setup_set_up_at,
                at.get(..10).unwrap_or(&at)
            )),
            Fix::None,
        ),
        Marker::Missing => (Status::Missing(words.setup_not_yet.clone()), Fix::Auto),
        Marker::StalePin { recorded } => (
            Status::Outdated(format!(
                "{} {recorded}{} {}",
                words.setup_stale_pin,
                words.setup_now_pins,
                pin.unwrap_or_default()
            )),
            Fix::Auto,
        ),
        Marker::StaleGentlePi { recorded } => (
            Status::Outdated(format!(
                "{} {}; {} {}",
                words.setup_stale_gentle_pi,
                recorded.as_deref().unwrap_or(&words.setup_older_version),
                version.gentle_shell,
                words.setup_is_installed
            )),
            Fix::Auto,
        ),
    }
}

/// `gentle-shell setup` (non-interactive: stdin is closed); done once the
/// launcher recorded it.
pub fn run_setup(log: &Log, words: &Words) -> Result<(), String> {
    let spec = pi_rpc::resolve_backend(&user_home()).map_err(|e| format!("{e:#}"))?;
    log(words.setup_running.clone());
    run_logged(
        spec.launcher_command(["setup"]),
        "gentle-shell setup",
        log,
        words,
    )?;
    refresh_paths();
    match check_setup(&launcher(), words) {
        (Status::Ok(_), _) => Ok(()),
        (Status::Missing(why) | Status::Outdated(why) | Status::Failed(why), _) => {
            Err(format!("{} {why}", words.setup_not_recorded))
        }
    }
}

// ── Claude bridge ──────────────────────────────────────────────────────────

pub const BRIDGE: &str = "pi-claude-bridge";

/// The bridge's version when it is listed and installed in the home;
/// `Some(None)` when listed but its package is missing.
pub fn bridge_version(agent: &Path) -> Option<Option<String>> {
    if !lists_package(agent, BRIDGE) {
        return None;
    }
    let package = agent
        .join("npm")
        .join("node_modules")
        .join(BRIDGE)
        .join("package.json");
    Some(read_json(&package).map(|p| p["version"].as_str().unwrap_or("?").to_string()))
}

/// `claude auth status` → signed in?; `None` when Claude Code isn't installed
/// or doesn't answer.
pub fn claude_signed_in(claude: &Path) -> Option<bool> {
    // With Claude Code as the engine, the sign-in of the default profile,
    // the one the first-run screen sets up.
    let env = crate::features::claude_profile::default_env();
    let (_, out) = super::probe::capture_with(claude, &["auth", "status"], &env)?;
    let value: Value = serde_json::from_str(out.trim()).ok()?;
    Some(value["loggedIn"] == true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A missing Gentle Shell on Windows comes from its own installer; an
    /// existing one there, and any install elsewhere, keep npm or upgrade.
    #[test]
    fn a_new_install_on_windows_runs_gentle_shell_s_installer() {
        use gentle_core::setup::InstallAction::{Npm, Upgrade};
        assert_eq!(route(Npm, false, true), Route::Installer);
        assert_eq!(route(Npm, true, true), Route::Npm);
        assert_eq!(route(Npm, false, false), Route::Npm);
        assert_eq!(route(Upgrade, true, true), Route::Upgrade);
        assert_eq!(route(Upgrade, true, false), Route::Upgrade);
    }

    /// The installer's bootstrap runs with its output in the log, and its
    /// exit code decides.
    #[cfg(windows)]
    #[test]
    fn the_installer_s_output_is_logged_and_its_exit_code_decides() {
        let dir = std::env::temp_dir().join(format!("gs-installer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let words = Words::english();
        for (code, ok) in [(0, true), (1, false)] {
            let script = dir.join(format!("bootstrap {code}.cmd"));
            std::fs::write(
                &script,
                format!(
                    "@echo off\r\necho wizard at http://127.0.0.1/session\r\nexit /b {code}\r\n"
                ),
            )
            .unwrap();
            let lines = std::sync::Mutex::new(Vec::new());
            let log = |line: String| lines.lock().unwrap().push(line);
            let result = run_installer(&script, &log, &words);
            assert_eq!(result.is_ok(), ok, "{result:?}");
            let lines = lines.into_inner().unwrap();
            assert_eq!(lines.first(), Some(&words.shell_installer_opening));
            assert!(
                lines
                    .iter()
                    .any(|l| l.contains("wizard at http://127.0.0.1/session")),
                "{lines:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The bootstrap runs without CMD's cwd-search switch, which makes it
    /// refuse to start, in its own folder, and with the merged PATH.
    #[test]
    fn the_installer_runs_without_cmd_s_cwd_search_switch() {
        let folder = std::env::temp_dir().join("Gentle Shell Installer");
        let bootstrap = folder
            .join("installer")
            .join("scripts")
            .join("bootstrap.cmd");
        let command = installer_command(&bootstrap);
        assert_eq!(command.get_current_dir(), Some(folder.as_path()));
        let envs: Vec<_> = command.get_envs().collect();
        assert!(
            envs.iter()
                .any(|(key, value)| *key == std::ffi::OsStr::new(CWD_SEARCH) && value.is_none()),
            "{envs:?}"
        );
        assert!(
            envs.iter()
                .any(|(key, value)| *key == std::ffi::OsStr::new("PATH") && value.is_some()),
            "{envs:?}"
        );
    }

    /// The installer step ends when the bootstrap exits, even while a
    /// process it started still holds its output open.
    #[cfg(windows)]
    #[test]
    fn the_installer_step_ends_when_the_bootstrap_exits() {
        let dir = std::env::temp_dir().join(format!("gs-installer-exit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("boot strap.cmd");
        std::fs::write(
            &script,
            "@echo off\r\necho wizard is done\r\nstart /b \"\" ping -n 8 127.0.0.1 >nul\r\nexit /b 0\r\n",
        )
        .unwrap();
        let words = Words::english();
        let lines = std::sync::Mutex::new(Vec::new());
        let log = |line: String| lines.lock().unwrap().push(line);
        let started = std::time::Instant::now();
        let result = run_installer(&script, &log, &words);
        let took = started.elapsed();
        assert_eq!(result, Ok(()));
        assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
        let lines = lines.into_inner().unwrap();
        assert_eq!(lines.first(), Some(&words.shell_installer_opening));
        assert!(
            lines.iter().any(|l| l.contains("wizard is done")),
            "{lines:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct BrokenLauncher {
        dir: PathBuf,
        path: PathBuf,
    }

    impl BrokenLauncher {
        fn new() -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir()
                .join(format!("gs-failed-launcher-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(if cfg!(windows) {
                "gentle-shell.cmd"
            } else {
                "gentle-shell"
            });
            let script = if cfg!(windows) {
                "@echo off\r\nrem gentle-shell bundled launcher (generated; do not edit)\r\necho gentle-shell: no active Gentle Shell version; run the Gentle Shell installer again. 1>&2\r\nexit /b 1\r\n"
            } else {
                "#!/bin/sh\n# gentle-shell bundled launcher (generated; do not edit)\necho 'gentle-shell: no active Gentle Shell version; run the Gentle Shell installer again.' >&2\nexit 1\n"
            };
            std::fs::write(&path, script).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Self { dir, path }
        }

        fn launcher(&self) -> Launcher {
            Launcher {
                spec: pi_rpc::LaunchSpec {
                    program: self.path.clone(),
                    args: Vec::new(),
                    cwd: self.dir.clone(),
                    env: Vec::new(),
                    launcher: self.path.clone(),
                    bundled: None,
                },
                version: None,
            }
        }
    }

    impl Drop for BrokenLauncher {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn failed_launcher_status_shows_the_real_error() {
        let broken = BrokenLauncher::new();
        assert_eq!(
            check_gentle_shell(&Ok(broken.launcher()), &Words::english()),
            (
                Status::Failed(format!(
                    "gentle-shell: no active Gentle Shell version; run the Gentle Shell installer again. ({})",
                    broken.path.display()
                )),
                Fix::Auto
            )
        );
    }

    #[test]
    fn retry_of_a_broken_bundled_launcher_refuses_npm_and_preserves_profiles() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let broken = BrokenLauncher::new();
        let profiles = broken.dir.join("profiles.json");
        std::fs::write(&profiles, "existing profiles").unwrap();
        let log_count = AtomicUsize::new(0);
        let log = |_: String| {
            log_count.fetch_add(1, Ordering::Relaxed);
        };
        assert_eq!(
            install_found(Some(broken.launcher()), &log, &Words::english()),
            Err(format!(
                "gentle-shell: no active Gentle Shell version; run the Gentle Shell installer again. ({})\nNo second gentle-pi copy was installed.",
                broken.path.display()
            ))
        );
        assert_eq!(log_count.load(Ordering::Relaxed), 0);
        assert_eq!(std::fs::read(&profiles).unwrap(), b"existing profiles");
    }

    #[test]
    fn working_launcher_keeps_its_existing_status() {
        let spec = pi_rpc::LaunchSpec {
            program: PathBuf::from("nonexistent-gentle-shell"),
            args: Vec::new(),
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher: PathBuf::from("nonexistent-gentle-shell"),
            bundled: None,
        };
        let version = parse_launcher_version("gentle-shell 4.8.0\npi 1.5.2\n").unwrap();
        assert_eq!(
            check_gentle_shell(
                &Ok(Launcher {
                    spec,
                    version: Some(version)
                }),
                &Words::english()
            ),
            (
                Status::Ok("gentle-shell 4.8.0 · pi 1.5.2".into()),
                Fix::None
            )
        );
    }

    #[test]
    fn installation_keeps_npm_fallback_and_upgrade_threshold() {
        use gentle_core::setup::InstallAction;
        let words = Words::english();

        assert_eq!(installation_action(None, &words), Ok(InstallAction::Npm));
        let broken = BrokenLauncher::new();
        let path = broken.dir.join("npm.cmd");
        std::fs::write(&path, "@node gentle-shell.mjs %*\r\n").unwrap();
        let mut launcher = Launcher {
            spec: pi_rpc::LaunchSpec {
                program: path.clone(),
                args: Vec::new(),
                cwd: std::env::temp_dir(),
                env: Vec::new(),
                launcher: path,
                bundled: None,
            },
            version: None,
        };
        assert_eq!(
            installation_action(Some(&launcher), &words),
            Ok(InstallAction::Npm)
        );
        for (version, expected) in [
            ("4.0.9", InstallAction::Npm),
            ("dev", InstallAction::Npm),
            ("4.1.0", InstallAction::Upgrade),
            ("4.8.0", InstallAction::Upgrade),
        ] {
            launcher.version = parse_launcher_version(&format!("gentle-shell {version}\n"));
            assert_eq!(
                installation_action(Some(&launcher), &words),
                Ok(expected),
                "{version}"
            );
        }
    }

    #[test]
    fn reads_launcher_versions() {
        let v = parse_launcher_version(
            "gentle-shell 4.6.0\npi 1.5.0\nhome isolated /Users/me/.gentle-shell/agent\n",
        )
        .unwrap();
        assert_eq!(v.gentle_shell, "4.6.0");
        assert_eq!(v.pi.as_deref(), Some("1.5.0"));
        assert_eq!(v.home_mode.as_deref(), Some("isolated"));
        assert_eq!(
            v.home_dir,
            Some(PathBuf::from("/Users/me/.gentle-shell/agent"))
        );
        let none = parse_launcher_version("gentle-shell 4.6.0\npi not found\n").unwrap();
        assert_eq!(none.pi, None);
        assert_eq!(parse_launcher_version(""), None);
    }

    #[test]
    fn flags_a_gentle_shell_without_gentle_desktop() {
        let words = Words::english();
        let status = |text: &str| launcher_status(&parse_launcher_version(text).unwrap(), &words);
        // Issue #62: a main build from before Gentle Desktop chats, but
        // every tab warns; the setup screen must say so too.
        assert_eq!(
            status("gentle-shell 4.7.0-main.ce3ae68fd64e\npi 1.5.2\n"),
            (
                Status::Outdated(
                    "gentle-shell 4.7.0-main.ce3ae68fd64e — needs 4.8.0 or newer for Gentle Desktop"
                        .into()
                ),
                Fix::Auto
            )
        );
        for ready in ["4.8.0", "4.8.0-main.3dc902975591", "4.10.2"] {
            assert!(
                matches!(
                    status(&format!("gentle-shell {ready}\npi 1.5.2\n")),
                    (Status::Ok(_), Fix::None)
                ),
                "{ready}"
            );
        }
        // A version that doesn't parse is not called outdated; Pi still is.
        assert!(matches!(
            status("gentle-shell dev\npi 1.5.2\n"),
            (Status::Ok(_), _)
        ));
        assert!(matches!(
            status("gentle-shell 4.8.0\npi 1.1.0\n"),
            (Status::Outdated(why), _) if why.starts_with("pi 1.1.0")
        ));
    }

    #[test]
    fn matches_the_provisioned_marker() {
        let config = json!({"provisioned": {"/h": {"gentleAi": "4.3.1", "gentlePi": "4.6.0", "at": "2026-11-06T17:08:31.806Z"}}});
        assert_eq!(
            marker_state(&config, "/h", Some("4.3.1"), "4.6.0"),
            Marker::Match {
                at: "2026-11-06T17:08:31.806Z".into()
            }
        );
        assert_eq!(
            marker_state(&config, "/h", Some("4.3.1"), "4.7.0"),
            Marker::StaleGentlePi {
                recorded: Some("4.6.0".into())
            }
        );
        assert_eq!(
            marker_state(&config, "/h", Some("4.4.0"), "4.6.0"),
            Marker::StalePin {
                recorded: "4.3.1".into()
            }
        );
        assert_eq!(
            marker_state(&config, "/other", Some("4.3.1"), "4.6.0"),
            Marker::Missing
        );
        assert_eq!(
            marker_state(&Value::Null, "/h", Some("4.3.1"), "4.6.0"),
            Marker::Missing
        );
        let old = json!({"provisioned": {"/h": {"gentleAi": "4.3.1", "at": "x"}}});
        assert_eq!(
            marker_state(&old, "/h", Some("4.3.1"), "4.6.0"),
            Marker::StaleGentlePi { recorded: None }
        );
        assert!(matches!(
            marker_state(&config, "/h", None, "4.6.0"),
            Marker::Match { .. }
        ));
    }

    #[test]
    fn reads_the_installer_pin() {
        assert_eq!(
            installer_pin("// x\nexport const INSTALLER_VERSION = \"4.3.1\";\n").as_deref(),
            Some("4.3.1")
        );
        assert_eq!(installer_pin("const OTHER = '1';"), None);
    }

    #[test]
    fn decides_the_npm_prefix() {
        let user = Path::new("/data/toolchain/npm-global");
        let managed = Path::new("/data/toolchain/node");
        // The managed Node's own prefix is always used, without probing.
        assert_eq!(
            choose_prefix(
                &managed.join("bin/npm"),
                Some(managed),
                || panic!("not probed"),
                user
            ),
            None
        );
        assert_eq!(
            choose_prefix(
                Path::new("/opt/homebrew/bin/npm"),
                Some(managed),
                || true,
                user
            ),
            None
        );
        assert_eq!(
            choose_prefix(Path::new("/usr/bin/npm"), Some(managed), || false, user),
            Some(user.to_path_buf())
        );
    }
}
