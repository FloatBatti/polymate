//! MCP servers as Configuration shows and changes them, for both engines.
//!
//! Gentle Shell keeps its servers in its agent home's `mcp.json` and a
//! Claude Code profile in `.claude.json` inside the profile's folder
//! (`CLAUDE_CONFIG_DIR`); both name each server under `mcpServers`, with a
//! `command`, `args` and `env` or a `url` and `headers`. The app reads them
//! from there and changes them only through each engine's own command
//! (`gentle-shell mcp add|remove`, `claude mcp add|remove --scope user`),
//! so each writes its own file. Values of `env` and `headers` (tokens,
//! keys) are never shown: only their names.

use serde_json::Value;

/// How a server is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// A program the engine starts.
    Stdio,
    /// A streamable HTTP URL.
    Http,
    /// A server-sent events URL (Claude Code only).
    Sse,
}

/// A configured server, as listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub transport: Transport,
    /// The command line it runs, or its URL, as shown: secret-looking
    /// argument values and URL paths, queries and user names left out.
    pub target: String,
    /// The names of its environment variables, values left out.
    pub env: Vec<String>,
    /// The names of its HTTP headers, values left out.
    pub headers: Vec<String>,
    /// `false` when the file turns it off (`"enabled": false` or
    /// `"disabled": true`).
    pub enabled: bool,
}

/// The servers under `mcpServers` in a `mcp.json` or `.claude.json`,
/// sorted by name. Anything that is not an object is skipped.
pub fn parse_servers(json: &Value) -> Vec<Server> {
    let Some(servers) = json["mcpServers"].as_object() else {
        return Vec::new();
    };
    let mut list: Vec<Server> = servers
        .iter()
        .filter(|(_, server)| server.is_object())
        .map(|(name, server)| {
            let url = server["url"].as_str().unwrap_or_default();
            let transport = match server["type"].as_str() {
                Some("sse") => Transport::Sse,
                Some("http") | Some("streamable-http") => Transport::Http,
                _ if !url.is_empty() => Transport::Http,
                _ => Transport::Stdio,
            };
            let target = match transport {
                Transport::Stdio => {
                    let mut words = vec![server["command"].as_str().unwrap_or_default()];
                    words.extend(
                        server["args"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str),
                    );
                    shown_words(&words)
                        .iter()
                        .map(|word| quoted(word))
                        .collect::<Vec<_>>()
                        .join(" ")
                        .trim()
                        .to_string()
                }
                _ => shown_url(url),
            };
            let keys = |field: &str| -> Vec<String> {
                server[field]
                    .as_object()
                    .map(|map| map.keys().cloned().collect())
                    .unwrap_or_default()
            };
            Server {
                name: name.clone(),
                transport,
                target,
                env: keys("env"),
                headers: keys("headers"),
                enabled: server["enabled"].as_bool() != Some(false)
                    && server["disabled"].as_bool() != Some(true),
            }
        })
        .collect();
    list.sort_by_key(|server| server.name.to_lowercase());
    list
}

/// What a hidden value shows as.
const HIDDEN: &str = "•••";

/// Parts of an option's name that mark its value as a secret.
const SECRET_NAMES: [&str; 9] = [
    "key",
    "token",
    "secret",
    "password",
    "passwd",
    "pwd",
    "auth",
    "credential",
    "pat",
];

/// An option (`--name` or `-name`) whose name looks like it carries a
/// secret.
fn secret_option(name: &str) -> bool {
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    // `pat` and `auth` only as whole parts of the name (`--gh-pat`,
    // `--auth`), so `--path` and `--author` keep their values.
    name.split(['-', '_', '.'])
        .any(|part| matches!(part, "pat" | "auth"))
        || SECRET_NAMES
            .iter()
            .filter(|part| !matches!(**part, "pat" | "auth"))
            .any(|part| name.contains(part))
}

/// A command line's words as a row shows them: the value of a
/// secret-looking option (`--token=…`, or the word after `--token`) hidden,
/// and every URL cut to its scheme and host.
fn shown_words(words: &[&str]) -> Vec<String> {
    let mut shown = Vec::with_capacity(words.len());
    let mut hide_next = false;
    for word in words {
        if hide_next && !word.starts_with('-') {
            hide_next = false;
            shown.push(HIDDEN.to_string());
            continue;
        }
        hide_next = false;
        if word.starts_with('-') {
            match word.split_once('=') {
                Some((name, _)) if secret_option(name) => {
                    shown.push(format!("{name}={HIDDEN}"));
                    continue;
                }
                Some(_) => {}
                None => hide_next = secret_option(word),
            }
        }
        shown.push(shown_url(word));
    }
    shown
}

/// `text` with the URL in it (if any) cut to `scheme://host[:port]`: no
/// user name or password, and `/…` in place of a path, query or fragment.
/// The host ends at the first `/`, `?` or `#`, after the last `@` before
/// it (the user and password). When that part has a password but no `@`,
/// the password itself holds a `/`, `?` or `#`: nothing after `://` is
/// shown then, as no host can be told from it. Text with no `://` is
/// returned as it is.
fn shown_url(text: &str) -> String {
    let Some(at) = text.find("://") else {
        return text.to_string();
    };
    let (head, rest) = (&text[..at], &text[at + 3..]);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let host = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        // `user:pass/word@host`: a colon not followed by a port, with an
        // `@` further on.
        None if tail.contains('@')
            && authority
                .split_once(':')
                .is_some_and(|(_, after)| !after.chars().all(|c| c.is_ascii_digit())) =>
        {
            return format!("{head}://…");
        }
        None => authority,
    };
    let more = if tail.is_empty() || tail == "/" {
        ""
    } else {
        "/…"
    };
    format!("{head}://{host}{more}")
}

/// A word of a command line as one would type it: in quotes when it holds
/// a space or nothing.
fn quoted(word: &str) -> String {
    if word.is_empty() || word.chars().any(char::is_whitespace) {
        format!("\"{word}\"")
    } else {
        word.to_string()
    }
}

/// A server to add, as the form gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewServer {
    pub name: String,
    /// `true` for a URL, `false` for a command.
    pub remote: bool,
    /// The command line (a program and its arguments) or the URL.
    pub target: String,
    /// `KEY=VALUE` lines, for a command.
    pub env: String,
    /// `Name: value` lines, for a URL.
    pub headers: String,
}

/// Why a server can't be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// The name is empty or has characters other than letters, digits,
    /// `-` and `_`.
    Name,
    /// No command, or a quote left open.
    Command,
    /// Not an `http://` or `https://` URL.
    Url,
    /// A line of variables that is not `KEY=VALUE` with a valid name.
    Env,
    /// A line of headers that is not `Name: value`.
    Header,
}

/// What the form holds, checked: the program and its arguments (or the
/// URL), the variables and the headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    pub name: String,
    pub remote: bool,
    pub words: Vec<String>,
    pub env: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
}

impl NewServer {
    /// The form's values, checked.
    pub fn check(&self) -> Result<Checked, Invalid> {
        let name = self.name.trim().to_string();
        if !valid_name(&name) {
            return Err(Invalid::Name);
        }
        let target = self.target.trim();
        let words = if self.remote {
            let lower = target.to_ascii_lowercase();
            if !(lower.starts_with("https://") || lower.starts_with("http://"))
                || target.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(Invalid::Url);
            }
            vec![target.to_string()]
        } else {
            let words = split_command(target).ok_or(Invalid::Command)?;
            if words
                .first()
                .is_none_or(|program| program.trim().is_empty())
                || words.iter().any(|w| w.chars().any(char::is_control))
            {
                return Err(Invalid::Command);
            }
            words
        };
        let env = if self.remote {
            Vec::new()
        } else {
            pairs(&self.env, '=', valid_env_name).ok_or(Invalid::Env)?
        };
        let headers = if self.remote {
            pairs(&self.headers, ':', valid_header_name).ok_or(Invalid::Header)?
        } else {
            Vec::new()
        };
        Ok(Checked {
            name,
            remote: self.remote,
            words,
            env,
            headers,
        })
    }
}

/// A name both engines take and no command reads as an option.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn valid_env_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_!#$%&'*+.^`|~".contains(c))
}

/// One pair per non-empty line, split at the first `separator`; `None`
/// when a line has none, a bad name or a control character.
fn pairs(text: &str, separator: char, valid: fn(&str) -> bool) -> Option<Vec<(String, String)>> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (key, value) = line.split_once(separator)?;
            let (key, value) = (key.trim(), value.trim());
            (valid(key) && !value.chars().any(char::is_control))
                .then(|| (key.to_string(), value.to_string()))
        })
        .collect()
}

/// A command line split into words: spaces separate them, and double or
/// single quotes keep spaces inside one (a Windows path with spaces). No
/// other escaping: backslashes are kept, as Windows paths need. `None`
/// when a quote is left open.
pub fn split_command(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in line.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        words.push(word);
    }
    Some(words)
}

/// The program and its arguments; through `cmd /c` when `through_cmd` (a
/// Windows batch file such as `npx` only starts through cmd.exe), unless
/// the program already is `cmd`.
fn command_words(server: &Checked, through_cmd: bool) -> Vec<String> {
    let mut words = Vec::with_capacity(server.words.len() + 2);
    let program = server
        .words
        .first()
        .map(|word| word.to_ascii_lowercase())
        .unwrap_or_default();
    if through_cmd && program != "cmd" && program != "cmd.exe" {
        words.push("cmd".to_string());
        words.push("/c".to_string());
    }
    words.extend(server.words.iter().cloned());
    words
}

/// `gentle-shell`'s arguments to add the server to its global `mcp.json`
/// (replacing one of the same name); `through_cmd` starts a command
/// through `cmd /c`.
pub fn gentle_add_args(server: &Checked, through_cmd: bool) -> Vec<String> {
    let mut args = vec!["mcp".to_string(), "add".to_string(), server.name.clone()];
    for (key, value) in &server.env {
        args.push("--env".into());
        args.push(format!("{key}={value}"));
    }
    for (key, value) in &server.headers {
        args.push("--header".into());
        args.push(format!("{key}={value}"));
    }
    if server.remote {
        args.push("--url".into());
        args.push(server.words[0].clone());
    } else {
        args.push("--".into());
        args.extend(command_words(server, through_cmd));
    }
    args
}

/// `gentle-shell`'s arguments to remove a server from its global
/// `mcp.json`, after `--` so the name is never read as an option.
pub fn gentle_remove_args(name: &str) -> Vec<String> {
    ["mcp", "remove", "--", name].map(String::from).to_vec()
}

/// `claude`'s arguments to add the server to the profile (`--scope user`,
/// the profile's `.claude.json`): every option first, then `--`, so no
/// name, command or URL is read as one; `through_cmd` starts a command
/// through `cmd /c`.
pub fn claude_add_args(server: &Checked, through_cmd: bool) -> Vec<String> {
    let mut args: Vec<String> = ["mcp", "add", "--scope", "user"].map(String::from).to_vec();
    if server.remote {
        args.push("--transport".into());
        args.push("http".into());
    }
    for (key, value) in &server.env {
        args.push("-e".into());
        args.push(format!("{key}={value}"));
    }
    for (key, value) in &server.headers {
        args.push("-H".into());
        args.push(format!("{key}: {value}"));
    }
    args.push("--".into());
    args.push(server.name.clone());
    if server.remote {
        args.extend(server.words.iter().cloned());
    } else {
        args.extend(command_words(server, through_cmd));
    }
    args
}

/// `claude`'s arguments to remove a server from the profile.
pub fn claude_remove_args(name: &str) -> Vec<String> {
    ["mcp", "remove", "--scope", "user", "--", name]
        .map(String::from)
        .to_vec()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn servers_are_read_from_either_engines_file_without_values() {
        let file = json!({"mcpServers": {
            "web": {"type": "http", "url": "https://example.com/mcp",
                    "headers": {"Authorization": "Bearer secret"}},
            "azure": {"command": "npx", "args": ["-y", "@azure/mcp@latest", "server", "start"],
                      "env": {"AZURE_TENANT_ID": "t"}},
            "off": {"command": "C:\\Program Files\\tool.exe", "enabled": false},
            "broken": "nope"
        }});
        let servers = parse_servers(&file);
        let names: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["azure", "off", "web"]);
        assert_eq!(servers[0].transport, Transport::Stdio);
        assert_eq!(servers[0].target, "npx -y @azure/mcp@latest server start");
        assert_eq!(servers[0].env, ["AZURE_TENANT_ID"]);
        assert_eq!(servers[1].target, "\"C:\\Program Files\\tool.exe\"");
        assert!(!servers[1].enabled);
        assert_eq!(servers[2].transport, Transport::Http);
        assert_eq!(servers[2].target, "https://example.com/…");
        assert_eq!(servers[2].headers, ["Authorization"]);
        // No value is ever part of what is listed.
        assert!(!format!("{servers:?}").contains("secret"));
        assert!(parse_servers(&json!({})).is_empty());
    }

    #[test]
    fn a_command_line_splits_on_spaces_outside_quotes() {
        assert_eq!(
            split_command(r#""C:\Program Files\node.exe" server.js --port 3000"#),
            Some(vec![
                r"C:\Program Files\node.exe".to_string(),
                "server.js".into(),
                "--port".into(),
                "3000".into()
            ])
        );
        assert_eq!(split_command("a ''"), Some(vec!["a".into(), String::new()]));
        assert_eq!(split_command("node \"open"), None);
    }

    #[test]
    fn the_form_is_checked_before_any_command_runs() {
        let ok = NewServer {
            name: "azure".into(),
            target: "npx -y @azure/mcp@latest server start".into(),
            env: "AZURE_TENANT_ID=abc\n\n".into(),
            ..Default::default()
        };
        let checked = ok.check().unwrap();
        assert_eq!(
            checked.env,
            [("AZURE_TENANT_ID".to_string(), "abc".to_string())]
        );
        let bad = |change: fn(&mut NewServer)| {
            let mut server = ok.clone();
            change(&mut server);
            server.check().unwrap_err()
        };
        assert_eq!(bad(|s| s.name = "-x".into()), Invalid::Name);
        assert_eq!(bad(|s| s.name = "a b".into()), Invalid::Name);
        assert_eq!(bad(|s| s.target = "  ".into()), Invalid::Command);
        assert_eq!(
            bad(|s| s.target = "\"\" server.js".into()),
            Invalid::Command
        );
        assert_eq!(bad(|s| s.target = "''".into()), Invalid::Command);
        assert_eq!(bad(|s| s.env = "1BAD=x".into()), Invalid::Env);
        assert_eq!(bad(|s| s.env = "NOEQUALS".into()), Invalid::Env);
        let url = NewServer {
            name: "web".into(),
            remote: true,
            target: "https://example.com/mcp".into(),
            headers: "Authorization: Bearer x".into(),
            ..Default::default()
        };
        assert_eq!(
            url.check().unwrap().headers,
            [("Authorization".to_string(), "Bearer x".to_string())]
        );
        let mut ftp = url.clone();
        ftp.target = "ftp://x".into();
        assert_eq!(ftp.check().unwrap_err(), Invalid::Url);
        let mut header = url.clone();
        header.headers = "no colon".into();
        assert_eq!(header.check().unwrap_err(), Invalid::Header);
    }

    /// The arguments each engine takes, as tried by hand: `gentle-shell
    /// mcp add` and `claude mcp add --scope user` write these files.
    #[test]
    fn each_engine_gets_its_own_arguments() {
        let stdio = NewServer {
            name: "demo".into(),
            target: "node server.js --flag".into(),
            env: "A=1\nB=2".into(),
            ..Default::default()
        }
        .check()
        .unwrap();
        assert_eq!(
            gentle_add_args(&stdio, false),
            [
                "mcp",
                "add",
                "demo",
                "--env",
                "A=1",
                "--env",
                "B=2",
                "--",
                "node",
                "server.js",
                "--flag"
            ]
        );
        assert_eq!(
            claude_add_args(&stdio, false),
            [
                "mcp",
                "add",
                "--scope",
                "user",
                "-e",
                "A=1",
                "-e",
                "B=2",
                "--",
                "demo",
                "node",
                "server.js",
                "--flag"
            ]
        );
        let http = NewServer {
            name: "web".into(),
            remote: true,
            target: "https://example.com/mcp".into(),
            headers: "Authorization: Bearer x".into(),
            ..Default::default()
        }
        .check()
        .unwrap();
        assert_eq!(
            gentle_add_args(&http, true),
            [
                "mcp",
                "add",
                "web",
                "--header",
                "Authorization=Bearer x",
                "--url",
                "https://example.com/mcp"
            ]
        );
        assert_eq!(
            claude_add_args(&http, true),
            [
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "http",
                "-H",
                "Authorization: Bearer x",
                "--",
                "web",
                "https://example.com/mcp"
            ]
        );
        assert_eq!(gentle_remove_args("web"), ["mcp", "remove", "--", "web"]);
        assert_eq!(
            claude_remove_args("web"),
            ["mcp", "remove", "--scope", "user", "--", "web"]
        );
    }

    /// With `through_cmd` a command starts through `cmd /c` (a batch file
    /// such as `npx` only starts through cmd.exe), for both engines; without
    /// it, and for a command that already is `cmd`, it stays as it is.
    #[test]
    fn through_cmd_a_command_starts_through_cmd() {
        let checked = |target: &str| {
            NewServer {
                name: "demo".into(),
                target: target.into(),
                ..Default::default()
            }
            .check()
            .unwrap()
        };
        let npx = checked("npx -y pkg");
        assert_eq!(
            gentle_add_args(&npx, true),
            ["mcp", "add", "demo", "--", "cmd", "/c", "npx", "-y", "pkg"]
        );
        assert_eq!(
            gentle_add_args(&npx, false),
            ["mcp", "add", "demo", "--", "npx", "-y", "pkg"]
        );
        assert_eq!(
            claude_add_args(&npx, true),
            [
                "mcp", "add", "--scope", "user", "--", "demo", "cmd", "/c", "npx", "-y", "pkg"
            ]
        );
        assert_eq!(
            claude_add_args(&npx, false),
            [
                "mcp", "add", "--scope", "user", "--", "demo", "npx", "-y", "pkg"
            ]
        );
        let cmd = checked("CMD.exe /c npx pkg");
        assert_eq!(
            gentle_add_args(&cmd, true),
            ["mcp", "add", "demo", "--", "CMD.exe", "/c", "npx", "pkg"]
        );
        assert_eq!(
            claude_add_args(&checked("cmd /c npx pkg"), true),
            [
                "mcp", "add", "--scope", "user", "--", "demo", "cmd", "/c", "npx", "pkg"
            ]
        );
    }

    fn row(server: Value) -> String {
        parse_servers(&json!({"mcpServers": {"s": server}}))
            .remove(0)
            .target
    }

    #[test]
    fn a_url_row_shows_only_its_scheme_and_host() {
        assert_eq!(
            row(json!({"url": "https://mcp.zapier.com/api/mcp/s/abc/mcp?k=1"})),
            "https://mcp.zapier.com/…"
        );
        assert_eq!(
            row(json!({"url": "https://user:pw@example.com:8443/"})),
            "https://example.com:8443"
        );
        assert_eq!(
            row(json!({"url": "https://example.com?token=x"})),
            "https://example.com/…"
        );
        assert_eq!(
            row(json!({"command": "pg-mcp", "args": ["postgresql://user:PASS@db:5432/x"]})),
            "pg-mcp postgresql://db:5432/…"
        );
        assert_eq!(
            row(json!({"command": "tool", "args": ["--url=https://a.example/s/abc"]})),
            "tool --url=https://a.example/…"
        );
    }

    /// A `/`, `?` or `#` left unencoded in a password shows no part of the
    /// user name or the password.
    #[test]
    fn a_password_with_a_slash_shows_nothing_of_it() {
        assert_eq!(
            row(json!({"command": "pg", "args": ["postgresql://admin:pa/ss@db:5432/x"]})),
            "pg postgresql://…"
        );
        assert_eq!(
            row(json!({"command": "m", "args": ["mongodb://u:a?b#c@host/db"]})),
            "m mongodb://…"
        );
        assert_eq!(row(json!({"url": "https://u:p/w@h"})), "https://…");
    }

    #[test]
    fn a_secret_looking_option_shows_no_value() {
        assert_eq!(
            row(json!({"command": "tool", "args": [
                "--api-key=abc", "-Token=def", "--password", "ghi", "--github-pat", "jkl",
                "--Auth", "--verbose", "--client-secret=", "--port=3000", "x"
            ]})),
            "tool --api-key=••• -Token=••• --password ••• --github-pat ••• --Auth --verbose \
             --client-secret=••• --port=3000 x"
        );
        assert_eq!(
            row(json!({"command": "tool", "args": ["--credentials-file", "a b", "PWD=x"]})),
            "tool --credentials-file ••• PWD=x"
        );
    }

    /// `pat` and `auth` hide a value only as a whole part of the name.
    #[test]
    fn a_path_or_an_author_is_not_a_secret() {
        assert_eq!(
            row(json!({"command": "tool", "args": [
                "--path", "/srv/data", "--author=ana", "--log-path=/tmp/x"
            ]})),
            "tool --path /srv/data --author=ana --log-path=/tmp/x"
        );
    }

    /// An `@` in the path or query is not a user's: the host stays the
    /// one the server connects to.
    #[test]
    fn an_at_sign_after_the_host_keeps_the_host() {
        assert_eq!(shown_url("https://esm.sh/@scope/pkg"), "https://esm.sh/…");
        assert_eq!(
            shown_url("https://mcp.example.com/sse?user=me@corp.com"),
            "https://mcp.example.com/…"
        );
        assert_eq!(shown_url("https://h:8080/x@y"), "https://h:8080/…");
        assert_eq!(shown_url("https://u:p@h:8080"), "https://h:8080");
    }

    #[test]
    fn a_plain_command_row_is_shown_as_written() {
        assert_eq!(
            row(json!({"command": "npx", "args": ["-y", "@azure/mcp@latest", "server", "start"]})),
            "npx -y @azure/mcp@latest server start"
        );
    }
}
