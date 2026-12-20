//! What Polydrive heard and did, kept between runs so the person can look
//! back: `<data>/polydrive/log.jsonl`, one [`Line`] per line, the newest
//! [`KEPT`] only. Nothing else is written: no audio, no pictures.

use std::io::Write as _;
use std::path::PathBuf;

use gpui_kit::{App, Global};

use super::Line;

/// How many lines the log keeps.
pub const KEPT: usize = 500;

#[derive(Default)]
struct Log {
    lines: Vec<Line>,
    /// Read from disk once, on first use.
    loaded: bool,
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

fn read(path: &std::path::Path) -> Vec<Line> {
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
    let all = (extra > 0).then(|| log.lines.clone());
    let Some(path) = path() else { return };
    // Off the main thread: a slow disk must not hold the app.
    std::thread::spawn(move || {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = match all {
            // Over the limit: rewritten with the newest only.
            Some(all) => std::fs::write(&path, to_text(&all)),
            None => std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut file| file.write_all(to_text(&[line]).as_bytes())),
        };
    });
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
    if let Some(path) = path() {
        let _ = std::fs::remove_file(path);
    }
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
}
