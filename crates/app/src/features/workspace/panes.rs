//! Pane creation, preview placement, focus, splits, closing and swapping.

use super::*;
use crate::shared::language;

impl Workspace {
    /// Puts a freshly built file, diff or history pane in the current tab: it
    /// replaces a pane of the same kind without unsaved changes, else splits
    /// the largest pane along its long side, else (no room for two panes)
    /// gets its own tab.
    pub(super) fn place_preview(
        &mut self,
        new: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab().filter(|t| t.is_built()) else {
            self.push_pane_tab(new, window, cx);
            return;
        };
        let kind = self.panes.get(&new).map(|p| p.item.kind);
        let tree = tab.built_tree().unwrap();
        let preview = tree.leaves().into_iter().find(|id| {
            *id != new
                && self.panes.get(id).is_some_and(|p| {
                    Some(p.item.kind) == kind && !p.item.unsaved.as_ref().is_some_and(|u| u(cx))
                })
        });
        if let Some(old) = preview
            && let Some(pane) = self.panes.remove(&new)
        {
            self.panes.insert(old, pane);
            self.focus_pane(old, window, cx);
            self.schedule_save(cx);
            return;
        }
        let largest = self
            .pane_sizes(window)
            .into_iter()
            .max_by(|a, b| (a.1 * a.2).total_cmp(&(b.1 * b.2)));
        let Some((target, w, h)) = largest else {
            self.push_pane_tab(new, window, cx);
            return;
        };
        let axis = if w >= h * 1.2 {
            SplitAxis::Horizontal
        } else {
            SplitAxis::Vertical
        };
        if !fits_split(axis, w, h) {
            self.push_pane_tab(new, window, cx);
            return;
        }
        if let Some(tree) = self.tab_mut().and_then(|t| t.built_tree_mut()) {
            tree.split(&target, new, axis);
        }
        self.focus_pane(new, window, cx);
        self.schedule_save(cx);
    }

    /// Opens an already built pane as a new tab.
    pub(super) fn push_pane_tab(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.push_child_tab(pane, None, window, cx);
    }

    /// Opens an already built pane as a new tab, a child of tab `parent`
    /// (drawn right under it) when that one is open: in its workspace, which
    /// is then shown.
    pub(super) fn push_child_tab(
        &mut self,
        pane: PaneId,
        parent: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fork = parent.is_some();
        self.push_tab_under(pane, parent, fork, window, cx);
    }

    /// [`Self::push_child_tab`], marking the new tab a fork only when
    /// `fork` says so (a hand-off's tab is a child, not a fork).
    pub(super) fn push_tab_under(
        &mut self,
        pane: PaneId,
        parent: Option<usize>,
        fork: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = parent.and_then(|parent| {
            self.spaces
                .iter()
                .position(|space| space.tabs.iter().any(|tab| tab.id == parent))
        });
        if let Some(home) = home
            && home != self.current
        {
            self.switch_workspace(home, window, cx);
        }
        let parent = parent.filter(|_| home.is_some() && home == Some(self.current));
        // A tab lives in a workspace: with none open yet, the pane's folder
        // becomes the first one, as if chosen in the explorer.
        if self.spaces.is_empty() {
            let folder = self
                .panes
                .get(&pane)
                .map_or_else(|| self.root(), |p| self.pane_cwd(p, cx));
            self.show_folder(folder, window, cx);
        }
        let id = self.alloc_id();
        if fork {
            self.fork_tabs.insert(id);
        }
        let Some(space) = self.space_mut() else {
            return;
        };
        space.tabs.push(Tab {
            id,
            pinned: false,
            parent,
            state: TabState::Built {
                zoomed: false,
                tree: PaneTree::Leaf(pane),
                focused: pane,
            },
        });
        let index = space.tabs.len() - 1;
        self.activate(index, window, cx);
    }

    /// Approximate on-screen size of each pane in the current tab.
    pub(super) fn pane_sizes(&self, window: &Window) -> Vec<(PaneId, f32, f32)> {
        self.tab()
            .and_then(|t| t.built_tree())
            .map(|tree| self.tree_pane_sizes(tree, window))
            .unwrap_or_default()
    }

    /// Approximate on-screen size each pane of `tree` has, or would have if
    /// its tab were the one shown.
    pub(super) fn tree_pane_sizes(
        &self,
        tree: &PaneTree<PaneId>,
        window: &Window,
    ) -> Vec<(PaneId, f32, f32)> {
        let (w, h) = self.pane_area(window);
        let mut out = Vec::new();
        leaf_sizes(tree, w, h, &mut out);
        out
    }

    /// Approximate size of the area the tab's pane tree fills.
    pub(super) fn pane_area(&self, window: &Window) -> (f32, f32) {
        let viewport = window.viewport_size();
        let rem = |n: f32| f32::from(rems(n / 16.).to_pixels(window.rem_size()));
        // Vertical tabs and Files are separate columns. Keep pane hit-testing
        // and split-size calculations aligned with the actual rendered width.
        let window_px =
            f32::from(window.viewport_size().width) / (f32::from(window.rem_size()) / 16.);
        let now = std::time::Instant::now();
        let occupied = |side| {
            let (width, gap) = self.visible_sidebar_geometry(side, window_px, now);
            rem(width + gap)
        };
        let w =
            (f32::from(viewport.width) - rem(12.) - occupied(Side::Tabs) - occupied(Side::Files))
                .max(0.);
        let h = f32::from(viewport.height) - rem(super::render::TITLE_BAR_HEIGHT + 6.);
        (w, h)
    }

    // ── Workspaces ──────────────────────────────────────────────────────────

    /// An agent's folder; a shell of this computer's folder as last read
    /// from its process (after it wrote or gained focus, never here:
    /// [`TerminalView::shell_cwd`]); else the folder the pane opened in.
    ///
    /// [`TerminalView::shell_cwd`]: crate::features::terminal::TerminalView::shell_cwd
    pub(super) fn pane_cwd(&self, pane: &Pane, cx: &App) -> PathBuf {
        match &pane.session {
            Some(session) => session.read(cx).cwd().clone(),
            None => pane
                .terminal_view()
                .and_then(|view| view.read(cx).shell_cwd())
                .unwrap_or_else(|| pane.cwd.clone()),
        }
    }

    /// An agent pane; its backend starts now with `start_now` (the pane is in
    /// the tab being shown), else the first time its tab is shown.
    /// It runs on `engine` (see `pi_rpc::Engine`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_agent_pane(
        &mut self,
        cwd: PathBuf,
        prompt: Option<String>,
        resume: Option<PathBuf>,
        engine: pi_rpc::Engine,
        start_now: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let session = cx.new(|cx| {
            let mut session = SessionView::new(cwd.clone(), prompt, window, cx, false);
            session.set_engine(engine);
            if start_now {
                session.ensure_started(window, cx);
            }
            session
        });
        if let Some(path) = resume.clone() {
            session.update(cx, |s, cx| s.resume_when_ready(path, cx));
        }
        self.agent_pane(session, cwd, resume, window, cx)
    }

    /// A pane for the agent `session`, in `cwd`.
    pub(super) fn agent_pane(
        &mut self,
        session: Entity<SessionView>,
        cwd: PathBuf,
        resume: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let id = self.alloc_id();
        let focus = session.read(cx).composer().read(cx).focus_handle(cx);
        let title = {
            let session = session.clone();
            Rc::new(move |cx: &App| SharedString::from(session.read(cx).title()))
        };
        let subscriptions = vec![cx.subscribe_in(
            &session,
            window,
            move |this, session, event: &SessionEvent, window, cx| {
                this.on_session_event(id, session, event, window, cx)
            },
        )];
        let mut pane = Pane {
            item: PaneItem {
                kind: PaneKind::Agent,
                view: session.clone().into(),
                focus,
                title,
                unsaved: None,
            },
            session: Some(session),
            cwd,
            path: None,
            session_file: resume,
            conversation: 0,
            title: SharedString::default(),
            running: false,
            needs_you: false,
            todo: None,
            _subscriptions: subscriptions,
        };
        pane.sync_chrome(cx);
        self.panes.insert(id, pane);
        id
    }

    /// Keep the forked live process in a new tab, restoring the original
    /// saved conversation in the old pane's layout. A hand-off's tab stays
    /// one in both.
    pub(super) fn finish_fork(
        &mut self,
        id: PaneId,
        session: &Entity<SessionView>,
        original: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .spaces
            .iter()
            .any(|space| space.tabs.iter().any(|tab| tab.state.contains(&id)))
        {
            return;
        }
        self.reveal_pane(id, window, cx);
        let (cwd, backend, engine, child) = {
            let agent = session.read(cx);
            (
                agent.cwd().clone(),
                agent.credential_backend(),
                agent.engine(),
                agent.is_hand_off_child(),
            )
        };
        let restored = self.new_agent_pane(cwd, None, Some(original), engine, false, window, cx);
        if let Some(agent) = self
            .panes
            .get(&restored)
            .and_then(|pane| pane.session.clone())
        {
            agent.update(cx, |agent, _| {
                agent.set_fork_backend(backend);
                if child {
                    agent.mark_hand_off_child();
                }
            });
        }
        // The tab it was forked from: the fork's tab goes under it.
        let parent = self.tab().map(|tab| tab.id);
        if let Some(tab) = self.tab_mut() {
            if let Some(tree) = tab.built_tree_mut() {
                tree.swap(&id, &restored);
            }
            if tab.focused() == Some(id) {
                tab.state.set_focused(restored);
            }
        }
        self.push_child_tab(id, parent, window, cx);
        self.schedule_save(cx);
    }

    /// What an agent asks of the window: pane `id` shows it (its own pane, or
    /// the canvas it floats in).
    pub(super) fn on_session_event(
        &mut self,
        id: PaneId,
        session: &Entity<SessionView>,
        event: &SessionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Another machine's agent: its files, pages and devices are there.
        if session.read(cx).is_remote() {
            match event {
                SessionEvent::OpenFile { .. }
                | SessionEvent::OpenWeb(_)
                | SessionEvent::HandOff { .. }
                | SessionEvent::AgentHandOff { .. } => {
                    self.refuse_for_remote(Some(session), window, cx);
                    return;
                }
                SessionEvent::AgentWeb(_)
                | SessionEvent::DesignCanvas(_)
                | SessionEvent::Device(_)
                | SessionEvent::DeviceCommand(_) => return,
                _ => {}
            }
        }
        match event {
            // Tab titles, running dots and the saved conversation follow
            // each session; its other changes don't touch the chrome.
            SessionEvent::ChromeChanged => {
                let (file, conversation) = {
                    let session = session.read(cx);
                    (session.session_file(), session.conversation())
                };
                let Some(pane) = self.panes.get_mut(&id) else {
                    return;
                };
                // A new conversation in the pane sets apart the notices of
                // the last one.
                let waited = pane.needs_you;
                let changed = pane.sync_chrome(cx) || pane.conversation != conversation;
                pane.conversation = conversation;
                // Answered (here or from a paired device): its notices are moot.
                let answered = waited && !pane.needs_you;
                if pane.session_file != file {
                    pane.session_file = file;
                    self.schedule_save(cx);
                }
                if answered && self.read_notices_of(id, cx) {
                    cx.notify();
                }
                // An agent that just started may have the docs skill.
                if let Some((Overlay::Docs(view), _)) = &self.overlay {
                    let (view, dir) = (view.clone(), self.docs_skill_dir(cx));
                    view.update(cx, |view, cx| view.set_skill_dir(dir, cx));
                }
                if changed {
                    // An open switcher lists every workspace's activity.
                    if let Some((Overlay::Palette(view), _)) = &self.overlay {
                        let (view, rows) = (view.clone(), self.workspace_rows());
                        view.update(cx, |view, cx| view.set_workspaces(rows, cx));
                    }
                    cx.notify();
                }
            }
            SessionEvent::Activity => self.record_tab_activity(id, cx),
            SessionEvent::AgentsPanelChanged => cx.notify(),
            SessionEvent::OpenAgentActivity(helper) => {
                self.open_agent_activity(id, session, helper.clone(), window, cx);
            }
            SessionEvent::OpenProviders => self.open_providers(window, cx),
            SessionEvent::OpenClaudeTab => {
                self.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            }
            // A double Ctrl+C on the idle agent closes its pane as ⌘W does.
            SessionEvent::CloseRequested => self.close_pane(id, window, cx),
            SessionEvent::Reveal => self.reveal_pane(id, window, cx),
            SessionEvent::NewInWorkspace => {
                let root = self
                    .spaces
                    .iter()
                    .find(|space| space.tabs.iter().any(|tab| tab.state.contains(&id)))
                    .map_or_else(|| self.root(), |space| space.root.clone());
                session.update(cx, |session, cx| session.change_cwd(root, window, cx));
                self.schedule_save(cx);
            }
            SessionEvent::OpenScreen(screen) => {
                self.open_screen(*screen, Some(session.clone()), window, cx)
            }
            SessionEvent::BugReport(hint) => {
                self.open_bug_report(hint, window, cx);
            }
            SessionEvent::MusicCommand(args) => self.open_music(args, window, cx),
            SessionEvent::ForkCreated { original } => {
                if matches!(&self.overlay, Some((Overlay::Fork(view), _)) if view.read(cx).is_for(session))
                {
                    self.close_overlay(window, cx);
                }
                self.finish_fork(id, session, original.clone(), window, cx);
            }
            SessionEvent::OpenMemory(target) => {
                self.open_memory(Some(session), target.clone(), window, cx)
            }
            SessionEvent::Effort(level) => {
                if let Some(level) = crate::shared::surge::Level::of(level) {
                    self.play_surge(level, cx)
                }
            }
            SessionEvent::DesignCanvas(canvas) => {
                self.show_design_canvas(canvas.clone(), id, window, cx)
            }
            SessionEvent::Device(intent) => {
                // A device an agent starts itself still shows in the app.
                if crate::features::devices::hub(cx).read(cx).prefs().enabled {
                    let intent = intent.clone();
                    self.devices
                        .update(cx, |panel, cx| panel.follow(intent, cx));
                }
            }
            SessionEvent::DeviceCommand(command) => {
                let command = command.clone();
                self.devices
                    .update(cx, |panel, cx| panel.activity(command, cx));
            }
            SessionEvent::OpenWeb(url) => self.open_web(url.clone(), Some(id), true, window, cx),
            SessionEvent::OpenArtifact(artifact) => self.open_artifact(artifact, window, cx),
            SessionEvent::OpenFile { path, line } => {
                self.open_file_at(path.clone(), *line, window, cx)
            }
            SessionEvent::AgentWeb(url) => {
                self.open_agent_page(url.clone(), Some(id), true, window, cx)
            }
            SessionEvent::Notice { level, message } => {
                let source = self.pane_title(id);
                let origin = notices::Origin {
                    pane: id,
                    conversation: session.read(cx).conversation(),
                };
                let (level, message) = (*level, message.clone());
                self.notices.update(cx, |store, cx| {
                    let now = std::time::Instant::now();
                    store.push(level, message, source, Some(origin), now);
                    cx.notify();
                });
                cx.notify();
            }
            SessionEvent::HandOff { engine, prompt } => {
                self.open_hand_off(id, session, *engine, prompt.clone(), false, window, cx)
            }
            SessionEvent::AgentHandOff { engine, task } => {
                self.open_agent_hand_off(id, session, *engine, task.clone(), window, cx)
            }
            SessionEvent::HandOffResult { parent, message } => {
                self.deliver_hand_off(*parent, message.clone(), cx)
            }
            SessionEvent::HandOffCancelled { id } => {
                self.cancel_agent_hand_off(session.entity_id(), id, window, cx)
            }
        }
    }

    /// A terminal or history (`target` = folder), file (`target` = file) or
    /// canvas (`target` = its file, or a folder for a new one) pane from the
    /// registered factory; a notice when there is none.
    pub(super) fn new_factory_pane(
        &mut self,
        kind: PaneKind,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let root = self.root();
        self.new_factory_pane_at(kind, target, &root, window, cx)
    }

    fn new_factory_pane_at(
        &mut self,
        kind: PaneKind,
        target: PathBuf,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let factories = PaneFactories::get(cx);
        let factory = match kind {
            PaneKind::Terminal => factories.terminal,
            PaneKind::File => factories.file,
            PaneKind::History => factories.history,
            PaneKind::Canvas => factories.canvas,
            PaneKind::Tower => factories.tower,
            PaneKind::Artifacts => factories.artifacts,
            PaneKind::Agent | PaneKind::Browser => None,
        };
        let Some(factory) = factory else {
            window.push_notification(
                Notification::info(format!(
                    "{} {}",
                    super::sidebars::pane_kind_name(kind, cx),
                    language::text(cx, "workspace.pane_kind.unavailable")
                )),
                cx,
            );
            return None;
        };
        // A canvas started from a folder gets a new file; the folder stays
        // its cwd, so splitting from it opens the next one there too.
        let (canvas_cwd, target) = match kind {
            PaneKind::Canvas if target.extension().is_none_or(|e| e != "json") => {
                (Some(target), crate::features::canvas::new_canvas_path())
            }
            _ => (None, target),
        };
        let item = factory(target.clone(), window, cx);
        let id = self.alloc_id();
        let (cwd, path) = match kind {
            PaneKind::File => (
                target
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| root.to_path_buf()),
                Some(target),
            ),
            PaneKind::Canvas => (
                canvas_cwd.unwrap_or_else(|| root.to_path_buf()),
                Some(target),
            ),
            _ => (target, None),
        };
        // A terminal whose shell exits (`exit`, Ctrl-D) closes its pane; a
        // double Ctrl+C at its idle prompt closes it as ⌘W does.
        let subscriptions = item
            .view
            .clone()
            .downcast::<crate::features::terminal::TerminalView>()
            .ok()
            .map(|terminal| {
                cx.subscribe_in(
                    &terminal,
                    window,
                    move |this, _, event: &crate::features::terminal::TerminalEvent, window, cx| {
                        use crate::features::terminal::TerminalEvent;
                        match event {
                            TerminalEvent::Exited => this.close_pane_now(id, window, cx),
                            TerminalEvent::CloseRequested => this.close_pane(id, window, cx),
                            TerminalEvent::TitleChanged => {}
                            // It may have moved (`cd`): the docked panels
                            // follow the focused shell without a redraw.
                            TerminalEvent::ShellWrote => {
                                if this.focused_pane() == Some(id) {
                                    this.sync_sidebar_cwd(cx);
                                    this.sync_docked(window, cx);
                                }
                            }
                        }
                    },
                )
            })
            .into_iter()
            .collect();
        let mut pane = Pane {
            item,
            session: None,
            cwd,
            path,
            session_file: None,
            conversation: 0,
            title: SharedString::default(),
            running: false,
            needs_you: false,
            todo: None,
            _subscriptions: subscriptions,
        };
        pane.sync_chrome(cx);
        if kind == PaneKind::Canvas
            && let Ok(canvas) = pane.item.view.clone().downcast::<CanvasView>()
        {
            canvas.update(cx, |canvas, _| canvas.set_cwd(pane.cwd.clone()));
            pane._subscriptions.push(cx.subscribe_in(
                &canvas,
                window,
                move |this, _, event: &CanvasEvent, window, cx| match event {
                    // Its agent's asks go where an agent pane's do, shown
                    // as this canvas pane.
                    CanvasEvent::AgentStarted(session) => {
                        let subscription = cx.subscribe_in(
                            session,
                            window,
                            move |this, session, event: &SessionEvent, window, cx| {
                                this.on_session_event(id, session, event, window, cx)
                            },
                        );
                        if let Some(pane) = this.panes.get_mut(&id) {
                            pane._subscriptions.push(subscription);
                        }
                    }
                },
            ));
        }
        if kind == PaneKind::Artifacts
            && let Ok(artifacts) = pane.item.view.clone().downcast::<ArtifactsView>()
        {
            pane._subscriptions.push(cx.subscribe_in(
                &artifacts,
                window,
                move |this, _, event: &ArtifactsEvent, window, cx| match event {
                    // Its tab's title and what is saved of it follow.
                    ArtifactsEvent::Shown => {
                        this.refresh_titles(cx);
                        this.schedule_save(cx);
                    }
                    ArtifactsEvent::Run(prompt) => {
                        let root = this.root();
                        let prompt = Some(prompt.clone());
                        this.open_tab(PaneKind::Agent, root, prompt, None, window, cx);
                    }
                    ArtifactsEvent::OpenWeb(url) => {
                        this.open_web(url.clone(), Some(id), true, window, cx)
                    }
                },
            ));
        }
        self.panes.insert(id, pane);
        Some(id)
    }

    /// The artifacts pane `id` shows, if it is one.
    pub(super) fn artifacts_view(&self, id: PaneId) -> Option<Entity<ArtifactsView>> {
        let pane = self.panes.get(&id)?;
        (pane.item.kind == PaneKind::Artifacts)
            .then(|| pane.item.view.clone().downcast().ok())
            .flatten()
    }

    /// The canvas pane `id` shows, if it is one.
    pub(super) fn canvas_view(&self, id: PaneId) -> Option<Entity<CanvasView>> {
        self.panes.get(&id)?.item.view.clone().downcast().ok()
    }

    /// Pane `id`'s agent: its own, or the one floating in its canvas.
    pub(super) fn pane_agent(&self, id: PaneId, cx: &App) -> Option<Entity<SessionView>> {
        self.panes
            .get(&id)?
            .session
            .clone()
            .or_else(|| self.canvas_view(id)?.read(cx).agent_session())
    }

    /// Whether built tab `tab` has an agent a server runs, which "Leave
    /// running in background" can leave there.
    pub(super) fn tab_runs_on_server(&self, tab: &Tab, cx: &App) -> bool {
        tab.is_built()
            && tab.leaves().into_iter().any(|id| {
                self.pane_agent(id, cx)
                    .is_some_and(|agent| agent.read(cx).on_server(cx).is_some())
            })
    }

    /// A pane for an already built file view of `path`.
    pub(super) fn file_pane(&mut self, item: PaneItem, path: PathBuf, cx: &App) -> PaneId {
        let cwd = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.root());
        self.register_built_pane(item, cwd, Some(path), cx)
    }

    pub(super) fn register_built_pane(
        &mut self,
        item: PaneItem,
        cwd: PathBuf,
        path: Option<PathBuf>,
        cx: &App,
    ) -> PaneId {
        let id = self.alloc_id();
        let mut pane = Pane {
            item,
            session: None,
            cwd,
            path,
            session_file: None,
            conversation: 0,
            title: SharedString::default(),
            running: false,
            needs_you: false,
            todo: None,
            _subscriptions: Vec::new(),
        };
        pane.sync_chrome(cx);
        self.panes.insert(id, pane);
        id
    }

    pub(super) fn relay_terminal_pane<'a>(
        &self,
        machine: &str,
        id: &str,
        cx: &'a App,
    ) -> Option<(PaneId, &'a crate::features::terminal::TerminalView)> {
        self.panes.iter().find_map(|(&pane, entry)| {
            let terminal = entry.terminal_view()?.read(cx);
            terminal
                .follows_terminal(machine, id)
                .then_some((pane, terminal))
        })
    }

    pub(super) fn show_relay_terminal(
        &mut self,
        machine: String,
        title: SharedString,
        connection: crate::features::remote::RelayTerminal,
        beside: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::features::terminal::{TerminalEvent, TerminalView};
        let existing = self.relay_terminal_pane(&machine, connection.id(), cx);
        if let Some((id, terminal)) = existing
            && !terminal.can_reattach()
        {
            self.reveal_pane(id, window, cx);
            return;
        }
        let replace = existing.map(|(id, _)| id);
        // Attach replays recent output, so start with an empty emulator.
        let terminal =
            cx.new(|cx| TerminalView::new_remote(machine, title, connection, window, cx));
        let title_view = terminal.clone();
        let item = PaneItem {
            kind: PaneKind::Terminal,
            view: terminal.clone().into(),
            focus: terminal.focus_handle(cx),
            title: Rc::new(move |cx| title_view.read(cx).title()),
            unsaved: None,
        };
        let id = if let Some(id) = replace {
            let pane = self.panes.get_mut(&id).unwrap();
            pane.item = item;
            pane._subscriptions.clear();
            pane.sync_chrome(cx);
            id
        } else {
            // This root only places the tab; the relay supplies the shell's folder.
            self.register_built_pane(item, self.root(), None, cx)
        };
        let subscription =
            cx.subscribe_in(
                &terminal,
                window,
                move |this, _, event, window, cx| match event {
                    TerminalEvent::Exited => {
                        if let Some((space, index)) =
                            this.spaces.iter().enumerate().find_map(|(space, entry)| {
                                entry
                                    .tabs
                                    .iter()
                                    .position(|tab| tab.state.contains(&id))
                                    .map(|index| (space, index))
                            })
                        {
                            this.close_panes_now_in_tab(space, index, &[id], window, cx);
                        }
                    }
                    TerminalEvent::TitleChanged => {
                        if let Some(pane) = this.panes.get_mut(&id)
                            && pane.sync_chrome(cx)
                        {
                            cx.notify();
                        }
                    }
                    TerminalEvent::CloseRequested => this.close_pane(id, window, cx),
                    // Only a shell of this computer tells it.
                    TerminalEvent::ShellWrote => {}
                },
            );
        self.panes
            .get_mut(&id)
            .unwrap()
            ._subscriptions
            .push(subscription);
        if replace.is_some() {
            self.reveal_pane(id, window, cx);
            return;
        }
        // Beside a pane of the shown tab, along the side `tile` picks.
        let beside = beside.filter(|pane| self.tab().is_some_and(|tab| tab.state.contains(pane)));
        let axis = beside.and_then(|pane| {
            match self
                .pane_sizes(window)
                .into_iter()
                .find(|(id, ..)| *id == pane)
            {
                Some((_, w, h)) => tile_axis(w, h),
                None => Some(SplitAxis::Horizontal),
            }
        });
        match beside.zip(axis) {
            Some((pane, axis)) => self.split_built_pane(pane, id, axis, false, window, cx),
            None => self.push_pane_tab(id, window, cx),
        }
    }

    /// A new terminal for the shown tab when it is another machine's: on
    /// that machine, never this computer (`beside` the focused pane, else a
    /// tab of its own), or a notification of why it can't open there.
    /// Whether the tab is such a tab.
    pub(super) fn open_remote_terminal(
        &mut self,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((machine, start)) = self.tab_terminal_start(cx) else {
            return false;
        };
        let beside = self.focused_pane().filter(|_| beside);
        self.open_terminal_there(&machine, start, beside, window, cx);
        true
    }

    /// A new terminal on the machine whose key is `machine`, in `start`'s
    /// folder there (`beside` that pane, else a tab of its own), or a
    /// notification of why it can't open there (`start`'s `Err`).
    pub(super) fn open_terminal_there(
        &mut self,
        machine: &str,
        start: Result<String, String>,
        beside: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::features::remote::StartTerminal;
        match start {
            Ok(cwd) => {
                let (rows, cols) = crate::features::terminal::INITIAL_GRID;
                let start = StartTerminal::Open { cwd, rows, cols };
                self.open_relay_terminal(machine, start, beside, window, cx);
            }
            Err(why) => window.push_notification(Notification::info(why), cx),
        }
    }

    /// The machine (its key) the shown tab's new terminal opens on when it
    /// is another machine's, with where it opens there (`Ok`): that
    /// session's or terminal's folder as the machine lists it, else the
    /// account's home (`~`); or why it can't (`Err`). `None` for this
    /// computer. The focused pane decides when it is an agent or a terminal
    /// (of this computer or of another machine); with none of those
    /// focused, the first of the tab's panes that follows a session on
    /// another machine or is a terminal there.
    pub(super) fn tab_terminal_start(&self, cx: &App) -> Option<(String, Result<String, String>)> {
        let tab = self.tab()?;
        match tab
            .focused()
            .and_then(|id| self.pane_terminal_start(id, cx))
        {
            Some(focused) => focused,
            None => tab
                .leaves()
                .into_iter()
                .find_map(|id| self.pane_terminal_start(id, cx).flatten()),
        }
    }

    /// Where a new terminal beside pane `id` opens: on another machine
    /// (`Some(Some(..))`, as [`Self::tab_terminal_start`] says), on this
    /// computer (`Some(None)`, an agent or terminal here), or nothing to
    /// tell (`None`, any other pane).
    fn pane_terminal_start(
        &self,
        id: PaneId,
        cx: &App,
    ) -> Option<Option<(String, Result<String, String>)>> {
        use crate::features::remote;
        let pane = self.panes.get(&id)?;
        let home = || "~".to_owned();
        if let Some(session) = &pane.session {
            let Some(at) = session.read(cx).remote_session() else {
                return Some(None);
            };
            let start =
                remote::terminal_machine(&at.machine, &at.machine_name, cx).map(|machine| {
                    machine
                        .sessions
                        .iter()
                        .find(|session| session.id == at.session)
                        .and_then(|session| session.cwd.clone())
                        .unwrap_or_else(home)
                });
            return Some(Some((at.machine.clone(), start)));
        }
        let relay = pane.terminal_view();
        let Some((view, fingerprint)) = relay.as_ref().and_then(|view| {
            let view = view.read(cx);
            Some((view, view.relay_machine()?))
        }) else {
            return (pane.item.kind == PaneKind::Terminal).then_some(None);
        };
        let start = remote::terminal_machine(fingerprint, &view.title(), cx).map(|machine| {
            machine
                .terminals
                .iter()
                .flatten()
                .find(|info| view.follows_terminal(fingerprint, &info.terminal))
                .map_or_else(home, |info| info.cwd.clone())
        });
        Some(Some((fingerprint.to_owned(), start)))
    }

    pub(super) fn new_pane(
        &mut self,
        kind: PaneKind,
        target: PathBuf,
        prompt: Option<String>,
        resume: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        match kind {
            // Register the pane before starting its backend. Activation
            // starts shown agents after the new tab has been inserted.
            // An agent runs the engine it was asked on, else the one chosen
            // for new tabs, whatever the active tab runs.
            PaneKind::Agent => {
                let engine = self
                    .next_engine
                    .take()
                    .unwrap_or_else(pi_rpc::Engine::for_new_tabs);
                Some(self.new_agent_pane(target, prompt, resume, engine, false, window, cx))
            }
            PaneKind::Browser => None, // Only an existing stage can become a browser pane.
            PaneKind::Terminal
            | PaneKind::File
            | PaneKind::History
            | PaneKind::Canvas
            | PaneKind::Tower
            | PaneKind::Artifacts => self.new_factory_pane(kind, target, window, cx),
        }
    }

    /// Pane `saved` of workspace `space`, in the folder it was saved in.
    /// When that folder is gone, an agent keeps it and says so (see
    /// `BackendStatus::FolderMissing`): its conversation never resumes
    /// elsewhere. A terminal, Git or Tower pane, which holds nothing to
    /// lose, opens in the workspace's folder and says so, still saved with
    /// its own.
    pub(super) fn restore_pane_in_space(
        &mut self,
        space: usize,
        saved: &SavedPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let root = self.spaces[space].root.clone();
        let opened_in = |cx: &mut Context<Self>, window: &mut Window| {
            if saved.cwd.is_dir() {
                return saved.cwd.clone();
            }
            let instead = if root.is_dir() {
                root.clone()
            } else {
                crate::cli::default_cwd()
            };
            window.push_notification(
                Notification::warning(format!(
                    "{} {}. {} {} {} {}",
                    language::text(cx, "workspace.restore.missing.prefix"),
                    saved.cwd.display(),
                    language::text(
                        cx,
                        match saved.kind {
                            PaneKind::History => "workspace.restore.missing.git",
                            PaneKind::Tower => "workspace.restore.missing.tower",
                            _ => "workspace.restore.missing.terminal",
                        }
                    ),
                    language::text(cx, "workspace.restore.missing.opened_in"),
                    instead.display(),
                    language::text(cx, "workspace.restore.missing.instead")
                )),
                cx,
            );
            instead
        };
        let id = match saved.kind {
            PaneKind::Browser => return None,
            PaneKind::Agent => {
                // A tab keeps the engine it was saved with; one that follows
                // a server session and was saved without one (before Claude
                // Code tabs ran there) runs Gentle Shell, as that server did.
                let engine = match (saved.engine, &saved.served) {
                    (Some(engine), _) => engine,
                    (None, Some(_)) => pi_rpc::Engine::Gentle,
                    (None, None) => pi_rpc::Engine::for_new_tabs(),
                };
                // A Claude Code tab resumes from the transcript Claude Code
                // saved; a Gentle Shell tab, from its session file.
                let resume = match engine {
                    pi_rpc::Engine::Claude => saved.claude_transcript.clone(),
                    pi_rpc::Engine::Gentle => saved.session.clone(),
                };
                let resume = resume.filter(|path| {
                    // WSL reports a distro path, not a path Windows can check.
                    matches!(
                        crate::features::backend::for_tab(&saved.cwd),
                        gentle_core::backend::Backend::Wsl { .. }
                    ) || path.exists()
                });
                // A Claude Code fork Claude Code hadn't saved yet starts
                // again from where it went on.
                let fork = saved
                    .claude_fork
                    .clone()
                    .filter(|_| engine.is_claude() && resume.is_none());
                // Started once its tab is shown (see `start_shown`).
                let id =
                    self.new_agent_pane(saved.cwd.clone(), None, resume, engine, false, window, cx);
                if let Some(session) = self.panes.get(&id).and_then(|p| p.session.clone()) {
                    let (title, served) = (saved.title.clone(), saved.served.clone());
                    let (child, tool) = (saved.hand_off_child, saved.hand_off_tool);
                    session.update(cx, |s, _| {
                        s.set_restored_title(title);
                        s.follow_served(served);
                        s.restore_hand_off_tool(tool);
                        if child {
                            s.mark_hand_off_child();
                        }
                        if let Some(fork) = fork {
                            s.fork_claude_on_start(fork.session, fork.at);
                        }
                    });
                }
                if let Some(pane) = self.panes.get_mut(&id) {
                    pane.sync_chrome(cx);
                }
                return Some(id);
            }
            PaneKind::Terminal => {
                PaneFactories::get(cx).terminal.as_ref()?;
                let cwd = opened_in(cx, window);
                self.new_factory_pane_at(PaneKind::Terminal, cwd, &root, window, cx)?
            }
            PaneKind::File => {
                let path = saved.path.clone().filter(|p| p.is_file())?;
                PaneFactories::get(cx).file.as_ref()?;
                return self.new_factory_pane_at(PaneKind::File, path, &root, window, cx);
            }
            PaneKind::Tower => {
                PaneFactories::get(cx).tower.as_ref()?;
                let cwd = opened_in(cx, window);
                self.new_factory_pane_at(PaneKind::Tower, cwd, &root, window, cx)?
            }
            PaneKind::Artifacts => {
                PaneFactories::get(cx).artifacts.as_ref()?;
                let cwd = saved.cwd.clone();
                let id = self.new_factory_pane_at(PaneKind::Artifacts, cwd, &root, window, cx)?;
                // The artifact it had open; one deleted since opens the list.
                if let Some(artifact) = saved.path.as_ref().and_then(|path| path.file_name())
                    && let Some(view) = self.artifacts_view(id)
                {
                    let artifact = artifact.to_string_lossy();
                    view.update(cx, |view, cx| {
                        view.open_artifact(&artifact, saved.title.clone(), cx)
                    });
                }
                if let Some(pane) = self.panes.get_mut(&id) {
                    pane.sync_chrome(cx);
                }
                return Some(id);
            }
            PaneKind::History => {
                PaneFactories::get(cx).history.as_ref()?;
                let cwd = opened_in(cx, window);
                self.new_factory_pane_at(PaneKind::History, cwd, &root, window, cx)?
            }
            PaneKind::Canvas => {
                let path = saved.path.clone()?;
                PaneFactories::get(cx).canvas.as_ref()?;
                let id = self.new_factory_pane_at(PaneKind::Canvas, path, &root, window, cx)?;
                // Its agent works in the folder it had and picks up its
                // conversation the next time it opens (or says its folder
                // is gone, as an agent tab does).
                let resume = saved.session.clone().filter(|p| p.exists());
                if let Some(pane) = self.panes.get_mut(&id) {
                    pane.cwd = saved.cwd.clone();
                    pane.session_file = resume.clone();
                }
                if let Some(canvas) = self.canvas_view(id) {
                    canvas.update(cx, |canvas, _| {
                        canvas.set_cwd(saved.cwd.clone());
                        if let Some(resume) = resume {
                            canvas.resume_agent(resume);
                        }
                    });
                }
                return Some(id);
            }
        };
        // Saved with its own folder, wherever it opened.
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.cwd = saved.cwd.clone();
        }
        Some(id)
    }

    pub(super) fn open_tab(
        &mut self,
        kind: PaneKind,
        target: PathBuf,
        prompt: Option<String>,
        resume: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self.next_engine;
        let first = self.spaces.is_empty();
        let Some(pane) = self.new_pane(
            kind,
            target.clone(),
            prompt.clone(),
            resume.clone(),
            window,
            cx,
        ) else {
            return;
        };
        // With no workspace here the pane's folder becomes one: when another
        // window holds that folder the tab opens there instead (a workspace
        // lives in one window), and this pane, not started yet, goes.
        if first && let Some(folder) = self.panes.get(&pane).map(|p| self.pane_cwd(p, cx)) {
            let shown = folder.clone();
            let there = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                this.show_folder(shown, window, cx);
                this.next_engine = engine;
                this.open_tab(kind, target, prompt, resume, window, cx);
                this.next_engine = None;
            };
            if self.send_to_owner(&folder, there, cx).is_none() {
                self.drop_pane(pane, cx);
                return;
            }
        }
        self.push_pane_tab(pane, window, cx);
    }

    /// [`Self::open_tab`] for an agent on `engine`, whatever the active
    /// tab runs (a Gentle Shell conversation opens on Gentle Shell).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_tab_on(
        &mut self,
        engine: pi_rpc::Engine,
        kind: PaneKind,
        target: PathBuf,
        prompt: Option<String>,
        resume: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.next_engine = Some(engine);
        self.open_tab(kind, target, prompt, resume, window, cx);
        self.next_engine = None;
    }

    /// Build tab `tab_index` of workspace `space_index` if it is still an
    /// unbuilt placeholder.
    pub(super) fn ensure_tab_built(
        &mut self,
        space_index: usize,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = self
            .spaces
            .get(space_index)
            .and_then(|space| space.tabs.get(tab_index))
            .and_then(|tab| tab.state.unbuilt())
            .cloned();
        let Some(saved) = saved else {
            return;
        };
        let leaves = saved.layout.leaves();
        let mut built = Vec::new();
        let tree = saved.layout.filter_map(&mut |pane: &SavedPane| {
            let id = self.restore_pane_in_space(space_index, pane, window, cx);
            built.push(id);
            id
        });
        let Some(tree) = tree else {
            // Nothing could be restored; keep the workspace empty if this
            // was its last tab, rather than silently launching another agent.
            self.spaces[space_index].tabs.remove(tab_index);
            tab_panel::after_removal(&mut self.spaces[space_index], tab_index);
            self.prune_tab_selection(cx);
            return;
        };
        let focused = built
            .get(saved.focused.min(leaves.len().saturating_sub(1)))
            .copied()
            .flatten()
            .or_else(|| tree.leaves().first().copied())
            .unwrap_or_default();
        if let Some(tab) = self.spaces[space_index].tabs.get_mut(tab_index) {
            tab.state.set_built(tree, focused);
        }
        self.adopt_saved_homes(&saved, &built);
    }

    pub(super) fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let space_index = self.current;
        let Some(space) = self.space_mut() else {
            return;
        };
        let index = index.min(space.tabs.len().saturating_sub(1));
        tab_panel::record_previous(space, index);
        space.active = index;
        // A tab that restores nothing (its file is gone) is dropped and the
        // tab shown before it (else the next one) takes its place, so the
        // shown tab is always built.
        loop {
            let active = self.spaces[space_index].active;
            if !self.spaces[space_index]
                .tabs
                .get(active)
                .is_some_and(|t| !t.is_built())
            {
                break;
            }
            self.ensure_tab_built(space_index, active, window, cx);
        }
        self.focus_active(window, cx);
        self.start_shown(window, cx);
        // One selection: the tab shown selects its machine (another
        // machine's session) or its workspace (this computer).
        self.selected_machine = self.spaces[space_index]
            .tabs
            .get(self.spaces[space_index].active)
            .and_then(|tab| self.tab_machine(&tab.state, cx));
        self.schedule_save(cx);
        cx.notify();
    }

    /// Start the backends of the shown tab's agents: restored tabs start the
    /// first time they are shown rather than all at launch.
    pub(super) fn start_shown(&self, window: &mut Window, cx: &mut App) {
        let Some(tab) = self.tab() else { return };
        for id in tab.leaves() {
            if let Some(session) = self.panes.get(&id).and_then(|p| p.session.as_ref()) {
                session.update(cx, |s, cx| s.ensure_started(window, cx));
            }
        }
    }

    /// Focus the active tab's focused pane, or the workspace's own root
    /// handle when there is no pane (an empty workspace): the root handle is
    /// what keeps the window-level shortcuts reachable there. While pane mode
    /// is on the keyboard stays on its handle, so a pane's own keys (Enter,
    /// Tab, Backspace, an IME) can't act; the highlight follows the focused
    /// pane anyway, and every way out of the mode clears it before calling
    /// this.
    pub(super) fn focus_active(&self, window: &mut Window, cx: &mut App) {
        if self.pane_mode {
            self.pane_mode_focus.focus(window, cx);
            return;
        }
        // Leaving pane mode on a browser card hands it the keyboard.
        if let Some(card) = self.take_pane_mode_card(cx) {
            card.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        if let Some(pane) = self.focused_pane().and_then(|id| self.panes.get(&id)) {
            pane.item.focus.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
    }

    /// Pane mode lasts while its handle holds the keyboard. `away` (something
    /// covers the panes, or the window went to the background) ends it and
    /// hands the keyboard back to the active pane; focus leaving the handle
    /// (a click in a pane, Tab) ends it too, and whatever took the focus
    /// keeps it. Called on every render.
    pub(super) fn sync_pane_mode(
        &mut self,
        away: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_mode {
            return;
        }
        let parked = self.pane_mode_focus.is_focused(window);
        if away || !parked {
            self.pane_mode = false;
            if parked {
                self.focus_active(window, cx);
            } else {
                self.take_pane_mode_card(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn focus_pane(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.take_pane_mode_card(cx);
        if let Some(tab) = self.tab_mut()
            && tab.state.contains(&pane)
        {
            tab.state.set_focused(pane);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Mark read the notices from the session pane `id` shows now; whether
    /// any was unread.
    pub(super) fn read_notices_of(&self, id: PaneId, cx: &mut App) -> bool {
        let Some(pane) = self.panes.get(&id) else {
            return false;
        };
        let origin = notices::Origin {
            pane: id,
            conversation: pane.conversation,
        };
        self.notices
            .update(cx, |store, _| store.mark_read_from(origin))
    }

    /// Whether a notice's pane is still open and still shows the session
    /// that sent it.
    pub(super) fn notice_reach(&self, origin: &notices::Origin) -> notices::Reach {
        origin.reach(self.panes.get(&origin.pane).map(|p| p.conversation))
    }

    /// Show the pane wherever it lives: its workspace, its tab, then focus.
    pub(super) fn reveal_pane(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((space, tab)) = self.pane_location(pane) else {
            return;
        };
        if space != self.current {
            self.spaces[space].active = tab;
            self.switch_workspace(space, window, cx);
        } else {
            self.activate(tab, window, cx);
        }
        self.focus_pane(pane, window, cx);
    }

    /// Show the first pane `wanted` picks among the tabs not built yet, in
    /// any workspace: its tab is built and shown as any other, with that pane
    /// focused. False when there is none.
    pub(super) fn reveal_saved_pane(
        &mut self,
        wanted: impl Fn(&SavedPane) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let found = self.spaces.iter().enumerate().find_map(|(s, space)| {
            space.tabs.iter().enumerate().find_map(|(t, tab)| {
                let panes = tab.state.unbuilt()?.layout.leaves();
                Some((s, t, panes.iter().position(&wanted)?))
            })
        });
        let Some((space, tab, pane)) = found else {
            return false;
        };
        if let TabState::Unbuilt(saved) = &mut self.spaces[space].tabs[tab].state {
            saved.focused = pane;
        }
        if space != self.current {
            self.spaces[space].active = tab;
            self.switch_workspace(space, window, cx);
        } else {
            self.activate(tab, window, cx);
        }
        if let Some(pane) = self.focused_pane() {
            self.focus_pane(pane, window, cx);
        }
        true
    }

    pub(super) fn pane_location(&self, pane: PaneId) -> Option<(usize, usize)> {
        self.spaces.iter().enumerate().find_map(|(s, space)| {
            space
                .tabs
                .iter()
                .position(|tab| tab.state.contains(&pane))
                .map(|t| (s, t))
        })
    }

    /// Split the focused pane: with `what`, that kind and target; otherwise
    /// the focused pane's kind in its folder (or on its file). `before`
    /// places the new pane before the focused one (left or above).
    pub(super) fn split(
        &mut self,
        axis: SplitAxis,
        what: Option<(PaneKind, PathBuf)>,
        before: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Pane mode's selection is a card: the focused pane is not the target.
        if self.pane_mode_card(cx).is_some() {
            return;
        }
        let Some(focused) = self.focused_pane() else {
            if !self.ask_for_workspace(window, cx) {
                let root = self.root();
                self.open_tab(PaneKind::Agent, root, None, None, window, cx);
            }
            return;
        };
        let (kind, target) = match what {
            Some(what) => what,
            None => {
                let pane = &self.panes[&focused];
                // The relay terminal's workspace folder is only for tab
                // placement; another machine's diff has no file here.
                if pane
                    .terminal_view()
                    .is_some_and(|view| view.read(cx).is_remote())
                    || pane.machine_folder(cx).is_some()
                {
                    return;
                }
                // Browser pages aren't created by duplicating an existing stage.
                let kind = if pane.item.kind == PaneKind::Browser {
                    PaneKind::Agent
                } else {
                    pane.item.kind
                };
                let target = match (kind, &pane.path) {
                    (PaneKind::File, Some(path)) => path.clone(),
                    _ => self.pane_cwd(pane, cx),
                };
                (kind, target)
            }
        };
        let Some(pane) = self.new_pane(kind, target, None, None, window, cx) else {
            return;
        };
        let room = self
            .pane_sizes(window)
            .into_iter()
            .find(|(id, ..)| *id == focused)
            .is_none_or(|(_, w, h)| fits_split(axis, w, h));
        if !room {
            self.push_pane_tab(pane, window, cx);
            return;
        }
        self.split_built_pane(focused, pane, axis, before, window, cx);
    }

    pub(super) fn split_built_pane(
        &mut self,
        focused: PaneId,
        pane: PaneId,
        axis: SplitAxis,
        before: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tree) = self.tab_mut().and_then(|t| t.built_tree_mut()) {
            tree.insert(&focused, pane, axis, before);
        }
        self.focus_pane(pane, window, cx);
        self.schedule_save(cx);
    }

    pub(super) fn toggle_pane_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Pane mode on a card zooms it as its header does; the mode keeps
        // the keyboard.
        if let Some(card) = self.pane_mode_card(cx) {
            card.update(cx, |card, cx| card.toggle_zoom(window, cx));
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        // A browser in its own tab can still zoom away sibling cards in the dock.
        let browser = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .is_some_and(|p| p.item.kind == PaneKind::Browser);
        if let Some(TabState::Built { tree, zoomed, .. }) = self.tab_mut().map(|tab| &mut tab.state)
            && (browser || matches!(tree, PaneTree::Split { .. }))
        {
            *zoomed = !*zoomed;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// Move focus to the spatial neighbour of the focused pane.
    pub(super) fn focus_neighbour(
        &mut self,
        direction: PaneDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focus_browser_neighbour(direction, window, cx)
            || self.tab().and_then(|tab| tab.state.zoomed_pane()).is_some()
        {
            return;
        }
        let Some(focused) = self.focused_pane() else {
            return;
        };
        let Some(tree) = self.tab().and_then(|t| t.built_tree()) else {
            return;
        };
        // `neighbour` wants the full size the tree fills, not the pane's.
        let (w, h) = self.pane_area(window);
        if let Some(next) = tree.neighbour(&focused, direction, w, h) {
            self.focus_pane(next, window, cx);
        }
    }

    /// Move the focused pane's nearest border in `direction` by one step
    /// (tmux `resize-pane`), keeping both sides of the changed split at
    /// least the pane minimum.
    pub(super) fn resize_pane(
        &mut self,
        direction: PaneDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const STEP: f32 = 0.05;
        if self.tab().and_then(|tab| tab.state.zoomed_pane()).is_some()
            || self.pane_mode_card(cx).is_some()
        {
            return;
        }
        let Some(focused) = self.focused_pane() else {
            return;
        };
        let (w, h) = self.pane_area(window);
        let min_px = match direction {
            PaneDirection::Left | PaneDirection::Right => MIN_PANE_WIDTH,
            PaneDirection::Up | PaneDirection::Down => MIN_PANE_HEIGHT,
        };
        let Some(tree) = self.tab_mut().and_then(|t| t.built_tree_mut()) else {
            return;
        };
        if tree.resize_toward(&focused, direction, STEP, min_px, w, h) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// A new pane tiled like Hyprland's dwindle: the focused pane splits
    /// along its longer side (the other one if only that fits), so panes
    /// spiral in instead of lining up in one row. No room: a new tab.
    pub(super) fn tile(
        &mut self,
        what: Option<(PaneKind, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.focused_pane();
        let axis = self
            .pane_sizes(window)
            .into_iter()
            .find(|(id, ..)| Some(*id) == focused)
            .and_then(|(_, w, h)| tile_axis(w, h))
            // No size yet, or no room either way: `split` opens a tab.
            .unwrap_or(SplitAxis::Horizontal);
        self.split(axis, what, false, window, cx);
    }

    pub(super) fn split_with_kind(
        &mut self,
        kind: PaneKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if kind == PaneKind::Terminal && self.open_remote_terminal(true, window, cx) {
            return;
        }
        let cwd = self.active_cwd(cx);
        self.tile(Some((kind, cwd)), window, cx);
    }

    /// An agent action belongs to its issuer even when another pane now has
    /// focus. Window actions without an issuer belong to the focused pane.
    pub(super) fn refuse_for_remote(
        &self,
        source: Option<&Entity<SessionView>>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(reason) = self.remote_refusal(source, cx) else {
            return false;
        };
        window.push_notification(Notification::info(reason), cx);
        true
    }

    /// Why a screen that reads this computer is refused for `source` (else
    /// the focused pane's agent) when it follows another machine's session;
    /// `None` for an agent of this computer.
    pub(super) fn remote_refusal(
        &self,
        source: Option<&Entity<SessionView>>,
        cx: &App,
    ) -> Option<String> {
        let at = self.remote_at(source, cx)?;
        // Its machine may run its Git, which none of these screens is.
        Some(match crate::features::remote::session_folder(&at, cx) {
            Some(_) => crate::features::remote::here_only(&at.machine_name, cx),
            None => crate::features::remote::conversation_only(&at.machine_name),
        })
    }

    /// The other machine's session `source` (else the focused pane's agent)
    /// follows; `None` for an agent of this computer.
    pub(super) fn remote_at(
        &self,
        source: Option<&Entity<SessionView>>,
        cx: &App,
    ) -> Option<crate::features::remote::SessionRef> {
        let session = match source {
            Some(session) => Some(session.clone()),
            None => self
                .focused_pane()
                .and_then(|id| self.panes.get(&id))
                .and_then(|pane| pane.session.clone()),
        };
        session.and_then(|session| session.read(cx).remote_session().cloned())
    }

    /// Drop `moving` on `target` at `zone`: beside it on that side, or swap
    /// the two in the middle. A side whose halves wouldn't fit swaps instead.
    pub(super) fn move_pane(
        &mut self,
        moving: PaneId,
        target: PaneId,
        zone: DropZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placement = zone.placement().filter(|(axis, _)| {
            self.pane_sizes(window)
                .into_iter()
                .find(|(id, ..)| *id == target)
                .is_none_or(|(_, w, h)| fits_split(*axis, w, h))
        });
        let Some((axis, before)) = placement else {
            self.swap_panes(moving, target, cx);
            return;
        };
        if moving == target {
            return;
        }
        if let Some(tab) = self.tab_mut()
            && let Some(tree) = tab.built_tree_mut()
        {
            let new_tree = std::mem::replace(tree, PaneTree::Leaf(moving));
            *tree = new_tree.moved(&moving, &target, axis, before);
            tab.state.set_focused(moving);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Where tab `tab_id` dropped on pane `target` of the shown tab at `zone`
    /// would land: that edge's side, or for the middle the longer side (as
    /// ⌘D tiles). `None` when it can't: the shown tab itself, a tab of
    /// another workspace, or a target too small to halve that way.
    pub(super) fn tab_drop_zone(
        &self,
        tab_id: usize,
        target: PaneId,
        zone: DropZone,
        window: &Window,
    ) -> Option<DropZone> {
        let tabs = &self.space()?.tabs;
        let shown = self.tab()?;
        if shown.id == tab_id
            || !shown.state.contains(&target)
            || !tabs.iter().any(|t| t.id == tab_id)
        {
            return None;
        }
        let (_, w, h) = self
            .pane_sizes(window)
            .into_iter()
            .find(|(id, ..)| *id == target)?;
        match zone.placement() {
            Some((axis, _)) => fits_split(axis, w, h).then_some(zone),
            None => tile_axis(w, h).map(|axis| match axis {
                SplitAxis::Horizontal => DropZone::Right,
                SplitAxis::Vertical => DropZone::Bottom,
            }),
        }
    }

    /// Tab `tab_id` dropped on pane `target` of the shown tab at `zone` (see
    /// [`Self::tab_drop_zone`]): its panes leave it, keeping their layout,
    /// and split `target` on that side; the emptied tab is gone and its
    /// focused pane takes focus. Panes move as they are: agents keep their
    /// running session.
    pub(super) fn drop_tab_on_pane(
        &mut self,
        tab_id: usize,
        target: PaneId,
        zone: DropZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((axis, before)) = self
            .tab_drop_zone(tab_id, target, zone, window)
            .and_then(DropZone::placement)
        else {
            return;
        };
        let space = self.current;
        let index_of = |this: &Self| this.spaces[space].tabs.iter().position(|t| t.id == tab_id);
        // A tab not shown yet is built first (it may restore nothing).
        if let Some(index) = index_of(self) {
            self.ensure_tab_built(space, index, window, cx);
        }
        let Some(index) = index_of(self) else { return };
        self.finish_tab_rename(true, window, cx);
        let source = self.spaces[space].tabs.remove(index);
        tab_panel::after_removal(&mut self.spaces[space], index);
        self.prune_tab_selection(cx);
        let TabState::Built { tree, focused, .. } = source.state else {
            return;
        };
        // Its panes remember the tab they were, for its forks and for when
        // they leave the split.
        self.tab_lineage.insert(source.id, source.parent);
        for pane in tree.leaves() {
            self.pane_homes.entry(pane).or_insert(source.id);
        }
        if let Some(shown) = self.tab_mut().and_then(|t| t.built_tree_mut()) {
            graft(shown, &target, tree, axis, before);
        }
        self.start_shown(window, cx);
        self.focus_pane(focused, window, cx);
        self.schedule_save(cx);
    }

    /// Pane `pane` leaves its split for a new tab at `to` (right after its
    /// tab when `None`), which is shown. A tab's only pane stays where it is.
    pub(super) fn move_pane_to_new_tab(
        &mut self,
        pane: PaneId,
        to: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let splits = self
            .space()
            .and_then(|space| space.tabs.iter().find(|t| t.state.contains(&pane)))
            .is_some_and(|tab| tab.state.len() > 1);
        if !splits {
            return;
        }
        // The tab it was before joining the split comes back, forks and all.
        let (id, parent) = match self.take_pane_home(pane) {
            Some((home, parent)) => (home, parent),
            None => (self.alloc_id(), None),
        };
        let Some(space) = self.space_mut() else {
            return;
        };
        let Some(index) = space.tabs.iter().position(|t| t.state.contains(&pane)) else {
            return;
        };
        let tab = &mut space.tabs[index];
        if !tab.state.remove_pane(&pane) {
            return;
        }
        let pinned = tab.pinned;
        let to = gentle_core::workspaces::slot_in_pin_group(
            to.unwrap_or(index + 1),
            pinned,
            space.tabs.iter().take_while(|t| t.pinned).count(),
            space.tabs.len(),
        );
        if to <= space.active {
            space.active += 1;
        }
        space.tabs.insert(
            to,
            Tab {
                id,
                pinned,
                parent,
                state: TabState::Built {
                    zoomed: false,
                    tree: PaneTree::Leaf(pane),
                    focused: pane,
                },
            },
        );
        self.activate(to, window, cx);
    }

    /// A pane dropped on the tab list at `to`: out of its split into a new
    /// tab there, or, alone in its tab, that tab moves there.
    pub(super) fn drop_pane_on_tab_list(
        &mut self,
        pane: PaneId,
        to: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .space()
            .and_then(|s| s.tabs.iter().find(|t| t.state.contains(&pane)))
        else {
            return;
        };
        if tab.state.len() > 1 {
            self.move_pane_to_new_tab(pane, Some(to), window, cx);
        } else {
            let id = tab.id;
            self.move_tab(id, to, cx);
        }
    }

    /// A pane dropped on another workspace's row: a new tab of its own
    /// there, out of its split, or its whole tab when it is the only pane.
    /// Its own workspace's row leaves it where it is, as for a tab.
    pub(super) fn drop_pane_on_workspace(
        &mut self,
        pane: PaneId,
        to: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if to == self.current || to >= self.spaces.len() {
            return;
        }
        let Some(tab) = self
            .space()
            .and_then(|s| s.tabs.iter().find(|t| t.state.contains(&pane)))
        else {
            return;
        };
        let id = if tab.state.len() > 1 {
            self.move_pane_to_new_tab(pane, None, window, cx);
            match self.tab() {
                Some(tab) => tab.id,
                None => return,
            }
        } else {
            tab.id
        };
        self.move_tab_to_workspace(id, to, window, cx);
    }

    /// Every pane of the shown tab in a tab of its own, in reading order
    /// where the tab was: the tab keeps its own pane (its first one when it
    /// has none left), the others follow it, and the tab of the pane that
    /// had focus is shown. A pane whose tab was dropped into the split gets
    /// that tab back, its forks with it.
    pub(super) fn unsplit_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab() else { return };
        let (leaves, focused, pinned) = (tab.leaves(), tab.focused(), tab.pinned);
        if leaves.len() < 2 {
            return;
        }
        let kept = leaves
            .iter()
            .position(|pane| !self.pane_homes.contains_key(pane))
            .unwrap_or(0);
        let mut order = vec![leaves[kept]];
        order.extend(
            leaves
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != kept)
                .map(|(_, p)| *p),
        );
        let tabs: Vec<(usize, Option<usize>)> = order[1..]
            .iter()
            .map(|&pane| match self.take_pane_home(pane) {
                Some(home) => home,
                None => (self.alloc_id(), None),
            })
            .collect();
        let Some(space) = self.space_mut() else {
            return;
        };
        let index = space.active;
        space.tabs[index]
            .state
            .set_built(PaneTree::Leaf(order[0]), order[0]);
        for (offset, (&pane, (id, parent))) in order[1..].iter().zip(tabs).enumerate() {
            space.tabs.insert(
                index + 1 + offset,
                Tab {
                    id,
                    pinned,
                    parent,
                    state: TabState::Built {
                        zoomed: false,
                        tree: PaneTree::Leaf(pane),
                        focused: pane,
                    },
                },
            );
        }
        let shown = order.iter().position(|p| Some(*p) == focused);
        self.activate(index + shown.unwrap_or(0), window, cx);
    }

    /// Close `pane`, asking first when it holds unsaved edits or its agent
    /// is working or waiting on you.
    pub(super) fn close_pane(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.end_relay_pane(pane, window, cx) {
            return;
        }
        let unsaved = self.unsaved_titles([pane], cx);
        let busy = self.busy_titles([pane], cx);
        if unsaved.is_empty() && busy.is_empty() {
            self.close_pane_now(pane, window, cx);
        } else {
            self.confirm_close(unsaved, busy, window, cx, move |this, window, cx| {
                this.close_pane_now(pane, window, cx)
            });
        }
    }

    /// Explicit close of a relay shell waits for the relay to end it.
    fn end_relay_pane(&self, pane: PaneId, window: &mut Window, cx: &mut App) -> bool {
        let Some(terminal) = self.panes.get(&pane).and_then(|pane| pane.terminal_view()) else {
            return false;
        };
        if !terminal.read(cx).is_remote() {
            return false;
        }
        terminal.update(cx, |terminal, cx| terminal.end_relay(window, cx));
        true
    }

    /// Titles of the file panes among `panes` with edits not yet saved.
    pub(super) fn unsaved_titles(
        &self,
        panes: impl IntoIterator<Item = PaneId>,
        cx: &App,
    ) -> Vec<SharedString> {
        panes
            .into_iter()
            .filter_map(|id| self.panes.get(&id))
            .filter(|p| p.item.unsaved.as_ref().is_some_and(|u| u(cx)))
            .map(|p| (p.item.title)(cx))
            .collect()
    }

    /// Titles of the agents among `panes` in the middle of something:
    /// running a turn or waiting on a dialog. Closing one stops it; one a
    /// server runs (this machine's or another's) isn't asked about: it runs
    /// on hidden for a while, so reopening the tab brings it back as it was.
    pub(super) fn busy_titles(
        &self,
        panes: impl IntoIterator<Item = PaneId>,
        cx: &App,
    ) -> Vec<SharedString> {
        panes
            .into_iter()
            .filter_map(|id| self.panes.get(&id))
            .filter(|p| p.running || p.needs_you)
            .filter(|p| {
                p.session
                    .as_ref()
                    .is_none_or(|session| session.read(cx).on_server(cx).is_none())
            })
            .map(|p| p.title.clone())
            .collect()
    }

    /// "Close anyway?" for files with unsaved edits and agents at work;
    /// `then` runs only on confirm.
    pub(super) fn confirm_close(
        &mut self,
        unsaved: Vec<SharedString>,
        busy: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let names = |titles: &[SharedString]| {
            titles
                .iter()
                .map(|t| format!("\u{201c}{}\u{201d}", t.trim_end_matches(" •")))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let title = match (unsaved.len(), busy.len()) {
            (0, 1) => format!(
                "{} {} {}",
                language::text(cx, "workspace.close.stop_one.prefix"),
                names(&busy),
                language::text(cx, "workspace.close.stop_one.suffix")
            ),
            (0, n) => format!(
                "{} {n} {}",
                language::text(cx, "workspace.close.stop_many.prefix"),
                language::text(cx, "workspace.close.stop_many.suffix")
            ),
            (1, 0) => format!(
                "{} {} {}",
                language::text(cx, "workspace.close.unsaved_one.prefix"),
                names(&unsaved),
                language::text(cx, "workspace.close.unsaved_one.suffix")
            ),
            (n, 0) => format!(
                "{} {n} {}",
                language::text(cx, "workspace.close.unsaved_many.prefix"),
                language::text(cx, "workspace.close.unsaved_many.suffix")
            ),
            _ => language::text(cx, "workspace.close.mixed"),
        };
        // The alert's build closure is `Fn`: the title and buttons are cloned.
        let mut lines = Vec::new();
        if !unsaved.is_empty() {
            lines.push(format!(
                "{} {} {} {} {}",
                language::text(cx, "workspace.close.unsaved.prefix"),
                names(&unsaved),
                language::text(cx, "workspace.close.unsaved.lost"),
                ui::shortcut("S"),
                language::text(cx, "workspace.close.unsaved.saves")
            ));
        }
        if !busy.is_empty() {
            lines.push(format!(
                "{} {} {} {}. {}: {} {}",
                names(&busy),
                language::text(
                    cx,
                    if busy.len() == 1 {
                        "workspace.close.busy.is"
                    } else {
                        "workspace.close.busy.are"
                    }
                ),
                language::text(cx, "workspace.close.busy.working"),
                language::text(
                    cx,
                    if busy.len() == 1 {
                        "workspace.close.busy.it"
                    } else {
                        "workspace.close.busy.them"
                    }
                ),
                language::text(cx, "workspace.close.kept"),
                closed::reopen_keys(cx),
                language::text(cx, "workspace.close.reopens")
            ));
        }
        let description = lines.join(" ");
        let ok = if busy.is_empty() {
            language::text(cx, "workspace.close.ok_unsaved")
        } else {
            language::text(cx, "workspace.close.ok_busy")
        };
        let this = cx.entity().downgrade();
        let then = Rc::new(then);
        let cancel_label = language::text(cx, "dialog.cancel");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, then) = (this.clone(), then.clone());
            alert
                .title(title.clone())
                .description(description.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let then = then.clone();
                    let _ = this.update(cx, |this, cx| then(this, window, cx));
                    true
                })
        });
    }

    pub(super) fn close_pane_now(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = self.current;
        let Some(index) = self
            .space()
            .and_then(|s| s.tabs.iter().position(|t| t.state.contains(&pane)))
        else {
            return;
        };
        if self.spaces[space].tabs[index].state.len() == 1 {
            self.close_tab_now(index, window, cx);
        } else {
            self.close_panes_now_in_tab(space, index, &[pane], window, cx);
        }
    }

    pub(super) fn close_panes_now_in_tab(
        &mut self,
        space: usize,
        index: usize,
        panes: &[PaneId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if panes.len() == self.spaces[space].tabs[index].state.len() {
            self.close_tab_now_in_space(space, index, window, cx);
            return;
        }
        self.remember_close(space, index, panes, cx);
        for pane in panes {
            self.spaces[space].tabs[index].state.remove_pane(pane);
            // Dropping a session drops its PiProcess, which shuts the backend down.
            self.drop_pane(*pane, cx);
        }
        if space == self.current && index == self.spaces[space].active {
            self.focus_active(window, cx);
        }
        self.announce_close(window, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Close tab `index`, asking first when any of its panes holds unsaved
    /// edits or an agent at work.
    pub(super) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab_in_space(self.current, index, window, cx);
    }

    /// Close a tab from a sidebar row or menu, resolving its current index
    /// by identity rather than by a possibly stale row position.
    pub(super) fn close_tab_by_id(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.spaces.iter().enumerate().find_map(|(space, entry)| {
            entry
                .tabs
                .iter()
                .position(|tab| tab.id == id)
                .map(|index| (space, index))
        });
        if let Some((space, index)) = target {
            self.close_tab_in_space(space, index, window, cx);
        }
    }

    /// Close tab `index` of workspace `space`. Unbuilt tabs close without
    /// a confirmation and can be reopened from the closed tab stack.
    pub(super) fn close_tab_in_space(
        &mut self,
        space: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.spaces.get(space).and_then(|s| s.tabs.get(index)) else {
            return;
        };
        if !tab.is_built() {
            self.close_unbuilt_tab(space, index, window, cx);
            return;
        }
        let leaves = tab.leaves();
        let unsaved = self.unsaved_titles(leaves.clone(), cx);
        let busy = self.busy_titles(leaves, cx);
        if unsaved.is_empty() && busy.is_empty() {
            self.request_tab_close(space, index, window, cx);
        } else {
            let id = tab.id;
            self.confirm_close(unsaved, busy, window, cx, move |this, window, cx| {
                // The tab may have moved while the dialog was open.
                let index = this
                    .spaces
                    .get(space)
                    .and_then(|s| s.tabs.iter().position(|t| t.id == id));
                if let Some(index) = index {
                    this.request_tab_close(space, index, window, cx);
                }
            });
        }
    }

    fn request_tab_close(
        &mut self,
        space: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut panes = self.spaces[space].tabs[index].leaves();
        panes.retain(|pane| !self.end_relay_pane(*pane, window, cx));
        if !panes.is_empty() {
            self.close_panes_now_in_tab(space, index, &panes, window, cx);
        }
    }

    /// "Leave running in background": close tab `id` of workspace `space`,
    /// its agents left running in their servers, detached, where they list
    /// as detached sessions. It asks first only for unsaved files.
    pub(super) fn leave_tab_running(
        &mut self,
        space: usize,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .spaces
            .get(space)
            .and_then(|s| s.tabs.iter().find(|t| t.id == id))
        else {
            return;
        };
        let unsaved = self.unsaved_titles(tab.leaves(), cx);
        let leave = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            // The tab may have moved while a question was open.
            let Some(index) = this
                .spaces
                .get(space)
                .and_then(|s| s.tabs.iter().position(|t| t.id == id))
            else {
                return;
            };
            for pane in this.spaces[space].tabs[index].leaves() {
                if let Some(agent) = this.pane_agent(pane, cx) {
                    agent.update(cx, |agent, _| agent.leave_running());
                }
            }
            this.close_tab_now_in_space(space, index, window, cx);
        };
        if unsaved.is_empty() {
            leave(self, window, cx);
        } else {
            self.confirm_close(unsaved, Vec::new(), window, cx, leave);
        }
    }

    fn close_unbuilt_tab(
        &mut self,
        space: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (saved, tab_id, pinned, parent) = {
            let tab = self.spaces.get(space).and_then(|s| s.tabs.get(index));
            let saved = tab.and_then(|t| t.state.unbuilt()).cloned();
            let id = tab.map(|t| t.id).unwrap_or(0);
            let pinned = tab.map(|t| t.pinned).unwrap_or(false);
            (saved, id, pinned, tab.and_then(|t| t.parent))
        };
        let Some(saved) = saved else { return };
        close_unbuilt_agents(&saved, cx);
        let title = saved
            .layout
            .leaves()
            .get(
                saved
                    .focused
                    .min(saved.layout.leaves().len().saturating_sub(1)),
            )
            .map(|pane| super::sidebars::saved_title(pane, cx))
            .unwrap_or_default();
        if let Some(closed) = closed::Closed::unbuilt(space, tab_id, index, pinned, saved, title) {
            if self.closed.len() == closed::KEEP {
                self.closed.remove(0);
            }
            self.closed.push(closed.under(parent));
        }
        self.spaces[space].tabs.remove(index);
        self.finish_tab_close(space, index, window, cx);
    }

    pub(super) fn close_tab_now(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_now_in_space(self.current, index, window, cx);
    }

    pub(super) fn close_tab_now_in_space(
        &mut self,
        space: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.spaces[space].tabs.len() {
            return;
        }
        let leaves = self.spaces[space].tabs[index].leaves();
        self.remember_close(space, index, &leaves, cx);
        let tab = self.spaces[space].tabs.remove(index);
        for pane in tab.leaves() {
            self.drop_pane(pane, cx);
        }
        self.finish_tab_close(space, index, window, cx);
    }

    fn finish_tab_close(
        &mut self,
        space: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tab_panel::after_removal(&mut self.spaces[space], index);
        self.prune_tab_selection(cx);
        self.announce_close(window, cx);
        if space == self.current && !self.spaces[space].tabs.is_empty() {
            self.activate(self.spaces[space].active, window, cx);
        } else {
            // Closing the last tab leaves an empty workspace with no pane to
            // own the keyboard: keep the root handle focused so the
            // window-level shortcuts stay reachable there.
            if space == self.current {
                self.focus_active(window, cx);
            }
            self.schedule_save(cx);
            cx.notify();
            if self.spaces[space].tabs.is_empty() {
                self.after_last_tab(space, window, cx, |_, _, _, _| {});
            }
        }
    }

    pub(super) fn swap_panes(&mut self, a: PaneId, b: PaneId, cx: &mut Context<Self>) {
        if a == b {
            return;
        }
        if let Some(tab) = self.tab_mut()
            && let Some(tree) = tab.built_tree_mut()
            && tree.contains(&a)
            && tree.contains(&b)
        {
            tree.swap(&a, &b);
            self.schedule_save(cx);
            cx.notify();
        }
    }
}

/// The agents of a tab closed before it was built, never attached, end in
/// this machine's server as a built tab's would (`SessionView::close_agent`).
pub(super) fn close_unbuilt_agents(saved: &SavedTab, cx: &mut App) {
    for served in saved
        .layout
        .leaves()
        .iter()
        .filter_map(|p| p.served.as_ref())
    {
        let undo = Some(pi_rpc::remote::relay::UNDO_CLOSE_SECS);
        let here = gentle_core::remote_machines::THIS_MACHINE;
        let _ = crate::features::remote::close_session(here, served, undo, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::rc::Rc;

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, Context, EntityId, TestAppContext, Window};

    use super::super::Invisible;
    use super::super::tab_panel::tests::with_workspace;
    use super::{
        DropZone, PaneId, PaneKind, PaneTree, SavedPane, SavedTab, Space, SplitAxis, Tab, TabState,
        Workspace,
    };
    use crate::features::palette::PaletteAction;
    use crate::shared::pane::{PaneFactories, PaneItem};

    fn file_preview(
        ws: &mut Workspace,
        name: &'static str,
        dirty: bool,
        cx: &mut Context<Workspace>,
    ) -> PaneId {
        let item = PaneItem {
            kind: PaneKind::File,
            view: cx.new(|_| Invisible).into(),
            focus: cx.focus_handle(),
            title: Rc::new(move |_| name.into()),
            unsaved: Some(Rc::new(move |_| dirty)),
        };
        ws.file_pane(item, ws.root().join(name), cx)
    }

    fn install_file_factory(cx: &mut Context<Workspace>) {
        let factories = PaneFactories::get(cx);
        cx.set_global(PaneFactories {
            file: Some(Rc::new(|_, _, cx| PaneItem {
                kind: PaneKind::File,
                view: cx.new(|_| Invisible).into(),
                focus: cx.focus_handle(),
                title: Rc::new(|_| "a.txt".into()),
                unsaved: Some(Rc::new(|_| false)),
            })),
            ..factories
        });
    }

    #[gpui::test]
    fn opening_a_dirty_file_focuses_the_existing_editor(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            install_file_factory(cx);
            let path = ws.root().join("a.txt");
            let editor = file_preview(ws, "a.txt", true, cx);
            ws.push_pane_tab(editor, window, cx);
            let original_view = ws.panes[&editor].item.view.entity_id();
            let root = ws.root();
            ws.split(
                SplitAxis::Horizontal,
                Some((PaneKind::Terminal, root)),
                false,
                window,
                cx,
            );
            assert_ne!(ws.focused_pane(), Some(editor));
            let panes = ws.panes.len();
            let leaves = ws.tab().unwrap().leaves().len();

            ws.open_file(path, window, cx);

            assert_eq!(
                ws.panes.len(),
                panes,
                "opening a dirty file created another pane"
            );
            assert_eq!(ws.tab().unwrap().leaves().len(), leaves);
            assert_eq!(ws.panes[&editor].item.view.entity_id(), original_view);
            assert_eq!(ws.focused_pane(), Some(editor));
        });
    }

    #[gpui::test]
    fn opening_a_clean_file_reuses_its_existing_editor(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            install_file_factory(cx);
            let path = ws.root().join("a.txt");
            let editor = file_preview(ws, "a.txt", false, cx);
            ws.push_pane_tab(editor, window, cx);
            let original_view = ws.panes[&editor].item.view.entity_id();

            ws.open_file(path, window, cx);

            assert_eq!(ws.panes.len(), 1);
            assert_eq!(ws.tab().unwrap().leaves(), vec![editor]);
            assert_ne!(ws.panes[&editor].item.view.entity_id(), original_view);
            assert_eq!(ws.focused_pane(), Some(editor));
        });
    }

    #[gpui::test]
    fn a_new_preview_keeps_the_unsaved_editor_open(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let editor = file_preview(ws, "a.txt", true, cx);
            ws.push_pane_tab(editor, window, cx);
            let original_view = ws.panes[&editor].item.view.entity_id();

            let preview = file_preview(ws, "b.txt", false, cx);
            ws.place_preview(preview, window, cx);

            assert_eq!(
                ws.panes[&editor].item.view.entity_id(),
                original_view,
                "the unsaved editor was replaced"
            );
            assert!(
                ws.space()
                    .unwrap()
                    .tabs
                    .iter()
                    .any(|tab| tab.leaves().contains(&editor))
            );
            assert_eq!(ws.focused_pane(), Some(preview));
        });
    }

    #[gpui::test]
    fn a_new_preview_reuses_a_clean_editor(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let editor = file_preview(ws, "a.txt", false, cx);
            ws.push_pane_tab(editor, window, cx);
            let preview = file_preview(ws, "b.txt", false, cx);
            let preview_view = ws.panes[&preview].item.view.entity_id();

            ws.place_preview(preview, window, cx);

            assert_eq!(ws.tab().unwrap().leaves(), vec![editor]);
            assert_eq!(ws.panes[&editor].item.view.entity_id(), preview_view);
        });
    }

    /// A new terminal tab, shown: its id and its pane.
    fn open_terminal_tab(
        ws: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> (usize, PaneId) {
        let root = ws.space().unwrap().root.clone();
        ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
        let tab = ws.tab().unwrap();
        (tab.id, tab.focused().unwrap())
    }

    /// Drawing never reads a shell's folder from the system (the docked
    /// panels and new panes use the folder last read): only its writes, at
    /// most once a second, and its focus do.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn drawing_never_reads_a_shells_folder(cx: &mut TestAppContext) {
        use gpui_kit::Focusable as _;

        use crate::features::files::FileTreeView;
        use crate::features::terminal::{SHELL_CWD_READS, TerminalView};

        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!(
            "gentle-shell-draw-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let space = Space::new("A".into(), dir.clone());
        let (workspace, mut cx) =
            super::super::render::tests::drawn_workspace(cx, space, 1280., 1.);
        cx.update(|window, cx| {
            let mut factories = PaneFactories::get(cx);
            factories.terminal = Some(Rc::new(|cwd, window, cx| {
                // A shell that writes nothing.
                let shell = || {
                    let script = "exec sleep 30";
                    ("/bin/sh".to_string(), vec!["-c".to_string(), script.into()])
                };
                let view = cx.new(|cx| TerminalView::with_shell(cwd, shell, window, cx));
                PaneItem {
                    kind: PaneKind::Terminal,
                    focus: view.focus_handle(cx),
                    view: view.into(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                }
            }));
            cx.set_global(factories);
            crate::features::files::init(cx);
            let tree = cx.new(|cx| FileTreeView::new(dir.clone(), window, cx));
            workspace.update(cx, |ws, cx| {
                ws.set_sidebar(tree, window, cx);
                ws.open_tab(PaneKind::Terminal, dir.clone(), None, None, window, cx);
            });
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        for _ in 0..3 {
            draw(&mut cx);
        }
        let reads = SHELL_CWD_READS.with(std::cell::Cell::get);
        for _ in 0..5 {
            draw(&mut cx);
            workspace.read_with(&cx, |ws, cx| ws.active_cwd(cx));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(SHELL_CWD_READS.with(std::cell::Cell::get), reads);
    }

    /// A shell of this computer that `cd`s and writes moves, with no
    /// redraw, the docked Git and Files it is focused for (and the folder
    /// new panes open in) to where it went, read from its process: not the
    /// folder it opened in.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_local_terminal_after_cd_moves_the_docked_git_there(cx: &mut TestAppContext) {
        use std::time::{Duration, Instant};

        use gpui_kit::{Entity, Focusable as _};

        use crate::features::files::FileTreeView;
        use crate::features::terminal::TerminalView;

        // The shell's output comes from its PTY's thread.
        cx.executor().allow_parking();
        let dir = std::env::temp_dir().join(format!(
            "gentle-shell-cwd-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let space = Space::new("A".into(), dir.clone());
        let slot: Rc<std::cell::RefCell<Option<Entity<Workspace>>>> = Rc::default();
        let found = slot.clone();
        let root = dir.clone();
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            let mut factories = PaneFactories::get(cx);
            factories.terminal = Some(Rc::new(|cwd, window, cx| {
                let shell = || {
                    let script = "cd moved && echo moved && exec sleep 30";
                    ("/bin/sh".to_string(), vec!["-c".to_string(), script.into()])
                };
                let view = cx.new(|cx| TerminalView::with_shell(cwd, shell, window, cx));
                PaneItem {
                    kind: PaneKind::Terminal,
                    focus: view.focus_handle(cx),
                    view: view.into(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                }
            }));
            cx.set_global(factories);
            crate::features::files::init(cx);
            let tree = cx.new(|cx| FileTreeView::new(root.clone(), window, cx));
            ws.set_sidebar(tree, window, cx);
            ws.open_tab(PaneKind::Terminal, root, None, None, window, cx);
            *found.borrow_mut() = Some(cx.entity());
        });
        let workspace = slot.borrow_mut().take().unwrap();
        let expected = moved.canonicalize().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let followed = loop {
            cx.run_until_parked();
            let followed = workspace.read_with(cx, |ws, cx| {
                (ws.sidebar_cwd.clone(), Some(ws.active_cwd(cx)))
            });
            if followed.0.as_ref() == Some(&expected) || Instant::now() > deadline {
                break followed;
            }
            cx.executor().advance_clock(Duration::from_secs(1));
            std::thread::sleep(Duration::from_millis(20));
        };
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(followed, (Some(expected.clone()), Some(expected)));
    }

    #[gpui::test]
    fn relay_terminal_same_kind_split_never_uses_local_factory(cx: &mut TestAppContext) {
        use std::cell::Cell;
        use std::net::{TcpListener, TcpStream};

        use pi_rpc::remote::{Connection, Stream};

        use crate::features::remote::RelayTerminal;

        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let calls = Rc::new(Cell::new(0));
            let counter = calls.clone();
            let mut factories = PaneFactories::get(cx);
            let local_terminal = factories.terminal.take().unwrap();
            factories.terminal = Some(Rc::new(move |cwd, window, cx| {
                counter.set(counter.get() + 1);
                local_terminal(cwd, window, cx)
            }));
            cx.set_global(factories);

            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (_peer, _) = listener.accept().unwrap();
            let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
            let terminal = RelayTerminal::for_test(connection, "shell");
            ws.show_relay_terminal(
                "relay".into(),
                "Remote shell".into(),
                terminal,
                None,
                window,
                cx,
            );
            let relay = ws.focused_pane().unwrap();
            let original_tab = ws.tab().unwrap().id;
            let original_view = ws.panes[&relay].item.view.entity_id();

            let outcomes =
                [Some(SplitAxis::Horizontal), Some(SplitAxis::Vertical), None].map(|axis| {
                    // On the unfixed build, refocus the relay after each local pane opens.
                    if ws.focused_pane() != Some(relay) {
                        ws.activate(0, window, cx);
                        ws.focus_pane(relay, window, cx);
                    }
                    match axis {
                        Some(axis) => ws.split(axis, None, false, window, cx),
                        None => ws.tile(None, window, cx),
                    }
                    let tab = ws.tab().unwrap();
                    let unchanged = ws.space().unwrap().tabs.len() == 1
                        && tab.id == original_tab
                        && tab.built_tree() == Some(&PaneTree::Leaf(relay))
                        && ws.focused_pane() == Some(relay)
                        && ws.panes[&relay].item.view.entity_id() == original_view
                        && ws.panes[&relay]
                            .terminal_view()
                            .unwrap()
                            .read(cx)
                            .follows_terminal("relay", "shell");
                    (calls.replace(0), unchanged)
                });
            assert_eq!(
                outcomes,
                [(0, true); 3],
                "local factory calls and unchanged relay pane after Split Right, Split Down, Tile"
            );
        });
    }

    fn views(ws: &Workspace, panes: &[PaneId]) -> Vec<EntityId> {
        panes
            .iter()
            .map(|p| ws.panes[p].item.view.entity_id())
            .collect()
    }

    fn leaf_split(axis: SplitAxis, first: PaneId, second: PaneId) -> PaneTree<PaneId> {
        PaneTree::Split {
            axis,
            ratio: 0.5,
            first: Box::new(PaneTree::Leaf(first)),
            second: Box::new(PaneTree::Leaf(second)),
        }
    }

    /// A tab dropped on a pane of the shown tab joins it on that edge's
    /// side; the middle tiles along the longer side, as ⌘D does. The dragged
    /// tab is gone and its pane, the same view, has focus.
    #[gpui::test]
    fn dropping_a_tab_on_a_pane_splits_it_on_that_side(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let cases = [
                (DropZone::Left, SplitAxis::Horizontal, true),
                (DropZone::Right, SplitAxis::Horizontal, false),
                (DropZone::Top, SplitAxis::Vertical, true),
                (DropZone::Bottom, SplitAxis::Vertical, false),
                // The test window is wider than it is tall.
                (DropZone::Center, SplitAxis::Horizontal, false),
            ];
            for (zone, axis, before) in cases {
                let (shown, target) = open_terminal_tab(ws, window, cx);
                let (dragged, moving) = open_terminal_tab(ws, window, cx);
                let view = views(ws, &[moving]);
                let tabs = ws.space().unwrap().tabs.len();
                ws.activate(tabs - 2, window, cx);
                ws.drop_tab_on_pane(dragged, target, zone, window, cx);
                assert_eq!(ws.space().unwrap().tabs.len(), tabs - 1, "{zone:?}");
                assert!(ws.space().unwrap().tabs.iter().all(|t| t.id != dragged));
                let tab = ws.tab().unwrap();
                assert_eq!(tab.id, shown);
                let tree = if before {
                    leaf_split(axis, moving, target)
                } else {
                    leaf_split(axis, target, moving)
                };
                assert_eq!(tab.built_tree(), Some(&tree), "{zone:?}");
                assert_eq!(ws.focused_pane(), Some(moving));
                assert_eq!(views(ws, &[moving]), view);
            }
        });
    }

    /// Dropping the shown tab on itself, a tab of another workspace, or on a
    /// pane too small to halve that way changes nothing (and no zone shows);
    /// the middle of a narrow, tall pane stacks instead.
    #[gpui::test]
    fn a_tab_dropped_where_it_cannot_split_changes_nothing(cx: &mut TestAppContext) {
        let root = std::env::temp_dir();
        let mut elsewhere = Space::new("B".into(), root.clone());
        elsewhere.tabs.push(Tab {
            id: 7,
            pinned: false,
            parent: None,
            state: TabState::Unbuilt(Box::new(SavedTab {
                stamps: Default::default(),
                parent: None,
                layout: PaneTree::Leaf(SavedPane {
                    hand_off_child: false,
                    hand_off_tool: false,
                    claude_fork: None,
                    engine: None,
                    claude_transcript: None,
                    kind: PaneKind::Terminal,
                    cwd: root.clone(),
                    path: None,
                    session: None,
                    title: None,
                    served: None,
                }),
                pinned: false,
                focused: 0,
                fork: false,
                homes: Vec::new(),
            })),
        });
        let space = Space::new("A".into(), root);
        with_workspace(cx, vec![space, elsewhere], 0, |ws, window, cx| {
            let (shown, target) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let narrow = ws.focused_pane().unwrap();
            let (other, moving) = open_terminal_tab(ws, window, cx);
            ws.activate(0, window, cx);
            let layout = |ws: &Workspace| {
                let tabs: Vec<usize> = ws.space().unwrap().tabs.iter().map(|t| t.id).collect();
                (
                    tabs,
                    ws.tab().unwrap().built_tree().cloned(),
                    ws.focused_pane(),
                )
            };
            let unchanged = layout(ws);
            for (tab, pane, zone) in [
                (shown, target, DropZone::Left),
                (7, target, DropZone::Left),
                (other, narrow, DropZone::Left),
                (other, narrow, DropZone::Right),
            ] {
                assert_eq!(ws.tab_drop_zone(tab, pane, zone, window), None);
                ws.drop_tab_on_pane(tab, pane, zone, window, cx);
                assert_eq!(layout(ws), unchanged, "tab {tab} on {zone:?}");
            }
            assert_eq!(ws.spaces[1].tabs.len(), 1);
            assert_eq!(
                ws.tab_drop_zone(other, narrow, DropZone::Center, window),
                Some(DropZone::Bottom)
            );
            ws.drop_tab_on_pane(other, narrow, DropZone::Center, window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 1);
            let tree = ws.tab().unwrap().built_tree().unwrap();
            assert_eq!(tree.leaves().last(), Some(&moving));
            assert!(tree.contains(&narrow));
        });
    }

    /// Unsplit: every pane of the shown tab in a tab of its own, in reading
    /// order where the tab was; the same views, the focused one still
    /// focused.
    #[gpui::test]
    fn unsplitting_gives_every_pane_its_own_tab(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (left, _) = open_terminal_tab(ws, window, cx);
            let (split, first) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let second = ws.focused_pane().unwrap();
            ws.split(SplitAxis::Vertical, None, false, window, cx);
            let third = ws.focused_pane().unwrap();
            let (right, _) = open_terminal_tab(ws, window, cx);
            ws.activate(1, window, cx);
            ws.focus_pane(second, window, cx);
            let before = views(ws, &[first, second, third]);
            ws.unsplit_tab(window, cx);
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 5);
            assert_eq!([tabs[0].id, tabs[1].id, tabs[4].id], [left, split, right]);
            let trees: Vec<_> = tabs[1..4].iter().map(|t| t.built_tree().cloned()).collect();
            assert_eq!(
                trees,
                [first, second, third].map(|p| Some(PaneTree::Leaf(p)))
            );
            assert_eq!(ws.space().unwrap().active, 2);
            assert_eq!(ws.focused_pane(), Some(second));
            assert_eq!(views(ws, &[first, second, third]), before);
            // One pane: nothing to unsplit.
            ws.unsplit_tab(window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 5);
        });
    }

    /// Move to new tab: the pane leaves its tab for a new one right after
    /// it, shown; a tab's only pane stays.
    #[gpui::test]
    fn moving_a_pane_to_a_new_tab(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (split, first) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let second = ws.focused_pane().unwrap();
            let (after, _) = open_terminal_tab(ws, window, cx);
            ws.activate(0, window, cx);
            let before = views(ws, &[second]);
            ws.move_pane_to_new_tab(second, None, window, cx);
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 3);
            assert_eq!([tabs[0].id, tabs[2].id], [split, after]);
            assert_eq!(tabs[0].built_tree(), Some(&PaneTree::Leaf(first)));
            assert_eq!(tabs[0].focused(), Some(first));
            assert_eq!(tabs[1].built_tree(), Some(&PaneTree::Leaf(second)));
            assert_eq!(ws.space().unwrap().active, 1);
            assert_eq!(ws.focused_pane(), Some(second));
            assert_eq!(views(ws, &[second]), before);
            ws.move_pane_to_new_tab(second, None, window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 3);
        });
    }

    /// The palette's "Move pane to new tab" takes the focused pane out and
    /// "Unsplit tab" gives each pane of the shown tab its own.
    #[gpui::test]
    fn the_palette_moves_the_focused_pane_out_and_unsplits(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (_, first) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let second = ws.focused_pane().unwrap();
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let third = ws.focused_pane().unwrap();
            ws.run_palette_action(PaletteAction::MoveToNewTab, window, cx);
            let trees = |ws: &Workspace| -> Vec<_> {
                let tabs = &ws.space().unwrap().tabs;
                tabs.iter().map(|t| t.built_tree().cloned()).collect()
            };
            assert_eq!(
                trees(ws),
                [
                    Some(leaf_split(SplitAxis::Horizontal, first, second)),
                    Some(PaneTree::Leaf(third))
                ]
            );
            assert_eq!(ws.focused_pane(), Some(third));
            ws.activate(0, window, cx);
            ws.run_palette_action(PaletteAction::UnsplitTab, window, cx);
            assert_eq!(
                trees(ws),
                [first, second, third].map(|p| Some(PaneTree::Leaf(p)))
            );
            assert_eq!(ws.focused_pane(), Some(second));
        });
    }

    /// A split pane dropped on the tab list becomes its own tab at the drop
    /// position, shown, and the tab it left keeps its other panes' layout.
    #[gpui::test]
    fn a_split_pane_dropped_on_the_tab_list_gets_its_own_tab_there(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (other, _) = open_terminal_tab(ws, window, cx);
            let (split, first) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Vertical, None, false, window, cx);
            let second = ws.focused_pane().unwrap();
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let third = ws.focused_pane().unwrap();
            let before = views(ws, &[second]);
            ws.drop_pane_on_tab_list(second, 0, window, cx);
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 3);
            assert_eq!(tabs[0].built_tree(), Some(&PaneTree::Leaf(second)));
            assert_eq!([tabs[1].id, tabs[2].id], [other, split]);
            assert_eq!(
                tabs[2].built_tree(),
                Some(&leaf_split(SplitAxis::Vertical, first, third))
            );
            assert_eq!(ws.space().unwrap().active, 0);
            assert_eq!(ws.focused_pane(), Some(second));
            assert_eq!(views(ws, &[second]), before);
        });
    }

    /// A pane of a pinned tab dropped among the unpinned ones stays pinned,
    /// at the end of the pinned group: pins never fall behind other tabs.
    #[gpui::test]
    fn a_pinned_pane_dropped_past_the_pins_stays_with_them(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (split, _) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Vertical, None, false, window, cx);
            let second = ws.focused_pane().unwrap();
            ws.space_mut().unwrap().tabs[0].pinned = true;
            let (a, _) = open_terminal_tab(ws, window, cx);
            let (b, _) = open_terminal_tab(ws, window, cx);
            ws.activate(0, window, cx);
            ws.drop_pane_on_tab_list(second, 2, window, cx);
            let tabs = &ws.space().unwrap().tabs;
            let order: Vec<_> = tabs.iter().map(|t| (t.id == split, t.pinned)).collect();
            assert_eq!(
                order,
                [(true, true), (false, true), (false, false), (false, false)]
            );
            assert_eq!(tabs[1].built_tree(), Some(&PaneTree::Leaf(second)));
            assert_eq!([tabs[2].id, tabs[3].id], [a, b]);
            assert_eq!(ws.space().unwrap().active, 1);
        });
    }

    /// A split pane dropped on another workspace's row moves there in a tab
    /// of its own, which is shown; on its own workspace's row nothing moves.
    #[gpui::test]
    fn a_split_pane_dropped_on_a_workspace_row_moves_there(cx: &mut TestAppContext) {
        let spaces = vec![
            Space::new("A".into(), std::env::temp_dir()),
            Space::new("B".into(), std::env::temp_dir()),
        ];
        with_workspace(cx, spaces, 0, |ws, window, cx| {
            let (split, first) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Vertical, None, false, window, cx);
            let second = ws.focused_pane().unwrap();
            let before = views(ws, &[second]);
            ws.drop_pane_on_workspace(second, 0, window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 1);
            assert_eq!(ws.tab().unwrap().leaves(), vec![first, second]);
            ws.drop_pane_on_workspace(second, 1, window, cx);
            assert_eq!(ws.current, 1);
            assert_eq!(
                ws.tab().unwrap().built_tree(),
                Some(&PaneTree::Leaf(second))
            );
            assert_eq!(views(ws, &[second]), before);
            let source = &ws.spaces[0].tabs;
            assert_eq!(source.len(), 1);
            assert_eq!(source[0].id, split);
            assert_eq!(source[0].leaves(), vec![first]);
        });
    }

    /// A click on a pane's grip opens its menu only while the pane is in a
    /// split of the shown tab.
    #[gpui::test]
    fn a_pane_grip_opens_its_menu_in_a_split(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (_, alone) = open_terminal_tab(ws, window, cx);
            let at = gpui_kit::point(gpui_kit::px(10.), gpui_kit::px(10.));
            ws.open_pane_grip_menu(alone, at, window, cx);
            assert!(ws.open_menu.is_none(), "a tab's only pane has no menu");
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let second = ws.focused_pane().unwrap();
            ws.open_pane_grip_menu(second, at, window, cx);
            assert_eq!(
                ws.open_menu.as_ref().map(|menu| menu.key),
                Some("pane-grip")
            );
        });
    }

    /// A tab with forks dropped into another tab's split keeps them: they
    /// sit under the split while it lasts, and under that tab again once
    /// its pane leaves the split, by unsplitting or by moving it to a tab of
    /// its own; the forks stay marked as forks.
    #[gpui::test]
    fn forks_follow_their_tab_into_a_split_and_back(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (target, shown) = open_terminal_tab(ws, window, cx);
            let (session, pane) = open_terminal_tab(ws, window, cx);
            let (first, _) = open_terminal_tab(ws, window, cx);
            let (second, _) = open_terminal_tab(ws, window, cx);
            for tab in &mut ws.spaces[0].tabs {
                if tab.id == first || tab.id == second {
                    tab.parent = Some(session);
                }
            }
            ws.fork_tabs.extend([first, second]);
            ws.sync_tab_stamps();
            let parent_of = |ws: &Workspace, id: usize| {
                let space = ws.space().unwrap();
                let tab = space.tabs.iter().find(|tab| tab.id == id).unwrap();
                ws.live_parent(space, tab)
            };
            let position = |ws: &Workspace, id: usize| {
                ws.space()
                    .unwrap()
                    .tabs
                    .iter()
                    .position(|tab| tab.id == id)
                    .unwrap()
            };
            let holder = |ws: &Workspace| {
                ws.space()
                    .unwrap()
                    .tabs
                    .iter()
                    .find(|tab| tab.state.contains(&pane))
                    .unwrap()
                    .id
            };
            for leave in ["unsplit", "move"] {
                ws.activate(position(ws, target), window, cx);
                ws.drop_tab_on_pane(session, shown, DropZone::Right, window, cx);
                ws.sync_tab_stamps();
                assert_eq!(holder(ws), target, "{leave}: in the split");
                assert_eq!(
                    parent_of(ws, first),
                    Some(target),
                    "{leave}: under the split"
                );
                assert_eq!(
                    parent_of(ws, second),
                    Some(target),
                    "{leave}: under the split"
                );
                match leave {
                    "unsplit" => {
                        ws.activate(position(ws, target), window, cx);
                        ws.unsplit_tab(window, cx);
                    }
                    _ => ws.move_pane_to_new_tab(pane, None, window, cx),
                }
                ws.sync_tab_stamps();
                assert_eq!(holder(ws), session, "{leave}: its own tab again");
                assert_eq!(
                    parent_of(ws, first),
                    Some(session),
                    "{leave}: back under it"
                );
                assert_eq!(
                    parent_of(ws, second),
                    Some(session),
                    "{leave}: back under it"
                );
                assert!(ws.fork_tabs.contains(&first) && ws.fork_tabs.contains(&second));
                assert!(!ws.fork_tabs.contains(&session), "{leave}: not a fork");
            }
            // The rows say which tabs are forks, and the save keeps it.
            let rows = ws.sidebar_tabs(0, cx);
            let fork = |id: usize| rows.iter().find(|row| row.id == id).unwrap().fork;
            assert!(fork(first) && fork(second) && !fork(session) && !fork(target));
            let saved = ws.snapshot(cx);
            let forks: Vec<bool> = saved.workspaces[0]
                .tabs
                .iter()
                .map(|tab| tab.fork)
                .collect();
            assert_eq!(forks.iter().filter(|fork| **fork).count(), 2, "{forks:?}");
        });
    }

    /// The same after a restart while split: the save says which tab each
    /// pane of the split was and which tabs were forked from it, so the
    /// restored split, once unsplit, gives the session's pane its own tab
    /// again with both forks under it, still marked as forks.
    #[gpui::test]
    fn forks_find_their_tab_again_after_a_restart_while_split(cx: &mut TestAppContext) {
        restart_while_split(cx, false);
    }

    /// As above, with the session dropped into one of its own forks' split.
    #[gpui::test]
    fn forks_find_their_tab_again_after_a_restart_in_a_forks_split(cx: &mut TestAppContext) {
        restart_while_split(cx, true);
    }

    /// A session with two forks dropped into a split (another tab's, or
    /// with `into_fork` its first fork's), saved, restored and unsplit.
    fn restart_while_split(cx: &mut TestAppContext, into_fork: bool) {
        let kept = Rc::new(std::cell::RefCell::new(None));
        let save = kept.clone();
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            let (target, shown) = open_terminal_tab(ws, window, cx);
            let (session, _) = open_terminal_tab(ws, window, cx);
            let (first, first_pane) = open_terminal_tab(ws, window, cx);
            let (second, _) = open_terminal_tab(ws, window, cx);
            for tab in &mut ws.spaces[0].tabs {
                if tab.id == first || tab.id == second {
                    tab.parent = Some(session);
                }
            }
            ws.fork_tabs.extend([first, second]);
            ws.sync_tab_stamps();
            let (target, shown) = if into_fork {
                (first, first_pane)
            } else {
                (target, shown)
            };
            let at = ws.spaces[0].tabs.iter().position(|t| t.id == target);
            ws.activate(at.unwrap(), window, cx);
            ws.drop_tab_on_pane(session, shown, DropZone::Right, window, cx);
            ws.sync_tab_stamps();
            *save.borrow_mut() = Some(ws.snapshot(cx));
        });
        // Through the file's text, as a restart reads it.
        let text = serde_json::to_string(&kept.borrow_mut().take().unwrap()).unwrap();
        let saved: crate::features::workspaces::SavedState = serde_json::from_str(&text).unwrap();
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            let tabs = saved.workspaces[0].tabs.clone();
            ws.restore_tabs(vec![(tabs, saved.workspaces[0].active_tab)]);
            ws.sync_tab_stamps();
            assert!(
                saved.workspaces[0]
                    .tabs
                    .iter()
                    .any(|tab| !tab.homes.is_empty()),
                "the split saves its pane's tab"
            );
            assert_eq!(
                ws.snapshot(cx).workspaces[0].tabs,
                saved.workspaces[0].tabs,
                "saved again as restored before it is shown"
            );
            let split = ws.spaces[0]
                .tabs
                .iter()
                .position(|tab| tab.state.len() == 2)
                .expect("the split is restored");
            let split_id = ws.spaces[0].tabs[split].id;
            ws.activate(split, window, cx);
            ws.sync_tab_stamps();
            let leaves = ws.tab().unwrap().leaves();
            let session_pane = leaves[1];
            let forks: Vec<usize> = ws.spaces[0]
                .tabs
                .iter()
                .filter(|tab| ws.fork_tabs.contains(&tab.id))
                .map(|tab| tab.id)
                .collect();
            assert_eq!(forks.len(), 2, "both forks restored as forks");
            ws.unsplit_tab(window, cx);
            ws.sync_tab_stamps();
            let space = ws.space().unwrap();
            assert_eq!(space.tabs.len(), 4);
            let home = space
                .tabs
                .iter()
                .find(|tab| tab.state.contains(&session_pane))
                .unwrap();
            assert_ne!(home.id, split_id, "the session's pane has its own tab");
            assert_eq!(home.leaves(), vec![session_pane]);
            assert!(!ws.fork_tabs.contains(&home.id), "the session is no fork");
            for fork in forks {
                let tab = space.tabs.iter().find(|tab| tab.id == fork).unwrap();
                assert_eq!(ws.live_parent(space, tab), Some(home.id), "back under it");
                assert!(ws.fork_tabs.contains(&fork), "still a fork");
            }
            let rows = ws.sidebar_tabs(0, cx);
            let forks = rows.iter().filter(|row| row.fork && row.depth == 1).count();
            assert_eq!(forks, 2, "drawn as forks under the session");
        });
    }

    /// A pane closed in a tab that later joined another one by dragging
    /// reopens alone: the panes that stayed open aren't put in a second tab.
    #[gpui::test]
    fn reopening_after_a_tab_was_dropped_keeps_each_pane_in_one_tab(cx: &mut TestAppContext) {
        let space = Space::new("A".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let (_, shown) = open_terminal_tab(ws, window, cx);
            let (dragged, kept) = open_terminal_tab(ws, window, cx);
            ws.split(SplitAxis::Horizontal, None, false, window, cx);
            let closing = ws.focused_pane().unwrap();
            ws.close_pane_now(closing, window, cx);
            ws.activate(0, window, cx);
            ws.drop_tab_on_pane(dragged, shown, DropZone::Right, window, cx);
            ws.reopen_closed(window, cx);
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 2);
            for pane in ws.panes.keys() {
                let holders = tabs.iter().filter(|t| t.state.contains(pane)).count();
                assert_eq!(holders, 1, "pane {pane}");
            }
            assert!(tabs[0].state.contains(&kept));
        });
    }

    /// Each agent tab keeps the engine it runs on: saved with it and back
    /// when the workspace opens again, a Claude Code tab next to a Gentle
    /// Shell one. One saved before tabs kept their own starts as new tabs do.
    #[gpui::test]
    fn an_agent_tab_keeps_its_engine_when_saved_and_restored(cx: &mut TestAppContext) {
        let root = std::env::temp_dir();
        let pane = |engine| SavedPane {
            hand_off_child: false,
            hand_off_tool: false,
            claude_fork: None,
            engine,
            claude_transcript: None,
            served: None,
            kind: PaneKind::Agent,
            cwd: root.clone(),
            path: None,
            session: None,
            title: None,
        };
        let claude = pane(Some(pi_rpc::Engine::Claude));
        let gentle = pane(Some(pi_rpc::Engine::Gentle));
        let older = pane(None);
        // Each engine's conversation, saved in its own field.
        let files = root.join(format!("gs-engine-files-{}", std::process::id()));
        std::fs::create_dir_all(&files).unwrap();
        let transcript = files.join("4101518f-899d-4c0a-a6f8-ebf23c162a12.jsonl");
        let session = files.join("2026-12-07T10-00-00-000Z_4101518f.jsonl");
        std::fs::write(&transcript, "").unwrap();
        std::fs::write(&session, "").unwrap();
        let claude_resumed = SavedPane {
            claude_transcript: Some(transcript.clone()),
            ..pane(Some(pi_rpc::Engine::Claude))
        };
        let gentle_resumed = SavedPane {
            session: Some(session.clone()),
            ..pane(Some(pi_rpc::Engine::Gentle))
        };
        // A Claude Code pane never resumes a Gentle Shell session file.
        let mixed = SavedPane {
            session: Some(session.clone()),
            ..pane(Some(pi_rpc::Engine::Claude))
        };
        // A pane that follows a server session keeps the engine it was saved
        // with (Claude Code ones run there too); one saved without an engine,
        // before they did, runs Gentle Shell.
        let served = SavedPane {
            served: Some("served-1".into()),
            claude_transcript: Some(transcript.clone()),
            ..pane(Some(pi_rpc::Engine::Claude))
        };
        let served_unnamed = SavedPane {
            served: Some("served-2".into()),
            session: Some(session.clone()),
            ..pane(None)
        };
        let space = Space::new("shop".into(), root.clone());
        with_workspace(cx, vec![space], 0, move |workspace, window, cx| {
            let id = workspace
                .restore_pane_in_space(0, &served, window, cx)
                .unwrap();
            let back = workspace.saved_pane(id, cx).unwrap();
            assert_eq!(back.engine, Some(pi_rpc::Engine::Claude));
            assert_eq!(back.served.as_deref(), Some("served-1"));
            assert_eq!(back.claude_transcript.as_ref(), Some(&transcript));
            assert_eq!(back.session, None);
            let id = workspace
                .restore_pane_in_space(0, &served_unnamed, window, cx)
                .unwrap();
            let back = workspace.saved_pane(id, cx).unwrap();
            assert_eq!(back.engine, Some(pi_rpc::Engine::Gentle));
            assert_eq!(back.served.as_deref(), Some("served-2"));
            assert_eq!(back.session.as_ref(), Some(&session));
            let id = workspace
                .restore_pane_in_space(0, &mixed, window, cx)
                .unwrap();
            assert_eq!(workspace.saved_pane(id, cx).as_ref(), Some(&claude));
            for saved in [&claude, &gentle, &claude_resumed, &gentle_resumed] {
                let id = workspace
                    .restore_pane_in_space(0, saved, window, cx)
                    .unwrap();
                assert_eq!(workspace.saved_pane(id, cx).as_ref(), Some(saved));
            }
            let id = workspace
                .restore_pane_in_space(0, &older, window, cx)
                .unwrap();
            assert_eq!(
                workspace.saved_pane(id, cx).unwrap().engine,
                Some(pi_rpc::Engine::for_new_tabs())
            );
        });
        let _ = std::fs::remove_dir_all(&files);
    }

    /// `/fork` keeps the forked live pane in a new tab and the original
    /// conversation in the old tab, as before; the new tab is now the old
    /// one's child.
    #[gpui::test]
    fn a_slash_fork_opens_its_tab_under_the_one_it_came_from(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
            let original = ws.space().unwrap().tabs[0].id;
            let live = ws.focused_pane().unwrap();
            let session = ws.panes[&live].session.clone().unwrap();
            let file = std::env::temp_dir().join("original.jsonl");
            ws.finish_fork(live, &session, file.clone(), window, cx);
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 2);
            assert_eq!(tabs[0].id, original);
            assert_eq!(tabs[0].parent, None);
            let restored = tabs[0].focused().unwrap();
            assert_ne!(restored, live, "the old tab shows the original again");
            assert_eq!(ws.panes[&restored].session_file.as_ref(), Some(&file));
            assert_eq!(
                tabs[1].focused(),
                Some(live),
                "the fork keeps the live pane"
            );
            assert_eq!(tabs[1].parent, Some(original));
            assert_eq!(ws.space().unwrap().active, 1);
        });
    }

    /// The new-tab menu names the engine; a new tab from the keyboard or the
    /// Agent button takes the one chosen for new tabs, not the active tab's.
    #[gpui::test]
    fn a_new_agent_tab_takes_the_engine_named_or_the_chosen_one(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            let engine = |ws: &Workspace, cx: &mut Context<Workspace>| {
                ws.active_session().map(|session| session.read(cx).engine())
            };
            let chosen = pi_rpc::Engine::for_new_tabs();
            let other = match chosen {
                pi_rpc::Engine::Claude => pi_rpc::Engine::Gentle,
                pi_rpc::Engine::Gentle => pi_rpc::Engine::Claude,
            };
            ws.new_agent_tab_on(other, window, cx);
            assert_eq!(engine(ws, cx), Some(other));
            ws.on_new_tab(&super::super::NewTab, window, cx);
            assert_eq!(engine(ws, cx), Some(chosen));
            assert_eq!(ws.space().unwrap().tabs.len(), 2);
            ws.new_agent_tab_on(chosen, window, cx);
            assert_eq!(engine(ws, cx), Some(chosen));
            ws.new_agent_tab_on(other, window, cx);
            ws.on_new_tab(&super::super::NewTab, window, cx);
            assert_eq!(engine(ws, cx), Some(chosen));
            assert_eq!(ws.next_engine, None);
        });
    }

    /// A Gentle Shell tab with no models offers a Claude Code tab instead:
    /// asked, the workspace opens one next to it, on Claude Code.
    #[gpui::test]
    fn a_tab_with_no_models_opens_a_claude_tab_next_to_it(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
            let gentle = ws.active_session().unwrap();
            let id = ws.tab().unwrap().focused().unwrap();
            ws.on_session_event(
                id,
                &gentle,
                &crate::features::session::SessionEvent::OpenClaudeTab,
                window,
                cx,
            );
            assert_eq!(ws.space().unwrap().tabs.len(), 2);
            let active = ws.active_session().unwrap();
            assert_ne!(active.entity_id(), gentle.entity_id());
            assert_eq!(active.read(cx).engine(), pi_rpc::Engine::Claude);
            assert_eq!(gentle.read(cx).engine(), pi_rpc::Engine::Gentle);
        });
    }

    #[gpui::test]
    fn a_restored_wsl_agent_keeps_a_session_path_missing_on_the_host(cx: &mut TestAppContext) {
        let conversation = PathBuf::from(format!(
            "/gs-restore-wsl-{}/conversation.jsonl",
            std::process::id()
        ));
        assert!(!conversation.exists());
        let saved = SavedPane {
            hand_off_child: false,
            hand_off_tool: false,
            claude_fork: None,
            engine: Some(pi_rpc::Engine::Gentle),
            claude_transcript: None,
            kind: PaneKind::Agent,
            cwd: PathBuf::from(r"\\wsl.localhost\Ubuntu\home\shop"),
            path: None,
            session: Some(conversation),
            title: Some("Saved conversation".into()),
            served: None,
        };
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, move |workspace, window, cx| {
            let id = workspace
                .restore_pane_in_space(0, &saved, window, cx)
                .unwrap();
            assert_eq!(workspace.saved_pane(id, cx).as_ref(), Some(&saved));
        });
    }

    /// An agent tab restored in a folder that's gone (a removed worktree)
    /// stays there with its conversation, before and after it starts: it is
    /// saved exactly as it was, and says so itself rather than in a notice.
    #[gpui::test]
    fn a_restored_agent_keeps_a_folder_that_is_gone(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-restore-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let conversation = root.join("conversation.jsonl");
        std::fs::write(&conversation, "").unwrap();
        let saved = SavedPane {
            hand_off_child: false,
            hand_off_tool: false,
            claude_fork: None,
            engine: Some(pi_rpc::Engine::Gentle),
            claude_transcript: None,
            kind: PaneKind::Agent,
            cwd: root.join("shop.worktrees").join("restore-me"),
            path: None,
            session: Some(conversation),
            served: None,
            title: None,
        };
        let space = Space::new("shop".into(), root.clone());
        with_workspace(cx, vec![space], 0, move |workspace, window, cx| {
            let id = workspace
                .restore_pane_in_space(0, &saved, window, cx)
                .unwrap();
            assert_eq!(workspace.saved_pane(id, cx).as_ref(), Some(&saved));
            let session = workspace.panes[&id].session.clone().unwrap();
            session.update(cx, |session, cx| session.ensure_started(window, cx));
            assert_eq!(workspace.saved_pane(id, cx).as_ref(), Some(&saved));
            assert_eq!(window.notifications(cx).len(), 0);
        });
        std::fs::remove_dir_all(&root).unwrap();
    }
}
