//! Session lookup, layout snapshots and debounced saving.

use super::*;
use crate::features::workspaces::SavedHome;

impl Workspace {
    pub(super) fn active_cwd(&self, cx: &App) -> PathBuf {
        self.focused_pane()
            .and_then(|id| self.panes.get(&id))
            .map(|pane| self.pane_cwd(pane, cx))
            .unwrap_or_else(|| self.root())
    }

    /// Where the focused pane's Git runs when its agent follows another
    /// machine's session: there (`Ok`, its session's folder), when that
    /// machine's server runs it, else why not (`Err`, today's
    /// conversation-only reason); `None` for an agent of this computer. A
    /// folder of that machine picked for the tab replaces its own there
    /// ([`Self::tab_remote_root`]).
    pub(super) fn focused_remote_git(
        &self,
        cx: &App,
    ) -> Option<Result<crate::features::git::Folder, String>> {
        let pane = self.panes.get(&self.focused_pane()?)?;
        // A diff or file of a machine's folder, or a shell there, keeps Git
        // on that machine while it is still in the list (once removed,
        // nothing asks it) and its server runs git (a diff's always does).
        if let Some(folder) = pane.machine_folder(cx) {
            let machine = folder.machine()?;
            return match crate::features::remote::offers_exec(machine, cx)? {
                true => Some(Ok(self.tab_remote_root(folder))),
                false => Some(Err(crate::features::remote::conversation_only(
                    machine.name(),
                ))),
            };
        }
        let at = pane.session.as_ref()?.read(cx).remote_session()?;
        Some(
            crate::features::remote::session_folder(at, cx)
                .map(|folder| self.tab_remote_root(folder))
                .ok_or_else(|| crate::features::remote::conversation_only(&at.machine_name)),
        )
    }

    /// `folder`, the shown tab's own on another machine, or the folder of
    /// that machine picked for the tab in its explorer instead, when one was
    /// ([`Self::browse_focused_machine`]).
    fn tab_remote_root(
        &self,
        folder: crate::features::git::Folder,
    ) -> crate::features::git::Folder {
        self.tab()
            .and_then(|tab| self.tab_remote_roots.get(&tab.id))
            .filter(|picked| match (picked.machine(), folder.machine()) {
                (Some(picked), Some(own)) => picked.is(own),
                _ => false,
            })
            .cloned()
            .unwrap_or(folder)
    }

    /// The other machine the focused pane works on (its key), while it is
    /// in the list: its agent's session's, its shell's, or the one its diff
    /// or file is of; `None` for a pane of this computer.
    pub(super) fn focused_machine(&self, cx: &App) -> Option<String> {
        let pane = self.panes.get(&self.focused_pane()?)?;
        let relay = pane.terminal_view().and_then(|view| {
            let (machine, _) = view.read(cx).relay_terminal()?;
            Some(machine.to_string())
        });
        let fingerprint = match relay {
            Some(fingerprint) => fingerprint,
            None => match pane.machine_folder(cx) {
                Some(folder) => folder.machine()?.fingerprint().to_string(),
                None => pane
                    .session
                    .as_ref()?
                    .read(cx)
                    .remote_session()?
                    .machine
                    .clone(),
            },
        };
        crate::features::remote::get(cx)?
            .machines()
            .iter()
            .any(|machine| machine.saved.fingerprint == fingerprint)
            .then_some(fingerprint)
    }

    /// The folder on another machine the focused pane's Files list: its
    /// session's folder there, or for a diff or file of that machine's
    /// pane, its tab's session's folder there (as the tab shows them: a
    /// diff's repository root doesn't re-root them), else the folder it was
    /// opened from, while that machine is in the list and its server reads
    /// files; `None` otherwise. A folder of that machine picked for the tab
    /// replaces those ([`Self::tab_remote_root`]).
    pub(super) fn focused_remote_files(&self, cx: &App) -> Option<crate::features::git::Folder> {
        let pane = self.panes.get(&self.focused_pane()?)?;
        if let Some(folder) = pane.machine_folder(cx) {
            let machine = folder.machine()?;
            if crate::features::remote::offers_files(machine, cx) != Some(true) {
                return None;
            }
            let tabs = self
                .shown_session()
                .and_then(|session| {
                    let at = session.read(cx).remote_session()?;
                    crate::features::remote::files_folder(at, cx)
                })
                .filter(|tabs| tabs.machine().is_some_and(|there| there.is(machine)));
            return Some(self.tab_remote_root(tabs.unwrap_or(folder)));
        }
        let at = pane.session.as_ref()?.read(cx).remote_session()?;
        crate::features::remote::files_folder(at, cx).map(|folder| self.tab_remote_root(folder))
    }

    /// Where the focused pane's Memory reads Engram on another machine: its
    /// session's folder there, or for a diff, file or shell of a machine's pane,
    /// its tab's session's folder on that machine (else the folder it was
    /// opened from), as its Files do ([`Self::focused_remote_files`]), while
    /// that machine is in the list and its server reads its Engram; `None`
    /// otherwise.
    pub(super) fn focused_remote_memory(&self, cx: &App) -> Option<crate::features::git::Folder> {
        let pane = self.panes.get(&self.focused_pane()?)?;
        if let Some(folder) = pane.machine_folder(cx) {
            let machine = folder.machine()?;
            if crate::features::remote::offers_engram(machine, cx) != Some(true) {
                return None;
            }
            let tabs = self
                .shown_session()
                .and_then(|session| {
                    let at = session.read(cx).remote_session()?;
                    crate::features::remote::engram_folder(at, cx)
                })
                .filter(|tabs| tabs.machine().is_some_and(|there| there.is(machine)));
            return Some(tabs.unwrap_or(folder));
        }
        let at = pane.session.as_ref()?.read(cx).remote_session()?;
        crate::features::remote::engram_folder(at, cx)
    }

    /// Where the docked Memory reads for a machine picked in its picker
    /// (its key; `None`: this computer, the root here): the shown tab's
    /// session folder when the tab follows one of that machine's sessions
    /// (the focused pane's first, as the focus rule reads it), else the
    /// first folder the machine listed; with the second value `false`, the
    /// machine's home, with no project of its own to read. `None` once that
    /// machine is no longer listed as reading its Engram.
    pub(super) fn picked_memory_folder(
        &self,
        machine: Option<&str>,
        cx: &App,
    ) -> Option<(crate::features::git::Folder, bool)> {
        let Some(fingerprint) = machine else {
            return Some((crate::features::git::Folder::here(self.root()), true));
        };
        let machine = crate::features::remote::engram_machines(cx)
            .into_iter()
            .find(|machine| machine.fingerprint == fingerprint)?;
        let on = |folder: &crate::features::git::Folder| {
            folder
                .machine()
                .is_some_and(|there| there.is(&machine.runner))
        };
        let tabs = self.focused_remote_memory(cx).filter(on).or_else(|| {
            let at = self.shown_session()?.read(cx).remote_session()?;
            crate::features::remote::engram_folder(at, cx).filter(on)
        });
        Some(match tabs.or(machine.folder) {
            Some(folder) => (folder, true),
            None => (crate::features::git::Folder::on(machine.runner, "~"), false),
        })
    }

    /// The repository the docked Git history reads: the focused remote
    /// tab's, on its machine, when that machine runs git; else the
    /// workspace's root here.
    pub(super) fn history_folder(&self, cx: &App) -> crate::features::git::Folder {
        match self.focused_remote_git(cx) {
            Some(Ok(folder)) => folder,
            _ => crate::features::git::Folder::here(self.root()),
        }
    }

    /// The agent the screens act on: the focused pane's, else the first agent
    /// in the tab, else any in the workspace.
    /// The agent tab in front, as other features see it.
    pub(crate) fn front_session(&self) -> Option<Entity<SessionView>> {
        self.active_session()
    }

    pub(super) fn active_session(&self) -> Option<Entity<SessionView>> {
        let session = |id: &PaneId| self.panes.get(id).and_then(|p| p.session.clone());
        self.tab()?;
        self.shown_session().or_else(|| {
            // Unbuilt tabs have no panes, so they are skipped.
            self.space()?
                .tabs
                .iter()
                .flat_map(|t| t.leaves())
                .find_map(|id| session(&id))
        })
    }

    /// The shown tab's agent: its focused pane's, else its first.
    pub(super) fn shown_session(&self) -> Option<Entity<SessionView>> {
        let session = |id: &PaneId| self.panes.get(id).and_then(|p| p.session.clone());
        let tab = self.tab()?;
        tab.focused()
            .and_then(|id| session(&id))
            .or_else(|| tab.leaves().iter().find_map(session))
    }

    /// What the theme's scene reads of the shown tab's conversation
    /// (`g.app`); the defaults when the tab has no agent.
    pub fn scene_app(&self, cx: &App) -> crate::shared::backdrop::AppState {
        self.shown_session()
            .map(|session| session.read(cx).scene_app())
            .unwrap_or_default()
    }

    /// Build the current workspace's first unbuilt tab holding an agent when
    /// no built tab has one, so [`Self::active_session`] finds it.
    pub(super) fn ensure_agent_built(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_session().is_some() {
            return;
        }
        let unbuilt = self.space().and_then(|space| {
            space.tabs.iter().position(|tab| {
                tab.state.unbuilt().is_some_and(|saved| {
                    saved
                        .layout
                        .leaves()
                        .iter()
                        .any(|pane| pane.kind == PaneKind::Agent)
                })
            })
        });
        if let Some(index) = unbuilt {
            self.ensure_tab_built(self.current, index, window, cx);
        }
    }

    /// Build and start [`Self::active_session`]'s backend when a screen opens
    /// on it: it can sit in a tab not shown, or not built, yet (when the shown
    /// tab has no agent).
    pub(super) fn start_active_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_agent_built(window, cx);
        if let Some(session) = self.active_session() {
            session.update(cx, |s, cx| s.ensure_started(window, cx));
        }
    }

    /// The engine of [`Self::active_session`]; with no agent, the one tabs
    /// start on when nothing else says (see `Engine::for_new_tabs`).
    pub(super) fn active_engine(&self, cx: &App) -> pi_rpc::Engine {
        self.active_session()
            .map(|session| session.read(cx).engine())
            .unwrap_or_else(pi_rpc::Engine::for_new_tabs)
    }

    pub(super) fn sessions(&self) -> Vec<Entity<SessionView>> {
        self.panes
            .values()
            .filter_map(|p| p.session.clone())
            .collect()
    }

    // ── Persistence ─────────────────────────────────────────────────────────

    pub(super) fn saved_pane(&self, id: PaneId, cx: &App) -> Option<SavedPane> {
        let pane = self.panes.get(&id)?;
        // A browser stage lives only here; a relay shell is the relay's
        // to keep, and another machine's diff that machine's to read. None
        // becomes a saved pane (including close/undo).
        if pane.item.kind == PaneKind::Browser
            || pane
                .terminal_view()
                .is_some_and(|view| view.read(cx).is_remote())
            || pane.machine_folder(cx).is_some()
        {
            return None;
        }
        // Another machine's session is that machine's to keep.
        if pane
            .session
            .as_ref()
            .is_some_and(|s| s.read(cx).is_remote())
        {
            return None;
        }
        let engine = pane
            .session
            .as_ref()
            .map(|session| session.read(cx).engine());
        // A canvas keeps its floating agent's conversation, when Gentle
        // Shell's: a Claude Code transcript only goes back to Claude Code.
        let conversation = match &pane.session {
            Some(session) => session.read(cx).session_file(),
            None if pane.item.kind == PaneKind::Canvas => pane
                .session_file
                .clone()
                .filter(|file| pi_rpc::claude::conversation_id(file).is_none()),
            None => None,
        };
        let claude = engine.is_some_and(pi_rpc::Engine::is_claude);
        // An artifacts pane keeps the artifact it has open: its folder, and
        // its name for the tab until it is read again.
        let (artifact, artifact_name) = self
            .artifacts_view(id)
            .and_then(|view| view.read(cx).opened())
            .unzip();
        Some(SavedPane {
            engine,
            claude_transcript: conversation.clone().filter(|_| claude),
            kind: pane.item.kind,
            cwd: self.pane_cwd(pane, cx),
            path: pane.path.clone().or(artifact),
            session: conversation.filter(|_| !claude),
            title: pane
                .session
                .as_ref()
                .and_then(|session| session.read(cx).named_title())
                .or(artifact_name),
            served: pane
                .session
                .as_ref()
                .and_then(|session| session.read(cx).served().map(str::to_string)),
            claude_fork: pane
                .session
                .as_ref()
                .and_then(|session| session.read(cx).unsaved_claude_fork())
                .map(|(session, at)| crate::features::workspaces::ClaudeFork { session, at }),
            hand_off_child: pane
                .session
                .as_ref()
                .is_some_and(|session| session.read(cx).is_hand_off_child()),
            hand_off_tool: pane
                .session
                .as_ref()
                .and_then(|session| session.read(cx).hand_off_launch_record()),
        })
    }

    /// Tell `claude_profile` the workspaces' folders and profiles now, on the
    /// UI thread, so a tab starting off it right after a change (a root, a
    /// workspace added, removed or shown, a profile chosen) gets its
    /// workspace's profile. Every change that is saved passes here through
    /// `schedule_save` or `save_now`; a change that starts an agent itself
    /// calls it before starting it. The other windows hear of this one's
    /// workspaces here too, so none opens one of them again.
    pub(super) fn rebind(&self, cx: &mut Context<Self>) {
        crate::features::claude_profile::bind(
            cx.entity_id().as_u64(),
            super::profile_bindings(&self.spaces, self.current),
        );
        let spaces = self
            .spaces
            .iter()
            .map(|space| (space.name.clone(), space.root.clone()))
            .collect();
        crate::features::windows::report_spaces(spaces, cx);
    }

    pub(crate) fn snapshot(&self, cx: &App) -> SavedState {
        let workspaces = self
            .spaces
            .iter()
            .map(|space| {
                let mut tabs = Vec::new();
                let mut ids = Vec::new();
                let mut held = Vec::new();
                let mut active_tab = 0;
                let merged = self.merged_homes(space);
                for (i, tab) in space.tabs.iter().enumerate() {
                    if let Some(mut saved) =
                        saved_tab(tab, self.tab_stamps(tab.id), |id| self.saved_pane(id, cx))
                    {
                        saved.fork = self.fork_tabs.contains(&tab.id);
                        if i <= space.active {
                            active_tab = tabs.len();
                        }
                        tabs.push(saved);
                        ids.push(tab.id);
                        held.push(self.held_homes(tab, &merged, cx));
                    }
                }
                for (saved, homes) in tabs.iter_mut().zip(self.saved_homes(space, &ids, &held)) {
                    saved.homes = homes;
                }
                // Positions among the tabs saved, so after the ones dropped.
                let parents: HashMap<usize, Option<usize>> = space
                    .tabs
                    .iter()
                    .map(|tab| (tab.id, self.live_parent(space, tab)))
                    .collect();
                for (saved, parent) in tabs.iter_mut().zip(saved_parents(&ids, &parents)) {
                    saved.parent = parent;
                }
                SavedWorkspace {
                    name: space.name.clone(),
                    root: space.root.clone(),
                    tabs,
                    active_tab,
                    last_active: space.last_active,
                    badge: space.badge,
                    sidebar_expanded: space.sidebar_expanded,
                    claude_profile: space.claude_profile.clone(),
                }
            })
            .collect();
        SavedState {
            version: workspaces::VERSION,
            current: self.current,
            workspaces,
            sidebar: self.sidebar_visible,
            tab_layout: self.tab_layout,
            tabs_sidebar_width: self.tabs_sidebar_width,
            files_sidebar_width: self.files_sidebar_width,
            sidebar_compact: self.sidebar_compact,
            tabs_sidebar_hidden: self.tabs_sidebar_hidden,
            presentation: Some(self.presentation_snapshot(cx)),
            recent_folders: self.recent_folders.clone(),
            windows: Vec::new(),
        }
    }

    /// The tabs merged into `tab`'s split (`merged`: as
    /// [`Self::merged_homes`] finds them) whose panes are saved: each as the
    /// index of its pane among the saved leaves, and its id.
    fn held_homes(
        &self,
        tab: &Tab,
        merged: &HashMap<usize, usize>,
        cx: &App,
    ) -> Vec<(usize, usize)> {
        let held: Vec<(usize, usize)> = match &tab.state {
            TabState::Unbuilt(saved) => saved
                .homes
                .iter()
                .filter_map(|home| Some((home.leaf, home.id?)))
                .collect(),
            TabState::Built { .. } => {
                let leaves = tab.leaves();
                if !leaves.iter().any(|pane| self.pane_homes.contains_key(pane)) {
                    return Vec::new();
                }
                // Leaves counted as the saved layout keeps them.
                leaves
                    .into_iter()
                    .filter(|pane| self.saved_pane(*pane, cx).is_some())
                    .enumerate()
                    .filter_map(|(leaf, pane)| Some((leaf, *self.pane_homes.get(&pane)?)))
                    .collect()
            }
        };
        let mut seen = std::collections::HashSet::new();
        held.into_iter()
            .filter(|(_, home)| merged.get(home) == Some(&tab.id) && seen.insert(*home))
            .collect()
    }

    /// The homes saved with each saved tab of `space` (`ids`, with `held`
    /// from [`Self::held_homes`]): their own parent and fork mark, and the
    /// saved tabs forked from them, which a restart puts back under them.
    fn saved_homes(
        &self,
        space: &Space,
        ids: &[usize],
        held: &[Vec<(usize, usize)>],
    ) -> Vec<Vec<SavedHome>> {
        if held.iter().all(Vec::is_empty) {
            return vec![Vec::new(); held.len()];
        }
        // Where each saved tab and home is: its position, with the leaf
        // for a home.
        let places: HashMap<usize, (usize, Option<usize>)> = ids
            .iter()
            .enumerate()
            .map(|(position, &id)| (id, (position, None)))
            .chain(held.iter().enumerate().flat_map(|(position, homes)| {
                homes
                    .iter()
                    .map(move |&(leaf, home)| (home, (position, Some(leaf))))
            }))
            .collect();
        // The saved place of `parent`, else of its closest ancestor saved.
        let place_of = |parent: Option<usize>| {
            let mut at = self.present_parent(space, parent)?;
            let mut seen = std::collections::HashSet::new();
            loop {
                if let Some(&place) = places.get(&at) {
                    return Some(place);
                }
                if !seen.insert(at) {
                    return None;
                }
                let above = match space.tabs.iter().find(|tab| tab.id == at) {
                    Some(tab) => tab.parent,
                    None => self.tab_lineage.get(&at).copied().flatten(),
                };
                at = self.present_parent(space, above)?;
            }
        };
        let mut saved: Vec<Vec<SavedHome>> = held
            .iter()
            .map(|homes| {
                homes
                    .iter()
                    .map(|&(leaf, home)| {
                        let parent = place_of(self.tab_lineage.get(&home).copied().flatten());
                        SavedHome {
                            leaf,
                            parent: parent.map(|(position, _)| position),
                            parent_leaf: parent.and_then(|(_, leaf)| leaf),
                            fork: self.fork_tabs.contains(&home),
                            children: Vec::new(),
                            id: None,
                        }
                    })
                    .collect()
            })
            .collect();
        for (position, id) in ids.iter().enumerate() {
            let parent = space
                .tabs
                .iter()
                .find(|tab| tab.id == *id)
                .and_then(|tab| place_of(tab.parent));
            if let Some((at, Some(leaf))) = parent
                && let Some(home) = saved
                    .get_mut(at)
                    .and_then(|homes| homes.iter_mut().find(|home| home.leaf == leaf))
            {
                home.children.push(position);
            }
        }
        saved
    }

    /// The saved tabs of each workspace (`restored`: its tabs and the one
    /// shown, in the workspaces' order) back as unbuilt placeholders, forks
    /// under their tabs, and the tabs merged into a split kept for its
    /// panes (with new ids), their forks under them.
    pub(super) fn restore_tabs(&mut self, restored: Vec<(Vec<SavedTab>, usize)>) {
        self.restore_tabs_at(0, restored);
    }

    /// [`Self::restore_tabs`] for the workspaces from position `first` on.
    pub(super) fn restore_tabs_at(&mut self, first: usize, restored: Vec<(Vec<SavedTab>, usize)>) {
        for (index, (tabs, active)) in (first..).zip(restored) {
            let mut tabs: Vec<Tab> = tabs
                .into_iter()
                .map(|mut saved| {
                    let id = self.alloc_id();
                    self.restore_tab_stamps(id, saved.stamps);
                    // A leaf the layout doesn't have names no pane.
                    let leaves = saved.layout.len();
                    for home in &mut saved.homes {
                        home.id = (home.leaf < leaves).then(|| self.alloc_id());
                    }
                    Tab {
                        id,
                        pinned: saved.pinned,
                        parent: None,
                        state: TabState::Unbuilt(Box::new(saved)),
                    }
                })
                .collect();
            // Saved positions back to the new ids: forks under their tabs.
            let ids: Vec<usize> = tabs.iter().map(|tab| tab.id).collect();
            let saved: Vec<Option<usize>> = tabs
                .iter()
                .map(|tab| tab.state.unbuilt().and_then(|saved| saved.parent))
                .collect();
            for (tab, parent) in tabs.iter_mut().zip(restored_parents(&ids, &saved)) {
                tab.parent = parent;
            }
            self.fork_tabs.extend(tabs.iter().filter_map(|tab| {
                tab.state
                    .unbuilt()
                    .is_some_and(|saved| saved.fork || saved.parent.is_some())
                    .then_some(tab.id)
            }));
            self.restore_homes(&mut tabs);
            let Some(space) = self.spaces.get_mut(index) else {
                continue;
            };
            space.active = active.min(tabs.len().saturating_sub(1));
            space.tabs = tabs;
        }
    }

    /// The homes saved with one workspace's restored `tabs` (given ids):
    /// each remembers its parent and fork mark, and the tabs forked from it
    /// go under it, as before the restart.
    fn restore_homes(&mut self, tabs: &mut [Tab]) {
        let ids: Vec<usize> = tabs.iter().map(|tab| tab.id).collect();
        let homes: Vec<(usize, SavedHome)> = tabs
            .iter()
            .enumerate()
            .filter_map(|(position, tab)| Some((position, tab.state.unbuilt()?)))
            .flat_map(|(position, saved)| {
                saved.homes.iter().map(move |home| (position, home.clone()))
            })
            .collect();
        let by_place: HashMap<(usize, usize), usize> = homes
            .iter()
            .filter_map(|(position, home)| Some(((*position, home.leaf), home.id?)))
            .collect();
        for (position, home) in &homes {
            let Some(id) = home.id else { continue };
            let parent = home.parent.and_then(|position| match home.parent_leaf {
                Some(leaf) => by_place.get(&(position, leaf)).copied(),
                None => ids.get(position).copied(),
            });
            self.tab_lineage
                .insert(id, parent.filter(|&parent| parent != id));
            if home.fork {
                self.fork_tabs.insert(id);
            }
            // Only a tab saved under the split's tab (or that tab itself):
            // one naming another tab was not saved with this list.
            let holder = ids.get(*position).copied();
            for &child in &home.children {
                if let Some(tab) = tabs.get_mut(child)
                    && (child == *position || tab.parent == holder)
                {
                    tab.parent = Some(id);
                }
            }
        }
    }

    /// A language chosen later: the tab search keeps the prompt it was made
    /// with until it is given the new one, and every title is read again.
    pub(super) fn refresh_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = language::text(cx, "workspace.tabs.search_placeholder");
        self.tab_search.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        self.refresh_titles(cx);
        cx.notify();
    }

    /// Re-renders when a pane's title or busy state changed, and saves a
    /// new title, so a tab restored later shows it.
    pub(super) fn refresh_titles(&mut self, cx: &mut Context<Self>) {
        let (mut changed, mut renamed) = (false, false);
        for pane in self.panes.values_mut() {
            let before = pane.title.clone();
            changed |= pane.sync_chrome(cx);
            renamed |= pane.title != before;
        }
        if renamed {
            self.schedule_save(cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// Save now, with every other window's workspaces
    /// ([`crate::features::windows::save`]).
    pub(super) fn save_now(&mut self, cx: &mut Context<Self>) {
        self.save_task = None;
        self.rebind(cx);
        let snapshot = self.snapshot(cx);
        if let Err(err) = crate::features::windows::save(snapshot, cx) {
            eprintln!("polymate: could not save workspaces: {err}");
        }
    }

    /// The window closed: its workspaces go to another window, or, from
    /// the last one, into the file as they are
    /// ([`crate::features::windows::release`]).
    pub(super) fn release(&mut self, id: EntityId, cx: &mut App) {
        self.save_task = None;
        let snapshot = self.snapshot(cx);
        crate::features::windows::release(id, snapshot, cx);
    }

    /// Save soon, at most once per half second.
    pub(super) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        // Now, not when the save runs: the profiles must not wait for it.
        self.rebind(cx);
        if self.save_task.is_some() {
            return;
        }
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| this.save_now(cx));
        }));
    }

    // ── Actions ─────────────────────────────────────────────────────────────
}

/// The saved parent of each tab saved (`ids`, in saved order): the position
/// among them of its parent (`parents`, by id), else of the closest
/// ancestor saved, since a tab that can't be described isn't. None for a
/// root.
fn saved_parents(ids: &[usize], parents: &HashMap<usize, Option<usize>>) -> Vec<Option<usize>> {
    ids.iter()
        .map(|&id| {
            let mut seen = std::collections::HashSet::from([id]);
            let mut at = parents.get(&id).copied().flatten()?;
            loop {
                if let Some(position) = ids.iter().position(|&saved| saved == at) {
                    return Some(position);
                }
                if !seen.insert(at) {
                    return None;
                }
                at = parents.get(&at).copied().flatten()?;
            }
        })
        .collect()
}

/// The parent ids of tabs restored as `ids` from saved `parents`
/// (positions among them). One naming no other restored tab is a root.
pub(super) fn restored_parents(ids: &[usize], parents: &[Option<usize>]) -> Vec<Option<usize>> {
    parents
        .iter()
        .enumerate()
        .map(|(i, parent)| parent.filter(|&p| p != i).and_then(|p| ids.get(p).copied()))
        .collect()
}

/// One tab as saved. A tab that was never built is written back exactly as
/// it was restored; a built one is described from its live panes (`pane`),
/// dropping those that can't be described.
fn saved_tab(
    tab: &Tab,
    stamps: workspaces::TabStamps,
    pane: impl Fn(PaneId) -> Option<SavedPane>,
) -> Option<SavedTab> {
    let (tree, focused) = match &tab.state {
        TabState::Unbuilt(saved) => {
            return Some(SavedTab {
                stamps,
                // Positions change: the snapshot sets it again.
                parent: None,
                pinned: tab.pinned,
                ..SavedTab::clone(saved)
            });
        }
        TabState::Built { tree, focused, .. } => (tree, *focused),
    };
    let kept: Vec<PaneId> = tree
        .leaves()
        .into_iter()
        .filter(|id| pane(*id).is_some())
        .collect();
    Some(SavedTab {
        stamps,
        // Set by the snapshot, which knows which tabs are saved.
        parent: None,
        pinned: tab.pinned,
        layout: tree.filter_map(&mut |id| pane(*id))?,
        focused: kept.iter().position(|id| *id == focused).unwrap_or(0),
        fork: false,
        homes: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use std::collections::HashMap;

    use super::{
        PaneKind, PaneTree, SavedPane, SavedTab, Tab, TabState, restored_parents, saved_parents,
        saved_tab,
    };
    use crate::shared::pane::SplitAxis;

    fn pane(kind: PaneKind, folder: &str) -> SavedPane {
        SavedPane {
            hand_off_child: false,
            hand_off_tool: None,
            claude_fork: None,
            engine: None,
            claude_transcript: None,
            kind,
            cwd: PathBuf::from(folder),
            path: None,
            session: None,
            title: None,
            served: None,
        }
    }

    fn unbuilt(id: usize, pinned: bool) -> Tab {
        Tab {
            id,
            pinned,
            parent: None,
            state: TabState::Unbuilt(Box::new(SavedTab {
                stamps: Default::default(),
                parent: None,
                layout: PaneTree::Split {
                    axis: SplitAxis::Horizontal,
                    ratio: 0.3,
                    first: Box::new(PaneTree::Leaf(pane(PaneKind::Agent, "/a"))),
                    second: Box::new(PaneTree::Leaf(pane(PaneKind::Terminal, "/b"))),
                },
                pinned,
                focused: 1,
                fork: false,
                homes: Vec::new(),
            })),
        }
    }

    /// Parents saved as positions come back as the restored tabs' ids,
    /// whatever ids the tabs had before.
    #[test]
    fn parents_survive_a_save_and_a_restore() {
        // 10 ← 11 ← 12, and 13 on its own.
        let parents = HashMap::from([(10, None), (11, Some(10)), (12, Some(11)), (13, None)]);
        let saved = saved_parents(&[10, 11, 12, 13], &parents);
        assert_eq!(saved, [None, Some(0), Some(1), None]);
        assert_eq!(
            restored_parents(&[50, 51, 52, 53], &saved),
            [None, Some(50), Some(51), None]
        );
    }

    /// A tab that can't be saved (nothing in it can be described) doesn't
    /// shift the others' links: they name the positions of the tabs saved,
    /// and its own children go to its parent.
    #[test]
    fn a_tab_left_out_does_not_shift_the_links() {
        // 1, 2 (left out, child of 1), 3 (child of 1), 4 (child of 3),
        // 5 (child of 2).
        let parents = HashMap::from([
            (1, None),
            (2, Some(1)),
            (3, Some(1)),
            (4, Some(3)),
            (5, Some(2)),
        ]);
        let saved = saved_parents(&[1, 3, 4, 5], &parents);
        assert_eq!(saved, [None, Some(0), Some(1), Some(0)]);
        assert_eq!(
            restored_parents(&[7, 8, 9, 10], &saved),
            [None, Some(7), Some(8), Some(7)]
        );
        // A loop among tabs left out ends.
        let looped = HashMap::from([(1, Some(2)), (2, Some(3)), (3, Some(2))]);
        assert_eq!(saved_parents(&[1], &looped), [None]);
    }

    /// A position past the saved tabs, or the tab's own, makes a root.
    #[test]
    fn a_dangling_saved_parent_makes_a_root() {
        assert_eq!(
            restored_parents(&[1, 2, 3], &[Some(9), Some(1), Some(0)]),
            [None, None, Some(1)]
        );
    }

    /// A file from before forks nested loads with every tab a root, and a
    /// tab without a parent writes none.
    #[test]
    fn an_older_tab_without_a_parent_loads_as_a_root() {
        let TabState::Unbuilt(tab) = unbuilt(1, false).state else {
            unreachable!()
        };
        // As an older build wrote it: no `parent` key at all.
        let old = serde_json::to_value(&tab).unwrap();
        assert!(old.get("parent").is_none(), "{old}");
        let tab: SavedTab = serde_json::from_value(old).unwrap();
        assert_eq!(tab.parent, None);
        let child = SavedTab {
            parent: Some(2),
            ..tab
        };
        let text = serde_json::to_string(&child).unwrap();
        assert_eq!(serde_json::from_str::<SavedTab>(&text).unwrap(), child);
    }

    /// The saved tab carries no parent of its own: positions change, so the
    /// snapshot sets it.
    #[test]
    fn a_saved_tab_leaves_its_parent_to_the_snapshot() {
        let mut tab = unbuilt(1, false);
        if let TabState::Unbuilt(saved) = &mut tab.state {
            saved.parent = Some(4);
        }
        assert_eq!(
            saved_tab(&tab, Default::default(), |_| None)
                .unwrap()
                .parent,
            None
        );
    }

    /// A tab never shown is written back as restored, even though no live
    /// pane can describe it.
    #[test]
    fn an_unbuilt_tab_is_saved_unchanged() {
        let tab = unbuilt(1, false);
        let expected = tab.state.unbuilt().cloned();
        assert_eq!(saved_tab(&tab, Default::default(), |_| None), expected);
    }

    /// Pinning an unbuilt tab (the only thing that can change it) is kept
    /// and nothing else moves.
    #[test]
    fn pinning_an_unbuilt_tab_changes_only_its_pin() {
        let mut tab = unbuilt(1, false);
        let before = tab.state.unbuilt().cloned().unwrap();
        tab.pinned = true;
        let saved = saved_tab(&tab, Default::default(), |_| None).unwrap();
        assert!(saved.pinned);
        assert_eq!(saved.layout, before.layout);
        assert_eq!(saved.focused, before.focused);
    }

    /// A built tab is described from its live panes, as before: panes that
    /// can't be described are dropped and focus follows the kept ones.
    #[test]
    fn a_built_tab_is_saved_from_its_panes() {
        let tab = Tab {
            id: 2,
            pinned: true,
            parent: None,
            state: TabState::Built {
                zoomed: false,
                tree: PaneTree::Split {
                    axis: SplitAxis::Vertical,
                    ratio: 0.5,
                    first: Box::new(PaneTree::Leaf(10)),
                    second: Box::new(PaneTree::Split {
                        axis: SplitAxis::Vertical,
                        ratio: 0.5,
                        first: Box::new(PaneTree::Leaf(11)),
                        second: Box::new(PaneTree::Leaf(12)),
                    }),
                },
                focused: 12,
            },
        };
        let saved = saved_tab(&tab, Default::default(), |id| match id {
            10 => Some(pane(PaneKind::Agent, "/a")),
            11 => None,
            _ => Some(pane(PaneKind::Terminal, "/c")),
        })
        .unwrap();
        assert!(saved.pinned);
        assert_eq!(saved.layout.leaves().len(), 2);
        assert_eq!(saved.focused, 1);
    }
}
