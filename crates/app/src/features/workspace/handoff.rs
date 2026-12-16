//! Hand-off to another agent (`session::hand_off`): a tab hands a message
//! off, and the window opens that engine's agent in a new tab under it, in
//! the same folder, with the message as its first prompt. When that tab's
//! first turn ends, its answer goes back to the session it came from, if
//! that one is still open.
//!
//! The agent hands off the same way (`session::agent_hand_off`), with at
//! most `MAX_PENDING` of its hand-offs waiting per tab.

use super::*;

impl Workspace {
    /// Pane `from`, running `session`, handed `prompt` off to `engine`
    /// (`by_agent`: its agent did): a new tab under `from`'s tab (not a
    /// fork), started on that prompt, that reports its first answer back to
    /// `session`. The user's own hand-off shows it; the agent's opens it
    /// behind, leaving the screen and the keyboard where they are.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_hand_off(
        &mut self,
        from: PaneId,
        session: &Entity<SessionView>,
        engine: pi_rpc::Engine,
        prompt: String,
        by_agent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter())
            .find(|tab| tab.state.contains(&from))
            .map(|tab| tab.id);
        let cwd = session.read(cx).cwd().clone();
        let pane = self.new_agent_pane(cwd, Some(prompt), None, engine, false, window, cx);
        if let Some(child) = self.panes.get(&pane).and_then(|p| p.session.clone()) {
            let parent = session.entity_id();
            child.update(cx, |child, cx| {
                child.report_hand_off_to(parent, by_agent);
                // Not shown, so nothing else starts it.
                if by_agent {
                    child.ensure_started(window, cx);
                }
            });
        }
        if by_agent {
            self.push_tab_behind(pane, parent, window, cx);
        } else {
            self.push_tab_under(pane, parent, false, window, cx);
        }
        self.schedule_save(cx);
    }

    /// A tab for `pane` under tab `parent`, in that tab's workspace (else
    /// the current one), not shown: the workspace, the tab and the pane in
    /// use stay as they are.
    fn push_tab_behind(
        &mut self,
        pane: PaneId,
        parent: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = parent.and_then(|parent| {
            self.spaces
                .iter()
                .position(|space| space.tabs.iter().any(|tab| tab.id == parent))
        });
        let parent = parent.filter(|_| home.is_some());
        let Some(home) = home.or((!self.spaces.is_empty()).then_some(self.current)) else {
            // No workspace to put it in: the usual way makes one.
            self.push_tab_under(pane, parent, false, window, cx);
            return;
        };
        let id = self.alloc_id();
        self.spaces[home].tabs.push(Tab {
            id,
            pinned: false,
            parent,
            state: TabState::Built {
                zoomed: false,
                tree: PaneTree::Leaf(pane),
                focused: pane,
            },
        });
        cx.notify();
    }

    /// The agent of pane `from`, running `session`, handed `task` off to
    /// `engine`: its tab opens as for the user's hand-off, and `session`
    /// says so, unless it already has `MAX_PENDING` agent hand-offs
    /// waiting; then it shows the refusal and the agent is told so instead
    /// (now, or once it is idle).
    pub(super) fn open_agent_hand_off(
        &mut self,
        from: PaneId,
        session: &Entity<SessionView>,
        engine: pi_rpc::Engine,
        task: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::features::session::agent_hand_off::MAX_PENDING;
        if self.agent_hand_offs_pending(session.entity_id(), cx) >= MAX_PENDING {
            let name = match engine {
                pi_rpc::Engine::Claude => "settings.kit.engine.claude",
                pi_rpc::Engine::Gentle => "settings.kit.engine.gentle",
            };
            let refused = crate::shared::language::text(cx, "session.hand_off.refused")
                .replace("{engine}", &crate::shared::language::text(cx, name))
                .replace("{limit}", &MAX_PENDING.to_string());
            session.update(cx, |session, cx| session.refuse_agent_hand_off(refused, cx));
            return;
        }
        self.open_hand_off(from, session, engine, task, true, window, cx);
        session.update(cx, |session, cx| session.agent_hand_off_opened(engine, cx));
    }

    /// How many of session `parent`'s agent hand-offs open tabs still owe
    /// their results.
    pub(super) fn agent_hand_offs_pending(&self, parent: EntityId, cx: &App) -> usize {
        self.panes
            .iter()
            .filter(|(pane, _)| self.pane_shown(pane))
            .filter_map(|(_, item)| item.session.as_ref())
            .filter(|session| session.read(cx).agent_hand_off_pending_for(parent))
            .count()
    }

    /// Whether a tab shows `pane`.
    fn pane_shown(&self, pane: &PaneId) -> bool {
        self.spaces
            .iter()
            .any(|space| space.tabs.iter().any(|tab| tab.state.contains(pane)))
    }

    /// A handed-off tab's first answer, `message`, goes to session `parent`
    /// when a tab still shows it (now, or once its agent is idle); a session
    /// whose tab closed gets nothing.
    pub(super) fn deliver_hand_off(
        &mut self,
        parent: EntityId,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.open_session(parent) {
            session.update(cx, |session, cx| {
                session.receive_hand_off_result(message, cx)
            });
        }
    }

    /// The agent session `id`, while a pane of an open tab shows it.
    pub(super) fn open_session(&self, id: EntityId) -> Option<Entity<SessionView>> {
        self.panes.iter().find_map(|(pane, item)| {
            let session = item.session.as_ref()?;
            let shown = self
                .spaces
                .iter()
                .any(|space| space.tabs.iter().any(|tab| tab.state.contains(pane)));
            (shown && session.entity_id() == id).then(|| session.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::super::Space;
    use super::super::tab_panel::tests::with_workspace;
    use crate::features::session::SessionEvent;

    /// An armed message (or `/derivar`) opens the other engine's agent in a
    /// new tab under the tab it came from, in its folder, with the message
    /// as its first prompt; the tab is not a fork. Its first answer goes
    /// back to that session while its tab is open, and nowhere once closed.
    #[gpui::test]
    fn a_hand_off_opens_a_child_tab_whose_answer_comes_back(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
            let parent_tab = ws.space().unwrap().tabs[0].id;
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            let hand_off = SessionEvent::HandOff {
                engine: pi_rpc::Engine::Claude,
                prompt: "Review the parser".into(),
            };
            ws.on_session_event(from, &session, &hand_off, window, cx);

            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 2);
            assert_eq!(tabs[1].parent, Some(parent_tab));
            assert!(!ws.fork_tabs.contains(&tabs[1].id), "not a fork");
            assert_eq!(ws.space().unwrap().active, 1, "the new tab is shown");
            let child_pane = tabs[1].focused().unwrap();
            let child = ws.panes[&child_pane].session.clone().unwrap();
            {
                let child = child.read(cx);
                assert_eq!(child.engine(), pi_rpc::Engine::Claude);
                assert_eq!(child.cwd(), session.read(cx).cwd());
                assert_eq!(child.pending_prompt_for_test(), Some("Review the parser"));
                assert_eq!(child.hand_off_reports_to(), Some(session.entity_id()));
            }
            assert_eq!(
                tabs[0].focused(),
                Some(from),
                "the original keeps its agent"
            );

            // The child can't hand off while it owes its result.
            assert!(!child.read(cx).hand_off_offered());
            assert!(session.read(cx).hand_off_offered());

            // Its result reaches the original; with no agent up yet there,
            // it waits for it instead of being lost.
            let result = SessionEvent::HandOffResult {
                parent: session.entity_id(),
                message: "Result from Claude Code".into(),
            };
            ws.on_session_event(child_pane, &child, &result, window, cx);
            assert_eq!(
                session.read(cx).hand_off_inbox(),
                vec!["Result from Claude Code".to_string()]
            );

            // Once the tab it came from is closed, nobody is told.
            assert!(ws.open_session(session.entity_id()).is_some());
            ws.close_tab_now(0, window, cx);
            assert!(ws.open_session(session.entity_id()).is_none());
            assert!(ws.open_session(child.entity_id()).is_some());
            ws.on_session_event(child_pane, &child, &result, window, cx);
            assert_eq!(session.read(cx).hand_off_inbox().len(), 1, "nobody told");
        });
    }

    /// With the user's consent, an agent tab starts with the hand-off tool
    /// and the user's rule; the tabs its agent hands off to never do. The
    /// agent's hand-offs open tabs as the user's do, at most three waiting
    /// at once: a fourth is refused and the agent is told so; once one
    /// answered there is room again.
    #[gpui::test]
    fn the_agent_hands_off_up_to_three_tabs_at_once(cx: &mut TestAppContext) {
        use crate::features::session::agent_hand_off::{self, ENV, Setting, WHEN_ENV};
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            let parent = session.entity_id();
            assert_eq!(session.read(cx).hand_off_env(cx), vec![], "off by default");
            agent_hand_off::set_for_test(
                Setting {
                    enabled: true,
                    when: Some("When the task is a review".into()),
                },
                cx,
            );
            assert_eq!(
                session.read(cx).hand_off_env(cx),
                vec![
                    (ENV.to_string(), "1".to_string()),
                    (
                        WHEN_ENV.to_string(),
                        "When the task is a review".to_string()
                    ),
                ]
            );

            let hand_off = |task: &str| SessionEvent::AgentHandOff {
                engine: pi_rpc::Engine::Gentle,
                task: task.into(),
            };
            for task in ["one", "two", "three"] {
                ws.on_session_event(from, &session, &hand_off(task), window, cx);
            }
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 4);
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 3);
            let opened = crate::shared::language::text(cx, "session.hand_off.agent_sent")
                .replace("{engine}", "Gentle Shell");
            assert_eq!(
                session.read(cx).notices_for_test(),
                vec![opened.clone(); 3],
                "said once each tab opened"
            );
            let first_pane = tabs[1].focused().unwrap();
            let first = ws.panes[&first_pane].session.clone().unwrap();
            assert_eq!(first.read(cx).engine(), pi_rpc::Engine::Gentle);
            assert_eq!(first.read(cx).pending_prompt_for_test(), Some("one"));
            assert_eq!(first.read(cx).hand_off_reports_to(), Some(parent));
            assert_eq!(first.read(cx).hand_off_env(cx), vec![], "one level only");
            assert!(session.read(cx).hand_off_inbox().is_empty());

            // A fourth: no tab, and the agent hears why (it waits here, the
            // agent being down in this test).
            ws.on_session_event(from, &session, &hand_off("four"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 4);
            let inbox = session.read(cx).hand_off_inbox();
            assert_eq!(inbox.len(), 1);
            assert!(inbox[0].contains('3'), "{inbox:?}");
            let notes = session.read(cx).notices_for_test();
            assert_eq!(notes.len(), 4);
            assert_eq!(notes[3], inbox[0], "the refusal, not an opened tab");

            // One answered: room for another.
            first.update(cx, |first, _| first.settle_hand_off_for_test());
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 2);
            assert_eq!(first.read(cx).hand_off_env(cx), vec![], "still a child");
            ws.on_session_event(from, &session, &hand_off("five"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 5);
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 3);
        });
    }

    /// The agent's hand-off opens its tab under the agent's tab, in that
    /// tab's workspace, and starts it there, but shows nothing: the
    /// workspace, the tab and the pane the user is on stay as they were.
    #[gpui::test]
    fn an_agent_hand_off_opens_its_tab_without_taking_the_screen(cx: &mut TestAppContext) {
        let shop = Space::new("shop".into(), std::env::temp_dir());
        let blog = Space::new("blog".into(), std::env::temp_dir());
        with_workspace(cx, vec![shop, blog], 0, |ws, window, cx| {
            let starts = std::rc::Rc::new(std::cell::Cell::new(0));
            cx.set_global(crate::features::session::InertTestBackend(starts.clone()));
            ws.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            let parent_tab = ws.space().unwrap().tabs[0].id;
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            let hand_off = |task: &str| SessionEvent::AgentHandOff {
                engine: pi_rpc::Engine::Gentle,
                task: task.into(),
            };

            ws.on_session_event(from, &session, &hand_off("one"), window, cx);
            let space = ws.space().unwrap();
            assert_eq!(space.tabs.len(), 2);
            assert_eq!(space.tabs[1].parent, Some(parent_tab));
            assert_eq!(space.active, 0, "the agent's tab stays shown");
            assert_eq!(ws.focused_pane(), Some(from), "and keeps the keyboard");
            let child_pane = space.tabs[1].focused().unwrap();
            let child = ws.panes[&child_pane].session.clone().unwrap();
            assert_eq!(
                child.read(cx).hand_off_reports_to(),
                Some(session.entity_id())
            );
            assert_eq!(starts.get(), 2, "started, though not shown");

            // The user moved to another workspace: the next one opens back
            // in the agent's, and the user stays where they are.
            ws.switch_workspace(1, window, cx);
            ws.on_session_event(from, &session, &hand_off("two"), window, cx);
            assert_eq!(ws.current, 1, "still on the other workspace");
            assert_eq!(ws.spaces[1].tabs.len(), 0);
            let home = &ws.spaces[0];
            assert_eq!(home.tabs.len(), 3);
            assert_eq!(home.tabs[2].parent, Some(parent_tab));
            assert_eq!(home.active, 0);
            assert_eq!(ws.agent_hand_offs_pending(session.entity_id(), cx), 2);
        });
    }
}
