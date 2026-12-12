//! The surfaces' own menus (Export, a diagram's details, a code link's), the
//! composer's popovers and the native web views: a page is drawn above everything GPUI draws, so it
//! hides while one of these is open.

use std::collections::HashSet;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::*;

use crate::features::browser;

/// The menus open now: more than one surface is on screen at a time, and
/// opening one's menu closes another's.
#[derive(Default)]
struct OpenMenus(HashSet<EntityId>);

impl Global for OpenMenus {}

/// Call it on a surface's menu as it is built: web pages hide until the menu
/// is dismissed, or dropped with the surface it opened from (a closed tab, a
/// panel that collapsed or went away), so they never stay hidden after it.
pub(super) fn over_pages(
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let id = cx.entity_id();
    // A dropdown builds its menu while the frame is drawn, when no new frame
    // can be asked for.
    cx.defer_in(window, move |_, window, cx| set_open(id, true, window, cx));
    let this = cx.entity();
    cx.subscribe_in(&this, window, move |_, _, _: &DismissEvent, window, cx| {
        set_open(id, false, window, cx)
    })
    .detach();
    cx.on_release_in(window, move |_, window, cx| set_open(id, false, window, cx))
        .detach();
    menu
}

/// The composer's popovers drawn now ([`popover_over_pages`]).
#[derive(Default)]
struct OpenPopovers(HashSet<EntityId>);

impl Global for OpenPopovers {}

/// Call it where the content of one of the composer's popovers is drawn: for
/// as long as it is, [`popover_open`] says so. The pages expanded above a
/// composer and the artifacts in the tab hide for it (it may reach past its
/// own pane); the browser's and Tower's stay.
pub fn popover_over_pages(window: &mut Window, cx: &mut App) {
    window.use_keyed_state("over-pages", cx, |window, cx| {
        let id = cx.entity_id();
        let set = move |open: bool, window: &mut Window, cx: &mut App| {
            let popovers = &mut cx.default_global::<OpenPopovers>().0;
            if open {
                popovers.insert(id);
            } else {
                popovers.remove(&id);
            }
            window.refresh();
        };
        cx.defer_in(window, move |_, window, cx| set(true, window, cx));
        cx.on_release_in(window, move |_, window, cx| set(false, window, cx))
            .detach();
    });
}

/// Opens (or closes) a composer's popover for a test.
#[cfg(test)]
pub fn test_popover(open: bool, window: &mut Window, cx: &mut App) {
    let popovers = &mut cx.default_global::<OpenPopovers>().0;
    popovers.clear();
    if open {
        popovers.insert(EntityId::from(1u64));
    }
    window.refresh();
}

/// A popover of a composer is open.
pub fn popover_open(cx: &App) -> bool {
    cx.try_global::<OpenPopovers>()
        .is_some_and(|popovers| !popovers.0.is_empty())
}

fn set_open(menu: EntityId, open: bool, window: &mut Window, cx: &mut App) {
    let menus = &mut cx.default_global::<OpenMenus>().0;
    if open {
        menus.insert(menu);
    } else {
        menus.remove(&menu);
    }
    let any = !menus.is_empty();
    browser::popover_open("genui-menu", any, window, cx);
}
