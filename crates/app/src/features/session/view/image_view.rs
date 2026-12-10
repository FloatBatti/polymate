//! A conversation image, whole: clicking an image in the chat (one a
//! message sent, or a tool's screenshot) opens it over the tab, fitted to
//! it. Esc, a click anywhere or its × closes it.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::*;

use super::SessionView;
use crate::shared::{language, ui};

impl SessionView {
    /// Show `image` whole over the tab.
    pub(crate) fn view_image(&mut self, image: Arc<Image>, cx: &mut Context<Self>) {
        self.image_view = Some(image);
        cx.notify();
    }

    pub(crate) fn close_image_view(&mut self, cx: &mut Context<Self>) {
        if self.image_view.take().is_some() {
            cx.notify();
        }
    }

    /// Esc closes the open image before anything else hears it (a turn is
    /// not stopped by it).
    pub(super) fn on_image_view_key(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.image_view.is_some() && event.keystroke.key == "escape" {
            self.close_image_view(cx);
            cx.stop_propagation();
        }
    }

    /// The open image over the whole tab, if any.
    pub(super) fn render_image_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let image = self.image_view.clone()?;
        let close = language::text(cx, "session.image_view.close");
        Some(
            div()
                .id("image-view")
                .debug_selector(|| "image-view".into())
                .absolute()
                .inset_0()
                .occlude()
                .bg(hsla(0., 0., 0., 0.82))
                .p(rems(2.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.close_image_view(cx)))
                .child(img(image).size_full().object_fit(ObjectFit::Contain))
                .child(
                    h_flex()
                        .id("image-view-close")
                        .debug_selector(|| "image-view-close".into())
                        .absolute()
                        .top(rems(0.75))
                        .right(rems(0.75))
                        .size(rems(2.))
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(ui::raised())
                        .border_1()
                        .border_color(ui::border_strong())
                        .cursor_pointer()
                        .tooltip(move |window, cx| ui::tooltip(close.clone()).build(window, cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_image_view(cx)
                        }))
                        .child(Icon::new(IconName::X).text_color(ui::fg())),
                )
                .into_any_element(),
        )
    }
}

/// The click that opens `image` from a tile drawn outside a listener.
pub(super) fn opens(
    view: WeakEntity<SessionView>,
    image: Arc<Image>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, _, cx| {
        cx.stop_propagation();
        let _ = view.update(cx, |view, cx| view.view_image(image.clone(), cx));
    }
}
