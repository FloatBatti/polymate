//! Reading and writing `workspaces.json` under the user's data dir.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{SavedPane, SavedState};

fn file_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("workspaces.json"))
}

/// The saved list; empty when there is none or it can't be read. Folders a
/// build before #199 saved inside gentle-ai's managed install come back at
/// the profile, where a launch inside the install opens now
/// ([`super::heal_installed_roots`], `cli::default_cwd`).
pub fn load() -> SavedState {
    let mut state = file_path()
        .and_then(|path| load_from(&path))
        .unwrap_or_default();
    if let (Some(install), Some(home)) = (pi_rpc::managed_install_root(), dirs::home_dir()) {
        super::heal_installed_roots(&mut state, &install, &home, cfg!(windows));
    }
    state
}

/// The saved list. Panes this build can't restore (a kind from a newer
/// build, say) are dropped, keeping every workspace and tab around them. A
/// file that still doesn't read is copied aside before the list starts
/// empty, since the next save replaces it.
pub(super) fn load_from(path: &Path) -> Option<SavedState> {
    let text = std::fs::read_to_string(path).ok()?;
    if let Ok(state) = serde_json::from_str(&text) {
        return Some(state);
    }
    let lenient = serde_json::from_str::<Value>(&text)
        .ok()
        .map(drop_unknown_panes)
        .and_then(|value| serde_json::from_value(value).ok());
    if lenient.is_none() {
        let _ = std::fs::copy(path, path.with_extension("json.unreadable"));
    }
    lenient
}

/// `state` without the panes that don't read as a [`SavedPane`]: a split
/// keeps its other side, a tab left without panes goes, and the focused
/// pane and active tab fall back to the first. The tabs left keep their
/// `parent` on the tab it named, at its new position; one forked from a
/// tab that went goes under that tab's own parent (and up), else the top.
fn drop_unknown_panes(mut state: Value) -> Value {
    let Some(workspaces) = state.get_mut("workspaces").and_then(Value::as_array_mut) else {
        return state;
    };
    for workspace in workspaces {
        let Some(tabs) = workspace.get_mut("tabs").and_then(Value::as_array_mut) else {
            continue;
        };
        let parents: Vec<Option<usize>> = tabs.iter().map(saved_parent).collect();
        // Each saved position's new one, for the tabs that stay.
        let mut moved = vec![None; tabs.len()];
        let mut kept = Vec::with_capacity(tabs.len());
        let mut pruned = false;
        for (old, mut tab) in std::mem::take(tabs).into_iter().enumerate() {
            let Some((layout, changed)) = tab.get_mut("layout").map(Value::take).and_then(prune)
            else {
                continue;
            };
            tab["layout"] = layout;
            if changed {
                tab["focused"] = 0.into();
                pruned = true;
            }
            moved[old] = Some(kept.len());
            kept.push(tab);
        }
        let dropped = kept.len() != parents.len();
        if dropped {
            for tab in &mut kept {
                let Some(parent) = saved_parent(tab) else {
                    continue;
                };
                match kept_ancestor(parent, &parents, &moved) {
                    Some(parent) => tab["parent"] = parent.into(),
                    None => {
                        if let Some(tab) = tab.as_object_mut() {
                            tab.remove("parent");
                        }
                    }
                }
            }
        }
        // Saved homes name tabs and panes by position: drop them all once
        // any of those positions moved.
        if dropped || pruned {
            for tab in &mut kept {
                if let Some(tab) = tab.as_object_mut() {
                    tab.remove("homes");
                }
            }
        }
        *tabs = kept;
        if dropped {
            workspace["active_tab"] = 0.into();
        }
    }
    state
}

/// A saved tab's `parent`, the position it names.
fn saved_parent(tab: &Value) -> Option<usize> {
    tab.get("parent")?
        .as_u64()
        .and_then(|parent| usize::try_from(parent).ok())
}

/// Where saved tab `parent` went (`moved`), or, when it went, the nearest
/// of its saved ancestors (`parents`) that stayed. A chain that loops or
/// leaves the list ends nowhere.
fn kept_ancestor(
    parent: usize,
    parents: &[Option<usize>],
    moved: &[Option<usize>],
) -> Option<usize> {
    let mut at = parent;
    for _ in 0..parents.len() {
        if let Some(new) = *moved.get(at)? {
            return Some(new);
        }
        at = parents[at]?;
    }
    None
}

/// A layout without its unreadable leaves, and whether any went; `None`
/// when none is left.
fn prune(node: Value) -> Option<(Value, bool)> {
    if let Some(leaf) = node.get("leaf") {
        return serde_json::from_value::<SavedPane>(leaf.clone())
            .is_ok()
            .then_some((node, false));
    }
    let split = node.get("split")?;
    let first = split.get("first").cloned().and_then(prune);
    let second = split.get("second").cloned().and_then(prune);
    match (first, second) {
        (Some((first, a)), Some((second, b))) => {
            let mut node = node;
            node["split"]["first"] = first;
            node["split"]["second"] = second;
            Some((node, a || b))
        }
        (Some((only, _)), None) | (None, Some((only, _))) => Some((only, true)),
        (None, None) => None,
    }
}

pub fn save(state: &SavedState) -> std::io::Result<()> {
    match file_path() {
        Some(path) => save_to(&path, state),
        None => Ok(()),
    }
}

/// Written to a sibling and renamed over, so a crash mid-write keeps the old list.
pub(super) fn save_to(path: &Path, state: &SavedState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(state).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}
