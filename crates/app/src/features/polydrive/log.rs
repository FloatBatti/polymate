//! What Polydrive heard and did, kept between runs so the person can look
//! back: `<data>/polydrive/log.jsonl`, one [`Line`] per line, the newest
//! [`KEPT`] only. Nothing else is written: no audio, no pictures.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};

use gpui_kit::{App, Global};

use super::Line;

/// How many lines the log keeps.
pub const KEPT: usize = 500;

#[derive(Default)]
struct Log {
    lines: Vec<Line>,
    /// Read from disk once, on first use.
    loaded: bool,
    /// The one thread that writes the file, started on first write.
    writer: Option<Sender<Change>>,
}

/// A change to the file, applied by the writer in the order sent.
enum Change {
    Append(Line),
    /// Over the limit: rewritten with the newest only.
    Rewrite(Vec<Line>),
    Clear,
}

impl Global for Log {}

fn path() -> Option<PathBuf> {
    // Tests never touch the person's log.
    if cfg!(test) {
        return None;
    }
    crate::shared::data_dir::app().map(|dir| dir.join("polydrive").join("log.jsonl"))
}

fn log(cx: &mut App) -> &mut Log {
    let log = cx.default_global::<Log>();
    if !log.loaded {
        log.loaded = true;
        log.lines = path().map(|path| read(&path)).unwrap_or_default();
    }
    log
}

fn read(path: &Path) -> Vec<Line> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<Line> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let extra = lines.len().saturating_sub(KEPT);
    lines.drain(..extra);
    lines
}

/// Add `line`, on screen and on disk.
pub fn push(line: Line, cx: &mut App) {
    let log = log(cx);
    log.lines.push(line.clone());
    let extra = log.lines.len().saturating_sub(KEPT);
    log.lines.drain(..extra);
    let change = if extra > 0 {
        Change::Rewrite(log.lines.clone())
    } else {
        Change::Append(line)
    };
    send(change, cx);
}

/// Hand `change` to the writer thread, started on first use: off the main
/// thread, so a slow disk never holds the app, and one thread, so changes
/// land in order and a clear is never undone by a write sent before it.
fn send(change: Change, cx: &mut App) {
    let Some(path) = path() else { return };
    let log = log(cx);
    let writer = log.writer.get_or_insert_with(|| {
        let (writer, changes) = channel();
        std::thread::spawn(move || write(changes, &path));
        writer
    });
    let _ = writer.send(change);
}

/// Apply `changes` to the file at `path`, one after another.
fn write(changes: impl IntoIterator<Item = Change>, path: &Path) {
    let folder = || match path.parent() {
        Some(parent) => std::fs::create_dir_all(parent),
        None => Ok(()),
    };
    for change in changes {
        // A failed write loses that change only; the next one still goes.
        let _ = match change {
            Change::Clear => std::fs::remove_file(path),
            Change::Rewrite(all) => folder().and_then(|()| std::fs::write(path, to_text(&all))),
            Change::Append(line) => folder().and_then(|()| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?
                    .write_all(to_text(&[line]).as_bytes())
            }),
        };
    }
}

fn to_text(lines: &[Line]) -> String {
    lines
        .iter()
        .filter_map(|line| serde_json::to_string(line).ok())
        .map(|line| line + "\n")
        .collect()
}

/// The whole log, oldest first.
pub fn all(cx: &mut App) -> Vec<Line> {
    log(cx).lines.clone()
}

/// The lines since the latest start.
pub fn session(cx: &mut App) -> Vec<Line> {
    let lines = &log(cx).lines;
    let from = lines
        .iter()
        .rposition(|line| matches!(line, Line::Started))
        .map_or(0, |at| at + 1);
    lines[from..].to_vec()
}

/// Forget everything, on screen and on disk.
pub fn clear(cx: &mut App) {
    log(cx).lines.clear();
    send(Change::Clear, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_reads_back_its_newest_lines_and_skips_damaged_ones() {
        let dir = std::env::temp_dir().join(format!("polydrive-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.jsonl");
        let mut text = to_text(&[Line::Person("hola".into()), Line::Did("Abrir Notas".into())]);
        text.push_str("not json\n");
        text.push_str(&to_text(&[Line::Agent("listo".into())]));
        std::fs::write(&path, &text).unwrap();
        assert_eq!(
            read(&path),
            [
                Line::Person("hola".into()),
                Line::Did("Abrir Notas".into()),
                Line::Agent("listo".into())
            ]
        );
        let many = to_text(&vec![Line::Started; KEPT + 3]);
        std::fs::write(&path, many).unwrap();
        assert_eq!(read(&path).len(), KEPT);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_writer_applies_changes_in_order_and_a_clear_wins_over_earlier_writes() {
        let dir = std::env::temp_dir().join(format!("polydrive-writer-{}", std::process::id()));
        let path = dir.join("polydrive").join("log.jsonl");
        let _ = std::fs::remove_dir_all(&dir);
        write(
            [
                Change::Append(Line::Person("uno".into())),
                Change::Append(Line::Person("dos".into())),
                Change::Clear,
            ],
            &path,
        );
        assert!(!path.exists());
        write(
            [
                Change::Clear,
                Change::Append(Line::Person("tres".into())),
                Change::Rewrite(vec![Line::Started, Line::Agent("listo".into())]),
                Change::Append(Line::Did("Abrir Notas".into())),
            ],
            &path,
        );
        assert_eq!(
            read(&path),
            [
                Line::Started,
                Line::Agent("listo".into()),
                Line::Did("Abrir Notas".into())
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
