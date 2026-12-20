//! Polydrive's screen: its log, what it is doing now, its switches, and a
//! field to type instead of talking. Closing it leaves Polydrive listening:
//! the floating bar and the title bar still say so.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{bar, log};
use crate::features::poly::{Engine, engine_name};
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;

pub enum PolydriveEvent {
    Close,
}

pub struct PolydriveView {
    engine: Engine,
    input: Entity<TextareaState>,
    scroll: ScrollHandle,
    /// How many log lines were drawn, to follow new ones.
    drawn: usize,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PolydriveEvent> for PolydriveView {}

impl Focusable for PolydriveView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl PolydriveView {
    pub fn new(engine: Engine, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .submit_on_enter(true)
                .placeholder(language::text(cx, "polydrive.placeholder"))
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.submit(window, cx);
                }
            });
        Self {
            engine,
            input,
            scroll: ScrollHandle::new(),
            drawn: 0,
            _subscriptions: vec![subscription],
        }
    }

    /// Typed text counts as said; with the microphone off it starts first.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value(String::new(), window, cx));
        if !super::on(cx) {
            super::start_from_screen(self.engine.clone(), cx);
        }
        super::typed(&text, cx);
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if super::on(cx) {
            super::stop(cx);
        } else {
            super::start_from_screen(self.engine.clone(), cx);
        }
        cx.notify();
    }
}

/// A switch with its label and what it means.
fn setting(
    id: &'static str,
    label: String,
    hint: String,
    on: bool,
    change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Div {
    h_flex()
        .gap_3()
        .items_start()
        .child(
            Switch::new(id)
                .checked(on)
                .color(ui::accent())
                .on_click(change),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().text_color(ui::fg()).child(label))
                .child(div().text_xs().text_color(ui::muted()).child(hint)),
        )
}

impl Render for PolydriveView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let listening = super::on(cx);
        let name = engine_name(&self.engine);
        let lines = log::all(cx);
        if lines.len() != self.drawn {
            self.drawn = lines.len();
            self.scroll.scroll_to_bottom();
        }
        let key = super::talk_key(cx);
        let intro = [
            language::text(cx, "polydrive.intro").replace("{}", name),
            match key {
                Some(key) => language::text(cx, "polydrive.anywhere_key").replace("{}", key),
                None => language::text(cx, "polydrive.anywhere"),
            },
        ];
        let rows: Vec<AnyElement> = if lines.is_empty() {
            intro
                .into_iter()
                .map(|text| {
                    div()
                        .text_sm()
                        .text_color(ui::muted())
                        .child(text)
                        .into_any_element()
                })
                .collect()
        } else {
            lines.into_iter().map(bar::line).collect()
        };
        let settings = super::settings_rows(cx)
            .into_iter()
            .map(|(id, label, hint, on, change)| setting(id, label, hint, on, change));
        let (backdrop, panel) = ui::workspace_screen(Some(760.));
        backdrop.occlude().child(ui::pop_in(
            "polydrive-screen",
            panel
                .w_full()
                .max_w(rems(760. / 16.))
                .child(
                    ui::screen_header()
                        .child(Icon::new(IconName::Mic).small().text_color(ui::accent()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(language::text(cx, "polydrive.title")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(
                                    language::text(cx, "polydrive.subtitle").replace("{}", name),
                                ),
                        )
                        .child(
                            ActionButton::new("polydrive-clear")
                                .debug_selector(|| "polydrive-clear".into())
                                .ghost()
                                .xsmall()
                                .tooltip(language::text(cx, "polydrive.clear"))
                                .icon(Icon::new(IconName::Delete))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    log::clear(cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            ActionButton::new("polydrive-close")
                                .debug_selector(|| "polydrive-close".into())
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(PolydriveEvent::Close)),
                                ),
                        ),
                )
                .child(
                    v_flex()
                        .flex_none()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(ui::border())
                        .children(settings),
                )
                .child(
                    v_flex()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(
                            v_flex()
                                .id("polydrive-log")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .px_4()
                                .py_3()
                                .gap_2()
                                .children(rows),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
                .when(listening, |panel| {
                    panel.child(
                        bar::status(cx)
                            .flex_none()
                            .px_4()
                            .py_2()
                            .border_t_1()
                            .border_color(ui::border()),
                    )
                })
                .child(
                    h_flex()
                        .flex_none()
                        .items_end()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .border_t_1()
                        .border_color(ui::border())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .bg(ui::well())
                                .border_1()
                                .border_color(ui::border())
                                .child(Textarea::new(&self.input).appearance(false).small()),
                        )
                        .child(
                            ActionButton::new("polydrive-mic")
                                .debug_selector(|| "polydrive-mic".into())
                                .small()
                                .tooltip(if listening {
                                    language::text(cx, "polydrive.stop_hint")
                                } else {
                                    language::text(cx, "polydrive.start")
                                })
                                .icon(if listening {
                                    Icon::new(IconName::Square).text_color(ui::danger())
                                } else {
                                    Icon::new(IconName::Mic)
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                        )
                        .child(
                            ActionButton::new("polydrive-send")
                                .debug_selector(|| "polydrive-send".into())
                                .small()
                                .icon(Icon::new(IconName::ArrowUp))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .px_4()
                        .pb_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "polydrive.cost").replace("{}", name)),
                ),
        ))
    }
}
