//! "Powered by Gentle Shell", with an info mark whose tooltip says why the
//! app runs it: one line under the first-run and welcome headings.

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::*;

use crate::shared::{language, ui};

/// The line, `id` unique in its window.
pub(crate) fn powered_by_gentle(id: &'static str, cx: &App) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_1()
        .items_center()
        .text_xs()
        .text_color(ui::muted())
        .child(language::text(cx, "onboarding.powered_by"))
        .child(Icon::new(IconName::Info).xsmall().text_color(ui::muted()))
        .tooltip(|window: &mut Window, cx: &mut App| {
            Tooltip::new(language::text(cx, "onboarding.powered_by_tip")).build(window, cx)
        })
}
