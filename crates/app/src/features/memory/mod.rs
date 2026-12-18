//! Memory: browse and search Engram, Gentle Shell's persistent memory, over
//! its local HTTP API (`gentle-engram` talks to the same server). Read-only:
//! the agent owns writes through `mem_save` / `mem_update`. For a folder on
//! another machine (a tab following one of its sessions) it reads that
//! machine's Engram the same way, through its server.
//!
//! `client` talks HTTP to Engram, `view` renders; the protocol model and
//! decoding live in `gentle_core::engram`. Opened from a session's Engram
//! status it starts on that project and memory ([`MemoryTarget`]).

mod client;
mod view;

use std::time::Duration;

use gentle_core::engram::{MemoryTarget, Observation, ProjectSummary, RECENT_PAGE};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use crate::features::backend::Folder;
use crate::shared::language;

/// How often, and how many times, a load asks again while this computer's
/// Engram isn't up: an agent, or this app ([`client::start`]), starts it.
const START_RETRY: Duration = Duration::from_secs(1);
const START_TRIES: usize = if cfg!(test) { 2 } else { 20 };

pub enum MemoryEvent {
    Close,
}

/// The docked panel's machine picker chose a machine: its key, or `None`
/// for this computer. The workspace decides the folder it reads there.
pub struct PickMachine(pub Option<String>);

/// A machine chosen in the docked panel's machine picker, and the tab shown
/// then: Memory reads there instead of following the focus until another
/// tab is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachinePick {
    /// Its key; `None` for this computer.
    pub machine: Option<String>,
    pub tab: Option<usize>,
}

/// Whose memories the list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MemoryScope {
    /// The folder's project ("This project").
    ThisProject,
    /// Every project's ("All projects").
    AllProjects,
    /// The project chosen in the project picker.
    Project(String),
}

pub struct MemoryView {
    /// The folder whose project it reads, and so whose machine's Engram.
    folder: Folder,
    docked: bool,
    project: Option<String>,
    scope: MemoryScope,
    /// The scope is All projects only because a machine was picked with no
    /// folder there to find a project for: reading for a folder again goes
    /// back to This project.
    all_for_machine: bool,
    /// The machine picked in the docked panel's picker, while it holds.
    pick: Option<MachinePick>,
    /// The Engram projects the picker lists; none (the picker hidden) until
    /// they are read, or when Engram or its server doesn't list them.
    projects: Vec<ProjectSummary>,
    query: Entity<InputState>,
    items: Vec<Observation>,
    /// The search the list shows (empty: the newest), and how many of the
    /// newest it asked for.
    listed: String,
    shown: usize,
    /// Engram holds older observations than the list shows.
    more: bool,
    selected: Option<i64>,
    /// The memory the screen was opened on, until the first load shows it.
    focus: Option<i64>,
    /// That memory, when it sits on top of the list from outside the pages
    /// loaded; loading more keeps it there until a page holds it.
    extra: Option<i64>,
    list_scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    error: Option<String>,
    /// The projects Engram holds this folder's memories under, when it
    /// waits for one to be chosen (This project, [`client::Current::Choose`]).
    choices: Vec<String>,
    /// [`client::choose_project`] runs.
    choosing: bool,
    /// Why the last choice failed, shown on the choice's card.
    choose_error: Option<String>,
    /// The folder's repository tracks `.engram/config.json`, which a
    /// choice rewrites for everyone who pulls it.
    choose_tracked: bool,
    _choose: Task<()>,
    /// Why it shows nothing for the focused tab (docked, while that tab
    /// follows another machine's session whose server doesn't read its
    /// Engram): this computer's Engram isn't that machine's.
    unavailable: Option<String>,
    /// Where this computer's Engram is asked.
    engram: String,
    loading: bool,
    _load: Task<()>,
    _projects: Task<()>,
    _subscription: Subscription,
    /// Re-set the search's prompt when the interface language changes: the
    /// docked copy of this view is made once and kept.
    _language: Subscription,
}

impl EventEmitter<MemoryEvent> for MemoryView {}
impl EventEmitter<PickMachine> for MemoryView {}

impl MemoryView {
    /// `target`: start on that project's memories, with that memory selected.
    pub fn new(
        folder: Folder,
        target: MemoryTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "memory.search.placeholder"))
        });
        let subscription = cx.subscribe_in(&query, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.reload(cx);
            }
        });
        let language_subscription = cx
            .observe_global_in::<language::InterfaceLanguage>(window, |this, window, cx| {
                this.refresh_placeholder(window, cx)
            });
        let mut this = Self {
            folder,
            docked: false,
            project: target.project,
            scope: MemoryScope::ThisProject,
            all_for_machine: false,
            pick: None,
            projects: Vec::new(),
            query,
            items: Vec::new(),
            listed: String::new(),
            shown: RECENT_PAGE,
            more: false,
            selected: target.observation,
            focus: target.observation,
            extra: None,
            list_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            error: None,
            choices: Vec::new(),
            choosing: false,
            choose_error: None,
            choose_tracked: false,
            _choose: Task::ready(()),
            unavailable: None,
            engram: client::base_url(),
            loading: false,
            _load: Task::ready(()),
            _projects: Task::ready(()),
            _subscription: subscription,
            _language: language_subscription,
        };
        this.refresh(cx);
        this
    }

    /// Reuse the same memory model in the narrow workspace sidebar.
    pub fn new_docked(folder: Folder, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(folder, MemoryTarget::default(), window, cx);
        view.docked = true;
        view
    }

    /// The folder it reads for.
    pub fn folder(&self) -> &Folder {
        &self.folder
    }

    /// Read for `folder` from now on (docked, the focused tab's), from the
    /// start: its project is found again, and its machine's projects listed
    /// again (a project picked there is let go).
    pub fn read_for(&mut self, folder: Folder, cx: &mut Context<Self>) {
        if self.folder == folder {
            return;
        }
        if std::mem::take(&mut self.all_for_machine) && self.scope == MemoryScope::AllProjects {
            self.scope = MemoryScope::ThisProject;
        }
        self.follow(folder, cx);
    }

    /// Read every project's memories on `folder`'s machine from now on: a
    /// machine picked with no folder there to find a project for, so This
    /// project would have none. Reading for a folder again goes back to
    /// This project.
    pub fn read_anywhere(&mut self, folder: Folder, cx: &mut Context<Self>) {
        if self.folder == folder {
            return;
        }
        if self.scope != MemoryScope::AllProjects {
            self.scope = MemoryScope::AllProjects;
            self.all_for_machine = true;
        }
        self.follow(folder, cx);
    }

    /// The machine picked in the docked panel's picker, while it holds.
    pub fn pick(&self) -> Option<&MachinePick> {
        self.pick.as_ref()
    }

    /// Hold `pick` (the workspace, once the picker chose a machine), or let
    /// it go with `None`.
    pub fn set_pick(&mut self, pick: Option<MachinePick>) {
        self.pick = pick;
    }

    /// Whether it lists every project's memories.
    #[cfg(all(test, unix))]
    pub fn shows_all_projects(&self) -> bool {
        self.scope == MemoryScope::AllProjects
    }

    /// Read for `folder`, from the start.
    fn follow(&mut self, folder: Folder, cx: &mut Context<Self>) {
        self.folder = folder;
        self.project = None;
        if let MemoryScope::Project(_) = self.scope {
            self.scope = MemoryScope::ThisProject;
        }
        self.projects.clear();
        self.selected = None;
        self.extra = None;
        self.items.clear();
        // The last folder's projects are not this one's to choose from.
        self.choices.clear();
        self.choose_error = None;
        self.choose_tracked = false;
        self.refresh(cx);
    }

    /// The error it shows, while it does.
    #[cfg(all(test, unix))]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Show `reason` instead of the memories, or them again with `None`.
    pub fn set_unavailable(&mut self, reason: Option<String>, cx: &mut Context<Self>) {
        if self.unavailable != reason {
            self.unavailable = reason;
            cx.notify();
        }
    }

    /// Why it shows no memories, while it doesn't.
    #[cfg(test)]
    pub fn unavailable(&self) -> Option<&str> {
        self.unavailable.as_deref()
    }

    /// Drop the loads it started, before they ask Engram.
    #[cfg(test)]
    pub(crate) fn without_engram(&mut self) {
        self._load = Task::ready(());
        self._projects = Task::ready(());
        self.loading = false;
    }

    /// Show `scope`'s memories, from the start.
    fn choose(&mut self, scope: MemoryScope, cx: &mut Context<Self>) {
        if self.scope != scope {
            self.all_for_machine = false;
            self.scope = scope;
            self.reload(cx);
        }
    }

    /// What the header says it shows.
    fn header(&self, cx: &App) -> String {
        match (&self.scope, &self.project) {
            (MemoryScope::AllProjects, _) => language::text(cx, "memory.header.all_projects"),
            (MemoryScope::Project(p), _) | (MemoryScope::ThisProject, Some(p)) => {
                format!("Engram · {p}")
            }
            (MemoryScope::ThisProject, None) => "Engram".to_string(),
        }
    }

    /// Where a read asks, and the words its errors are made of. The reads run off the UI
    /// thread, where the interface language can't be read.
    fn reader(&self, cx: &App) -> client::Reader {
        client::Reader {
            at: self.engram.clone(),
            not_running: language::text(cx, "memory.error.not_running"),
            answered: language::text(cx, "memory.error.answered_prefix"),
            without_json: language::text(cx, "memory.error.without_json"),
        }
    }

    /// The project list and the memories, both read again.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load_projects(cx);
        self.reload(cx);
    }

    /// Read the Engram projects for the picker; one that can't be read
    /// (Engram or its server doesn't list them) hides it.
    fn load_projects(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let reader = self.reader(cx);
        self._projects = cx.spawn(async move |this, cx| {
            let projects = cx
                .background_executor()
                .spawn(async move { client::projects(&folder, &reader) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.projects = projects.unwrap_or_default();
                cx.notify();
            });
        });
    }

    /// A language chosen later: the search keeps the prompt it was made with
    /// until it is given the new one.
    fn refresh_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = language::text(cx, "memory.search.placeholder");
        self.query.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        cx.notify();
    }

    /// Settle this computer's folder on Engram `project`
    /// ([`client::choose_project`]), then read This project again: its
    /// memories now. Another machine's folder is settled there.
    fn choose_project(&mut self, project: String, cx: &mut Context<Self>) {
        if self.choosing || self.folder.is_remote() {
            return;
        }
        self.choosing = true;
        self.choose_error = None;
        let folder = self.folder.path().to_path_buf();
        let asked = folder.clone();
        self._choose = cx.spawn(async move |this, cx| {
            let chosen = cx
                .background_executor()
                .spawn(async move { client::choose_project(&asked, &project) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.choosing = false;
                // The panel followed another folder meanwhile: its own
                // load says what that one needs.
                if this.folder.path() != folder {
                    return;
                }
                match chosen {
                    Ok(()) => {
                        this.project = None;
                        this.choices.clear();
                        this.load_projects(cx);
                        this.reload(cx);
                    }
                    Err(why) => {
                        let said = match why {
                            client::ChooseError::NoEngram => {
                                language::text(cx, "memory.choose.no_engram")
                            }
                            client::ChooseError::Failed(why) if why.is_empty() => {
                                language::text(cx, "memory.choose.failed_silent")
                            }
                            client::ChooseError::Failed(why) => {
                                language::text(cx, "memory.choose.failed").replace("{}", &why)
                            }
                            client::ChooseError::TimedOut => {
                                language::text(cx, "memory.choose.timed_out")
                                    .replace("{}", &client::INIT_LIMIT.as_secs().to_string())
                            }
                            client::ChooseError::GitTimedOut => {
                                language::text(cx, "memory.choose.git_timed_out")
                                    .replace("{}", &client::GIT_LIMIT.as_secs().to_string())
                            }
                        };
                        this.choose_error = Some(said);
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    /// The scope and search from the start: the newest page, or the matches.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.listed = self.query.read(cx).value().to_string();
        self.shown = RECENT_PAGE;
        self.load(None, cx);
    }

    /// The next page of older observations for the same listing.
    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading || !self.more {
            return;
        }
        self.shown += RECENT_PAGE;
        let kept = self
            .extra
            .and_then(|id| self.items.iter().find(|o| o.id == id).cloned());
        self.load(kept, cx);
    }

    /// `kept`: the memory on top from outside the pages, kept as is.
    fn load(&mut self, kept: Option<Observation>, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let known = self.project.clone();
        let scope = self.scope.clone();
        let query = self.listed.clone();
        let shown = self.shown;
        let focus = self.focus.take();
        let reader = self.reader(cx);
        self.loading = true;
        self._load = cx.spawn(async move |this, cx| {
            let mut tries = 0;
            let up = loop {
                let (asked, reading) = (folder.clone(), reader.clone());
                let up = cx
                    .background_executor()
                    .spawn(async move { client::running(&asked, &reading) })
                    .await;
                if up || tries == START_TRIES {
                    break up;
                }
                // Not up: start it when nothing will (Claude Code tabs
                // don't), then keep waiting for it.
                if tries == 0 {
                    let reader = reader.clone();
                    cx.background_executor()
                        .spawn(async move { client::start(&reader) })
                        .await;
                }
                tries += 1;
                cx.background_executor().timer(START_RETRY).await;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Only "This project" needs the folder's project, so
                    // only it fails when Engram can't say which it is.
                    let mut choices = Vec::new();
                    let mut tracked = false;
                    let (project, page) = match scope {
                        MemoryScope::AllProjects => {
                            (known, client::load(&folder, None, &query, shown, &reader))
                        }
                        MemoryScope::Project(picked) => {
                            let page = client::load(&folder, Some(&picked), &query, shown, &reader);
                            (known, page)
                        }
                        MemoryScope::ThisProject => {
                            let project = match known {
                                Some(known) => Ok(client::Current::One(known)),
                                None => client::current_project(&folder, &reader),
                            };
                            // Several projects hold its memories: none is
                            // this folder's until one is chosen.
                            let project = project.map(|current| match current {
                                client::Current::One(project) => Some(project),
                                client::Current::None => None,
                                client::Current::Choose(projects) => {
                                    // Said on the card before choosing: a
                                    // choice rewrites a file shared there.
                                    tracked = !folder.is_remote()
                                        && client::config_tracked(folder.path()).unwrap_or(false);
                                    choices = projects;
                                    None
                                }
                            });
                            // This computer's Engram failing to name the
                            // project leaves "This project" empty; not
                            // running, or another machine's, says why.
                            match project {
                                Err(error) if folder.is_remote() || !up => (None, Err(error)),
                                project => {
                                    let project = project.ok().flatten();
                                    let page = match project.as_deref() {
                                        Some(project) => client::load(
                                            &folder,
                                            Some(project),
                                            &query,
                                            shown,
                                            &reader,
                                        ),
                                        // Engram has no project for this
                                        // folder, so it has no memories of
                                        // its own: "This project" stays
                                        // empty rather than falling back to
                                        // every project's.
                                        None => Ok((Vec::new(), false)),
                                    };
                                    (project, page)
                                }
                            }
                        }
                    };
                    // The memory the screen opened on shows even when the
                    // pages loaded don't hold it.
                    let page = page.map(|(mut items, more)| {
                        let missing = |id: i64| !items.iter().any(|o| o.id == id);
                        let extra = match kept {
                            Some(observation) => missing(observation.id).then_some(observation),
                            None => focus
                                .filter(|id| missing(*id))
                                .and_then(|id| client::observation(&folder, id, &reader)),
                        };
                        let extra_id = extra.as_ref().map(|o| o.id);
                        if let Some(observation) = extra {
                            items.insert(0, observation);
                        }
                        (items, more, extra_id)
                    });
                    (project, page, choices, tracked)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                this.project = result.0;
                this.choices = result.2;
                this.choose_tracked = result.3;
                // The picker's list was asked for before Engram was up.
                if up && tries > 0 {
                    this.load_projects(cx);
                }
                match result.1 {
                    Ok((items, more, extra)) => {
                        this.error = None;
                        this.more = more;
                        this.extra = extra;
                        if !this
                            .selected
                            .is_some_and(|id| items.iter().any(|o| o.id == id))
                        {
                            this.selected = items.first().map(|o| o.id);
                        }
                        this.items = items;
                        if let Some(index) = focus
                            .filter(|id| this.selected == Some(*id))
                            .and_then(|id| this.items.iter().position(|o| o.id == id))
                        {
                            this.list_scroll.scroll_to_item(index);
                        }
                    }
                    Err(error) => {
                        this.error = Some(error);
                        this.more = false;
                        this.extra = None;
                        this.items.clear();
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }
}
