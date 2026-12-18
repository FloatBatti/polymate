//! The app's windows. Each window holds its own workspaces, and a workspace
//! lives in one window only: opening a folder another window holds brings
//! that window forward and shows it there instead of opening it twice.
//!
//! This registry knows every window's workspaces (their roots and names,
//! kept as they change, and the snapshot each last saved), so it also
//! writes `workspaces.json` for all of them at once: whichever window saves,
//! the file keeps every other window's workspaces too
//! ([`SavedState::join`]). The settings the windows share (layout,
//! presentation, recent folders) are one value: the one changed last.
//!
//! A window that closes while others stay hands its workspaces to the first
//! of them, so nothing is lost; closing the last one quits.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::{AnyWindowHandle, App, Context, EntityId, Global, WeakEntity, Window};

use crate::features::workspace::Workspace;
use crate::features::workspaces::{self, SavedState, SavedWorkspace};

#[cfg(test)]
mod tests;

/// Opens a new window around a workspace restored from a state (its
/// workspaces, the one shown and the settings), telling whether it opened;
/// set by the app at startup.
pub type Opener = Rc<dyn Fn(SavedState, &mut App) -> bool>;

/// A window and the workspace it shows.
#[derive(Clone)]
pub struct Target {
    pub window: AnyWindowHandle,
    pub workspace: WeakEntity<Workspace>,
}

struct Entry {
    id: EntityId,
    target: Target,
    /// Its workspaces as it last saved them.
    saved: SavedState,
    /// Its workspaces' names and roots now, kept as they change.
    spaces: Vec<(String, PathBuf)>,
    /// The settings it last reported, to tell which it changes.
    reported: SavedState,
    /// When it was last the active window (a counter).
    activated: u64,
}

#[derive(Default)]
struct Windows {
    entries: Vec<Entry>,
    /// The settings every window shares, each as changed last.
    settings: Option<SavedState>,
    /// The app is quitting: every window saved on the way out, so a window
    /// released after that writes nothing (it would leave out the windows
    /// released before it).
    quitting: bool,
    /// A window registered once: from then on a window the registry doesn't
    /// know (closed already) never writes the file alone.
    used: bool,
    clock: u64,
    opener: Option<Opener>,
    /// Where tests write instead of the user's `workspaces.json`.
    #[cfg(test)]
    file: Option<PathBuf>,
}

impl Global for Windows {}

fn registry(cx: &mut App) -> &mut Windows {
    cx.default_global::<Windows>()
}

fn entry(windows: &mut Windows, id: EntityId) -> Option<&mut Entry> {
    windows.entries.iter_mut().find(|entry| entry.id == id)
}

/// How the app opens a window (`open_window` in the composition root).
pub fn set_opener(opener: Opener, cx: &mut App) {
    registry(cx).opener = Some(opener);
}

/// A new window showing `saved`'s workspaces (none: the explorer asks for
/// a folder), with the settings every window shares. Whether it opened.
pub fn open(mut saved: SavedState, cx: &mut App) -> bool {
    let settings = shared_settings(cx);
    if let Some(settings) = settings {
        let workspaces = std::mem::take(&mut saved.workspaces);
        saved = SavedState {
            current: saved.current,
            workspaces,
            ..settings
        };
    }
    cx.try_global::<Windows>()
        .and_then(|w| w.opener.clone())
        .is_some_and(|opener| opener(saved, cx))
}

/// An empty new window (New window, ⌘⇧N / Ctrl+Shift+N).
pub fn open_empty(cx: &mut App) {
    open(SavedState::default(), cx);
}

/// The windows saved, each opened by `open` (given its index and state;
/// `None` when it failed to open). The workspaces of a window that failed
/// go to the first window that opened, so none is lost (the next save
/// would drop them otherwise). The windows opened, by index: none when
/// every one failed.
pub fn open_saved(
    states: Vec<SavedState>,
    mut open: impl FnMut(usize, SavedState, &mut App) -> Option<AnyWindowHandle>,
    cx: &mut App,
) -> Vec<(usize, AnyWindowHandle)> {
    let mut opened = Vec::new();
    let mut failed = Vec::new();
    for (index, saved) in states.into_iter().enumerate() {
        let workspaces = saved.workspaces.clone();
        match open(index, saved, cx) {
            Some(handle) => opened.push((index, handle)),
            None => failed.extend(workspaces),
        }
    }
    if let Some((_, heir)) = opened.first()
        && !failed.is_empty()
    {
        hand_to(*heir, failed, cx);
    }
    opened
}

/// Window `to` takes `workspaces` after its own ([`Workspace::adopt`]).
fn hand_to(to: AnyWindowHandle, workspaces: Vec<SavedWorkspace>, cx: &mut App) {
    let Some(target) = target_of(to, cx) else {
        return;
    };
    let _ = to.update(cx, |_, window, cx| {
        let _ = target
            .workspace
            .update(cx, |workspace, cx| workspace.adopt(workspaces, window, cx));
    });
}

/// Window `window` with its workspace, when it is one of the app's.
pub fn target_of(window: AnyWindowHandle, cx: &App) -> Option<Target> {
    cx.try_global::<Windows>()?
        .entries
        .iter()
        .find(|entry| entry.target.window == window)
        .map(|entry| entry.target.clone())
}

/// The settings every window shares now; `None` before any window.
fn shared_settings(cx: &App) -> Option<SavedState> {
    cx.try_global::<Windows>()?.settings.clone()
}

/// Whether no window has registered yet: the first one runs the launch's
/// one-time checks (welcome, onboarding, the Claude Code offer).
pub fn is_empty(cx: &App) -> bool {
    cx.try_global::<Windows>()
        .is_none_or(|windows| windows.entries.is_empty())
}

/// How many windows are open.
pub fn count(cx: &App) -> usize {
    cx.try_global::<Windows>()
        .map_or(0, |windows| windows.entries.len())
}

/// Add the workspace being built in `window`, restored from `saved`.
pub fn register(saved: SavedState, window: &Window, cx: &mut Context<Workspace>) {
    let id = cx.entity_id();
    let target = Target {
        window: window.window_handle(),
        workspace: cx.weak_entity(),
    };
    let windows = registry(cx);
    windows.clock += 1;
    windows.used = true;
    let settings = saved.settings();
    if windows.settings.is_none() {
        windows.settings = Some(settings.clone());
    }
    let spaces = names_and_roots(&saved.workspaces);
    let activated = windows.clock;
    windows.entries.retain(|entry| entry.id != id);
    windows.entries.push(Entry {
        id,
        target,
        saved,
        spaces,
        reported: settings,
        activated,
    });
}

fn names_and_roots(workspaces: &[SavedWorkspace]) -> Vec<(String, PathBuf)> {
    workspaces
        .iter()
        .map(|space| (space.name.clone(), space.root.clone()))
        .collect()
}

/// The workspaces the calling window holds now (names and roots), told on
/// every change so the windows find each other's at once.
pub fn report_spaces(spaces: Vec<(String, PathBuf)>, cx: &mut Context<Workspace>) {
    let id = cx.entity_id();
    if let Some(entry) = entry(registry(cx), id) {
        entry.spaces = spaces;
    }
}

/// The calling window came to the front: its workspaces' profiles win a
/// folder another window's workspaces hold too.
pub fn activated(cx: &mut Context<Workspace>) {
    let id = cx.entity_id();
    crate::features::claude_profile::bring_forward(id.as_u64());
    let windows = registry(cx);
    windows.clock += 1;
    let now = windows.clock;
    if let Some(entry) = entry(windows, id) {
        entry.activated = now;
    }
}

/// The window in front: the active one, else the one active last.
pub fn active(cx: &App) -> Option<Target> {
    let windows = cx.try_global::<Windows>()?;
    let front = cx.active_window();
    windows
        .entries
        .iter()
        .find(|entry| Some(entry.target.window) == front)
        .or_else(|| windows.entries.iter().max_by_key(|entry| entry.activated))
        .map(|entry| entry.target.clone())
}

/// The window, other than `except`'s, that holds a workspace rooted at
/// `folder` (a [`workspaces::root_key`]).
pub fn owner_of(folder: &Path, except: Option<EntityId>, cx: &App) -> Option<Target> {
    let windows = cx.try_global::<Windows>()?;
    windows
        .entries
        .iter()
        .filter(|entry| Some(entry.id) != except)
        .find(|entry| {
            workspaces::find_root(entry.spaces.iter().map(|(_, root)| root), folder).is_some()
        })
        .map(|entry| entry.target.clone())
}

/// The names of the workspaces every window but `except`'s holds: a
/// workspace's name is unique in the whole app, so a command naming it
/// finds that one.
pub fn names_elsewhere(except: EntityId, cx: &App) -> Vec<String> {
    cx.try_global::<Windows>().map_or_else(Vec::new, |windows| {
        windows
            .entries
            .iter()
            .filter(|entry| entry.id != except)
            .flat_map(|entry| entry.spaces.iter().map(|(name, _)| name.clone()))
            .collect()
    })
}

/// The window, other than `except`'s, whose workspace `holds`.
pub fn find(
    except: Option<EntityId>,
    holds: impl Fn(&Workspace, &App) -> bool,
    cx: &App,
) -> Option<Target> {
    let windows = cx.try_global::<Windows>()?;
    windows
        .entries
        .iter()
        .filter(|entry| Some(entry.id) != except)
        .find(|entry| {
            entry
                .target
                .workspace
                .upgrade()
                .is_some_and(|workspace| holds(workspace.read(cx), cx))
        })
        .map(|entry| entry.target.clone())
}

/// The window a `gentle-browser` operation goes to: the one in front when
/// it shows the page named (by the name it was opened with), else another
/// window showing it, else the one in front. A page's number is its
/// window's own, so an operation by number goes to the window in front.
pub fn target_for_browser(op: &serde_json::Value, cx: &App) -> Option<Target> {
    use gentle_core::browser::Op;
    let named = serde_json::from_value::<Op>(op.clone())
        .ok()
        .and_then(|op| match op {
            Op::Open { name, .. } => name,
            other => other.tab().map(str::to_string),
        });
    let front = active(cx);
    let Some(name) = named else {
        return front;
    };
    let holds = |workspace: &Workspace, cx: &App| workspace.holds_page(&name, cx);
    front
        .clone()
        .filter(|target| {
            target
                .workspace
                .upgrade()
                .is_some_and(|workspace| holds(workspace.read(cx), cx))
        })
        .or_else(|| find(None, holds, cx))
        .or(front)
}

/// The window holding a workspace called `name` (any case).
pub fn owner_of_name(name: &str, cx: &App) -> Option<Target> {
    let windows = cx.try_global::<Windows>()?;
    windows
        .entries
        .iter()
        .find(|entry| {
            entry
                .spaces
                .iter()
                .any(|(space, _)| space.eq_ignore_ascii_case(name))
        })
        .map(|entry| entry.target.clone())
}

/// The window a `gsd workspace` command goes to: the one holding the
/// workspace it names (a name taken is refused there) or the folder it
/// opens, else the one in front.
pub fn target_for(command: &gentle_core::workspace_commands::Command, cx: &App) -> Option<Target> {
    use gentle_core::workspace_commands::Command;
    let held = match command {
        Command::OpenTab { root, .. } => owner_of(&workspaces::root_key(root.clone()), None, cx),
        Command::Create { name, root } => owner_of_name(name, cx)
            .or_else(|| owner_of(&workspaces::root_key(root.clone()), None, cx)),
        Command::Switch { name }
        | Command::Rename { name, .. }
        | Command::SetRoot { name, .. }
        | Command::Remove { name, .. } => owner_of_name(name, cx),
        Command::List | Command::Current => None,
    };
    held.or_else(|| active(cx))
}

/// The window a later launch's request goes to: the one holding `folder`,
/// else the one in front.
pub fn target_for_folder(folder: Option<&Path>, cx: &App) -> Option<Target> {
    folder
        .and_then(|folder| owner_of(&workspaces::root_key(folder.to_path_buf()), None, cx))
        .or_else(|| active(cx))
}

/// Every window's workspace but `except`'s (the one asking, which may be
/// in the middle of an update).
pub fn others(except: EntityId, cx: &App) -> Vec<WeakEntity<Workspace>> {
    cx.try_global::<Windows>().map_or_else(Vec::new, |windows| {
        windows
            .entries
            .iter()
            .filter(|entry| entry.id != except)
            .map(|entry| entry.target.workspace.clone())
            .collect()
    })
}

/// Bring `target`'s window forward and run `then` on its workspace there.
pub fn show(
    target: Target,
    then: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    cx: &mut App,
) {
    let _ = target.window.update(cx, |_, window, cx| {
        window.activate_window();
        let _ = target
            .workspace
            .update(cx, |workspace, cx| then(workspace, window, cx));
    });
    cx.activate(true);
}

/// The recent folders every window shares; `None` while no window is
/// registered (each workspace keeps its own then).
pub fn recent_folders(cx: &App) -> Option<Vec<PathBuf>> {
    let windows = cx.try_global::<Windows>()?;
    if windows.entries.is_empty() {
        return None;
    }
    windows
        .settings
        .as_ref()
        .map(|settings| settings.recent_folders.clone())
}

/// A window opened or closed a folder: the recent folders every window
/// shares are now `folders`.
pub fn set_recent_folders(folders: Vec<PathBuf>, cx: &mut App) {
    if is_empty(cx) {
        return;
    }
    if let Some(settings) = registry(cx).settings.as_mut() {
        settings.recent_folders = folders;
    }
}

/// The settings `mine` changed since `reported`, over `shared`: each
/// setting is the one changed last, whichever window changed it (each of
/// the presentation's on its own). The recent folders are kept apart
/// ([`set_recent_folders`]).
fn merge_settings(shared: &mut SavedState, reported: &SavedState, mine: &SavedState) {
    macro_rules! changed {
        ($($field:ident),*) => {$(
            if mine.$field != reported.$field {
                shared.$field = mine.$field.clone();
            }
        )*};
    }
    changed!(
        sidebar,
        tab_layout,
        tabs_sidebar_width,
        files_sidebar_width,
        sidebar_compact,
        tabs_sidebar_hidden
    );
    merge_presentation(
        &mut shared.presentation,
        &reported.presentation,
        &mine.presentation,
    );
}

/// [`merge_settings`] for the presentation: the preset in use and each
/// field of each preset's layout, one by one, so a window that changed one
/// doesn't put back another window's change to another.
fn merge_presentation(
    shared: &mut Option<workspaces::LayoutProfiles>,
    reported: &Option<workspaces::LayoutProfiles>,
    mine: &Option<workspaces::LayoutProfiles>,
) {
    let (Some(shared), Some(reported), Some(mine)) = (shared.as_mut(), reported, mine) else {
        if mine != reported {
            *shared = mine.clone();
        }
        return;
    };
    if mine.active != reported.active {
        shared.active = mine.active;
    }
    for (shared, reported, mine) in [
        (&mut shared.minimal, &reported.minimal, &mine.minimal),
        (&mut shared.expanded, &reported.expanded, &mine.expanded),
    ] {
        macro_rules! changed {
            ($($field:ident),*) => {$(
                if mine.$field != reported.$field {
                    shared.$field = mine.$field.clone();
                }
            )*};
        }
        changed!(
            shortcuts,
            tabs_visible,
            title_utilities,
            original_controls,
            tab_layout,
            workspace_visible,
            tabs_sidebar_hidden,
            sidebar_visible,
            dock,
            tabs_width,
            files_width
        );
    }
}

/// Save the calling window's workspaces (`saved`, its snapshot now) with
/// every other window's: the file never loses another window's. A window
/// that isn't registered saves alone, as one window always did.
pub fn save(saved: SavedState, cx: &mut Context<Workspace>) -> std::io::Result<()> {
    let id = cx.entity_id();
    let windows = registry(cx);
    let Some(entry) = windows.entries.iter_mut().find(|entry| entry.id == id) else {
        // A window closed already handed its workspaces over.
        if windows.used {
            return Ok(());
        }
        return write(&saved, cx);
    };
    let mine = saved.settings();
    let shared = windows.settings.get_or_insert_with(|| mine.clone());
    merge_settings(shared, &entry.reported, &mine);
    entry.reported = mine;
    entry.spaces = names_and_roots(&saved.workspaces);
    entry.saved = saved;
    let all = joined(windows);
    write(&all, cx)
}

/// Every window's last snapshot as one state, with the shared settings.
fn joined(windows: &Windows) -> SavedState {
    let all = windows
        .entries
        .iter()
        .map(|entry| entry.saved.clone())
        .collect();
    let settings = windows.settings.clone().unwrap_or_default();
    SavedState::join(all, &settings)
}

/// The app is quitting and the calling window saved: windows released
/// from now on write nothing.
pub fn quitting(cx: &mut App) {
    registry(cx).quitting = true;
}

/// The calling window closed (its workspace is released), its workspaces
/// last as `saved`. With other windows left they go to the first of them,
/// in the file at once and then live; when it was the last one it saves
/// as before. After the app began quitting it writes nothing.
pub fn release(id: EntityId, saved: SavedState, cx: &mut App) {
    let Some(windows) = cx.try_global::<Windows>() else {
        let _ = write(&saved, cx);
        return;
    };
    let quitting = windows.quitting;
    let used = windows.used;
    let known = windows.entries.iter().any(|entry| entry.id == id);
    crate::features::claude_profile::unbind(id.as_u64());
    let windows = registry(cx);
    windows.entries.retain(|entry| entry.id != id);
    if quitting || (used && !known) {
        return;
    }
    if !known {
        let _ = write(&saved, cx);
        return;
    }
    let Some(heir) = windows.entries.first_mut() else {
        // The last window: what it held is what the file keeps.
        let settings = windows.settings.clone().unwrap_or_else(|| saved.settings());
        let joined = SavedState::join(vec![saved], &settings);
        let _ = write(&joined, cx);
        return;
    };
    let handed = saved.workspaces;
    if handed.is_empty() {
        let all = joined(windows);
        let _ = write(&all, cx);
        return;
    }
    heir.saved.workspaces.extend(handed.iter().cloned());
    heir.spaces.extend(names_and_roots(&handed));
    let target = heir.target.clone();
    let all = joined(windows);
    let _ = write(&all, cx);
    cx.defer(move |cx| {
        let _ = target.window.update(cx, |_, window, cx| {
            let _ = target
                .workspace
                .update(cx, |workspace, cx| workspace.adopt(handed, window, cx));
        });
    });
}

/// Window `closed` is gone: its workspaces go where [`release`] sends them,
/// as it last had them, before its views are released.
pub fn closed(closed: gpui_kit::WindowId, cx: &mut App) {
    let Some((id, workspace, saved)) = cx.try_global::<Windows>().and_then(|windows| {
        let entry = windows
            .entries
            .iter()
            .find(|entry| entry.target.window.window_id() == closed)?;
        Some((
            entry.id,
            entry.target.workspace.clone(),
            entry.saved.clone(),
        ))
    }) else {
        return;
    };
    let saved = workspace
        .upgrade()
        .map_or(saved, |workspace| workspace.read(cx).snapshot(cx));
    release(id, saved, cx);
}

fn write(state: &SavedState, cx: &App) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(file) = cx.try_global::<Windows>().and_then(|w| w.file.clone()) {
        return workspaces::save_to(&file, state);
    }
    let _ = cx;
    workspaces::save(state)
}

/// Tests write to `file` instead of the user's `workspaces.json`.
#[cfg(test)]
pub fn write_to(file: PathBuf, cx: &mut App) {
    registry(cx).file = Some(file);
}
