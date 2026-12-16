//! The permission mode chip and its picker.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;
use gentle_core::gentle_state::PermissionMode;

impl SessionView {
    pub(crate) fn open_permission_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_model_picker(false, window, cx);
        self.live.effort_picker = false;
        self.live.review_picker = false;
        self.usage.context_details_open = false;
        self.usage.session_details_expanded = false;
        self.live.permission_picker = true;
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// The hand-off button (`session::hand_off`): its menu sends the next
    /// message to Claude Code or Gentle Shell in a new tab under this one,
    /// or back to this tab's agent. Armed, it takes the accent.
    pub(super) fn render_hand_off_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let armed = self.hand_off_armed();
        let tooltip = match armed {
            Some(engine) => {
                let name = crate::features::session::hand_off::engine_name(engine, cx);
                language::text(cx, "session.hand_off.armed").replace("{engine}", &name)
            }
            None => language::text(cx, "session.hand_off.tooltip"),
        };
        let weak = cx.entity().downgrade();
        ActionButton::new("hand-off-picker")
            .debug_selector(|| "hand-off-picker".into())
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Route))
            .text_color(if armed.is_some() {
                ui::accent()
            } else {
                ui::faint()
            })
            .tooltip(tooltip)
            .dropdown_menu(move |menu, _, cx| {
                let choice = |key: &'static str, engine: Option<pi_rpc::Engine>| {
                    let weak = weak.clone();
                    PopupMenuItem::new(language::text(cx, key))
                        .checked(armed == engine)
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.arm_hand_off(engine, cx));
                        })
                };
                menu.item(choice(
                    "session.hand_off.to_claude",
                    Some(pi_rpc::Engine::Claude),
                ))
                .item(choice(
                    "session.hand_off.to_gentle",
                    Some(pi_rpc::Engine::Gentle),
                ))
                .separator()
                .item(choice("session.hand_off.off", None))
            })
    }

    pub(super) fn render_mode_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // The chip is this session's mode. Picking one switches it now over
        // Desktop RPC; on a Shell without it the backend restarts on the same
        // conversation, mid-turn once the turn ends, and the chip shows both
        // until then.
        let current = self.mode;
        let default = self.default_mode.or(current);
        // Claude Code tabs offer Claude Code's own modes, by its names.
        let claude = self.claude();
        let modes = PermissionMode::modes(claude);
        let pending = default.filter(|d| current.is_some_and(|c| c != *d));
        let (icon, color) = mode_style(current);
        let weak = cx.entity().downgrade();
        let permissions = language::text(cx, "session.permissions.title");
        let label = match (current, pending) {
            (Some(live), Some(next)) => format!(
                "{} → {}",
                language::text(cx, live.label_key_for(claude)),
                language::text(cx, next.label_key_for(claude))
            ),
            (Some(live), None) => language::text(cx, live.label_key_for(claude)),
            (None, _) => permissions.clone(),
        };
        let tooltip = match (current, pending) {
            (Some(_), Some(next)) => {
                let switches = language::text(cx, "session.permissions.switch_soon");
                let when = language::text(cx, "session.permissions.switch_when");
                let next_name = language::text(cx, next.label_key_for(claude));
                format!("{label} · {switches} {next_name} {when}")
            }
            _ => {
                let mode = language::text(cx, "session.permissions.tooltip");
                format!("{mode} {label}")
            }
        };
        // Every mode is its icon alone, in its color: Normal quiet, the
        // riskier ones in their warning tones; the name is in the tooltip.
        let trigger = Button::new("mode-picker")
            .ghost()
            .xsmall()
            .rounded(px(999.))
            .icon(Icon::new(icon))
            .text_color(if current == Some(PermissionMode::Normal) {
                ui::faint()
            } else {
                color
            })
            .tooltip(tooltip);
        let toggle = weak.clone();
        Popover::new("mode-popover")
            .anchor(Anchor::BottomRight)
            .trigger(trigger)
            .open(self.live.permission_picker)
            .on_open_change(move |open, _, cx| {
                let _ = toggle.update(cx, |this, cx| {
                    this.live.permission_picker = *open;
                    if !*open {
                        this.live.escape_closed = Some(std::time::Instant::now());
                    }
                    cx.notify();
                });
            })
            .w(rems(340. / 16.))
            .appearance(false)
            .content(move |_, window, cx| {
                crate::features::genui::popover_over_pages(window, cx);
                // ↑/↓ from the mode in force, Enter picks it, as a click.
                let start = picker_start(modes, default);
                let keys = ui::PopoverKeys::new("mode-keys", start, window, cx);
                let cursor = keys.cursor(cx);
                let rows = modes.iter().copied().enumerate().map(|(i, mode)| {
                    let (icon, color) = mode_style(Some(mode));
                    let weak = weak.clone();
                    let is_current = default == Some(mode);
                    h_flex()
                        .id(("mode", i))
                        .relative()
                        .w_full()
                        .gap_3()
                        .px_2()
                        .py_2()
                        .rounded(rems(ui::ISLAND_ROW / 16.))
                        .cursor_pointer()
                        .on_hover(keys.hover(i))
                        .when(i == cursor, |this| this.bg(ui::surface_hover()))
                        .child(
                            div()
                                .size(rems(28. / 16.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_lg()
                                .bg(color.opacity(0.12))
                                .child(Icon::new(icon).small().text_color(color)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(rems(13. / 16.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ui::fg())
                                        .child(language::text(cx, mode.label_key_for(claude))),
                                )
                                .child(
                                    div()
                                        .text_size(rems(12. / 16.))
                                        .text_color(ui::muted())
                                        .child(language::text(
                                            cx,
                                            mode.description_key_for(claude),
                                        )),
                                ),
                        )
                        .when(is_current, |this| {
                            this.child(Icon::new(IconName::Check).small().text_color(ui::accent()))
                        })
                        .on_click(cx.listener(move |state: &mut PopoverState, _, window, cx| {
                            state.dismiss(window, cx);
                            let _ = weak.update(cx, |this, cx| this.choose_mode(mode, window, cx));
                        }))
                });
                let content = v_flex()
                    .w_full()
                    .p(rems(6. / 16.))
                    .font_family(cx.theme().font_family.clone())
                    .child(
                        div()
                            .px_2()
                            .pt_1p5()
                            .pb_1()
                            .child(ui::section_label(permissions.clone())),
                    )
                    .children(rows)
                    .child(
                        div()
                            .px_2()
                            .pt_1p5()
                            .pb_1()
                            .text_size(rems(11. / 16.))
                            .text_color(ui::faint())
                            .child(match pending {
                                Some(next) => {
                                    let switches =
                                        language::text(cx, "session.permissions.switch_soon_start");
                                    let when =
                                        language::text(cx, "session.permissions.switch_when");
                                    let next_name = language::text(cx, next.label_key_for(claude));
                                    format!("{switches} {next_name} {when}.")
                                }
                                // Claude Code's switch is this conversation's.
                                None if claude => {
                                    language::text(cx, "session.permissions.applies_now.claude")
                                }
                                None => language::text(cx, "session.permissions.applies_now"),
                            }),
                    );
                let pick = weak.clone();
                let content = keys.list(content, modes.len(), move |i, state, window, cx| {
                    state.dismiss(window, cx);
                    let mode = modes[i];
                    let _ = pick.update(cx, |this, cx| this.choose_mode(mode, window, cx));
                });
                ui::island(cx)
                    .w_full()
                    .child(ui::popover_in(
                        ElementId::Name("mode-popover-in".into()),
                        content,
                    ))
                    .into_any_element()
            })
    }
}

/// The row the picker opens on: the mode in force, else Manual (Normal),
/// so Enter on a picker opened before a mode is known asks no less.
fn picker_start(modes: &[PermissionMode], default: Option<PermissionMode>) -> usize {
    modes
        .iter()
        .position(|mode| default == Some(*mode))
        .or_else(|| {
            modes
                .iter()
                .position(|mode| *mode == PermissionMode::Normal)
        })
        .unwrap_or(0)
}

fn mode_style(mode: Option<PermissionMode>) -> (IconName, Hsla) {
    match mode {
        Some(PermissionMode::Normal) => (IconName::Shield, ui::muted()),
        Some(PermissionMode::Auto) => (IconName::Sparkles, ui::info()),
        Some(PermissionMode::Yolo) => (IconName::Zap, ui::warning()),
        Some(PermissionMode::Plan) => (IconName::ClipboardList, ui::info()),
        Some(PermissionMode::SuperYolo) => (IconName::Flame, ui::danger()),
        None => (IconName::Shield, ui::faint()),
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::gentle_state::PermissionMode;

    use super::picker_start;

    /// The picker opens on the mode in force; before Claude Code reports
    /// one, on Manual, never on a mode that asks less.
    #[test]
    fn the_picker_opens_on_the_mode_in_force_or_on_manual() {
        let claude = PermissionMode::modes(true);
        assert_eq!(claude[picker_start(claude, None)], PermissionMode::Normal);
        assert_eq!(
            claude[picker_start(claude, Some(PermissionMode::Plan))],
            PermissionMode::Plan
        );
        let gentle = PermissionMode::modes(false);
        assert_eq!(gentle[picker_start(gentle, None)], PermissionMode::Normal);
    }

    /// Every mode the Claude Code picker offers, and the note a typed
    /// `/gentle:` command gets, read as text in every language.
    #[test]
    fn claude_code_modes_and_notes_are_named_in_every_language() {
        let catalog = gentle_core::locale::Catalog::builtin();
        for language in gentle_core::locale::LANGUAGES {
            let mut keys = vec!["session.submit.gentle_only"];
            for mode in PermissionMode::modes(true) {
                keys.extend([mode.label_key_for(true), mode.description_key_for(true)]);
            }
            for key in keys {
                assert_ne!(catalog.text(language.code(), key), key, "{key}");
            }
        }
    }
}
