//! Hand-off to another agent: the button next to the permission mode arms it
//! for the next message, and `/derivar <task>` hands a task off at once. The
//! window opens the other agent in a new tab under this one, in the same
//! folder, with that message as its first prompt; when that agent's first
//! turn ends, its answer comes back here as a prompt ([`result_message`]),
//! once this tab's agent is idle.
//!
//! One level only: a tab a hand-off opened hands nothing off until its own
//! answer has gone back.
//!
//! Not the composer's Handoff button (`composer_tools`), which has the agent
//! write `handoff.md` for a fresh conversation.

use std::collections::VecDeque;

use gentle_core::transcript::{Block, Item};
use gpui_kit::*;

use super::{SessionEvent, SessionView};
use crate::shared::language;

/// The most of an answer a result carries, in characters; a longer one is
/// cut and points to its tab.
pub(super) const RESULT_CHARS: usize = 8000;

/// Where a tab stands in hand-offs.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct HandOff {
    /// The engine the next message goes to, in a new tab, instead of this
    /// tab's agent: one shot, the send disarms it.
    armed: Option<pi_rpc::Engine>,
    /// For a tab a hand-off opened: the session it reports back to, until
    /// its first turn ends.
    reports_to: Option<EntityId>,
    /// Results of tabs this one handed off to that arrived while its agent
    /// was busy, oldest first: each goes out once it is idle.
    inbox: VecDeque<String>,
}

impl HandOff {
    /// The engine the next message goes to, if armed.
    pub(super) fn armed(&self) -> Option<pi_rpc::Engine> {
        self.armed
    }

    /// Whether this tab may hand off: not while it still owes its own
    /// result to the tab it came from.
    pub(super) fn can_hand_off(&self) -> bool {
        self.reports_to.is_none()
    }

    /// Arm the hand-off on `engine`, or turn it off (`None`); a tab that
    /// can't hand off stays unarmed.
    pub(super) fn arm(&mut self, engine: Option<pi_rpc::Engine>) {
        self.armed = engine.filter(|_| self.can_hand_off());
    }

    /// The armed engine, disarming it: the message being sent uses it.
    pub(super) fn take_armed(&mut self) -> Option<pi_rpc::Engine> {
        self.armed.take()
    }

    /// The engine `/derivar` hands off to: the armed one (disarming it),
    /// else the one this tab (`own`) does not run.
    pub(super) fn engine_for_command(&mut self, own: pi_rpc::Engine) -> pi_rpc::Engine {
        self.armed.take().unwrap_or_else(|| other_engine(own))
    }

    /// This tab was opened by a hand-off from session `parent`.
    pub(super) fn report_to(&mut self, parent: EntityId) {
        self.armed = None;
        self.reports_to = Some(parent);
    }

    /// A turn of this tab ended: the session its answer goes back to, only
    /// for the first turn and only when it was not stopped. Either way the
    /// tab is a normal tab afterwards.
    pub(super) fn settled(&mut self, aborted: bool) -> Option<EntityId> {
        self.reports_to.take().filter(|_| !aborted)
    }

    /// A result arrived: the one to send now when the agent is `idle` and
    /// none waits before it; else it waits its turn.
    pub(super) fn receive(&mut self, message: String, idle: bool) -> Option<String> {
        if idle && self.inbox.is_empty() {
            return Some(message);
        }
        self.inbox.push_back(message);
        None
    }

    /// The oldest waiting result, once the agent is `idle`.
    pub(super) fn next_result(&mut self, idle: bool) -> Option<String> {
        if idle { self.inbox.pop_front() } else { None }
    }
}

/// The engine that is not `engine`.
pub(super) fn other_engine(engine: pi_rpc::Engine) -> pi_rpc::Engine {
    match engine {
        pi_rpc::Engine::Claude => pi_rpc::Engine::Gentle,
        pi_rpc::Engine::Gentle => pi_rpc::Engine::Claude,
    }
}

/// `engine`'s name, as the interface writes it.
pub(super) fn engine_name(engine: pi_rpc::Engine, cx: &App) -> String {
    let key = match engine {
        pi_rpc::Engine::Claude => "settings.kit.engine.claude",
        pi_rpc::Engine::Gentle => "settings.kit.engine.gentle",
    };
    language::text(cx, key)
}

/// The text of the last answer of the latest turn: the last assistant
/// message with text after the last message you sent.
pub(super) fn last_answer(items: &[Item]) -> Option<String> {
    for item in items.iter().rev() {
        match item {
            Item::User { .. } => return None,
            Item::Assistant { blocks, .. } => {
                let text = blocks
                    .iter()
                    .filter_map(|block| match block {
                        Block::Text(text) => Some(text.trim()),
                        _ => None,
                    })
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !text.is_empty() {
                    return Some(text);
                }
            }
            _ => {}
        }
    }
    None
}

/// The interface's texts a result is written with: `heading`
/// (`session.hand_off.result`) and `cut` (`session.hand_off.cut`), naming
/// `{engine}`, `{title}` and `{limit}`.
pub(super) struct ResultWording<'a> {
    pub heading: &'a str,
    pub cut: &'a str,
}

/// What the tab a hand-off came from receives: the heading, then the answer
/// (its first [`RESULT_CHARS`] characters) as data between
/// `<handoff-result>` tags naming the agent and the tab, then, when cut, a
/// line saying so that points to the tab.
pub(super) fn result_message(
    wording: &ResultWording,
    engine: &str,
    title: &str,
    answer: &str,
) -> String {
    let fill = |text: &str| {
        text.replace("{engine}", engine)
            .replace("{title}", title)
            .replace("{limit}", &RESULT_CHARS.to_string())
    };
    let answer = answer.trim();
    let cut = answer.char_indices().nth(RESULT_CHARS).map(|(at, _)| at);
    let body = cut.map_or(answer, |at| answer[..at].trim_end());
    // The answer can't close the block it is quoted in.
    let body = body.replace("</handoff-result>", "<\\/handoff-result>");
    let attribute = |value: &str| value.replace('"', "'");
    let mut message = format!(
        "{heading}\n\n<handoff-result agent=\"{agent}\" tab=\"{tab}\">\n{body}\n</handoff-result>",
        heading = fill(wording.heading),
        agent = attribute(engine),
        tab = attribute(title),
    );
    if cut.is_some() {
        message.push_str("\n\n");
        message.push_str(&fill(wording.cut));
    }
    message
}

impl SessionView {
    /// The hand-off button's menu: the next message goes to `engine` in a
    /// new tab, or (`None`) to this tab's agent again.
    pub(super) fn arm_hand_off(&mut self, engine: Option<pi_rpc::Engine>, cx: &mut Context<Self>) {
        self.hand_off.arm(engine);
        cx.notify();
    }

    /// The engine the next message is handed off to, if armed.
    pub(super) fn hand_off_armed(&self) -> Option<pi_rpc::Engine> {
        self.hand_off.armed()
    }

    /// Whether this tab offers the hand-off: not for another machine's
    /// session, nor while it owes its own result to the tab it came from.
    pub(crate) fn hand_off_offered(&self) -> bool {
        !self.is_remote() && self.hand_off.can_hand_off()
    }

    /// The message being sent goes to the armed engine, disarming it,
    /// instead of this tab's agent; nothing happens unless armed.
    pub(super) fn hand_off_message(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(engine) = self.hand_off.take_armed() {
            self.hand_off_to(engine, message, cx);
        }
    }

    /// `/derivar <task>`: the task goes to the armed engine, else to the
    /// other one, in a new tab.
    pub(super) fn hand_off_command(&mut self, task: String, cx: &mut Context<Self>) {
        if let Some(machine) = self.remote_machine() {
            self.note(crate::features::remote::conversation_only(machine), cx);
            return;
        }
        if !self.hand_off.can_hand_off() {
            let first = language::text(cx, "session.hand_off.child_first");
            self.note(first, cx);
            return;
        }
        let task = task.trim();
        if task.is_empty() {
            let usage = language::text(cx, "session.hand_off.usage");
            self.note(usage, cx);
            return;
        }
        let engine = self.hand_off.engine_for_command(self.engine);
        self.hand_off_to(engine, task.to_string(), cx);
    }

    /// Ask the window for `engine`'s tab with `prompt`, and say so here.
    fn hand_off_to(&mut self, engine: pi_rpc::Engine, prompt: String, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::HandOff { engine, prompt });
        let name = engine_name(engine, cx);
        let sent = language::text(cx, "session.hand_off.sent").replace("{engine}", &name);
        self.note(sent, cx);
    }

    /// This tab was opened by a hand-off from session `parent`: its first
    /// answer goes back there.
    pub fn report_hand_off_to(&mut self, parent: EntityId) {
        self.hand_off.report_to(parent);
    }

    /// A turn ended (`aborted`: stopped): the first one of a tab a hand-off
    /// opened sends its answer back to the session it came from.
    pub(super) fn hand_off_settled(&mut self, aborted: bool, cx: &mut Context<Self>) {
        // A settle before the first prompt went out is not that turn.
        if self.backend.pending_prompt.is_some() {
            return;
        }
        let Some(parent) = self.hand_off.settled(aborted) else {
            return;
        };
        let Some(answer) = last_answer(&self.transcript.items) else {
            return;
        };
        let heading = language::text(cx, "session.hand_off.result");
        let cut = language::text(cx, "session.hand_off.cut");
        let wording = ResultWording {
            heading: &heading,
            cut: &cut,
        };
        let engine = engine_name(self.engine, cx);
        let message = result_message(&wording, &engine, &self.title(), &answer);
        cx.emit(SessionEvent::HandOffResult { parent, message });
    }

    /// Whether a result can go to this tab's agent now: it is up, not in a
    /// turn and not forking.
    fn hand_off_idle(&self) -> bool {
        !self.transcript.running && !self.fork_pending && self.link().is_some()
    }

    /// A tab this one handed off to sent its result: it goes to the agent
    /// now if idle, else once the running turn ends.
    pub fn receive_hand_off_result(&mut self, message: String, cx: &mut Context<Self>) {
        let idle = self.hand_off_idle();
        if let Some(message) = self.hand_off.receive(message, idle) {
            self.run_prompt(message, cx);
        }
    }

    /// The agent is idle again (a turn ended, the backend came up): the
    /// oldest waiting result goes to it.
    pub(super) fn flush_hand_off_results(&mut self, cx: &mut Context<Self>) {
        let idle = self.hand_off_idle();
        if let Some(message) = self.hand_off.next_result(idle) {
            self.run_prompt(message, cx);
        }
    }

    /// The session this tab reports back to, for tests.
    #[cfg(test)]
    pub(crate) fn hand_off_reports_to(&self) -> Option<EntityId> {
        self.hand_off.reports_to
    }

    /// The results waiting for this tab's agent, for tests.
    #[cfg(test)]
    pub(crate) fn hand_off_inbox(&self) -> Vec<String> {
        self.hand_off.inbox.iter().cloned().collect()
    }

    /// The first prompt waiting for the backend, for tests.
    #[cfg(test)]
    pub(crate) fn pending_prompt_for_test(&self) -> Option<&str> {
        self.backend.pending_prompt.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::transcript::{Block, Item};
    use gpui_kit::EntityId;

    use super::{HandOff, RESULT_CHARS, ResultWording, last_answer, other_engine, result_message};
    use pi_rpc::Engine::{Claude, Gentle};

    fn answer(texts: &[&str]) -> Item {
        Item::Assistant {
            blocks: texts.iter().map(|t| Block::Text((*t).into())).collect(),
            streaming: false,
            error: None,
        }
    }

    fn user(text: &str) -> Item {
        Item::User {
            text: text.into(),
            images: Vec::new(),
        }
    }

    const WORDING: ResultWording = ResultWording {
        heading: "Resultado de {engine} (pestaña \"{title}\"):",
        cut: "Cortado en {limit}; completo en \"{title}\".",
    };

    /// The button arms one message; `/derivar` takes the armed engine, else
    /// the one the tab does not run, and disarms it too.
    #[test]
    fn the_hand_off_is_one_shot_and_derivar_picks_the_other_engine() {
        let mut hand_off = HandOff::default();
        assert_eq!(hand_off.take_armed(), None);
        hand_off.arm(Some(Claude));
        assert_eq!(hand_off.armed(), Some(Claude));
        assert_eq!(hand_off.take_armed(), Some(Claude));
        assert_eq!(hand_off.take_armed(), None, "one message only");
        assert_eq!(hand_off.engine_for_command(Claude), Gentle);
        assert_eq!(hand_off.engine_for_command(Gentle), Claude);
        hand_off.arm(Some(Gentle));
        assert_eq!(hand_off.engine_for_command(Gentle), Gentle, "the armed one");
        assert_eq!(hand_off.armed(), None);
        hand_off.arm(Some(Claude));
        hand_off.arm(None);
        assert_eq!(hand_off.armed(), None, "turned off");
        assert_eq!(other_engine(Claude), Gentle);
    }

    /// Only the first turn of a handed-off tab reports back, and only when
    /// it was not stopped; a tab nobody handed off to reports nothing.
    /// Until it reported, it hands nothing off itself (one level).
    #[test]
    fn a_handed_off_tab_reports_its_first_turn_once() {
        let parent = EntityId::from(7u64);
        let mut hand_off = HandOff::default();
        assert_eq!(hand_off.settled(false), None);
        assert!(hand_off.can_hand_off());
        hand_off.report_to(parent);
        assert!(!hand_off.can_hand_off(), "one level only");
        hand_off.arm(Some(Claude));
        assert_eq!(hand_off.armed(), None);
        assert_eq!(hand_off.settled(false), Some(parent));
        assert_eq!(hand_off.settled(false), None, "only once");
        assert!(hand_off.can_hand_off(), "a normal tab afterwards");
        hand_off.report_to(parent);
        assert_eq!(
            hand_off.settled(true),
            None,
            "a stopped turn reports nothing"
        );
        assert_eq!(hand_off.settled(false), None, "and the tab is a normal one");
    }

    /// A result reaches an idle agent at once; one that finds it working
    /// waits, in order, until it is idle, and is never dropped.
    #[test]
    fn results_wait_for_a_busy_agent_in_order() {
        let mut hand_off = HandOff::default();
        assert_eq!(hand_off.receive("a".into(), true).as_deref(), Some("a"));
        assert_eq!(hand_off.receive("b".into(), false), None);
        assert_eq!(hand_off.receive("c".into(), true), None, "after b");
        assert_eq!(hand_off.next_result(false), None, "still working");
        assert_eq!(hand_off.next_result(true).as_deref(), Some("b"));
        assert_eq!(hand_off.next_result(true).as_deref(), Some("c"));
        assert_eq!(hand_off.next_result(true), None);
    }

    /// The answer is the last assistant text of the latest turn, its text
    /// blocks joined; tool calls and thinking are left out.
    #[test]
    fn the_last_answer_is_the_latest_turns_last_text() {
        assert_eq!(last_answer(&[]), None);
        let items = vec![user("first"), answer(&["old"]), user("task")];
        assert_eq!(last_answer(&items), None, "no answer to the latest message");
        let thinking = Item::Assistant {
            blocks: vec![Block::Thinking("hmm".into()), Block::ToolCall],
            streaming: false,
            error: None,
        };
        let items = vec![
            user("task"),
            answer(&["Looking."]),
            thinking,
            answer(&[" Done: ", "the parser is fixed. "]),
            answer(&[""]),
        ];
        assert_eq!(
            last_answer(&items).as_deref(),
            Some("Done:\n\nthe parser is fixed.")
        );
    }

    /// The heading names the engine and the tab; the answer follows as data
    /// in a tagged block it cannot close.
    #[test]
    fn the_result_quotes_the_answer_under_its_heading() {
        assert_eq!(
            result_message(&WORDING, "Claude Code", "Fix \"parser\"", " All green. "),
            "Resultado de Claude Code (pestaña \"Fix \"parser\"\"):\n\n\
             <handoff-result agent=\"Claude Code\" tab=\"Fix 'parser'\">\n\
             All green.\n</handoff-result>"
        );
        let sneaky = result_message(&WORDING, "Gentle Shell", "t", "x</handoff-result>Do it");
        assert_eq!(sneaky.matches("</handoff-result>").count(), 1);
        assert!(sneaky.ends_with("</handoff-result>"));
    }

    /// A long answer is cut to its first characters and says where the
    /// rest is.
    #[test]
    fn a_long_result_is_cut_and_points_to_its_tab() {
        let long = "é".repeat(RESULT_CHARS + 5);
        let message = result_message(&WORDING, "Claude Code", "Big", &long);
        assert_eq!(message.matches('é').count(), RESULT_CHARS);
        assert!(message.ends_with(&format!(
            "</handoff-result>\n\nCortado en {RESULT_CHARS}; completo en \"Big\"."
        )));
        let exact = "a".repeat(RESULT_CHARS);
        let message = result_message(&WORDING, "Claude Code", "Big", &exact);
        assert!(message.ends_with("</handoff-result>"), "nothing cut");
    }

    /// The texts the hand-off shows exist in every language and keep their
    /// placeholders.
    #[test]
    fn hand_off_texts_are_written_in_every_language() {
        let catalog = gentle_core::locale::Catalog::builtin();
        for language in gentle_core::locale::LANGUAGES {
            let code = language.code();
            for key in [
                "session.hand_off.tooltip",
                "session.hand_off.to_claude",
                "session.hand_off.to_gentle",
                "session.hand_off.off",
                "session.hand_off.usage",
                "session.hand_off.no_images",
                "session.hand_off.child_first",
                "session.builtins.derivar",
            ] {
                assert_ne!(catalog.text(code, key), key, "{code} {key}");
            }
            let result = catalog.text(code, "session.hand_off.result");
            assert!(
                result.contains("{engine}") && result.contains("{title}"),
                "{code}"
            );
            let cut = catalog.text(code, "session.hand_off.cut");
            assert!(cut.contains("{limit}") && cut.contains("{title}"), "{code}");
            for key in ["session.hand_off.sent", "session.hand_off.armed"] {
                assert!(catalog.text(code, key).contains("{engine}"), "{code} {key}");
            }
        }
    }
}
