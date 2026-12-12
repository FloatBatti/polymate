//! Render: the list (each artifact a row: open on click, rename in place,
//! delete after asking in the row, export, send to an agent), or one
//! artifact at full size with its version picker over the page. Either fills
//! the tab's pane, which may be a narrow one beside another artifact.

use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::genui::artifact::Meta;
use gentle_core::sessions::relative_time;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, Input};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{ArtifactsView, step, versions_newest_first};
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;
use crate::shared::ui::ScrollArea as _;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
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
        let name: AnyElement =
            match renaming {
                Some(input) => ui::field()
                    .flex_1()
                    .min_w_0()
                    .h(rems(28. / 16.))
                    .border_color(ui::accent().opacity(0.6))
                    .on_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.finish_rename(false, window, cx)
                    }))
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

    /// Where the artifacts are kept, and the way there.
    fn render_folder(&self, cx: &mut Context<Self>) -> Option<Div> {
        let folder = self.folder()?.display().to_string();
        Some(
            h_flex()
                .gap_2()
                .px_1()
                .min_w_0()
                .text_xs()
                .text_color(ui::muted())
                .child(
                    div()
                        .flex_none()
                        .child(language::text(cx, "artifacts.folder.label")),
                )
                .child(
                    div()
                        .debug_selector(|| "artifacts-folder".into())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(ui::mono())
                        .text_size(ui::code_rems(11.))
                        .child(folder),
                )
                .child(
                    ActionButton::new("artifacts-open-folder")
                        .debug_selector(|| "artifacts-open-folder".into())
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::FolderOpen))
                        .label(language::text(cx, "artifacts.folder.open"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                ),
        )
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
            );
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
        self.render_root()
            .debug_selector(|| "artifacts-list".into())
            .child(header)
            .child(
                div()
                    .id("artifacts-body")
                    .flex_1()
                    .min_h_0()
                    .scroll_y()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(rems(760. / 16.))
                            .mx_auto()
                            .gap_3()
                            .px_5()
                            .py_4()
                            .children(self.render_notice())
                            .child(body)
                            .children(self.render_folder(cx)),
                    ),
            )
            .into_any_element()
    }

    /// The pane, filled.
    fn render_root(&self) -> Div {
        v_flex().track_focus(&self.focus).size_full().min_h_0()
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
        let shown = h_flex()
            .flex_1()
            // Below this the actions go on a line of their own.
            .min_w(rems(220. / 16.))
            .gap_3()
            .child(
                ActionButton::new("artifacts-back")
                    .debug_selector(|| "artifacts-back".into())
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
            // Nothing to pick from until it is read.
            .when(!meta.versions.is_empty(), |d| {
                d.child(picker).when(number == latest, |d| {
                    d.child(
                        ui::chip(language::text(cx, "artifacts.version.latest"), ui::info())
                            .flex_none(),
                    )
                })
            });
        let actions = h_flex()
            .flex_none()
            .gap_2()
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
                    .debug_selector(|| "artifacts-open-send".into())
                    .secondary()
                    .small()
                    .icon(Icon::new(IconName::Send))
                    .label(language::text(cx, "artifacts.action.send"))
                    .on_click(cx.listener(move |this, _, _, cx| this.send(send.clone(), cx))),
            );
        let header = ui::screen_header()
            .flex_wrap()
            .gap_y_1()
            .child(shown)
            .child(actions);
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
        self.render_root()
            .debug_selector(|| "artifacts-page".into())
            .child(header)
            .children(
                self.render_notice()
                    .map(|notice| div().px_5().pt_2().child(notice)),
            )
            .child(div().flex_1().min_h_0().p_2().child(page))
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
