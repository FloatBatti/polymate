//! Scrolling the conversation with the wheel's click, as in a browser: press
//! the middle button and move away from there, the farther the faster. A
//! click leaves it on until the next click, key or turn of the wheel; held
//! down and moved, it ends with the button.

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;

use super::SessionView;
use crate::shared::ui;

/// How near where it was pressed the mouse doesn't scroll yet.
const STILL: f32 = 12.;
/// The most one frame scrolls: the list measures rows only so far ahead.
const MOST: f32 = 420.;
/// The longest a frame counts for: one that came late doesn't jump.
const LATE: Duration = Duration::from_millis(50);
/// The mark's size.
const MARK: f32 = 28.;

/// The middle button was pressed over the conversation.
pub(in crate::features::session) struct Autoscroll {
    from: Point<Pixels>,
    mouse: Point<Pixels>,
    /// The button is still down, and whether the mouse scrolled meanwhile.
    held: bool,
    moved: bool,
    stepped: Instant,
    _keys: Subscription,
}

/// How far a frame `elapsed` after the last one scrolls, with the mouse
/// `distance` below where the button was pressed (negative: above).
fn step(distance: f32, elapsed: Duration) -> f32 {
    let beyond = (distance.abs() - STILL).max(0.);
    let speed = 6. * beyond + 0.04 * beyond * beyond;
    let moved = speed * elapsed.min(LATE).as_secs_f32();
    moved.min(MOST).copysign(distance)
}

impl SessionView {
    pub(super) fn autoscrolls(&self) -> bool {
        self.live.autoscroll.is_some()
    }

    /// The middle button went down at `at`: nothing while it all fits.
    pub(super) fn start_autoscroll(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.list.state().max_offset_for_scrollbar().y <= px(1.) {
            return;
        }
        self.live.glide = None;
        let view = cx.weak_entity();
        // Any key in its window ends it; Esc does nothing else (it would
        // stop the agent). Another window's keys are that window's.
        let own = self.window_handle;
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own {
                return;
            }
            let _ = view.update(cx, |this, cx| this.end_autoscroll(cx));
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
            }
        });
        self.live.autoscroll = Some(Autoscroll {
            from: at,
            mouse: at,
            held: true,
            moved: false,
            stepped: Instant::now(),
            _keys: keys,
        });
        cx.notify();
    }

    pub(super) fn end_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.live.autoscroll.take().is_some() {
            // The thumb lingers like after a wheel scroll.
            self.on_user_scroll(cx);
            cx.notify();
        }
    }

    fn move_autoscroll(&mut self, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(auto) = &mut self.live.autoscroll {
            let was_still = (auto.mouse.y - auto.from.y).abs() <= px(STILL);
            auto.mouse = mouse;
            if (mouse.y - auto.from.y).abs() > px(STILL) {
                auto.moved |= auto.held;
                if was_still {
                    auto.stepped = Instant::now();
                }
                cx.notify();
            }
        }
    }

    /// The middle button went up: a drag ends there, a click stays on.
    fn release_autoscroll(&mut self, cx: &mut Context<Self>) {
        if let Some(auto) = &mut self.live.autoscroll {
            auto.held = false;
            if auto.moved {
                self.end_autoscroll(cx);
            }
        }
    }

    /// One frame of it; asks for the next while there is somewhere to go.
    pub(super) fn step_autoscroll(&mut self, window: &mut Window) {
        let state = self.list.state();
        let Some(auto) = &mut self.live.autoscroll else {
            return;
        };
        let now = Instant::now();
        let distance = f32::from(auto.mouse.y - auto.from.y);
        let by = step(distance, now - auto.stepped);
        auto.stepped = now;
        let offset = -f32::from(state.scroll_px_offset_for_scrollbar().y);
        let left = f32::from(state.max_offset_for_scrollbar().y) - offset;
        let by = by.clamp(-offset.max(0.), left.max(0.));
        if by != 0. {
            state.scroll_by(px(by));
        }
        let goes = distance.abs() > STILL
            && if distance > 0. {
                left > 1.
            } else {
                offset > 1.
            };
        if goes {
            ui::request_animation_frame(window);
        }
    }

    /// The mark where it was pressed, and what follows the mouse anywhere in
    /// the window meanwhile.
    pub(super) fn render_autoscroll(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let auto = self.live.autoscroll.as_ref()?;
        let corner = auto.from - point(px(MARK / 2.), px(MARK / 2.));
        let view = cx.entity();
        let follow = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        moved.update(cx, |this, cx| this.move_autoscroll(event.position, cx));
                    }
                });
                let released = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Middle {
                        released.update(cx, |this, cx| this.release_autoscroll(cx));
                    }
                });
                // The next click only ends it.
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        view.update(cx, |this, cx| this.end_autoscroll(cx));
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_0();
        let mark = div()
            .debug_selector(|| "autoscroll".into())
            .size(px(MARK))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(ui::border())
            .bg(ui::panel().opacity(0.9))
            .text_color(ui::fg())
            .child(Icon::new(IconName::ArrowUpDown).small());
        Some(
            div()
                .absolute()
                .child(follow)
                .child(deferred(anchored().position(corner).child(mark)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{MOST, STILL, step};

    #[test]
    fn it_scrolls_faster_the_farther_the_mouse_is() {
        let frame = Duration::from_millis(16);
        assert_eq!(step(0., frame), 0.);
        assert_eq!(step(STILL, frame).abs(), 0.);
        assert_eq!(step(-STILL, frame).abs(), 0.);
        let (near, far) = (step(30., frame), step(200., frame));
        assert!(0. < near && near < far, "{near} {far}");
        assert_eq!(step(-200., frame), -far, "up as fast as down");
        assert_eq!(step(5000., Duration::from_secs(9)), MOST);
        let late = step(200., Duration::from_secs(9));
        assert_eq!(late, step(200., Duration::from_millis(50)));
    }
}
