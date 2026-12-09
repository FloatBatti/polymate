//! Where a skill Claude Code lists comes from, in the shape of Pi's
//! `sourceInfo` that [`crate::skill_source::SkillSource::from_info`] reads:
//! the Claude profile's own `skills` folder, a repository's `.claude/skills`
//! from the tab's folder up to the repository's root, or an installed
//! plugin (`plugin:skill`). Only a skill whose `SKILL.md` is there gets one:
//! a built-in command, a `.claude/commands` file or a name not found keeps
//! none, so the menus never guess.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The `sourceInfo` of skill `name` for a Claude Code tab working in
/// `folder` with Claude Code's folder `config` (`CLAUDE_CONFIG_DIR`);
/// `None` when no skill of that name is found there.
pub fn source_info(name: &str, folder: &Path, config: &Path) -> Option<Value> {
    if let Some((plugin, skill)) = name.split_once(':') {
        return plugin_skill(plugin, skill, folder, config);
    }
    if !plain(name) {
        return None;
    }
    // A personal skill wins over a project one of the same name, as in
    // Claude Code.
    let personal = skill_file(config, name);
    if personal.is_file() {
        return Some(info(&personal, "user"));
    }
    project_folders(folder)
        .into_iter()
        .map(|dir| skill_file(&dir.join(".claude"), name))
        .find(|file| file.is_file())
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

/// `folder` and each folder above it up to the repository's root (the
/// first one holding `.git`); `folder` alone outside a repository.
fn project_folders(folder: &Path) -> Vec<PathBuf> {
    walk_to_root(folder, |dir| dir.join(".git").exists())
}

/// `folder` and each folder above it up to the first one `is_root` accepts;
/// `folder` alone when none does.
fn walk_to_root(folder: &Path, is_root: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for dir in folder.ancestors() {
        folders.push(dir.to_path_buf());
        if is_root(dir) {
            return folders;
        }
    }
    vec![folder.to_path_buf()]
}

/// Skill `skill` of plugin `plugin`, as Claude Code's
/// `plugins/installed_plugins.json` records its installs (keys
/// `<plugin>@<marketplace>`, each install with its `scope`, `installPath`
/// and, for a project's, its `projectPath`): the install that applies to
/// `folder` whose `skills/<skill>/SKILL.md` exists.
fn plugin_skill(plugin: &str, skill: &str, folder: &Path, config: &Path) -> Option<Value> {
    if !plain(plugin) || !plain(skill) {
        return None;
    }
    let text =
        std::fs::read_to_string(config.join("plugins").join("installed_plugins.json")).ok()?;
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
                    if !folder.starts_with(project) {
                        return None;
                    }
                    "project"
                }
                _ => return None,
            };
            let file = skill_file(Path::new(install["installPath"].as_str()?), skill);
            file.is_file().then(|| {
                json!({
                    "path": file.to_string_lossy(),
                    "scope": scope,
                    "origin": "package",
                    "source": format!("plugin:{key}"),
                })
            })
        })
}

#[cfg(test)]
mod tests;
