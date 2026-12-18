//! Running one `gentle-screen` op: the launched-apps list, finding windows,
//! scaling captures, the input rule, and the JSON answer. Input to a window
//! of the user's own apps goes only once the running app says the user
//! approved its program (`access`, over the single-instance channel); no
//! file here can say so.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use std::collections::HashMap;

use gentle_core::screen::{
    Ask, NewWindow, Op, Process, Route, Started, Window, built_in, click_lands, error, launched_by,
    leaves_app, matches, moves_focus, names_program, new_window, ok, parse_args, parse_keys,
    pastes, pick, piece_moves_focus, route, type_segments, types_text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::native;
use crate::platform::instance;

/// `polymate --screen <args>`: the exit code (1 for an error, 2
/// for bad arguments, 124 for a timeout).
pub fn run(args: Vec<String>) -> i32 {
    let op = match parse_args(&args) {
        Ok(op) => op,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let answer = answer(op).unwrap_or_else(|e| e);
    println!("{answer}");
    match answer["error"]["kind"].as_str() {
        None => 0,
        Some("timeout") => 124,
        Some(_) => 1,
    }
}

fn answer(op: Op) -> Result<Value, Value> {
    let mut launched = Launched::load();
    match op {
        Op::Windows { app, pid } => {
            let list: Vec<Value> = windows()?
                .into_iter()
                .filter(|w| matches(w, app.as_deref(), pid))
                .map(|w| describe(&w, &launched))
                .collect();
            Ok(ok(json!({ "windows": list })))
        }
        Op::Launch {
            command,
            cwd,
            app,
            wait,
        } => launch(
            &mut launched,
            command,
            cwd,
            app.as_deref(),
            wait.unwrap_or(20.),
        ),
        Op::Screenshot { window, app, pid } => {
            if window.is_none() && app.is_none() && pid.is_none() {
                let png = native::capture_screen().map_err(|e| error("failed", e))?;
                return save(&png, None);
            }
            let list = windows()?;
            let found = match window {
                Some(id) => list.iter().find(|w| w.id == id),
                None => pick(&list, app.as_deref(), pid),
            }
            .ok_or_else(|| error("not_found", "no such window (see `gentle-screen windows`)"))?;
            let png = native::capture_window(found).map_err(|e| error("failed", e))?;
            save(&png, Some(found))
        }
        Op::Quit { pid } => {
            if !launched.records.iter().any(|r| r.started.pid == pid) {
                return Err(error(
                    "not_allowed",
                    "gentle-screen only quits apps it launched",
                ));
            }
            kill(pid);
            launched.records.retain(|r| r.started.pid != pid);
            launched.save();
            Ok(ok(json!({ "quit": pid })))
        }
        Op::Request {
            window,
            app,
            pid,
            reason,
        } => request(&launched, window, app.as_deref(), pid, reason),
        input => drive(&launched, input),
    }
}

/// Ask the user, through the running app, to let agents use the program of
/// a window of theirs (by id, app or process).
fn request(
    launched: &Launched,
    window: Option<u64>,
    app: Option<&str>,
    pid: Option<u32>,
    reason: Option<String>,
) -> Result<Value, Value> {
    let list = windows()?;
    let found = match window {
        Some(id) => list.iter().find(|w| w.id == id),
        None => pick(&list, app, pid),
    }
    .ok_or_else(|| error("not_found", "no such window (see `gentle-screen windows`)"))?;
    match decide(launched, found)? {
        (Route::Launched, _) => Ok(ok(json!({
            "granted": true,
            "launched": true,
            "window": found.id,
        }))),
        (Route::UserApp, _) => {
            let mut answer = ask_app(&Ask::Request {
                pid: found.pid,
                title: found.title.clone(),
                reason,
            })?;
            if let Some(granted) = answer.get_mut("ok").and_then(Value::as_object_mut) {
                granted.insert("window".into(), json!(found.id));
            }
            Ok(answer)
        }
    }
}

/// Who decides about input to `w` (`route`), and its program's name.
fn decide(launched: &Launched, w: &Window) -> Result<(Route, String), Value> {
    let program = super::program(w.pid);
    let name = program
        .as_ref()
        .map_or_else(|| w.app.clone(), |p| p.name.clone());
    let path = program.as_ref().map(|p| p.path.as_str());
    let own = super::own_path();
    let launch = launched.launch_of(w.pid);
    // A browser `launch` started is driven only when the agent built it in
    // the folder it launched from.
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned());
    let built = launch
        .and_then(|r| r.folder.as_deref())
        .zip(path)
        .is_some_and(|(folder, path)| built_in(path, folder, home.as_deref()));
    route(
        launch.is_some(),
        built,
        path,
        &name,
        own.as_deref(),
        native::is_console(w),
    )
    .map(|route| (route, name))
    .map_err(|why| error("not_allowed", why))
}

/// The running app's answer to `ask`; an error when it refuses or can't be
/// reached (then nothing confirms the user said yes).
fn ask_app(ask: &Ask) -> Result<Value, Value> {
    let answer = instance::screen(ask).map_err(|why| {
        error(
            "not_allowed",
            format!(
                "{why}; only the running Polymate app can say the user let agents use their apps"
            ),
        )
    })?;
    if answer.get("error").is_some_and(|e| !e.is_null()) {
        Err(answer)
    } else {
        Ok(answer)
    }
}

fn windows() -> Result<Vec<Window>, Value> {
    native::windows().map_err(|e| error("failed", e))
}

fn describe(w: &Window, launched: &Launched) -> Value {
    json!({
        "window": w.id,
        "pid": w.pid,
        "app": w.app,
        "title": w.title,
        "x": w.x, "y": w.y, "width": w.width, "height": w.height,
        "launched": launched.allows(w.pid),
    })
}

/// Click, type, key or scroll in a window of an app `launch` started, or
/// of one of the user's apps the running app says they approved.
fn drive(launched: &Launched, op: Op) -> Result<Value, Value> {
    let id = op.input_window().unwrap_or_default();
    let list = windows()?;
    let w = list
        .iter()
        .find(|w| w.id == id)
        .ok_or_else(|| error("not_found", "no such window (see `gentle-screen windows`)"))?;
    let (route, name) = decide(launched, w)?;
    let user_app = route == Route::UserApp;
    if user_app {
        ask_app(&Ask::Check { pid: w.pid })?;
        if let Op::Key { keys, .. } = &op
            && parse_keys(keys)
                .unwrap_or_default()
                .iter()
                .any(|c| leaves_app(c, cfg!(target_os = "macos")))
        {
            return Err(error(
                "not_allowed",
                format!(
                    "{keys} reaches past {name} (the system's app switcher, launcher or shortcuts); keys sent to the user's apps stay in that app"
                ),
            ));
        }
    }
    native::input_ready().map_err(|e| error("permission", e))?;
    native::focus(w).map_err(|e| error("failed", e))?;
    let guard = Guard {
        w,
        name: &name,
        user_app,
    };
    let sent = |done: Result<(), String>| done.map_err(|e| error("failed", e));
    match op {
        Op::Click {
            x,
            y,
            button,
            count,
            ..
        } => {
            inside(w, x, y)?;
            guard.in_front()?;
            // Never onto another window over it (Polymate's dialog, a
            // popup of another app), launched or not.
            click_lands(w.pid, native::pid_at(w, x, y), &name)
                .map_err(|why| error("not_allowed", why))?;
            sent(native::click(w, x, y, button, count))?;
        }
        // Each piece after a Tab or a line break may land in another field.
        Op::Type { text, .. } => {
            for piece in type_segments(&text) {
                guard.no_password()?;
                guard.in_front()?;
                let send = || native::type_text(w, piece);
                sent(if user_app && piece_moves_focus(piece) {
                    native::send_and_settle(send)
                } else {
                    send()
                })?;
            }
        }
        Op::Key { keys, .. } => {
            let chords = parse_keys(&keys).map_err(|e| error("failed", e))?;
            for chord in &chords {
                if types_text(chord) || pastes(chord) {
                    guard.no_password()?;
                }
                guard.in_front()?;
                let send = || native::key(w, chord);
                sent(if user_app && moves_focus(chord) {
                    native::send_and_settle(send)
                } else {
                    send()
                })?;
            }
        }
        Op::Scroll { x, y, dy, .. } => {
            let (x, y) = (x.unwrap_or(w.width / 2.), y.unwrap_or(w.height / 2.));
            inside(w, x, y)?;
            guard.in_front()?;
            sent(native::scroll(w, x, y, dy))?;
        }
        _ => {}
    }
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true })))
}

/// The checks made right before each batch of input to one of the user's
/// apps (none for an app `launch` started).
struct Guard<'a> {
    w: &'a Window,
    name: &'a str,
    user_app: bool,
}

impl Guard<'_> {
    /// Never type a secret for the user: a password field is theirs to
    /// fill. A "can't tell" goes ahead.
    fn no_password(&self) -> Result<(), Value> {
        if self.user_app && native::focused_is_password() == Some(true) {
            return Err(error(
                "not_allowed",
                format!(
                    "the focused field in {} takes a password: ask the user to type it themselves (nothing more was sent)",
                    self.name
                ),
            ));
        }
        Ok(())
    }

    /// The window is still in front: the user (or another app) may have
    /// moved on since the last batch, and input would land there.
    fn in_front(&self) -> Result<(), Value> {
        if self.user_app && !native::is_foreground(self.w) {
            return Err(error(
                "not_allowed",
                format!(
                    "{} is no longer in front (the user or another window took it): nothing more was sent; look again before going on",
                    self.name
                ),
            ));
        }
        Ok(())
    }
}

fn inside(w: &Window, x: f64, y: f64) -> Result<(), Value> {
    if (0. ..w.width).contains(&x) && (0. ..w.height).contains(&y) {
        Ok(())
    } else {
        Err(error(
            "bad_op",
            format!(
                "{x},{y} is outside the window ({}×{}): use its screenshot's pixels",
                w.width, w.height
            ),
        ))
    }
}

/// Write `png` (a window's scaled to its size) to the temporary folder.
fn save(png: &[u8], window: Option<&Window>) -> Result<Value, Value> {
    let mut image = image::load_from_memory(png).map_err(|e| error("failed", e.to_string()))?;
    if let Some(w) = window {
        let (width, height) = (
            w.width.round().max(1.) as u32,
            w.height.round().max(1.) as u32,
        );
        if (image.width(), image.height()) != (width, height) {
            image = image.resize_exact(width, height, image::imageops::FilterType::Triangle);
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let path =
        std::env::temp_dir().join(format!("gentle-screen-{}-{stamp}.png", std::process::id()));
    image
        .save_with_format(&path, image::ImageFormat::Png)
        .map_err(|e| error("failed", e.to_string()))?;
    Ok(ok(json!({
        "path": path,
        "width": image.width(),
        "height": image.height(),
        "window": window.map(|w| w.id),
    })))
}

fn launch(
    launched: &mut Launched,
    command: Vec<String>,
    cwd: Option<String>,
    app: Option<&str>,
    wait: f64,
) -> Result<Value, Value> {
    let before_windows: Vec<Window> = windows().unwrap_or_default();
    // When the launch began, in the process table's clock (seconds).
    let began = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    launched.refresh();
    // Every process running now: none of them is the launch's.
    let before: Vec<Started> = launched
        .table
        .iter()
        .map(|(pid, p)| started(*pid, p))
        .collect();
    let mut process = std::process::Command::new(&command[0]);
    process
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Where an app the agent builds lives (`built_in`).
    let folder = cwd
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .map(|dir| super::real(&dir));
    if let Some(cwd) = cwd {
        process.current_dir(cwd);
    }
    detach(&mut process);
    let child = process
        .spawn()
        .map_err(|e| error("failed", format!("couldn't start {}: {e}", command[0])))?;
    let pid = child.id();
    launched.refresh();
    // A command that exits at once (`cmd /c start`, `open -a`, a `.bat`)
    // isn't in the table any more: its app is found by `--app` instead.
    if let Some(record) = launched.table.get(&pid).map(|p| started(pid, p))
        && record.at != 0
    {
        launched.records.push(Record {
            started: record,
            folder: folder.clone(),
            adopted: false,
        });
        launched.save();
    }
    let until = Instant::now() + Duration::from_secs_f64(wait.clamp(1., 120.));
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
        let Ok(list) = native::windows() else {
            continue;
        };
        launched.refresh();
        // The app's first new window: from the process started or a
        // descendant of it, or (when the command hands off, `open -a`)
        // from a process whose program is exactly `app` and that started
        // meanwhile.
        let mut running = None;
        let records = launched.started();
        for w in list
            .iter()
            .filter(|w| !before_windows.iter().any(|b| b.id == w.id))
        {
            let named = app.is_some_and(|app| names(app, w));
            let table = &launched.table;
            match new_window(w.pid, named, &records, &before, began, |p| {
                table.get(&p).copied()
            }) {
                NewWindow::Launched => {
                    return Ok(ok(json!({ "pid": pid, "window": describe(w, launched) })));
                }
                NewWindow::Adopt(record) => {
                    launched.records.push(Record {
                        started: record,
                        folder: folder.clone(),
                        adopted: true,
                    });
                    launched.save();
                    return Ok(ok(json!({ "pid": pid, "window": describe(w, launched) })));
                }
                NewWindow::AlreadyRunning => running = running.or(Some(w)),
                NewWindow::Other => {}
            }
        }
        if let Some(w) = running {
            return Err(already_running(&w.app, w.pid, Some(w.id)));
        }
    }
    if let Some(app) = app
        && let Some(w) = before_windows.iter().find(|w| names(app, w))
    {
        return Err(already_running(app, w.pid, Some(w.id)));
    }
    let hint = if app.is_some() {
        "`--app` takes the program's exact name (its executable without `.exe`, or its `.app`)"
    } else {
        "if the command hands its app off and exits (`open -a`, `cmd /c start`, a launcher), pass `--app` with that program's exact name"
    };
    Err(error(
        "timeout",
        format!(
            "{} started (pid {pid}) but showed no window in {wait} s; {hint}; `gentle-screen windows` lists them",
            command[0]
        ),
    ))
}

/// `app` (from `launch --app`) is exactly `w`'s program.
fn names(app: &str, w: &Window) -> bool {
    names_program(app, &w.app, None)
        || names_program(
            app,
            "",
            super::program(w.pid).as_ref().map(|p| p.path.as_str()),
        )
}

/// `launch --app` found `app` (process `pid`) running from before: it is
/// the user's, never taken over.
fn already_running(app: &str, pid: u32, window: Option<u64>) -> Value {
    let id = window.map_or_else(|| "<id>".to_string(), |id| id.to_string());
    error(
        "not_allowed",
        format!(
            "{app} was already running (pid {pid}) before this launch, so it is the user's: `launch` only uses programs it starts. To use it, run `gentle-screen request --window {id} --reason \"…\"`; the user may say no"
        ),
    )
}

fn started(pid: u32, process: &Process) -> Started {
    Started {
        pid,
        at: process.started,
    }
}

#[cfg(unix)]
fn detach(process: &mut std::process::Command) {
    use std::os::unix::process::CommandExt as _;
    // Its own process group: the agent's shell ending doesn't stop it.
    process.process_group(0);
}

#[cfg(windows)]
fn detach(process: &mut std::process::Command) {
    use std::os::windows::process::CommandExt as _;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    process.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

fn kill(pid: u32) {
    #[cfg(unix)]
    let _ = std::process::Command::new("kill")
        .arg(pid.to_string())
        .status();
    #[cfg(windows)]
    let _ = pi_rpc::command("taskkill")
        .args(["/PID", &pid.to_string(), "/T"])
        .status();
}

/// A process `launch` started, as `<data dir>/screen/launched.json` keeps
/// it: its pid and start, the folder the launch ran in (where an app the
/// agent built lives), and whether it was adopted by `--app` rather than
/// started by the command (Stop forgets those).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    started: Started,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    adopted: bool,
}

/// The processes `launch` started, the only ones input reaches without
/// the user's approval; and the process table they're checked in.
struct Launched {
    records: Vec<Record>,
    table: HashMap<u32, Process>,
}

impl Launched {
    fn path() -> Option<PathBuf> {
        Some(
            crate::shared::data_dir::app()?
                .join("screen")
                .join("launched.json"),
        )
    }

    /// The list, without processes that ended (or whose pid another
    /// process has now). A list from before starts were recorded reads as
    /// empty.
    fn load() -> Self {
        let records = Self::path().map(|p| read_records(&p)).unwrap_or_default();
        let mut launched = Self {
            records,
            table: HashMap::new(),
        };
        launched.refresh();
        let table = &launched.table;
        launched.records.retain(|r| {
            r.started.at != 0
                && table
                    .get(&r.started.pid)
                    .is_some_and(|p| p.started == r.started.at)
        });
        launched
    }

    /// Read the process table again.
    fn refresh(&mut self) {
        self.table = super::processes();
    }

    fn save(&self) {
        if let Some(path) = Self::path() {
            write_records(&path, &self.records);
        }
    }

    fn started(&self) -> Vec<Started> {
        self.records.iter().map(|r| r.started).collect()
    }

    /// The record that lets input reach `pid`, if any (`launched_by`).
    fn launch_of(&self, pid: u32) -> Option<&Record> {
        let found = launched_by(pid, &self.started(), |p| self.table.get(&p).copied())?;
        self.records.iter().find(|r| r.started == found)
    }

    fn allows(&self, pid: u32) -> bool {
        self.launch_of(pid).is_some()
    }
}

fn read_records(path: &Path) -> Vec<Record> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_records(path: &Path, records: &[Record]) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::to_string(records).unwrap_or_default());
}

/// Stop (or turning "Agents can use your apps" off): forget the apps
/// `launch --app` adopted, which the command didn't start itself; input to
/// them then needs the user's approval like any of theirs.
pub fn forget_adopted() {
    if let Some(path) = Launched::path() {
        forget_adopted_at(&path);
    }
}

fn forget_adopted_at(path: &Path) {
    if !path.exists() {
        return;
    }
    let mut records = read_records(path);
    let before = records.len();
    records.retain(|r| !r.adopted);
    if records.len() != before {
        write_records(path, &records);
    }
}

#[cfg(test)]
mod tests {
    use super::{Record, forget_adopted_at};

    #[test]
    fn stop_forgets_adopted_apps_and_keeps_launched_ones() {
        let dir = std::env::temp_dir().join(format!("gs-screen-adopted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("launched.json");
        std::fs::write(
            &path,
            r#"[{"pid":1,"at":5},{"pid":2,"at":6,"folder":"/src/a","adopted":true},{"pid":3,"at":7,"folder":"/src/b"}]"#,
        )
        .unwrap();
        forget_adopted_at(&path);
        let kept: Vec<Record> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let pids: Vec<u32> = kept.iter().map(|r| r.started.pid).collect();
        assert_eq!(pids, [1, 3]);
        assert_eq!(kept[1].folder.as_deref(), Some("/src/b"));
        assert!(kept.iter().all(|r| !r.adopted));
        // No file: nothing to forget, nothing written.
        std::fs::remove_file(&path).unwrap();
        forget_adopted_at(&path);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
