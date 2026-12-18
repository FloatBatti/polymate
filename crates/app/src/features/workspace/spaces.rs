//! Named workspaces: create, switch, rename, delete, branch switching.

use super::*;
use crate::shared::language;

impl Workspace {
    /// Use Claude profile `id` (`None`: the default one) for the agents of
    /// workspace `index`; tabs started from now on use it.
    pub(super) fn set_space_profile(
        &mut self,
        index: usize,
        id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = id.filter(|id| id != crate::features::claude_profile::DEFAULT);
        let Some(space) = self.spaces.get_mut(index) else {
            return;
        };
        if space.claude_profile != id {
            space.claude_profile = id;
            // Rebinds the profiles too.
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// The shown workspace; `None` before the first one is created (no saved
    /// workspace and no folder at launch: the explorer asks for one).
    pub(super) fn space(&self) -> Option<&Space> {
        self.spaces.get(self.current)
    }

    pub(super) fn space_mut(&mut self) -> Option<&mut Space> {
        self.spaces.get_mut(self.current)
    }

    /// With no workspace open a new tab has no folder: the explorer opens
    /// (unless it already shows) to choose one. Whether there was none.
    pub(super) fn ask_for_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.spaces.is_empty() {
            return false;
        }
        if !matches!(self.overlay, Some((Overlay::Explorer(_), _))) {
            self.open_explorer(window, cx);
        }
        true
    }

    pub(super) fn push_space(
        &mut self,
        name: Option<String>,
        root: PathBuf,
        cx: &Context<Self>,
    ) -> usize {
        let base = name.unwrap_or_else(|| ui::split_path(&root).1);
        let name = self.unique_name(None, &base, cx);
        self.spaces.push(Space::new(name, root));
        self.spaces.len() - 1
    }

    /// `base`, or with a number when a workspace of any window (but this
    /// window's `except`) has that name already: a name is unique in the
    /// whole app, so a command naming a workspace finds that one.
    pub(super) fn unique_name(
        &self,
        except: Option<usize>,
        base: &str,
        cx: &Context<Self>,
    ) -> String {
        let elsewhere = crate::features::windows::names_elsewhere(cx.entity_id(), cx);
        let here = self
            .spaces
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != except)
            .map(|(_, s)| s.name.as_str());
        workspaces::unique_name(here.chain(elsewhere.iter().map(String::as_str)), base)
    }

    /// What a launch shows once the saved workspaces are restored: the one
    /// rooted at `folder` (the command-line argument, created when new),
    /// else the one shown last; `prompt` opens in a new agent tab there.
    /// With neither a saved workspace nor a folder none is created: the
    /// explorer opens to choose one (a prompt opens in the launch folder,
    /// which becomes the first workspace).
    pub(super) fn show_launch(
        &mut self,
        folder: Option<PathBuf>,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = match folder {
            Some(folder) => match self.spaces.iter().position(|s| s.root == folder) {
                Some(index) => index,
                None => self.push_space(None, folder, cx),
            },
            None if self.spaces.is_empty() => {
                match prompt {
                    Some(prompt) => {
                        let root = self.root();
                        self.open_tab(PaneKind::Agent, root, Some(prompt), None, window, cx);
                    }
                    None => self.open_explorer(window, cx),
                }
                return;
            }
            None => self.current,
        };
        self.current = target;
        // The shown workspace wins a shared folder: before any tab starts.
        self.rebind(cx);
        if let Some(prompt) = prompt {
            let root = self.spaces[target].root.clone();
            self.open_tab(PaneKind::Agent, root, Some(prompt), None, window, cx);
        } else {
            let active = self.spaces[target].active;
            self.activate(active, window, cx);
        }
        self.spaces[target].last_active = workspaces::now();
        self.remember_folder(self.spaces[target].root.clone(), cx);
    }

    /// `root` was opened or closed as a workspace: it heads the recent
    /// folders (saved with the workspaces), which every window shares.
    fn remember_folder(&mut self, root: PathBuf, cx: &mut App) {
        if let Some(shared) = crate::features::windows::recent_folders(cx) {
            self.recent_folders = shared;
        }
        gentle_core::workspaces::remember_folder(
            &mut self.recent_folders,
            workspaces::root_key(root),
        );
        crate::features::windows::set_recent_folders(self.recent_folders.clone(), cx);
    }

    /// The recent folders that still exist, most recent first, as every
    /// window shares them. One gone from disk stays remembered (an unplugged
    /// drive may come back).
    pub(super) fn recent_folders(&self, cx: &App) -> Vec<PathBuf> {
        crate::features::windows::recent_folders(cx)
            .unwrap_or_else(|| self.recent_folders.clone())
            .into_iter()
            .filter(|folder| folder.is_dir())
            .collect()
    }

    /// [`Self::recent_folders`] without those a workspace is open at: the
    /// palette lists the open workspaces already.
    pub(super) fn recent_folders_without_workspace(&self, cx: &App) -> Vec<PathBuf> {
        self.recent_folders(cx)
            .into_iter()
            .filter(|folder| {
                workspaces::find_root(self.spaces.iter().map(|s| &s.root), folder).is_none()
            })
            .collect()
    }

    /// A click on a workspace's row: switch to it; when it is the shown one
    /// while a machine is selected, make it the selection again. A tab of
    /// this computer comes back when it has one, and the keyboard returns
    /// to the window, so ⌘O, ⌘T and the other shortcuts act here.
    pub(super) fn select_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index != self.current {
            self.switch_workspace(index, window, cx);
            return;
        }
        let space = &self.spaces[index];
        let shown_remote = space
            .tabs
            .get(space.active)
            .is_some_and(|tab| self.tab_machine(&tab.state, cx).is_some());
        let local = space
            .tabs
            .iter()
            .rposition(|tab| self.tab_machine(&tab.state, cx).is_none());
        match local {
            Some(local) if shown_remote => self.activate(local, window, cx),
            _ => self.focus_active(window, cx),
        }
        self.selected_machine = None;
        cx.notify();
    }

    pub(super) fn switch_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.spaces.len() {
            return;
        }
        self.close_popups(window, cx);
        // Selection belongs to the shown workspace; it does not survive a switch.
        self.clear_tab_selection(cx);
        // A rename left by switching keeps its name, like a blur.
        self.finish_workspace_rename(true, window, cx);
        let changed = index != self.current;
        self.current = index;
        // The shown workspace wins a shared folder: before activating starts
        // any of its tabs.
        self.rebind(cx);
        if !self.spaces[index].tabs.is_empty() {
            let active = self.spaces[index].active;
            self.activate(active, window, cx);
        } else {
            // An empty workspace has no pane to own the keyboard: keep the
            // root handle focused so the window-level shortcuts stay
            // reachable there.
            self.focus_active(window, cx);
            // It is the selection now, not a machine.
            self.selected_machine = None;
        }
        self.spaces[index].last_active = workspaces::now();
        self.remember_folder(self.spaces[index].root.clone(), cx);
        if changed {
            cx.emit(WorkspaceEvent::RootChanged(self.spaces[index].root.clone()));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Next / previous workspace in sidebar order, wrapping around; with
    /// zero or one workspace nothing changes.
    pub(super) fn step_workspace(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = vec![true; self.spaces.len()];
        if let Some(index) = gentle_core::workspaces::step(&all, self.current, forward) {
            self.switch_workspace(index, window, cx);
        }
    }

    /// Workspace `n` (1-based) in sidebar order; 9 is the last one. Nothing
    /// happens when there is no such workspace.
    pub(super) fn go_to_workspace(
        &mut self,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = if n == 9 {
            self.spaces.len().saturating_sub(1)
        } else {
            n.saturating_sub(1)
        };
        self.switch_workspace(index, window, cx);
    }

    pub(super) fn create_workspace(
        &mut self,
        name: Option<String>,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The first workspace is at the index shown before it existed, so
        // switching to it is no change: the Files sidebar, rooted at the
        // launch folder until now, is told here.
        let first = self.spaces.is_empty();
        let index = self.push_space(name.filter(|n| !n.trim().is_empty()), root, cx);
        self.switch_workspace(index, window, cx);
        if first {
            cx.emit(WorkspaceEvent::RootChanged(self.spaces[index].root.clone()));
        }
    }

    /// Open a new tab in a specific workspace, using its root rather than
    /// the working directory of a previously focused agent.
    pub(super) fn open_workspace_tab(
        &mut self,
        index: usize,
        kind: PaneKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workspace_tab_in(index, kind, None, window, cx);
    }

    /// [`Self::open_workspace_tab`] working in `cwd` instead of the
    /// workspace's folder.
    pub(super) fn open_workspace_tab_in(
        &mut self,
        index: usize,
        kind: PaneKind,
        cwd: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.spaces.get_mut(index) else {
            return;
        };
        space.sidebar_expanded = true;
        let cwd = cwd.unwrap_or_else(|| space.root.clone());
        if index != self.current {
            self.switch_workspace(index, window, cx);
        }
        self.open_tab(kind, cwd, None, None, window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Point the shown workspace at another folder: the sidebar re-roots on
    /// [`WorkspaceEvent::RootChanged`] and new tabs open there. Open tabs
    /// keep their own folders.
    pub(super) fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let Some(space) = self.space_mut() else {
            return;
        };
        if space.root == root || !root.is_dir() {
            return;
        }
        space.root = root.clone();
        // Rebinds the profiles before anyone hears of the new root.
        self.schedule_save(cx);
        cx.emit(WorkspaceEvent::RootChanged(root));
        cx.notify();
    }

    /// The Files sidebar's search field: the palette's file finder.
    pub fn search_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(Category::Files, window, cx);
    }

    /// The sidebar header: pick a folder, [`Self::set_root`] to it and move
    /// the focused agent there too, so the files shown are the ones it works
    /// on. An agent with a conversation asks first (it restarts fresh).
    /// With a pane of another machine focused, that machine's explorer
    /// instead, to show another of its folders in the tab
    /// ([`Self::browse_focused_machine`]).
    pub fn choose_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(fingerprint) = self.focused_machine(cx) {
            self.browse_focused_machine(fingerprint, window, cx);
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(language::text(cx, "workspace.open_folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.pop() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.move_root(path, window, cx));
        })
        .detach();
    }

    /// [`Self::choose_root`]'s pick: the sidebar and the focused agent follow
    /// `root`, after a confirmation when the agent would lose a conversation.
    fn move_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focused_pane();
        // A canvas's agent floats in it instead of being the pane's.
        let canvas = focused.and_then(|id| self.canvas_view(id).map(|view| (id, view)));
        let agent = focused
            .and_then(|id| self.panes.get(&id))
            .and_then(|pane| pane.session.clone())
            .or_else(|| {
                canvas
                    .as_ref()
                    .and_then(|(_, view)| view.read(cx).agent_session())
            })
            .filter(|session| *session.read(cx).cwd() != root);
        if !agent
            .as_ref()
            .is_some_and(|agent| agent.read(cx).has_conversation())
        {
            self.commit_root(root, agent, canvas, window, cx);
            return;
        }
        let folder = ui::split_path(&root).1;
        let title = format!(
            "{} \u{201c}{folder}\u{201d}?",
            language::text(cx, "workspace.move_agent.title.prefix")
        );
        let description = language::text(cx, "workspace.move_agent.why");
        let this = cx.entity().downgrade();
        let cancel_label = language::text(cx, "dialog.cancel");
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (this, agent, canvas, root) =
                (this.clone(), agent.clone(), canvas.clone(), root.clone());
            alert
                .title(title.clone())
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.move_agent.ok"))
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (agent, canvas, root) = (agent.clone(), canvas.clone(), root.clone());
                    let _ = this.update(cx, |this, cx| {
                        this.commit_root(root, agent, canvas, window, cx)
                    });
                    true
                })
        });
    }

    /// Move the sidebar, the focused `canvas` pane (where its agent starts)
    /// and `agent` to `root`. The workspace's root (and with it the profile
    /// bindings) moves first, so the agent restarts in `root` with its
    /// workspace's Claude profile.
    fn commit_root(
        &mut self,
        root: PathBuf,
        agent: Option<Entity<SessionView>>,
        canvas: Option<(PaneId, Entity<CanvasView>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_root(root.clone(), cx);
        if let Some((id, view)) = canvas {
            view.update(cx, |view, _| view.set_cwd(root.clone()));
            if let Some(pane) = self.panes.get_mut(&id) {
                pane.cwd = root.clone();
            }
            // Saved even when the sidebar already shows `root`.
            self.schedule_save(cx);
        }
        if let Some(agent) = agent {
            agent.update(cx, |agent, cx| agent.change_cwd(root, window, cx));
        }
    }

    /// Claude profile `id` was removed: the workspaces that used it go back
    /// to the default profile, so a profile made later with the same name
    /// does not take them over.
    pub(super) fn forget_profile(&mut self, id: &str, cx: &mut Context<Self>) {
        if clear_profile(&mut self.spaces, id) {
            // Rebinds the profiles too.
            self.schedule_save(cx);
            cx.notify();
        }
    }

    pub(super) fn rename_workspace(&mut self, index: usize, name: String, cx: &mut Context<Self>) {
        let name = self.unique_name(Some(index), &name, cx);
        if let Some(space) = self.spaces.get_mut(index) {
            space.name = name;
        }
        self.schedule_save(cx);
        cx.notify();
    }

    pub(super) fn confirm_delete_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self.spaces.get(index) else {
            return;
        };
        if self.spaces.len() < 2 {
            return;
        }
        let title = format!(
            "{} \u{201c}{}\u{201d}?",
            language::text(cx, "workspace.delete.title.prefix"),
            space.name
        );
        let tabs = space.tabs.len();
        let description = format!(
            "{} {tabs} {} {}",
            language::text(cx, "workspace.delete.tabs.prefix"),
            language::text(
                cx,
                if tabs == 1 {
                    "workspace.delete.tabs.one"
                } else {
                    "workspace.delete.tabs.other"
                }
            ),
            language::text(cx, "workspace.delete.tabs.suffix")
        );
        let this = cx.entity().downgrade();
        let cancel_label = language::text(cx, "dialog.cancel");
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            alert
                .title(title.clone())
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.menu.delete"))
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.delete_workspace(index, window, cx));
                    true
                })
        });
    }

    pub(super) fn delete_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.spaces.len() || self.spaces.len() < 2 {
            return;
        }
        self.delete_any_workspace(index, window, cx);
    }

    /// [`Self::delete_workspace`], also this window's last one: another
    /// window holds more (`gsd workspace remove`), and this one shows its
    /// empty state.
    pub(super) fn delete_any_workspace(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.spaces.len() {
            return;
        }
        let root = self.spaces[index].root.clone();
        self.remove_space(index, window, cx);
        self.remember_folder(root, cx);
    }

    /// Take workspace `index` out of this window: its panes close (an agent
    /// this machine's server runs is left running there, detached, as "Leave
    /// running in background" leaves it; a tab not built yet never attached;
    /// dropping any other session drops its PiProcess, which shuts the
    /// backend down). The shown one gives way to the one used before it; the
    /// last one leaves the window empty.
    fn remove_space(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popups(window, cx);
        self.finish_workspace_rename(false, window, cx);
        if index == self.current && self.spaces.len() > 1 {
            let next = self.previous_workspace(index).unwrap_or(0);
            self.switch_workspace(next, window, cx);
        }
        let space = self.spaces.remove(index);
        self.forget_closed_in(index);
        for tab in space.tabs {
            for pane in tab.leaves() {
                if let Some(agent) = self.pane_agent(pane, cx) {
                    agent.update(cx, |agent, _| agent.leave_running());
                }
                self.drop_pane(pane, cx);
            }
        }
        if self.current > index {
            self.current -= 1;
        }
        // Workspace-indexed state follows the shift, or goes with the workspace.
        self.tab_selection = self.tab_selection.take().and_then(|sel| {
            let moved =
                gentle_core::workspaces::adjust_workspace_index_after_delete(sel.space, index);
            super::tab_panel::remap_selection_space(Some(sel), moved)
        });
        if self.spaces.is_empty() {
            // Nothing left to show: the empty window, its keys still in reach.
            self.current = 0;
            self.focus_active(window, cx);
            cx.emit(WorkspaceEvent::RootChanged(self.root()));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// The workspaces another window handed over (it closed), after this
    /// window's own, their tabs restored as saved and built when shown. A
    /// window that had none shows the first of them. A name a workspace of
    /// any window has already gets a number.
    pub(crate) fn adopt(
        &mut self,
        saved: Vec<SavedWorkspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if saved.is_empty() {
            return;
        }
        let first = self.spaces.len();
        let mut restored = Vec::new();
        for workspace in saved {
            let (mut space, tabs) = Space::from_saved(workspace);
            space.name = self.unique_name(None, &space.name, cx);
            self.spaces.push(space);
            restored.push(tabs);
        }
        self.restore_tabs_at(first, restored);
        if first == 0 {
            if matches!(self.overlay, Some((Overlay::Explorer(_), _))) {
                self.close_overlay(window, cx);
            }
            self.switch_workspace(0, window, cx);
            cx.emit(WorkspaceEvent::RootChanged(self.spaces[0].root.clone()));
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// "Open in new window": move workspace `index` to a window of its own,
    /// asking first when work running in it would stop or something in it
    /// would be dropped (browser cards, other machines' tabs, hand-offs
    /// waiting for their answer). The answer moves the workspace it was
    /// asked about, wherever it is by then, or nothing when it is gone.
    pub(super) fn confirm_open_in_new_window(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(running) = self.space_running_work(index, cx) else {
            return;
        };
        let dropped = self.dropped_in(&self.space_panes(index), None, cx);
        if !running.interrupts() && !dropped.any() {
            self.open_in_new_window(index, window, cx);
            return;
        }
        let root = self.spaces[index].root.clone();
        let description = dropped.describe(language::text(cx, "workspace.new_window.restarts"), cx);
        let this = cx.entity().downgrade();
        let cancel_label = language::text(cx, "dialog.cancel");
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            let root = root.clone();
            alert
                .title(language::text(cx, "workspace.new_window.title"))
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.new_window.ok"))
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.open_root_in_new_window(&root, window, cx)
                    });
                    true
                })
        });
    }

    /// The confirmed move: the workspace rooted at `root`, wherever the
    /// list has it now; nothing when it is gone.
    pub(super) fn open_root_in_new_window(
        &mut self,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.spaces.iter().position(|s| s.root == root) {
            self.open_in_new_window(index, window, cx);
        }
    }

    /// Move workspace `index` to a new window: it leaves this one and opens
    /// there with its tabs as saved (a window's views can't be shown in
    /// another, so they open again): agents go on with their conversation,
    /// agents this machine's server runs keep running and are followed
    /// again, terminals start a new shell. Another machine's tabs and
    /// browser cards, never saved, stay behind closed. When the new window
    /// doesn't open the workspace comes back here, as saved, and a notice
    /// says so: it is never lost.
    pub(super) fn open_in_new_window(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.spaces.len() {
            return;
        }
        let Some(saved) = self.snapshot(cx).workspaces.into_iter().nth(index) else {
            return;
        };
        self.remove_space(index, window, cx);
        let state = SavedState {
            workspaces: vec![saved.clone()],
            ..SavedState::default()
        };
        let here = window.window_handle();
        let this = cx.entity().downgrade();
        cx.defer(move |cx| {
            if crate::features::windows::open(state, cx) {
                return;
            }
            let _ = here.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.adopt(vec![saved], window, cx);
                    let note = language::text(cx, "workspace.new_window.failed");
                    window.push_notification(Notification::warning(note), cx);
                });
            });
        });
    }

    /// Show the workspace rooted at `folder` and run `then` on the
    /// workspace showing it: in the window that holds it, brought forward,
    /// else in this one (creating it when new). A workspace lives in one
    /// window only.
    pub(super) fn open_folder(
        &mut self,
        folder: PathBuf,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = workspaces::root_key(folder);
        let shown = folder.clone();
        let then = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.show_folder(shown, window, cx);
            then(this, window, cx);
        };
        if let Some(then) = self.send_to_owner(&folder, then, cx) {
            then(self, window, cx);
        }
    }

    /// When another window holds a workspace rooted at `folder`, bring it
    /// forward and run `then` there (`None`); otherwise `then` comes back to
    /// run here.
    pub(super) fn send_to_owner<F>(
        &self,
        folder: &Path,
        then: F,
        cx: &mut Context<Self>,
    ) -> Option<F>
    where
        F: FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    {
        let folder = workspaces::root_key(folder.to_path_buf());
        if workspaces::find_root(self.spaces.iter().map(|s| &s.root), &folder).is_some() {
            return Some(then);
        }
        let Some(owner) = crate::features::windows::owner_of(&folder, Some(cx.entity_id()), cx)
        else {
            return Some(then);
        };
        // After this update: the other window can't be entered from inside it.
        cx.defer(move |cx| crate::features::windows::show(owner, then, cx));
        None
    }

    /// The workspace shown last before `index`: where deleting `index`
    /// switches to. `None` when it is the only one.
    pub(super) fn previous_workspace(&self, index: usize) -> Option<usize> {
        (0..self.spaces.len())
            .filter(|i| *i != index)
            .max_by_key(|i| self.spaces[*i].last_active)
    }

    /// Drag a workspace row in the vertical sidebar to reorder workspaces.
    /// The shown workspace is tracked by identity and every
    /// workspace-indexed state is remapped (dropped when it has no new
    /// index). Open menus and the badge picker close, since they hold
    /// workspace indexes.
    pub(super) fn move_workspace(
        &mut self,
        from: usize,
        to: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == to || from >= self.spaces.len() || to >= self.spaces.len() {
            return;
        }
        self.close_popups(window, cx);
        let order = gentle_core::workspaces::reorder_workspaces(self.spaces.len(), from, to);
        let remap = gentle_core::workspaces::workspace_index_remap(&order);

        let mut old: Vec<Option<Space>> = self.spaces.drain(..).map(Some).collect();
        self.spaces = order
            .iter()
            .filter_map(|old_index| old.get_mut(*old_index).and_then(Option::take))
            .collect();

        self.current = remap.get(self.current).copied().unwrap_or(0);
        self.workspace_rename = self.workspace_rename.take().and_then(|mut rename| {
            rename.index = *remap.get(rename.index)?;
            Some(rename)
        });
        self.closed
            .retain_mut(|closed| match remap.get(closed.space) {
                Some(new) => {
                    closed.space = *new;
                    true
                }
                None => false,
            });
        let selection_space = self
            .tab_selection
            .as_ref()
            .and_then(|sel| remap.get(sel.space).copied());
        self.tab_selection =
            super::tab_panel::remap_selection_space(self.tab_selection.take(), selection_space);
        self.schedule_save(cx);
        cx.notify();
    }

    pub(super) fn confirm_switch_branch(
        &mut self,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.root();
        let title = format!(
            "{} \u{201c}{branch}\u{201d}?",
            language::text(cx, "workspace.branch_switch.title.prefix")
        );
        let description = format!(
            "{} {branch} {} {}. {}",
            language::text(cx, "workspace.branch_switch.why.prefix"),
            language::text(cx, "workspace.branch_switch.why.in"),
            ui::split_path(&root).1,
            language::text(cx, "workspace.branch_switch.why.suffix")
        );
        let this = cx.entity().downgrade();
        let cancel_label = language::text(cx, "dialog.cancel");
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (this, root, branch) = (this.clone(), root.clone(), branch.clone());
            alert
                .title(title.clone())
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.branch_switch.ok"))
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (root, branch) = (root.clone(), branch.clone());
                    let _ = this.update(cx, |_, cx| {
                        cx.spawn_in(window, async move |_, cx| {
                            let label = branch.clone();
                            let result = cx
                                .background_executor()
                                .spawn(async move {
                                    crate::features::palette::switch_branch(&root, &branch)
                                })
                                .await;
                            let _ = cx.update(|window, cx| {
                                let note = match result {
                                    Ok(()) => Notification::success(format!(
                                        "{} {label}",
                                        language::text(cx, "workspace.branch_switched.prefix")
                                    )),
                                    Err(message) => Notification::error(message),
                                };
                                window.push_notification(note, cx);
                            });
                        })
                        .detach();
                    });
                    true
                })
        });
    }

    // ── Panes ───────────────────────────────────────────────────────────────
}

/// Every workspace in `spaces` on Claude profile `id` goes back to the
/// default one; whether any did.
fn clear_profile(spaces: &mut [Space], id: &str) -> bool {
    let mut cleared = false;
    for space in spaces
        .iter_mut()
        .filter(|space| space.claude_profile.as_deref() == Some(id))
    {
        space.claude_profile = None;
        cleared = true;
    }
    cleared
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use gpui_kit::{Entity, TestAppContext, WindowHandle};

    use super::super::tab_panel::tests::with_workspace;
    use super::{
        ExplorerEvent, NewTab, NewTerminalTab, NextAgent, NextWorkspace, Overlay, PaneKind,
        PaneTree, PrevAgent, PrevWorkspace, SavedPane, SavedTab, Space, Tab, TabState, Workspace,
        WorkspaceEvent, clear_profile, workspaces,
    };
    use crate::features::claude_profile::{DEFAULT, bound_here};

    fn on_profile(name: &str, root: PathBuf, profile: Option<&str>) -> Space {
        let mut space = Space::new(name.into(), root);
        space.claude_profile = profile.map(str::to_string);
        space
    }

    /// A folder of its own under the system temp dir, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gentle-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(workspaces::root_key(path))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    fn explorer_open(ws: &Workspace) -> bool {
        matches!(ws.overlay, Some((Overlay::Explorer(_), _)))
    }

    /// No saved workspace and no folder: none is created, the explorer
    /// opens on the launch folder, and the empty list is what gets saved,
    /// so the next launch opens the explorer again.
    #[gpui::test]
    fn a_launch_without_workspaces_opens_the_explorer(cx: &mut TestAppContext) {
        with_workspace(cx, Vec::new(), 0, |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            assert!(ws.spaces.is_empty(), "no workspace is created");
            assert!(explorer_open(ws), "the explorer opens");
            assert_eq!(ws.active_cwd(cx), crate::cli::default_cwd());
            assert_eq!(ws.root(), crate::cli::default_cwd());
            assert!(ws.tab().is_none());
            assert!(ws.panes.is_empty());
            assert!(ws.snapshot(cx).workspaces.is_empty(), "an empty list saves");
        });
    }

    /// Closing the explorer leaves the empty state; a new tab there has no
    /// folder, so the explorer opens again and nothing is created.
    #[gpui::test]
    fn without_a_workspace_a_new_tab_asks_for_a_folder(cx: &mut TestAppContext) {
        with_workspace(cx, Vec::new(), 0, |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            ws.close_overlay(window, cx);
            assert!(ws.overlay.is_none());
            assert!(ws.spaces.is_empty());
            ws.on_new_tab(&NewTab, window, cx);
            assert!(explorer_open(ws), "⌘T opens the explorer");
            // Again while it shows: it stays open.
            ws.on_new_terminal_tab(&NewTerminalTab, window, cx);
            assert!(explorer_open(ws));
            assert!(ws.spaces.is_empty());
            assert!(ws.panes.is_empty());
        });
    }

    /// Choosing a folder in the explorer creates the first workspace there,
    /// with the tab asked for, and the Files sidebar is told its root.
    #[gpui::test]
    fn choosing_a_folder_creates_the_first_workspace(cx: &mut TestAppContext) {
        let folder = Folder::new("first-workspace");
        type Captured = (Entity<Workspace>, WindowHandle<gpui_kit::base::Root>);
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            let handle = window.window_handle().downcast().unwrap();
            *out.borrow_mut() = Some((cx.entity(), handle));
        });
        let (workspace, _) = captured.borrow_mut().take().unwrap();
        let roots: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
        let seen = roots.clone();
        cx.update(|cx| {
            cx.subscribe(&workspace, move |_, event: &WorkspaceEvent, _| {
                if let WorkspaceEvent::RootChanged(root) = event {
                    seen.borrow_mut().push(root.clone());
                }
            })
            .detach();
            let Some((Overlay::Explorer(view), _)) = &workspace.read(cx).overlay else {
                panic!("the explorer must be open");
            };
            let chosen = folder.0.clone();
            view.clone()
                .update(cx, |_, cx| cx.emit(ExplorerEvent::OpenTerminal(chosen)));
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.spaces[ws.current].root, folder.0);
            assert_eq!(ws.spaces[ws.current].tabs.len(), 1);
            assert!(ws.focused_pane().is_some());
            assert!(ws.overlay.is_none());
            assert_eq!(ws.snapshot(cx).workspaces.len(), 1);
        });
        assert_eq!(roots.borrow().as_slice(), std::slice::from_ref(&folder.0));
    }

    /// Open here (⌘↵) in the explorer opens Gentle Shell in that folder: a
    /// new workspace comes with an agent tab, shown; choosing the same folder
    /// again shows that agent instead of opening a second one.
    #[gpui::test]
    fn open_here_opens_an_agent_in_the_folder(cx: &mut TestAppContext) {
        let folder = Folder::new("open-here");
        // A folder that's gone, so the agent starts no backend.
        let chosen = folder.0.join("gone");
        type Captured = Entity<Workspace>;
        let captured: Rc<RefCell<Option<Captured>>> = Rc::default();
        let out = captured.clone();
        with_workspace(cx, Vec::new(), 0, move |_, _, cx| {
            *out.borrow_mut() = Some(cx.entity());
        });
        let workspace = captured.borrow_mut().take().unwrap();
        for _ in 0..2 {
            cx.update(|cx| {
                let window = cx.windows()[0];
                window
                    .update(cx, |_, window, cx| {
                        workspace.update(cx, |ws, cx| ws.open_explorer(window, cx))
                    })
                    .unwrap();
                let Some((Overlay::Explorer(view), _)) = &workspace.read(cx).overlay else {
                    panic!("the explorer must be open");
                };
                let chosen = chosen.clone();
                view.clone()
                    .update(cx, |_, cx| cx.emit(ExplorerEvent::OpenAgent(chosen)));
            });
            cx.run_until_parked();
            cx.read(|cx| {
                let ws = workspace.read(cx);
                assert_eq!(ws.spaces.len(), 1);
                assert_eq!(ws.spaces[ws.current].tabs.len(), 1, "one agent, never two");
                let pane = ws.focused_pane().expect("the agent is shown");
                assert_eq!(ws.panes[&pane].item.kind, PaneKind::Agent);
                assert!(ws.overlay.is_none());
            });
        }
    }

    /// A tab opened with its own folder while no workspace is open (a file
    /// from the explorer, a resumed session, a setup terminal) makes that
    /// folder the first workspace.
    #[gpui::test]
    fn a_tab_opened_without_a_workspace_creates_one_at_its_folder(cx: &mut TestAppContext) {
        let folder = Folder::new("tab-folder");
        let root = folder.0.clone();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            ws.open_tab(PaneKind::Terminal, root.clone(), None, None, window, cx);
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.current, 0);
            assert_eq!(ws.spaces[ws.current].root, root);
            assert_eq!(ws.spaces[ws.current].tabs.len(), 1);
            assert!(ws.focused_pane().is_some());
        });
    }

    /// With a saved workspace and no folder, the one shown last comes back
    /// and nothing opens over it.
    #[gpui::test]
    fn a_launch_restores_the_workspace_shown_last(cx: &mut TestAppContext) {
        let spaces = vec![
            Space::new("A".into(), std::env::temp_dir()),
            Space::new("B".into(), std::env::temp_dir()),
        ];
        with_workspace(cx, spaces, 1, |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.current, 1);
            assert!(ws.overlay.is_none());
        });
    }

    /// Showing a workspace and deleting one remember their folders, most
    /// recent first, and save them. A folder gone from disk stays remembered
    /// but isn't offered; the palette leaves out folders with a workspace.
    #[gpui::test]
    fn opened_and_closed_workspace_folders_are_remembered(cx: &mut TestAppContext) {
        let a = Folder::new("recent-a");
        let b = Folder::new("recent-b");
        let c = Folder::new("recent-c");
        let (a, b, c) = (a.0.clone(), b.0.clone(), c.0.clone());
        let spaces = vec![
            Space::new("A".into(), a.clone()),
            Space::new("B".into(), b.clone()),
            Space::new("C".into(), c.clone()),
        ];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            assert!(ws.snapshot(cx).recent_folders.is_empty());
            ws.switch_workspace(1, window, cx);
            ws.switch_workspace(2, window, cx);
            // Shown again: still once, first.
            ws.switch_workspace(1, window, cx);
            ws.switch_workspace(2, window, cx);
            ws.delete_workspace(0, window, cx);
            let remembered = vec![a.clone(), c.clone(), b.clone()];
            assert_eq!(ws.snapshot(cx).recent_folders, remembered);
            assert_eq!(ws.recent_folders(cx), remembered);
            assert_eq!(
                ws.recent_folders_without_workspace(cx),
                std::slice::from_ref(&a)
            );

            std::fs::remove_dir(&b).unwrap();
            assert_eq!(ws.recent_folders(cx), [a.clone(), c.clone()]);
            assert_eq!(ws.snapshot(cx).recent_folders, remembered);
        });
    }

    /// A launch remembers the folder it shows.
    #[gpui::test]
    fn a_launch_remembers_the_folder_it_shows(cx: &mut TestAppContext) {
        let folder = Folder::new("launch-recent");
        let root = folder.0.clone();
        let spaces = vec![Space::new("A".into(), root.clone())];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            ws.show_launch(None, None, window, cx);
            assert_eq!(ws.snapshot(cx).recent_folders, std::slice::from_ref(&root));
        });
    }

    /// A folder argument still selects its workspace, creating it when new.
    #[gpui::test]
    fn a_launch_with_a_folder_shows_its_workspace(cx: &mut TestAppContext) {
        let folder = Folder::new("launch-folder");
        let root = folder.0.clone();
        let spaces = vec![Space::new("A".into(), std::env::temp_dir())];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            ws.show_launch(Some(root.clone()), None, window, cx);
            assert_eq!(ws.spaces.len(), 2);
            assert_eq!(ws.current, 1);
            assert_eq!(ws.spaces[ws.current].root, root);
            assert!(ws.overlay.is_none());
        });
        drop(folder);
        // The same with none saved.
        let folder = Folder::new("launch-folder-alone");
        let root = folder.0.clone();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            ws.show_launch(Some(root.clone()), None, window, cx);
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.spaces[ws.current].root, root);
            assert!(ws.overlay.is_none());
        });
    }

    fn spaces(names: &[&str]) -> Vec<Space> {
        names
            .iter()
            .map(|name| Space::new(name.to_string(), std::env::temp_dir()))
            .collect()
    }

    /// Next / previous workspace follow the sidebar's order and wrap at
    /// both ends; workspace N goes to the Nth (9: the last), and a number
    /// past the last one changes nothing.
    #[gpui::test]
    fn moving_between_workspaces_wraps_in_sidebar_order(cx: &mut TestAppContext) {
        with_workspace(cx, spaces(&["A", "B", "C"]), 0, |ws, window, cx| {
            let mut seen = Vec::new();
            for _ in 0..3 {
                ws.on_next_workspace(&NextWorkspace, window, cx);
                seen.push(ws.current);
            }
            assert_eq!(seen, [1, 2, 0]);
            seen.clear();
            for _ in 0..3 {
                ws.on_prev_workspace(&PrevWorkspace, window, cx);
                seen.push(ws.current);
            }
            assert_eq!(seen, [2, 1, 0]);
            ws.go_to_workspace(2, window, cx);
            assert_eq!(ws.current, 1);
            ws.go_to_workspace(9, window, cx);
            assert_eq!(ws.current, 2);
            ws.go_to_workspace(5, window, cx);
            assert_eq!(ws.current, 2, "there is no fifth workspace");
            assert_eq!(ws.spaces.len(), 3);
            assert!(ws.overlay.is_none());
        });
    }

    /// With one workspace, or none, moving between workspaces does nothing:
    /// no switch, no explorer, nothing created.
    #[gpui::test]
    fn moving_between_workspaces_needs_two(cx: &mut TestAppContext) {
        with_workspace(cx, spaces(&["A"]), 0, |ws, window, cx| {
            ws.on_next_workspace(&NextWorkspace, window, cx);
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            ws.go_to_workspace(9, window, cx);
            assert_eq!((ws.current, ws.spaces.len()), (0, 1));
            assert!(ws.overlay.is_none());
        });
        with_workspace(cx, Vec::new(), 0, |ws, window, cx| {
            ws.on_next_workspace(&NextWorkspace, window, cx);
            ws.on_prev_workspace(&PrevWorkspace, window, cx);
            ws.on_next_agent(&NextAgent, window, cx);
            ws.on_prev_agent(&PrevAgent, window, cx);
            for n in 1..=9 {
                ws.go_to_workspace(n, window, cx);
            }
            assert!(ws.spaces.is_empty());
            assert!(ws.overlay.is_none(), "no explorer opens");
            assert!(ws.panes.is_empty());
        });
    }

    /// The agent tabs of the shown workspace are the ones whose focused pane
    /// is an agent, as the sidebar marks them, built or not: terminals,
    /// files, canvases and a split whose focused pane is a terminal are not.
    /// With no agent besides the shown tab, next / previous agent stay.
    #[gpui::test]
    fn agent_tabs_are_the_ones_showing_an_agent(cx: &mut TestAppContext) {
        let pane = |kind| SavedPane {
            hand_off_child: false,
            hand_off_tool: false,
            claude_fork: None,
            engine: None,
            claude_transcript: None,
            kind,
            cwd: std::env::temp_dir(),
            path: None,
            session: None,
            title: None,
            served: None,
        };
        let tab = |id, layout: PaneTree<SavedPane>, focused| Tab {
            id,
            pinned: false,
            parent: None,
            state: TabState::Unbuilt(Box::new(SavedTab {
                stamps: Default::default(),
                parent: None,
                layout,
                pinned: false,
                focused,
                fork: false,
                homes: Vec::new(),
            })),
        };
        let split = || PaneTree::Split {
            axis: crate::shared::pane::SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(PaneTree::Leaf(pane(PaneKind::Agent))),
            second: Box::new(PaneTree::Leaf(pane(PaneKind::Terminal))),
        };
        let mut space = Space::new("A".into(), std::env::temp_dir());
        space.tabs = vec![
            tab(1, PaneTree::Leaf(pane(PaneKind::Agent)), 0),
            tab(2, PaneTree::Leaf(pane(PaneKind::Terminal)), 0),
            tab(3, PaneTree::Leaf(pane(PaneKind::Canvas)), 0),
            tab(4, PaneTree::Leaf(pane(PaneKind::File)), 0),
            tab(5, split(), 1),
            tab(6, split(), 0),
        ];
        let mut other = Space::new("B".into(), std::env::temp_dir());
        other.tabs = vec![tab(7, PaneTree::Leaf(pane(PaneKind::Agent)), 0)];
        with_workspace(cx, vec![space, other], 0, |ws, window, cx| {
            assert_eq!(ws.agent_tabs(), [true, false, false, false, false, true]);
            // A built terminal tab is not one either.
            ws.open_tab(
                PaneKind::Terminal,
                std::env::temp_dir(),
                None,
                None,
                window,
                cx,
            );
            assert_eq!(
                ws.agent_tabs(),
                [true, false, false, false, false, true, false]
            );
            // Only the shown workspace counts: B's agent is not reached.
            ws.spaces[0].tabs.retain(|t| t.id != 1 && t.id != 6);
            ws.spaces[0].active = ws.spaces[0].tabs.len() - 1;
            assert_eq!(ws.agent_tabs(), [false; 5]);
            ws.on_next_agent(&NextAgent, window, cx);
            ws.on_prev_agent(&PrevAgent, window, cx);
            assert_eq!((ws.current, ws.spaces[0].active), (0, 4));
        });
    }

    /// A new root is bound to its workspace's Claude profile at once, not
    /// when the save runs: a tab started right after gets that profile.
    #[gpui::test]
    fn a_new_root_takes_its_workspace_s_profile_at_once(cx: &mut TestAppContext) {
        let (old, new) = (Folder::new("profile-old"), Folder::new("profile-new"));
        let space = on_profile("game", old.0.clone(), Some("unity"));
        let root = new.0.clone();
        with_workspace(cx, vec![space], 0, move |ws, _, cx| {
            ws.set_root(root.clone(), cx);
            assert_eq!(bound_here(), Some(vec![(root, "unity".to_string())]));
        });
    }

    /// Two workspaces at one folder: once one is shown, its profile is the
    /// folder's, before any of its tabs starts.
    #[gpui::test]
    fn the_shown_workspace_wins_a_shared_folder(cx: &mut TestAppContext) {
        let folder = Folder::new("profile-shared");
        let root = folder.0.clone();
        let spaces = vec![
            on_profile("unity", root.clone(), Some("unity")),
            on_profile("unreal", root.clone(), Some("unreal")),
            on_profile("plain", root.join("plain"), None),
        ];
        with_workspace(cx, spaces, 0, move |ws, window, cx| {
            ws.switch_workspace(1, window, cx);
            assert_eq!(
                bound_here(),
                Some(vec![
                    (root.clone(), "unreal".to_string()),
                    (root.clone(), "unity".to_string()),
                    (root.join("plain"), DEFAULT.to_string()),
                ])
            );
        });
    }

    /// A removed profile's workspaces go back to the default one, and
    /// only those.
    #[test]
    fn removing_a_profile_returns_its_workspaces_to_the_default() {
        let mut spaces = vec![
            on_profile("a", PathBuf::from("a"), Some("unity")),
            on_profile("b", PathBuf::from("b"), Some("unreal")),
            on_profile("c", PathBuf::from("c"), None),
            on_profile("d", PathBuf::from("d"), Some("unity")),
        ];
        assert!(clear_profile(&mut spaces, "unity"));
        let chosen: Vec<_> = spaces.iter().map(|s| s.claude_profile.as_deref()).collect();
        assert_eq!(chosen, [None, Some("unreal"), None, None]);
        assert!(
            !clear_profile(&mut spaces, "unity"),
            "nothing left to clear"
        );
    }

    /// Forgetting a removed profile rebinds at once.
    #[gpui::test]
    fn forgetting_a_profile_rebinds_its_workspaces(cx: &mut TestAppContext) {
        let folder = Folder::new("profile-forget");
        let root = folder.0.clone();
        let space = on_profile("game", root.clone(), Some("unity"));
        with_workspace(cx, vec![space], 0, move |ws, _, cx| {
            ws.forget_profile("unity", cx);
            assert_eq!(ws.spaces[0].claude_profile, None);
            assert_eq!(bound_here(), Some(vec![(root, DEFAULT.to_string())]));
        });
    }
}
