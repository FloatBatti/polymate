//! Where Polydrive is about to click, shown on the screen for a moment
//! before it does; and the person's own mouse, which takes over: if it
//! moves while Polydrive is about to act, Polydrive lets go.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;

use crate::shared::ui;

/// How long the pointer shows before the click, and the person has to move
/// the mouse and take over. Tests' clocks don't run: they don't wait.
pub const AHEAD: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 450 });

/// How often the mouse is looked at meanwhile.
pub const STEP: Duration = Duration::from_millis(50);

/// The pointer window's side, in logical pixels.
const SIDE: f32 = 36.;

/// How far, in the screen's own pixels, the mouse may drift without
/// counting as the person's hand.
const STILL: i32 = 4;

struct Pointer;

impl Render for Pointer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_2()
            .border_color(ui::accent())
            .bg(ui::accent().opacity(0.18))
            .child(
                Icon::new(IconName::MousePointer)
                    .small()
                    .text_color(ui::accent()),
            )
    }
}

/// Show the pointer centered on `at`, in the screen's own pixels (points on
/// macOS);
/// `None` where it can't be shown (the click still happens).
pub fn show(at: (f64, f64), cx: &mut App) -> Option<AnyWindowHandle> {
    if cfg!(test) {
        return None;
    }
    // The screen's pixels to the logical ones windows are placed in; macOS
    // already gives points.
    let scale = if cfg!(target_os = "macos") {
        1.
    } else {
        cx.windows()
            .into_iter()
            .find_map(|window| window.update(cx, |_, window, _| window.scale_factor()).ok())
            .filter(|scale| *scale > 0.)
            .unwrap_or(1.)
    };
    let center = point(px(at.0 as f32 / scale), px(at.1 as f32 / scale));
    let side = px(SIDE);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(center.x - side / 2., center.y - side / 2.),
            size: size(side, side),
        })),
        titlebar: None,
        focus: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some("dev.floatbatti.polymate".into()),
        ..WindowOptions::default()
    };
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Pointer))
        .ok()
        .map(|(handle, _)| handle)
}

pub fn hide(pointer: Option<AnyWindowHandle>, cx: &mut App) {
    if let Some(pointer) = pointer {
        let _ = pointer.update(cx, |_, window, _| window.remove_window());
    }
}

/// Where the mouse is, in the screen's own pixels; `None` where that can't
/// be read (the person can't take over by moving it there).
pub fn mouse() -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut at = POINT::default();
        // SAFETY: `at` is a valid, writable POINT for the call.
        unsafe { GetCursorPos(&mut at) }.ok()?;
        Some((at.x, at.y))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The mouse went from `before` to `now`: the person's hand, not a tremor.
pub fn moved(before: Option<(i32, i32)>, now: Option<(i32, i32)>) -> bool {
    match (before, now) {
        (Some(a), Some(b)) => (a.0 - b.0).abs() > STILL || (a.1 - b.1).abs() > STILL,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::moved;

    #[test]
    fn only_a_real_move_takes_over() {
        assert!(!moved(Some((10, 10)), Some((12, 13))));
        assert!(moved(Some((10, 10)), Some((30, 10))));
        assert!(moved(Some((10, 10)), Some((10, 2))));
        // Unknown either side: nobody took over.
        assert!(!moved(None, Some((0, 0))));
        assert!(!moved(Some((0, 0)), None));
    }
}
