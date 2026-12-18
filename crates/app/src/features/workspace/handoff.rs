//! Hand-off to another agent (`session::hand_off`): a tab hands a message
//! off, and the window opens that engine's agent in a new tab under it, in
//! the same folder, with the message as its first prompt. When that tab's
//! first turn ends, its answer (or why it has none) goes back to the
//! session it came from, if that one is still open; a tab closed before it
//! answered tells that session itself (`SessionView::close_agent`).
//!
//! The agent hands off the same way (`session::agent_hand_off`), with at
//! most `MAX_PENDING` of its hand-offs waiting per tab; its call waits for
//! the window's answer (opened, with the tab's title, or refused). A call
//! that gave up waiting, or that the answer could not reach, has the tab
//! opened for it closed again ([`Workspace::cancel_agent_hand_off`]).

use super::*;
use crate::features::session::agent_hand_off::AgentTask;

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
        let agent = by_agent.then(String::new);
        self.open_hand_off_tab(from, session, engine, prompt, agent, window, cx);
    }

    /// [`Self::open_hand_off`], `agent` being the id the agent's call gave
    /// the task (`None`: the user's own hand-off): the new tab's session.
    #[allow(clippy::too_many_arguments)]
    fn open_hand_off_tab(
        &mut self,
        from: PaneId,
        session: &Entity<SessionView>,
        engine: pi_rpc::Engine,
        prompt: String,
        agent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SessionView>> {
        let by_agent = agent.is_some();
        let parent = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter())
            .find(|tab| tab.state.contains(&from))
            .map(|tab| tab.id);
        // The parent's mode, with the engine it means it for: the child
        // makes its own of it (`session::hand_off::child_mode`).
        let (cwd, mode) = {
            let session = session.read(cx);
            let engine = session.engine();
            let mode = session.permission_mode().map(|mode| (engine, mode));
            (session.cwd().clone(), mode)
        };
        let pane = self.new_agent_pane(cwd, Some(prompt), None, engine, false, window, cx);
        let child = self.panes.get(&pane).and_then(|p| p.session.clone());
        if let Some(child) = &child {
            let parent = session.downgrade();
            child.update(cx, |child, cx| {
                child.report_hand_off_to(parent, agent, mode);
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
        child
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

    /// The agent of pane `from`, running `session`, asks to hand `task`
    /// off to `engine`: its tab opens as for the user's hand-off, and
    /// `session` says so and tells the waiting call (with the tab's title),
    /// unless it already has `MAX_PENDING` agent hand-offs waiting; then it
    /// shows the refusal and the call fails with it.
    pub(super) fn open_agent_hand_off(
        &mut self,
        from: PaneId,
        session: &Entity<SessionView>,
        engine: pi_rpc::Engine,
        task: AgentTask,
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
            session.update(cx, |session, cx| {
                session.refuse_agent_hand_off(&task.id, refused, cx)
            });
            return;
        }
        let AgentTask { id, text } = task;
        let child =
            self.open_hand_off_tab(from, session, engine, text, Some(id.clone()), window, cx);
        let tab = child
            .map(|child| child.read(cx).hand_off_tab_title())
            .unwrap_or_default();
        session.update(cx, |session, cx| {
            session.agent_hand_off_opened(&id, engine, &tab, cx)
        });
    }

    /// Session `parent`'s agent hand-off `id` will never hear its tab
    /// opened: the tab opened for it, if any and still owing its result,
    /// closes, its agent stopped, sending `parent` nothing. An unknown id
    /// (refused, already answered) does nothing.
    pub(super) fn cancel_agent_hand_off(
        &mut self,
        parent: EntityId,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.panes.iter().find_map(|(pane, item)| {
            let session = item.session.as_ref()?;
            session
                .update(cx, |session, _| session.drop_agent_hand_off(parent, id))
                .then_some(*pane)
        });
        let Some(pane) = pane else {
            return;
        };
        let at = self.spaces.iter().enumerate().find_map(|(space, entry)| {
            entry
                .tabs
                .iter()
                .position(|tab| tab.state.contains(&pane))
                .map(|index| (space, index))
        });
        let Some((space, index)) = at else {
            return;
        };
        if self.spaces[space].tabs[index].state.len() == 1 {
            self.close_tab_now_in_space(space, index, window, cx);
        } else {
            self.close_panes_now_in_tab(space, index, &[pane], window, cx);
        }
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
    use gpui_kit::component::WindowExt as _;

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
            let mode = gentle_core::gentle_state::PermissionMode::Yolo;
            session.update(cx, |session, _| session.set_mode_for_test(Some(mode)));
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
                assert_eq!(
                    child.hand_off_launch_mode(),
                    Some("normal"),
                    "Claude Code's own default is not read here: it asks first"
                );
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
    /// at once: a fourth is refused and its call is told so; once one
    /// answered there is room again. Each call hears its tab opened, with
    /// the id its result will name.
    #[gpui::test]
    fn the_agent_hands_off_up_to_three_tabs_at_once(cx: &mut TestAppContext) {
        use crate::features::session::agent_hand_off::{
            self, AgentTask, Answer, ENV, MAX_PENDING, Setting, WHEN_ENV, answer_command,
        };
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
                task: AgentTask {
                    id: format!("handoff-{task}"),
                    text: task.into(),
                },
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
            // Each waiting call hears its tab opened, under its own id and
            // with what titles the tab (its task).
            let answers = session.read(cx).hand_off_answers_for_test();
            let opened_as = |task: &str| {
                answer_command(
                    &format!("handoff-{task}"),
                    &Answer::Opened { tab: task.into() },
                )
            };
            assert_eq!(
                answers,
                vec![opened_as("one"), opened_as("two"), opened_as("three")]
            );
            let first_pane = tabs[1].focused().unwrap();
            let first = ws.panes[&first_pane].session.clone().unwrap();
            assert_eq!(first.read(cx).engine(), pi_rpc::Engine::Gentle);
            assert_eq!(first.read(cx).pending_prompt_for_test(), Some("one"));
            assert_eq!(first.read(cx).hand_off_reports_to(), Some(parent));
            assert_eq!(first.read(cx).hand_off_id_for_test(), Some("handoff-one"));
            assert_eq!(first.read(cx).hand_off_env(cx), vec![], "one level only");
            assert!(session.read(cx).hand_off_inbox().is_empty());

            // A fourth: no tab, and its call is refused with why (the app's
            // cap); nothing waits for the agent.
            ws.on_session_event(from, &session, &hand_off("four"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 4);
            assert!(
                session.read(cx).hand_off_inbox().is_empty(),
                "nothing queued"
            );
            let notes = session.read(cx).notices_for_test();
            assert_eq!(notes.len(), 4);
            assert!(notes[3].contains(&MAX_PENDING.to_string()), "{notes:?}");
            let answers = session.read(cx).hand_off_answers_for_test();
            assert_eq!(
                answers.last(),
                Some(&answer_command(
                    "handoff-four",
                    &Answer::Refused {
                        reason: notes[3].clone()
                    }
                )),
                "the refusal, not an opened tab"
            );

            // One answered: room for another.
            first.update(cx, |first, _| first.settle_hand_off_for_test());
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 2);
            assert_eq!(first.read(cx).hand_off_env(cx), vec![], "still a child");
            ws.on_session_event(from, &session, &hand_off("five"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 5);
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 3);
        });
    }

    /// An agent's hand-off whose call gave up waiting, or whose answer
    /// could not reach it, closes the tab opened for it: its agent stops,
    /// the tab it came from hears nothing, and its slot is free. An
    /// unknown id, or one whose tab is the user's own hand-off, closes
    /// nothing.
    #[gpui::test]
    fn a_cancelled_agent_hand_off_closes_its_tab_and_sends_nothing(cx: &mut TestAppContext) {
        use crate::features::session::agent_hand_off::AgentTask;
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            let parent = session.entity_id();
            let hand_off = |task: &str| SessionEvent::AgentHandOff {
                engine: pi_rpc::Engine::Gentle,
                task: AgentTask {
                    id: format!("handoff-{task}"),
                    text: task.into(),
                },
            };
            let cancel = |task: &str| SessionEvent::HandOffCancelled {
                id: format!("handoff-{task}"),
            };
            ws.on_session_event(from, &session, &hand_off("one"), window, cx);
            ws.on_session_event(from, &session, &hand_off("two"), window, cx);
            let user = SessionEvent::HandOff {
                engine: pi_rpc::Engine::Gentle,
                prompt: "Review".into(),
            };
            ws.on_session_event(from, &session, &user, window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 4);
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 2);
            let one_pane = ws.space().unwrap().tabs[1].focused().unwrap();

            ws.on_session_event(from, &session, &cancel("unknown"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 4, "an unknown id");

            ws.on_session_event(from, &session, &cancel("one"), window, cx);
            let tabs = &ws.space().unwrap().tabs;
            assert_eq!(tabs.len(), 3);
            assert!(!ws.panes.contains_key(&one_pane), "its pane is gone");
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 1, "its slot freed");
            assert!(
                session.read(cx).hand_off_inbox().is_empty(),
                "the parent hears nothing"
            );
            ws.on_session_event(from, &session, &cancel("one"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 3, "once");

            // Another tab's cancel never closes this one's hand-offs.
            let user_pane = ws.space().unwrap().tabs[2].focused().unwrap();
            let user_child = ws.panes[&user_pane].session.clone().unwrap();
            ws.on_session_event(user_pane, &user_child, &cancel("two"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 3, "not its hand-off");
            ws.on_session_event(from, &session, &cancel("two"), window, cx);
            assert_eq!(ws.space().unwrap().tabs.len(), 2);
            assert_eq!(ws.agent_hand_offs_pending(parent, cx), 0);
            assert!(session.read(cx).hand_off_inbox().is_empty());
        });
    }

    /// Whether an agent pane's agent was launched with the hand-off tool is
    /// saved with the pane (nothing without a record), and a pane restored to
    /// follow its server session again keeps it, whatever the setting says
    /// when it reattaches.
    #[gpui::test]
    fn a_pane_keeps_whether_its_agent_got_the_hand_off_tool(cx: &mut TestAppContext) {
        use crate::features::session::agent_hand_off::{self, Setting};
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            let on = Setting {
                enabled: true,
                when: None,
            };
            agent_hand_off::set_for_test(on, cx);
            ws.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            let pane = ws.focused_pane().unwrap();
            let session = ws.panes[&pane].session.clone().unwrap();

            let saved = ws.saved_pane(pane, cx).unwrap();
            assert_eq!(saved.hand_off_tool, None);
            let json = serde_json::to_value(&saved).unwrap();
            assert!(json.get("hand_off_tool").is_none(), "{json}");
            session.update(cx, |session, _| session.restore_hand_off_tool(Some(true)));
            let json = serde_json::to_value(ws.saved_pane(pane, cx).unwrap()).unwrap();
            assert_eq!(json["hand_off_tool"], true);

            for tool in [false, true] {
                let saved = crate::features::workspaces::SavedPane {
                    served: Some("here-1".into()),
                    hand_off_tool: Some(tool),
                    ..saved.clone()
                };
                let json = serde_json::to_value(&saved).unwrap();
                let saved: crate::features::workspaces::SavedPane =
                    serde_json::from_value(json).unwrap();
                let restored = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
                let restored = ws.panes[&restored].session.clone().unwrap();
                restored.update(cx, |restored, cx| {
                    assert!(!restored.hand_off_launch_env(true, cx).is_empty());
                    assert_eq!(restored.launched_with_hand_off_tool(), tool);
                });
            }
        });
    }

    /// A pane whose own launch went without the hand-off tool saves that
    /// (`"hand_off_tool": false`), so the tab restored from it still knows,
    /// and saves it again; a pane with no record of its agent's launch (a
    /// new tab not launched yet, or a layout saved before the record)
    /// saves nothing, and restores as not knowing.
    #[gpui::test]
    fn a_pane_launched_without_the_hand_off_tool_still_knows_after_a_restart(
        cx: &mut TestAppContext,
    ) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            let pane = ws.focused_pane().unwrap();
            let session = ws.panes[&pane].session.clone().unwrap();
            let json = serde_json::to_value(ws.saved_pane(pane, cx).unwrap()).unwrap();
            assert!(json.get("hand_off_tool").is_none(), "no record: {json}");

            // Its own launch, still starting: nothing known yet.
            session.update(cx, |session, cx| {
                session.hand_off_launch_env(false, cx);
            });
            let json = serde_json::to_value(ws.saved_pane(pane, cx).unwrap()).unwrap();
            assert!(json.get("hand_off_tool").is_none(), "starting: {json}");
            // Up without the tool.
            session.update(cx, |session, cx| {
                session.hand_off_launch_ended_for_test(Some(false), cx);
            });
            let json = serde_json::to_value(ws.saved_pane(pane, cx).unwrap()).unwrap();
            assert_eq!(json["hand_off_tool"], false, "{json}");

            let restore =
                |json: serde_json::Value,
                 ws: &mut super::super::Workspace,
                 window: &mut gpui_kit::Window,
                 cx: &mut gpui_kit::Context<super::super::Workspace>| {
                    let mut json = json;
                    json["served"] = serde_json::json!("here-1");
                    let saved: crate::features::workspaces::SavedPane =
                        serde_json::from_value(json).unwrap();
                    let restored = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
                    serde_json::to_value(ws.saved_pane(restored, cx).unwrap()).unwrap()
                };
            let again = restore(json.clone(), ws, window, cx);
            assert_eq!(again["hand_off_tool"], false, "still known: {again}");
            let mut older = json;
            older.as_object_mut().unwrap().remove("hand_off_tool");
            let again = restore(older, ws, window, cx);
            assert!(
                again.get("hand_off_tool").is_none(),
                "still unknown: {again}"
            );
        });
    }

    /// A tab that follows a session of this machine's server and starts it
    /// again (Restart, or a retry) saves what it knew of that session's
    /// launch while the new start is underway, and after it failed (the tab
    /// still follows the old session): never a launch without the tool it
    /// does not know of yet. Only a start that came up without the tool
    /// saves `false`.
    #[gpui::test]
    fn a_served_tab_starting_again_saves_no_launch_it_does_not_know_yet(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            let pane = ws.focused_pane().unwrap();
            let base = ws.saved_pane(pane, cx).unwrap();
            for record in [Some(true), None] {
                let saved = crate::features::workspaces::SavedPane {
                    served: Some("here-1".into()),
                    hand_off_tool: record,
                    ..base.clone()
                };
                let restored = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
                let session = ws.panes[&restored].session.clone().unwrap();
                let tool =
                    |ws: &mut super::super::Workspace,
                     cx: &mut gpui_kit::Context<super::super::Workspace>| {
                        ws.saved_pane(restored, cx).unwrap().hand_off_tool
                    };
                assert_eq!(tool(ws, cx), record);

                // Starting again: as before until the start is up.
                session.update(cx, |session, cx| {
                    session.hand_off_launch_env(false, cx);
                });
                assert_eq!(tool(ws, cx), record, "starting");
                // It failed: still the old session's launch.
                session.update(cx, |session, cx| {
                    session.hand_off_launch_ended_for_test(None, cx);
                });
                assert_eq!(tool(ws, cx), record, "failed");

                // A start that came up without the tool: that is known.
                session.update(cx, |session, cx| {
                    session.hand_off_launch_env(false, cx);
                    session.hand_off_launch_ended_for_test(Some(false), cx);
                });
                assert_eq!(tool(ws, cx), Some(false), "up without it");
                // Started again and failed: it keeps that.
                session.update(cx, |session, cx| {
                    session.hand_off_launch_env(false, cx);
                    session.hand_off_launch_ended_for_test(None, cx);
                });
                assert_eq!(tool(ws, cx), Some(false));
            }
        });
    }

    /// A tab `from` with a hand-off of its own that waits for a new start
    /// of its agent (it exited before its task went out): the tab the
    /// hand-off opened.
    fn waiting_hand_off(
        ws: &mut super::super::Workspace,
        from: super::super::PaneId,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<super::super::Workspace>,
    ) -> gpui_kit::Entity<crate::features::session::SessionView> {
        let session = ws.panes[&from].session.clone().unwrap();
        let hand_off = SessionEvent::HandOff {
            engine: pi_rpc::Engine::Claude,
            prompt: "Review the parser".into(),
        };
        ws.on_session_event(from, &session, &hand_off, window, cx);
        let child_pane = ws.space().unwrap().tabs[1].focused().unwrap();
        let child = ws.panes[&child_pane].session.clone().unwrap();
        child.update(cx, |child, cx| child.exit_before_task_for_test(cx));
        assert!(session.read(cx).hand_off_inbox().is_empty(), "it waits");
        assert!(child.read(cx).hand_off_reports_to().is_some());
        child
    }

    /// Quitting while a tab a hand-off opened waits for a new start of its
    /// agent, when the tab it came from runs its agent in the app (it stops
    /// with the app, so a result would only start a turn cut short): the
    /// hand-off settles, once, and nothing is sent; with nothing else
    /// running the app quits without asking, as before.
    #[gpui::test]
    fn quitting_sends_a_waiting_hand_off_nothing_when_its_agent_stops_too(cx: &mut TestAppContext) {
        for up in [false, true] {
            let space = Space::new("shop".into(), std::env::temp_dir());
            with_workspace(cx, vec![space], 0, move |ws, window, cx| {
                cx.set_global(crate::features::session::InertTestBackend(
                    Default::default(),
                ));
                ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
                let from = ws.focused_pane().unwrap();
                let session = ws.panes[&from].session.clone().unwrap();
                if up {
                    // Up and idle, run by the app (WSL, or Claude Code
                    // without the server).
                    session.update(cx, |session, _| session.up_for_test(None));
                }
                assert!(ws.may_close(window, cx), "nothing running: it quits");
                let child = waiting_hand_off(ws, from, window, cx);

                assert!(ws.may_close(window, cx), "nothing running: it quits");
                assert!(!window.has_active_dialog(cx), "it asks nothing");
                assert!(child.read(cx).hand_off_reports_to().is_none(), "settled");
                assert!(session.read(cx).hand_off_inbox().is_empty());
                assert_eq!(session.read(cx).hand_off_results_sent_for_test(), 0);
                assert!(!session.read(cx).is_running(), "no turn started");
                assert!(ws.may_close(window, cx));
                assert_eq!(session.read(cx).hand_off_results_sent_for_test(), 0);
            });
        }
    }

    /// Quitting while a tab a hand-off opened waits for a new start of its
    /// agent, when the tab it came from follows an idle agent in this
    /// machine's server (it goes on without the app): the question counts
    /// that agent among those that keep working and says it gets the
    /// result, and after a yes the result goes to it, once.
    #[gpui::test]
    fn quitting_asks_before_a_waiting_hand_off_sets_a_served_agent_working(
        cx: &mut TestAppContext,
    ) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            session.update(cx, |session, _| session.up_for_test(Some("here-1")));
            assert!(ws.may_close(window, cx), "idle in the server: it quits");
            assert!(!window.has_active_dialog(cx));
            let child = waiting_hand_off(ws, from, window, cx);

            assert!(!ws.may_close(window, cx), "it asks");
            assert!(window.has_active_dialog(cx));
            let asked = super::super::quit::question_for_test(cx).unwrap();
            let keeps = gentle_core::quit::Running {
                continuing: 1,
                ..Default::default()
            }
            .warning()
            .unwrap();
            assert!(asked.contains(&keeps), "{asked}");
            let gets = crate::shared::language::text(cx, "workspace.quit.hand_off_result");
            assert!(asked.contains(&gets), "{asked}");
            assert_eq!(session.read(cx).hand_off_results_sent_for_test(), 0);
            assert!(child.read(cx).hand_off_reports_to().is_some(), "not yet");

            // Yes.
            ws.report_told_hand_offs(cx);
            assert_eq!(session.read(cx).hand_off_results_sent_for_test(), 1);
            assert!(session.read(cx).hand_off_inbox().is_empty());
            assert!(child.read(cx).hand_off_reports_to().is_none(), "settled");
            ws.report_told_hand_offs(cx);
            assert_eq!(session.read(cx).hand_off_results_sent_for_test(), 1, "once");
        });
    }

    /// Two hand-offs of one tab in this machine's server wait for a new
    /// start at quit: after a yes its agent gets one result, not two, and
    /// both hand-offs settle (their slots free).
    #[gpui::test]
    fn quitting_sends_one_result_per_agent(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            session.update(cx, |session, _| session.up_for_test(Some("here-1")));
            let first = waiting_hand_off(ws, from, window, cx);
            ws.focus_pane(from, window, cx);
            let hand_off = SessionEvent::HandOff {
                engine: pi_rpc::Engine::Claude,
                prompt: "Review the tests".into(),
            };
            ws.on_session_event(from, &session, &hand_off, window, cx);
            let second_pane = ws.space().unwrap().tabs.last().unwrap().focused().unwrap();
            let second = ws.panes[&second_pane].session.clone().unwrap();
            second.update(cx, |child, cx| child.exit_before_task_for_test(cx));

            assert!(!ws.may_close(window, cx), "it asks");
            ws.report_told_hand_offs(cx);
            assert_eq!(session.read(cx).hand_off_results_sent_for_test(), 1, "one");
            assert!(first.read(cx).hand_off_reports_to().is_none(), "settled");
            assert!(second.read(cx).hand_off_reports_to().is_none(), "settled");
        });
    }

    /// The original agent in this machine's server is running a `!`
    /// command of the user's: it already counts as working, once, and gets
    /// no result at quit (it would land in the middle of that command).
    #[gpui::test]
    fn quitting_sends_no_result_to_an_agent_running_a_shell_command(cx: &mut TestAppContext) {
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.new_agent_tab_on(pi_rpc::Engine::Gentle, window, cx);
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            session.update(cx, |session, _| session.up_for_test(Some("here-1")));
            let child = waiting_hand_off(ws, from, window, cx);
            session.update(cx, |session, _| session.shell_running_for_test(true));

            assert!(!ws.may_close(window, cx), "a busy agent: it asks");
            let asked = super::super::quit::question_for_test(cx).unwrap();
            let once = gentle_core::quit::Running {
                continuing: 1,
                ..Default::default()
            }
            .warning()
            .unwrap();
            assert!(asked.contains(&once), "counted once: {asked}");
            let gets = crate::shared::language::text(cx, "workspace.quit.hand_off_result");
            assert!(!asked.contains(&gets), "no result named: {asked}");

            ws.report_told_hand_offs(cx);
            assert_eq!(session.read(cx).hand_off_results_sent_for_test(), 0);
            assert!(child.read(cx).hand_off_reports_to().is_none(), "settled");
        });
    }

    /// A tab a hand-off opened stays one across a restart and in its forks:
    /// its saved pane says so (a normal tab's saves nothing), the tab
    /// restored from it never gets the hand-off tool, and neither does a
    /// menu fork of it, nor the tab a session fork leaves in its place.
    #[gpui::test]
    fn a_hand_off_child_stays_one_after_a_restart_and_in_its_forks(cx: &mut TestAppContext) {
        use crate::features::session::agent_hand_off::{self, Setting};
        use crate::features::workspace::fork_tab::{ForkSource, Forked};
        let space = Space::new("shop".into(), std::env::temp_dir());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            let on = Setting {
                enabled: true,
                when: None,
            };
            agent_hand_off::set_for_test(on, cx);
            ws.new_agent_tab_on(pi_rpc::Engine::Claude, window, cx);
            let from = ws.focused_pane().unwrap();
            let session = ws.panes[&from].session.clone().unwrap();
            let hand_off = SessionEvent::HandOff {
                engine: pi_rpc::Engine::Gentle,
                prompt: "Review the parser".into(),
            };
            ws.on_session_event(from, &session, &hand_off, window, cx);
            let child_tab = ws.space().unwrap().tabs[1].id;
            let child_pane = ws.space().unwrap().tabs[1].focused().unwrap();
            let child = ws.panes[&child_pane].session.clone().unwrap();
            child.update(cx, |child, _| child.settle_hand_off_for_test());

            let parent = ws.saved_pane(from, cx).unwrap();
            assert!(!parent.hand_off_child);
            let json = serde_json::to_value(&parent).unwrap();
            assert!(json.get("hand_off_child").is_none(), "{json}");
            let saved = ws.saved_pane(child_pane, cx).unwrap();
            assert!(saved.hand_off_child, "saved as a hand-off's tab");
            let json = serde_json::to_value(&saved).unwrap();
            assert_eq!(json["hand_off_child"], true);
            let saved: crate::features::workspaces::SavedPane =
                serde_json::from_value(json).unwrap();
            let restored = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            let restored = ws.panes[&restored].session.clone().unwrap();
            assert!(restored.read(cx).is_hand_off_child());
            assert_eq!(restored.read(cx).hand_off_env(cx), vec![], "no tool");
            assert_ne!(
                session.read(cx).hand_off_env(cx),
                vec![],
                "the parent has it"
            );

            // A menu fork of the child tab, from its live pane or as saved.
            let dir = std::env::temp_dir();
            let source = ws.fork_source(&ws.space().unwrap().tabs[1], cx);
            assert_eq!(source, None, "nothing saved yet");
            let source = ForkSource {
                engine: pi_rpc::Engine::Gentle,
                cwd: dir.clone(),
                file: dir.join("child.jsonl"),
                title: None,
                child: true,
            };
            ws.open_tab_fork(
                child_tab,
                source,
                None,
                Forked::Gentle(dir.join("copy.jsonl")),
                window,
                cx,
            );
            let fork_pane = ws.space().unwrap().tabs.last().unwrap().focused().unwrap();
            let fork = ws.panes[&fork_pane].session.clone().unwrap();
            assert!(fork.read(cx).is_hand_off_child());
            assert_eq!(fork.read(cx).hand_off_env(cx), vec![]);
            let saved_source = crate::features::workspace::fork_tab::saved_fork_source(
                &crate::features::workspaces::SavedPane {
                    session: Some(dir.join("child.jsonl")),
                    ..saved.clone()
                },
            )
            .unwrap();
            assert!(saved_source.child, "a saved child forks as one");

            // A session fork keeps the live child in a new tab and resumes
            // the original conversation in a new pane in its place.
            ws.activate(1, window, cx);
            ws.finish_fork(child_pane, &child, dir.join("child.jsonl"), window, cx);
            let back = ws.space().unwrap().tabs[1].focused().unwrap();
            assert_ne!(back, child_pane);
            let back = ws.panes[&back].session.clone().unwrap();
            assert!(back.read(cx).is_hand_off_child());
            assert!(child.read(cx).is_hand_off_child());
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
                task: crate::features::session::agent_hand_off::AgentTask {
                    id: format!("handoff-{task}"),
                    text: task.into(),
                },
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
