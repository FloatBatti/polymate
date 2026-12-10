//! Rewinding a Claude Code tab to before one of the person's messages, from
//! the button under it, as Claude Code's own rewind: the conversation goes
//! on from the entry before that message, in a new conversation (the
//! original stays among the saved ones), with the message back in the
//! composer; and, if asked, the files Claude Code edited since are put back
//! as they were (`claude --resume <id> --rewind-files <message>`).

use gentle_core::transcript::Item;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::*;
use serde_json::{Value, json};

use super::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// What a rewind began on: it goes on only while the tab still shows that
/// conversation, on the same backend, in the same folder.
#[derive(Clone, PartialEq)]
struct Mark {
    conversation: u64,
    starts: u64,
    cwd: std::path::PathBuf,
}

/// The message a rewind was asked for: its place in the transcript and
/// its text as the tab showed it then.
struct Chosen {
    ix: usize,
    text: String,
}

/// Where a rewind goes on from, once the backend found the message.
struct Target {
    session: String,
    at: Option<String>,
    entry: String,
    text: String,
}

impl SessionView {
    fn rewind_mark(&self) -> Mark {
        Mark {
            conversation: self.conversation,
            starts: self.backend.starts,
            cwd: self.cwd.clone(),
        }
    }

    /// Whether the button under the person's messages rewinds: on Claude
    /// Code tabs.
    pub(super) fn can_rewind(&self) -> bool {
        self.claude()
    }

    /// Show (or, with `None`, hide) the rewind choice under message `ix`.
    pub(super) fn ask_rewind(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        self.rewind_ask = ix;
        cx.notify();
    }

    /// Rewind to before message `ix`, putting the files back too if `files`.
    pub(super) fn rewind(&mut self, ix: usize, files: bool, cx: &mut Context<Self>) {
        self.rewind_ask = None;
        let Some(Item::User { text, .. }) = self.transcript.items.get(ix) else {
            return;
        };
        if !self.local_backend_up()
            || self.fork_pending
            || self.stoppable()
            || self.usage.compacting
            || self.needs_you()
        {
            self.note(language::text(cx, "session.rewind.wait_idle"), cx);
            return;
        }
        if !self.composer.read(cx).value().trim().is_empty()
            || !self.attachments.is_empty()
            || !self.files.is_empty()
            || !self.pasted.is_empty()
        {
            self.note(language::text(cx, "session.rewind.clear_draft"), cx);
            return;
        }
        let users = |items: &[Item]| {
            items
                .iter()
                .filter(|item| matches!(item, Item::User { .. }))
                .count()
        };
        let ordinal = users(&self.transcript.items[..ix]);
        let shown = users(&self.transcript.items);
        let text = text.trim().to_owned();
        let chosen = Chosen {
            ix,
            text: text.clone(),
        };
        let mark = self.rewind_mark();
        self.fork_pending = true;
        cx.notify();
        self.request(
            json!({"type": "get_fork_messages"}),
            cx,
            move |agent, result, cx| {
                if agent.rewind_mark() != mark {
                    agent.rewind_interrupted(&mark, cx);
                    return;
                }
                let entry = result
                    .ok()
                    .and_then(|data| message_entry(&data, ordinal, shown, &text));
                let Some(entry) = entry else {
                    agent.fork_pending = false;
                    agent.note(language::text(cx, "session.rewind.not_found"), cx);
                    return;
                };
                agent.request(
                    json!({"type": "fork", "entryId": entry}),
                    cx,
                    move |agent, result, cx| {
                        if agent.rewind_mark() != mark {
                            agent.rewind_interrupted(&mark, cx);
                            return;
                        }
                        let not_found = language::text(cx, "session.rewind.not_found");
                        let target = result
                            .map_err(|error| format!("{error:#}"))
                            .and_then(|data| target(&data).ok_or(not_found));
                        match target {
                            Err(error) => {
                                agent.fork_pending = false;
                                agent.note(error, cx);
                            }
                            Ok(target) if files => agent.rewind_files(target, chosen, mark, cx),
                            Ok(target) => agent.finish_rewind(target, chosen, mark, cx),
                        }
                    },
                );
            },
        );
    }

    /// Put the files back as they were at the target's message, then go on
    /// from it; when Claude Code refuses, nothing is rewound and the tab
    /// says why.
    fn rewind_files(&mut self, target: Target, chosen: Chosen, mark: Mark, cx: &mut Context<Self>) {
        use pi_rpc::claude::RewindFailure;
        let cwd = self.cwd.clone();
        let (session, entry) = (target.session.clone(), target.entry.clone());
        let run = cx.background_executor().spawn(async move {
            let spec = pi_rpc::claude::rewind_files_spec(&cwd, &session, &entry)
                .map_err(|error| RewindFailure::Refused(format!("{error:#}")))?;
            let env = crate::features::claude_profile::for_folder_env(&cwd);
            pi_rpc::claude::rewind_files(&spec, &env)
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, move |agent, cx| match result {
                Ok(()) => agent.finish_rewind(target, chosen, mark, cx),
                Err(failure) => {
                    if agent.backend.starts == mark.starts {
                        agent.fork_pending = false;
                    }
                    let said = match failure {
                        RewindFailure::Refused(error) => {
                            language::text(cx, "session.rewind.files_failed").replace("{}", &error)
                        }
                        RewindFailure::TimedOut => {
                            language::text(cx, "session.rewind.files_timeout")
                        }
                    };
                    agent.note(said, cx);
                }
            });
        })
        .detach();
    }

    /// Go on from the target, the conversation shown before the chosen
    /// message staying on screen while Claude Code restarts when that
    /// message still shows at its place with the text it had when chosen.
    fn finish_rewind(
        &mut self,
        target: Target,
        chosen: Chosen,
        mark: Mark,
        cx: &mut Context<Self>,
    ) {
        if self.rewind_mark() != mark {
            self.rewind_interrupted(&mark, cx);
            return;
        }
        self.fork_pending = false;
        self.conversation += 1;
        let Target {
            session, at, text, ..
        } = target;
        self.in_window(cx, move |agent, window, cx| {
            agent.rewind_claude(session, at, chosen.ix, &chosen.text, window, cx);
            // What was typed meanwhile stays: the message goes back only
            // into an empty composer.
            if agent.composer.read(cx).value().is_empty() {
                agent
                    .composer
                    .update(cx, |state, cx| state.set_value(text, window, cx));
            }
        });
    }

    /// The tab moved on while a rewind begun at `mark` ran (another
    /// conversation, a restart, another folder): it stops there, and says
    /// so. A restart already let the tab go on, and what runs after it is
    /// not this rewind's to release.
    fn rewind_interrupted(&mut self, mark: &Mark, cx: &mut Context<Self>) {
        if self.backend.starts == mark.starts {
            self.fork_pending = false;
        }
        self.note(language::text(cx, "session.rewind.interrupted"), cx);
    }

    /// The choice under message `ix`: rewind the conversation alone, or the
    /// files with it.
    pub(super) fn render_rewind_choice(&self, ix: usize, cx: &mut Context<Self>) -> Div {
        h_flex()
            .w_full()
            .justify_end()
            .flex_wrap()
            .gap_1()
            .mt(px(2.))
            .child(
                div()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(language::text(cx, "session.rewind.ask")),
            )
            .child(
                ActionButton::new(("rewind-conversation", ix))
                    .xsmall()
                    .label(language::text(cx, "session.rewind.conversation"))
                    .on_click(cx.listener(move |this, _, _, cx| this.rewind(ix, false, cx))),
            )
            .child(
                ActionButton::new(("rewind-files", ix))
                    .xsmall()
                    .label(language::text(cx, "session.rewind.with_files"))
                    .on_click(cx.listener(move |this, _, _, cx| this.rewind(ix, true, cx))),
            )
            .child(
                ActionButton::new(("rewind-cancel", ix))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .tooltip(language::text(cx, "session.rewind.cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.ask_rewind(None, cx))),
            )
    }
}

/// The entry of the message shown as the tab's `ordinal`-th of `shown`
/// user messages, with `text`, among `get_fork_messages`' list: the one
/// with that text nearest that place; by place alone when no text matches
/// but the list holds as many messages as the tab shows (a skill's
/// expanded echo reads otherwise). `None` when it cannot be told.
fn message_entry(data: &Value, ordinal: usize, shown: usize, text: &str) -> Option<String> {
    let messages = data["messages"].as_array()?;
    let entry = |message: &Value| message["entryId"].as_str().map(str::to_owned);
    messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message["text"].as_str().map(str::trim) == Some(text))
        .min_by_key(|(at, _)| at.abs_diff(ordinal))
        .and_then(|(_, message)| entry(message))
        .or_else(|| {
            (messages.len() == shown)
                .then(|| messages.get(ordinal).and_then(entry))
                .flatten()
        })
}

/// What the backend's `fork` answer says to go on from.
fn target(data: &Value) -> Option<Target> {
    let (session, at) = super::fork::claude_branch(data)?;
    Some(Target {
        session,
        at,
        entry: data["claude"]["entryId"].as_str()?.to_owned(),
        text: data["text"].as_str().unwrap_or_default().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::{Chosen, Target, message_entry, target};
    use gentle_core::transcript::Item;
    use serde_json::json;

    /// A Claude Code tab for a rewind, showing three exchanges.
    fn claude_tab(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<super::SessionView>,
        &mut gpui::VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| cx.set_global(super::super::InertTestBackend(starts)));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = super::SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.set_engine(pi_rpc::Engine::Claude);
            view
        });
        view.update(cx, |view, cx| {
            let answer = |text: &str| json!({"role": "assistant", "content": [{"type": "text", "text": text}]});
            view.transcript.load_messages(&[
                json!({"role": "user", "content": "one"}),
                answer("first answer"),
                json!({"role": "user", "content": "two"}),
                answer("second answer"),
                json!({"role": "user", "content": "three"}),
                answer("third answer"),
            ]);
            view.sync_view(cx);
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn users(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                Item::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Finish a rewind to before item `ix`, chosen while it showed
    /// `shown`, which Claude Code knows as `text`, going on from entry `at`.
    fn rewind_to(
        view: &gpui::Entity<super::SessionView>,
        cx: &mut gpui::VisualTestContext,
        (ix, shown): (usize, &str),
        at: Option<&str>,
        text: &str,
    ) {
        view.update(cx, |view, cx| {
            let mark = view.rewind_mark();
            view.fork_pending = true;
            let target = Target {
                session: "s1".into(),
                at: at.map(str::to_owned),
                entry: "u2".into(),
                text: text.into(),
            };
            let chosen = Chosen {
                ix,
                text: shown.into(),
            };
            view.finish_rewind(target, chosen, mark, cx);
        });
        cx.run_until_parked();
    }

    /// Whether the tab holds generative UI surface `id`.
    fn has_surface(view: &mut super::SessionView, id: &str, cx: &mut gpui::App) -> bool {
        view.genui.set_expanded(Some(id.into()), cx);
        let has = view.genui.expanded().is_some();
        view.genui.set_expanded(None, cx);
        has
    }

    /// After a cut, generative UI follows the kept items alone: a surface
    /// a cut call showed goes (with the panel it had expanded), and one a
    /// kept call showed stays.
    #[gpui::test]
    fn a_rewind_drops_the_surfaces_of_the_messages_cut(cx: &mut gpui::TestAppContext) {
        let (view, cx) = claude_tab(cx);
        view.update(cx, |view, cx| {
            let call = |id: &str, call: &str| {
                json!({"type": "toolCall", "id": call, "name": "gentle_ui",
                    "arguments": {"action": "show", "kind": "diagram", "id": id}})
            };
            let result = |id: &str, call: &str, version: u64| {
                json!({"role": "toolResult", "toolCallId": call, "content": [],
                    "details": {"id": id, "version": version, "kind": "diagram",
                        "title": id, "spec": {"nodes": [], "edges": []}}})
            };
            view.transcript.load_messages(&[
                json!({"role": "user", "content": "one"}),
                json!({"role": "assistant", "content": [call("kept", "c1")]}),
                result("kept", "c1", 1),
                json!({"role": "user", "content": "two"}),
                json!({"role": "assistant", "content": [call("cut", "c2"), call("kept", "c3")]}),
                result("cut", "c2", 1),
                result("kept", "c3", 2),
            ]);
            view.sync_view(cx);
            assert!(matches!(&view.transcript.items[3], Item::User { text, .. } if text == "two"));
            assert!(has_surface(view, "kept", cx) && has_surface(view, "cut", cx));
            view.genui.set_expanded(Some("cut".into()), cx);
        });
        rewind_to(&view, cx, (3, "two"), Some("a1"), "two");
        view.update(cx, |view, cx| {
            assert_eq!(view.transcript.items.len(), 3);
            assert!(view.genui.expanded().is_none(), "its expanded panel closes");
            assert!(!has_surface(view, "cut", cx), "shown by a cut call");
            assert!(has_surface(view, "kept", cx), "shown by a kept call");
        });
    }

    /// When the place chosen no longer shows the message chosen there
    /// (the list changed meanwhile), the view starts over as before rather
    /// than keep the wrong messages.
    #[gpui::test]
    fn a_rewind_whose_message_moved_starts_the_view_over(cx: &mut gpui::TestAppContext) {
        let (view, cx) = claude_tab(cx);
        rewind_to(&view, cx, (2, "three"), Some("a1"), "two");
        view.update(cx, |view, cx| {
            assert!(view.transcript.items.is_empty());
            assert_eq!(view.backend.claude_session.as_deref(), Some("s1"));
            assert_eq!(view.composer.read(cx).value().to_string(), "two");
        });
    }

    /// Claude Code may read the message otherwise than the tab shows it (a
    /// skill's expanded echo): the messages before it still stay.
    #[gpui::test]
    fn a_rewind_keeps_the_messages_when_claude_code_reads_the_message_otherwise(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = claude_tab(cx);
        rewind_to(
            &view,
            cx,
            (2, "two"),
            Some("a1"),
            "the skill's expanded text",
        );
        view.update(cx, |view, _| {
            assert_eq!(view.transcript.items.len(), 2);
            assert_eq!(users(&view.transcript.items), ["one"]);
        });
    }

    /// A rewind to the first message goes on in a new, empty conversation:
    /// nothing is kept.
    #[gpui::test]
    fn a_rewind_to_the_first_message_clears_the_conversation(cx: &mut gpui::TestAppContext) {
        let (view, cx) = claude_tab(cx);
        rewind_to(&view, cx, (0, "one"), None, "one");
        view.update(cx, |view, cx| {
            assert!(view.transcript.items.is_empty());
            assert_eq!(view.backend.claude_session, None);
            assert_eq!(view.composer.read(cx).value().to_string(), "one");
        });
    }

    /// Rewinding to before a message keeps the conversation before it on
    /// screen while Claude Code restarts (never an empty tab), and puts
    /// the message back in the composer.
    #[gpui::test]
    fn a_rewind_keeps_the_messages_before_the_one_chosen(cx: &mut gpui::TestAppContext) {
        let (view, cx) = claude_tab(cx);
        view.update(cx, |view, _| {
            view.expanded.insert(1);
            view.expanded.insert(3);
            let now = std::time::Instant::now();
            view.live.answer_done.insert(1, now);
            view.live.answer_done.insert(3, now);
        });
        rewind_to(&view, cx, (2, "two"), Some("a1"), "two");
        view.update(cx, |view, cx| {
            assert_eq!(view.transcript.items.len(), 2, "the messages before it");
            assert_eq!(users(&view.transcript.items), ["one"]);
            assert!(
                matches!(&view.transcript.items[1], Item::Assistant { .. }),
                "its answer stays"
            );
            assert!(view.expanded.contains(&1));
            assert!(!view.expanded.contains(&3), "state of a message cut goes");
            assert!(view.live.answer_done.contains_key(&1), "kept live state");
            assert!(!view.live.answer_done.contains_key(&3));
            assert_eq!(view.composer.read(cx).value().to_string(), "two");
            assert_eq!(view.backend.claude_session.as_deref(), Some("s1"));
            assert_eq!(view.backend.claude_branch.as_deref(), Some("a1"));
            assert!(!view.fork_pending);

            // Claude Code's saved messages then replace the ones kept.
            let preload = super::super::state::Preload::Off;
            view.conversation_answered(
                preload,
                &[
                    json!({"role": "user", "content": "one"}),
                    json!({"role": "assistant", "content": [{"type": "text", "text": "saved"}]}),
                ],
            );
            assert_eq!(users(&view.transcript.items), ["one"]);
            assert!(matches!(
                &view.transcript.items[1],
                Item::Assistant { blocks, .. }
                    if blocks == &[gentle_core::transcript::Block::Text("saved".into())]
            ));
        });
    }

    /// `/fork` (the other way into `branch_claude`) still starts the view
    /// over: the original reopens elsewhere.
    #[gpui::test]
    fn a_fork_still_clears_the_conversation_shown(cx: &mut gpui::TestAppContext) {
        let (view, cx) = claude_tab(cx);
        view.update_in(cx, |view, window, cx| {
            view.branch_claude("s1".into(), Some("a1".into()), window, cx);
            assert!(view.transcript.items.is_empty());
        });
    }

    /// A rewind the tab moved on from stops: it releases the tab only on
    /// the backend it began on, and the choice under a message goes with
    /// the conversation it was for.
    #[gpui::test]
    fn a_rewind_stops_once_the_tab_moved_on(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| cx.set_global(super::super::InertTestBackend(starts)));
        let (view, cx) = cx.add_window_view(|window, cx| {
            super::SessionView::new(std::env::temp_dir(), None, window, cx, false)
        });
        view.update_in(cx, |view, window, cx| {
            let mark = view.rewind_mark();
            view.fork_pending = true;
            view.conversation += 1;
            assert!(view.rewind_mark() != mark);
            view.rewind_interrupted(&mark, cx);
            assert!(!view.fork_pending, "same backend: released");

            let mark = view.rewind_mark();
            view.start(window, cx);
            assert!(view.rewind_mark() != mark, "a restart moves the tab on");
            view.fork_pending = true; // a fork begun after the restart
            view.rewind_interrupted(&mark, cx);
            assert!(view.fork_pending, "not this rewind's to release");

            view.rewind_ask = Some(0);
            view.reset_conversation();
            assert_eq!(view.rewind_ask, None);
            view.rewind_ask = Some(0);
            view.backend.claude_session = None;
            view.start(window, cx);
            assert_eq!(view.rewind_ask, None, "a new conversation on a start");
        });
    }

    #[test]
    fn the_message_is_found_by_its_text_nearest_its_place() {
        let data = json!({"messages": [
            {"entryId": "u1", "text": "hi"},
            {"entryId": "u2", "text": "go on"},
            {"entryId": "u3", "text": "hi"},
        ]});
        assert_eq!(message_entry(&data, 2, 3, "hi").as_deref(), Some("u3"));
        assert_eq!(message_entry(&data, 0, 3, "hi").as_deref(), Some("u1"));
        assert_eq!(message_entry(&data, 1, 3, "go on").as_deref(), Some("u2"));
        assert_eq!(
            message_entry(&data, 1, 3, "expanded skill").as_deref(),
            Some("u2")
        );
        assert_eq!(message_entry(&data, 1, 4, "expanded skill"), None);
        assert_eq!(message_entry(&json!({}), 0, 0, "hi"), None);
    }

    #[test]
    fn a_fork_answer_names_the_conversation_entry_and_text() {
        let found = target(&json!({"cancelled": false, "text": "go on",
            "claude": {"session": "s1", "at": "a1", "entryId": "u2"}}))
        .unwrap();
        assert_eq!(
            (
                found.session.as_str(),
                found.at.as_deref(),
                found.entry.as_str(),
                found.text.as_str()
            ),
            ("s1", Some("a1"), "u2", "go on")
        );
        assert!(target(&json!({"cancelled": false, "text": "hi"})).is_none());
    }
}
