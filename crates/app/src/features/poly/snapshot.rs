//! What Poly is told about this installation: versions, where the agents
//! run, Gentle Shell's install and the Claude profile's setup. Everything
//! here only reads, and only these files: a Claude profile's
//! `settings.json` and `CLAUDE.md`, the names in its `backups` folder, and
//! Gentle Shell's `current` file and `versions` folder. Credentials
//! (`.credentials.json`, `auth.json`) are never opened, an `env` value is
//! shown only for the paths Gentle Shell's verifier runs (every other value
//! is hidden, as it may hold a key), and a hook's command only as its
//! program and subcommands ([`hook_summary`]): its flags, URLs and values
//! may carry a token.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// `env` variables whose value is a path to a file Gentle Shell ships, safe
/// to show and what a broken setup most often gets wrong.
const SHOWN_ENV: [&str; 2] = [
    "GENTLE_PI_VERIFIER_PREPARER",
    "GENTLE_PI_VERIFIER_PROBE_RUNNER",
];

/// The newest kit backups listed.
const BACKUPS_SHOWN: usize = 3;

/// The installation, as Poly reads it.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub app_version: String,
    pub os: String,
    pub backend: String,
    pub new_tab_engine: String,
    /// The engine Poly answers with, and the Claude profile when it is
    /// Claude Code.
    pub answering: String,
    /// The Claude profile's folder (its `CLAUDE_CONFIG_DIR`), if any.
    pub claude_dir: Option<PathBuf>,
    /// Gentle Shell's self-contained install folder, if it has one.
    pub gentle_prefix: Option<PathBuf>,
    /// `gentle-shell` commands found on the PATH, in order.
    pub gentle_on_path: Vec<PathBuf>,
    /// `claude`, as the app runs it.
    pub claude_program: Option<PathBuf>,
}

/// The snapshot Poly is given, as Markdown.
pub fn render(facts: &Facts) -> String {
    let mut out = vec![
        format!("- Polymate {} on {}", facts.app_version, facts.os),
        format!("- Agents run: {}", facts.backend),
        format!("- New tabs open on: {}", facts.new_tab_engine),
        format!("- Poly answers with: {}", facts.answering),
        format!(
            "- Claude Code: {}",
            facts
                .claude_program
                .as_ref()
                .map_or("not found".to_string(), |p| p.display().to_string())
        ),
    ];
    out.push(gentle_install(facts.gentle_prefix.as_deref()));
    if facts.gentle_on_path.is_empty() {
        out.push("- `gentle-shell` on the PATH: none".into());
    } else {
        out.push(format!(
            "- `gentle-shell` on the PATH, first one runs: {}",
            facts
                .gentle_on_path
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    if let Some(dir) = &facts.claude_dir {
        out.push(format!("\nClaude profile folder: {}", dir.display()));
        out.push(profile(dir));
    }
    out.join("\n")
}

/// Gentle Shell's self-contained install: the active version and the
/// installed ones.
fn gentle_install(prefix: Option<&Path>) -> String {
    let Some(prefix) = prefix else {
        return "- Gentle Shell (self-contained install): not found".into();
    };
    let current = std::fs::read_to_string(prefix.join("current"))
        .ok()
        .map(|text| text.trim().to_string())
        .or_else(|| {
            // Elsewhere `current` is a link to the active version's folder.
            std::fs::read_link(prefix.join("current"))
                .ok()
                .and_then(|target| target.file_name().map(|n| n.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| "unknown".into());
    let mut versions: Vec<String> = std::fs::read_dir(prefix.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    versions.sort();
    format!(
        "- Gentle Shell at {}: active {current}; installed {} (`gentle-shell upgrade --rollback` with this install's own launcher, {}, goes back to the other one)",
        prefix.display(),
        if versions.is_empty() {
            "none".to_string()
        } else {
            versions.join(", ")
        },
        prefix.join("bin").join(launcher_name()).display()
    )
}

fn launcher_name() -> &'static str {
    if cfg!(windows) {
        "gentle-shell.cmd"
    } else {
        "gentle-shell"
    }
}

/// The profile's settings, rules file and kit backups, values hidden.
fn profile(dir: &Path) -> String {
    let mut out = Vec::new();
    match std::fs::read_to_string(dir.join("settings.json")) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(settings) => out.extend(settings_lines(&settings)),
            Err(error) => out.push(format!("- settings.json is not valid JSON: {error}")),
        },
        Err(_) => out.push("- settings.json: none".into()),
    }
    out.push(match std::fs::read_to_string(dir.join("CLAUDE.md")) {
        Ok(text) => claude_md_line(&text),
        Err(_) => "- CLAUDE.md: none".into(),
    });
    out.push(backups_line(&dir.join("backups")));
    out.join("\n")
}

/// `settings.json`, summed up: hooks with their programs and scripts
/// ([`hook_summary`]), `env` names
/// (values hidden but for [`SHOWN_ENV`]), permissions mode, output style,
/// model and plugins.
fn settings_lines(settings: &Value) -> Vec<String> {
    let mut out = Vec::new();
    match settings["hooks"].as_object() {
        Some(hooks) if !hooks.is_empty() => {
            for (event, groups) in hooks {
                let commands: Vec<String> = groups
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|group| group["hooks"].as_array().cloned().unwrap_or_default())
                    .filter_map(|hook| hook["command"].as_str().map(hook_summary))
                    .collect();
                out.push(format!("- hook {event}: {}", commands.join(" | ")));
            }
        }
        _ => out.push("- hooks: none".into()),
    }
    if let Some(env) = settings["env"].as_object() {
        let names: Vec<String> = env
            .iter()
            .map(|(name, value)| match value.as_str() {
                Some(path) if SHOWN_ENV.contains(&name.as_str()) => {
                    let there = if Path::new(path).is_file() {
                        "exists"
                    } else {
                        "MISSING"
                    };
                    format!("{name}={path} ({there})")
                }
                _ => format!("{name}=<hidden>"),
            })
            .collect();
        out.push(format!("- env: {}", names.join(", ")));
    }
    for (label, value) in [
        (
            "permissions.defaultMode",
            &settings["permissions"]["defaultMode"],
        ),
        ("outputStyle", &settings["outputStyle"]),
        ("model", &settings["model"]),
    ] {
        if let Some(value) = value.as_str() {
            out.push(format!("- {label}: {value}"));
        }
    }
    if let Some(plugins) = settings["enabledPlugins"].as_object() {
        let on: Vec<&str> = plugins
            .iter()
            .filter(|(_, enabled)| enabled.as_bool() == Some(true))
            .map(|(id, _)| id.as_str())
            .collect();
        out.push(format!(
            "- plugins on: {}",
            if on.is_empty() {
                "none".to_string()
            } else {
                on.join(", ")
            }
        ));
    }
    out
}

/// A hook's command as Poly is shown it: the program, and the script it
/// runs when one follows, each as its file name; nothing else, as any other
/// word may carry a secret (a flag's value, a URL with or without its
/// scheme, a topic, a token). The script is the first word that is a rooted
/// local path (`/`, `~`, `.`, `$`, `%` or a drive letter). ` …` says
/// something was left out; a program whose name is not plain shows as
/// `<hidden>`.
pub fn hook_summary(command: &str) -> String {
    const HIDDEN: &str = "<hidden>";
    let words = shell_words(command);
    let Some((first, rest)) = words.split_first() else {
        return String::new();
    };
    let mut shown = vec![program_name(first).unwrap_or(HIDDEN).to_string()];
    // The command's own words: a shell operator starts another command.
    let own = rest
        .iter()
        .position(|word| SHELL_OPERATORS.contains(&word.as_str()))
        .unwrap_or(rest.len());
    let script = rest[..own]
        .iter()
        .position(|word| rooted_path(word))
        .and_then(|at| Some((at, base_name(&rest[at]).filter(|n| plain_name(n))?)));
    if let Some((_, name)) = script {
        shown.push(name.to_string());
    }
    let mut out = shown.join(" ");
    if rest.len() > usize::from(script.is_some()) {
        out.push_str(" …");
    }
    out
}

/// Words that end one shell command and start another.
const SHELL_OPERATORS: [&str; 8] = ["&&", "||", ";", "|", ">", ">>", "<", "&"];

/// Extensions of the scripts a hook runs; a rooted path ending in another
/// (or none) is not shown.
const SCRIPT_EXTENSIONS: [&str; 13] = [
    "sh", "bash", "zsh", "js", "mjs", "cjs", "ts", "py", "ps1", "cmd", "bat", "rb", "pl",
];

/// The program's file name, unless the word is a URL, carries a value, or
/// names a host or credentials (`user:pass@host/x`, `git@host:repo`)
/// rather than a rooted local path.
fn program_name(word: &str) -> Option<&str> {
    let credentials = word.contains('@') || word.char_indices().any(|(i, c)| c == ':' && i != 1);
    (!word.contains("://") && !word.contains(['?', '=']) && (!credentials || rooted(word)))
        .then(|| base_name(word))
        .flatten()
        .filter(|name| plain_name(name))
}

/// The last part of a path (the word itself when it has no separator).
fn base_name(word: &str) -> Option<&str> {
    word.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
}

/// A script's local path: it starts at a root ([`rooted`]) and ends in one
/// of [`SCRIPT_EXTENSIONS`], so a variable holding a URL
/// (`$HOOK_URL/topic`) or a device (`/dev/null`) is not one. It has no
/// scheme, query, value or `@`, and a host name (`ntfy.sh/topic`,
/// `//host/x`) is not one either.
fn rooted_path(word: &str) -> bool {
    let script = base_name(word)
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(stem, extension)| {
            !stem.is_empty() && SCRIPT_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        });
    rooted(word)
        && script
        && word.contains(['/', '\\'])
        && !word.starts_with("//")
        && !word.contains("://")
        && !word.contains(['?', '=', '@'])
}

/// Whether `word` starts at a root: `/`, `~`, `.`, `$`, `%` or a drive
/// letter followed by a separator.
fn rooted(word: &str) -> bool {
    let bytes = word.as_bytes();
    let drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive || word.starts_with(['/', '~', '.', '$', '%'])
}

/// `command` split on whitespace outside quotes, each word with its
/// surrounding quotes removed.
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    for c in command.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                continue;
            }
            _ => {}
        }
        word.push(c);
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
        .into_iter()
        .map(|w| w.trim_matches(|c: char| "\"'`".contains(c)).to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// A program or file name: `^[A-Za-z0-9._+-]+$`.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// `CLAUDE.md`: its size and top headings, not its text.
fn claude_md_line(text: &str) -> String {
    let headings: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("# "))
        .map(str::trim)
        .take(8)
        .collect();
    format!(
        "- CLAUDE.md: {} lines; top headings: {}",
        text.lines().count(),
        if headings.is_empty() {
            "none".to_string()
        } else {
            headings.join(" · ")
        }
    )
}

/// The newest kit backups, each with its `CLAUDE.md`'s size when it kept
/// one (the kit backs up before each install).
fn backups_line(dir: &Path) -> String {
    let mut names: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .collect();
    if names.is_empty() {
        return "- kit backups: none".into();
    }
    names.sort_by(|a, b| b.0.cmp(&a.0));
    let shown: Vec<String> = names
        .iter()
        .take(BACKUPS_SHOWN)
        .map(|(name, path)| match find_file(path, "CLAUDE.md", 6) {
            Some(file) => {
                let lines = std::fs::read_to_string(file)
                    .map(|text| text.lines().count())
                    .unwrap_or(0);
                format!("{name} (CLAUDE.md {lines} lines)")
            }
            None => name.clone(),
        })
        .collect();
    format!("- kit backups, newest first: {}", shown.join(", "))
}

/// `name` under `dir`, at most `depth` folders down (a backup keeps the
/// files at their own paths).
fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let candidate = dir.join(name);
    if candidate.is_file() {
        return Some(candidate);
    }
    if depth == 0 {
        return None;
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .find_map(|entry| find_file(&entry.path(), name, depth - 1))
}

/// Every `gentle-shell` command on `path` (the PATH the app's children
/// get), in order.
pub fn on_path(path: &std::ffi::OsStr) -> Vec<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["gentle-shell.cmd", "gentle-shell.exe"]
    } else {
        &["gentle-shell"]
    };
    let mut found = Vec::new();
    for dir in std::env::split_paths(path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() && !found.contains(&candidate) {
                found.push(candidate);
            }
        }
    }
    found
}

/// The self-contained install holding `package`
/// (`<prefix>/versions/<v>/node_modules/gentle-pi`).
pub fn prefix_of(package: &Path) -> Option<PathBuf> {
    let versions = package.parent()?.parent()?.parent()?;
    (versions.file_name()? == "versions").then(|| versions.parent().map(Path::to_path_buf))?
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("poly-snapshot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Hooks and env names are listed; values are hidden but for the
    /// verifier's paths, which say whether the file is there.
    #[test]
    fn settings_show_hooks_and_hide_env_values() {
        let dir = temp("settings");
        let preparer = dir.join("prepare-verifier.mjs");
        std::fs::write(&preparer, "").unwrap();
        let settings = json!({
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "gentle-ai review stop-hook"}]}]},
            "env": {
                "GENTLE_PI_VERIFIER_PREPARER": preparer.to_string_lossy(),
                "GENTLE_PI_VERIFIER_PROBE_RUNNER": dir.join("gone.mjs").to_string_lossy(),
                "ANTHROPIC_API_KEY": "sk-secret",
            },
            "permissions": {"defaultMode": "bypassPermissions"},
            "enabledPlugins": {"a@m": true, "b@m": false},
        });
        let text = settings_lines(&settings).join("\n");
        assert!(text.contains("hook Stop: gentle-ai …"));
        assert!(text.contains("prepare-verifier.mjs (exists)"));
        assert!(text.contains("gone.mjs (MISSING)"));
        assert!(text.contains("ANTHROPIC_API_KEY=<hidden>"));
        assert!(!text.contains("sk-secret"), "a value is never shown");
        assert!(text.contains("permissions.defaultMode: bypassPermissions"));
        assert!(text.contains("plugins on: a@m"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a hook command may carry as a secret never reaches the model;
    /// the program and the script it runs still read.
    #[test]
    fn a_hook_command_shows_only_its_program_and_script() {
        for (command, secret) in [
            ("curl \"https://ntfy.sh/t?auth=SECRET1\"", "SECRET1"),
            (
                "curl -X POST https://hooks.slack.com/services/T0/B0/SECRET2",
                "SECRET2",
            ),
            ("$env:ANTHROPIC_API_KEY='sk-ant-SECRET3'; claude", "SECRET3"),
            ("curl -u admin:SECRET4 https://h", "SECRET4"),
            ("curl -H \"Authorization: Bearer SECRET5\"", "SECRET5"),
            ("notify --token SECRET6", "SECRET6"),
            (
                "notify eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.SECRET7",
                "SECRET7",
            ),
            (
                "notify 0123456789abcdef0123456789abcdef",
                "0123456789abcdef",
            ),
            ("https://h/hook/SECRET8 run", "SECRET8"),
            ("curl ntfy.sh/SECRET9 -d done", "SECRET9"),
            ("curl hooks.slack.com/services/T0/B0/SECRET10", "SECRET10"),
            ("ntfy publish k3j9x2m8q7w1z5r4t6y0", "k3j9x2m8q7w1z5r4t6y0"),
            ("echo hunter2", "hunter2"),
            ("tool --key=SECRET11 /opt/x/run.sh", "SECRET11"),
            ("curl -d done \"$NTFY_URL/SECRET12\"", "SECRET12"),
            ("curl %HOOK%/T0/B0/SECRET13", "SECRET13"),
            ("curl //ntfy.sh/SECRET14", "SECRET14"),
            ("user:pass@host/SECRET15 run", "SECRET15"),
            ("git@host:org/SECRET16 x", "SECRET16"),
            ("run ./SECRET17", "SECRET17"),
        ] {
            let shown = hook_summary(command);
            assert!(!shown.contains(secret), "{command} -> {shown}");
        }
        assert_eq!(hook_summary("curl -u admin:SECRET4 https://h"), "curl …");
        assert_eq!(hook_summary("gentle-ai review stop-hook"), "gentle-ai …");
        assert_eq!(
            hook_summary(r"C:\Users\a\bin\codegraph.cmd prompt-hook"),
            "codegraph.cmd …"
        );
        assert_eq!(
            hook_summary("/opt/homebrew/Cellar/node@20/bin/node ~/hooks/done.mjs"),
            "node done.mjs"
        );
        assert_eq!(
            hook_summary("tool --key=SECRET11 /opt/x/run.sh"),
            "tool run.sh …"
        );
        assert_eq!(hook_summary("curl -o /dev/null https://x"), "curl …");
        assert_eq!(hook_summary("cd /work && ./run.sh"), "cd …");
        assert_eq!(
            hook_summary(r"powershell -File %USERPROFILE%\hooks\stop.ps1"),
            "powershell stop.ps1 …"
        );
        assert_eq!(
            hook_summary(r"node C:\Users\a\x\prepare-verifier.mjs"),
            "node prepare-verifier.mjs"
        );
        assert_eq!(
            hook_summary(r#""C:\Program Files\nodejs\node.exe" /home/a/hook.mjs"#),
            "node.exe hook.mjs"
        );
    }

    /// The profile's credentials are never read, even when they sit next to
    /// what is.
    #[test]
    fn a_profile_snapshot_never_reads_credentials() {
        let dir = temp("profile");
        std::fs::write(
            dir.join(".credentials.json"),
            "{\"token\":\"oauth-secret\"}",
        )
        .unwrap();
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        std::fs::write(dir.join("CLAUDE.md"), "# Rules\nline\n# Agent Teams\n").unwrap();
        let kept = dir.join("backups").join("poly-20261210-012842").join("x");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("CLAUDE.md"), "a\nb\nc\n").unwrap();
        std::fs::create_dir_all(dir.join("backups").join("poly-20261209-162802")).unwrap();
        let text = profile(&dir);
        assert!(!text.contains("oauth-secret"));
        assert!(text.contains("- CLAUDE.md: 3 lines; top headings: Rules · Agent Teams"));
        assert!(text.contains(
            "kit backups, newest first: poly-20261210-012842 (CLAUDE.md 3 lines), poly-20261209-162802"
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gentle_shell_s_install_shows_its_active_and_installed_versions() {
        let prefix = temp("gentle");
        std::fs::create_dir_all(prefix.join("versions").join("5.2.1-1.6.0")).unwrap();
        std::fs::create_dir_all(prefix.join("versions").join("5.2.1-1.9.0")).unwrap();
        std::fs::write(prefix.join("current"), "5.2.1-1.6.0\n").unwrap();
        let line = gentle_install(Some(&prefix));
        assert!(line.contains("active 5.2.1-1.6.0; installed 5.2.1-1.6.0, 5.2.1-1.9.0"));
        assert_eq!(
            prefix_of(
                &prefix
                    .join("versions")
                    .join("5.2.1-1.6.0")
                    .join("node_modules")
                    .join("gentle-pi")
            ),
            Some(prefix.clone())
        );
        assert_eq!(
            prefix_of(Path::new("/usr/lib/node_modules/gentle-pi")),
            None
        );
        let _ = std::fs::remove_dir_all(&prefix);
    }

    #[test]
    fn every_gentle_shell_on_the_path_is_listed_in_order() {
        let (a, b) = (temp("path-a"), temp("path-b"));
        let name = if cfg!(windows) {
            "gentle-shell.cmd"
        } else {
            "gentle-shell"
        };
        std::fs::write(a.join(name), "").unwrap();
        std::fs::write(b.join(name), "").unwrap();
        let path = std::env::join_paths([&b, &a]).unwrap();
        assert_eq!(on_path(&path), [b.join(name), a.join(name)]);
        let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
    }
}
