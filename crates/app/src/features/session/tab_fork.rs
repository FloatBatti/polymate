//! Forking a tab from its menu: a copy of its agent's whole conversation,
//! for a new tab, with the original tab and its backend left as they are.
//!
//! - Gentle Shell: the copy Gentle Shell's own `--fork <file>` writes
//!   (`SessionManager.forkFrom`), made here rather than by a second agent
//!   (this machine's server starts agents with `--session` only): a new
//!   session file next to the original, with a new header (a new id, the
//!   time, `parentSession` naming the original) and every other entry as it
//!   was. The new tab resumes that file with `--session`. The session file
//!   is where the tab's backend keeps it, so the copy is made where this
//!   computer reaches it: here, or in a WSL distro through
//!   `\\wsl.localhost`. A backend reached through a command keeps its
//!   files on its side, out of reach: its tabs don't offer Fork.
//! - Claude Code: `--resume <id> --resume-session-at <latest answer>
//!   --fork-session` (see [`SessionView::fork_claude_on_start`]): a new
//!   conversation holding every entry up to the latest answer, the original
//!   left as it was. Only the transcript is read, which the app found on
//!   this computer, whatever runs the tab.
//!
//! The file work blocks: run it off the UI thread.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::backend::Backend;
use serde_json::Value;

use super::SessionView;

/// Gentle Shell session `text`, read from `source`, as its fork `id` made
/// at `timestamp` holds it: the header with the new `id`, `timestamp` and
/// `parentSession`, then every other entry as it was. Lines that aren't a
/// JSON entry (a last line still being written) are left out. `None` when
/// the text has no session header.
pub(crate) fn forked_session_text(
    text: &str,
    source: &Path,
    id: &str,
    timestamp: &str,
) -> Option<String> {
    let mut header = None;
    let mut entries = Vec::new();
    for line in text.lines() {
        let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if entry.get("type").and_then(Value::as_str) == Some("session") {
            header.get_or_insert(entry);
        } else {
            entries.push(line);
        }
    }
    let mut header = header?;
    header.insert("id".into(), id.into());
    header.insert("timestamp".into(), timestamp.into());
    header.insert(
        "parentSession".into(),
        source.to_string_lossy().into_owned().into(),
    );
    let mut out = Value::Object(header).to_string();
    out.push('\n');
    for line in entries {
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

/// The file name Gentle Shell gives session `id` started at `timestamp`:
/// `<timestamp with ':' and '.' as '-'>_<id>.jsonl`.
pub(crate) fn forked_session_name(timestamp: &str, id: &str) -> String {
    format!("{}_{id}.jsonl", timestamp.replace([':', '.'], "-"))
}

/// Why a fork could not be made.
#[derive(Debug)]
pub(crate) enum ForkError {
    /// The conversation's file isn't written yet (Gentle Shell writes it
    /// after the first answer).
    NotSaved,
    /// The conversation has no answer to go on from yet.
    NoAnswer,
    /// The file is there but doesn't read as a conversation.
    Unreadable,
    /// Anything else, as it happened.
    Failed(String),
}

impl ForkError {
    /// The locale key that says why, for the reasons a user may meet; an
    /// unexpected failure says it in its own words ([`Self::detail`]).
    pub(crate) fn key(&self) -> Option<&'static str> {
        match self {
            Self::NotSaved => Some("workspace.tabs.fork_not_saved"),
            Self::NoAnswer => Some("workspace.tabs.fork_no_answer"),
            Self::Unreadable => Some("workspace.tabs.fork_unreadable"),
            Self::Failed(_) => None,
        }
    }

    /// What an unexpected failure said.
    pub(crate) fn detail(&self) -> &str {
        match self {
            Self::Failed(detail) => detail,
            _ => "",
        }
    }

    fn reading(error: &std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Self::NotSaved,
            _ => Self::Unreadable,
        }
    }
}

/// Whether a Gentle Shell tab on `backend` can be forked: its session file
/// must be within this computer's reach, here or in WSL.
pub(crate) fn gentle_reachable(backend: &Backend) -> bool {
    !matches!(backend, Backend::Command { .. })
}

/// The file named `name` beside `source`, a path as the backend prints it
/// (a WSL distro's `/home/…`, or this computer's own).
pub(crate) fn beside(source: &str, name: &str) -> Option<String> {
    if let Some((dir, _)) = source.rsplit_once('/')
        && source.starts_with('/')
    {
        return Some(format!("{dir}/{name}"));
    }
    let dir = Path::new(source).parent()?;
    Some(dir.join(name).to_string_lossy().into_owned())
}

/// Copy Gentle Shell session `source`, as `backend` names it, into a new
/// session next to it, as [`forked_session_text`] does: the new file, as
/// `backend` names it. A copy that fails partway leaves no file. Blocking.
pub(crate) fn fork_session_file(source: &Path, backend: &Backend) -> Result<PathBuf, ForkError> {
    if !gentle_reachable(backend) {
        return Err(ForkError::Failed(format!(
            "{} keeps its sessions out of reach",
            backend.label()
        )));
    }
    let there = source.to_string_lossy();
    let text = std::fs::read_to_string(backend.host_path(&there))
        .map_err(|error| ForkError::reading(&error))?;
    let now = now_ms();
    let id = session_id(now);
    let timestamp = gentle_core::usage::time::format_iso_ms(now as i64);
    let copy = forked_session_text(&text, source, &id, &timestamp).ok_or(ForkError::Unreadable)?;
    let made = beside(&there, &forked_session_name(&timestamp, &id))
        .ok_or_else(|| ForkError::Failed(format!("{} has no folder", source.display())))?;
    let file = PathBuf::from(backend.host_path(&made));
    // Never over another session.
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .map_err(|error| {
            ForkError::Failed(format!("could not create {}: {error}", file.display()))
        })?;
    if let Err(error) = std::io::Write::write_all(&mut out, copy.as_bytes()) {
        drop(out);
        let _ = std::fs::remove_file(&file);
        return Err(ForkError::Failed(format!(
            "could not write {}: {error}",
            file.display()
        )));
    }
    Ok(PathBuf::from(made))
}

/// The entry a copy of Claude Code transcript `text` goes on from to hold
/// the whole conversation: the latest answer of the main conversation (not
/// a subagent's) that closed its turn. `None` while it has none.
///
/// A turn runs from a prompt to the next one; tool results come back as
/// user records inside it. Its last answer closes it unless the turn is
/// still running there: a tool call (`stop_reason` `tool_use`, or a
/// `tool_use` block, answered or not), or, with no `stop_reason` written,
/// only thinking so far.
pub(crate) fn claude_fork_point(text: &str) -> Option<String> {
    let mut closed = None;
    let mut last: Option<Value> = None;
    let records = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["isSidechain"] != true);
    for record in records {
        match record["type"].as_str() {
            Some("assistant") => last = Some(record),
            Some("user") if !is_tool_result(&record) => {
                if let Some(answer) = last.take().filter(closes_turn) {
                    closed = answer["uuid"].as_str().map(str::to_string);
                }
            }
            _ => {}
        }
    }
    if let Some(answer) = last.filter(closes_turn) {
        closed = answer["uuid"].as_str().map(str::to_string);
    }
    closed
}

/// Whether user record `record` carries tool results (the turn goes on)
/// rather than a prompt.
fn is_tool_result(record: &Value) -> bool {
    record["message"]["content"]
        .as_array()
        .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"))
}

/// Whether assistant record `answer`, the last of its turn so far, closes
/// the turn; see [`claude_fork_point`].
fn closes_turn(answer: &Value) -> bool {
    let message = &answer["message"];
    let blocks = message["content"].as_array();
    let calls_a_tool = blocks.is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_use"));
    if calls_a_tool || message["stop_reason"] == "tool_use" {
        return false;
    }
    if message["stop_reason"].is_string() {
        return true;
    }
    let thinking = |block: &Value| {
        matches!(
            block["type"].as_str(),
            Some("thinking" | "redacted_thinking")
        )
    };
    !blocks.is_some_and(|blocks| !blocks.is_empty() && blocks.iter().all(thinking))
}

/// The Claude Code conversation transcript `file` holds and the entry its
/// copy goes on from ([`claude_fork_point`]). Blocking.
pub(crate) fn claude_fork(file: &Path) -> Result<(String, String), ForkError> {
    let id = pi_rpc::claude::conversation_id(file)
        .ok_or_else(|| ForkError::Failed(format!("{} names no conversation", file.display())))?;
    let text = std::fs::read_to_string(file).map_err(|error| ForkError::reading(&error))?;
    let at = claude_fork_point(&text).ok_or(ForkError::NoAnswer)?;
    Ok((id, at))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A session id shaped like Gentle Shell's (a UUID v7: the time first, so
/// ids sort as they were made, then random bits).
fn session_id(now_ms: u64) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let random = |salt: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        hasher.finish()
    };
    let (a, b) = (random(1), random(2));
    let time = now_ms & 0xffff_ffff_ffff;
    format!(
        "{:08x}-{:04x}-7{:03x}-{:04x}-{:012x}",
        time >> 16,
        time & 0xffff,
        a & 0xfff,
        0x8000 | ((a >> 12) & 0x3fff),
        b & 0xffff_ffff_ffff,
    )
}

impl SessionView {
    /// Start, the first time, on a copy of Claude Code conversation
    /// `session` up to entry `at` (its latest, for a whole copy):
    /// `--resume <session> --resume-session-at <at> --fork-session`, the
    /// original left as it was. Nothing once the tab has started.
    pub(crate) fn fork_claude_on_start(&mut self, session: String, at: String) {
        if self.backend.started {
            return;
        }
        self.backend.pending_session = None;
        self.backend.claude_session = Some(session.clone());
        self.backend.claude_branch = Some(at.clone());
        self.backend.claude_fork = Some((session, at));
    }

    /// The Claude Code conversation and entry this tab's fork goes on from
    /// ([`Self::fork_claude_on_start`]) while Claude Code hasn't saved the
    /// fork as a conversation of its own: the window saves it, so a restart
    /// before the fork's first turn starts the same fork again. `None` once
    /// the fork has its transcript, and once the tab moved on to another
    /// conversation (a rewind, a new one).
    pub(crate) fn unsaved_claude_fork(&self) -> Option<(String, String)> {
        let origin = self.backend.claude_fork.as_ref()?;
        if !self.claude() || self.session_file().is_some() {
            return None;
        }
        // Kept by the tab until it starts (and while a server runs it),
        // else by the process it launched.
        let current = match (&self.backend.claude_session, &self.backend.claude_branch) {
            (Some(session), Some(at)) => (session.clone(), at.clone()),
            _ => {
                let process = self.process()?;
                (process.resume_id()?, process.branch_point()?)
            }
        };
        (current == *origin).then_some(current)
    }

    /// Whether Gentle Shell has written this tab's conversation to its
    /// session file, known without reading it: it writes the file with the
    /// first answer, so an answer finished here, or a saved conversation
    /// the tab is about to resume, says so.
    pub(crate) fn has_saved_answer(&self) -> bool {
        self.backend.pending_session.is_some()
            || self.transcript.items.iter().any(|item| {
                matches!(
                    item,
                    gentle_core::transcript::Item::Assistant {
                        streaming: false,
                        ..
                    }
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(records: &[Value]) -> String {
        records.iter().map(|record| format!("{record}\n")).collect()
    }

    /// The copy keeps every entry as it was, under a new header that names
    /// the original; a line still being written is left out.
    #[test]
    fn a_gentle_fork_copies_every_entry_under_a_new_header() {
        let header = json!({"type": "session", "version": 3, "id": "old", "timestamp": "t0", "cwd": "/work"});
        let first = json!({"type": "message", "id": "e1", "parentId": null, "message": {"role": "user", "content": "hi"}});
        let second = json!({"type": "message", "id": "e2", "parentId": "e1", "message": {"role": "assistant", "content": "hello"}});
        let mut text = lines(&[header, first.clone(), second.clone()]);
        text.push_str("{\"type\":\"message\",\"id\":\"e3\""); // cut short
        let source = Path::new("/sessions/old.jsonl");
        let copy = forked_session_text(&text, source, "new", "2026-12-10T10:00:00.000Z").unwrap();
        let records: Vec<Value> = copy
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            records[0],
            json!({
                "type": "session", "version": 3, "id": "new",
                "timestamp": "2026-12-10T10:00:00.000Z", "cwd": "/work",
                "parentSession": source.to_string_lossy(),
            })
        );
        assert_eq!(records[1..], [first, second]);
        assert!(copy.ends_with('\n'));
    }

    #[test]
    fn a_file_without_a_session_header_is_not_forked() {
        let text = lines(&[json!({"type": "message", "id": "e1"})]);
        assert_eq!(
            forked_session_text(&text, Path::new("x.jsonl"), "new", "t"),
            None
        );
        assert_eq!(
            forked_session_text("", Path::new("x.jsonl"), "new", "t"),
            None
        );
    }

    #[test]
    fn a_fork_is_named_as_gentle_shell_names_sessions() {
        assert_eq!(
            forked_session_name("2026-12-10T10:00:00.000Z", "abc"),
            "2026-12-10T10-00-00-000Z_abc.jsonl"
        );
    }

    /// The copy is a new file next to the original; the original stays
    /// byte for byte.
    #[test]
    fn a_gentle_fork_writes_a_new_file_and_leaves_the_original() {
        let dir = std::env::temp_dir().join(format!("polymate-tab-fork-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("2026-01-01T00-00-00-000Z_old.jsonl");
        let text = lines(&[
            json!({"type": "session", "version": 3, "id": "old", "timestamp": "t0", "cwd": "/work"}),
            json!({"type": "message", "id": "e1", "parentId": null}),
        ]);
        std::fs::write(&source, &text).unwrap();
        let copy = fork_session_file(&source, &Backend::Local).unwrap();
        assert_ne!(copy, source);
        assert_eq!(copy.parent(), Some(dir.as_path()));
        assert_eq!(std::fs::read_to_string(&source).unwrap(), text);
        let header: Value = serde_json::from_str(
            std::fs::read_to_string(&copy)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        let id = header["id"].as_str().unwrap();
        assert_ne!(id, "old");
        assert!(copy.to_string_lossy().ends_with(&format!("_{id}.jsonl")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A failed copy says why in words the app translates, for what a
    /// user meets: a file not written yet, a transcript with no answer yet,
    /// a file that isn't a conversation.
    #[test]
    fn a_failed_fork_names_its_reason() {
        let dir = std::env::temp_dir().join(format!("polymate-fork-why-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = |result: Result<PathBuf, ForkError>| result.unwrap_err().key();
        let missing = dir.join("2026-01-01T00-00-00-000Z_old.jsonl");
        assert_eq!(
            key(fork_session_file(&missing, &Backend::Local)),
            Some("workspace.tabs.fork_not_saved")
        );
        let headless = dir.join("headless.jsonl");
        std::fs::write(&headless, lines(&[json!({"type": "message", "id": "e1"})])).unwrap();
        assert_eq!(
            key(fork_session_file(&headless, &Backend::Local)),
            Some("workspace.tabs.fork_unreadable")
        );
        let id = "5c0f5b1e-1111-4c0a-a6f8-ebf23c162a12";
        let transcript = dir.join(format!("{id}.jsonl"));
        assert_eq!(
            claude_fork(&transcript).unwrap_err().key(),
            Some("workspace.tabs.fork_not_saved")
        );
        std::fs::write(&transcript, lines(&[json!({"type": "user", "uuid": "u1"})])).unwrap();
        assert_eq!(
            claude_fork(&transcript).unwrap_err().key(),
            Some("workspace.tabs.fork_no_answer")
        );
        // Nothing was left behind by the failed copies.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        // A backend that keeps its files out of reach is never copied on;
        // an unexpected failure keeps its own words.
        let command = Backend::Command {
            prefix: vec!["orb".into()],
        };
        let why = fork_session_file(&headless, &command).unwrap_err();
        assert_eq!(why.key(), None);
        assert!(why.detail().contains("orb"), "{why:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The copy goes beside the original as its backend names it: a WSL
    /// session `/home/…` is copied to `/home/…`, which this computer reaches
    /// through `\\wsl.localhost`.
    #[test]
    fn a_wsl_fork_is_made_beside_the_original() {
        let there = beside("/home/u/.pi/sessions/--work--/old.jsonl", "new.jsonl").unwrap();
        assert_eq!(there, "/home/u/.pi/sessions/--work--/new.jsonl");
        let wsl = Backend::Wsl {
            distro: "Ubuntu".into(),
        };
        assert_eq!(
            wsl.host_path(&there),
            r"\\wsl.localhost\Ubuntu\home\u\.pi\sessions\--work--\new.jsonl"
        );
        assert!(gentle_reachable(&wsl));
        assert!(gentle_reachable(&Backend::Local));
        assert!(!gentle_reachable(&Backend::Command {
            prefix: vec!["orb".into()]
        }));
        let here = Path::new("sessions").join("old.jsonl");
        assert_eq!(
            beside(&here.to_string_lossy(), "new.jsonl").map(PathBuf::from),
            Some(Path::new("sessions").join("new.jsonl"))
        );
    }

    /// Gentle Shell writes its session file with the first answer: until
    /// one is finished (or a saved one is about to be resumed) there is
    /// nothing to copy.
    #[gpui::test]
    fn a_gentle_tab_has_a_saved_answer_after_its_first_one(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            SessionView::new(std::env::temp_dir(), None, window, cx, false)
        });
        view.update(cx, |view, _| {
            assert!(!view.has_saved_answer());
            let answer = |streaming| gentle_core::transcript::Item::Assistant {
                blocks: Vec::new(),
                streaming,
                error: None,
            };
            view.transcript.items.push(answer(true));
            assert!(!view.has_saved_answer(), "still being written");
            view.transcript.items.push(answer(false));
            assert!(view.has_saved_answer());
            view.transcript.items.clear();
            view.backend.pending_session = Some("saved.jsonl".into());
            assert!(view.has_saved_answer(), "a saved one to resume");
        });
    }

    #[test]
    fn session_ids_look_like_gentle_shells() {
        let id = session_id(0x0193_1234_5678);
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert_eq!(&id[..13], "01931234-5678");
        assert!(parts[2].starts_with('7'));
        assert_ne!(session_id(1), session_id(1));
    }

    /// A Claude Code copy goes on from the latest answer of the main
    /// conversation, never a subagent's.
    #[test]
    fn a_claude_fork_goes_on_from_the_latest_answer() {
        let text = lines(&[
            json!({"type": "user", "uuid": "u1", "parentUuid": null}),
            json!({"type": "assistant", "uuid": "a1", "parentUuid": "u1"}),
            json!({"type": "user", "uuid": "u2", "parentUuid": "a1"}),
            json!({"type": "assistant", "uuid": "a2", "parentUuid": "u2"}),
            json!({"type": "assistant", "uuid": "s1", "isSidechain": true}),
            json!({"type": "file-history-snapshot"}),
        ]);
        assert_eq!(claude_fork_point(&text).as_deref(), Some("a2"));
        let unanswered = lines(&[json!({"type": "user", "uuid": "u1"})]);
        assert_eq!(claude_fork_point(&unanswered), None);
    }

    /// A turn still running (a lone thinking block, a tool call whose
    /// result isn't written) is no place to go on from: the copy goes on
    /// from the answer that closed the turn before it.
    #[test]
    fn a_claude_fork_skips_a_turn_still_running() {
        let assistant = |uuid: &str, content: Value, stop: Value| {
            json!({"type": "assistant", "uuid": uuid,
                "message": {"role": "assistant", "content": content, "stop_reason": stop}})
        };
        let text = |t: &str| json!([{"type": "text", "text": t}]);
        let tool = |id: &str| json!([{"type": "tool_use", "id": id, "name": "Bash", "input": {}}]);
        let result = |uuid: &str, id: &str| {
            json!({"type": "user", "uuid": uuid,
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id}]}})
        };
        let prompt = |uuid: &str| json!({"type": "user", "uuid": uuid, "message": {"role": "user", "content": "go"}});
        let closed = [
            prompt("u1"),
            assistant("a1", tool("t1"), json!("tool_use")),
            result("r1", "t1"),
            assistant("a2", text("done"), json!("end_turn")),
            prompt("u2"),
        ];
        // Mid-turn: a tool call waiting for its result.
        let mut records = closed.to_vec();
        records.push(assistant(
            "a3",
            json!([{"type": "thinking", "thinking": "hm"}]),
            Value::Null,
        ));
        records.push(assistant("a4", tool("t2"), Value::Null));
        assert_eq!(claude_fork_point(&lines(&records)).as_deref(), Some("a2"));
        // Mid-turn: only a thinking block so far.
        let mut records = closed.to_vec();
        records.push(assistant(
            "a3",
            json!([{"type": "thinking", "thinking": "hm"}]),
            Value::Null,
        ));
        assert_eq!(claude_fork_point(&lines(&records)).as_deref(), Some("a2"));
        // Mid-turn: the tool's result is in, the answer isn't.
        let mut records = closed.to_vec();
        records.push(assistant("a3", tool("t2"), json!("tool_use")));
        records.push(result("r2", "t2"));
        assert_eq!(claude_fork_point(&lines(&records)).as_deref(), Some("a2"));
        // Text, then a tool call in the same answer: not closed by the text.
        let mut records = closed.to_vec();
        records.push(assistant("a3", text("let me check"), Value::Null));
        records.push(assistant("a4", tool("t2"), Value::Null));
        assert_eq!(claude_fork_point(&lines(&records)).as_deref(), Some("a2"));
        // Closed with no stop_reason written: its answer ends the turn.
        let mut records = closed.to_vec();
        records.push(assistant("a3", text("ok"), Value::Null));
        assert_eq!(claude_fork_point(&lines(&records)).as_deref(), Some("a3"));
    }

    /// A Claude Code fork starts on the original conversation up to its
    /// latest answer, in a copy: `--resume <id> --resume-session-at <entry>
    /// --fork-session`. A tab that already started keeps its conversation.
    #[gpui::test]
    fn a_claude_fork_starts_on_a_copy_of_the_conversation(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| cx.set_global(super::super::InertTestBackend(starts.clone())));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.set_engine(pi_rpc::Engine::Claude);
            // Before its first start, as the fork's new tab does.
            view.fork_claude_on_start("s1".into(), "a2".into());
            view.start(window, cx);
            view
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.backend.claude_session.as_deref(), Some("s1"));
            assert_eq!(view.backend.claude_branch.as_deref(), Some("a2"));
            // What the launch adds for them, run from the app.
            let mut args = pi_rpc::claude::args(view.backend.claude_session.as_deref());
            args.extend(pi_rpc::claude::branch_args(
                view.backend.claude_branch.as_deref().unwrap(),
            ));
            assert!(
                args.ends_with(&[
                    "--resume".into(),
                    "s1".into(),
                    "--resume-session-at".into(),
                    "a2".into(),
                    "--fork-session".into(),
                ]),
                "{args:?}"
            );
        });
        assert!(starts.get() >= 1);
        view.update(cx, |view, _| {
            view.fork_claude_on_start("s9".into(), "a9".into());
            assert_eq!(
                view.backend.claude_session.as_deref(),
                Some("s1"),
                "started"
            );
            // Saved until Claude Code saves the fork as its own.
            assert_eq!(
                view.unsaved_claude_fork(),
                Some(("s1".to_string(), "a2".to_string()))
            );
            view.session_file = Some("fork.jsonl".into());
            assert_eq!(view.unsaved_claude_fork(), None, "it has its transcript");
            view.session_file = None;
            // Moved on to another entry (a rewind): not this fork any more.
            view.backend.claude_branch = Some("a1".into());
            assert_eq!(view.unsaved_claude_fork(), None);
        });
    }

    #[test]
    fn a_claude_fork_names_the_conversation_and_the_entry() {
        let dir = std::env::temp_dir().join(format!("polymate-claude-fork-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let id = "5c0f5b1e-1111-4c0a-a6f8-ebf23c162a12";
        let file = dir.join(format!("{id}.jsonl"));
        std::fs::write(
            &file,
            lines(&[json!({"type": "assistant", "uuid": "a1", "parentUuid": "u1"})]),
        )
        .unwrap();
        assert_eq!(
            claude_fork(&file).unwrap(),
            (id.to_string(), "a1".to_string())
        );
        assert!(claude_fork(&dir.join("not-an-id!.jsonl")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
