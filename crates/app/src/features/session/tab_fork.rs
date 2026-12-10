//! Forking a tab from its menu: a copy of its agent's whole conversation,
//! for a new tab, with the original tab and its backend left as they are.
//!
//! - Gentle Shell: the copy Gentle Shell's own `--fork <file>` writes
//!   (`SessionManager.forkFrom`), made here so it works wherever the tab's
//!   agent runs (this machine's server starts agents with `--session` only):
//!   a new session file next to the original, with a new header (a new id,
//!   the time, `parentSession` naming the original) and every other entry
//!   as it was. The new tab resumes that file with `--session`.
//! - Claude Code: `--resume <id> --resume-session-at <latest entry>
//!   --fork-session` (see [`SessionView::fork_claude_on_start`]): a new
//!   conversation holding every entry up to the latest, the original left
//!   as it was.
//!
//! The file work blocks: run it off the UI thread.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, anyhow};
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

/// Copy Gentle Shell session `source` into a new session next to it, as
/// [`forked_session_text`] does: the new file. Blocking.
pub(crate) fn fork_session_file(source: &Path) -> anyhow::Result<PathBuf> {
    let text = std::fs::read_to_string(source)
        .with_context(|| format!("could not read {}", source.display()))?;
    let now = now_ms();
    let id = session_id(now);
    let timestamp = gentle_core::usage::time::format_iso_ms(now as i64);
    let copy = forked_session_text(&text, source, &id, &timestamp)
        .ok_or_else(|| anyhow!("{} is not a session", source.display()))?;
    let dir = source
        .parent()
        .ok_or_else(|| anyhow!("{} has no folder", source.display()))?;
    let file = dir.join(forked_session_name(&timestamp, &id));
    // Never over another session.
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .with_context(|| format!("could not create {}", file.display()))?;
    std::io::Write::write_all(&mut out, copy.as_bytes())
        .with_context(|| format!("could not write {}", file.display()))?;
    Ok(file)
}

/// The entry a copy of Claude Code transcript `text` goes on from to hold
/// the whole conversation: its latest answer of the main conversation (not
/// a subagent's). `None` while it has none.
pub(crate) fn claude_fork_point(text: &str) -> Option<String> {
    // From the end: the latest is near it.
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["type"] == "assistant" && record["isSidechain"] != true)
        .find_map(|record| record["uuid"].as_str().map(str::to_string))
}

/// The Claude Code conversation transcript `file` holds and the entry its
/// copy goes on from ([`claude_fork_point`]). Blocking.
pub(crate) fn claude_fork(file: &Path) -> anyhow::Result<(String, String)> {
    let id = pi_rpc::claude::conversation_id(file)
        .ok_or_else(|| anyhow!("{} names no conversation", file.display()))?;
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("could not read {}", file.display()))?;
    let at = claude_fork_point(&text)
        .ok_or_else(|| anyhow!("{} holds no answer yet", file.display()))?;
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
        self.backend.claude_session = Some(session);
        self.backend.claude_branch = Some(at);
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
        let copy = fork_session_file(&source).unwrap();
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
