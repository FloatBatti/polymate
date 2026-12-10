//! Render: the list (each artifact a row: open on click, rename in place,
//! delete after asking in the row, export, send to an agent), or one
//! artifact at full size with its version picker over the page.

use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::genui::artifact::Meta;
use gentle_core::sessions::relative_time;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{ArtifactsEvent, ArtifactsView, step, versions_newest_first};
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;
use crate::shared::ui::ScrollArea as _;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn close_button(cx: &mut Context<ArtifactsView>) -> ActionButton {
    ActionButton::new("artifacts-close")
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::X))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(ArtifactsEvent::Close)))
}

fn title(text: impl Into<SharedString>) -> Div {
    div()
        .flex_shrink_0()
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::fg())
        .child(text.into())
}

impl ArtifactsView {
    /// "v3 · 3 versions · 2d ago".
    fn row_line(meta: &Meta, now: i64, cx: &App) -> String {
        let latest = meta.latest().map_or(0, |v| v.number);
        let count = meta.versions.len();
        let versions = language::text(
            cx,
            if count == 1 {
                "artifacts.row.versions.one"
            } else {
                "artifacts.row.versions.other"
            },
        );
        let updated = i64::try_from(meta.updated)
            .unwrap_or(i64::MAX / 1000)
            .saturating_mul(1000);
        let when = relative_time(now, updated, &|key| language::text(cx, key));
        format!("v{latest} · {count} {versions} · {when}")
    }

    fn render_notice(&self) -> Option<Div> {
        let (text, color) = match self.notice.as_ref()? {
            Ok(text) => (text.clone(), ui::success()),
            Err(text) => (text.clone(), ui::danger()),
        };
        Some(
            div()
                .px_1()
                .text_xs()
                .text_color(color)
                .whitespace_normal()
                .child(text),
        )
    }

    fn render_row(
        &self,
        ix: usize,
        meta: &Meta,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let renaming = self
            .renaming
            .as_ref()
            .filter(|(id, ..)| *id == meta.id)
            .map(|(_, input, _)| input.clone());
        let asked = self.removing.as_deref() == Some(meta.id.as_str());
        let name: AnyElement = match renaming {
            Some(input) => ui::field()
                .flex_1()
                .min_w_0()
                .h(rems(28. / 16.))
                .border_color(ui::accent().opacity(0.6))
                .child(Input::new(&input).appearance(false).xsmall())
                .into_any_element(),
            None => v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::fg())
                        .child(meta.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Self::row_line(meta, now, cx)),
                )
                .into_any_element(),
        };
        let controls: AnyElement = if asked {
            let id = meta.id.clone();
            h_flex()
                .flex_none()
                .gap_2()
                .child(
                    ActionButton::new(("artifacts-delete-confirm", ix))
                        .xsmall()
                        .danger()
                        .label(language::text(cx, "artifacts.action.delete"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete(id.clone(), cx);
                        })),
                )
                .child(
                    ActionButton::new(("artifacts-delete-keep", ix))
                        .xsmall()
                        .secondary()
                        .label(language::text(cx, "artifacts.action.keep"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.keep(cx);
                        })),
                )
                .into_any_element()
        } else {
            let rename = meta.clone();
            let delete = meta.id.clone();
            let export = meta.clone();
            let send = meta.id.clone();
            h_flex()
                .flex_none()
                .gap_1()
                .child(
                    ActionButton::new(("artifacts-rename", ix))
                        .ghost()
                        .xsmall()
                        .text_color(ui::muted())
                        .icon(Icon::new(IconName::Pencil))
                        .tooltip(language::text(cx, "artifacts.action.rename"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.start_rename(&rename, window, cx);
                        })),
                )
                .child(
                    ActionButton::new(("artifacts-delete", ix))
                        .ghost()
                        .xsmall()
                        .text_color(ui::muted())
                        .icon(Icon::new(IconName::Trash))
                        .tooltip(language::text(cx, "artifacts.action.delete"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.ask_delete(delete.clone(), cx);
                        })),
                )
                .child(
                    ActionButton::new(("artifacts-export", ix))
                        .ghost()
                        .xsmall()
                        .text_color(ui::muted())
                        .icon(Icon::new(IconName::Download))
                        .tooltip(language::text(cx, "artifacts.action.export"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.export(&export, None, cx);
                        })),
                )
                .child(
                    ActionButton::new(("artifacts-send", ix))
                        .secondary()
                        .xsmall()
                        .icon(Icon::new(IconName::Send))
                        .label(language::text(cx, "artifacts.action.send"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.send(send.clone(), cx);
                        })),
                )
                .into_any_element()
        };
        let editing = self.renaming.is_some() || asked;
        let id = meta.id.clone();
        let selector = format!("artifacts-row-{ix}");
        h_flex()
            .id(("artifacts-row", ix))
            .debug_selector(move || selector)
            .gap_3()
            .px_3()
            .py_2()
            .rounded(rems(ui::ISLAND_ROW / 16.))
            .when(!editing, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(ui::surface_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.open(id.clone(), None, cx)))
            })
            .when(asked, |d| d.bg(ui::danger().opacity(0.08)))
            .child(
                div()
                    .flex_none()
                    .size_5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Bookmark).small().text_color(ui::info())),
            )
            .child(name)
            .child(controls)
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let header = ui::screen_header()
            .child(
                Icon::new(IconName::Bookmark)
                    .small()
                    .text_color(ui::muted()),
            )
            .child(title(language::text(cx, "artifacts.header.title")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "artifacts.header.subtitle")),
            )
            .child(close_button(cx));
        let body: AnyElement = match &self.list {
            None => h_flex()
                .px_1()
                .gap_2()
                .text_sm()
                .text_color(ui::muted())
                .child(Spinner::new().small().color(ui::accent()))
                .child(language::text(cx, "artifacts.list.reading"))
                .into_any_element(),
            Some(list) if list.is_empty() => v_flex()
                .items_center()
                .py_8()
                .px_6()
                .gap_2()
                .child(Icon::new(IconName::Bookmark).text_color(ui::faint()))
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .whitespace_normal()
                        .text_color(ui::muted())
                        .child(language::text(cx, "artifacts.list.empty")),
                )
                .into_any_element(),
            Some(list) => {
                let now = now_ms();
                let rows: Vec<AnyElement> = list
                    .iter()
                    .enumerate()
                    .map(|(ix, meta)| self.render_row(ix, meta, now, cx).into_any_element())
                    .collect();
                ui::island(cx)
                    .p(rems(6. / 16.))
                    .child(v_flex().gap_1().children(rows))
                    .into_any_element()
            }
        };
        let (backdrop, panel) = ui::workspace_screen(Some(760.));
        backdrop
            .occlude()
            .child(ui::pop_in(
                "artifacts-screen",
                panel.w_full().max_w(rems(760. / 16.)).child(header).child(
                    div()
                        .id("artifacts-body")
                        .flex_1()
                        .min_h_0()
                        .scroll_y()
                        .child(
                            v_flex()
                                .gap_3()
                                .px_6()
                                .py_5()
                                .child(body)
                                .children(self.render_notice()),
                        ),
                ),
            ))
            .into_any_element()
    }

    fn render_open(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(open) = &self.open else {
            return div().into_any_element();
        };
        let meta = &open.meta;
        let number = open.number;
        let latest = versions_newest_first(meta)
            .first()
            .copied()
            .unwrap_or(number);
        let older = step(meta, number, false);
        let newer = step(meta, number, true);
        // "v3 of 5".
        let position = format!(
            "v{number} {} {}",
            language::text(cx, "artifacts.version.of"),
            meta.versions.len()
        );
        let picker = h_flex()
            .flex_none()
            .gap_1()
            .child(
                ActionButton::new("artifacts-version-older")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronLeft))
                    .tooltip(language::text(cx, "artifacts.version.older"))
                    .disabled(older.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(number) = older {
                            this.select_version(number, cx);
                        }
                    })),
            )
            .child(div().text_xs().text_color(ui::muted()).child(position))
            .child(
                ActionButton::new("artifacts-version-newer")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronRight))
                    .tooltip(language::text(cx, "artifacts.version.newer"))
                    .disabled(newer.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(number) = newer {
                            this.select_version(number, cx);
                        }
                    })),
            );
        let export = meta.clone();
        let send = meta.id.clone();
        let header = ui::screen_header()
            .child(
                ActionButton::new("artifacts-back")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .tooltip(language::text(cx, "artifacts.action.back"))
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .truncate()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(meta.name.clone()),
            )
            .child(picker)
            .when(number == latest, |d| {
                d.child(ui::chip(
                    language::text(cx, "artifacts.version.latest"),
                    ui::info(),
                ))
            })
            .child(div().flex_1())
            .when(number != latest, |d| {
                d.child(
                    ActionButton::new("artifacts-restore")
                        .small()
                        .outline()
                        .icon(Icon::new(IconName::Undo2))
                        .label(language::text(cx, "artifacts.action.restore"))
                        .on_click(cx.listener(|this, _, _, cx| this.restore(cx))),
                )
            })
            .child(
                ActionButton::new("artifacts-open-export")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Download))
                    .label(language::text(cx, "artifacts.action.export"))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.export(&export, Some(number), cx)),
                    ),
            )
            .child(
                ActionButton::new("artifacts-open-send")
                    .secondary()
                    .small()
                    .icon(Icon::new(IconName::Send))
                    .label(language::text(cx, "artifacts.action.send"))
                    .on_click(cx.listener(move |this, _, _, cx| this.send(send.clone(), cx))),
            )
            .child(close_button(cx));
        let page: AnyElement = match &open.page {
            Some(page) => page.clone().into_any_element(),
            None => h_flex()
                .size_full()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(ui::muted())
                .child(Spinner::new().small().color(ui::accent()))
                .child(language::text(cx, "artifacts.open.loading"))
                .into_any_element(),
        };
        let (backdrop, panel) = ui::workspace_screen(None);
        backdrop
            .occlude()
            .child(ui::pop_in(
                "artifacts-open-screen",
                panel
                    .child(header)
                    .children(
                        self.render_notice()
                            .map(|notice| div().px_5().pt_2().child(notice)),
                    )
                    .child(div().flex_1().min_h_0().p_2().child(page)),
            ))
            .into_any_element()
    }
}

impl Render for ArtifactsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.open.is_some() {
            self.render_open(cx)
        } else {
            self.render_list(cx)
        }
    }
}
