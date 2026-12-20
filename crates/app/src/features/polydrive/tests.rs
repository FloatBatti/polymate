//! The whole session without a microphone, a model or the machine's windows:
//! what was "heard" arrives as events, the engine is a small script with its
//! answers written down, and `gentle-screen` answers from a list.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use gentle_core::polydrive::Talk;
use gpui_kit::{App, TestAppContext};
use serde_json::{Value, json};

use super::hands::Refused;
use super::*;

thread_local! {
    /// Every operation sent to `gentle-screen`, in order.
    static SENT: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}

/// `gentle-screen`, for this module's tests: one Notepad window, approved.
pub(super) fn screen(op: &Value) -> Option<Result<Value, Refused>> {
    SENT.with_borrow_mut(|sent| sent.push(op.clone()));
    Some(Ok(match op["op"].as_str()? {
        "windows" => json!({"windows": [{
            "window": 7, "pid": u32::MAX, "app": "Notepad", "title": "Untitled",
            "width": 800, "height": 600,
        }]}),
        "request" => json!({"granted": true, "app": "Notepad"}),
        "screenshot" => {
            let count = SENT.with_borrow(Vec::len);
            let name = format!("poly-live-{}-{count}.png", std::process::id());
            let path =
                std::env::temp_dir().join(format!("{:?}-{name}", std::thread::current().id()));
            image::RgbaImage::new(8, 6).save(&path).ok()?;
            json!({"path": path})
        }
        "inspect" => json!({
            "element": {"name": "Delete", "role": "button"},
            "focus": {"editable": true, "role": "edit"},
        }),
        _ => json!({"done": true}),
    }))
}

fn sent(op: &str) -> Vec<Value> {
    SENT.with_borrow(|sent| sent.iter().filter(|o| o["op"] == op).cloned().collect())
}

/// A session listening, whose engine gives `replies` one by one. `None`
/// without Node.js to play the engine.
fn listening_with(replies: &[&str], cx: &mut App) -> Option<()> {
    let node = pi_rpc::find_program("node")?;
    SENT.with_borrow_mut(Vec::clear);
    let script = format!(
        r#"const replies = {};
        require("node:readline").createInterface({{ input: process.stdin }}).on("line", () =>
            console.log(JSON.stringify({{ type: "result", result: replies.shift() ?? "{{}}" }})));"#,
        json!(replies)
    );
    let mut command = std::process::Command::new(node);
    command.args(["-e", &script]);
    let brain = brain::Brain::run(command, false).ok()?;
    *live(cx) = Live {
        session: 1,
        phase: Phase::Listening,
        engine: Some(Engine::Claude {
            cwd: PathBuf::new(),
        }),
        brain: Arc::new(Mutex::new(Some(brain))),
        active: Some(Instant::now()),
        talk: Talk::default(),
        ..Live::default()
    };
    Some(())
}

fn said(id: u64, text: &str, ended: bool) -> Event {
    Event::Heard {
        id,
        text: text.into(),
        ended,
    }
}

fn texts(cx: &mut App) -> Vec<String> {
    lines(cx).iter().map(|l| l.text().to_string()).collect()
}

/// A request runs step by step until the engine answers in words.
#[gpui::test]
fn a_request_runs_its_steps_and_ends_with_the_answer(cx: &mut TestAppContext) {
    let replies = [
        r#"{"action":"look","window":7}"#,
        r#"{"action":"type","window":7,"text":"hola"}"#,
        r#"{"action":"say","text":"Listo."}"#,
    ];
    let Some(()) = cx.update(|cx| listening_with(&replies, cx)) else {
        return;
    };
    // Not over yet: nothing runs.
    cx.update(|cx| on_event(said(1, "escribe hola en el bloc", false), cx));
    cx.run_until_parked();
    assert!(cx.update(|cx| lines(cx).is_empty() && !working(cx)));

    cx.update(|cx| on_event(said(1, "Escribe hola en el bloc de notas.", true), cx));
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(!working(cx));
        let lines = lines(cx);
        assert!(matches!(lines.first(), Some(Line::Person(_))), "{lines:?}");
        assert!(matches!(lines.last(), Some(Line::Poly(said)) if said == "Listo."));
        assert!(lines.iter().any(|line| matches!(line, Line::Did(_))));
    });
    let typed = sent("type");
    assert_eq!(typed.len(), 1);
    assert_eq!(typed[0]["text"], "hola");
    // What was reviewed is checked again by the command.
    assert_eq!(typed[0]["editable"], true);
    assert_eq!(sent("request").len(), 1, "asked through the approval");
}

/// Something that can't be undone never runs on voice alone: with no click
/// on the dialog (here, no window to show it), it doesn't happen.
#[gpui::test]
fn a_risky_click_without_the_persons_click_never_happens(cx: &mut TestAppContext) {
    let replies = [
        r#"{"action":"look","window":7}"#,
        r#"{"action":"click","window":7,"x":2,"y":2}"#,
        r#"{"action":"say","text":"No lo hice."}"#,
    ];
    let Some(()) = cx.update(|cx| listening_with(&replies, cx)) else {
        return;
    };
    cx.update(|cx| on_event(said(1, "borra el archivo, sí, confirmo", true), cx));
    cx.run_until_parked();
    assert_eq!(sent("inspect").len(), 1);
    assert!(sent("click").is_empty());
    assert_eq!(
        cx.update(|cx| texts(cx).last().cloned()),
        Some("No lo hice.".into())
    );
    // The log says what didn't happen.
    assert!(cx.update(|cx| {
        lines(cx)
            .iter()
            .any(|line| matches!(line, Line::Problem(_)))
    }));
}

/// With hardcore on, the same click runs without a question, and the log
/// keeps it.
#[gpui::test]
fn hardcore_clicks_without_asking(cx: &mut TestAppContext) {
    let replies = [
        r#"{"action":"look","window":7}"#,
        r#"{"action":"click","window":7,"x":2,"y":2}"#,
        r#"{"action":"say","text":"Hecho."}"#,
    ];
    let Some(()) = cx.update(|cx| listening_with(&replies, cx)) else {
        return;
    };
    cx.update(|cx| cx.default_global::<Anywhere>().hardcore = true);
    cx.update(|cx| on_event(said(1, "borra el archivo", true), cx));
    cx.run_until_parked();
    assert_eq!(sent("click").len(), 1);
    assert_eq!(sent("click")[0]["expect"], "Delete");
    cx.update(|cx| {
        assert!(lines(cx).iter().any(|line| matches!(line, Line::Did(_))));
        assert_eq!(texts(cx).last().map(String::as_str), Some("Hecho."));
    });
}

/// While words come, they show as they are said, and go once the phrase
/// is heard whole.
#[gpui::test]
fn words_show_while_they_are_said(cx: &mut TestAppContext) {
    let Some(()) = cx.update(|cx| listening_with(&[r#"{"action":"say","text":"Hola."}"#], cx))
    else {
        return;
    };
    cx.update(|cx| {
        on_event(Event::Speech { on: true }, cx);
        on_event(
            Event::Hearing {
                id: 1,
                text: "abre el".into(),
            },
            cx,
        );
        assert_eq!(hearing(cx).as_deref(), Some("abre el"));
        on_event(said(1, "abre el bloc", true), cx);
        assert_eq!(hearing(cx), None);
    });
}

/// "Stop" cuts everything, from what was heard before its phrase ended too,
/// and nothing late reaches the next session.
#[gpui::test]
fn stop_cuts_the_microphone_and_the_task_at_once(cx: &mut TestAppContext) {
    let Some(()) = cx.update(|cx| listening_with(&[r#"{"action":"windows"}"#], cx)) else {
        return;
    };
    let cancel = cx.update(|cx| {
        on_event(said(1, "abre algo y sigue", true), cx);
        assert!(working(cx));
        let cancel = live(cx).cancel.clone();
        on_event(said(2, "¡Pará!", false), cx);
        assert_eq!(phase(cx), Phase::Off);
        assert!(!working(cx));
        assert!(live(cx).listener.is_none());
        cancel
    });
    assert!(cancel.load(Ordering::SeqCst));
    cx.run_until_parked();
    cx.update(|cx| {
        let before = lines(cx);
        assert!(matches!(before.last(), Some(Line::Did(_))), "{before:?}");
        typed("abre algo", cx);
        assert_eq!(lines(cx), before, "off: nothing runs");
        assert!(sent("click").is_empty() && sent("request").is_empty());
    });
}

/// A whole command the app knows runs before the phrase's long pause, once,
/// without the engine.
#[gpui::test]
fn a_direct_command_runs_at_once_without_the_engine(cx: &mut TestAppContext) {
    let Some(()) = cx.update(|cx| listening_with(&[], cx)) else {
        return;
    };
    cx.update(|cx| on_event(said(1, "baja un poco", false), cx));
    cx.run_until_parked();
    let scrolled = sent("scroll");
    assert_eq!(scrolled.len(), 1);
    assert_eq!(scrolled[0]["window"], 7);
    assert!(scrolled[0]["dy"].as_f64() > Some(0.));
    assert!(cx.update(|cx| !working(cx)));
    // An app nobody installed isn't a command: the engine decides, once the
    // phrase is over.
    cx.update(|cx| on_event(said(2, "abre inexistente", false), cx));
    assert!(cx.update(|cx| !working(cx)));
    // Nor is one whose name says it removes things: the engine asks first.
    cx.update(|cx| {
        live(cx).apps = Arc::new(vec![apps::Installed::named("Uninstall Tool")]);
        on_event(said(3, "abre uninstall tool", false), cx);
        assert!(!working(cx));
    });
}

/// An engine that never gives a readable action is given up on.
#[gpui::test]
fn an_unreadable_engine_is_given_up_on(cx: &mut TestAppContext) {
    let Some(()) = cx.update(|cx| listening_with(&["hm"; 9], cx)) else {
        return;
    };
    cx.update(|cx| on_event(said(1, "haz algo", true), cx));
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(!working(cx));
        assert!(on(cx), "still listening");
        assert!(matches!(lines(cx).last(), Some(Line::Problem(_))));
    });
}

/// One microphone, one use: dictation and live Poly refuse each other.
#[gpui::test]
fn dictation_and_live_poly_never_listen_together(cx: &mut TestAppContext) {
    use crate::features::voice::{Note, Voice};
    let tab = gpui_kit::EntityId::from(1u64);
    cx.update(|cx| {
        live(cx).phase = Phase::Listening;
        Voice::click(tab, cx);
        assert!(!Voice::phase(cx).busy());
        assert_eq!(Voice::note(tab, cx), Some(Note::Listening));
        stop(cx);
    });
}

/// Without Poly's screen, live Poly starts only for who already started it
/// there; a stop always works.
#[gpui::test]
fn the_screen_comes_first_then_it_starts_from_anywhere(cx: &mut TestAppContext) {
    cx.update(|cx| {
        assert!(!known(cx));
        live(cx).phase = Phase::Listening;
        // With no window, a press can only cut it.
        toggle(cx);
        assert!(!on(cx));
        toggle(cx);
        assert!(!on(cx));
        know(cx);
        assert!(known(cx));
        assert_eq!(talk_key(cx), None, "tests take no key");
    });
}

/// With the last window gone nothing shows the open microphone.
#[gpui::test]
fn the_microphone_closes_with_the_last_window(cx: &mut TestAppContext) {
    cx.update(|cx| {
        live(cx).phase = Phase::Listening;
        window_closed(gpui_kit::WindowId::from(1u64), cx);
        assert!(!on(cx));
    });
}
