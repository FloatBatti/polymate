//! Where a skill Claude Code lists comes from, in the shape of Pi's
//! `sourceInfo` that [`crate::skill_source::SkillSource::from_info`] reads:
//! the Claude profile's own `skills` folder, a project's `.claude/skills`
//! from the tab's folder up, or an installed plugin (`plugin:skill`). Only a
//! skill whose `SKILL.md` is there gets one: a built-in command, a
//! `.claude/commands` file or a name not found keeps none, so the menus
//! never guess.
//!
//! Claude Code 2.1.337 lists a skill by its frontmatter `name` and gives the
//! folder's name as an alias; its project skills come from every folder up
//! to the repository's root, or, outside a repository, up to (not into) the
//! home folder; the nearest one wins, and a personal skill wins over all of
//! them.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Where a Claude Code tab looks for skills.
pub struct Place<'a> {
    /// The folder the tab works in.
    pub folder: &'a Path,
    /// Claude Code's folder (`CLAUDE_CONFIG_DIR`): personal skills and
    /// installed plugins.
    pub config: &'a Path,
    /// The user's home folder, where the walk up stops outside a repository.
    pub home: Option<&'a Path>,
}

/// The `sourceInfo` of the skill Claude Code lists as `name` (its aliases
/// are the folder names it also answers to) for a tab at `place`; `None`
/// when no such skill is found there.
pub fn source_info(name: &str, aliases: &[String], place: &Place) -> Option<Value> {
    let names = || std::iter::once(name).chain(aliases.iter().map(String::as_str));
    if let Some((plugin, _)) = name.split_once(':') {
        let skills: Vec<&str> = names()
            .filter_map(|name| name.split_once(':'))
            .filter(|(of, _)| *of == plugin)
            .map(|(_, skill)| skill)
            .collect();
        return plugin_skill(plugin, &skills, place);
    }
    let names: Vec<&str> = names().filter(|name| plain(name)).collect();
    let found = |root: &Path| {
        names
            .iter()
            .map(|name| skill_file(root, name))
            .find(|file| file.is_file())
    };
    if let Some(file) = found(place.config) {
        return Some(info(&file, "user"));
    }
    project_folders(place.folder, place.home)
        .into_iter()
        .find_map(|dir| found(&dir.join(".claude")))
        .map(|file| info(&file, "project"))
}

/// `<root>/skills/<name>/SKILL.md`.
fn skill_file(root: &Path, name: &str) -> PathBuf {
    root.join("skills").join(name).join("SKILL.md")
}

fn info(file: &Path, scope: &str) -> Value {
    json!({"path": file.to_string_lossy(), "scope": scope})
}

/// A name that is one folder: not empty, no separator, not `.` or `..`.
fn plain(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// `folder` and each folder above it whose `.claude/skills` Claude Code
/// loads: up to the repository's root (the first one holding `.git`, a
/// worktree's file included), else up to the home folder, which it leaves out.
fn project_folders(folder: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    walk_up(folder, |dir| dir.join(".git").exists(), home)
}

/// `folder` and each folder above it, up to the first one `is_root` accepts
/// or, before that, up to `home`, left out unless it is `folder` itself
/// (nothing above it is looked at then).
fn walk_up(folder: &Path, is_root: impl Fn(&Path) -> bool, home: Option<&Path>) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for dir in folder.ancestors() {
        if home == Some(dir) {
            if dir == folder {
                folders.push(dir.to_path_buf());
            }
            break;
        }
        folders.push(dir.to_path_buf());
        if is_root(dir) {
            break;
        }
    }
    folders
}

/// Whether `folder` is `project` or inside it, compared as the system
/// compares paths: on Windows letter case and the `\\?\` prefix do not count.
fn inside(folder: &Path, project: &Path) -> bool {
    if project.as_os_str().is_empty() {
        return false;
    }
    if cfg!(windows) {
        let key = |path: &Path| {
            let text = path.to_string_lossy().replace('/', "\\").to_lowercase();
            let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
            text.trim_end_matches('\\').to_string()
        };
        let (folder, project) = (key(folder), key(project));
        folder == project || folder.starts_with(&format!("{project}\\"))
    } else {
        folder.starts_with(project)
    }
}

/// The skill of plugin `plugin` in one of the folders `skills`, as Claude
/// Code's `plugins/installed_plugins.json` records its installs (keys
/// `<plugin>@<marketplace>`, each install with its `scope`, `installPath`
/// and, for a project's, its `projectPath`): the first install that applies
/// to the tab's folder and holds it.
fn plugin_skill(plugin: &str, skills: &[&str], place: &Place) -> Option<Value> {
    if !plain(plugin) {
        return None;
    }
    let text = std::fs::read_to_string(place.config.join("plugins").join("installed_plugins.json"))
        .ok()?;
    let record: Value = serde_json::from_str(&text).ok()?;
    let prefix = format!("{plugin}@");
    record["plugins"]
        .as_object()?
        .iter()
        .filter(|(key, _)| key.starts_with(&prefix))
        .flat_map(|(key, installs)| {
            installs
                .as_array()
                .into_iter()
                .flatten()
                .map(move |install| (key, install))
        })
        .find_map(|(key, install)| {
            let scope = match install["scope"].as_str()? {
                "user" => "user",
                "project" | "local" => {
                    let project = Path::new(install["projectPath"].as_str()?);
                    if !inside(place.folder, project) {
                        return None;
                    }
                    "project"
                }
                _ => return None,
            };
            let root = Path::new(install["installPath"].as_str()?);
            let file = skills
                .iter()
                .filter(|skill| plain(skill))
                .map(|skill| skill_file(root, skill))
                .find(|file| file.is_file())?;
            Some(json!({
                "path": file.to_string_lossy(),
                "scope": scope,
                "origin": "package",
                "source": format!("plugin:{key}"),
            }))
        })
}

#[cfg(test)]
mod tests;
