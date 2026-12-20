//! The user's own apps an agent may use, held by the running app: the
//! "Agents can use your apps" switch (Configuration → Devices, saved in
//! `settings.json` as `screen.userApps`, off by default, read once at
//! startup), the programs the user allowed this session (in memory only,
//! by executable path, gone on quit), the approval dialog `gentle-screen
//! request` shows, and Stop (the title bar's button, or the global key in
//! `hotkey`), which takes every one back.
//!
//! `gentle-screen` asks here (`instance::Incoming::Screen`) before input
//! reaches a window it didn't launch; the app works out the window's
//! program itself from its process, never from what the command says.
//!
//! The same dialog asks the user to accept one action ([`confirm`]): one
//! question at a time, and only a pointer click says yes.
//!
//! Polydrive alone may have the user's own browser as one of their apps:
//! its commands carry a token this app made for the run
//! ([`polydrive_token`], in [`POLYDRIVE_ENV`]), and its switch must be on
//! ([`set_polydrive_browsers`], in memory only, off by default). The
//! browser is then asked about and allowed for the session like any app.

use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::Duration;

use gentle_core::screen::{
    Ask, Grant, REASON_MAX, TITLE_MAX, Token, answer_within, error, hosts_many, ok, one_line,
    program_kind, token_matches, user_app,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use serde_json::{Value, json};

use super::Program;
use super::hotkey::{Hotkey, Shortcut};
use crate::shared::{language, ui};

/// The key in the app's `settings.json`.
const SETTINGS_KEY: &str = "screen";

/// The environment variable Polydrive's `gentle-screen` commands carry its
/// token in ([`polydrive_token`]).
pub const POLYDRIVE_ENV: &str = "POLYMATE_POLYDRIVE_TOKEN";

/// How long Allow ignores clicks once the dialog shows: a click or key
/// already on its way (the user's, or one an agent queued) can't land on it.
/// It counts only while Polymate's window is in front with the dialog
/// shown, and starts over whenever the window goes behind another: the
/// click that brings Polymate forward can't land on Allow either.
const ALLOW_DELAY: Duration = Duration::from_secs(1);

/// How often the dialog's time in front is counted.
const ALLOW_STEP: Duration = Duration::from_millis(100);

/// How much sooner than the command stops waiting the app closes an
/// unanswered dialog, so its "no" reaches the command.
const EXPIRY_MARGIN: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Access {
    /// "Agents can use your apps": read at startup, then changed only by
    /// the switch.
    enabled: bool,
    grants: Vec<Grant>,
    /// The question the dialog shows, answered once.
    asking: Option<Asking>,
    /// The last question's number, so a timer acts only on its own.
    asked: u64,
    /// Held while any app is allowed, or live Poly listens.
    hotkey: Option<Hotkey>,
    /// Live Poly listens ([`hold_key`]).
    listening: bool,
    /// Polydrive's secret for this run ([`polydrive_token`]), made on
    /// first use; never saved or logged.
    polydrive_token: Option<String>,
    /// Polydrive may have the user's browser ([`set_polydrive_browsers`]).
    polydrive_browsers: bool,
}

struct Asking {
    id: u64,
    /// Whose dialog it is.
    window: AnyWindowHandle,
    question: Question,
    /// How long the dialog has been in front without a break.
    shown: Duration,
    /// Allow takes a pointer click (after [`ALLOW_DELAY`] in front).
    ready: bool,
    /// Starts `shown` over whenever Polymate's window goes behind another
    /// or comes back, however briefly.
    _activation: Option<(Entity<()>, Subscription)>,
}

/// What the dialog asks, and who waits for the answer.
enum Question {
    /// May agents use this program for the session (`gentle-screen
    /// request`)?
    App {
        grant: Grant,
        /// The program runs many unrelated windows ([`hosts_many`]).
        host: bool,
        /// The user's browser, asked for by Polydrive.
        browser: bool,
        /// On one line and cut to size, as received.
        reason: Option<String>,
        title: String,
        reply: Sender<Value>,
    },
    /// May this one action run ([`confirm`])? Its texts are on one line
    /// and cut to size.
    Action {
        confirm: Confirm,
        reply: Sender<bool>,
    },
}

impl Question {
    /// Answer a no: the user's, or of a dialog that went without one.
    fn refuse(self) {
        match self {
            Question::App { grant, reply, .. } => {
                let _ = reply.send(denied(&grant.name));
            }
            Question::Action { reply, .. } => {
                let _ = reply.send(false);
            }
        }
    }

    /// Answer that nobody did in time: a no.
    fn expire(self) {
        match self {
            Question::App { grant, reply, .. } => {
                let _ = reply.send(error(
                    "not_allowed",
                    format!(
                        "the user didn't answer in time, so agents may not use {}; ask again only if they want it",
                        grant.name
                    ),
                ));
            }
            action => action.refuse(),
        }
    }
}

/// One action the user is asked to accept ([`confirm`]).
#[allow(dead_code)] // wired by poly live
pub struct Confirm {
    pub title: String,
    /// What it would do, one line each.
    pub lines: Vec<String>,
    /// The accept button's label.
    pub accept: String,
}

/// The longest line an action's confirmation shows.
const LINE_MAX: usize = 300;

impl Global for Access {}

/// Read "Agents can use your apps" from `settings.json`, once: afterwards
/// only the switch changes it, so an edit to the file counts after a
/// restart.
pub fn init(cx: &mut App) {
    init_from(crate::shared::themes::store_path().as_deref(), cx);
}

/// [`init`] from the settings file at `path` (`None`: there is none).
fn init_from(path: Option<&Path>, cx: &mut App) {
    let enabled = path
        .and_then(|path| crate::shared::themes::read_key(path, SETTINGS_KEY))
        .is_some_and(|saved| saved["userApps"] == true);
    cx.set_global(Access {
        enabled,
        ..Access::default()
    });
}

/// "Agents can use your apps".
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<Access>()
        .is_some_and(|access| access.enabled)
}

/// Turn "Agents can use your apps" on or off and save it; off takes back
/// every app allowed.
pub fn set_enabled(on: bool, cx: &mut App) -> Result<(), String> {
    let path = crate::shared::themes::store_path().ok_or("This system has no app data folder.")?;
    crate::shared::themes::write_key(&path, SETTINGS_KEY, json!({ "userApps": on }))
        .map_err(|e| format!("Couldn't save the setting: {e}"))?;
    cx.default_global::<Access>().enabled = on;
    if !on {
        stop(cx);
    }
    Ok(())
}

/// The apps allowed now, for the title bar.
pub fn grants(cx: &App) -> Vec<Grant> {
    cx.try_global::<Access>()
        .map(|access| access.grants.clone())
        .unwrap_or_default()
}

/// The secret Polydrive's commands carry in [`POLYDRIVE_ENV`]: random, made
/// once per run, kept only in memory. Only a command with it may have the
/// user's browser, and only while [`polydrive_browsers`] is on.
#[allow(dead_code)] // wired by Polydrive
pub fn polydrive_token(cx: &mut App) -> String {
    cx.default_global::<Access>()
        .polydrive_token
        .get_or_insert_with(new_token)
        .clone()
}

/// Let Polydrive have the user's browser (asked once per session, like any
/// of their apps), or not; off takes back every browser allowed. In memory
/// only: the caller keeps its own setting.
#[allow(dead_code)] // wired by Polydrive
pub fn set_polydrive_browsers(on: bool, cx: &mut App) {
    let access = cx.default_global::<Access>();
    access.polydrive_browsers = on;
    if on {
        return;
    }
    let before = access.grants.len();
    access.grants.retain(|grant| !is_browser(&grant.path));
    if access.grants.len() != before {
        keep_key(cx);
        cx.refresh_windows();
    }
}

/// Whether Polydrive may have the user's browser.
#[allow(dead_code)] // wired by Polydrive
pub fn polydrive_browsers(cx: &App) -> bool {
    cx.try_global::<Access>()
        .is_some_and(|access| access.polydrive_browsers)
}

fn is_browser(path: &str) -> bool {
    program_kind(path, None) == gentle_core::screen::Program::Browser
}

/// Whether `token` is Polydrive's, with its browsers on.
fn vouched(token: &Token, cx: &App) -> bool {
    cx.try_global::<Access>().is_some_and(|access| {
        access.polydrive_browsers
            && access
                .polydrive_token
                .as_deref()
                .is_some_and(|ours| token_matches(ours, &token.0))
    })
}

/// 64 hex characters holding 128 bits of the OS's randomness: four hashers
/// keyed by `RandomState`, each fed the clock and the pid. The standard
/// library seeds those keys once per thread (128 bits) and only counts up
/// after, so the four share that seed and the token has 128 bits, not 256.
fn new_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut out = String::new();
    for salt in 0..4u64 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        hasher.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

/// Take back every app allowed: input to the user's apps is refused until
/// they allow one again.
pub fn stop(cx: &mut App) {
    // Apps an earlier build's `launch --app` adopted (not started by the
    // command) go too.
    // Tests don't touch the machine's list.
    if !cfg!(test) {
        super::cli::forget_adopted();
    }
    let access = cx.default_global::<Access>();
    if access.grants.is_empty() && access.hotkey.is_none() {
        return;
    }
    access.grants.clear();
    keep_key(cx);
    cx.refresh_windows();
}

/// Hold the key while live Poly listens, with no app allowed yet too: it
/// also stops the listening.
pub fn hold_key(listening: bool, cx: &mut App) {
    cx.default_global::<Access>().listening = listening;
    keep_key(cx);
}

/// Whether the key is held: another program may own it.
pub fn key_label(cx: &App) -> Option<&'static str> {
    let held = cx
        .try_global::<Access>()
        .is_some_and(|access| access.hotkey.is_some());
    held.then(|| Shortcut::Stop.label())
}

/// Hold or let go of the key, as what it stops comes and goes.
fn keep_key(cx: &mut App) {
    let access = cx.default_global::<Access>();
    if access.grants.is_empty() && !access.listening {
        access.hotkey = None;
        return;
    }
    // Tests don't take the key from the machine they run on.
    if access.hotkey.is_some() || cfg!(test) {
        return;
    }
    let (pressed, presses) = async_channel::unbounded();
    access.hotkey = Hotkey::start(Shortcut::Stop, pressed);
    if access.hotkey.is_some() {
        cx.spawn(async move |cx| {
            while presses.recv().await.is_ok() {
                cx.update(|cx| {
                    stop(cx);
                    crate::features::polydrive::stop(cx);
                });
            }
        })
        .detach();
    }
}

/// Answer `gentle-screen`'s `ask` on `reply`: at once for a check; for a
/// request, once the user answers the dialog in `window`.
pub fn answer(ask: Ask, reply: Sender<Value>, window: &mut Window, cx: &mut App) {
    let pid = match &ask {
        Ask::Check { pid } | Ask::Request { pid, .. } => Some(*pid),
        Ask::Polydrive { question, .. } => match question.as_ref() {
            Ask::Check { pid } | Ask::Request { pid, .. } => Some(*pid),
            Ask::Polydrive { .. } => None,
        },
    };
    answer_for(ask, pid.and_then(super::program), reply, window, cx);
}

/// [`answer`] for a process running `program` (`None`: unknown).
fn answer_for(
    ask: Ask,
    program: Option<Program>,
    reply: Sender<Value>,
    window: &mut Window,
    cx: &mut App,
) {
    let wait = answer_within(&ask);
    // Only Polydrive's token, with its switch on, lets a browser be one of
    // the user's apps; any other token is as good as none.
    let (ask, browsers) = match ask {
        Ask::Polydrive { token, question } => (*question, vouched(&token, cx)),
        ask => (ask, false),
    };
    match ask {
        Ask::Check { pid } => {
            let _ = reply.send(check(pid, program.as_ref(), browsers, cx));
        }
        Ask::Request { pid, title, reason } => {
            request(
                pid, program, title, reason, browsers, wait, reply, window, cx,
            );
        }
        Ask::Polydrive { .. } => {
            let _ = reply.send(error(
                "not_allowed",
                "a question asked twice over is refused",
            ));
        }
    }
}

/// The grant `pid`'s `program` would be, or why it can't be one: never
/// Polymate (this process or its executable), the system's prompts and
/// consoles, a password manager, a browser (unless `browsers`: Polydrive
/// asks, see [`answer_for`]) or a terminal.
fn grant_for(pid: u32, program: Option<&Program>, browsers: bool) -> Result<Grant, String> {
    let program = program.ok_or_else(|| {
        "can't tell which program that window belongs to, so it can't be approved".to_string()
    })?;
    let own = super::own_path();
    let kind = if pid == std::process::id() {
        gentle_core::screen::Program::Own
    } else {
        program_kind(&program.path, own.as_deref())
    };
    match kind.refusal_for(&program.name, browsers) {
        Some(why) => Err(why),
        None => Ok(Grant {
            path: program.path.clone(),
            name: program.name.clone(),
        }),
    }
}

fn check(pid: u32, program: Option<&Program>, browsers: bool, cx: &mut App) -> Value {
    let access = cx.default_global::<Access>();
    let decided = grant_for(pid, program, browsers)
        .and_then(|g| user_app(access.enabled, &access.grants, &g.path, &g.name).map(|_| g));
    match decided {
        Ok(grant) => ok(json!({ "granted": true, "app": grant.name })),
        Err(why) => error("not_allowed", why),
    }
}

/// Ask the user about `pid`'s program; the command waits `wait` for it.
#[allow(clippy::too_many_arguments)]
fn request(
    pid: u32,
    program: Option<Program>,
    title: String,
    reason: Option<String>,
    browsers: bool,
    wait: Duration,
    reply: Sender<Value>,
    window: &mut Window,
    cx: &mut App,
) {
    let grant = match grant_for(pid, program.as_ref(), browsers) {
        Ok(grant) => grant,
        Err(why) => {
            let _ = reply.send(error("not_allowed", why));
            return;
        }
    };
    let access = cx.default_global::<Access>();
    if !access.enabled {
        let why = user_app(false, &[], &grant.path, &grant.name).unwrap_err();
        let _ = reply.send(error("not_allowed", why));
        return;
    }
    if user_app(true, &access.grants, &grant.path, &grant.name).is_ok() {
        let _ = reply.send(ok(json!({ "granted": true, "app": grant.name })));
        return;
    }
    if let Some(why) = busy(window, cx) {
        let _ = reply.send(error("busy", why));
        return;
    }
    // What the agent sent is checked here too, not only by the command.
    let question = Question::App {
        host: hosts_many(&grant.path),
        browser: is_browser(&grant.path),
        grant,
        reason: reason
            .map(|r| one_line(&r, REASON_MAX))
            .filter(|r| !r.is_empty()),
        title: one_line(&title, TITLE_MAX),
        reply,
    };
    // No late yes: the question closes before the command stops waiting.
    ask(question, wait.saturating_sub(EXPIRY_MARGIN), window, cx);
}

/// Ask the user to accept one action in a dialog of `window`: true on
/// `reply` only for a pointer click on its accept button once the dialog
/// was [`ALLOW_DELAY`] in front; false when they refuse or close it, when
/// `within` passes, on [`cancel`], and at once while another
/// question is up.
pub fn confirm(
    confirm: Confirm,
    within: Duration,
    reply: Sender<bool>,
    window: &mut Window,
    cx: &mut App,
) {
    if busy(window, cx).is_some() {
        let _ = reply.send(false);
        return;
    }
    let confirm = Confirm {
        title: one_line(&confirm.title, LINE_MAX),
        lines: confirm
            .lines
            .iter()
            .map(|line| one_line(line, LINE_MAX))
            .filter(|line| !line.is_empty())
            .collect(),
        accept: one_line(&confirm.accept, LINE_MAX),
    };
    ask(Question::Action { confirm, reply }, within, window, cx);
}

/// Close the pending question as a no: whoever asked it is gone. Not from
/// inside the update of the window that shows it.
pub fn cancel(cx: &mut App) {
    if let Some(asking) = cx.default_global::<Access>().asking.take() {
        asking.question.refuse();
        let _ = asking
            .window
            .update(cx, |_, window, cx| window.close_dialog(cx));
    }
}

/// Why the user can't be asked anything now (a dialog is up), if so. A
/// question whose dialog went without an answer is over, as a no.
fn busy(window: &mut Window, cx: &mut App) -> Option<&'static str> {
    let dialog_up = window.has_active_dialog(cx);
    let access = cx.default_global::<Access>();
    if dialog_up {
        return Some(if access.asking.is_some() {
            "the user has another request to answer; try again once they did"
        } else {
            "Polymate is showing the user another question; try again in a moment"
        });
    }
    if let Some(stale) = access.asking.take() {
        stale.question.refuse();
    }
    None
}

/// Show `question` in `window`'s dialog, brought to the front, and close it
/// as a no once `within` passes. Nothing else may be up ([`busy`]).
fn ask(question: Question, within: Duration, window: &mut Window, cx: &mut App) {
    let access = cx.default_global::<Access>();
    access.asked += 1;
    let id = access.asked;
    access.asking = Some(Asking {
        id,
        window: window.window_handle(),
        question,
        shown: Duration::ZERO,
        ready: false,
        _activation: None,
    });
    let watcher = cx.new(|_| ());
    let activation = watcher.update(cx, |_, cx| {
        cx.observe_window_activation(window, move |_, _, cx| start_over(id, cx))
    });
    if let Some(asking) = cx.default_global::<Access>().asking.as_mut() {
        asking._activation = Some((watcher, activation));
    }
    window.activate_window();
    cx.activate(true);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(ALLOW_STEP).await;
            let open = handle.update(cx, |_, window, cx| count_shown(id, window, cx));
            if !matches!(open, Ok(true)) {
                break;
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(within).await;
        let _ = handle.update(cx, |_, window, cx| expire(id, window, cx));
    })
    .detach();
    window.open_dialog(cx, |dialog, _, cx| {
        let Some(asking) = cx.try_global::<Access>().and_then(|a| a.asking.as_ref()) else {
            return dialog;
        };
        let ready = asking.ready;
        let (title, accept) = match &asking.question {
            Question::App { grant, .. } => (
                language::text(cx, "screen.access.title").replace("{}", &grant.name),
                language::text(cx, "screen.access.allow"),
            ),
            Question::Action { confirm, .. } => (confirm.title.clone(), confirm.accept.clone()),
        };
        let lines = description(cx);
        dialog
            .title(title)
            .child(
                v_flex()
                    .gap_2()
                    .children(lines.into_iter().map(|line| div().text_sm().child(line))),
            )
            // Enter neither allows nor denies; Escape, the close button and
            // the backdrop deny.
            .on_ok(|_, _, _| false)
            .on_close(|_, _, cx| deny(cx))
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("screen-access-deny")
                            .label(language::text(cx, "screen.access.deny"))
                            .on_click(|_, window, cx| {
                                deny(cx);
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        div().debug_selector(|| "screen-access-allow".into()).child(
                            Button::new("screen-access-allow")
                                .primary()
                                .label(accept)
                                .disabled(!ready)
                                // Only a pointer: keys can be queued.
                                .on_click(|event, window, cx| {
                                    if !event.is_keyboard() && allow(cx) {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                    ),
            )
    });
}

/// The dialog's lines about the question it shows. For an app: the
/// program's path, the window, the agent's reason (each labeled), what
/// allowing covers; for an action, its own.
fn description(cx: &App) -> Vec<String> {
    let (grant, host, browser, reason, title) = match cx
        .try_global::<Access>()
        .and_then(|a| a.asking.as_ref())
        .map(|asking| &asking.question)
    {
        None => return Vec::new(),
        Some(Question::Action { confirm, .. }) => return confirm.lines.clone(),
        Some(Question::App {
            grant,
            host,
            browser,
            reason,
            title,
            ..
        }) => (grant, *host, *browser, reason, title),
    };
    let mut lines = vec![grant.path.clone()];
    if !title.is_empty() {
        lines.push(format!(
            "{} {title}",
            language::text(cx, "screen.access.window")
        ));
    }
    if let Some(reason) = reason {
        lines.push(format!(
            "{} {reason}",
            language::text(cx, "screen.access.reason")
        ));
    }
    if host {
        lines.push(language::text(cx, "screen.access.host").replace("{}", &grant.name));
    }
    if browser {
        lines.push(language::text(cx, "screen.access.browser").replace("{}", &grant.name));
    }
    lines.push(language::text(cx, "screen.access.warning"));
    lines
}

/// Polymate's window went behind another, or came back: question `id`'s
/// dialog starts its moment in front over.
fn start_over(id: u64, cx: &mut App) {
    let access = cx.default_global::<Access>();
    let Some(asking) = access.asking.as_mut().filter(|a| a.id == id) else {
        return;
    };
    asking.shown = Duration::ZERO;
    let was_ready = std::mem::replace(&mut asking.ready, false);
    if was_ready {
        cx.refresh_windows();
    }
}

/// Count another [`ALLOW_STEP`] of question `id`'s dialog in front of the
/// user (or start over when Polymate's window isn't the active one), and
/// let Allow take clicks once it adds up to [`ALLOW_DELAY`]. False once
/// the question is closed.
fn count_shown(id: u64, window: &mut Window, cx: &mut App) -> bool {
    let in_front = window.is_window_active() && window.has_active_dialog(cx);
    let access = cx.default_global::<Access>();
    let Some(asking) = access.asking.as_mut().filter(|a| a.id == id) else {
        return false;
    };
    asking.shown = if in_front {
        asking.shown + ALLOW_STEP
    } else {
        Duration::ZERO
    };
    let ready = asking.shown >= ALLOW_DELAY;
    let changed = ready != asking.ready;
    asking.ready = ready;
    if changed {
        cx.refresh_windows();
    }
    true
}

/// Question `id` went unanswered for as long as it may: closed, as a no.
fn expire(id: u64, window: &mut Window, cx: &mut App) {
    let access = cx.default_global::<Access>();
    let Some(asking) = access.asking.take_if(|asking| asking.id == id) else {
        return;
    };
    asking.question.expire();
    window.close_dialog(cx);
}

fn denied(name: &str) -> Value {
    error(
        "not_allowed",
        format!("the user said no to agents using {name}; don't ask again unless they bring it up"),
    )
}

/// The user's click on the accept button: the action may run, or the
/// program is the agents' to drive until quit or Stop. False (and nothing
/// done) before the button takes clicks.
fn allow(cx: &mut App) -> bool {
    let access = cx.default_global::<Access>();
    if !access.asking.as_ref().is_some_and(|a| a.ready) {
        return false;
    }
    let Some(asking) = access.asking.take() else {
        return false;
    };
    let (grant, browser, reply) = match asking.question {
        Question::Action { reply, .. } => {
            let _ = reply.send(true);
            return true;
        }
        Question::App {
            grant,
            browser,
            reply,
            ..
        } => (grant, browser, reply),
    };
    if !access.enabled {
        let why = user_app(false, &[], &grant.path, &grant.name).unwrap_err();
        let _ = reply.send(error("not_allowed", why));
        return true;
    }
    // Polydrive's browsers turned off while the user was asked.
    if browser && !access.polydrive_browsers {
        let why = gentle_core::screen::Program::Browser
            .refusal(&grant.name)
            .unwrap_or_default();
        let _ = reply.send(error("not_allowed", why));
        return true;
    }
    let name = grant.name.clone();
    access.grants.push(grant);
    let _ = reply.send(ok(json!({ "granted": true, "app": name })));
    keep_key(cx);
    cx.refresh_windows();
    true
}

/// The dialog closed without Allow.
fn deny(cx: &mut App) {
    if let Some(asking) = cx.default_global::<Access>().asking.take() {
        asking.question.refuse();
    }
}

/// The title bar's notice while agents may use any of the user's apps: the
/// apps, and Stop.
pub fn title_chip(cx: &App) -> Option<AnyElement> {
    let grants = grants(cx);
    if grants.is_empty() {
        return None;
    }
    let names: Vec<&str> = grants.iter().map(|g| g.name.as_str()).collect();
    let label = language::text(cx, "screen.access.chip").replace("{}", &names.join(", "));
    let tip = match key_label(cx) {
        Some(key) => format!("{} ({key})", language::text(cx, "screen.access.stop_hint")),
        None => language::text(cx, "screen.access.stop_hint"),
    };
    Some(
        h_flex()
            .id("screen-access")
            .debug_selector(|| "screen-access".into())
            .gap_1()
            .items_center()
            .child(ui::chip(label, ui::warning()))
            .child(
                Button::new("screen-access-stop")
                    .xsmall()
                    .danger()
                    .label(language::text(cx, "screen.access.stop"))
                    .tooltip(tip)
                    .on_click(|_, _, cx| stop(cx)),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Access, Ask, Confirm, Program, Value, answer_for, description, enabled, grants, init_from,
        polydrive_browsers, polydrive_token, set_polydrive_browsers, stop,
    };
    use gentle_core::screen::Token;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Modifiers, Render, Styled as _, TestAppContext,
        VisualTestContext, Window, div,
    };
    use std::time::Duration;

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            cx.set_global(Access {
                enabled: true,
                ..Access::default()
            });
        });
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Blank);
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        cx
    }

    fn program(path: &str) -> Option<Program> {
        let name = path.rsplit(['/', '\\']).next()?.trim_end_matches(".exe");
        Some(Program {
            path: path.into(),
            name: name.into(),
        })
    }

    /// Hand `ask` (about the program at `path`) to the app; its answer, if
    /// it gave one already.
    fn ask(ask: Ask, path: &str, cx: &mut VisualTestContext) -> std::sync::mpsc::Receiver<Value> {
        let (reply, answer) = std::sync::mpsc::channel();
        let program = program(path);
        cx.update(|window, cx| answer_for(ask, program, reply, window, cx));
        cx.run_until_parked();
        answer
    }

    fn asking(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// A pointer click on the dialog's Allow.
    fn click_allow(cx: &mut VisualTestContext) {
        let at = cx
            .debug_bounds("screen-access-allow")
            .expect("the dialog shows Allow")
            .center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    /// Long enough for Allow to take a click.
    fn wait_for_allow(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
    }

    const NOTEPAD: &str = r"C:\Windows\System32\notepad.exe";
    const PID: u32 = 4242;

    fn request() -> Ask {
        Ask::Request {
            pid: PID,
            title: "Untitled - Notepad".into(),
            reason: Some("fill in the form".into()),
        }
    }

    #[gpui::test]
    fn allow_lets_input_reach_the_app_until_stop(cx: &mut TestAppContext) {
        let cx = window(cx);
        let before = ask(Ask::Check { pid: PID }, NOTEPAD, cx)
            .try_recv()
            .unwrap();
        assert_eq!(before["error"]["kind"], "not_allowed", "{before}");

        let answer = ask(request(), NOTEPAD, cx);
        assert!(asking(cx), "the user is asked");
        assert!(answer.try_recv().is_err(), "no answer before the user's");
        wait_for_allow(cx);
        click_allow(cx);
        let allowed = answer.try_recv().unwrap();
        assert_eq!(allowed["ok"]["granted"], true, "{allowed}");
        assert!(!asking(cx));

        let now = ask(Ask::Check { pid: PID }, NOTEPAD, cx)
            .try_recv()
            .unwrap();
        assert_eq!(now["ok"]["granted"], true, "{now}");
        // Asking again doesn't ask the user twice.
        let again = ask(request(), NOTEPAD, cx).try_recv().unwrap();
        assert_eq!(again["ok"]["granted"], true);
        assert!(!asking(cx));
        assert_eq!(cx.update(|_, cx| grants(cx).len()), 1);

        cx.update(|_, cx| stop(cx));
        let stopped = ask(Ask::Check { pid: PID }, NOTEPAD, cx)
            .try_recv()
            .unwrap();
        assert_eq!(stopped["error"]["kind"], "not_allowed", "{stopped}");
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
    }

    #[gpui::test]
    fn enter_never_allows(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask(request(), NOTEPAD, cx);
        // Enter pressed in the composer, or queued by an agent, as the
        // dialog shows, and after Allow takes clicks.
        cx.simulate_keystrokes("enter");
        wait_for_allow(cx);
        cx.simulate_keystrokes("enter enter space");
        cx.run_until_parked();
        assert!(
            answer.try_recv().ok().is_none_or(|a| a["ok"].is_null()),
            "Enter granted it"
        );
        let check = ask(Ask::Check { pid: PID }, NOTEPAD, cx)
            .try_recv()
            .unwrap();
        assert_eq!(check["error"]["kind"], "not_allowed", "{check}");
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
    }

    #[gpui::test]
    fn allow_takes_a_click_only_after_a_moment(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask(request(), NOTEPAD, cx);
        // A click already on its way as the dialog shows.
        click_allow(cx);
        assert!(answer.try_recv().is_err(), "allowed at once");
        assert!(asking(cx), "the question is still open");
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        click_allow(cx);
        assert!(
            answer.try_recv().is_err(),
            "allowed before the moment passed"
        );
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(answer.try_recv().unwrap()["ok"]["granted"], true);
    }

    #[gpui::test]
    fn allow_counts_its_moment_only_while_polymate_is_in_front(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask(request(), NOTEPAD, cx);
        // Windows refused to bring Polymate forward: the dialog waits
        // behind other windows, and its moment doesn't count.
        cx.deactivate_window();
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        // The click that brings Polymate forward lands on Allow.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        click_allow(cx);
        assert!(
            answer.try_recv().is_err(),
            "the bringing-forward click allowed"
        );
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        click_allow(cx);
        assert!(
            answer.try_recv().is_err(),
            "allowed before a moment in front"
        );
        // Going behind another window starts it over.
        cx.deactivate_window();
        cx.update(|window, _| window.activate_window());
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        click_allow(cx);
        assert!(answer.try_recv().is_err(), "the moment didn't start over");
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(answer.try_recv().unwrap()["ok"]["granted"], true);
    }

    #[gpui::test]
    fn a_request_nobody_answers_closes_as_denied(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask(request(), NOTEPAD, cx);
        cx.executor().advance_clock(Duration::from_secs(181));
        cx.run_until_parked();
        let refused = answer.try_recv().unwrap();
        assert_eq!(refused["error"]["kind"], "not_allowed", "{refused}");
        assert!(!asking(cx), "the dialog closed");
        let check = ask(Ask::Check { pid: PID }, NOTEPAD, cx)
            .try_recv()
            .unwrap();
        assert_eq!(check["error"]["kind"], "not_allowed");
    }

    #[gpui::test]
    fn deny_refuses_and_grants_nothing(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask(request(), NOTEPAD, cx);
        assert!(asking(cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let refused = answer.try_recv().unwrap();
        assert_eq!(refused["error"]["kind"], "not_allowed", "{refused}");
        let check = ask(Ask::Check { pid: PID }, NOTEPAD, cx)
            .try_recv()
            .unwrap();
        assert_eq!(check["error"]["kind"], "not_allowed");
    }

    #[gpui::test]
    fn the_dialog_labels_and_trims_what_the_agent_sent(cx: &mut TestAppContext) {
        let cx = window(cx);
        let long = "x".repeat(gentle_core::screen::REASON_MAX * 2);
        let sent = Ask::Request {
            pid: PID,
            title: "Invoice\nC:\\Windows\\System32\\cmd.exe\u{202E}".into(),
            reason: Some(format!("fill\nin {long}")),
        };
        let _ = ask(sent, NOTEPAD, cx);
        let lines = cx.update(|_, cx| description(cx));
        assert!(
            lines
                .iter()
                .any(|l| l == r"Window: Invoice C:\Windows\System32\cmd.exe"),
            "{lines:?}"
        );
        let reason = lines
            .iter()
            .find(|l| l.contains("fill in"))
            .expect("the reason shows");
        assert!(
            reason.chars().count() <= gentle_core::screen::REASON_MAX + 20,
            "{reason}"
        );
        assert!(lines.iter().all(|l| !l.contains('\n')), "{lines:?}");
        assert!(
            lines
                .iter()
                .all(|l| !l.contains("every window of explorer"))
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();

        // A program that runs many unrelated windows says so.
        let _ = ask(request(), r"C:\Windows\explorer.exe", cx);
        let lines = cx.update(|_, cx| description(cx));
        assert!(
            lines.iter().any(|l| l.contains("every window of explorer")),
            "{lines:?}"
        );
    }

    #[gpui::test]
    fn the_switch_is_read_once_at_startup(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("gs-screen-switch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"screen":{"userApps":false}}"#).unwrap();
        cx.update(|cx| init_from(Some(&path), cx));
        // An agent writes the file afterwards: nothing changes until a
        // restart.
        std::fs::write(&path, r#"{"screen":{"userApps":true}}"#).unwrap();
        assert!(!cx.update(|cx| enabled(cx)));
        cx.update(|cx| init_from(Some(&path), cx));
        assert!(cx.update(|cx| enabled(cx)), "read again at the next start");
        cx.update(|cx| init_from(None, cx));
        assert!(!cx.update(|cx| enabled(cx)), "off without a settings file");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[gpui::test]
    fn never_driven_programs_and_the_switch_off_ask_nobody(cx: &mut TestAppContext) {
        let cx = window(cx);
        for path in [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Windows\System32\consent.exe",
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows\System32\ApplicationFrameHost.exe",
        ] {
            let refused = ask(request(), path, cx).try_recv().unwrap();
            assert_eq!(refused["error"]["kind"], "not_allowed", "{path}: {refused}");
            assert!(!asking(cx), "{path}");
        }
        // Polymate's own process, whatever its executable.
        let own = Ask::Request {
            pid: std::process::id(),
            title: String::new(),
            reason: None,
        };
        let refused = ask(own, NOTEPAD, cx).try_recv().unwrap();
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Polymate itself")
        );
        // A process whose program can't be read.
        let (reply, unknown) = std::sync::mpsc::channel();
        cx.update(|window, cx| answer_for(request(), None, reply, window, cx));
        assert_eq!(unknown.try_recv().unwrap()["error"]["kind"], "not_allowed");

        cx.update(|_, cx| cx.global_mut::<Access>().enabled = false);
        let off = ask(request(), NOTEPAD, cx).try_recv().unwrap();
        assert!(
            off["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Agents can use your apps")
        );
        assert!(!asking(cx));
    }

    #[gpui::test]
    fn turning_the_switch_off_while_asking_grants_nothing(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask(request(), NOTEPAD, cx);
        assert!(asking(cx));
        // A second request waits for the first.
        let busy = ask(request(), r"C:\Windows\mspaint.exe", cx)
            .try_recv()
            .unwrap();
        assert_eq!(busy["error"]["kind"], "busy");
        cx.update(|_, cx| cx.global_mut::<Access>().enabled = false);
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "not_allowed");
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
    }

    /// Ask the user to accept an action; the answer, if there is one
    /// already.
    fn ask_action(
        confirm: Confirm,
        within: Duration,
        cx: &mut VisualTestContext,
    ) -> std::sync::mpsc::Receiver<bool> {
        let (reply, answer) = std::sync::mpsc::channel();
        cx.update(|window, cx| super::confirm(confirm, within, reply, window, cx));
        cx.run_until_parked();
        answer
    }

    fn send_it() -> Confirm {
        Confirm {
            title: "Click Send in Mail?".into(),
            lines: vec!["To: ana@example.com".into()],
            accept: "Click Send".into(),
        }
    }

    const MINUTE: Duration = Duration::from_secs(60);

    #[gpui::test]
    fn an_action_is_accepted_only_by_a_click_after_a_moment(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask_action(send_it(), MINUTE, cx);
        assert!(asking(cx), "the user is asked");
        // A click already on its way as the dialog shows.
        click_allow(cx);
        assert!(answer.try_recv().is_err(), "accepted at once");
        // Nor while Polymate is behind another window.
        cx.deactivate_window();
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        click_allow(cx);
        assert!(
            answer.try_recv().is_err(),
            "the bringing-forward click accepted"
        );
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(answer.try_recv(), Ok(true));
        assert!(!asking(cx), "the dialog closed");
        assert!(
            cx.update(|_, cx| grants(cx).is_empty()),
            "one action is no grant"
        );
    }

    #[gpui::test]
    fn keys_never_accept_an_action(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask_action(send_it(), MINUTE, cx);
        cx.simulate_keystrokes("enter");
        wait_for_allow(cx);
        // Enter and Space on the accept button itself, too.
        cx.simulate_keystrokes("enter space tab enter space tab enter space tab enter space");
        cx.run_until_parked();
        assert_ne!(answer.try_recv(), Ok(true), "a key accepted it");
    }

    #[gpui::test]
    fn escape_refuses_an_action(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask_action(send_it(), MINUTE, cx);
        wait_for_allow(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(answer.try_recv(), Ok(false));
        assert!(!asking(cx));
    }

    #[gpui::test]
    fn an_action_nobody_answers_is_refused_in_time(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = ask_action(send_it(), Duration::from_secs(20), cx);
        cx.executor().advance_clock(Duration::from_secs(19));
        cx.run_until_parked();
        assert!(answer.try_recv().is_err(), "there was still time");
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(answer.try_recv(), Ok(false));
        assert!(!asking(cx), "the dialog closed");
    }

    #[gpui::test]
    fn one_question_is_asked_at_a_time(cx: &mut TestAppContext) {
        let cx = window(cx);
        let first = ask_action(send_it(), MINUTE, cx);
        let second = ask_action(send_it(), MINUTE, cx);
        assert_eq!(second.try_recv(), Ok(false));
        let app = ask(request(), NOTEPAD, cx).try_recv().unwrap();
        assert_eq!(app["error"]["kind"], "busy", "{app}");
        assert!(first.try_recv().is_err(), "the first is still open");
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(first.try_recv(), Ok(true));

        // And the other way round.
        let app = ask(request(), NOTEPAD, cx);
        let action = ask_action(send_it(), MINUTE, cx);
        assert_eq!(action.try_recv(), Ok(false));
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(app.try_recv().unwrap()["ok"]["granted"], true);
    }

    #[gpui::test]
    fn cancelling_refuses_whatever_is_asked(cx: &mut TestAppContext) {
        let cx = window(cx);
        let cancel = |cx: &mut VisualTestContext| {
            cx.cx.update(super::cancel);
            cx.run_until_parked();
        };
        let answer = ask_action(send_it(), MINUTE, cx);
        cancel(cx);
        assert_eq!(answer.try_recv(), Ok(false));
        assert!(!asking(cx), "the dialog closed");
        // Nothing pending: nothing happens.
        cancel(cx);

        let app = ask(request(), NOTEPAD, cx);
        cancel(cx);
        assert_eq!(app.try_recv().unwrap()["error"]["kind"], "not_allowed");
        assert!(!asking(cx));
        assert!(cx.cx.update(|cx| grants(cx).is_empty()));
    }

    #[gpui::test]
    fn stop_takes_back_apps_and_leaves_a_pending_action(cx: &mut TestAppContext) {
        let cx = window(cx);
        let app = ask(request(), NOTEPAD, cx);
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(app.try_recv().unwrap()["ok"]["granted"], true);
        let answer = ask_action(send_it(), MINUTE, cx);
        cx.update(|_, cx| stop(cx));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
        assert!(asking(cx) && answer.try_recv().is_err());
    }

    #[gpui::test]
    fn an_action_s_lines_are_single_and_short(cx: &mut TestAppContext) {
        let cx = window(cx);
        let confirm = Confirm {
            lines: vec![
                "Type:\nhello\u{202E}there\t!".into(),
                "x".repeat(900),
                "\n".into(),
            ],
            ..send_it()
        };
        let _answer = ask_action(confirm, MINUTE, cx);
        let lines = cx.update(|_, cx| description(cx));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0], "Type: hello there !");
        assert_eq!(lines[1].chars().count(), 300);
    }

    const CHROME: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";

    /// `question`, as Polydrive asks it with `token`.
    fn vouched(token: &str, question: Ask) -> Ask {
        Ask::Polydrive {
            token: Token(token.into()),
            question: Box::new(question),
        }
    }

    fn token(cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| polydrive_token(cx))
    }

    fn browsers(on: bool, cx: &mut VisualTestContext) {
        cx.update(|_, cx| set_polydrive_browsers(on, cx));
        cx.run_until_parked();
    }

    /// `ask` about Chrome is refused at once, with nobody asked.
    fn refused(ask: Ask, cx: &mut VisualTestContext) {
        let answer = ask_about(ask, CHROME, cx);
        assert_eq!(answer["error"]["kind"], "not_allowed", "{answer}");
        assert!(!asking(cx));
    }

    fn ask_about(sent: Ask, path: &str, cx: &mut VisualTestContext) -> Value {
        ask(sent, path, cx).try_recv().expect("an answer at once")
    }

    #[gpui::test]
    fn polydrive_s_token_is_made_once_per_run_and_its_browsers_start_off(cx: &mut TestAppContext) {
        let cx = window(cx);
        let first = token(cx);
        assert!(first.len() >= 32, "{first}");
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
        assert_eq!(token(cx), first, "one token per run");
        assert!(!cx.update(|_, cx| polydrive_browsers(cx)), "off by default");
    }

    #[gpui::test]
    fn the_user_s_browser_is_refused_without_polydrive_s_token(cx: &mut TestAppContext) {
        let cx = window(cx);
        let right = token(cx);
        browsers(true, cx);
        // No token: any agent, as before.
        refused(request(), cx);
        refused(Ask::Check { pid: PID }, cx);
        // A wrong one, one cut short, an empty one.
        for wrong in [
            "0".repeat(right.len()),
            right[1..].to_string(),
            String::new(),
        ] {
            refused(vouched(&wrong, request()), cx);
            refused(vouched(&wrong, Ask::Check { pid: PID }), cx);
        }
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
    }

    #[gpui::test]
    fn the_user_s_browser_is_refused_with_polydrive_s_switch_off(cx: &mut TestAppContext) {
        let cx = window(cx);
        let right = token(cx);
        refused(vouched(&right, request()), cx);
        refused(vouched(&right, Ask::Check { pid: PID }), cx);
        // On, then off again.
        browsers(true, cx);
        browsers(false, cx);
        refused(vouched(&right, request()), cx);
    }

    #[gpui::test]
    fn polydrive_asks_once_for_the_browser_and_has_it_for_the_session(cx: &mut TestAppContext) {
        let cx = window(cx);
        let right = token(cx);
        browsers(true, cx);
        refused(vouched(&right, Ask::Check { pid: PID }), cx);

        let answer = ask(vouched(&right, request()), CHROME, cx);
        assert!(asking(cx), "the user is asked");
        let lines = cx.update(|_, cx| description(cx));
        let warning = cx.update(|_, cx| {
            crate::shared::language::text(cx, "screen.access.browser").replace("{}", "chrome")
        });
        assert!(lines.contains(&warning), "{lines:?}");
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(answer.try_recv().unwrap()["ok"]["granted"], true);

        let now = ask_about(vouched(&right, Ask::Check { pid: PID }), CHROME, cx);
        assert_eq!(now["ok"]["granted"], true, "{now}");
        // Not asked again this session.
        let again = ask_about(vouched(&right, request()), CHROME, cx);
        assert_eq!(again["ok"]["granted"], true, "{again}");
        assert!(!asking(cx));
        // Other agents still only see it.
        refused(Ask::Check { pid: PID }, cx);
        refused(
            vouched(&"0".repeat(right.len()), Ask::Check { pid: PID }),
            cx,
        );
    }

    #[gpui::test]
    fn turning_polydrive_s_browsers_off_takes_the_browser_back(cx: &mut TestAppContext) {
        let cx = window(cx);
        let right = token(cx);
        browsers(true, cx);
        for (sent, path) in [(request(), NOTEPAD), (vouched(&right, request()), CHROME)] {
            let answer = ask(sent, path, cx);
            wait_for_allow(cx);
            click_allow(cx);
            assert_eq!(answer.try_recv().unwrap()["ok"]["granted"], true, "{path}");
        }
        assert_eq!(cx.update(|_, cx| grants(cx).len()), 2);
        browsers(false, cx);
        refused(vouched(&right, Ask::Check { pid: PID }), cx);
        let kept: Vec<String> = cx.update(|_, cx| grants(cx).into_iter().map(|g| g.path).collect());
        assert_eq!(kept, [NOTEPAD], "only the browser goes");
        // On again: asked again.
        browsers(true, cx);
        refused(vouched(&right, Ask::Check { pid: PID }), cx);
    }

    #[gpui::test]
    fn turning_polydrive_s_browsers_off_while_asking_grants_nothing(cx: &mut TestAppContext) {
        let cx = window(cx);
        let right = token(cx);
        browsers(true, cx);
        let answer = ask(vouched(&right, request()), CHROME, cx);
        assert!(asking(cx));
        browsers(false, cx);
        wait_for_allow(cx);
        click_allow(cx);
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "not_allowed");
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
    }

    #[gpui::test]
    fn polydrive_s_token_opens_no_other_list(cx: &mut TestAppContext) {
        let cx = window(cx);
        let right = token(cx);
        browsers(true, cx);
        for path in [
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            r"C:\Program Files\1Password\app\8\1Password.exe",
            r"C:\Windows\System32\consent.exe",
            r"C:\Windows\System32\SystemSettings.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal\WindowsTerminal.exe",
            r"C:\Users\a\AppData\Local\Programs\Microsoft VS Code\Code.exe",
        ] {
            for sent in [request(), Ask::Check { pid: PID }] {
                let answer = ask_about(vouched(&right, sent), path, cx);
                assert_eq!(answer["error"]["kind"], "not_allowed", "{path}: {answer}");
                assert!(!asking(cx), "{path}");
            }
        }
        // Polymate's own process, whatever its executable.
        let own = Ask::Request {
            pid: std::process::id(),
            title: String::new(),
            reason: None,
        };
        let answer = ask_about(vouched(&right, own), CHROME, cx);
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Polymate itself"),
            "{answer}"
        );
        // A question wrapped twice.
        refused(vouched(&right, vouched(&right, request())), cx);
        // "Agents can use your apps" off: the browser too.
        cx.update(|_, cx| cx.global_mut::<Access>().enabled = false);
        refused(vouched(&right, request()), cx);
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
    }
}
