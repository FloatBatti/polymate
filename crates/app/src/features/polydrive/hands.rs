//! What live Poly does outside the app, each call blocking and ended by the
//! stop flag: `gentle-screen`'s own command (so every rule of it holds: the
//! programs never driven, the person's approval, password fields, the
//! window in front), and pictures of windows sized for the model.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use gentle_core::screen::{Program, program_kind};
use serde_json::{Value, json};

use crate::features::poly::ask;
use crate::platform::instance;

/// The longest side of a picture sent to the model. Engines shrink larger
/// ones themselves, and the model's coordinates would then be off.
const PICTURE_SIDE: u32 = 1400;

/// How long a screen command may take; a request waits for the person.
const COMMAND_WITHIN: Duration = Duration::from_secs(30);
const REQUEST_WITHIN: Duration = Duration::from_secs(190);

/// A window, as `gentle-screen windows` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenWindow {
    pub id: u64,
    pub pid: u32,
    pub app: String,
    pub title: String,
    /// Where it is on the screen, in the screen's own pixels.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A window's picture and how many of its pixels each one stands for.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub png: Vec<u8>,
    pub scale: f64,
}

/// What a refused or failed command says, with its kind (`changed`,
/// `not_allowed`…).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub kind: String,
    pub message: String,
}

/// Run one `gentle-screen` operation; its `ok` value.
pub fn screen(op: Value, cancel: &AtomicBool) -> Result<Value, Refused> {
    // Tests never touch the machine's windows.
    #[cfg(test)]
    if let Some(answered) = super::tests::screen(&op) {
        return answered;
    }
    let failed = |message: String| Refused {
        kind: "failed".into(),
        message,
    };
    let within = if op["op"] == "request" {
        REQUEST_WITHIN
    } else {
        COMMAND_WITHIN
    };
    let exe = std::env::current_exe().map_err(|error| failed(error.to_string()))?;
    let mut command = pi_rpc::command(exe);
    command
        .args(["--screen", "--json", &op.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // This app answers about approvals, whichever app started it.
    if let Some(record) = instance::record_path() {
        command.env(instance::AGENT_ENV, record);
    }
    // Says the question is Polydrive's: only then may the person's own
    // browser be used, and only while they let it.
    if let Some(token) = TOKEN.get() {
        command.env(crate::features::screen::access::POLYDRIVE_ENV, token);
    }
    let (_, out) = ask::run(&mut command, within, cancel).map_err(|_| Refused {
        kind: "stopped".into(),
        message: "it was stopped or took too long".into(),
    })?;
    answer(&out)
}

/// This run's Polydrive token, given to the commands it runs.
static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Keep the token the app gave Polydrive for this run.
pub fn set_token(token: String) {
    let _ = TOKEN.set(token);
}

fn answer(out: &str) -> Result<Value, Refused> {
    let answer: Value = serde_json::from_str(out.trim()).unwrap_or_default();
    if let Some(error) = answer.get("error").filter(|error| !error.is_null()) {
        return Err(Refused {
            kind: error["kind"].as_str().unwrap_or("failed").to_string(),
            message: error["message"].as_str().unwrap_or_default().to_string(),
        });
    }
    answer.get("ok").cloned().ok_or_else(|| Refused {
        kind: "failed".into(),
        message: "the screen command gave no answer".into(),
    })
}

/// The open windows, frontmost first, without Polymate's own.
pub fn windows(cancel: &AtomicBool) -> Result<Vec<OpenWindow>, Refused> {
    let listed = screen(json!({"op": "windows"}), cancel)?;
    Ok(read_windows(&listed, std::process::id()))
}

fn read_windows(listed: &Value, own: u32) -> Vec<OpenWindow> {
    listed["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| {
            Some(OpenWindow {
                id: w["window"].as_u64()?,
                pid: u32::try_from(w["pid"].as_u64()?).ok()?,
                app: w["app"].as_str().unwrap_or_default().to_string(),
                title: w["title"].as_str().unwrap_or_default().to_string(),
                x: w["x"].as_f64().unwrap_or_default(),
                y: w["y"].as_f64().unwrap_or_default(),
                width: w["width"].as_f64().unwrap_or_default(),
                height: w["height"].as_f64().unwrap_or_default(),
            })
        })
        .filter(|w| w.pid != own)
        .collect()
}

/// The list as the model reads it.
pub fn describe(windows: &[OpenWindow]) -> String {
    if windows.is_empty() {
        return "no windows are open".into();
    }
    windows
        .iter()
        .map(|w| format!("{} · {} · {}", w.id, w.app, w.title.replace('\n', " ")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `window`'s picture for the model; refused for a password manager's or
/// the system's prompts, which no model should see.
pub fn picture(window: &OpenWindow, cancel: &AtomicBool) -> Result<Picture, Refused> {
    let program = crate::features::screen::program(window.pid);
    let kind = program.map_or(Program::Other, |program| program_kind(&program.path, None));
    if matches!(kind, Program::PasswordManager | Program::Security) {
        return Err(Refused {
            kind: "not_allowed".into(),
            message: format!("{} is never shown to you", window.app),
        });
    }
    let shot = screen(json!({"op": "screenshot", "window": window.id}), cancel)?;
    let path = std::path::PathBuf::from(shot["path"].as_str().unwrap_or_default());
    let png = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    let failed = |message: String| Refused {
        kind: "failed".into(),
        message,
    };
    shrink(png.map_err(|error| failed(error.to_string()))?).map_err(failed)
}

fn shrink(png: Vec<u8>) -> Result<Picture, String> {
    let image = image::load_from_memory(&png).map_err(|error| error.to_string())?;
    let side = image.width().max(image.height());
    if side <= PICTURE_SIDE {
        return Ok(Picture { png, scale: 1. });
    }
    let small = image.resize(
        PICTURE_SIDE,
        PICTURE_SIDE,
        image::imageops::FilterType::Triangle,
    );
    let scale = f64::from(image.width()) / f64::from(small.width());
    let mut out = std::io::Cursor::new(Vec::new());
    small
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(Picture {
        png: out.into_inner(),
        scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commands_answer_is_its_value_or_why_it_was_refused() {
        assert_eq!(
            answer("{\"ok\":{\"done\":true}}\n"),
            Ok(json!({"done": true}))
        );
        let refused = answer(r#"{"error":{"kind":"changed","message":"no"}}"#).unwrap_err();
        assert_eq!(
            (refused.kind.as_str(), refused.message.as_str()),
            ("changed", "no")
        );
        assert!(answer("").is_err());
    }

    #[test]
    fn polymates_own_windows_are_never_listed() {
        let listed = json!({"windows": [
            {"window": 1, "pid": 10, "app": "polymate", "title": "Polymate", "width": 5, "height": 5},
            {"window": 2, "pid": 20, "app": "Notepad", "title": "a\nb", "width": 5, "height": 5},
        ]});
        let windows = read_windows(&listed, 10);
        assert_eq!(describe(&windows), "2 · Notepad · a b");
    }

    /// The model's pixels must map back to the window's.
    #[test]
    fn a_large_window_is_shrunk_and_its_scale_kept() {
        let png = |width, height| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(width, height)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let large = shrink(png(2800, 1400)).unwrap();
        assert_eq!(large.scale, 2.);
        let seen = image::load_from_memory(&large.png).unwrap();
        assert_eq!((seen.width(), seen.height()), (1400, 700));
        assert_eq!(shrink(png(800, 600)).unwrap().scale, 1.);
    }
}
