//! A Claude profile's plugins, through Claude Code's own `claude plugin`
//! commands run with the profile's folders (`Profile::env`), so what is
//! installed lands in the profile, never in `~/.claude`.
//!
//! Every command runs with `--json` and is parsed from that answer. None
//! runs with `-y`: a plugin whose marketplace declares a command to run
//! (an install by command, or an archive fetched through a helper) answers
//! with that command (`shownCommand`), which the person reads and accepts
//! before it is sent again with `--accept-command <sha256>`, which Claude
//! Code honours for exactly that command. An uninstall keeps the plugin's
//! saved data (`--keep-data`), so installing it again finds it. Claude
//! Code's built-in plugins (`@builtin`) are left out of the lists, and so is
//! anything not installed for the profile itself (`scope` other than
//! `user`): `claude` runs in the profile's own folder, so no project's
//! `.claude` is read as the profile's.
//!
//! Blocking: run off the interface's thread.

use std::time::Duration;

use serde_json::Value;

use super::Profile;

/// How long a list may take: `--available` reads every marketplace.
const READ_DEADLINE: Duration = Duration::from_secs(120);
/// How long a change may take: an install or a new marketplace clones a
/// repository.
const CHANGE_DEADLINE: Duration = Duration::from_secs(300);
/// The marketplace of Claude Code's own plugins, which are not managed here.
const BUILTIN: &str = "builtin";
/// The most search results shown at once.
pub const SEARCH_LIMIT: usize = 30;

/// An installed plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// `name@marketplace`.
    pub id: String,
    pub version: Option<String>,
    pub enabled: bool,
}

/// A plugin a marketplace offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Available {
    /// `name@marketplace`.
    pub id: String,
    pub description: String,
    /// How many times it was installed, when the marketplace says.
    pub installs: Option<u64>,
}

/// A marketplace the profile reads plugins from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marketplace {
    pub name: String,
    /// Where it comes from: `owner/repo`, a URL or a folder.
    pub source: String,
}

/// What the profile has and can install.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub installed: Vec<Installed>,
    pub available: Vec<Available>,
    pub marketplaces: Vec<Marketplace>,
    /// Why the plugins could not be listed, when the marketplaces could:
    /// a broken marketplace can still be removed.
    pub plugins_problem: Option<Problem>,
}

/// Why a list or a change did not work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Claude Code is not installed.
    Missing,
    /// `claude` could not start, or ran past its deadline.
    NoAnswer,
    /// A plugin, marketplace or source starting with `-`, or holding a
    /// control character, which `claude` would read as an option.
    Unsafe,
    /// What Claude Code said (empty when it said nothing).
    Said(String),
}

/// A change to the profile's plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Install(String),
    Uninstall(String),
    Enable(String),
    Disable(String),
    /// From `owner/repo`, a git or https URL, or a folder.
    AddMarketplace(String),
    RemoveMarketplace(String),
}

/// How a change went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Done, with Claude Code's message.
    Done(String),
    Failed(Problem),
    /// The marketplace declares a command to run: it is shown to the person,
    /// and accepted by sending the change again with its `sha256`.
    Confirm {
        command: String,
        sha256: String,
    },
}

/// `name` and `marketplace` of a `name@marketplace` id.
pub fn split_id(id: &str) -> (&str, &str) {
    id.rsplit_once('@').unwrap_or((id, ""))
}

fn builtin(id: &str) -> bool {
    split_id(id).1 == BUILTIN
}

impl Change {
    /// The plugin, marketplace or source the change names.
    fn value(&self) -> &str {
        match self {
            Self::Install(value)
            | Self::Uninstall(value)
            | Self::Enable(value)
            | Self::Disable(value)
            | Self::AddMarketplace(value)
            | Self::RemoveMarketplace(value) => value,
        }
    }

    /// Whether `claude` reads the change's value as a value: not empty, not
    /// starting with `-` (an option), no control character. Ids come from
    /// marketplaces and sources from the person, so neither is trusted.
    pub fn valid(&self) -> bool {
        let value = self.value();
        !value.is_empty() && !value.starts_with('-') && !value.chars().any(char::is_control)
    }

    /// `claude`'s arguments for the change, accepting the command whose
    /// `sha256` was shown, if any.
    pub fn args(&self, accept: Option<&str>) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Self::Install(id) => vec!["plugin".into(), "install".into(), id.clone()],
            Self::Uninstall(id) => vec![
                "plugin".into(),
                "uninstall".into(),
                id.clone(),
                "--keep-data".into(),
            ],
            Self::Enable(id) => vec!["plugin".into(), "enable".into(), id.clone()],
            Self::Disable(id) => vec!["plugin".into(), "disable".into(), id.clone()],
            Self::AddMarketplace(source) => vec![
                "plugin".into(),
                "marketplace".into(),
                "add".into(),
                source.clone(),
            ],
            Self::RemoveMarketplace(name) => vec![
                "plugin".into(),
                "marketplace".into(),
                "remove".into(),
                name.clone(),
            ],
        };
        args.push("--json".into());
        if let (Self::Install(_), Some(sha256)) = (self, accept) {
            args.push("--accept-command".into());
            args.push(sha256.to_string());
        }
        args
    }
}

/// The installed plugins in `plugin list --json`'s answer, built-ins left
/// out.
pub fn parse_installed(json: &Value) -> Vec<Installed> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|plugin| {
            let id = plugin["id"].as_str()?;
            let profiles_own = plugin["scope"].as_str().is_none_or(|scope| scope == "user");
            (profiles_own && !builtin(id)).then(|| Installed {
                id: id.to_string(),
                version: plugin["version"].as_str().map(str::to_string),
                enabled: plugin["enabled"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// The offered plugins in `plugin list --json --available`'s `available`.
pub fn parse_available(json: &Value) -> Vec<Available> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|plugin| {
            let id = plugin["pluginId"].as_str()?;
            (!builtin(id)).then(|| Available {
                id: id.to_string(),
                description: plugin["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                installs: plugin["installCount"].as_u64(),
            })
        })
        .collect()
}

/// The marketplaces in `plugin marketplace list --json`'s answer.
pub fn parse_marketplaces(json: &Value) -> Vec<Marketplace> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|market| {
            let name = market["name"].as_str()?.to_string();
            let source = ["repo", "url", "path"]
                .iter()
                .find_map(|key| market[*key].as_str())
                .unwrap_or_default()
                .to_string();
            Some(Marketplace { name, source })
        })
        .collect()
}

/// A change's answer: `stdout`'s last line is its JSON result, `stderr`
/// what it said otherwise. `ok` is whether `claude` exited well; `install`
/// whether the change was an install, the only one a shown command can be
/// accepted for.
pub fn parse_outcome(stdout: &str, stderr: &str, ok: bool, install: bool) -> Outcome {
    let last_line = |text: &str| {
        text.lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let json = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| serde_json::from_str::<Value>(line).ok());
    let Some(json) = json else {
        return if ok {
            Outcome::Done(last_line(stdout))
        } else if stderr.trim().is_empty() {
            Outcome::Failed(Problem::Said(stdout.trim().to_string()))
        } else {
            Outcome::Failed(Problem::Said(last_line(stderr)))
        };
    };
    let message = json["message"].as_str().unwrap_or_default().to_string();
    if ok && json["outcome"] == "ok" {
        // Progress lines come first (a clone's); the result is the last.
        return Outcome::Done(last_line(&message));
    }
    let said = if message.trim().is_empty() {
        last_line(stderr)
    } else {
        message
    };
    let shown = &json["shownCommand"];
    match (shown["sha256"].as_str(), shown_command(&shown["command"])) {
        // Only an install takes `--accept-command`, and only a command the
        // person can read is offered.
        (Some(sha256), Some(command)) if install => Outcome::Confirm {
            command,
            sha256: sha256.to_string(),
        },
        _ => Outcome::Failed(Problem::Said(said)),
    }
}

/// A shown command as it reads: a string, or its parts quoted where they
/// hold spaces or quotes; `None` for anything else.
fn shown_command(command: &Value) -> Option<String> {
    match command {
        Value::String(command) if !command.trim().is_empty() => Some(command.clone()),
        Value::Array(parts) if !parts.is_empty() => parts
            .iter()
            .map(|part| {
                let part = part.as_str()?;
                Some(
                    if part.is_empty()
                        || part
                            .chars()
                            .any(|c| c.is_whitespace() || c == '"' || c == '\\')
                    {
                        format!("\"{}\"", part.replace('\\', "\\\\").replace('"', "\\\""))
                    } else {
                        part.to_string()
                    },
                )
            })
            .collect::<Option<Vec<_>>>()
            .map(|parts| parts.join(" ")),
        _ => None,
    }
}

/// The offered plugins whose name or description holds every word of
/// `query`, not installed yet, at most [`SEARCH_LIMIT`]: a name match first,
/// then the most installed.
pub fn search<'a>(catalog: &'a Catalog, query: &str) -> Vec<&'a Available> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|word| word.to_lowercase())
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(bool, &Available)> = catalog
        .available
        .iter()
        .filter(|plugin| !catalog.installed.iter().any(|i| i.id == plugin.id))
        .filter_map(|plugin| {
            let name = split_id(&plugin.id).0.to_lowercase();
            let text = format!("{name} {}", plugin.description.to_lowercase());
            words
                .iter()
                .all(|word| text.contains(word.as_str()))
                .then(|| {
                    (
                        words.iter().all(|word| name.contains(word.as_str())),
                        plugin,
                    )
                })
        })
        .collect();
    found.sort_by(|(a_name, a), (b_name, b)| {
        b_name
            .cmp(a_name)
            .then(b.installs.unwrap_or(0).cmp(&a.installs.unwrap_or(0)))
            .then(a.id.cmp(&b.id))
    });
    found
        .into_iter()
        .take(SEARCH_LIMIT)
        .map(|(_, plugin)| plugin)
        .collect()
}

/// What `claude` answered: whether it exited well, its stdout and stderr.
struct Answer {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// `claude` with `args`, run with `profile`'s folders in the profile's own
/// folder.
fn run(profile: &Profile, args: &[String], deadline: Duration) -> Result<Answer, Problem> {
    static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let program = pi_rpc::claude::program().ok_or(Problem::Missing)?;
    let env = profile.env();
    // Its reason for failing goes to stderr: kept in a file of its own, as
    // only stdout is read while it runs.
    let errors = std::env::temp_dir().join(format!(
        "polymate-claude-plugin-{}-{}.txt",
        std::process::id(),
        RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let stderr = std::fs::File::create(&errors)
        .map(std::process::Stdio::from)
        .unwrap_or_else(|_| std::process::Stdio::null());
    let mut claude = pi_rpc::command(program);
    claude
        // The profile's folder: a project's `.claude` (the home folder's
        // included) would add its own plugins and skills to the lists.
        .current_dir(profile.claude_dir())
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(stderr)
        .env("PATH", pi_rpc::child_path())
        .envs(env);
    let answer = pi_rpc::output_within(&mut claude, deadline);
    let stderr = std::fs::read_to_string(&errors).unwrap_or_default();
    let _ = std::fs::remove_file(&errors);
    let (ok, stdout) = answer.ok_or(Problem::NoAnswer)?;
    Ok(Answer { ok, stdout, stderr })
}

/// A list's JSON answer.
fn list(profile: &Profile, args: &[&str]) -> Result<Value, Problem> {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let answer = run(profile, &args, READ_DEADLINE)?;
    let said = |text: &str| {
        Problem::Said(
            text.lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default()
                .trim()
                .to_string(),
        )
    };
    if !answer.ok {
        return Err(said(if answer.stderr.trim().is_empty() {
            &answer.stdout
        } else {
            &answer.stderr
        }));
    }
    serde_json::from_str(&answer.stdout).map_err(|error| Problem::Said(error.to_string()))
}

/// What `profile` has installed, offers and reads from; the error says why
/// the marketplaces could not be read. The plugins are read apart, so a
/// marketplace that breaks their list can still be removed.
pub fn read(profile: &Profile) -> Result<Catalog, Problem> {
    let marketplaces = parse_marketplaces(&list(
        profile,
        &["plugin", "marketplace", "list", "--json"],
    )?);
    Ok(
        match list(profile, &["plugin", "list", "--json", "--available"]) {
            Ok(plugins) => Catalog {
                installed: parse_installed(&plugins["installed"]),
                available: parse_available(&plugins["available"]),
                marketplaces,
                plugins_problem: None,
            },
            Err(problem) => Catalog {
                marketplaces,
                plugins_problem: Some(problem),
                ..Catalog::default()
            },
        },
    )
}

/// Make `change` to `profile`, accepting the shown command whose `sha256`
/// the person accepted, if any.
pub fn apply(profile: &Profile, change: &Change, accept: Option<&str>) -> Outcome {
    if !change.valid() {
        return Outcome::Failed(Problem::Unsafe);
    }
    let install = matches!(change, Change::Install(_));
    match run(profile, &change.args(accept), CHANGE_DEADLINE) {
        Ok(answer) => parse_outcome(&answer.stdout, &answer.stderr, answer.ok, install),
        Err(problem) => Outcome::Failed(problem),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn changes_run_with_json_and_never_accept_blindly() {
        let id = "godot-prompter@claude-community".to_string();
        assert_eq!(
            Change::Install(id.clone()).args(None),
            [
                "plugin",
                "install",
                "godot-prompter@claude-community",
                "--json"
            ]
        );
        assert_eq!(
            Change::Install(id.clone()).args(Some("abc")),
            [
                "plugin",
                "install",
                "godot-prompter@claude-community",
                "--json",
                "--accept-command",
                "abc"
            ]
        );
        assert_eq!(
            Change::Uninstall(id.clone()).args(None),
            [
                "plugin",
                "uninstall",
                "godot-prompter@claude-community",
                "--keep-data",
                "--json"
            ]
        );
        assert_eq!(
            Change::Enable(id.clone()).args(None),
            [
                "plugin",
                "enable",
                "godot-prompter@claude-community",
                "--json"
            ]
        );
        assert_eq!(
            Change::Disable(id).args(None),
            [
                "plugin",
                "disable",
                "godot-prompter@claude-community",
                "--json"
            ]
        );
        assert_eq!(
            Change::AddMarketplace("anthropics/claude-plugins-community".into()).args(None),
            [
                "plugin",
                "marketplace",
                "add",
                "anthropics/claude-plugins-community",
                "--json"
            ]
        );
        assert_eq!(
            Change::RemoveMarketplace("claude-community".into()).args(Some("ignored")),
            [
                "plugin",
                "marketplace",
                "remove",
                "claude-community",
                "--json"
            ]
        );
        for change in [
            Change::Install("a@b".into()),
            Change::Uninstall("a@b".into()),
            Change::AddMarketplace("a/b".into()),
        ] {
            assert!(
                !change
                    .args(None)
                    .iter()
                    .any(|arg| arg == "-y" || arg == "--yes")
            );
        }
    }

    /// The answers of claude 2.1.337, built-in plugins left out.
    #[test]
    fn lists_are_read_from_claudes_answers() {
        let installed = json!([
            {"id": "cc-plugin-verbs@builtin", "version": "1", "scope": "user", "enabled": true},
            {"id": "godot-prompter@claude-community", "version": "1.13.1", "scope": "user", "enabled": true},
            {"id": "playwright@claude-plugins-official", "scope": "user", "enabled": false},
            {"id": "(suppressed)@skills-dir", "version": "unknown", "scope": "project", "enabled": false},
            {"id": "team@m", "scope": "local", "enabled": true}
        ]);
        assert_eq!(
            parse_installed(&installed),
            [
                Installed {
                    id: "godot-prompter@claude-community".into(),
                    version: Some("1.13.1".into()),
                    enabled: true
                },
                Installed {
                    id: "playwright@claude-plugins-official".into(),
                    version: None,
                    enabled: false
                }
            ]
        );
        let available = json!([
            {"pluginId": "brag@brag", "name": "brag", "description": "Launch video", "marketplaceName": "brag", "source": "./"},
            {"pluginId": "x@claude-plugins-official", "name": "x", "description": "X", "installCount": 3583, "source": {"source": "url"}}
        ]);
        assert_eq!(
            parse_available(&available),
            [
                Available {
                    id: "brag@brag".into(),
                    description: "Launch video".into(),
                    installs: None
                },
                Available {
                    id: "x@claude-plugins-official".into(),
                    description: "X".into(),
                    installs: Some(3583)
                }
            ]
        );
        let markets = json!([
            {"name": "claude-community", "source": "github", "repo": "anthropics/claude-plugins-community", "installLocation": "C:\\x"},
            {"name": "local", "source": "directory", "path": "C:\\market", "installLocation": "C:\\market"}
        ]);
        assert_eq!(
            parse_marketplaces(&markets),
            [
                Marketplace {
                    name: "claude-community".into(),
                    source: "anthropics/claude-plugins-community".into()
                },
                Marketplace {
                    name: "local".into(),
                    source: "C:\\market".into()
                }
            ]
        );
    }

    #[test]
    fn a_changes_answer_says_how_it_went() {
        let failed = |text: &str| Outcome::Failed(Problem::Said(text.into()));
        assert_eq!(
            parse_outcome(
                "{\"command\":\"install\",\"outcome\":\"ok\",\"message\":\"Successfully installed plugin\"}\n",
                "",
                true,
                true
            ),
            Outcome::Done("Successfully installed plugin".into())
        );
        assert_eq!(
            parse_outcome(
                "{\"command\":\"install\",\"outcome\":\"failed\",\"message\":\"Plugin \\\"nope\\\" not found\",\"failureCode\":\"not_found\"}\n",
                "",
                false,
                true
            ),
            failed("Plugin \"nope\" not found")
        );
        // marketplace add prints progress first; its result is the last line.
        assert_eq!(
            parse_outcome(
                "Cloning…\n{\"command\":\"marketplace-add\",\"outcome\":\"ok\",\"message\":\"Cloning repository…\\nSuccessfully added marketplace: m\"}",
                "",
                true,
                false
            ),
            Outcome::Done("Successfully added marketplace: m".into())
        );
        // A reason only on stderr (an option an older claude lacks) is kept.
        assert_eq!(
            parse_outcome(
                "",
                "warning\nerror: unknown option '--keep-data'\n",
                false,
                false
            ),
            failed("error: unknown option '--keep-data'")
        );
        assert_eq!(
            parse_outcome("not json", "", false, false),
            failed("not json")
        );
    }

    /// A shown command is offered only for an install that has not
    /// happened, and only as text the person can read.
    #[test]
    fn a_command_is_offered_only_when_it_can_be_read() {
        let shown = |command: &str, outcome: &str| {
            format!(
                "{{\"outcome\":\"{outcome}\",\"message\":\"confirm\",\"shownCommand\":{{\"kind\":\"command\",\"command\":{command},\"sha256\":\"f00\"}}}}"
            )
        };
        assert_eq!(
            parse_outcome(&shown("\"npx thing\"", "failed"), "", false, true),
            Outcome::Confirm {
                command: "npx thing".into(),
                sha256: "f00".into()
            }
        );
        assert_eq!(
            parse_outcome(&shown("[\"sh\",\"-c\",\"a b\"]", "failed"), "", false, true),
            Outcome::Confirm {
                command: "sh -c \"a b\"".into(),
                sha256: "f00".into()
            }
        );
        let refused = Outcome::Failed(Problem::Said("confirm".into()));
        for unreadable in ["null", "\"\"", "[]", "[\"sh\", 1]", "{\"x\":1}"] {
            assert_eq!(
                parse_outcome(&shown(unreadable, "failed"), "", false, true),
                refused,
                "{unreadable}"
            );
        }
        // Not an install: nothing can be accepted for it.
        assert_eq!(
            parse_outcome(&shown("\"npx thing\"", "failed"), "", false, false),
            refused
        );
        // An accepted install that went well is done, even if it repeats
        // what it ran.
        assert_eq!(
            parse_outcome(&shown("\"npx thing\"", "ok"), "", true, true),
            Outcome::Done("confirm".into())
        );
    }

    /// Ids come from marketplaces and sources from the person: one `claude`
    /// would read as an option is never sent.
    #[test]
    fn a_value_claude_would_read_as_an_option_is_refused() {
        for bad in ["", "-y", "--accept-command", "a\nb", "a\u{0}b"] {
            assert!(!Change::Install(bad.into()).valid(), "{bad:?}");
            assert!(!Change::AddMarketplace(bad.into()).valid(), "{bad:?}");
        }
        for good in [
            "godot-prompter@claude-community",
            "anthropics/claude-plugins-community",
            r"C:\market",
            "https://x/y.git",
        ] {
            assert!(Change::AddMarketplace(good.into()).valid(), "{good}");
        }
    }

    #[test]
    fn search_finds_what_is_not_installed_names_first() {
        let catalog = Catalog {
            installed: vec![Installed {
                id: "godot-prompter@claude-community".into(),
                version: None,
                enabled: true,
            }],
            available: vec![
                Available {
                    id: "godot-prompter@claude-community".into(),
                    description: "Godot skills".into(),
                    installs: Some(9),
                },
                Available {
                    id: "scene-helper@m".into(),
                    description: "Helps with Godot scenes".into(),
                    installs: Some(500),
                },
                Available {
                    id: "godot-lsp-bridge@claude-community".into(),
                    description: "GDScript LSP".into(),
                    installs: None,
                },
                Available {
                    id: "unity@m".into(),
                    description: "Unity".into(),
                    installs: Some(1000),
                },
                // Its marketplace's name is not its name.
                Available {
                    id: "physics@godot-tools".into(),
                    description: "Rigid bodies".into(),
                    installs: Some(7000),
                },
            ],
            ..Catalog::default()
        };
        let ids = |query: &str| -> Vec<String> {
            search(&catalog, query)
                .into_iter()
                .map(|plugin| plugin.id.clone())
                .collect()
        };
        assert_eq!(
            ids("Godot"),
            ["godot-lsp-bridge@claude-community", "scene-helper@m"]
        );
        assert_eq!(ids("godot lsp"), ["godot-lsp-bridge@claude-community"]);
        assert!(ids("   ").is_empty());
        assert_eq!(split_id("a@b@c"), ("a@b", "c"));
    }
}
