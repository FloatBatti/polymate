//! The user's own apps an agent may use, held by the running app: the
//! "Agents can use your apps" switch (Configuration → Devices, saved in
//! `settings.json` as `screen.userApps`, off by default), the programs the
//! user allowed this session (in memory only, by executable path, gone on
//! quit), the approval dialog `gentle-screen request` shows, and Stop (the
//! title bar's button, or the global key in `hotkey`), which takes every
//! one back.
//!
//! `gentle-screen` asks here (`instance::Incoming::Screen`) before input
//! reaches a window it didn't launch; the app works out the window's
//! program itself from its process, never from what the command says.

use std::sync::mpsc::Sender;

use gentle_core::screen::{Ask, Grant, error, ok, program_kind, user_app};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex};
use gpui_kit::*;
use serde_json::{Value, json};

use super::Program;
use super::hotkey::{self, Hotkey};
use crate::shared::{language, ui};

/// The key in the app's `settings.json`.
const SETTINGS_KEY: &str = "screen";

pub struct Access {
    /// "Agents can use your apps", as the user last set it in this app.
    enabled: bool,
    grants: Vec<Grant>,
    /// The request the approval dialog shows, answered once.
    asking: Option<Asking>,
    /// Held while any app is allowed.
    hotkey: Option<Hotkey>,
}

struct Asking {
    grant: Grant,
    reason: Option<String>,
    title: String,
    reply: Sender<Value>,
}

impl Default for Access {
    fn default() -> Self {
        Self {
            enabled: saved_setting(),
            grants: Vec::new(),
            asking: None,
            hotkey: None,
        }
    }
}

impl Global for Access {}

/// The switch as saved; off when unset or unreadable.
fn saved_setting() -> bool {
    crate::shared::themes::store_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|settings| settings[SETTINGS_KEY]["userApps"] == true)
}

/// "Agents can use your apps".
pub fn enabled(cx: &mut App) -> bool {
    cx.default_global::<Access>().enabled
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

/// Take back every app allowed: input to the user's apps is refused until
/// they allow one again.
pub fn stop(cx: &mut App) {
    let access = cx.default_global::<Access>();
    if access.grants.is_empty() && access.hotkey.is_none() {
        return;
    }
    access.grants.clear();
    access.hotkey = None;
    cx.refresh_windows();
}

/// Answer `gentle-screen`'s `ask` on `reply`: at once for a check; for a
/// request, once the user answers the dialog in `window`.
pub fn answer(ask: Ask, reply: Sender<Value>, window: &mut Window, cx: &mut App) {
    let pid = match &ask {
        Ask::Check { pid } | Ask::Request { pid, .. } => *pid,
    };
    answer_for(ask, super::program(pid), reply, window, cx);
}

/// [`answer`] for a process running `program` (`None`: unknown).
fn answer_for(
    ask: Ask,
    program: Option<Program>,
    reply: Sender<Value>,
    window: &mut Window,
    cx: &mut App,
) {
    match ask {
        Ask::Check { pid } => {
            let _ = reply.send(check(pid, program.as_ref(), cx));
        }
        Ask::Request { pid, title, reason } => {
            request(pid, program, title, reason, reply, window, cx);
        }
    }
}

/// The grant `pid`'s `program` would be, or why it can't be one: never
/// Polymate (this process or its executable), the system's prompts, a
/// password manager, a browser or a terminal.
fn grant_for(pid: u32, program: Option<&Program>) -> Result<Grant, String> {
    let program = program.ok_or_else(|| {
        "can't tell which program that window belongs to, so it can't be approved".to_string()
    })?;
    let own = super::own_path();
    let kind = if pid == std::process::id() {
        gentle_core::screen::Program::Own
    } else {
        program_kind(&program.path, own.as_deref())
    };
    match kind.refusal(&program.name) {
        Some(why) => Err(why),
        None => Ok(Grant {
            path: program.path.clone(),
            name: program.name.clone(),
        }),
    }
}

fn check(pid: u32, program: Option<&Program>, cx: &mut App) -> Value {
    let access = cx.default_global::<Access>();
    let decided = grant_for(pid, program)
        .and_then(|g| user_app(access.enabled, &access.grants, &g.path, &g.name).map(|_| g));
    match decided {
        Ok(grant) => ok(json!({ "granted": true, "app": grant.name })),
        Err(why) => error("not_allowed", why),
    }
}

fn request(
    pid: u32,
    program: Option<Program>,
    title: String,
    reason: Option<String>,
    reply: Sender<Value>,
    window: &mut Window,
    cx: &mut App,
) {
    let grant = match grant_for(pid, program.as_ref()) {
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
    let dialog_up = window.has_active_dialog(cx);
    let access = cx.default_global::<Access>();
    if let Some(stale) = access.asking.take() {
        if dialog_up {
            access.asking = Some(stale);
            let _ = reply.send(error(
                "busy",
                "the user has another request to answer; try again once they did",
            ));
            return;
        }
        // Its dialog went without an answer.
        let _ = stale.reply.send(denied(&stale.grant.name));
    }
    if dialog_up {
        let _ = reply.send(error(
            "busy",
            "Polymate is showing the user another question; try again in a moment",
        ));
        return;
    }
    access.asking = Some(Asking {
        grant,
        reason: reason
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty()),
        title,
        reply,
    });
    window.activate_window();
    cx.activate(true);
    window.open_alert_dialog(cx, |alert, _, cx| {
        let Some(asking) = cx.try_global::<Access>().and_then(|a| a.asking.as_ref()) else {
            return alert;
        };
        let name = asking.grant.name.clone();
        let mut description = asking.grant.path.clone();
        if !asking.title.is_empty() {
            description = format!("{description}\n{}", asking.title);
        }
        if let Some(reason) = &asking.reason {
            description = format!(
                "{description}\n\n{} {reason}",
                language::text(cx, "screen.access.reason")
            );
        }
        description = format!(
            "{description}\n\n{}",
            language::text(cx, "screen.access.warning")
        );
        alert
            .title(language::text(cx, "screen.access.title").replace("{}", &name))
            .description(description)
            .ok_text(language::text(cx, "screen.access.allow"))
            .cancel_text(language::text(cx, "screen.access.deny"))
            .show_cancel(true)
            .on_ok(|_, _, cx| {
                allow(cx);
                true
            })
            .on_close(|_, _, cx| deny(cx))
    });
}

fn denied(name: &str) -> Value {
    error(
        "not_allowed",
        format!("the user said no to agents using {name}; don't ask again unless they bring it up"),
    )
}

/// The user's Allow: the program is theirs to drive until quit or Stop.
fn allow(cx: &mut App) {
    let access = cx.default_global::<Access>();
    let Some(asking) = access.asking.take() else {
        return;
    };
    if !access.enabled {
        let why = user_app(false, &[], &asking.grant.path, &asking.grant.name).unwrap_err();
        let _ = asking.reply.send(error("not_allowed", why));
        return;
    }
    let name = asking.grant.name.clone();
    access.grants.push(asking.grant);
    let _ = asking
        .reply
        .send(ok(json!({ "granted": true, "app": name })));
    if access.hotkey.is_none() {
        let (pressed, presses) = async_channel::unbounded();
        // Tests don't take the key from the machine they run on.
        access.hotkey = if cfg!(test) {
            None
        } else {
            Hotkey::start(pressed)
        };
        if access.hotkey.is_some() {
            cx.spawn(async move |cx| {
                while presses.recv().await.is_ok() {
                    cx.update(stop);
                }
            })
            .detach();
        }
    }
    cx.refresh_windows();
}

/// The dialog closed without Allow.
fn deny(cx: &mut App) {
    if let Some(asking) = cx.default_global::<Access>().asking.take() {
        let _ = asking.reply.send(denied(&asking.grant.name));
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
    // The key only when it's held: another program may own it.
    let held = cx
        .try_global::<Access>()
        .is_some_and(|access| access.hotkey.is_some());
    let tip = match hotkey::LABEL.filter(|_| held) {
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
    use super::{Access, Ask, Program, Value, answer_for, grants, stop};
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Render, Styled as _, TestAppContext,
        VisualTestContext, Window, div,
    };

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
                grants: Vec::new(),
                asking: None,
                hotkey: None,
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
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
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
    fn never_driven_programs_and_the_switch_off_ask_nobody(cx: &mut TestAppContext) {
        let cx = window(cx);
        for path in [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Windows\System32\consent.exe",
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            r"C:\Windows\System32\cmd.exe",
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
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "not_allowed");
        assert!(cx.update(|_, cx| grants(cx).is_empty()));
    }
}
