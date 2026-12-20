//! What shows that Polydrive's microphone is open, and stops it: a small
//! bar over every window (it never takes the focus, so the app Polydrive
//! uses keeps it), the title bar's chip, and the same row in its screen.
//! The bar also shows the words as they are said, then what it answered or
//! did; while hardcore is on, all of them say so.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Line, Phase, WAVE_BARS, hardcore, hearing, levels, lines, phase, stop, working};
use crate::features::screen::access;
use crate::shared::language;
use crate::shared::ui;

const WIDTH: f32 = 420.;
const HEIGHT: f32 = 104.;

/// How far above the bottom of the screen's usable area it sits.
const MARGIN: f32 = 24.;

struct Bar;

/// Show the bar at the bottom of the main screen; `None` where the system
/// can't: the title bar and Polydrive's screen still say it.
pub fn open(cx: &mut App) -> Option<AnyWindowHandle> {
    // Tests have no screen to float over.
    if cfg!(test) {
        return None;
    }
    let area = cx.primary_display()?.visible_bounds();
    let size = size(px(WIDTH), px(HEIGHT));
    let origin = point(
        area.origin.x + (area.size.width - size.width) / 2.,
        area.origin.y + area.size.height - size.height - px(MARGIN),
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size })),
        titlebar: None,
        focus: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        app_id: Some("dev.floatbatti.polymate".into()),
        ..WindowOptions::default()
    };
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Bar))
        .ok()
        .map(|(handle, _)| handle)
}

impl Render for Bar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // While words come, they show as they are said.
        let said = hearing(cx);
        let saying = said.is_some();
        let text = said.unwrap_or_else(|| {
            lines(cx)
                .pop()
                .filter(|line| *line != Line::Started)
                .map(|line| line.text().replace('\n', " "))
                .unwrap_or_default()
        });
        v_flex()
            .size_full()
            .justify_center()
            .gap_1()
            .px_3()
            .bg(ui::surface())
            .border_1()
            .border_color(ui::danger().opacity(0.5))
            .window_control_area(WindowControlArea::Drag)
            .child(status(cx))
            .child(
                // The screen may be closed: answers show here.
                div()
                    .debug_selector(|| "polydrive-bar-text".into())
                    .line_clamp(3)
                    .text_xs()
                    .text_color(if saying { ui::fg() } else { ui::muted() })
                    .child(text),
            )
    }
}

/// A breathing red dot, what Polydrive is doing, the microphone's waveform and
/// Stop.
pub fn status(cx: &App) -> Div {
    let off = phase(cx) == Phase::Off;
    let label = match phase(cx) {
        Phase::Off => language::text(cx, "polydrive.off"),
        Phase::Loading => language::text(cx, "polydrive.loading"),
        _ if working(cx) => language::text(cx, "polydrive.working"),
        _ => language::text(cx, "polydrive.listening"),
    };
    let label = if hardcore(cx) && !off {
        format!(
            "{label} · {}",
            language::text(cx, "polydrive.hardcore.chip")
        )
    } else {
        label
    };
    // Grey until the microphone opens.
    let dot = div().flex_none().size(px(8.)).rounded_full();
    let dot = if phase(cx) == Phase::Listening {
        ui::pulse(dot.bg(ui::danger()))
    } else {
        dot.bg(ui::muted())
    };
    h_flex()
        .debug_selector(|| "poly-live-status".into())
        .gap_2()
        .items_center()
        .child(dot)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(ui::fg())
                .child(label),
        )
        .when(!off, |row| {
            row.child(waveform(levels(cx)))
                .child(stop_button("poly-live-stop", cx))
        })
}

fn stop_button(id: &'static str, cx: &App) -> Div {
    let hint = language::text(cx, "polydrive.stop_hint");
    let tip = match access::key_label(cx) {
        Some(key) => format!("{hint} ({key})"),
        None => hint,
    };
    div()
        .flex_none()
        .occlude()
        .debug_selector(move || id.into())
        .child(
            Button::new(id)
                .xsmall()
                .danger()
                .label(language::text(cx, "polydrive.stop"))
                .tooltip(tip)
                .on_click(|_, _, cx| stop(cx)),
        )
}

fn waveform(levels: Vec<u8>) -> Div {
    let pad = WAVE_BARS.saturating_sub(levels.len());
    let bars = std::iter::repeat_n(0u8, pad).chain(levels).map(|level| {
        let loud = f32::from(level) / 100.;
        div()
            .flex_none()
            .w(px(2.))
            .h(px(2. + 14. * loud))
            .rounded_full()
            .bg(ui::danger().opacity(0.4 + 0.6 * loud))
    });
    h_flex()
        .flex_none()
        .h(px(18.))
        .gap(px(2.))
        .items_center()
        .children(bars)
}

/// The title bar's notice while the microphone is open, and Stop.
pub fn title_chip(cx: &App) -> Option<AnyElement> {
    let color = match phase(cx) {
        Phase::Off => return None,
        Phase::Loading => ui::muted(),
        Phase::Listening => ui::danger(),
    };
    Some(
        h_flex()
            .debug_selector(|| "poly-live-chip".into())
            .gap_1()
            .items_center()
            .child(ui::chip(language::text(cx, "polydrive.chip"), color))
            .when(hardcore(cx), |row| {
                row.child(ui::chip(
                    language::text(cx, "polydrive.hardcore.chip"),
                    ui::danger(),
                ))
            })
            .child(stop_button("poly-live-chip-stop", cx))
            .into_any_element(),
    )
}

/// A line of the log in Polydrive's screen.
pub fn line(line: Line) -> AnyElement {
    let text = line.text().to_string();
    match line {
        Line::Started => h_flex()
            .gap_2()
            .items_center()
            .pt_2()
            .child(div().flex_1().h(px(1.)).bg(ui::border()))
            .child(Icon::new(IconName::Mic).xsmall().text_color(ui::muted()))
            .child(div().flex_1().h(px(1.)).bg(ui::border()))
            .into_any_element(),
        Line::Agent(_) => h_flex()
            .gap_2()
            .items_start()
            .text_xs()
            .text_color(ui::accent())
            .child(Icon::new(IconName::Bot).xsmall().flex_none())
            .child(div().flex_1().min_w_0().child(text))
            .into_any_element(),
        Line::Person(_) => h_flex()
            .justify_end()
            .child(
                div()
                    .max_w(rems(36.))
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(ui::raised())
                    .text_sm()
                    .text_color(ui::fg())
                    .child(text),
            )
            .into_any_element(),
        Line::Poly(_) => div()
            .text_sm()
            .text_color(ui::fg())
            .child(text)
            .into_any_element(),
        Line::Did(_) => h_flex()
            .gap_2()
            .items_start()
            .text_xs()
            .text_color(ui::muted())
            .child(Icon::new(IconName::Check).xsmall().flex_none())
            .child(div().flex_1().min_w_0().child(text))
            .into_any_element(),
        Line::Problem(_) => div()
            .text_sm()
            .text_color(ui::danger())
            .child(text)
            .into_any_element(),
    }
}
