//! The first question setup asks: which agent new tabs run, Gentle Shell or
//! Claude Code. Nothing is picked for the user; until they choose, Continue
//! waits. `POLYMATE_ENGINE` answers it instead, and then it isn't asked.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Mode, OnboardingView};
use crate::features::setup::{self, Check};
use crate::shared::language;
use crate::shared::ui;

/// The choices, in the order shown: (engine, id, title, line, icon).
const CHOICES: [(pi_rpc::Engine, &str, &str, &str, IconName); 2] = [
    (
        pi_rpc::Engine::Gentle,
        "onboarding-engine-gentle",
        "onboarding.engine.gentle",
        "onboarding.engine.gentle_line",
        IconName::SquareTerminal,
    ),
    (
        pi_rpc::Engine::Claude,
        "onboarding-engine-claude",
        "onboarding.engine.claude",
        "onboarding.engine.claude_line",
        IconName::Bot,
    ),
];

impl OnboardingView {
    /// No engine is chosen for new tabs yet, and the environment names none.
    pub fn needs_engine(&self) -> bool {
        !pi_rpc::Engine::settled()
    }

    /// Choose and save the engine new tabs start on. What each check takes
    /// follows at once, without looking at the machine again.
    pub fn choose_engine(&mut self, engine: pi_rpc::Engine, cx: &mut Context<Self>) {
        crate::shared::engine_choice::choose(engine);
        let local = crate::features::backend::saved() == gentle_core::backend::Backend::Local;
        if let (true, Some(checks)) = (local, self.checks.as_mut()) {
            apply_engine(checks, engine);
        }
        cx.notify();
    }

    /// The question, or `None` when the environment answers it.
    pub(super) fn render_engine_choice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if std::env::var_os(pi_rpc::claude::ENGINE_ENV).is_some() {
            return None;
        }
        let chosen = pi_rpc::Engine::chosen();
        let busy = self.busy();
        let options = CHOICES.map(|(engine, id, title, line, icon)| {
            let selected = chosen == Some(engine);
            v_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .p_3()
                .gap_1()
                .rounded_lg()
                .border_1()
                .border_color(if selected { ui::accent() } else { ui::border() })
                .when(selected, |d| d.bg(ui::accent().opacity(0.08)))
                .when(!selected && !busy, |d| {
                    d.cursor_pointer().hover(|s| s.bg(ui::surface_hover()))
                })
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| this.choose_engine(engine, cx)))
                })
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Icon::new(icon).small().text_color(if selected {
                            ui::accent()
                        } else {
                            ui::muted()
                        }))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(language::text(cx, title)),
                        )
                        .child(div().flex_1())
                        .when(selected, |d| {
                            d.child(Icon::new(IconName::Check).small().text_color(ui::accent()))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, line)),
                )
        });
        Some(
            v_flex()
                .w_full()
                .gap_2()
                .when(self.mode == Mode::Screen, |d| d.px_6().pb_5())
                .when(self.mode != Mode::Screen, |d| d.pb_5())
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .child(language::text(cx, "onboarding.engine.title")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "onboarding.engine.line")),
                )
                .child(h_flex().w_full().gap_2().children(options))
                .into_any_element(),
        )
    }
}

/// What each of `checks` takes with new tabs on `engine`.
fn apply_engine(checks: &mut [Check], engine: pi_rpc::Engine) {
    for check in checks {
        check.need = setup::need_on(check.id, engine);
    }
}

#[cfg(test)]
mod tests {
    use super::apply_engine;
    use crate::features::onboarding::checks::required_ok;
    use crate::features::setup::{Check, CheckId, Fix, Need, Status};

    fn check(id: CheckId, status: Status, fix: Fix) -> Check {
        Check {
            id,
            title: "",
            summary: "",
            need: Need::Recommended,
            status,
            fix,
        }
    }

    /// Choosing Claude Code makes its sign-in hold Continue; choosing
    /// Gentle Shell back lets a signed-out Claude Code wait again.
    #[test]
    fn the_chosen_engine_decides_what_setup_requires() {
        let mut checks = vec![
            check(CheckId::Claude, Status::Ok("2.1".into()), Fix::None),
            check(
                CheckId::ClaudeLogin,
                Status::Missing("signed out".into()),
                Fix::Terminal("claude auth login".into()),
            ),
            check(CheckId::Node, Status::Ok("24".into()), Fix::None),
        ];
        apply_engine(&mut checks, pi_rpc::Engine::Claude);
        assert_eq!(checks[1].need, Need::Required);
        assert_eq!(checks[2].need, Need::Recommended);
        assert!(!required_ok(&checks), "Claude Code tabs need the account");

        apply_engine(&mut checks, pi_rpc::Engine::Gentle);
        assert_eq!(checks[1].need, Need::Recommended);
        assert_eq!(checks[2].need, Need::Required);
        assert!(required_ok(&checks));
    }
}
