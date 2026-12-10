//! Bringing MCP servers and skills from the user's own Claude Code into a
//! Claude profile.
//!
//! Tools such as MCP for Unity set up the user's own Claude Code: `claude
//! mcp add --scope local` writes `projects[<folder>].mcpServers` in its
//! `.claude.json`, `--scope user` writes the top-level `mcpServers`, and a
//! skill installer writes `<config>/skills/<name>/`. A profile keeps its own
//! folder (`CLAUDE_CONFIG_DIR`), so none of that reaches it. Here the user's
//! servers and skills are planned against the profile's (new, the same,
//! different, or for a project folder that is gone) and copied over as they
//! are: servers through `claude mcp add-json` with the profile's folder,
//! skills as whole folders. Nothing here ever writes to the source.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::mcp_servers::{self, Server};

/// The user's Claude Code settings file, by Claude Code's own rule: a
/// legacy `.config.json` in its config folder (`CLAUDE_CONFIG_DIR`, else
/// `<home>/.claude`) when there is one, else `.claude.json` in
/// `CLAUDE_CONFIG_DIR` when set, else in the home folder (outside
/// `<home>/.claude`).
pub fn global_config_file(config_env: Option<&Path>, home: &Path) -> PathBuf {
    let config_home = config_env.map_or_else(|| home.join(".claude"), Path::to_path_buf);
    let legacy = config_home.join(".config.json");
    if legacy.is_file() {
        return legacy;
    }
    config_env.unwrap_or(home).join(".claude.json")
}

/// Where a server is configured.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Every folder (`--scope user`, the top-level `mcpServers`).
    User,
    /// One project folder, as `.claude.json` names it (`--scope local`,
    /// `projects[<folder>].mcpServers`).
    Local(String),
}

impl Scope {
    /// Its `--scope` value.
    pub fn flag(&self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::Local(_) => "local",
        }
    }

    /// The project folder of a local scope.
    pub fn folder(&self) -> Option<&str> {
        match self {
            Scope::User => None,
            Scope::Local(folder) => Some(folder),
        }
    }
}

/// How something in the user's Claude Code compares with the profile's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The profile has none of that name (in that scope).
    New,
    /// The profile has the same one.
    Same,
    /// The profile has a different one of that name.
    Differs,
    /// A server of a project folder that no longer exists: it can't be
    /// brought, as `--scope local` needs to run in that folder.
    FolderGone,
    /// A skill that is a symbolic link (or a Windows junction) in the
    /// user's Claude Code: never followed, so never brought.
    Linked,
    /// A skill that is a symbolic link (or a Windows junction) in the
    /// profile: never replaced.
    LinkedInProfile,
}

impl State {
    /// Whether it can be picked to bring.
    pub fn selectable(self) -> bool {
        matches!(self, State::New | State::Differs)
    }

    /// Whether it is picked until the user says otherwise: only a new one,
    /// as a different one would replace the profile's.
    pub fn picked_first(self) -> bool {
        self == State::New
    }
}

/// A server of the user's Claude Code, against the profile's.
#[derive(Clone, PartialEq)]
pub struct PlannedServer {
    pub name: String,
    pub scope: Scope,
    /// Its entry as the source has it, copied as it is (values of `env` and
    /// `headers` included: never shown).
    pub entry: Value,
    /// What a row shows: names only for variables and headers, secrets and
    /// URL paths left out.
    pub shown: Server,
    pub state: State,
    /// The profile's entry of that name in that scope, if any: put back
    /// when a replace removed it and the new one couldn't be added.
    pub theirs: Option<Value>,
}

/// Without the entries, whose values are secrets.
impl std::fmt::Debug for PlannedServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlannedServer")
            .field("name", &self.name)
            .field("scope", &self.scope)
            .field("shown", &self.shown)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Two folder names of `.claude.json`'s `projects` for one folder: the same
/// once `\` reads as `/` and a trailing `/` is dropped, a Windows drive path
/// in any case.
fn same_folder(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let (a, b) = (norm(a), norm(b));
    let drive = |s: &str| s.as_bytes().get(1) == Some(&b':');
    if drive(&a) && drive(&b) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

fn compare(entry: &Value, theirs: Option<&Value>) -> State {
    match theirs {
        None => State::New,
        Some(theirs) if theirs == entry => State::Same,
        Some(_) => State::Differs,
    }
}

/// Every server of `source` (a `.claude.json`) against `profile`'s, in the
/// same scope: the top-level ones by name, then each project folder's (by
/// folder, then name). `folder_exists` tells a project folder still there.
pub fn plan_servers(
    source: &Value,
    profile: &Value,
    folder_exists: impl Fn(&str) -> bool,
) -> Vec<PlannedServer> {
    let servers = |json: &Value| -> Vec<(String, Value)> {
        let mut list: Vec<(String, Value)> = json["mcpServers"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, entry)| entry.is_object())
            .map(|(name, entry)| (name.clone(), entry.clone()))
            .collect();
        list.sort_by_key(|(name, _)| name.to_lowercase());
        list
    };
    let planned = |name: String, scope: Scope, entry: Value, theirs: Option<&Value>, gone: bool| {
        let shown = mcp_servers::parse_server(&name, &entry)?;
        let state = if gone {
            State::FolderGone
        } else {
            compare(&entry, theirs)
        };
        Some(PlannedServer {
            name,
            scope,
            entry,
            shown,
            state,
            theirs: theirs.cloned(),
        })
    };
    let mut plan: Vec<PlannedServer> = servers(source)
        .into_iter()
        .filter_map(|(name, entry)| {
            let theirs = profile["mcpServers"].get(&name);
            planned(name, Scope::User, entry, theirs, false)
        })
        .collect();
    let mut projects: Vec<(&String, &Value)> = source["projects"]
        .as_object()
        .into_iter()
        .flatten()
        .collect();
    projects.sort_by_key(|(folder, _)| folder.to_lowercase());
    let theirs = profile["projects"].as_object();
    for (folder, project) in projects {
        let list = servers(project);
        if list.is_empty() {
            continue;
        }
        let gone = !folder_exists(folder);
        let their_project = theirs.and_then(|projects| {
            projects
                .iter()
                .find(|(key, _)| same_folder(key, folder))
                .map(|(_, project)| project)
        });
        for (name, entry) in list {
            let theirs = their_project.and_then(|p| p["mcpServers"].get(&name));
            plan.extend(planned(
                name,
                Scope::Local(folder.clone()),
                entry,
                theirs,
                gone,
            ));
        }
    }
    plan
}

/// A `.claude.json` as JSON: an empty object when there is no file.
/// Read only, never written.
pub fn read_config(file: &Path) -> io::Result<Value> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Value::Object(Default::default()));
        }
        Err(error) => return Err(error),
    };
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// What couldn't be read while planning, and on which side.
#[derive(Debug)]
pub enum Unreadable {
    /// The user's own Claude Code: the path, and why.
    Source(PathBuf, io::Error),
    /// The profile's: the path, and why.
    Profile(PathBuf, io::Error),
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Unreadable::Source(path, error) | Unreadable::Profile(path, error)) = self;
        write!(f, "{}: {error}", path.display())
    }
}

/// [`plan_servers`] for the files `source` and `profile`; a project folder
/// counts as there when it is a folder on this computer.
pub fn plan_server_files(source: &Path, profile: &Path) -> Result<Vec<PlannedServer>, Unreadable> {
    let source =
        read_config(source).map_err(|error| Unreadable::Source(source.to_path_buf(), error))?;
    let profile =
        read_config(profile).map_err(|error| Unreadable::Profile(profile.to_path_buf(), error))?;
    Ok(plan_servers(&source, &profile, |folder| {
        Path::new(folder).is_dir()
    }))
}

/// One `claude` run's arguments.
#[derive(Clone, PartialEq, Eq)]
pub struct Step {
    pub args: Vec<String>,
}

/// An `add-json` run's entry (its last argument) left out: its values are
/// secrets.
impl std::fmt::Debug for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        if args.get(1) == Some(&"add-json")
            && let Some(entry) = args.last_mut()
        {
            *entry = "…";
        }
        f.debug_struct("Step").field("args", &args).finish()
    }
}

/// `claude`'s arguments to add `entry` as a server named `name` in `scope`,
/// as it is: every option first, then `--`, so the name is never read as
/// one. A local scope runs in its project folder ([`Scope::folder`]).
pub fn add_json_args(name: &str, scope: &Scope, entry: &Value) -> Vec<String> {
    let mut args: Vec<String> = ["mcp", "add-json", "--scope", scope.flag(), "--", name]
        .map(String::from)
        .to_vec();
    args.push(entry.to_string());
    args
}

/// The run that adds `entry` as `name` in `scope`.
fn add_step(name: &str, scope: &Scope, entry: &Value) -> Step {
    Step {
        args: add_json_args(name, scope, entry),
    }
}

/// `claude`'s arguments to remove the profile's server of `server`'s name
/// in the same scope.
pub fn remove_args(server: &PlannedServer) -> Vec<String> {
    [
        "mcp",
        "remove",
        "--scope",
        server.scope.flag(),
        "--",
        &server.name,
    ]
    .map(String::from)
    .to_vec()
}

/// Why [`bring_server`] failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BringError<E> {
    /// A run failed; the profile's servers are as they were (a replaced one
    /// put back).
    Failed(E),
    /// The profile's own server `name` was removed, the new one couldn't be
    /// added (`add`) and the profile's own couldn't be put back
    /// (`restore`): the profile no longer has it.
    NotRestored { name: String, add: E, restore: E },
}

/// Bring `server` into the profile through `run`: a new one is added; a
/// different one, only when `replace`, is removed from the profile and then
/// added, and if that add fails the profile's own entry is added back (in
/// the same scope) before the add's failure is returned; if that fails too,
/// [`BringError::NotRestored`] says so. `Ok(false)` when there was nothing
/// to do.
pub fn bring_server<E>(
    server: &PlannedServer,
    replace: bool,
    mut run: impl FnMut(&Step) -> Result<(), E>,
) -> Result<bool, BringError<E>> {
    let add = add_step(&server.name, &server.scope, &server.entry);
    match server.state {
        State::New => run(&add).map(|()| true).map_err(BringError::Failed),
        State::Differs if replace => {
            run(&Step {
                args: remove_args(server),
            })
            .map_err(BringError::Failed)?;
            if let Err(error) = run(&add) {
                if let Some(theirs) = &server.theirs
                    && let Err(restore) = run(&add_step(&server.name, &server.scope, theirs))
                {
                    return Err(BringError::NotRestored {
                        name: server.name.clone(),
                        add: error,
                        restore,
                    });
                }
                return Err(BringError::Failed(error));
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// A skill folder of the user's Claude Code, against the profile's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedSkill {
    pub name: String,
    pub source: PathBuf,
    pub target: PathBuf,
    /// [`State::New`], [`State::Same`], [`State::Differs`],
    /// [`State::Linked`] or [`State::LinkedInProfile`].
    pub state: State,
}

/// The files and folders under `dir`, by path from it, sorted, each with
/// whether it is a folder. Symbolic links (and Windows junctions) are left
/// out, never followed.
fn tree(dir: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, bool)>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            if kind.is_dir() {
                out.push((rel, true));
                walk(root, &path, out)?;
            } else if kind.is_file() {
                out.push((rel, false));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// Whether `a` (the user's) and `b` (the profile's) hold the same files and
/// folders with the same contents (symbolic links left out).
fn same_tree(a: &Path, b: &Path) -> Result<bool, Unreadable> {
    let source = |path: &Path| {
        let path = path.to_path_buf();
        move |error| Unreadable::Source(path, error)
    };
    let profile = |path: &Path| {
        let path = path.to_path_buf();
        move |error| Unreadable::Profile(path, error)
    };
    let left = tree(a).map_err(source(a))?;
    let right = tree(b).map_err(profile(b))?;
    if left != right {
        return Ok(false);
    }
    for (rel, is_dir) in &left {
        if *is_dir {
            continue;
        }
        let (ours, theirs) = (a.join(rel), b.join(rel));
        if fs::read(&ours).map_err(source(&ours))? != fs::read(&theirs).map_err(profile(&theirs))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Every skill folder in `from` (the user's `skills`), by name, against the
/// one of that name in `to` (the profile's). Files and names starting with
/// `.` are left out; a symbolic link (or junction) is listed as
/// [`State::Linked`], never followed, and one in the profile makes it
/// [`State::LinkedInProfile`]. No `from` is no skills.
pub fn plan_skills(from: &Path, to: &Path) -> Result<Vec<PlannedSkill>, Unreadable> {
    let unreadable = |error| Unreadable::Source(from.to_path_buf(), error);
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unreadable(error)),
    };
    let mut plan = Vec::new();
    for entry in entries {
        let entry = entry.map_err(unreadable)?;
        let kind = entry
            .file_type()
            .map_err(|error| Unreadable::Source(entry.path(), error))?;
        let linked = kind.is_symlink();
        if !linked && !kind.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let source = entry.path();
        let target = to.join(&name);
        let state = if linked {
            State::Linked
        } else {
            match fs::symlink_metadata(&target) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => State::New,
                Err(error) => return Err(Unreadable::Profile(target, error)),
                // Never followed: the profile's link stays as it is.
                Ok(meta) if meta.file_type().is_symlink() => State::LinkedInProfile,
                Ok(meta) if meta.is_dir() && same_tree(&source, &target)? => State::Same,
                Ok(_) => State::Differs,
            }
        };
        plan.push(PlannedSkill {
            name,
            source,
            target,
            state,
        });
    }
    plan.sort_by_key(|skill| skill.name.to_lowercase());
    Ok(plan)
}

/// Copy `from`'s files and folders into a new `to`, symbolic links left
/// out.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for (rel, is_dir) in tree(from)? {
        if is_dir {
            fs::create_dir(to.join(&rel))?;
        } else {
            fs::copy(from.join(&rel), to.join(&rel))?;
        }
    }
    Ok(())
}

/// Remove whatever is at `path`, if anything; a symbolic link (or junction)
/// is removed itself, never what it points to.
fn clear(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.file_type().is_symlink() => {
            // Windows removes a folder's link (a junction included) as a
            // folder, and refuses to remove it as a file.
            #[cfg(windows)]
            let folder_link = {
                use std::os::windows::fs::FileTypeExt as _;
                meta.file_type().is_symlink_dir()
            };
            #[cfg(not(windows))]
            let folder_link = false;
            if folder_link {
                fs::remove_dir(path)
            } else {
                fs::remove_file(path)
            }
        }
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

/// Bring `skill` into the profile: a new one always, a different one only
/// when `replace`. `Ok(true)` when it was copied, `Ok(false)` when there
/// was nothing to do. The copy is made in a staging folder next to the
/// target and renamed in; a replaced folder is moved aside first
/// (`.<name>.polymate-old`), put back if the new one can't be renamed in,
/// and deleted once it is. If it can't be put back, both folders stay and
/// the error says where the profile's old copy is; a replace that finds
/// that folder already there refuses, naming it, and never deletes it. A
/// target that is a symbolic link (or junction) is never replaced.
/// Symbolic links are skipped. Blocking.
pub fn copy_skill(skill: &PlannedSkill, replace: bool) -> io::Result<bool> {
    copy_skill_with(skill, replace, &mut |from, to| fs::rename(from, to))
}

/// [`copy_skill`] with the rename given (tests make it fail).
fn copy_skill_with(
    skill: &PlannedSkill,
    replace: bool,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<bool> {
    match skill.state {
        State::New => {}
        State::Differs if replace => {}
        _ => return Ok(false),
    }
    let parent = skill
        .target
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent folder"))?;
    fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".{}.polymate-new", skill.name));
    let aside = parent.join(format!(".{}.polymate-old", skill.name));
    if skill.state == State::Differs {
        // Left by a replace that couldn't put the profile's old copy back:
        // it may be the only one, so it is never deleted here.
        match fs::symlink_metadata(&aside) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "{} is left from an earlier replace and may hold the profile's old copy of {}: move it away, then try again",
                        aside.display(),
                        skill.name
                    ),
                ));
            }
        }
        if fs::symlink_metadata(&skill.target).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a link: not replaced", skill.target.display()),
            ));
        }
    }
    // Left over by a run that stopped halfway: a copy of the source only.
    clear(&staging)?;
    let staged = copy_tree(&skill.source, &staging);
    let fail = |error: io::Error| {
        let _ = clear(&staging);
        Err(error)
    };
    if let Err(error) = staged {
        return fail(error);
    }
    if skill.state == State::New {
        if fs::symlink_metadata(&skill.target).is_ok() {
            return fail(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} is already there", skill.target.display()),
            ));
        }
        if let Err(error) = rename(&staging, &skill.target) {
            return fail(error);
        }
        return Ok(true);
    }
    if let Err(error) = rename(&skill.target, &aside) {
        return fail(error);
    }
    if let Err(error) = rename(&staging, &skill.target) {
        // The old one goes back where it was.
        if let Err(restore) = rename(&aside, &skill.target) {
            // Both stay: the profile's old copy is only in `aside` now.
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "{error}; the profile's old copy of {} could not be put back ({restore}) and is in {} (the new one is in {})",
                    skill.name,
                    aside.display(),
                    staging.display()
                ),
            ));
        }
        return fail(error);
    }
    let _ = clear(&aside);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::{
        BringError, PlannedServer, PlannedSkill, Scope, State, Step, Unreadable, bring_server,
        clear, copy_skill, copy_skill_with, global_config_file, plan_server_files, plan_servers,
        plan_skills, same_tree,
    };

    /// A fresh folder of its own under the system's temporary folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gentle-config-import-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Every file's bytes under `dir`, by path.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(at) = stack.pop() {
            for entry in fs::read_dir(&at).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn the_source_file_follows_claude_codes_rule() {
        let root = scratch("rule");
        let home = root.join("home");
        let env = root.join("env");
        assert_eq!(global_config_file(None, &home), home.join(".claude.json"));
        assert_eq!(
            global_config_file(Some(&env), &home),
            env.join(".claude.json")
        );
        write(&home.join(".claude/.config.json"), "{}");
        assert_eq!(
            global_config_file(None, &home),
            home.join(".claude/.config.json")
        );
        write(&env.join(".config.json"), "{}");
        assert_eq!(
            global_config_file(Some(&env), &home),
            env.join(".config.json")
        );
        let _ = fs::remove_dir_all(&root);
    }

    fn source() -> serde_json::Value {
        json!({
            "mcpServers": {
                "fresh": {"command": "uvx", "args": ["tool"], "env": {"TOKEN": "s3cret-value"}},
                "kept": {"type": "http", "url": "https://example.com/mcp"},
                "changed": {"command": "node", "args": ["v2.js"]},
                "broken": "nope"
            },
            "projects": {
                "C:/work/game": {"mcpServers": {
                    "UnityMCP": {"type": "stdio", "command": "C:\\Users\\me\\.local\\bin\\uvx.exe",
                                 "args": ["--offline", "mcp-for-unity"], "env": {}},
                    "same": {"command": "a"},
                    "other": {"command": "b", "args": ["new"]}
                }},
                "C:/old/gone": {"mcpServers": {"lost": {"command": "c"}}},
                "C:/empty": {"mcpServers": {}}
            }
        })
    }

    fn profile() -> serde_json::Value {
        json!({
            "mcpServers": {
                "kept": {"type": "http", "url": "https://example.com/mcp"},
                "changed": {"command": "node", "args": ["v1.js"]},
                // Local in the source: a user one here is another scope.
                "same": {"command": "a"}
            },
            "projects": {
                "c:\\work\\game\\": {"mcpServers": {
                    "same": {"command": "a"},
                    "other": {"command": "b", "args": ["old"]}
                }}
            }
        })
    }

    fn states(plan: &[PlannedServer]) -> Vec<(String, Option<String>, State)> {
        plan.iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.scope.folder().map(str::to_string),
                    s.state,
                )
            })
            .collect()
    }

    #[test]
    fn every_server_of_both_scopes_is_planned_against_the_profiles_same_scope() {
        let plan = plan_servers(&source(), &profile(), |folder| folder != "C:/old/gone");
        let game = || Some("C:/work/game".to_string());
        assert_eq!(
            states(&plan),
            [
                ("changed".to_string(), None, State::Differs),
                ("fresh".to_string(), None, State::New),
                ("kept".to_string(), None, State::Same),
                (
                    "lost".to_string(),
                    Some("C:/old/gone".to_string()),
                    State::FolderGone
                ),
                ("other".to_string(), game(), State::Differs),
                ("same".to_string(), game(), State::Same),
                ("UnityMCP".to_string(), game(), State::New),
            ]
        );
        // The entry is kept as it is, and only names show.
        assert_eq!(plan[1].entry["env"]["TOKEN"], "s3cret-value");
        assert_eq!(plan[1].shown.env, ["TOKEN"]);
        assert!(!format!("{plan:?}").contains("s3cret"));
        assert_eq!(
            plan[6].shown.target,
            "C:\\Users\\me\\.local\\bin\\uvx.exe --offline mcp-for-unity"
        );
    }

    #[test]
    fn only_new_and_different_servers_can_be_picked_and_only_new_ones_start_picked() {
        assert!(State::New.selectable() && State::New.picked_first());
        assert!(State::Differs.selectable() && !State::Differs.picked_first());
        for state in [State::Same, State::FolderGone] {
            assert!(!state.selectable() && !state.picked_first());
        }
    }

    /// Every run `bring_server` asks for, failing the ones whose index is
    /// in `fail`.
    fn runs(
        server: &PlannedServer,
        replace: bool,
        fail: &[usize],
    ) -> (Result<bool, BringError<usize>>, Vec<Step>) {
        let mut seen = Vec::new();
        let result = bring_server(server, replace, |step: &Step| {
            seen.push(step.clone());
            let index = seen.len() - 1;
            if fail.contains(&index) {
                Err(index)
            } else {
                Ok(())
            }
        });
        (result, seen)
    }

    /// An `add-json` run's entry, its last argument.
    fn entry(step: &Step) -> serde_json::Value {
        serde_json::from_str(step.args.last().unwrap()).unwrap()
    }

    #[test]
    fn a_server_is_added_as_it_is_in_its_scope() {
        let plan = plan_servers(&source(), &profile(), |folder| folder != "C:/old/gone");
        let find = |name: &str| plan.iter().find(|s| s.name == name).unwrap();
        let fresh = find("fresh");
        let (result, steps) = runs(fresh, false, &[]);
        assert_eq!(result, Ok(true));
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].args.len(), 7);
        assert_eq!(
            steps[0].args[..6],
            ["mcp", "add-json", "--scope", "user", "--", "fresh"]
        );
        assert_eq!(entry(&steps[0]), fresh.entry);
        // No value in what is logged.
        assert!(!format!("{steps:?}").contains("s3cret"));

        let unity = find("UnityMCP");
        assert_eq!(unity.scope, Scope::Local("C:/work/game".into()));
        let (_, steps) = runs(unity, true, &[]);
        assert_eq!(
            steps[0].args[..6],
            ["mcp", "add-json", "--scope", "local", "--", "UnityMCP"]
        );
        // The Windows command stays as it was: no `cmd /c` around it.
        assert_eq!(
            entry(&steps[0])["command"],
            "C:\\Users\\me\\.local\\bin\\uvx.exe"
        );

        for name in ["kept", "lost"] {
            let (result, steps) = runs(find(name), true, &[]);
            assert_eq!((result, steps.len()), (Ok(false), 0), "{name}");
        }
        let (result, steps) = runs(find("other"), false, &[]);
        assert_eq!((result, steps.len()), (Ok(false), 0));
    }

    #[test]
    fn a_replace_removes_then_adds_and_puts_the_profiles_one_back_if_the_add_fails() {
        let plan = plan_servers(&source(), &profile(), |_| true);
        let other = plan.iter().find(|s| s.name == "other").unwrap();
        let remove = ["mcp", "remove", "--scope", "local", "--", "other"];
        let add = ["mcp", "add-json", "--scope", "local", "--", "other"];

        let (result, steps) = runs(other, true, &[]);
        assert_eq!(result, Ok(true));
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].args, remove);
        assert_eq!(steps[1].args[..6], add);
        assert_eq!(entry(&steps[1]), json!({"command": "b", "args": ["new"]}));

        // The add fails: the profile's own entry goes back, in the same
        // scope, and the add's failure is what is returned.
        let (result, steps) = runs(other, true, &[1]);
        assert_eq!(result, Err(BringError::Failed(1)));
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[2].args[..6], add);
        assert_eq!(entry(&steps[2]), json!({"command": "b", "args": ["old"]}));

        // The add and the put-back both fail: the error says the profile's
        // own one is gone, and names it.
        let (result, steps) = runs(other, true, &[1, 2]);
        assert_eq!(
            result,
            Err(BringError::NotRestored {
                name: "other".into(),
                add: 1,
                restore: 2
            })
        );
        assert_eq!(steps.len(), 3);

        // The remove fails: nothing else runs.
        let (result, steps) = runs(other, true, &[0]);
        assert_eq!((result, steps.len()), (Err(BringError::Failed(0)), 1));

        let changed = plan.iter().find(|s| s.name == "changed").unwrap();
        let (_, steps) = runs(changed, true, &[1]);
        assert_eq!(
            steps[0].args,
            ["mcp", "remove", "--scope", "user", "--", "changed"]
        );
        assert_eq!(
            entry(&steps[2]),
            json!({"command": "node", "args": ["v1.js"]})
        );
    }

    #[test]
    fn planning_from_files_never_writes_the_source() {
        let root = scratch("files");
        let game = root.join("game");
        fs::create_dir_all(&game).unwrap();
        let folder = game.to_string_lossy().replace('\\', "/");
        let source_file = root.join("home/.claude.json");
        let text = format!(
            "\u{feff}{}",
            json!({
                "mcpServers": {"a": {"command": "x"}},
                "projects": {
                    folder.clone(): {"mcpServers": {"b": {"command": "y"}}},
                    root.join("gone").to_string_lossy(): {"mcpServers": {"c": {"command": "z"}}}
                }
            })
        );
        write(&source_file, &text);
        let before = fs::read(&source_file).unwrap();
        let plan = plan_server_files(&source_file, &root.join("profile/.claude.json")).unwrap();
        assert_eq!(
            plan.iter().map(|s| s.state).collect::<Vec<_>>(),
            [State::New, State::New, State::FolderGone]
        );
        assert_eq!(plan[1].scope, Scope::Local(folder));
        assert_eq!(fs::read(&source_file).unwrap(), before);
        // A broken file says why, and whose it is.
        let profile_file = root.join("profile/.claude.json");
        write(&profile_file, "{ broken");
        assert!(matches!(
            plan_server_files(&source_file, &profile_file),
            Err(Unreadable::Profile(path, _)) if path == profile_file
        ));
        write(&source_file, "{ broken");
        assert!(matches!(
            plan_server_files(&source_file, &root.join("none")),
            Err(Unreadable::Source(path, _)) if path == source_file
        ));
        let _ = fs::remove_dir_all(&root);
    }

    /// A user skills folder with `new`, `same`, `changed` and `_shared`, a
    /// stray file and a hidden folder; the profile has `same` and `changed`.
    fn skills(root: &Path) -> (PathBuf, PathBuf) {
        let (from, to) = (root.join("user/skills"), root.join("profile/skills"));
        write(&from.join("new/SKILL.md"), "new");
        write(&from.join("new/refs/a.md"), "a");
        write(&from.join("same/SKILL.md"), "same");
        write(&from.join("changed/SKILL.md"), "v2");
        write(&from.join("changed/extra.md"), "extra");
        write(&from.join("_shared/notes.md"), "shared");
        write(&from.join("README.md"), "not a skill");
        write(&from.join(".git/HEAD"), "ref");
        write(&to.join("same/SKILL.md"), "same");
        write(&to.join("changed/SKILL.md"), "v1");
        (from, to)
    }

    #[test]
    fn skill_folders_are_planned_new_same_or_different() {
        let root = scratch("skills-plan");
        let (from, to) = skills(&root);
        let plan = plan_skills(&from, &to).unwrap();
        let got: Vec<(&str, State)> = plan.iter().map(|s| (s.name.as_str(), s.state)).collect();
        assert_eq!(
            got,
            [
                ("_shared", State::New),
                ("changed", State::Differs),
                ("new", State::New),
                ("same", State::Same),
            ]
        );
        assert_eq!(plan[2].target, to.join("new"));
        assert!(plan_skills(&root.join("none"), &to).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_skill_is_copied_and_a_different_one_replaced_only_when_asked() {
        let root = scratch("skills-copy");
        let (from, to) = skills(&root);
        let before = snapshot(&from);
        let plan = plan_skills(&from, &to).unwrap();
        let find = |name: &str| plan.iter().find(|s| s.name == name).unwrap();

        assert!(copy_skill(find("new"), false).unwrap());
        assert!(same_tree(&from.join("new"), &to.join("new")).unwrap());
        assert!(!copy_skill(find("same"), true).unwrap());
        assert!(!copy_skill(find("changed"), false).unwrap());
        assert_eq!(
            fs::read_to_string(to.join("changed/SKILL.md")).unwrap(),
            "v1"
        );
        assert!(copy_skill(find("changed"), true).unwrap());
        assert!(same_tree(&from.join("changed"), &to.join("changed")).unwrap());

        // Nothing left beside them, and the source as it was.
        let mut names: Vec<String> = fs::read_dir(&to)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["changed", "new", "same"]);
        assert_eq!(snapshot(&from), before);
        let after: Vec<State> = plan_skills(&from, &to)
            .unwrap()
            .iter()
            .map(|s| s.state)
            .collect();
        assert_eq!(after, [State::New, State::Same, State::Same, State::Same]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_swap_puts_the_old_skill_back() {
        let root = scratch("skills-swap");
        let (from, to) = skills(&root);
        let plan = plan_skills(&from, &to).unwrap();
        let changed = plan.iter().find(|s| s.name == "changed").unwrap();
        // Renaming the new copy in fails; the other renames work.
        let mut rename = |a: &Path, b: &Path| {
            if a.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("polymate-new")
            {
                Err(std::io::Error::other("in use"))
            } else {
                fs::rename(a, b)
            }
        };
        let error = copy_skill_with(changed, true, &mut rename).unwrap_err();
        assert_eq!(error.to_string(), "in use");
        assert_eq!(
            fs::read_to_string(to.join("changed/SKILL.md")).unwrap(),
            "v1"
        );
        assert!(!to.join("changed/extra.md").exists());
        let mut names: Vec<String> = fs::read_dir(&to)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["changed", "same"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    fn link(target: &Path, at: &Path) -> bool {
        std::os::unix::fs::symlink(target, at).is_ok()
    }

    /// Windows makes a symbolic link only with developer mode or as an
    /// administrator; a folder falls back to a junction, which needs
    /// neither. A file link that can't be made is not checked.
    #[cfg(windows)]
    fn link(target: &Path, at: &Path) -> bool {
        if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, at).is_ok()
                || std::process::Command::new("cmd")
                    .args(["/c", "mklink", "/J"])
                    // mklink reads a `/` as the start of a switch.
                    .arg(at.to_string_lossy().replace('/', "\\"))
                    .arg(target.to_string_lossy().replace('/', "\\"))
                    .output()
                    .is_ok_and(|out| out.status.success())
        } else {
            std::os::windows::fs::symlink_file(target, at).is_ok()
        }
    }

    #[test]
    fn symbolic_links_are_skipped_never_followed() {
        let root = scratch("skills-links");
        let (from, to) = (root.join("user/skills"), root.join("profile/skills"));
        write(&from.join("linked/SKILL.md"), "linked");
        write(&root.join("outside/secret.txt"), "outside");
        write(&root.join("elsewhere/SKILL.md"), "elsewhere");
        assert!(link(&root.join("outside"), &from.join("linked/out")));
        assert!(link(&root.join("elsewhere"), &from.join("whole")));
        let file_linked = link(
            &root.join("outside/secret.txt"),
            &from.join("linked/file.txt"),
        );
        let plan = plan_skills(&from, &to).unwrap();
        // A linked skill is its own row, never brought.
        assert_eq!(
            plan.iter()
                .map(|s| (s.name.as_str(), s.state))
                .collect::<Vec<_>>(),
            [("linked", State::New), ("whole", State::Linked)]
        );
        assert!(!State::Linked.selectable() && !State::Linked.picked_first());
        assert!(!copy_skill(&plan[1], true).unwrap());
        assert!(fs::symlink_metadata(to.join("whole")).is_err());
        assert!(copy_skill(&plan[0], false).unwrap());
        assert!(to.join("linked/SKILL.md").is_file());
        assert!(fs::symlink_metadata(to.join("linked/out")).is_err());
        if file_linked {
            assert!(fs::symlink_metadata(to.join("linked/file.txt")).is_err());
        }
        // The linked folder's files are still where they were.
        assert!(root.join("outside/secret.txt").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_swap_that_cant_put_the_old_skill_back_keeps_both_and_says_where() {
        let root = scratch("skills-stuck");
        let (from, to) = skills(&root);
        let plan = plan_skills(&from, &to).unwrap();
        let changed = plan.iter().find(|s| s.name == "changed").unwrap();
        let aside = to.join(".changed.polymate-old");
        let staging = to.join(".changed.polymate-new");
        // Renaming the new copy in fails, and so does putting the old back.
        let mut rename = |a: &Path, b: &Path| {
            let name = a.file_name().unwrap().to_string_lossy().into_owned();
            if name.ends_with("polymate-new") || name.ends_with("polymate-old") {
                Err(std::io::Error::other("in use"))
            } else {
                fs::rename(a, b)
            }
        };
        let error = copy_skill_with(changed, true, &mut rename)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&aside.display().to_string()), "{error}");
        assert!(error.contains("changed"), "{error}");
        // The old copy is kept aside, and the new one staged.
        assert_eq!(fs::read_to_string(aside.join("SKILL.md")).unwrap(), "v1");
        assert_eq!(fs::read_to_string(staging.join("SKILL.md")).unwrap(), "v2");

        // A later replace never deletes it: it refuses, naming it.
        let error = copy_skill(changed, true).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains(&aside.display().to_string()));
        assert_eq!(fs::read_to_string(aside.join("SKILL.md")).unwrap(), "v1");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_replace_refuses_when_an_old_copy_is_left_aside() {
        let root = scratch("skills-leftover");
        let (from, to) = skills(&root);
        let aside = to.join(".changed.polymate-old");
        write(&aside.join("SKILL.md"), "v0");
        let plan = plan_skills(&from, &to).unwrap();
        let changed = plan.iter().find(|s| s.name == "changed").unwrap();
        let error = copy_skill(changed, true).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains(&aside.display().to_string()));
        // Everything as it was, nothing staged.
        assert_eq!(fs::read_to_string(aside.join("SKILL.md")).unwrap(), "v0");
        assert_eq!(
            fs::read_to_string(to.join("changed/SKILL.md")).unwrap(),
            "v1"
        );
        assert_eq!(names(&to), [".changed.polymate-old", "changed", "same"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clearing_a_folder_link_removes_the_link_only() {
        let root = scratch("clear-link");
        write(&root.join("kept/file.txt"), "kept");
        let at = root.join(".x.polymate-new");
        assert!(link(&root.join("kept"), &at));
        assert!(fs::symlink_metadata(&at).unwrap().file_type().is_symlink());
        clear(&at).unwrap();
        assert!(fs::symlink_metadata(&at).is_err());
        assert_eq!(
            fs::read_to_string(root.join("kept/file.txt")).unwrap(),
            "kept"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_skill_linked_in_the_profile_is_never_replaced() {
        let root = scratch("skills-linked-target");
        let (from, to) = (root.join("user/skills"), root.join("profile/skills"));
        write(&from.join("tool/SKILL.md"), "v2");
        write(&root.join("elsewhere/SKILL.md"), "elsewhere");
        fs::create_dir_all(&to).unwrap();
        assert!(link(&root.join("elsewhere"), &to.join("tool")));
        let plan = plan_skills(&from, &to).unwrap();
        assert_eq!(plan[0].state, State::LinkedInProfile);
        assert!(!State::LinkedInProfile.selectable());
        assert!(!copy_skill(&plan[0], true).unwrap());
        // Even planned as different, the link is not replaced.
        let differs = PlannedSkill {
            state: State::Differs,
            ..plan[0].clone()
        };
        assert!(copy_skill(&differs, true).is_err());
        assert!(
            fs::symlink_metadata(to.join("tool"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(root.join("elsewhere/SKILL.md")).unwrap(),
            "elsewhere"
        );
        assert_eq!(names(&to), ["tool"]);
        let _ = fs::remove_dir_all(&root);
    }
}
