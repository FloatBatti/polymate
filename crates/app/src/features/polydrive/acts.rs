//! Running one action of live Poly: find out what it hits, let
//! [`polydrive::review`] decide, ask the person where it says so, do it, and
//! say how it went with a picture of the result, which saves the engine a
//! step.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use gentle_core::polydrive::{self, Action, Facts, PAGE, Step, Verdict, Why};
use gpui_kit::{App, AsyncApp};
use serde_json::{Value, json};

use super::apps::{self, Installed};
use super::hands::{self, OpenWindow, Refused};
use super::{Line, add, current, find_app, live, problem};
use crate::features::screen::access;
use crate::features::windows;
use crate::shared::language;

/// How long the person has to accept an action.
const CONFIRM_WITHIN: Duration = Duration::from_secs(90);

/// How long an app gets to show its window, and how often that is looked at.
const OPENS_WITHIN: Duration = Duration::from_secs(8);
const OPENS_STEP: Duration = Duration::from_millis(300);

/// How often an answer is looked for.
const POLL: Duration = Duration::from_millis(50);

/// What a dialog can show of an action: longer ones are refused, so nobody
/// accepts what they can't read.
const DIALOG_LINE: usize = 200;
const DIALOG_LINES: usize = 12;

const REFUSED_BY_PERSON: &str = "the person said no: don't try it another way";
const NO_PAGE: &str = "no page is open: use web_search or web_open first";

/// What the engine is told after an action.
pub struct Outcome {
    pub text: String,
    /// A PNG.
    pub picture: Option<Vec<u8>>,
}

impl From<String> for Outcome {
    fn from(text: String) -> Self {
        Self {
            text,
            picture: None,
        }
    }
}

impl From<&str> for Outcome {
    fn from(text: &str) -> Self {
        text.to_string().into()
    }
}

impl From<Refused> for Outcome {
    fn from(refused: Refused) -> Self {
        format!("not done ({}): {}", refused.kind, refused.message).into()
    }
}

pub async fn run(session: u64, step: Step, cx: &mut AsyncApp) -> Outcome {
    let done = match &step.action {
        Action::Say { .. } => Ok("".into()),
        Action::OpenApp { name } => open_app(session, &step, name, cx).await,
        Action::Windows => Ok(windows_now(cx).await.into()),
        Action::Look { window } => look(session, *window, "", cx).await,
        Action::Click { window, .. }
        | Action::Type { window, .. }
        | Action::Key { window, .. }
        | Action::Scroll { window, .. } => input(session, &step, *window, cx).await,
        Action::WebSearch { .. }
        | Action::WebOpen { .. }
        | Action::WebRead
        | Action::WebClick { .. }
        | Action::WebFill { .. }
        | Action::WebScroll { .. } => page(session, &step, cx).await,
        Action::NewTask { prompt } => new_task(session, &step, prompt, cx).await,
    };
    done.unwrap_or_else(|not_done| not_done)
}

/// `work` off the main thread, with the session's stop flag.
async fn blocking<T: Send + 'static>(
    cx: &mut AsyncApp,
    work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
) -> T {
    let cancel: Arc<AtomicBool> = cx.update(|cx| live(cx).cancel.clone());
    cx.background_executor()
        .spawn(async move { work(&cancel) })
        .await
}

/// The person's click on a dialog that says what would happen.
async fn confirmed(session: u64, why: Why, what: Vec<String>, cx: &mut AsyncApp) -> bool {
    let (reply, answer) = std::sync::mpsc::channel();
    cx.update(|cx| {
        if !current(session, cx) {
            return;
        }
        live(cx).asking = true;
        let Some(target) = windows::active(cx) else {
            return;
        };
        let reason = match why {
            Why::Risky => language::text(cx, "polydrive.why.risky"),
            Why::Unknown => language::text(cx, "polydrive.why.unknown"),
            Why::Keys => language::text(cx, "polydrive.why.keys"),
            Why::Typing => language::text(cx, "polydrive.why.typing"),
            Why::Opens => language::text(cx, "polydrive.why.opens"),
            Why::Address => language::text(cx, "polydrive.why.address"),
            Why::Task => language::text(cx, "polydrive.why.task"),
            Why::Code => language::text(cx, "polydrive.why.code"),
        };
        let confirm = access::Confirm {
            title: language::text(cx, "polydrive.confirm"),
            lines: what.into_iter().chain([reason]).collect(),
            accept: language::text(cx, "polydrive.accept"),
        };
        let _ = target.window.update(cx, |_, window, cx| {
            access::confirm(confirm, CONFIRM_WITHIN, reply, window, cx)
        });
    });
    // A dialog that never showed dropped the sender: a no.
    let accepted = received(&answer, CONFIRM_WITHIN, cx).await.unwrap_or(false);
    cx.update(|cx| live(cx).asking = false);
    accepted
}

/// What arrives on `answer`, without holding a thread; `None` when its
/// sender went away or `within` passed.
async fn received<T>(answer: &Receiver<T>, within: Duration, cx: &mut AsyncApp) -> Option<T> {
    let mut waited = Duration::ZERO;
    loop {
        match answer.try_recv() {
            Ok(value) => return Some(value),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) if waited >= within => return None,
            Err(TryRecvError::Empty) => {}
        }
        cx.background_executor().timer(POLL).await;
        waited += POLL;
    }
}

/// `text` as a dialog's lines, or `None` when it wouldn't fit whole.
fn dialog_lines(text: &str) -> Option<Vec<String>> {
    let lines: Vec<String> = text
        .lines()
        .flat_map(|line| {
            let chars: Vec<char> = line.chars().collect();
            chars
                .chunks(DIALOG_LINE)
                .map(|part| part.iter().collect())
                .collect::<Vec<String>>()
        })
        .collect();
    (lines.len() <= DIALOG_LINES).then_some(lines)
}

/// What `step` may do, with the person's hardcore choice.
fn review(step: &Step, facts: &Facts, cx: &mut AsyncApp) -> Verdict {
    polydrive::review_with(step, facts, cx.update(|cx| super::hardcore(cx)))
}

/// Let `verdict` through, after the person's click if it needs one; `what`
/// is what the dialog says would happen.
async fn allowed(
    session: u64,
    verdict: Verdict,
    what: impl FnOnce(&App) -> String,
    cx: &mut AsyncApp,
) -> Result<(), Outcome> {
    if verdict == Verdict::Run {
        return Ok(());
    }
    let described = cx.update(|cx| what(cx));
    // What didn't happen goes to the log too.
    let logged = |key: &'static str, cx: &mut AsyncApp| {
        cx.update(|cx| {
            if current(session, cx) {
                let line = fill(language::text(cx, key), &[described.as_str()]);
                add(Line::Problem(line), cx);
            }
        });
    };
    match verdict {
        Verdict::Run => Ok(()),
        Verdict::Refuse(why) => {
            logged("polydrive.log.refused", cx);
            Err(format!("not done: {why}").into())
        }
        Verdict::Confirm(why) => {
            let Some(what) = dialog_lines(&described) else {
                logged("polydrive.log.refused", cx);
                return Err("not done: too long to show the person; make it shorter".into());
            };
            if confirmed(session, why, what, cx).await {
                Ok(())
            } else {
                logged("polydrive.log.declined", cx);
                Err(REFUSED_BY_PERSON.into())
            }
        }
    }
}

/// `text` with each `{}` filled in order.
fn fill(text: String, values: &[&str]) -> String {
    let mut values = values.iter();
    let mut parts = text.split("{}");
    let mut filled = parts.next().unwrap_or_default().to_string();
    for part in parts {
        filled.push_str(values.next().copied().unwrap_or_default());
        filled.push_str(part);
    }
    filled
}

/// Show in the conversation what was done.
fn did(session: u64, what: impl FnOnce(&App) -> String, cx: &mut AsyncApp) {
    cx.update(|cx| {
        if current(session, cx) {
            let text = what(cx);
            add(Line::Did(text), cx);
        }
    });
}

// ── Apps and windows ────────────────────────────────────────────────────────

/// The open windows, as the engine reads them.
pub async fn windows_now(cx: &mut AsyncApp) -> String {
    match blocking(cx, hands::windows).await {
        Ok(list) => format!(
            "open windows, frontmost first (id · app · title):\n{}",
            hands::describe(&list)
        ),
        Err(refused) => refused.message,
    }
}

async fn find(id: u64, cx: &mut AsyncApp) -> Result<OpenWindow, Outcome> {
    blocking(cx, hands::windows)
        .await?
        .into_iter()
        .find(|w| w.id == id)
        .ok_or_else(|| "no window has that id any more: list them again".into())
}

/// `window`'s picture, after `said`.
async fn look(
    session: u64,
    window: u64,
    said: &str,
    cx: &mut AsyncApp,
) -> Result<Outcome, Outcome> {
    let found = find(window, cx).await?;
    let title = format!("{} · {} · {}", found.id, found.app, found.title);
    let picture = blocking(cx, move |cancel| hands::picture(&found, cancel)).await?;
    cx.update(|cx| {
        if current(session, cx) {
            live(cx).window = Some(window);
            live(cx).scales.insert(window, picture.scale);
        }
    });
    Ok(Outcome {
        text: format!("{said}\nthis is window {title}").trim().to_string(),
        picture: Some(picture.png),
    })
}

/// Open an installed app; the note tells the engine.
pub async fn open(app: &Installed, cx: &mut AsyncApp) -> Result<String, String> {
    let opening = app.clone();
    if let Err(error) = blocking(cx, move |_| apps::open(&opening)).await {
        return Err(cx.update(|cx| {
            fill(
                language::text(cx, "polydrive.open_failed"),
                &[&app.name, &error],
            )
        }));
    }
    cx.update(|cx| {
        let text = fill(language::text(cx, "polydrive.did.open"), &[&app.name]);
        add(Line::Did(text), cx);
    });
    Ok(format!("opened the app {}", app.name))
}

async fn open_app(
    session: u64,
    step: &Step,
    name: &str,
    cx: &mut AsyncApp,
) -> Result<Outcome, Outcome> {
    let Some(app) = cx.update(|cx| find_app(name, true, cx)) else {
        return Err(format!("no single installed app is called {name}").into());
    };
    // What counts is the app that would open, not what the engine called it.
    let real = Step {
        action: Action::OpenApp {
            name: app.name.clone(),
        },
        effect: step.effect.clone(),
    };
    let verdict = review(&real, &Facts::default(), cx);
    let what = |cx: &App| fill(language::text(cx, "polydrive.did.open"), &[&app.name]);
    allowed(session, verdict, what, cx).await?;
    let before: Vec<u64> = blocking(cx, hands::windows)
        .await
        .map(|list| list.iter().map(|w| w.id).collect())
        .unwrap_or_default();
    let note = open(&app, cx).await?;
    let mut waited = Duration::ZERO;
    while waited < OPENS_WITHIN && cx.update(|cx| current(session, cx)) {
        cx.background_executor().timer(OPENS_STEP).await;
        waited += OPENS_STEP;
        let Ok(list) = blocking(cx, hands::windows).await else {
            continue;
        };
        if let Some(new) = list.iter().find(|w| !before.contains(&w.id)) {
            return look(session, new.id, &note, cx).await;
        }
    }
    let list = windows_now(cx).await;
    Ok(format!("{note}; it showed no new window\n{list}").into())
}

/// "Scroll down": the window last used, else the one in front.
pub async fn scroll_front(session: u64, dy: f64, cx: &mut AsyncApp) -> Result<String, String> {
    let list = blocking(cx, hands::windows)
        .await
        .map_err(|refused| refused.message)?;
    let last = cx.update(|cx| live(cx).window);
    let Some(window) = last
        .and_then(|id| list.iter().find(|w| w.id == id))
        .or(list.first())
        .cloned()
    else {
        return Err(cx.update(|cx| language::text(cx, "polydrive.no_window")));
    };
    // `approve` already said it when the switch is off.
    if let Err(refused) = approve(session, window.id, cx).await {
        let off = cx.update(|cx| !access::enabled(cx));
        return Err(if off { String::new() } else { refused.text });
    }
    let op = json!({"op": "scroll", "window": window.id, "dy": dy});
    blocking(cx, move |cancel| hands::screen(op, cancel))
        .await
        .map_err(|refused| refused.message)?;
    cx.update(|cx| {
        if current(session, cx) {
            live(cx).window = Some(window.id);
        }
    });
    Ok(format!("scrolled window {} by {dy}", window.id))
}

/// The person's approval for the window's app, this session: asked with
/// `gentle-screen request`, which answers at once when they already gave it.
async fn approve(session: u64, window: u64, cx: &mut AsyncApp) -> Result<(), Outcome> {
    let reason: String = cx.update(|cx| {
        super::log::session(cx)
            .iter()
            .rev()
            .find_map(|line| match line {
                Line::Person(said) => Some(said.chars().take(200).collect()),
                _ => None,
            })
            .unwrap_or_default()
    });
    let op = json!({"op": "request", "window": window, "reason": reason});
    cx.update(|cx| live(cx).asking = true);
    let approved = blocking(cx, move |cancel| hands::screen(op, cancel)).await;
    cx.update(|cx| live(cx).asking = false);
    let Err(refused) = approved else {
        return Ok(());
    };
    cx.update(|cx| {
        if current(session, cx) && !access::enabled(cx) {
            problem(language::text(cx, "polydrive.apps_off"), cx);
        }
    });
    Err(refused.into())
}

/// Click, type, press or scroll in an app's window.
async fn input(
    session: u64,
    step: &Step,
    window: u64,
    cx: &mut AsyncApp,
) -> Result<Outcome, Outcome> {
    let found = find(window, cx).await?;
    approve(session, window, cx).await?;
    let Some(scale) = cx.update(|cx| live(cx).scales.get(&window).copied()) else {
        // Nothing was seen there yet: coordinates would be a guess.
        let said = "not done: look at the window first; here it is";
        return look(session, window, said, cx).await;
    };
    let inspect = match &step.action {
        Action::Click { x, y, .. } => {
            Some(json!({"op": "inspect", "window": window, "x": x * scale, "y": y * scale}))
        }
        Action::Type { .. } => Some(json!({"op": "inspect", "window": window})),
        _ => None,
    };
    let seen = match inspect {
        Some(op) => blocking(cx, move |cancel| hands::screen(op, cancel)).await?,
        None => Value::Null,
    };
    let pid = found.pid;
    let program = blocking(cx, move |_| crate::features::screen::program(pid)).await;
    let facts = facts(&seen, program.map(|program| program.name));
    // Where a nameless control sits, only to describe it to the person.
    let context = seen["element"]["context"].as_str().map(str::to_string);
    let verdict = review(step, &facts, cx);
    let what = |cx: &App| describe(&step.action, &facts, context.as_deref(), &found, cx);
    allowed(session, verdict, what, cx).await?;
    let Some(op) = command(step, &facts, scale) else {
        return Err("not an input action".into());
    };
    let at = match &step.action {
        Action::Click { x, y, .. } => Some((found.x + x * scale, found.y + y * scale)),
        _ => None,
    };
    if !hands_off(session, at, cx).await {
        cx.update(|cx| live(cx).took_over = true);
        return Err(TOOK_OVER.into());
    }
    blocking(cx, move |cancel| hands::screen(op, cancel)).await?;
    did(session, what, cx);
    // The window may have closed with it (a dialog's button).
    match look(session, window, "done", cx).await {
        Ok(outcome) => Ok(outcome),
        Err(_) => Ok(format!("done\n{}", windows_now(cx).await).into()),
    }
}

/// What the engine is told when the person's mouse took over.
const TOOK_OVER: &str = "not done: the person moved the mouse and took over; stop";

/// Show where the click lands (`at`, in the screen's pixels) for a moment,
/// watching the mouse meanwhile: false when the person moved it, which
/// takes over. A stop also ends the wait.
async fn hands_off(session: u64, at: Option<(f64, f64)>, cx: &mut AsyncApp) -> bool {
    let before = super::pointer::mouse();
    let shown = match at {
        Some(at) => cx.update(|cx| super::pointer::show(at, cx)),
        None => None,
    };
    let mut waited = std::time::Duration::ZERO;
    let mut still = true;
    while waited < super::pointer::AHEAD {
        cx.background_executor().timer(super::pointer::STEP).await;
        waited += super::pointer::STEP;
        if !cx.update(|cx| super::current(session, cx)) {
            break;
        }
        if super::pointer::moved(before, super::pointer::mouse()) {
            still = false;
            break;
        }
    }
    cx.update(|cx| super::pointer::hide(shown, cx));
    still && cx.update(|cx| super::current(session, cx))
}

/// What `gentle-screen inspect` said. Only the control's own name counts:
/// a blank one is none, and a parent's (`context`) never stands for it.
fn facts(seen: &Value, program: Option<String>) -> Facts {
    let text = |value: &Value| value.as_str().map(str::to_string);
    Facts {
        program,
        name: text(&seen["element"]["name"]).filter(|name| !name.trim().is_empty()),
        role: text(&seen["element"]["role"]),
        editable: seen["focus"]["editable"].as_bool(),
        said: String::new(),
    }
}

/// The `gentle-screen` operation of an input action. What was reviewed is
/// checked again there: the control's name, or that a text field has the
/// focus.
fn command(step: &Step, facts: &Facts, scale: f64) -> Option<Value> {
    Some(match &step.action {
        Action::Click {
            window,
            x,
            y,
            button,
            count,
        } => {
            let mut op = json!({
                "op": "click", "window": window, "x": x * scale, "y": y * scale,
                "button": button, "count": count,
            });
            if let Some(name) = &facts.name {
                op["expect"] = json!(name);
            }
            op
        }
        Action::Type { window, text } => json!({
            "op": "type", "window": window, "text": text,
            "editable": facts.editable == Some(true),
        }),
        Action::Key { window, keys } => json!({"op": "key", "window": window, "keys": keys}),
        Action::Scroll { window, dy } => json!({"op": "scroll", "window": window, "dy": dy}),
        _ => return None,
    })
}

/// An action in the person's words, for the dialog and the conversation.
/// `context` is where a nameless control sits (its nearest named parent).
fn describe(
    action: &Action,
    facts: &Facts,
    context: Option<&str>,
    window: &OpenWindow,
    cx: &App,
) -> String {
    let app = window.app.as_str();
    match action {
        Action::Click { .. } => match facts.name.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => fill(language::text(cx, "polydrive.did.click"), &[name, app]),
            None => match context.filter(|context| !context.trim().is_empty()) {
                Some(context) => fill(
                    language::text(cx, "polydrive.did.click_within"),
                    &[context, app],
                ),
                None => fill(language::text(cx, "polydrive.did.click_unknown"), &[app]),
            },
        },
        Action::Type { text, .. } => fill(language::text(cx, "polydrive.did.type"), &[text, app]),
        Action::Key { keys, .. } => fill(language::text(cx, "polydrive.did.key"), &[keys, app]),
        _ => fill(language::text(cx, "polydrive.did.scroll"), &[app]),
    }
}

// ── Pages, in the app's own browser ─────────────────────────────────────────

/// Run a `gentle-browser` operation in the window that shows live Poly's
/// page, else the one in front.
async fn browse(op: Value, cx: &mut AsyncApp) -> Result<Value, Outcome> {
    let wait = gentle_core::browser::answer_within(&op);
    let (reply, answer) = std::sync::mpsc::channel();
    cx.update(|cx| {
        let Some(target) = windows::target_for_browser(&op, cx) else {
            return;
        };
        let _ = target.window.update(cx, |_, window, cx| {
            target
                .workspace
                .update(cx, |w, cx| w.browser_request(op, reply, window, cx))
        });
    });
    let Some(answer) = received(&answer, wait, cx).await else {
        return Err("the browser gave no answer".into());
    };
    match answer.get("error").filter(|error| !error.is_null()) {
        Some(error) => Err(format!(
            "not done: {}",
            error["message"].as_str().unwrap_or_default()
        )
        .into()),
        None => Ok(answer["ok"].clone()),
    }
}

/// The address a search opens, with `query` escaped.
fn search(query: &str) -> String {
    let escaped: String = query
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect();
    format!("https://duckduckgo.com/?q={escaped}")
}

async fn page(session: u64, step: &Step, cx: &mut AsyncApp) -> Result<Outcome, Outcome> {
    let opens = match &step.action {
        Action::WebSearch { query } => Some((search(query), query.clone())),
        Action::WebOpen { url } => Some((url.clone(), url.clone())),
        _ => None,
    };
    if let Some((address, shown)) = opens {
        return open_page(session, step, address, &shown, cx).await;
    }
    let Some(tab) = cx.update(|cx| live(cx).page.clone()) else {
        return Err(NO_PAGE.into());
    };
    let (target, mut op) = match &step.action {
        Action::WebClick { target } => (target, json!({"action": "click", "target": target})),
        Action::WebFill { target, text } => (
            target,
            json!({"action": "fill", "target": target, "text": text}),
        ),
        Action::WebScroll { dy } => {
            let op = json!({"op": "act", "tab": tab, "action": "scroll", "dy": dy});
            browse(op, cx).await?;
            return read_page(cx).await;
        }
        _ => return read_page(cx).await,
    };
    // As the page is now, not as the engine last read it.
    let entry = outline_entry(&tab, target, cx).await?;
    let facts = Facts {
        name: entry.as_ref().map(|(name, _)| name.clone()),
        role: entry.as_ref().map(|(_, role)| role.clone()),
        ..Facts::default()
    };
    let label = facts.name.clone().unwrap_or_default();
    let what = |cx: &App| match &step.action {
        Action::WebFill { text, .. } => fill(
            language::text(cx, "polydrive.did.web_fill"),
            &[text, &label],
        ),
        _ if label.is_empty() => language::text(cx, "polydrive.did.web_unknown"),
        _ => fill(language::text(cx, "polydrive.did.web_click"), &[&label]),
    };
    let verdict = review(step, &facts, cx);
    let waited = matches!(verdict, Verdict::Confirm(_));
    allowed(session, verdict, what, cx).await?;
    // The page had time to change while the person read the dialog.
    if waited && outline_entry(&tab, target, cx).await? != entry {
        return Err("not done: that element changed meanwhile; read the page again".into());
    }
    op["op"] = json!("act");
    op["tab"] = json!(tab);
    browse(op, cx).await?;
    did(session, what, cx);
    read_page(cx).await
}

async fn open_page(
    session: u64,
    step: &Step,
    address: String,
    shown: &str,
    cx: &mut AsyncApp,
) -> Result<Outcome, Outcome> {
    let facts = Facts {
        said: cx.update(|cx| live(cx).talk.said()),
        ..Facts::default()
    };
    let verdict = review(step, &facts, cx);
    let what = |cx: &App| fill(language::text(cx, "polydrive.did.page"), &[shown]);
    allowed(session, verdict, what, cx).await?;
    let op = json!({"op": "open", "name": PAGE, "url": address, "show": true});
    cx.update(|cx| {
        // Poly's screen would cover the page.
        if let Some(target) = windows::target_for_browser(&op, cx) {
            let _ = target.window.update(cx, |_, window, cx| {
                target
                    .workspace
                    .update(cx, |w, cx| w.leave_polydrive(window, cx))
            });
        }
    });
    let opened = browse(op, cx).await?;
    cx.update(|cx| {
        if current(session, cx) {
            live(cx).page = opened["tab"].as_str().map(str::to_string);
        }
    });
    did(session, what, cx);
    read_page(cx).await
}

async fn outline_entry(
    tab: &str,
    target: &str,
    cx: &mut AsyncApp,
) -> Result<Option<(String, String)>, Outcome> {
    let read = browse(json!({"op": "snapshot", "tab": tab}), cx).await?;
    Ok(polydrive::outline_entry(
        read["tree"].as_str().unwrap_or_default(),
        target,
    ))
}

/// Live Poly's page, as an outline.
async fn read_page(cx: &mut AsyncApp) -> Result<Outcome, Outcome> {
    let Some(tab) = cx.update(|cx| live(cx).page.clone()) else {
        return Err(NO_PAGE.into());
    };
    let read = browse(json!({"op": "snapshot", "tab": tab}), cx).await?;
    Ok(format!(
        "the page now: {} ({})\n{}",
        read["title"].as_str().unwrap_or_default(),
        read["url"].as_str().unwrap_or_default(),
        read["tree"].as_str().unwrap_or_default()
    )
    .into())
}

// ── Coding agents ───────────────────────────────────────────────────────────

/// A new agent tab working on `prompt`, always after the person's click.
async fn new_task(
    session: u64,
    step: &Step,
    prompt: &str,
    cx: &mut AsyncApp,
) -> Result<Outcome, Outcome> {
    let verdict = review(step, &Facts::default(), cx);
    let what = |cx: &App| fill(language::text(cx, "polydrive.did.task"), &[prompt]);
    allowed(session, verdict, what, cx).await?;
    let request = crate::platform::instance::OpenRequest {
        prompt: Some(prompt.to_string()),
        ..Default::default()
    };
    let opened = cx.update(|cx| {
        let target = windows::active(cx)?;
        target
            .window
            .update(cx, |_, window, cx| {
                target.workspace.update(cx, |w, cx| {
                    w.leave_polydrive(window, cx);
                    w.open_request(request, window, cx);
                    w.front_session()
                })
            })
            .ok()?
            .ok()
    });
    let Some(opened) = opened else {
        return Err("no window of Polymate is open".into());
    };
    did(session, what, cx);
    if let Some(tab) = opened {
        cx.update(|cx| super::follow(tab, cx));
    }
    Ok("a new tab is working on it; the person hears when it ends".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(json: &str) -> Step {
        polydrive::parse_reply(json).unwrap()
    }

    /// What was reviewed is what `gentle-screen` is told to expect, in the
    /// window's own pixels.
    #[test]
    fn the_command_checks_again_what_was_reviewed() {
        let seen = json!({
            "element": {"name": "Guardar", "role": "button"},
            "focus": {"editable": true, "role": "edit"},
        });
        let facts = facts(&seen, Some("App".into()));
        let click = step(r#"{"action":"click","window":7,"x":10,"y":20}"#);
        let op = command(&click, &facts, 2.).unwrap();
        assert_eq!((op["x"].as_f64(), op["y"].as_f64()), (Some(20.), Some(40.)));
        assert_eq!(op["expect"], "Guardar");
        let op: gentle_core::screen::Op = serde_json::from_value(op).unwrap();
        assert_eq!(op.input_window(), Some(7));

        let write = step(r#"{"action":"type","window":7,"text":"hola"}"#);
        assert_eq!(command(&write, &facts, 2.).unwrap()["editable"], true);
        // Nothing known: the person accepted it as it is.
        let blind = Facts::default();
        assert!(command(&click, &blind, 1.).unwrap().get("expect").is_none());
        assert_eq!(command(&write, &blind, 1.).unwrap()["editable"], false);
        for other in [
            r#"{"action":"key","window":7,"keys":"tab"}"#,
            r#"{"action":"scroll","window":7,"dy":100}"#,
        ] {
            let op = command(&step(other), &blind, 1.).unwrap();
            assert!(serde_json::from_value::<gentle_core::screen::Op>(op).is_ok());
        }
        assert!(command(&step(r#"{"action":"windows"}"#), &blind, 1.).is_none());
    }

    /// A parent's name only says where a nameless control sits: the click
    /// is unknown and nothing is expected of it.
    #[test]
    fn a_nameless_button_in_a_named_toolbar_is_unknown() {
        let click = step(r#"{"action":"click","window":7,"x":10,"y":20}"#);
        for name in [json!(null), json!(""), json!("  ")] {
            let seen = json!({
                "element": {"name": name, "role": "button", "context": "Format"},
                "focus": {"editable": false, "role": "button"},
            });
            let facts = facts(&seen, Some("App".into()));
            assert_eq!(facts.name, None, "{name}");
            assert_eq!(
                polydrive::review(&click, &facts),
                Verdict::Confirm(Why::Unknown),
                "{name}"
            );
            assert!(command(&click, &facts, 1.).unwrap().get("expect").is_none());
        }
    }

    #[test]
    fn a_search_cannot_change_the_address() {
        assert_eq!(
            search("pan & café?#x"),
            "https://duckduckgo.com/?q=pan%20%26%20caf%C3%A9%3F%23x"
        );
    }
}
