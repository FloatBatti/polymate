//! The hand-off by the agent section (on the Agent UI page): whether agent
//! tabs get the hand-off tool, with what it costs, and the user's rule for
//! when (`session::agent_hand_off`).

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section_described, setting, stacked, switch};
use crate::{
    features::session::agent_hand_off::{self, DEFAULT_WHEN_KEY, Setting},
    shared::{language, ui},
};

/// The rule's field: blank, the default (its placeholder) applies.
pub(super) struct HandOffWhen {
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl HandOffWhen {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let saved = agent_hand_off::setting(cx).when.unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, DEFAULT_WHEN_KEY))
                .default_value(saved)
        });
        let subscription = cx.subscribe(&input, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().trim().to_string();
                let when = (!text.is_empty()).then_some(text);
                let current = agent_hand_off::setting(cx);
                if current.when != when {
                    agent_hand_off::set(Setting { when, ..current }, cx);
                }
            }
        });
        Self {
            input,
            _subscription: subscription,
        }
    }

    /// Read the default again after a language change.
    pub(super) fn refresh_placeholder(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let default = language::text(cx, DEFAULT_WHEN_KEY);
        self.input
            .update(cx, |state, cx| state.set_placeholder(default, window, cx));
    }
}

impl SettingsView {
    pub(super) fn hand_off_section(&self, cx: &mut Context<Self>) -> Div {
        let current = agent_hand_off::setting(cx);
        section_described(
            IconName::Route,
            language::text(cx, "settings.agents.hand_off.section"),
            language::text(cx, "settings.agents.hand_off.saved"),
        )
        .child(setting(
            language::text(cx, "settings.agents.hand_off.enabled"),
            Some(
                language::text(cx, "settings.agents.hand_off.enabled_hint")
                    .replace(
                        "{}",
                        &crate::features::session::agent_hand_off::MAX_PENDING.to_string(),
                    )
                    .into(),
            ),
            switch(
                "agent-hand-off",
                current.enabled,
                cx.listener(|_, on: &bool, _, cx| {
                    let current = agent_hand_off::setting(cx);
                    agent_hand_off::set(
                        Setting {
                            enabled: *on,
                            ..current
                        },
                        cx,
                    );
                    cx.notify();
                }),
            ),
        ))
        .child(note(
            Tone::Warning,
            language::text(cx, "settings.agents.hand_off.warning"),
        ))
        .child(stacked(
            language::text(cx, "settings.agents.hand_off.when"),
            Some(language::text(cx, "settings.agents.hand_off.when_hint").into()),
            ui::field().child(
                Input::new(&self.hand_off_when.input)
                    .appearance(false)
                    .small(),
            ),
        ))
    }
}
