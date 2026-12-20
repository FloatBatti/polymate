//! The composer's microphone and the voice card over it: the question
//! before the first download, its progress, the recording, and what went
//! wrong. Dictation itself is [`crate::features::voice`].

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::features::voice::bridge::Status;
use crate::features::voice::{self, Note, Phase, Voice};
use crate::shared::language;
use crate::shared::ui;

impl SessionView {
    /// Dictation this tab started finished: its text goes in at the cursor,
    /// with a space before it when it would touch a word, and is not sent.
    pub(in crate::features::session) fn take_voice_transcript(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = Voice::take_transcript(cx.entity_id(), cx) else {
            return;
        };
        let text = text.trim().to_string();
        self.composer.update(cx, |state, cx| {
            let value = state.value();
            let before = value[..state.cursor().min(value.len())].chars().next_back();
            if gentle_core::attachments::needs_lead(before) {
                state.insert(" ", window, cx);
            }
            state.insert(text, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// The microphone beside attach: click to record, click again to stop.
    /// While this tab records, a red halo breathes behind it.
    pub(super) fn render_voice_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = cx.entity_id();
        let phase = Voice::phase(cx);
        let mine = Voice::owner(cx) == Some(tab);
        let elsewhere = phase.busy() && !mine;
        let (color, tip) = match (&phase, mine) {
            (Phase::Recording, true) => (ui::danger(), "session.voice.stop"),
            (Phase::Transcribing, true) => (ui::accent(), "session.voice.transcribing"),
            (Phase::Downloading { .. }, true) => (ui::accent(), "session.voice.cancel_download"),
            (Phase::Starting | Phase::Checking, true) => (ui::accent(), "session.voice.preparing"),
            _ if elsewhere => (ui::faint(), "session.voice.busy_elsewhere"),
            _ => (ui::muted(), "session.voice.start"),
        };
        let button = Button::new("voice")
            .debug_selector(|| "composer-voice".into())
            .ghost()
            .xsmall()
            .text_color(color)
            .icon(Icon::new(IconName::Mic))
            .tooltip(language::text(cx, tip))
            .disabled(elsewhere || (mine && phase == Phase::Transcribing))
            .on_click(cx.listener(|_, _, _, cx| Voice::click(cx.entity_id(), cx)));
        if !(mine && phase == Phase::Recording) {
            return button.into_any_element();
        }
        div()
            .relative()
            .flex_none()
            .child(ui::pulse(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(ui::danger().opacity(0.22)),
            ))
            .child(button)
            .into_any_element()
    }

    /// While this tab records or transcribes, a line beside the microphone in
    /// the composer: a breathing red dot, "Recording" and its clock, the
    /// microphone's waveform and a discard button; then "Transcribing…".
    pub(super) fn render_voice_strip(
        &self,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if Voice::owner(cx) != Some(cx.entity_id()) {
            return None;
        }
        let label = |text: String, color: Hsla| {
            div()
                .flex_none()
                .text_size(rems(12. / 16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(text)
        };
        match Voice::phase(cx) {
            Phase::Recording => {
                let seconds = Voice::recording_for(cx).map_or(0, |d| d.as_secs());
                let clock = format!("{}:{:02}", seconds / 60, seconds % 60);
                Some(
                    recording_row(
                        label(language::text(cx, "session.voice.recording"), ui::fg()),
                        label(clock, ui::muted()),
                        (!narrow).then(|| Voice::levels(cx)),
                        Button::new("voice-discard")
                            .debug_selector(|| "voice-cancel".into())
                            .ghost()
                            .xsmall()
                            .text_color(ui::muted())
                            .icon(Icon::new(IconName::Close))
                            .tooltip(language::text(cx, "session.voice.discard"))
                            .on_click(cx.listener(|_, _, _, cx| Voice::cancel(cx.entity_id(), cx))),
                    )
                    .into_any_element(),
                )
            }
            Phase::Transcribing => Some(
                h_flex()
                    .debug_selector(|| "composer-voice-transcribing".into())
                    .gap_1p5()
                    .pl_1()
                    .items_center()
                    .child(ui::spinner(px(12.), ui::accent()))
                    .child(label(
                        language::text(cx, "session.voice.transcribing"),
                        ui::muted(),
                    ))
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    /// The card over the composer while this tab's dictation asks, downloads,
    /// records or has something to say.
    pub(super) fn render_voice_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = cx.entity_id();
        if let Some(note) = Voice::note(tab, cx) {
            return Some(note_card(note, cx));
        }
        if Voice::owner(cx) != Some(tab) {
            return None;
        }
        match Voice::phase(cx) {
            Phase::Consent(status) => Some(consent_card(&status, cx)),
            Phase::Downloading { received, total } => Some(line_card(
                IconName::Download,
                if total == 0 {
                    language::text(cx, "session.voice.download_starting")
                } else {
                    language::text(cx, "session.voice.downloading")
                        .replacen("{}", &voice::size(received), 1)
                        .replacen("{}", &voice::size(total), 1)
                },
                Some("session.voice.cancel"),
                cx,
            )),
            // Recording and transcribing show in the composer itself
            // (render_voice_strip).
            _ => None,
        }
    }
}

fn card(icon: IconName, title: String) -> Div {
    v_flex()
        .w_full()
        .gap_3()
        .p_4()
        .rounded_2xl()
        .border_1()
        .border_color(ui::accent().opacity(0.45))
        .bg(ui::surface())
        .shadow_lg()
        .child(
            h_flex()
                .gap_2p5()
                .child(
                    div()
                        .size(rems(28. / 16.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_lg()
                        .bg(ui::accent().opacity(0.12))
                        .child(Icon::new(icon).small().text_color(ui::accent())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems(14. / 16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .whitespace_normal()
                        .child(title),
                ),
        )
}

fn body(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(rems(13. / 16.))
        .text_color(ui::muted())
        .whitespace_normal()
        .child(text.into())
}

/// What the first use downloads, where to, and under which licenses,
/// before anything is fetched.
fn consent_card(status: &Status, cx: &App) -> AnyElement {
    let mut list = v_flex().gap_1();
    for (key, component) in [
        ("session.voice.consent_runtime", &status.runtime),
        ("session.voice.consent_model", &status.model),
    ] {
        if component.state != "installed" {
            list = list.child(body(format!(
                "• {} ({})",
                language::text(cx, key),
                voice::size(component.bytes)
            )));
        }
    }
    let licenses = status
        .notices
        .iter()
        .map(|n| format!("{} ({})", n.component, n.license))
        .collect::<Vec<_>>()
        .join(", ");
    let title = language::text(cx, "session.voice.consent_title").replacen(
        "{}",
        &voice::size(status.download_bytes()),
        1,
    );
    let card = card(IconName::Mic, title)
        .child(body(language::text(cx, "session.voice.consent_what")))
        .child(list)
        .child(body(
            language::text(cx, "session.voice.consent_folder").replacen(
                "{}",
                &status.voice_home,
                1,
            ),
        ))
        .child(body(
            language::text(cx, "session.voice.consent_licenses").replacen("{}", &licenses, 1),
        ))
        .children(status.limitations.iter().map(|l| body(l.clone())))
        .child(
            h_flex()
                .gap_2()
                .child(
                    ActionButton::new("voice-download")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Download))
                        .label(language::text(cx, "session.voice.download"))
                        .debug_selector(|| "voice-download".into())
                        .on_click(|_, _, cx| Voice::consent(true, cx)),
                )
                .child(
                    ActionButton::new("voice-decline")
                        .small()
                        .label(language::text(cx, "session.voice.cancel"))
                        .debug_selector(|| "voice-decline".into())
                        .on_click(|_, _, cx| Voice::consent(false, cx)),
                ),
        );
    ui::pop_in(ElementId::Name("voice-consent-card".into()), card).into_any_element()
}

/// One line and, while something runs, a button that cancels it.
fn line_card(
    icon: IconName,
    text: String,
    cancel: Option<&'static str>,
    cx: &mut Context<SessionView>,
) -> AnyElement {
    let card = card(icon, text).when_some(cancel, |card, key| {
        card.child(
            h_flex().child(
                ActionButton::new("voice-cancel")
                    .small()
                    .label(language::text(cx, key))
                    .debug_selector(|| "voice-cancel".into())
                    .on_click(cx.listener(|_, _, _, cx| Voice::cancel(cx.entity_id(), cx))),
            ),
        )
    });
    ui::pop_in(ElementId::Name("voice-line-card".into()), card).into_any_element()
}

/// The recording line: a breathing red dot, `label`, `clock`, the waveform
/// of `levels` (none in a narrow pane) and `discard`. It gives up its width
/// to the composer's other controls (the waveform first) instead of drawing
/// over them.
fn recording_row(
    label: impl IntoElement,
    clock: impl IntoElement,
    levels: Option<Vec<u8>>,
    discard: impl IntoElement,
) -> Div {
    h_flex()
        .debug_selector(|| "composer-voice-recording".into())
        .min_w_0()
        .flex_shrink(1.)
        .overflow_hidden()
        .gap_2()
        .pl_1()
        .items_center()
        .child(ui::pulse(
            div()
                .flex_none()
                .size(px(7.))
                .rounded_full()
                .bg(ui::danger()),
        ))
        .child(label)
        .child(clock)
        .when_some(levels, |row, levels| row.child(waveform(levels)))
        .child(discard)
        .child(ui::each_second())
}

/// The microphone's latest loudness as thin bars, newest on the right, flat
/// until the first reading. Short of room it keeps the newest bars and cuts
/// the oldest.
fn waveform(levels: Vec<u8>) -> Div {
    let pad = voice::WAVE_BARS.saturating_sub(levels.len());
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
        .debug_selector(|| "voice-waveform".into())
        .min_w_0()
        .flex_shrink(1.)
        .overflow_hidden()
        .justify_end()
        .h(px(18.))
        .gap(px(2.))
        .items_center()
        .children(bars)
}

fn note_card(note: Note, cx: &mut Context<SessionView>) -> AnyElement {
    let text = match note {
        Note::Error(message) => message,
        Note::Ready => language::text(cx, "session.voice.ready"),
        Note::Truncated => language::text(cx, "session.voice.truncated"),
        Note::Unavailable => language::text(cx, "session.voice.unavailable"),
        Note::Listening => language::text(cx, "session.voice.listening"),
    };
    let card = card(IconName::Mic, text).child(
        h_flex().child(
            ActionButton::new("voice-dismiss")
                .small()
                .label(language::text(cx, "session.voice.dismiss"))
                .debug_selector(|| "voice-dismiss".into())
                .on_click(cx.listener(|_, _, _, cx| Voice::dismiss(cx.entity_id(), cx))),
        ),
    );
    ui::pop_in(ElementId::Name("voice-note-card".into()), card).into_any_element()
}

#[cfg(test)]
mod tests {
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use gpui_kit::component::h_flex;
    use gpui_kit::{
        AppContext as _, Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _,
        Point, Render, Styled as _, TestAppContext, VisualTestContext, Window, WindowBounds,
        WindowOptions, div, px, size,
    };

    use super::recording_row;

    /// The composer's bar, cut down: the tools (with the recording line)
    /// beside controls that keep their width, in a bar with room for the
    /// line's text and button but not its whole waveform.
    struct Bar;

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tools = h_flex()
                .min_w_0()
                .overflow_hidden()
                .child(div().flex_none().w(px(24.)))
                .child(recording_row(
                    div().flex_none().w(px(70.)).child("Recording"),
                    div().flex_none().w(px(30.)).child("0:01"),
                    Some(vec![50; 28]),
                    div()
                        .debug_selector(|| "discard".into())
                        .flex_none()
                        .w(px(20.)),
                ));
            let controls = div()
                .debug_selector(|| "controls".into())
                .flex_none()
                .w(px(180.));
            h_flex().w(px(400.)).child(tools).child(controls)
        }
    }

    #[gpui_kit::test]
    fn the_recording_line_never_draws_over_the_controls(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Point::default(),
                            size: size(px(640.), px(200.)),
                        })),
                        ..Default::default()
                    },
                    cx,
                    |_, cx| cx.new(|_| Bar),
                )
            })
            .expect("open the test window")
            .0;
        let mut visual = VisualTestContext::from_window(window, cx);
        visual.run_until_parked();
        let controls = visual
            .debug_bounds("controls")
            .expect("the controls were drawn");
        // Everything in the line, its last button included, stays clear of
        // the controls: the waveform gave up its width.
        for part in ["composer-voice-recording", "voice-waveform", "discard"] {
            let bounds = visual.debug_bounds(part).expect("drawn");
            assert!(
                bounds.right() <= controls.left(),
                "{part} ends at {:?}, controls start at {:?}",
                bounds.right(),
                controls.left()
            );
        }
    }
}
