//! What Poly is told about this installation: versions, where the agents
//! run, Gentle Shell's install and the Claude profile's setup. Everything
//! here only reads, and only these files: a Claude profile's
//! `settings.json` and `CLAUDE.md`, the names in its `backups` folder, and
//! Gentle Shell's `current` file and `versions` folder. Credentials
//! (`.credentials.json`, `auth.json`) are never opened, and an `env` value
//! is shown only for the paths Gentle Shell's verifier runs; every other
//! value is hidden, as it may hold a key.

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

/// `settings.json`, summed up: hooks with their commands, `env` names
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
                    .filter_map(|hook| hook["command"].as_str().map(redact))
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

/// A hook's command with what may be a secret hidden: the word after
/// `Bearer`/`Basic` or after a flag naming a token, key, secret or
/// password, the value of such a `NAME=value`, and any long word with
/// letters and digits that is not a path.
pub fn redact(command: &str) -> String {
    const HIDDEN: &str = "<hidden>";
    let secret_name = |name: &str| {
        let name = name.to_ascii_lowercase();
        [
            "token", "key", "secret", "password", "passwd", "auth", "bearer", "basic", "cookie",
        ]
        .iter()
        .any(|word| name.contains(word))
    };
    let looks_secret = |word: &str| {
        let core = word.trim_matches(|c: char| "\"'`,;".contains(c));
        core.len() >= 20
            && !core.contains(['/', '\\', '.'])
            && core.chars().any(|c| c.is_ascii_digit())
            && core.chars().any(|c| c.is_ascii_alphabetic())
            && core
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    };
    let mut hide_next = false;
    command
        .split(' ')
        .map(|word| {
            let bare = word.trim_matches(|c: char| "\"'`".contains(c));
            let out = if hide_next && !bare.is_empty() {
                hide_next = false;
                HIDDEN.to_string()
            } else if let Some((name, value)) = bare.split_once(['=', ':'])
                && secret_name(name)
                && !value.is_empty()
            {
                format!("{name}={HIDDEN}")
            } else if looks_secret(word) {
                HIDDEN.to_string()
            } else {
                word.to_string()
            };
            let flag = bare.trim_start_matches('-').trim_end_matches(':');
            if !bare.is_empty() && secret_name(flag) && !bare.contains('=') {
                hide_next = true;
            }
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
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
        assert!(text.contains("hook Stop: gentle-ai review stop-hook"));
        assert!(text.contains("prepare-verifier.mjs (exists)"));
        assert!(text.contains("gone.mjs (MISSING)"));
        assert!(text.contains("ANTHROPIC_API_KEY=<hidden>"));
        assert!(!text.contains("sk-secret"), "a value is never shown");
        assert!(text.contains("permissions.defaultMode: bypassPermissions"));
        assert!(text.contains("plugins on: a@m"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a hook command may carry as a secret never reaches the model;
    /// the command itself still reads.
    #[test]
    fn a_hook_command_s_secrets_are_hidden() {
        let shown =
            redact("curl -H \"Authorization: Bearer sk-x\" --token abc API_KEY=xyz https://h/x");
        assert!(!shown.contains("sk-x"), "{shown}");
        assert!(!shown.contains("abc"), "{shown}");
        assert!(!shown.contains("xyz"), "{shown}");
        assert!(shown.starts_with("curl -H"), "{shown}");
        assert!(shown.ends_with("https://h/x"), "{shown}");
        assert!(!redact("run ghp_1234567890abcdefABCDEF").contains("ghp_"));
        assert_eq!(
            redact("gentle-ai review stop-hook"),
            "gentle-ai review stop-hook"
        );
        assert_eq!(
            redact(r"node C:\\Users\\a\\prepare-verifier.mjs"),
            r"node C:\\Users\\a\\prepare-verifier.mjs"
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
