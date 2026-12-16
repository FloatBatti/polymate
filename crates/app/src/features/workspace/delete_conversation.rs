//! Delete conversation, in an agent tab's right-click menu: it asks, closes
//! the tab as its close button does, waits for the agent to let go of the
//! conversation and moves it to the system's trash, with the rules of the
//! Sessions screen (`sessions::delete`). Nothing is deleted while something
//! else shows or runs it, and a notice says so.

use super::*;
use crate::features::session::InUse;
use crate::features::sessions::delete::{self, DeleteError, Saved};
use gentle_core::backend::Backend;
use gentle_core::sessions::manage::DeleteBlocker;

/// How often a closed tab's agent is looked at, and how many times: about ten
/// seconds, well past what it has to stop on its own before it is killed, the
/// three seconds of one the app runs (`SessionView::shutdown_backend`) and the
/// five of one this machine's server runs (its `STOP_GRACE`).
const LOOK_EVERY: Duration = Duration::from_millis(100);
const LOOKS: usize = 100;

/// The conversation a tab's Delete conversation deletes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TabConversation {
    pub engine: pi_rpc::Engine,
    /// A Gentle Shell session file, or a Claude Code transcript.
    pub file: PathBuf,
    /// What the tab is called.
    pub title: String,
    /// The session of this machine's server its agent runs in.
    served: Option<String>,
}

impl TabConversation {
    /// What deleting it deletes. Blocking: call off the UI thread.
    fn saved(&self) -> Option<Saved> {
        match self.engine {
            pi_rpc::Engine::Gentle => Saved::gentle(&self.file),
            pi_rpc::Engine::Claude => Saved::claude(&self.file),
        }
        .filter(Saved::exists)
    }
}

impl Workspace {
    /// The conversation `tab` can delete: its agent's, once saved on this
    /// computer (a Claude Code one, in a profile of the app). None for a
    /// split tab, as the whole tab closes, for what isn't an agent, and for
    /// another machine's session or a Gentle Shell that runs elsewhere (WSL,
    /// a command), whose files are out of reach. Cheap (no disk): the menu
    /// asks it for every row.
    pub(super) fn tab_conversation(&self, tab: &Tab, cx: &App) -> Option<TabConversation> {
        if tab.state.len() != 1 {
            return None;
        }
        let source = self.fork_source(tab, cx)?;
        let (title, served, runs_on) = match (tab.focused(), tab.state.saved_focused()) {
            (Some(pane), _) => {
                let session = self.panes.get(&pane)?.session.as_ref()?.read(cx);
                (
                    self.pane_title(pane),
                    session.served().map(str::to_string),
                    session.credential_backend(),
                )
            }
            (None, Some(saved)) => (
                sidebars::saved_title(saved, cx),
                saved.served.clone(),
                crate::features::backend::for_tab(&saved.cwd),
            ),
            (None, None) => return None,
        };
        let here = match source.engine {
            pi_rpc::Engine::Gentle => runs_on == Backend::Local,
            pi_rpc::Engine::Claude => Saved::claude(&source.file).is_some(),
        };
        here.then(|| TabConversation {
            engine: source.engine,
            file: source.file,
            title: title.trim_end_matches(" •").to_string(),
            served,
        })
    }

    fn tab_by_id(&self, id: usize) -> Option<&Tab> {
        self.spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .find(|tab| tab.id == id)
    }

    /// Whether the agent of `tab` is in the middle of something, which
    /// deleting would cut short: what closing the tab asks about, and also
    /// one this machine's server runs, which a close leaves running.
    fn tab_working(&self, tab: &Tab, conversation: &TabConversation, cx: &App) -> bool {
        use pi_rpc::remote::relay::Activity;
        if let Some(pane) = tab.focused().and_then(|pane| self.panes.get(&pane)) {
            let shell = pane
                .session
                .as_ref()
                .is_some_and(|session| session.read(cx).is_running_shell());
            if pane.running || pane.needs_you || shell {
                return true;
            }
        }
        let (Some(served), Some(remote)) = (
            &conversation.served,
            cx.try_global::<crate::features::remote::Remote>(),
        ) else {
            return false;
        };
        remote
            .machines()
            .iter()
            .filter(|machine| machine.saved.is_this_machine())
            .flat_map(|machine| &machine.sessions)
            .any(|session| {
                &session.id == served
                    && matches!(
                        session.activity,
                        Some(Activity::Working | Activity::Waiting)
                    )
            })
    }

    /// The conversations the window's tabs use.
    fn in_use(&self, cx: &App) -> Vec<InUse> {
        self.open_conversations(cx)
            .into_iter()
            .map(|tab| tab.uses)
            .collect()
    }

    /// Say why tab `title` can't delete its conversation now.
    fn refuse_delete(title: &str, why: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("\u{201c}{title}\u{201d} {}", language::text(cx, why));
        window.push_notification(Notification::warning(text), cx);
    }

    /// Delete the conversation of tab `id`, asking first; or say what stops
    /// it: an agent at work, another tab that shows it or goes on from it, a
    /// file that is gone.
    pub(super) fn ask_delete_conversation(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((tab, conversation)) = self
            .tab_by_id(id)
            .and_then(|tab| Some((tab, self.tab_conversation(tab, cx)?)))
        else {
            return;
        };
        if self.tab_working(tab, &conversation, cx) {
            let why = "workspace.tabs.delete.working";
            return Self::refuse_delete(&conversation.title, why, window, cx);
        }
        // This tab shows it too, once.
        let mut others = self.in_use(cx);
        let own = InUse::File(conversation.file.clone());
        if let Some(own) = others.iter().position(|used| *used == own) {
            others.swap_remove(own);
        }
        cx.spawn_in(window, async move |this, cx| {
            let (conversation, found) = cx
                .background_executor()
                .spawn(async move {
                    let found = conversation.saved().map(|saved| {
                        // Its own agent runs it: only the tabs count yet.
                        let blocker = saved
                            .blocker(&others)
                            .filter(|blocker| *blocker != DeleteBlocker::Running);
                        (saved, blocker)
                    });
                    (conversation, found)
                })
                .await;
            let _ = this.update_in(cx, |_, window, cx| {
                let title = conversation.title.clone();
                let saved = match found {
                    Some((saved, None)) => saved,
                    Some((saved, Some(blocker))) => {
                        let error = DeleteError::Blocked(blocker);
                        let text = saved.failure(&error, &title, cx);
                        window.push_notification(Notification::warning(text), cx);
                        return;
                    }
                    None => {
                        let text = language::text(cx, "sessions.error.missing");
                        window.push_notification(Notification::warning(text), cx);
                        return;
                    }
                };
                let this = cx.entity().downgrade();
                let asked = saved.clone();
                asked.confirm(&title, true, window, cx, move |window, cx| {
                    let (saved, conversation) = (saved.clone(), conversation.clone());
                    let _ = this.update(cx, |this, cx| {
                        this.delete_conversation(id, saved, conversation, window, cx)
                    });
                });
            });
        })
        .detach();
    }

    /// Close tab `id` and, once nothing shows or runs its conversation,
    /// move it to the trash.
    fn delete_conversation(
        &mut self,
        id: usize,
        saved: Saved,
        asked: TabConversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The tab went on while the question was open: look at it again.
        let Some(tab) = self.tab_by_id(id) else {
            return;
        };
        let now = self.tab_conversation(tab, cx);
        let Some(now) = now.filter(|now| now.file == asked.file) else {
            let why = "workspace.tabs.delete.changed";
            return Self::refuse_delete(&asked.title, why, window, cx);
        };
        if self.tab_working(tab, &now, cx) {
            let why = "workspace.tabs.delete.working";
            return Self::refuse_delete(&asked.title, why, window, cx);
        }
        // Nothing is at work, so this asks nothing more.
        self.close_tab_by_id(id, window, cx);
        if self.tab_by_id(id).is_some() {
            return;
        }
        // A closed tab's agent runs on in the server for a while, to reopen
        // it as it was: this one stops now.
        if let Some(served) = &now.served {
            let here = gentle_core::remote_machines::THIS_MACHINE;
            let _ = crate::features::remote::close_session(here, served, None, cx);
        }
        let trash = delete::trash(cx);
        let title = asked.title;
        cx.spawn_in(window, async move |this, cx| {
            let mut result = Err(DeleteError::Blocked(DeleteBlocker::Running));
            // Let go twice in a row: one still ending may write once more.
            let mut free = 0;
            for _ in 0..LOOKS {
                let Ok(open) = this.update(cx, |this, cx| this.in_use(cx)) else {
                    return;
                };
                let (look, trash) = (saved.clone(), trash.clone());
                let last = free == 1;
                let seen = cx
                    .background_executor()
                    .spawn(async move {
                        match look.blocker(&open) {
                            Some(blocker) => Err(DeleteError::Blocked(blocker)),
                            None if last => look.delete(&open, &trash).map(Some),
                            None => Ok(None),
                        }
                    })
                    .await;
                match seen {
                    Ok(None) => free += 1,
                    Err(DeleteError::Blocked(DeleteBlocker::Running)) => free = 0,
                    Ok(Some(left)) => {
                        result = Ok(left);
                        break;
                    }
                    // Reopened meanwhile, or it could not be deleted.
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
                cx.background_executor().timer(LOOK_EVERY).await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let note = match result {
                    Ok(left) => {
                        this.forget_closed_tab(id, window, cx);
                        match left {
                            Some(left) => {
                                Notification::warning(delete::left_text(&left, &title, cx))
                            }
                            None => Notification::info(format!(
                                "\u{201c}{title}\u{201d} {}",
                                language::text(cx, "workspace.tabs.delete.done")
                            )),
                        }
                    }
                    Err(error) => Notification::warning(format!(
                        "{} {}",
                        saved.failure(&error, &title, cx),
                        language::text(cx, "workspace.tabs.delete.kept")
                    )),
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
    }

    /// Tab `id` closed and its conversation is gone: Reopen closed has
    /// nothing to bring back.
    fn forget_closed_tab(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.closed.iter().rposition(|closed| closed.tab == id) else {
            return;
        };
        if at + 1 == self.closed.len() {
            // Its notice would now reopen the close before it.
            window.remove_notification::<closed::Closed>(cx);
        }
        self.closed.remove(at);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};

    use super::super::view::tests::{isolated, workspace_window};
    use super::super::{Tab, TabLayout, TabState, Workspace};
    use crate::features::claude_profile;
    use crate::features::session::{InUse, InertTestBackend};
    use crate::features::sessions::delete::TestTrash;
    use crate::features::workspaces::{ClaudeFork, SavedPane, SavedTab};
    use crate::shared::pane::{PaneKind, PaneTree, SplitAxis};

    const ID: &str = "4101518f-899d-4c0a-a6f8-ebf23c162a12";

    fn pane(engine: pi_rpc::Engine, file: &Path) -> SavedPane {
        let claude = engine.is_claude();
        SavedPane {
            kind: PaneKind::Agent,
            cwd: std::env::temp_dir(),
            path: None,
            session: (!claude).then(|| file.to_path_buf()),
            title: Some("Plan".into()),
            engine: Some(engine),
            claude_transcript: claude.then(|| file.to_path_buf()),
            served: None,
            hand_off_child: false,
            hand_off_tool: false,
            claude_fork: None,
        }
    }

    fn unbuilt(id: usize, layout: PaneTree<SavedPane>) -> Tab {
        Tab {
            id,
            pinned: false,
            parent: None,
            state: TabState::Unbuilt(Box::new(SavedTab {
                stamps: Default::default(),
                parent: None,
                layout,
                pinned: false,
                focused: 0,
                fork: false,
                homes: Vec::new(),
            })),
        }
    }

    /// A transcript in the default Claude profile of this test's data
    /// folder, with the folder Claude Code keeps beside it.
    fn transcript() -> PathBuf {
        let config = claude_profile::default_profile().unwrap().claude_dir();
        assert!(config.starts_with(std::env::var_os("POLYMATE_DATA_DIR").unwrap()));
        let path = config
            .join("projects")
            .join("C--work")
            .join(format!("{ID}.jsonl"));
        std::fs::create_dir_all(path.with_extension("").join("subagents")).unwrap();
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":\"Hello\"}}\n",
        )
        .unwrap();
        path
    }

    /// A Gentle Shell session file.
    fn session_file(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(name);
        std::fs::write(
            &path,
            concat!(
                r#"{"type":"session","version":3,"id":"abc","timestamp":"2024-12-03T14:00:00.000Z","cwd":"/w"}"#,
                "\n",
                r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2024-12-03T14:00:01.000Z","message":{"role":"user","content":"hi"}}"#,
                "\n"
            ),
        )
        .unwrap();
        path
    }

    /// The file of a Claude Code process, this test's own, that runs [`ID`].
    fn running() -> PathBuf {
        let dir = claude_profile::default_profile()
            .unwrap()
            .claude_dir()
            .join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let pid = std::process::id();
        let file = dir.join(format!("{pid}.json"));
        std::fs::write(&file, format!(r#"{{"pid":{pid},"sessionId":"{ID}"}}"#)).unwrap();
        file
    }

    /// A window whose first workspace has `tabs`, with a trash of the
    /// test's own, whose folder it returns.
    fn window(
        tabs: Vec<Tab>,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, VisualTestContext, PathBuf) {
        let trash = std::env::temp_dir().join("trash");
        std::fs::create_dir_all(&trash).unwrap();
        let (workspace, mut cx) = workspace_window(cx);
        let bin = trash.clone();
        cx.update(|_, cx| {
            cx.set_reduce_motion(true);
            cx.set_global(InertTestBackend(Default::default()));
            cx.set_global(TestTrash(Arc::new(move |path: &Path| {
                std::fs::rename(path, bin.join(path.file_name().unwrap()))
                    .map_err(|e| e.to_string())
            })));
            workspace.update(cx, |ws, _| ws.spaces[0].tabs = tabs);
        });
        (workspace, cx, trash)
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// Let the app's clock run for `time`, a look at a time.
    fn wait(time: Duration, cx: &mut VisualTestContext) {
        for _ in 0..time.as_millis() / super::LOOK_EVERY.as_millis() {
            cx.executor().advance_clock(super::LOOK_EVERY);
            cx.run_until_parked();
        }
        settle(cx);
    }

    fn ask(workspace: &Entity<Workspace>, id: usize, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.ask_delete_conversation(id, window, cx))
        });
        settle(cx);
    }

    fn asking(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    fn notices(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| window.notifications(cx).len())
    }

    fn tab_ids(workspace: &Entity<Workspace>, cx: &VisualTestContext) -> Vec<usize> {
        workspace.read_with(cx, |ws, _| {
            ws.spaces[0].tabs.iter().map(|tab| tab.id).collect()
        })
    }

    /// From the right-click menu of a tab's row: it asks, closes the tab,
    /// and the conversation goes to the trash with its folder; there is
    /// nothing left to reopen.
    #[gpui::test]
    fn a_tab_s_menu_deletes_its_conversation(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::a_tab_s_menu_deletes_its_conversation",
        ) {
            return;
        }
        let file = transcript();
        let tab = unbuilt(7, PaneTree::Leaf(pane(pi_rpc::Engine::Claude, &file)));
        let (workspace, mut cx, trash) = window(vec![tab], cx);
        let cx = &mut cx;
        cx.simulate_resize(size(px(1200.), px(800.)));
        workspace.update(cx, |ws, cx| {
            ws.tab_layout = TabLayout::Vertical;
            cx.notify();
        });
        settle(cx);
        let row = cx.debug_bounds("sidebar-tab-0-0").unwrap().center();
        cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
        settle(cx);
        cx.simulate_keystrokes("up enter");
        settle(cx);
        assert!(asking(cx), "it asks first");
        assert_eq!(tab_ids(&workspace, cx), [7]);

        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(1), cx);
        assert_eq!(tab_ids(&workspace, cx), Vec::<usize>::new());
        assert!(!file.exists() && !file.with_extension("").exists());
        assert!(trash.join(format!("{ID}.jsonl")).is_file());
        assert!(trash.join(ID).join("subagents").is_dir());
        assert!(workspace.read_with(cx, |ws, _| ws.closed.is_empty()));
        assert_eq!(notices(cx), 1, "it says so, in place of the way back");
    }

    /// While a process holds the conversation the closed tab's delete waits,
    /// about ten seconds, then deletes nothing and says so; the tab can be
    /// reopened. One that lets go in time is deleted.
    #[gpui::test]
    fn a_conversation_still_held_is_not_deleted(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::a_conversation_still_held_is_not_deleted",
        ) {
            return;
        }
        let file = transcript();
        let held = running();
        let tab = |id| unbuilt(id, PaneTree::Leaf(pane(pi_rpc::Engine::Claude, &file)));
        let (workspace, mut cx, _) = window(vec![tab(7)], cx);
        let cx = &mut cx;
        ask(&workspace, 7, cx);
        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(7), cx);
        assert_eq!(tab_ids(&workspace, cx), Vec::<usize>::new());
        cx.update(|window, cx| window.clear_notifications(cx));
        wait(Duration::from_secs(1), cx);
        assert_eq!(notices(cx), 0, "past what the server gives its agents");
        wait(Duration::from_secs(3), cx);
        assert_eq!(notices(cx), 1);
        assert!(file.exists() && file.with_extension("").exists());
        assert_eq!(workspace.read_with(cx, |ws, _| ws.closed.len()), 1);

        workspace.update(cx, |ws, _| ws.spaces[0].tabs = vec![tab(8)]);
        ask(&workspace, 8, cx);
        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(1), cx);
        assert!(file.exists());
        std::fs::remove_file(held).unwrap();
        wait(Duration::from_secs(1), cx);
        assert!(!file.exists());
    }

    /// A conversation another tab shows, built or not, is not deleted, and
    /// neither tab closes; nor is one reopened while its agent ended.
    #[gpui::test]
    fn a_conversation_another_tab_shows_is_not_deleted(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::a_conversation_another_tab_shows_is_not_deleted",
        ) {
            return;
        }
        let file = transcript();
        let tab = |id| unbuilt(id, PaneTree::Leaf(pane(pi_rpc::Engine::Claude, &file)));
        let (workspace, mut cx, _) = window(vec![tab(7), tab(8)], cx);
        let cx = &mut cx;
        ask(&workspace, 7, cx);
        assert!(!asking(cx));
        assert_eq!(notices(cx), 1);
        assert_eq!(tab_ids(&workspace, cx), [7, 8]);

        let held = running();
        workspace.update(cx, |ws, _| ws.spaces[0].tabs = vec![tab(7)]);
        ask(&workspace, 7, cx);
        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(1), cx);
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.reopen_closed(window, cx)));
        std::fs::remove_file(held).unwrap();
        wait(Duration::from_secs(6), cx);
        assert!(file.exists());
        assert_eq!(tab_ids(&workspace, cx).len(), 1);
    }

    /// Show tab `at` of the first workspace: it is built, and starts as far
    /// as a start gets before its backend is up.
    fn start(workspace: &Entity<Workspace>, at: usize, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.activate(at, window, cx);
                let pane = ws.focused_pane().expect("the tab is built");
                let session = ws.panes[&pane].session.clone().unwrap();
                session.update(cx, |session, _| {
                    session.take_off_for_test();
                    assert_eq!(session.session_file(), None, "not known to show it");
                });
            })
        });
        settle(cx);
    }

    /// A tab that is starting on the conversation uses it, whichever its
    /// engine: another tab doesn't delete it, and neither does its own once
    /// closed and reopened while its agent ended.
    #[gpui::test]
    fn a_tab_starting_on_a_conversation_keeps_it(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::a_tab_starting_on_a_conversation_keeps_it",
        ) {
            return;
        }
        use pi_rpc::Engine::{Claude, Gentle};
        let (transcript, session) = (transcript(), session_file("a.jsonl"));
        let (workspace, mut cx, _) = window(Vec::new(), cx);
        let cx = &mut cx;
        for (n, (engine, file)) in [(Claude, &transcript), (Gentle, &session)]
            .into_iter()
            .enumerate()
        {
            let tab = |id| unbuilt(id, PaneTree::Leaf(pane(engine, file)));
            workspace.update(cx, |ws, _| {
                ws.spaces[0].tabs = vec![tab(7), tab(8)];
                ws.panes.clear();
            });
            start(&workspace, 1, cx);
            let uses = workspace.read_with(cx, |ws, cx| ws.in_use(cx));
            assert_eq!(uses, vec![InUse::File(file.clone()); 2], "{engine:?}");
            ask(&workspace, 7, cx);
            assert!(!asking(cx), "{engine:?}");
            assert_eq!(notices(cx), n + 1);
            assert!(file.exists());
        }

        cx.update(|window, cx| window.clear_notifications(cx));
        let held = running();
        workspace.update(cx, |ws, _| {
            ws.spaces[0].tabs = vec![unbuilt(7, PaneTree::Leaf(pane(Claude, &transcript)))];
            ws.panes.clear();
        });
        ask(&workspace, 7, cx);
        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(1), cx);
        // The workspace's question, in the way of the tab that comes back.
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.reopen_closed(window, cx)));
        let at = workspace.read_with(cx, |ws, _| ws.spaces[0].active);
        start(&workspace, at, cx);
        std::fs::remove_file(held).unwrap();
        wait(Duration::from_secs(11), cx);
        assert!(transcript.exists());
    }

    /// A Claude Code fork starts from the original's transcript until its
    /// first turn: that one is not deleted, built or not.
    #[gpui::test]
    fn a_fork_that_has_not_started_keeps_the_original(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::a_fork_that_has_not_started_keeps_the_original",
        ) {
            return;
        }
        let file = transcript();
        let fork = SavedPane {
            claude_transcript: None,
            claude_fork: Some(ClaudeFork {
                session: ID.into(),
                at: "a1".into(),
            }),
            ..pane(pi_rpc::Engine::Claude, &file)
        };
        let tabs = vec![
            unbuilt(7, PaneTree::Leaf(pane(pi_rpc::Engine::Claude, &file))),
            unbuilt(8, PaneTree::Leaf(fork)),
        ];
        let (workspace, mut cx, _) = window(tabs, cx);
        let cx = &mut cx;
        ask(&workspace, 7, cx);
        assert!(!asking(cx), "not built");
        assert_eq!(notices(cx), 1);
        start(&workspace, 1, cx);
        ask(&workspace, 7, cx);
        assert!(!asking(cx), "built");
        assert_eq!(notices(cx), 2);
        assert_eq!(tab_ids(&workspace, cx), [7, 8]);

        workspace.update(cx, |ws, _| {
            ws.spaces[0].tabs.pop();
            ws.panes.clear();
        });
        ask(&workspace, 7, cx);
        assert!(asking(cx), "the fork is gone");
    }

    /// Deleting from a workspace's last tab asks what becomes of the
    /// workspace, once the first question has closed: each answer is that
    /// question's.
    #[gpui::test]
    fn the_last_tab_s_delete_leaves_the_workspace_s_question(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::the_last_tab_s_delete_leaves_the_workspace_s_question",
        ) {
            return;
        }
        let (workspace, mut cx, _) = window(Vec::new(), cx);
        let cx = &mut cx;
        let spaces = |cx: &VisualTestContext| workspace.read_with(cx, |ws, _| ws.spaces.len());
        for (answer, left) in [("escape", 2), ("enter", 1)] {
            let file = transcript();
            workspace.update(cx, |ws, _| {
                ws.spaces[0].tabs = vec![unbuilt(
                    7,
                    PaneTree::Leaf(pane(pi_rpc::Engine::Claude, &file)),
                )];
                ws.panes.clear();
            });
            ask(&workspace, 7, cx);
            cx.simulate_keystrokes("enter");
            wait(Duration::from_secs(1), cx);
            assert!(!file.exists());
            assert!(asking(cx), "the workspace's question stays");
            assert_eq!(spaces(cx), 2);
            cx.simulate_keystrokes(answer);
            settle(cx);
            assert!(!asking(cx), "{answer}: no question is left");
            assert_eq!(spaces(cx), left, "{answer}");
        }
    }

    /// Esc on the question deletes nothing and leaves the tab as it was.
    #[gpui::test]
    fn a_cancelled_delete_leaves_the_tab_open(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::a_cancelled_delete_leaves_the_tab_open",
        ) {
            return;
        }
        let file = transcript();
        let tab = unbuilt(7, PaneTree::Leaf(pane(pi_rpc::Engine::Claude, &file)));
        let (workspace, mut cx, _) = window(vec![tab], cx);
        let cx = &mut cx;
        ask(&workspace, 7, cx);
        assert!(asking(cx));
        assert!(file.exists(), "nothing goes before the answer");
        cx.simulate_keystrokes("escape");
        wait(Duration::from_secs(1), cx);
        assert!(!asking(cx));
        assert_eq!(tab_ids(&workspace, cx), [7]);
        assert!(file.exists() && file.with_extension("").exists());
        assert_eq!(notices(cx), 0);
    }

    /// A built Gentle Shell tab deletes its session file; while its agent
    /// works, or waits for an answer, it must stop first, also when that
    /// began with the question open.
    #[gpui::test]
    fn a_working_agent_must_stop_first(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::a_working_agent_must_stop_first",
        ) {
            return;
        }
        let file = session_file("a.jsonl");
        let tab = unbuilt(7, PaneTree::Leaf(pane(pi_rpc::Engine::Gentle, &file)));
        let (workspace, mut cx, trash) = window(vec![tab], cx);
        let cx = &mut cx;
        let id = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.activate(0, window, cx);
                ws.focused_pane().expect("the tab is built")
            })
        });
        let work = |running, needs_you, cx: &mut VisualTestContext| {
            workspace.update(cx, |ws, _| {
                let pane = ws.panes.get_mut(&id).unwrap();
                (pane.running, pane.needs_you) = (running, needs_you);
            });
        };
        for (n, (running, needs_you)) in [(true, false), (false, true)].into_iter().enumerate() {
            work(running, needs_you, cx);
            ask(&workspace, 7, cx);
            assert!(!asking(cx), "it says why instead of asking");
            assert_eq!(notices(cx), n + 1);
        }
        work(false, false, cx);
        ask(&workspace, 7, cx);
        assert!(asking(cx));
        work(true, false, cx);
        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(1), cx);
        assert_eq!(notices(cx), 3);
        assert_eq!(tab_ids(&workspace, cx), [7]);
        assert!(file.exists());

        work(false, false, cx);
        ask(&workspace, 7, cx);
        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(1), cx);
        assert_eq!(tab_ids(&workspace, cx), Vec::<usize>::new());
        assert!(!file.exists() && trash.join("a.jsonl").is_file());
    }

    /// An agent this machine's server runs stops at once, instead of
    /// running on for a tab to reopen; one at work there must stop first.
    #[gpui::test]
    fn a_served_agent_stops_now(cx: &mut TestAppContext) {
        use crate::features::remote::{self, SavedMachine};
        use pi_rpc::remote::relay::{Activity, SessionInfo};
        if isolated("features::workspace::delete_conversation::tests::a_served_agent_stops_now") {
            return;
        }
        let file = session_file("a.jsonl");
        let served = SavedPane {
            served: Some("idle".into()),
            ..pane(pi_rpc::Engine::Gentle, &file)
        };
        let busy = SavedPane {
            served: Some("busy".into()),
            ..pane(pi_rpc::Engine::Gentle, &session_file("b.jsonl"))
        };
        let tabs = vec![
            unbuilt(7, PaneTree::Leaf(served)),
            unbuilt(8, PaneTree::Leaf(busy)),
        ];
        let (workspace, mut cx, _) = window(tabs, cx);
        let cx = &mut cx;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (theirs, _) = listener.accept().unwrap();
        theirs
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let ours =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Tcp(ours), "here".into())
                .unwrap();
        cx.update(|_, cx| {
            let dir = std::env::temp_dir().join("remote");
            remote::load(Some(dir.join("settings.json")), Some(dir), false, cx);
            let sessions = [("idle", Activity::Idle), ("busy", Activity::Working)]
                .map(|(id, activity)| SessionInfo {
                    activity: Some(activity),
                    ..SessionInfo::named(id, id)
                })
                .to_vec();
            let hello = serde_json::json!({"type": "hello", "version": 1});
            remote::serve_machine(SavedMachine::this_machine(), ours, &hello, sessions, cx);
        });
        ask(&workspace, 8, cx);
        assert!(!asking(cx));
        assert_eq!(notices(cx), 1);

        ask(&workspace, 7, cx);
        cx.simulate_keystrokes("enter");
        wait(Duration::from_secs(1), cx);
        assert_eq!(tab_ids(&workspace, cx), [8]);
        assert!(!file.exists());
        let mut asked = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(theirs), &mut asked).unwrap();
        let asked: serde_json::Value = serde_json::from_str(&asked).unwrap();
        assert_eq!(
            asked,
            serde_json::json!({"type": "close", "session": "idle"}),
            "no time to undo it"
        );
    }

    /// Only a tab of one agent with a conversation saved on this computer,
    /// for Claude Code in a profile of the app, has the entry.
    #[gpui::test]
    fn only_a_saved_conversation_of_this_computer_can_be_deleted(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::delete_conversation::tests::only_a_saved_conversation_of_this_computer_can_be_deleted",
        ) {
            return;
        }
        use pi_rpc::Engine::{Claude, Gentle};
        let file = transcript();
        let session = session_file("a.jsonl");
        let own = std::env::temp_dir()
            .join(".claude")
            .join("projects")
            .join("C--work")
            .join(format!("{ID}.jsonl"));
        let split = PaneTree::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(PaneTree::Leaf(pane(Claude, &file))),
            second: Box::new(PaneTree::Leaf(pane(Gentle, &session))),
        };
        let terminal = SavedPane {
            kind: PaneKind::Terminal,
            ..pane(Gentle, &session)
        };
        let unsaved = SavedPane {
            session: None,
            ..pane(Gentle, &session)
        };
        let elsewhere = SavedPane {
            cwd: PathBuf::from(r"\\wsl.localhost\Ubuntu\home\shop"),
            ..pane(Gentle, &session)
        };
        let leaf = |pane| PaneTree::Leaf(pane);
        let mut tabs = vec![
            leaf(pane(Claude, &file)),
            leaf(pane(Gentle, &session)),
            leaf(pane(Claude, &own)),
            split,
            leaf(terminal),
            leaf(unsaved),
        ];
        // Only Windows reads a folder of a WSL distro as that distro's.
        if cfg!(windows) {
            tabs.push(leaf(elsewhere));
        }
        let tabs = tabs
            .into_iter()
            .enumerate()
            .map(|(id, layout)| unbuilt(id + 1, layout))
            .collect();
        let (workspace, cx, _) = window(tabs, cx);
        let can: Vec<usize> = workspace.read_with(&cx, |ws, cx| {
            ws.spaces[0]
                .tabs
                .iter()
                .filter(|tab| ws.tab_conversation(tab, cx).is_some())
                .map(|tab| tab.id)
                .collect()
        });
        assert_eq!(can, [1, 2]);
        // Sessions counts a Claude Code tab not built yet as showing its
        // conversation too.
        let open = workspace.read_with(&cx, |ws, cx| ws.in_use(cx));
        assert!(open.contains(&InUse::File(file)) && open.contains(&InUse::File(session)));
    }
}
