//! Hand-off to another agent (`session::hand_off`): a tab hands a message
//! off, and the window opens that engine's agent in a new tab under it, in
//! the same folder, with the message as its first prompt. When that tab's
//! first turn ends, its answer goes back to the session it came from, if
//! that one is still open.

use super::*;

impl Workspace {
    /// Pane `from`, running `session`, handed `prompt` off to `engine`: a
    /// new tab under `from`'s tab (not a fork), started on that prompt, that
    /// reports its first answer back to `session`.
    pub(super) fn open_hand_off(
        &mut self,
        from: PaneId,
        session: &Entity<SessionView>,
        engine: pi_rpc::Engine,
        prompt: String,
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
            child.update(cx, |child, _| child.report_hand_off_to(parent));
        }
        self.push_tab_under(pane, parent, false, window, cx);
        self.schedule_save(cx);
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
}
