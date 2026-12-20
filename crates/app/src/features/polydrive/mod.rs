//! Polydrive: the person talks and it acts on their computer. The
//! microphone's speech becomes text on this computer
//! ([`crate::features::voice::live`]); a few phrases run at once
//! ([`polydrive::direct`]); the rest goes to the engine Poly answers with
//! ([`brain`]), which has no tools and answers one action at a time. The app
//! runs each one ([`acts`]) only after [`polydrive::review`], asking for the
//! person's click where that says so (unless they turned hardcore on).
//! Everything heard and done goes to its [`log`], which its [`screen`]
//! shows.
//!
//! One session in the whole app, started only by the person: from its
//! screen and, once they did that the first time (it says what leaves the
//! computer), from anywhere with a key or the palette. While it listens, a
//! bar over every window ([`bar`]) and the title bar say so and stop it, as
//! do "stop", Escape in its screen and the global key. Stopping kills the
//! listening process, so the microphone never waits for anything.

mod acts;
mod apps;
pub mod bar;
mod brain;
mod hands;
pub mod log;
mod pointer;
pub mod screen;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gentle_core::polydrive::{self, Action, Direct, Talk};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Global, Task};

use crate::features::poly::ask::{Engine, Failure};
use crate::features::screen::access;
use crate::features::screen::hotkey::{Hotkey, Shortcut};
use crate::features::voice::live::{self as listening, Event, Listener, State};
use crate::shared::language;

/// The microphone turns itself off after this long with nothing heard and
/// nothing running.
const IDLE_OFF: Duration = Duration::from_secs(5 * 60);

/// How often that is looked at.
const IDLE_STEP: Duration = Duration::from_secs(15);

/// How long the bar shows a problem that closed the microphone.
const PROBLEM_FOR: Duration = Duration::from_secs(8);

/// How many of the latest loudness readings the waveform shows.
pub const WAVE_BARS: usize = 24;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    /// The microphone is closed.
    #[default]
    Off,
    /// The model loads; the microphone is still closed.
    Loading,
    Listening,
}

/// A line of the log.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "text", rename_all = "snake_case")]
pub enum Line {
    /// The microphone opened.
    Started,
    Person(String),
    /// What the engine answered.
    #[serde(rename = "answer")]
    Poly(String),
    /// Something the app did.
    Did(String),
    Problem(String),
    /// An agent tab Polydrive started ended its turn.
    Agent(String),
}

impl Line {
    pub fn text(&self) -> &str {
        match self {
            Self::Started => "",
            Self::Person(text)
            | Self::Poly(text)
            | Self::Did(text)
            | Self::Problem(text)
            | Self::Agent(text) => text,
        }
    }
}

#[derive(Default)]
struct Live {
    phase: Phase,
    /// Told apart from a stopped one, so nothing late reaches a new session.
    session: u64,
    engine: Option<Engine>,
    levels: VecDeque<u8>,
    speaking: bool,
    /// The person moved the mouse while Polydrive was about to act: the
    /// request ends there.
    took_over: bool,
    /// What is being said, until its phrase is heard whole.
    hearing: Option<String>,
    /// A request or a direct command runs.
    working: bool,
    talk: Talk,
    /// When something was last heard or done.
    active: Option<Instant>,
    listener: Option<Listener>,
    /// An answer being said aloud; dropping it stops the voice.
    voice: Option<crate::features::voice::speak::Speaking>,
    /// A question to the person is up, or may be.
    asking: bool,
    /// Set by a stop; every wait of the session looks at it.
    cancel: Arc<AtomicBool>,
    brain: Arc<Mutex<Option<brain::Brain>>>,
    apps: Arc<Vec<apps::Installed>>,
    /// The window last used, for "scroll down".
    window: Option<u64>,
    /// Each window's last picture's scale: the model's pixels to the
    /// window's.
    scales: HashMap<u64, f64>,
    /// What the browser calls live Poly's page, once one is open.
    page: Option<String>,
    bar: Option<AnyWindowHandle>,
    /// The request or direct command that runs.
    turn: Option<Task<()>>,
    /// Listening, warming up and the idle clock.
    tasks: Vec<Task<()>>,
}

impl Global for Live {}

/// Where `settings.json` keeps Polydrive's choices: `{"polydrive":
/// {"known": true, …}}`. `known`: the person already started it from its
/// screen.
const SETTINGS_KEY: &str = "polydrive";

/// The person's choices, and starting without the screen once they know
/// what it does.
#[derive(Default)]
struct Anywhere {
    known: bool,
    key: Option<Hotkey>,
    /// Every step runs without asking, until Polymate closes. Never saved.
    hardcore: bool,
    /// Answers are not said aloud (saved as `quiet`).
    quiet: bool,
}

impl Global for Anywhere {}

/// Read at startup; the key is taken only from who already uses this.
pub fn init(cx: &mut App) {
    let saved = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .unwrap_or_default();
    cx.default_global::<Anywhere>().quiet = saved["quiet"] == true;
    // Off unless the person turned it on.
    access::set_polydrive_browsers(saved["browser"] == true, cx);
    if saved["known"] == true {
        know(cx);
    }
}

/// Answers are said aloud, with the system's own voice.
pub fn speaks(cx: &App) -> bool {
    !cx.try_global::<Anywhere>().is_some_and(|any| any.quiet)
}

/// The longest answer said aloud; longer ones are only shown.
const SPOKEN: usize = 280;

/// Say `text` aloud, with the microphone muted meanwhile so Polydrive never
/// hears itself; Stop, the key or a newer answer cut it.
fn say_aloud(text: &str, cx: &mut App) {
    if cfg!(test) || !speaks(cx) || text.chars().count() > SPOKEN {
        return;
    }
    let language = language::code(cx);
    let Ok(voice) = crate::features::voice::speak::speak(text, &language) else {
        return;
    };
    let session = live(cx).session;
    let live = live(cx);
    if let Some(listener) = live.listener.as_mut() {
        let _ = listener.mute(true);
    }
    // A newer answer replaces the one being said.
    live.voice = Some(voice);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let over = cx.update(|cx| {
                if !current(session, cx) {
                    return true;
                }
                let live = self::live(cx);
                if live.voice.as_mut().is_some_and(|voice| !voice.done()) {
                    return false;
                }
                live.voice = None;
                if let Some(listener) = live.listener.as_mut() {
                    let _ = listener.mute(false);
                }
                true
            });
            if over {
                break;
            }
        }
    })
    .detach();
}

/// Save `field` among Polydrive's choices.
fn save(field: &str, value: serde_json::Value) {
    // Tests never touch the person's settings.
    let Some(path) = crate::shared::themes::store_path().filter(|_| !cfg!(test)) else {
        return;
    };
    let mut saved = crate::shared::themes::read_key(&path, SETTINGS_KEY)
        .unwrap_or_else(|| serde_json::json!({}));
    if !saved.is_object() {
        saved = serde_json::json!({});
    }
    saved[field] = value;
    let _ = crate::shared::themes::write_key(&path, SETTINGS_KEY, saved);
}

/// Hardcore: steps that would ask run at once. Refused ones stay refused.
pub fn hardcore(cx: &App) -> bool {
    cx.try_global::<Anywhere>().is_some_and(|any| any.hardcore)
}

/// Turn hardcore off, or on after the person's click on a dialog that says
/// what it risks.
fn set_hardcore(on: bool, window: &mut gpui_kit::Window, cx: &mut App) {
    if !on {
        if hardcore(cx) {
            cx.default_global::<Anywhere>().hardcore = false;
            add(Line::Did(language::text(cx, "polydrive.hardcore.off")), cx);
        }
        cx.refresh_windows();
        return;
    }
    let (reply, answer) = std::sync::mpsc::channel();
    let confirm = crate::features::screen::access::Confirm {
        title: language::text(cx, "polydrive.hardcore.confirm"),
        lines: vec![
            language::text(cx, "polydrive.hardcore.risk"),
            language::text(cx, "polydrive.hardcore.still"),
        ],
        accept: language::text(cx, "polydrive.hardcore.accept"),
    };
    crate::features::screen::access::confirm(confirm, HARDCORE_WITHIN, reply, window, cx);
    cx.spawn(async move |cx| {
        let mut waited = Duration::ZERO;
        let accepted = loop {
            match answer.try_recv() {
                Ok(yes) => break yes,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break false,
                Err(_) if waited > HARDCORE_WITHIN => break false,
                Err(_) => {}
            }
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            waited += Duration::from_millis(100);
        };
        if accepted {
            cx.update(|cx| {
                cx.default_global::<Anywhere>().hardcore = true;
                add(Line::Did(language::text(cx, "polydrive.hardcore.on")), cx);
            });
        }
    })
    .detach();
}

/// How long the person has to accept hardcore.
const HARDCORE_WITHIN: Duration = Duration::from_secs(60);

/// A switch of Polydrive's screen: id, label, what it means, whether it is
/// on, and what a click does.
pub type Setting = (
    &'static str,
    String,
    String,
    bool,
    Box<dyn Fn(&bool, &mut gpui_kit::Window, &mut App)>,
);

/// The switches Polydrive's screen shows.
pub fn settings_rows(cx: &App) -> Vec<Setting> {
    vec![
        (
            "polydrive-speak",
            language::text(cx, "polydrive.speak.label"),
            language::text(cx, "polydrive.speak.hint"),
            speaks(cx),
            Box::new(|on, _, cx| {
                cx.default_global::<Anywhere>().quiet = !*on;
                save("quiet", serde_json::Value::Bool(!*on));
                if !*on {
                    live(cx).voice = None;
                }
                cx.refresh_windows();
            }),
        ),
        (
            "polydrive-browser",
            language::text(cx, "polydrive.browser.label"),
            language::text(cx, "polydrive.browser.hint"),
            access::polydrive_browsers(cx),
            Box::new(|on, _, cx| {
                access::set_polydrive_browsers(*on, cx);
                save("browser", serde_json::Value::Bool(*on));
                cx.refresh_windows();
            }),
        ),
        (
            "polydrive-hardcore",
            language::text(cx, "polydrive.hardcore.label"),
            language::text(cx, "polydrive.hardcore.hint"),
            hardcore(cx),
            Box::new(|on, window, cx| set_hardcore(*on, window, cx)),
        ),
    ]
}

/// The person has seen Poly's screen say what live Poly does: it may start
/// without it from now on.
pub fn known(cx: &App) -> bool {
    cx.try_global::<Anywhere>().is_some_and(|any| any.known)
}

/// The key that starts and cuts live Poly from any app, while it is held.
pub fn talk_key(cx: &App) -> Option<&'static str> {
    cx.try_global::<Anywhere>()
        .is_some_and(|any| any.key.is_some())
        .then(|| Shortcut::Talk.label())
}

fn know(cx: &mut App) {
    let anywhere = cx.default_global::<Anywhere>();
    anywhere.known = true;
    // Tests don't take the key from the machine they run on.
    if anywhere.key.is_some() || cfg!(test) {
        return;
    }
    let (pressed, presses) = async_channel::unbounded();
    anywhere.key = Hotkey::start(Shortcut::Talk, pressed);
    if anywhere.key.is_some() {
        cx.spawn(async move |cx| {
            while presses.recv().await.is_ok() {
                cx.update(toggle);
            }
        })
        .detach();
    }
}

/// Cut live Poly, or start it on the window last in front.
fn toggle(cx: &mut App) {
    if on(cx) {
        stop(cx);
    } else if let Some(target) = crate::features::windows::active(cx) {
        let _ = target.window.update(cx, |_, window, cx| {
            target
                .workspace
                .update(cx, |w, cx| w.toggle_polydrive(window, cx))
        });
    }
}

/// [`start`] from Poly's screen, where it says what leaves the computer.
pub fn start_from_screen(engine: Engine, cx: &mut App) {
    if !known(cx) {
        // Only a convenience: unsaved, the next run asks for the screen.
        save("known", serde_json::Value::Bool(true));
        know(cx);
    }
    start(engine, cx);
}

fn live(cx: &mut App) -> &mut Live {
    cx.default_global::<Live>()
}

pub fn phase(cx: &App) -> Phase {
    cx.try_global::<Live>()
        .map(|live| live.phase)
        .unwrap_or_default()
}

/// The microphone is open, or about to be.
pub fn on(cx: &App) -> bool {
    phase(cx) != Phase::Off
}

/// What is being said right now, as it is heard.
pub fn hearing(cx: &App) -> Option<String> {
    cx.try_global::<Live>()
        .and_then(|live| live.hearing.clone())
}

pub fn working(cx: &App) -> bool {
    cx.try_global::<Live>().is_some_and(|live| live.working)
}

/// What was said and done since the microphone last opened.
pub fn lines(cx: &mut App) -> Vec<Line> {
    log::session(cx)
}

/// The latest loudness readings (0-100), oldest first, at most
/// [`WAVE_BARS`].
pub fn levels(cx: &App) -> Vec<u8> {
    cx.try_global::<Live>()
        .map(|live| live.levels.iter().copied().collect())
        .unwrap_or_default()
}

/// Open the microphone and start a conversation answered by `engine`. Only
/// what the person does calls this: a click, their key or the palette.
pub fn start(engine: Engine, cx: &mut App) {
    if on(cx) {
        return;
    }
    let session = live(cx).session + 1;
    *live(cx) = Live {
        session,
        active: Some(Instant::now()),
        engine: Some(engine.clone()),
        ..Live::default()
    };
    log::push(Line::Started, cx);
    hands::set_token(access::polydrive_token(cx));
    live(cx).phase = Phase::Loading;
    let bar = bar::open(cx);
    live(cx).bar = bar;
    // One microphone, one use at a time.
    if crate::features::voice::Voice::phase(cx).busy() {
        problem(language::text(cx, "polydrive.dictating"), cx);
        stop(cx);
        return;
    }
    crate::features::screen::access::hold_key(true, cx);
    let listen = cx.spawn(async move |cx| listen(session, cx).await);
    let brain = live(cx).brain.clone();
    // Both take a moment: done while the voice model loads.
    let warm = cx.spawn(async move |cx| {
        let started = cx.background_executor().spawn(async move {
            if let Ok(mut held) = brain.lock()
                && held.is_none()
            {
                *held = brain::Brain::start(&engine).ok();
            }
        });
        let listed = cx.background_executor().spawn(async { apps::list() }).await;
        cx.update(|cx| {
            if current(session, cx) {
                live(cx).apps = Arc::new(listed);
            }
        });
        started.await;
    });
    let idle = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(IDLE_STEP).await;
            let goes_on = cx.update(|cx| {
                if !current(session, cx) {
                    return false;
                }
                let live = live(cx);
                let idle = !live.working
                    && !live.speaking
                    && live.active.is_some_and(|at| at.elapsed() >= IDLE_OFF);
                if idle {
                    problem(language::text(cx, "polydrive.idle"), cx);
                    stop(cx);
                }
                !idle
            });
            if !goes_on {
                break;
            }
        }
    });
    live(cx).tasks = vec![listen, warm, idle];
    cx.refresh_windows();
}

/// Cut the microphone and whatever runs, at once. What was said stays on
/// screen.
pub fn stop(cx: &mut App) {
    if !on(cx) {
        return;
    }
    let live = live(cx);
    live.phase = Phase::Off;
    live.session += 1;
    live.cancel.store(true, Ordering::SeqCst);
    // Dropping it kills the process that holds the microphone.
    live.listener = None;
    live.voice = None;
    live.levels.clear();
    live.speaking = false;
    live.hearing = None;
    live.working = false;
    live.talk.stop();
    let brain = std::mem::take(&mut live.brain);
    let bar = live.bar.take();
    // Poly's screen may be closed: the bar says what went wrong first.
    let last = log::session(cx).pop();
    let live = self::live(cx);
    let linger = match last {
        Some(Line::Problem(_)) => PROBLEM_FOR,
        _ => Duration::ZERO,
    };
    let asking = std::mem::take(&mut live.asking);
    let turn = live.turn.take();
    let tasks = std::mem::take(&mut live.tasks);
    // Ending the engine's process tree takes a moment.
    std::thread::spawn(move || drop(brain));
    crate::features::screen::access::hold_key(false, cx);
    // This may run inside one of the tasks, a dialog's window or the bar.
    cx.defer(move |cx| {
        drop((turn, tasks));
        if let Some(bar) = bar {
            cx.spawn(async move |cx| {
                if !linger.is_zero() {
                    cx.background_executor().timer(linger).await;
                }
                let _ = bar.update(cx, |_, window, _| window.remove_window());
            })
            .detach();
        }
        if asking {
            crate::features::screen::access::cancel(cx);
        }
    });
    cx.refresh_windows();
}

/// A window closed: with no workspace left, or without the bar, nothing
/// would show that the microphone is open.
pub fn window_closed(closed: gpui_kit::WindowId, cx: &mut App) {
    let bar = cx
        .try_global::<Live>()
        .and_then(|live| live.bar)
        .is_some_and(|bar| bar.window_id() == closed);
    if bar || crate::features::windows::count(cx) == 0 {
        stop(cx);
    }
}

/// `session` is the one running now.
fn current(session: u64, cx: &App) -> bool {
    cx.try_global::<Live>()
        .is_some_and(|live| live.phase != Phase::Off && live.session == session)
}

fn add(line: Line, cx: &mut App) {
    log::push(line, cx);
    live(cx).active = Some(Instant::now());
    cx.refresh_windows();
}

/// Agent tabs Polydrive started, followed until their first turn ends.
#[derive(Default)]
struct Followed(Vec<(gpui_kit::EntityId, gpui_kit::Subscription)>);

impl Global for Followed {}

/// The longest part of an agent's answer the log keeps.
const AGENT_ANSWER: usize = 400;

/// Follow an agent tab Polydrive started: when its turn ends the log says
/// so, with the start of its answer, even after the microphone closed.
pub fn follow(tab: gpui_kit::Entity<crate::features::session::SessionView>, cx: &mut App) {
    use crate::features::session::SessionEvent;
    let id = tab.entity_id();
    let started = std::cell::Cell::new(tab.read(cx).is_running());
    let subscription = cx.subscribe(&tab, move |tab, event: &SessionEvent, cx| {
        if !matches!(event, SessionEvent::Activity | SessionEvent::ChromeChanged) {
            return;
        }
        let session = tab.read(cx);
        if session.is_running() {
            started.set(true);
            return;
        }
        if !started.get() {
            return;
        }
        let title = session.title();
        let line = match session.last_answer() {
            Some(answer) => {
                let short: String = answer.chars().take(AGENT_ANSWER).collect();
                let short = if short.len() < answer.len() {
                    short + "…"
                } else {
                    short
                };
                language::text(cx, "polydrive.agent.done")
                    .replacen("{}", &title, 1)
                    .replacen("{}", &short, 1)
            }
            None => language::text(cx, "polydrive.agent.silent").replace("{}", &title),
        };
        add(Line::Agent(line), cx);
        // Followed once; dropping the subscription inside its own callback
        // is deferred to the next frame.
        cx.defer(move |cx| {
            cx.default_global::<Followed>()
                .0
                .retain(|(seen, _)| *seen != id)
        });
    });
    cx.default_global::<Followed>().0.push((id, subscription));
}

fn problem(text: String, cx: &mut App) {
    add(Line::Problem(text), cx);
}

/// Start the listening script and take its events until it ends.
async fn listen(session: u64, cx: &mut AsyncApp) {
    let started = cx
        .background_executor()
        .spawn(async {
            let launch = listening::launch()?;
            let (mut listener, events) = Listener::spawn(&launch).ok()?;
            listener.start().ok()?;
            Some((listener, events))
        })
        .await;
    let events = cx.update(|cx| {
        // Stopped while it started: dropped here, which ends it.
        if !current(session, cx) {
            return None;
        }
        let Some((listener, events)) = started else {
            problem(language::text(cx, "polydrive.no_voice"), cx);
            stop(cx);
            return None;
        };
        live(cx).listener = Some(listener);
        Some(events)
    });
    let Some(events) = events else {
        return;
    };
    while let Ok(event) = events.recv().await {
        let goes_on = cx.update(|cx| {
            if current(session, cx) {
                on_event(event, cx);
            }
            current(session, cx)
        });
        if !goes_on {
            return;
        }
    }
    cx.update(|cx| {
        if current(session, cx) {
            problem(language::text(cx, "polydrive.ended"), cx);
            stop(cx);
        }
    });
}

fn on_event(event: Event, cx: &mut App) {
    match event {
        Event::State { state } => {
            let live = live(cx);
            live.phase = match state {
                State::Loading => Phase::Loading,
                State::Listening => Phase::Listening,
            };
            live.active = Some(Instant::now());
        }
        Event::Level { level } => {
            let levels = &mut live(cx).levels;
            levels.push_back(level.min(100));
            while levels.len() > WAVE_BARS {
                levels.pop_front();
            }
        }
        Event::Speech { on } => {
            let live = live(cx);
            live.speaking = on;
            if on {
                live.hearing = None;
            }
        }
        Event::Hearing { text, .. } => live(cx).hearing = Some(text),
        Event::Heard { id, text, ended } => {
            if ended {
                live(cx).hearing = None;
            }
            heard(Some(id), &text, ended, cx)
        }
        Event::Error { code, message } => {
            let text = match code.as_str() {
                "not-installed" => language::text(cx, "polydrive.not_installed"),
                _ => message,
            };
            problem(text, cx);
            stop(cx);
        }
    }
    cx.refresh_windows();
}

/// The person typed `text` in Poly while it listens: as if they said it.
pub fn typed(text: &str, cx: &mut App) {
    if on(cx) {
        heard(None, text, true, cx);
    }
}

/// `text` was said. Before the phrase ended (`ended`), only a whole command
/// the app knows runs, and only while nothing else does; a stop always runs.
fn heard(utterance: Option<u64>, text: &str, ended: bool, cx: &mut App) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let command = polydrive::direct(text);
    if command == Some(Direct::Stop) {
        add(Line::Person(text.to_string()), cx);
        add(Line::Did(language::text(cx, "polydrive.stopped")), cx);
        stop(cx);
        return;
    }
    let busy = live(cx).working;
    // An app whose name says it installs, deletes or the like goes to the
    // engine, which asks first.
    let known = command.filter(|command| match command {
        Direct::Open(name) => find_app(name, false, cx).is_some_and(|app| {
            let open = polydrive::Step {
                action: Action::OpenApp { name: app.name },
                effect: None,
            };
            polydrive::review(&open, &polydrive::Facts::default()) == polydrive::Verdict::Run
        }),
        _ => true,
    });
    match known {
        Some(command) if !busy => {
            if let Some(id) = utterance
                && !ended
                && let Some(listener) = live(cx).listener.as_mut()
            {
                let _ = listener.taken(id);
            }
            add(Line::Person(text.to_string()), cx);
            run_direct(command, cx);
        }
        _ if ended => {
            add(Line::Person(text.to_string()), cx);
            live(cx).talk.heard(text);
            if !busy {
                answer(cx);
            }
        }
        _ => {}
    }
}

fn find_app(name: &str, loose: bool, cx: &App) -> Option<apps::Installed> {
    let apps = cx.try_global::<Live>()?.apps.clone();
    let found = polydrive::find_app(name, apps.iter().map(|app| app.name.as_str()), loose)?;
    apps.get(found).cloned()
}

/// Run a command that needs no model, then whatever was said meanwhile.
fn run_direct(command: Direct, cx: &mut App) {
    live(cx).working = true;
    let session = live(cx).session;
    let task = cx.spawn(async move |cx| {
        let done = match command {
            Direct::Open(name) => match cx.update(|cx| find_app(&name, false, cx)) {
                Some(app) => acts::open(&app, cx).await,
                None => Err(String::new()),
            },
            Direct::Scroll(dy) => acts::scroll_front(session, dy, cx).await,
            Direct::Stop => Ok(String::new()),
        };
        cx.update(|cx| {
            if !current(session, cx) {
                return;
            }
            match done {
                Ok(note) => live(cx).talk.note(note),
                Err(why) if !why.is_empty() => problem(why, cx),
                Err(_) => {}
            }
            turn_ended(cx);
        });
    });
    live(cx).turn = Some(task);
    cx.refresh_windows();
}

/// What ran is over; what was said at the very end is a request of its own.
fn turn_ended(cx: &mut App) {
    live(cx).working = false;
    if live(cx).talk.pending() {
        // Not from inside the turn that is ending.
        let session = live(cx).session;
        cx.defer(move |cx| {
            if current(session, cx) && !live(cx).working {
                answer(cx);
            }
        });
    }
    cx.refresh_windows();
}

/// Have the engine act on what was said, step by step.
fn answer(cx: &mut App) {
    live(cx).working = true;
    live(cx).talk.begin();
    let session = live(cx).session;
    let task = cx.spawn(async move |cx| {
        let ended = steps(session, cx).await;
        cx.update(|cx| {
            if !current(session, cx) {
                return;
            }
            if let Err(why) = ended {
                problem(why, cx);
            }
            turn_ended(cx);
        });
    });
    live(cx).turn = Some(task);
    cx.refresh_windows();
}

/// One request: ask for an action, run it, tell the engine how it went,
/// until it says it is done. The error is for the person.
async fn steps(session: u64, cx: &mut AsyncApp) -> Result<(), String> {
    let mut result = Some(acts::windows_now(cx).await);
    let mut picture: Option<Vec<u8>> = None;
    loop {
        let asked = cx.update(|cx| {
            if !current(session, cx) {
                return None;
            }
            let live = live(cx);
            Some((
                live.talk.message(result.as_deref()),
                live.engine.clone()?,
                live.brain.clone(),
                live.cancel.clone(),
            ))
        });
        let Some((message, engine, brain, cancel)) = asked else {
            return Ok(());
        };
        let name = crate::features::poly::engine_name(&engine);
        let shown = picture.take();
        let reply = cx
            .background_executor()
            .spawn(async move {
                let mut held = brain.lock().unwrap_or_else(|error| error.into_inner());
                if held.is_none() {
                    *held = Some(brain::Brain::start(&engine)?);
                }
                let reply = held.as_mut().ok_or(Failure::Missing)?.answer(
                    &message,
                    shown.as_deref(),
                    &cancel,
                );
                // Out of step with the conversation: the next one is new.
                if reply.is_err() {
                    *held = None;
                }
                reply
            })
            .await;
        if !cx.update(|cx| current(session, cx)) {
            return Ok(());
        }
        let reply = match reply {
            Ok(reply) => reply,
            Err(Failure::Stopped) => return Ok(()),
            Err(failure) => return Err(cx.update(|cx| explain(failure, name, cx))),
        };
        let step = match polydrive::parse_reply(&reply) {
            Ok(step) => step,
            Err(why) => {
                if !cx.update(|cx| live(cx).talk.unreadable()) {
                    return Err(cx.update(|cx| language::text(cx, "polydrive.unreadable")));
                }
                result = Some(why);
                continue;
            }
        };
        if let Action::Say { text } = &step.action {
            let more = cx.update(|cx| {
                add(Line::Poly(text.trim().to_string()), cx);
                say_aloud(text.trim(), cx);
                live(cx).talk.begin();
                live(cx).talk.pending()
            });
            if !more {
                return Ok(());
            }
            result = None;
            continue;
        }
        if !cx.update(|cx| live(cx).talk.step()) {
            // The engine waits for a result it will never get.
            let brain = cx.update(|cx| std::mem::take(&mut live(cx).brain));
            std::thread::spawn(move || drop(brain));
            return Err(cx.update(|cx| language::text(cx, "polydrive.too_long")));
        }
        let outcome = acts::run(session, step, cx).await;
        if cx.update(|cx| std::mem::take(&mut live(cx).took_over)) {
            // The engine waits for a result: its conversation starts over.
            let brain = cx.update(|cx| std::mem::take(&mut live(cx).brain));
            std::thread::spawn(move || drop(brain));
            cx.update(|cx| add(Line::Did(language::text(cx, "polydrive.took_over")), cx));
            return Ok(());
        }
        result = Some(outcome.text);
        picture = outcome.picture;
    }
}

/// Why there was no answer, as Poly's written ones say it.
fn explain(failure: Failure, engine: &str, cx: &App) -> String {
    match failure {
        Failure::Missing => language::text(cx, "poly.missing").replace("{}", engine),
        Failure::NotStarted(error) => language::text(cx, "poly.not_started")
            .replacen("{}", engine, 1)
            .replacen("{}", &error, 1),
        Failure::NoAnswer => language::text(cx, "poly.no_answer"),
        Failure::Failed(said) if !said.is_empty() => {
            language::text(cx, "poly.failed_reason").replace("{}", &said)
        }
        Failure::Failed(_) | Failure::Stopped => language::text(cx, "poly.failed"),
    }
}

#[cfg(test)]
mod tests;
