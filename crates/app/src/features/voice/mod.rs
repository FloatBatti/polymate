//! Voice dictation in the composer, for every engine: Gentle Shell's own
//! local dictation (its pinned Parakeet model and runtime, its voice folder,
//! its worker), run through `voice-bridge.mjs`. The composer's microphone
//! starts and stops a recording; the transcript goes in at the cursor and is
//! never sent. The first use asks before downloading anything.
//!
//! One dictation at a time in the whole app, as in Gentle Shell: the tab
//! whose microphone started it owns it, and the others' microphones wait.

pub mod bridge;
pub mod live;
pub mod speak;

use std::collections::VecDeque;

use bridge::{Bridge, Event, Request, Status};
use gpui_kit::{App, EntityId, Global, Task};

/// How many of the latest loudness readings the waveform shows.
pub const WAVE_BARS: usize = 28;

/// Where dictation is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    /// Asked the bridge what is installed.
    Checking,
    /// Voice is not installed: the owner's tab asks before downloading.
    Consent(Status),
    Downloading {
        received: u64,
        total: u64,
    },
    Starting,
    Recording,
    Transcribing,
}

impl Phase {
    /// Something runs, or waits for the owner's answer.
    pub fn busy(&self) -> bool {
        *self != Self::Idle
    }
}

/// A line the owner's tab shows under its composer until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// A fixed message from Gentle Shell's voice modules.
    Error(String),
    /// Voice was installed: the microphone records now.
    Ready,
    /// The recording limit ended the recording.
    Truncated,
    /// No Gentle Shell package or no Node to run its voice with.
    Unavailable,
    /// Live Poly has the microphone.
    Listening,
}

#[derive(Default)]
pub struct Voice {
    phase: Phase,
    /// The session view whose microphone started what runs.
    owner: Option<EntityId>,
    note: Option<(EntityId, Note)>,
    /// The last transcript, until its owner takes it.
    transcript: Option<(EntityId, String)>,
    /// The microphone's latest loudness readings (0-100), oldest first, while
    /// recording.
    levels: VecDeque<u8>,
    /// When the recording started, for its clock.
    since: Option<std::time::Instant>,
    bridge: Option<Bridge>,
    _events: Option<Task<()>>,
}

impl Global for Voice {}

impl Voice {
    pub fn phase(cx: &App) -> Phase {
        cx.try_global::<Self>()
            .map(|v| v.phase.clone())
            .unwrap_or_default()
    }

    /// The tab whose microphone started what runs.
    pub fn owner(cx: &App) -> Option<EntityId> {
        cx.try_global::<Self>().and_then(|v| v.owner)
    }

    /// The waveform: the latest loudness readings, oldest first, at most
    /// [`WAVE_BARS`]; empty when not recording.
    pub fn levels(cx: &App) -> Vec<u8> {
        cx.try_global::<Self>()
            .map(|v| v.levels.iter().copied().collect())
            .unwrap_or_default()
    }

    /// How long the recording has run; `None` when not recording.
    pub fn recording_for(cx: &App) -> Option<std::time::Duration> {
        cx.try_global::<Self>()
            .and_then(|v| v.since)
            .map(|since| since.elapsed())
    }

    pub fn note(tab: EntityId, cx: &App) -> Option<Note> {
        cx.try_global::<Self>()
            .and_then(|v| v.note.as_ref())
            .filter(|(owner, _)| *owner == tab)
            .map(|(_, note)| note.clone())
    }

    /// The transcript for `tab`, once.
    pub fn take_transcript(tab: EntityId, cx: &mut App) -> Option<String> {
        let voice = cx.try_global::<Self>()?;
        if voice.transcript.as_ref().map(|(owner, _)| *owner) != Some(tab) {
            return None;
        }
        cx.global_mut::<Self>()
            .transcript
            .take()
            .map(|(_, text)| text)
    }

    /// The microphone in `tab`'s composer: start, stop, or cancel a
    /// download. Another tab's dictation leaves it alone.
    pub fn click(tab: EntityId, cx: &mut App) {
        let voice = cx.default_global::<Self>();
        if voice.phase.busy() && voice.owner != Some(tab) {
            return;
        }
        voice.note = None;
        if voice.phase == Phase::Idle && crate::features::polydrive::on(cx) {
            cx.default_global::<Self>().note = Some((tab, Note::Listening));
            cx.refresh_windows();
            return;
        }
        match Self::phase(cx) {
            Phase::Idle => {
                cx.default_global::<Self>().owner = Some(tab);
                set_phase(Phase::Checking, cx);
                send(Request::Status, cx);
            }
            Phase::Recording => send(Request::Stop, cx),
            // Nothing recorded yet: a stop now is a cancel.
            Phase::Starting | Phase::Downloading { .. } | Phase::Consent(_) | Phase::Checking => {
                send(Request::Cancel, cx);
                set_phase(Phase::Idle, cx);
            }
            Phase::Transcribing => {}
        }
        cx.refresh_windows();
    }

    /// The owner's answer to the download question.
    pub fn consent(download: bool, cx: &mut App) {
        if !matches!(Self::phase(cx), Phase::Consent(_)) {
            return;
        }
        if download {
            set_phase(
                Phase::Downloading {
                    received: 0,
                    total: 0,
                },
                cx,
            );
            send(Request::Install, cx);
        } else {
            set_phase(Phase::Idle, cx);
        }
        cx.refresh_windows();
    }

    /// Escape or the close button: drop a recording, a download or the
    /// question.
    pub fn cancel(tab: EntityId, cx: &mut App) {
        if Self::owner(cx) != Some(tab) || !Self::phase(cx).busy() {
            return;
        }
        send(Request::Cancel, cx);
        set_phase(Phase::Idle, cx);
        cx.refresh_windows();
    }

    pub fn dismiss(tab: EntityId, cx: &mut App) {
        if let Some(voice) = cx.try_global::<Self>()
            && voice.note.as_ref().is_some_and(|(owner, _)| *owner == tab)
        {
            cx.global_mut::<Self>().note = None;
            cx.refresh_windows();
        }
    }
}

fn set_phase(phase: Phase, cx: &mut App) {
    let voice = cx.default_global::<Voice>();
    if phase == Phase::Idle {
        voice.owner = None;
    }
    // A new recording starts flat; anything but recording shows no waveform.
    if phase != Phase::Recording || voice.phase != Phase::Recording {
        voice.levels.clear();
        voice.since = (phase == Phase::Recording).then(std::time::Instant::now);
    }
    voice.phase = phase;
}

fn set_note(note: Note, cx: &mut App) {
    let voice = cx.default_global::<Voice>();
    if let Some(owner) = voice.owner {
        voice.note = Some((owner, note));
    }
}

/// Send `request`, starting the bridge first when it isn't running.
fn send(request: Request, cx: &mut App) {
    let voice = cx.default_global::<Voice>();
    let Some(bridge) = voice.bridge.as_mut() else {
        if request == Request::Status {
            start_bridge(cx);
        }
        return;
    };
    if bridge.send(request).is_err() {
        voice.bridge = None;
        set_note(Note::Unavailable, cx);
        set_phase(Phase::Idle, cx);
    }
}

/// Find Gentle Shell and Node off the main thread (it reads the disk and
/// may ask the login shell for its PATH), start the bridge, then ask it
/// what is installed. Its events arrive until it exits.
fn start_bridge(cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        let started = cx
            .background_executor()
            .spawn(async {
                let launch = bridge::launch()?;
                Bridge::spawn(&launch).ok()
            })
            .await;
        let Some((bridge, events)) = started else {
            cx.update(|cx| {
                set_note(Note::Unavailable, cx);
                set_phase(Phase::Idle, cx);
                cx.refresh_windows();
            });
            return;
        };
        cx.update(|cx| {
            cx.default_global::<Voice>().bridge = Some(bridge);
            // Cancelled while it started: nothing to ask.
            if Voice::phase(cx) == Phase::Checking {
                send(Request::Status, cx);
            }
        });
        while let Ok(event) = events.recv().await {
            cx.update(|cx| on_event(event, cx));
        }
        cx.update(on_exit);
    });
    cx.default_global::<Voice>()._events = Some(task);
}

fn on_event(event: Event, cx: &mut App) {
    let phase = Voice::phase(cx);
    match event {
        Event::Status(status) => {
            if phase != Phase::Checking {
                return;
            }
            if status.support == "unsupported" {
                set_note(Note::Error(status.reason.clone().unwrap_or_default()), cx);
                set_phase(Phase::Idle, cx);
            } else if status.installed {
                set_phase(Phase::Starting, cx);
                send(Request::Start, cx);
            } else {
                set_phase(Phase::Consent(status), cx);
            }
        }
        Event::Progress {
            received, total, ..
        } => {
            if matches!(phase, Phase::Downloading { .. }) {
                set_phase(Phase::Downloading { received, total }, cx);
            }
        }
        Event::Installed => {
            set_note(Note::Ready, cx);
            set_phase(Phase::Idle, cx);
        }
        Event::State { state } => {
            let next = match state.as_str() {
                "starting" => Phase::Starting,
                "recording" => Phase::Recording,
                "transcribing" => Phase::Transcribing,
                _ => return,
            };
            if matches!(
                phase,
                Phase::Starting | Phase::Recording | Phase::Transcribing
            ) {
                set_phase(next, cx);
            }
        }
        Event::Level { level } => {
            if phase != Phase::Recording {
                return;
            }
            let voice = cx.default_global::<Voice>();
            voice.levels.push_back(level.min(100));
            while voice.levels.len() > WAVE_BARS {
                voice.levels.pop_front();
            }
        }
        Event::Transcript { text, truncated } => {
            let voice = cx.default_global::<Voice>();
            if let Some(owner) = voice.owner
                && !text.trim().is_empty()
            {
                voice.transcript = Some((owner, text));
            }
            if truncated {
                set_note(Note::Truncated, cx);
            }
            set_phase(Phase::Idle, cx);
        }
        Event::Error { code, message } => {
            // Cancelling is the user's own doing; nothing to say.
            if code != "cancelled" && code != "aborted" && phase.busy() {
                set_note(Note::Error(message), cx);
            }
            if code != "busy" {
                set_phase(Phase::Idle, cx);
            }
        }
    }
    cx.refresh_windows();
}

/// The bridge exited: what ran stops; the next click starts a new one.
fn on_exit(cx: &mut App) {
    let voice = cx.default_global::<Voice>();
    voice.bridge = None;
    if voice.phase.busy() {
        set_note(Note::Unavailable, cx);
        set_phase(Phase::Idle, cx);
    }
    cx.refresh_windows();
}

/// `670.5 MB`, as the download question shows sizes.
pub fn size(bytes: u64) -> String {
    const MB: f64 = 1024. * 1024.;
    if bytes as f64 >= 1024. * MB {
        format!("{:.1} GB", bytes as f64 / MB / 1024.)
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bridge::Component;
    use gpui_kit::TestAppContext;

    fn status(installed: bool, support: &str) -> Status {
        let state = if installed { "installed" } else { "missing" };
        Status {
            support: support.into(),
            reason: (support == "unsupported").then(|| "No pinned runtime here.".into()),
            limitations: vec![],
            voice_home: "C:\\voice".into(),
            runtime: Component {
                state: state.into(),
                bytes: 16,
            },
            model: Component {
                state: state.into(),
                bytes: 670,
            },
            installed,
            notices: vec![],
        }
    }

    /// `tab` clicked the microphone and the bridge answered with `status`.
    fn checked(tab: EntityId, status: Status, cx: &mut App) {
        cx.default_global::<Voice>().owner = Some(tab);
        set_phase(Phase::Checking, cx);
        on_event(Event::Status(status), cx);
    }

    #[gpui::test]
    fn asks_before_downloading_and_a_no_downloads_nothing(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        cx.update(|cx| {
            checked(tab, status(false, "known"), cx);
            assert!(matches!(Voice::phase(cx), Phase::Consent(_)));
            assert_eq!(Voice::owner(cx), Some(tab));
            Voice::consent(false, cx);
            assert_eq!(Voice::phase(cx), Phase::Idle);
            assert_eq!(Voice::owner(cx), None);
        });
    }

    #[gpui::test]
    fn a_yes_downloads_and_says_when_it_is_ready(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        cx.update(|cx| {
            checked(tab, status(false, "known"), cx);
            Voice::consent(true, cx);
            assert!(matches!(Voice::phase(cx), Phase::Downloading { .. }));
            on_event(
                Event::Progress {
                    component: "model".into(),
                    received: 5,
                    total: 9,
                },
                cx,
            );
            assert_eq!(
                Voice::phase(cx),
                Phase::Downloading {
                    received: 5,
                    total: 9
                }
            );
            on_event(Event::Installed, cx);
            assert_eq!(Voice::phase(cx), Phase::Idle);
            assert_eq!(Voice::note(tab, cx), Some(Note::Ready));
        });
    }

    #[gpui::test]
    fn installed_voice_records_at_once(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        cx.update(|cx| {
            checked(tab, status(true, "known"), cx);
            assert_eq!(Voice::phase(cx), Phase::Starting);
            on_event(
                Event::State {
                    state: "recording".into(),
                },
                cx,
            );
            assert_eq!(Voice::phase(cx), Phase::Recording);
        });
    }

    #[gpui::test]
    fn the_waveform_follows_the_microphone_while_recording(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        let record = |cx: &mut App| {
            on_event(
                Event::State {
                    state: "recording".into(),
                },
                cx,
            )
        };
        cx.update(|cx| {
            checked(tab, status(true, "known"), cx);
            // Before recording, a reading draws nothing.
            on_event(Event::Level { level: 50 }, cx);
            assert!(Voice::levels(cx).is_empty());
            record(cx);
            assert!(Voice::recording_for(cx).is_some());
            for level in 0..(WAVE_BARS as u8 + 5) {
                on_event(Event::Level { level }, cx);
            }
            let levels = Voice::levels(cx);
            assert_eq!(levels.len(), WAVE_BARS, "only the latest readings");
            assert_eq!(levels.first(), Some(&5));
            assert_eq!(levels.last(), Some(&(WAVE_BARS as u8 + 4)));
            on_event(Event::Level { level: 250 }, cx);
            assert_eq!(Voice::levels(cx).last(), Some(&100));
            // Another recording state keeps the waveform; transcribing clears it.
            record(cx);
            assert_eq!(Voice::levels(cx).len(), WAVE_BARS);
            on_event(
                Event::State {
                    state: "transcribing".into(),
                },
                cx,
            );
            assert!(Voice::levels(cx).is_empty());
            assert!(Voice::recording_for(cx).is_none());
            on_event(Event::Level { level: 70 }, cx);
            assert!(Voice::levels(cx).is_empty());
        });
    }

    #[gpui::test]
    fn an_unsupported_computer_says_why(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        cx.update(|cx| {
            checked(tab, status(false, "unsupported"), cx);
            assert_eq!(Voice::phase(cx), Phase::Idle);
            assert_eq!(
                Voice::note(tab, cx),
                Some(Note::Error("No pinned runtime here.".into()))
            );
        });
    }

    #[gpui::test]
    fn the_transcript_goes_to_its_tab_once(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        let other = EntityId::from(2u64);
        cx.update(|cx| {
            checked(tab, status(true, "known"), cx);
            on_event(
                Event::State {
                    state: "recording".into(),
                },
                cx,
            );
            on_event(
                Event::Transcript {
                    text: "hola mundo".into(),
                    truncated: true,
                },
                cx,
            );
            assert_eq!(Voice::phase(cx), Phase::Idle);
            assert_eq!(Voice::take_transcript(other, cx), None);
            assert_eq!(Voice::take_transcript(tab, cx), Some("hola mundo".into()));
            assert_eq!(Voice::take_transcript(tab, cx), None);
            assert_eq!(Voice::note(tab, cx), Some(Note::Truncated));
            assert_eq!(Voice::note(other, cx), None);
        });
    }

    #[gpui::test]
    fn a_blank_transcript_inserts_nothing(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        cx.update(|cx| {
            checked(tab, status(true, "known"), cx);
            on_event(
                Event::Transcript {
                    text: "  ".into(),
                    truncated: false,
                },
                cx,
            );
            assert_eq!(Voice::take_transcript(tab, cx), None);
        });
    }

    #[gpui::test]
    fn another_tab_waits_while_one_dictates(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        let other = EntityId::from(2u64);
        cx.update(|cx| {
            checked(tab, status(true, "known"), cx);
            on_event(
                Event::State {
                    state: "recording".into(),
                },
                cx,
            );
            Voice::click(other, cx);
            Voice::cancel(other, cx);
            assert_eq!(Voice::phase(cx), Phase::Recording);
            assert_eq!(Voice::owner(cx), Some(tab));
        });
    }

    #[gpui::test]
    fn a_cancel_is_quiet_and_an_error_is_shown(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        cx.update(|cx| {
            checked(tab, status(true, "known"), cx);
            on_event(
                Event::Error {
                    code: "cancelled".into(),
                    message: "Voice dictation was cancelled.".into(),
                },
                cx,
            );
            assert_eq!(Voice::phase(cx), Phase::Idle);
            assert_eq!(Voice::note(tab, cx), None);

            checked(tab, status(true, "known"), cx);
            on_event(
                Event::Error {
                    code: "no-input-device".into(),
                    message: "No microphone was found.".into(),
                },
                cx,
            );
            assert_eq!(Voice::phase(cx), Phase::Idle);
            assert_eq!(
                Voice::note(tab, cx),
                Some(Note::Error("No microphone was found.".into()))
            );
            Voice::dismiss(tab, cx);
            assert_eq!(Voice::note(tab, cx), None);
        });
    }

    #[gpui::test]
    fn a_bridge_that_exits_mid_recording_says_so(cx: &mut TestAppContext) {
        let tab = EntityId::from(1u64);
        cx.update(|cx| {
            checked(tab, status(true, "known"), cx);
            on_event(
                Event::State {
                    state: "recording".into(),
                },
                cx,
            );
            on_exit(cx);
            assert_eq!(Voice::phase(cx), Phase::Idle);
            assert_eq!(Voice::note(tab, cx), Some(Note::Unavailable));
        });
    }

    #[test]
    fn sizes_read_in_megabytes() {
        assert_eq!(size(670_478_772), "639.4 MB");
        assert_eq!(size(16_630_088), "15.9 MB");
        assert_eq!(size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn only_idle_is_not_busy() {
        assert!(!Phase::Idle.busy());
        assert!(Phase::Recording.busy());
        assert!(
            Phase::Downloading {
                received: 0,
                total: 0
            }
            .busy()
        );
    }
}
