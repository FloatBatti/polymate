//! The entrance after Continue: the banner writes itself in again in slow
//! motion, holds for a moment, and the screen dissolves into the app. Paint
//! and layout only; it takes no input.

use std::time::Duration;

use gpui_kit::component::v_flex;
use gpui_kit::*;

use crate::shared::banner::{BannerConfig, banner};

/// From Continue to the app.
pub(super) const FINALE: Duration = Duration::from_millis(3800);
/// The dissolve starts this far in (0..1).
pub(super) const DISSOLVE: f32 = 0.82;

const BANNER_SCALE: f32 = 2.6;

/// The letters written in again: when they start and how long the banner
/// takes to bloom and write (seconds); it paces itself, so it's fed linearly.
const LETTERS_AT: f32 = 0.25;
const LETTERS_FOR: f32 = 2.6;

/// The banner writing itself in again, slowly.
fn letters(config: BannerConfig) -> impl IntoElement {
    let total = FINALE.as_secs_f32();
    div().flex().items_center().justify_center().with_animation(
        "finale-letters",
        Animation::new(FINALE),
        move |el, t| {
            let reveal = ((t * total - LETTERS_AT) / LETTERS_FOR).clamp(0., 1.);
            el.child(banner(config, BANNER_SCALE, reveal))
        },
    )
}

/// The whole entrance.
pub(super) fn render(config: BannerConfig) -> impl IntoElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .child(letters(config))
}

#[cfg(test)]
mod tests {
    use super::{DISSOLVE, FINALE, LETTERS_AT, LETTERS_FOR};

    #[test]
    fn the_banner_is_written_before_the_dissolve() {
        assert!(LETTERS_AT + LETTERS_FOR < FINALE.as_secs_f32() * DISSOLVE);
    }
}
