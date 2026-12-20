//! Live Poly: the person talks and Poly acts on their computer. The
//! microphone's speech becomes text on this computer
//! ([`crate::features::voice::live`]); a few phrases run at once
//! ([`poly_live::direct`]); the rest goes to the engine Poly answers with
//! ([`brain`]), which has no tools and answers one action at a time. The app
//! runs each one ([`acts`]) only after [`poly_live::review`], asking for the
//! person's click where that says so.
//!
//! One session in the whole app, started only by the person: from Poly's
//! microphone and, once they did that the first time (its screen says what
//! leaves the computer), from anywhere with a key or the palette. While it
//! listens, a bar over every window ([`bar`]) and the title bar say so and
//! stop it, as do "stop", Escape in Poly and the global key. Stopping kills
//! the listening process, so the microphone never waits for anything.

mod acts;
mod apps;
pub mod bar;
mod brain;
mod hands;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gentle_core::poly_live::{self, Action, Direct, Talk};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Global, Task};

use super::ask::{Engine, Failure};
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

/// The most lines the conversation keeps on screen.
const MAX_LINES: usize = 200;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    /// The microphone is closed.
    #[default]
    Off,
    /// The model loads; the microphone is still closed.
    Loading,
    Listening,
}

/// A line of the conversation, as Poly shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Person(String),
    Poly(String),
    /// Something the app did.
    Did(String),
    Problem(String),
}

impl Line {
    pub fn text(&self) -> &str {
        match self {
            Self::Person(text) | Self::Poly(text) | Self::Did(text) | Self::Problem(text) => text,
        }
    }
}

#[derive(Default)]
struct Live {
    phase: Phase,
    /// Told apart from a stopped one, so nothing late reaches a new session.
    session: u64,
    engine: Option<Engine>,
    lines: Vec<Line>,
    levels: VecDeque<u8>,
    speaking: bool,
    /// A request or a direct command runs.
    working: bool,
    talk: Talk,
    /// When something was last heard or done.
    active: Option<Instant>,
    listener: Option<Listener>,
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

/// Where `settings.json` keeps that the person already started live Poly
/// from its screen: `{"poly": {"live": true}}`.
const SETTINGS_KEY: &str = "poly";

/// Starting without Poly's screen, once the person knows what it does.
#[derive(Default)]
struct Anywhere {
    known: bool,
    key: Option<Hotkey>,
}

impl Global for Anywhere {}

/// Read at startup; the key is taken only from who already uses this.
pub fn init(cx: &mut App) {
    let known = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .is_some_and(|saved| saved["live"] == true);
    if known {
        know(cx);
    }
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
                .update(cx, |w, cx| w.toggle_live_poly(window, cx))
        });
    }
}

/// [`start`] from Poly's screen, where it says what leaves the computer.
pub fn start_from_screen(engine: Engine, cx: &mut App) {
    if !known(cx) {
        // Only a convenience: unsaved, the next run asks for the screen.
        if let Some(path) = crate::shared::themes::store_path().filter(|_| !cfg!(test)) {
            let _ = crate::shared::themes::write_key(
                &path,
                SETTINGS_KEY,
                serde_json::json!({ "live": true }),
            );
        }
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

pub fn working(cx: &App) -> bool {
    cx.try_global::<Live>().is_some_and(|live| live.working)
}

/// The conversation so far; it stays after a stop, until the next start.
pub fn lines(cx: &App) -> Vec<Line> {
    cx.try_global::<Live>()
        .map(|live| live.lines.clone())
        .unwrap_or_default()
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
    live(cx).phase = Phase::Loading;
    let bar = bar::open(cx);
    live(cx).bar = bar;
    // One microphone, one use at a time.
    if crate::features::voice::Voice::phase(cx).busy() {
        problem(language::text(cx, "poly.live.dictating"), cx);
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
                    problem(language::text(cx, "poly.live.idle"), cx);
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
    live.levels.clear();
    live.speaking = false;
    live.working = false;
    live.talk.stop();
    let brain = std::mem::take(&mut live.brain);
    let bar = live.bar.take();
    // Poly's screen may be closed: the bar says what went wrong first.
    let linger = match live.lines.last() {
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
    let live = live(cx);
    live.lines.push(line);
    let extra = live.lines.len().saturating_sub(MAX_LINES);
    live.lines.drain(..extra);
    live.active = Some(Instant::now());
    cx.refresh_windows();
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
            problem(language::text(cx, "poly.live.no_voice"), cx);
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
            problem(language::text(cx, "poly.live.ended"), cx);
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
        Event::Speech { on } => live(cx).speaking = on,
        Event::Heard { id, text, ended } => heard(Some(id), &text, ended, cx),
        Event::Error { code, message } => {
            let text = match code.as_str() {
                "not-installed" => language::text(cx, "poly.live.not_installed"),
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
    let command = poly_live::direct(text);
    if command == Some(Direct::Stop) {
        add(Line::Person(text.to_string()), cx);
        add(Line::Did(language::text(cx, "poly.live.stopped")), cx);
        stop(cx);
        return;
    }
    let busy = live(cx).working;
    let known = command.filter(|command| match command {
        Direct::Open(name) => find_app(name, false, cx).is_some(),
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
    let found = poly_live::find_app(name, apps.iter().map(|app| app.name.as_str()), loose)?;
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
        let name = super::engine_name(&engine);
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
        let step = match poly_live::parse_reply(&reply) {
            Ok(step) => step,
            Err(why) => {
                if !cx.update(|cx| live(cx).talk.unreadable()) {
                    return Err(cx.update(|cx| language::text(cx, "poly.live.unreadable")));
                }
                result = Some(why);
                continue;
            }
        };
        if let Action::Say { text } = &step.action {
            let more = cx.update(|cx| {
                add(Line::Poly(text.trim().to_string()), cx);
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
            return Err(cx.update(|cx| language::text(cx, "poly.live.too_long")));
        }
        let outcome = acts::run(session, step, cx).await;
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
