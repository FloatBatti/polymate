//! Claude Code's saved conversations: the transcripts it keeps as
//! `<config>/projects/<folder>/<id>.jsonl`, where `<config>` is
//! `CLAUDE_CONFIG_DIR` (`~/.claude` by default) and `<folder>` is named after
//! the conversation's working folder.
//!
//! [`list`] reads what a list shows for each (title, folder, date) without
//! reading whole transcripts, which grow to hundreds of megabytes. [`plan`]
//! and [`import`] bring the conversations of one config folder (`~/.claude`,
//! where the `claude` command and Claude Desktop's Code tab keep them) into
//! another (a Polymate profile's), one way and never deleting: a run copies
//! the new ones, refreshes the ones that grew at the source while the copy
//! was left alone, keeps the ones continued at the destination, and leaves
//! out the ones deleted there.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How much of a transcript's start [`read`] parses: the working folder and
/// the first prompt sit there.
const HEAD_BYTES: u64 = 512 * 1024;
/// How much of its end: the latest title Claude Code or Claude Desktop wrote.
const TAIL_BYTES: u64 = 256 * 1024;

/// What a list shows for one saved conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversation {
    pub path: PathBuf,
    /// The conversation id `claude --resume` takes: the file's name.
    pub id: String,
    /// The folder it ran in; empty when no record names one.
    pub cwd: PathBuf,
    /// The latest title given to it: renamed in Claude Desktop or by
    /// `/rename` (`custom-title`), else the one Claude Code generated
    /// (`ai-title`).
    pub name: Option<String>,
    /// What the first prompt said.
    pub first_prompt: Option<String>,
    /// When the file last changed (ms since the Unix epoch).
    pub modified_ms: i64,
    /// The file's size in bytes.
    pub len: u64,
}

impl Conversation {
    /// The title: its name, else the first prompt's first line.
    pub fn title(&self) -> String {
        let text = match (self.name.as_deref(), self.first_prompt.as_deref()) {
            (Some(name), _) => name.to_string(),
            (None, Some(first)) => crate::attachments::summary(first),
            (None, None) => "(no messages)".to_string(),
        };
        crate::text::first_line(text.trim(), 120)
    }

    /// Whether the search text (already lowercase) is in its title, first
    /// prompt or folder.
    pub fn matches(&self, query_lower: &str) -> bool {
        query_lower.is_empty()
            || [self.name.as_deref(), self.first_prompt.as_deref()]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(query_lower))
            || self
                .cwd
                .to_string_lossy()
                .to_lowercase()
                .contains(query_lower)
    }
}

/// The transcripts under `<config>/projects`: one `<id>.jsonl` per
/// conversation in each project folder (helpers' transcripts, `agent-*`,
/// and the folders beside them are not conversations).
pub fn transcripts(config: &Path) -> Vec<PathBuf> {
    let Ok(folders) = fs::read_dir(config.join("projects")) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = folders
        .flatten()
        .filter(|folder| folder.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|folder| fs::read_dir(folder.path()).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| conversation_id(path).is_some())
        .collect();
    files.sort();
    files
}

/// The conversation a transcript file holds: its name without `.jsonl`,
/// when that is a Claude Code conversation id (letters, digits and dashes).
pub fn conversation_id(path: &Path) -> Option<String> {
    if path.extension()? != "jsonl" {
        return None;
    }
    let id = path.file_stem()?.to_str()?;
    (!id.is_empty()
        && !id.starts_with("agent-")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    .then(|| id.to_string())
}

/// Every conversation saved under `config`, newest first. A transcript
/// with neither a prompt nor a title (one Claude Code opened and left) is
/// not listed.
pub fn list(config: &Path) -> Vec<Conversation> {
    let mut list: Vec<Conversation> = transcripts(config)
        .iter()
        .filter_map(|path| read(path))
        .collect();
    list.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms).then(a.id.cmp(&b.id)));
    list
}

/// What a list shows for the transcript at `path`, from its first
/// [`HEAD_BYTES`] and last [`TAIL_BYTES`]. `None` when it cannot be read,
/// is not a conversation's, or holds no prompt and no title.
pub fn read(path: &Path) -> Option<Conversation> {
    let id = conversation_id(path)?;
    let mut file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    let head = read_at(&mut file, 0, HEAD_BYTES.min(len)).ok()?;
    let mut scan = Scan::default();
    // Only whole lines: a record cut at the window's edge is left out.
    let head_lines = if len > HEAD_BYTES {
        cut_after_last_newline(&head)
    } else {
        &head[..]
    };
    scan.lines(head_lines);
    if len > HEAD_BYTES {
        let start = len.saturating_sub(TAIL_BYTES).max(HEAD_BYTES);
        let tail = read_at(&mut file, start, len - start).ok()?;
        scan.lines(skip_first_line(&tail));
    }
    if scan.first_prompt.is_none() && scan.name().is_none() {
        return None;
    }
    let name = scan.name();
    Some(Conversation {
        path: path.to_path_buf(),
        id,
        cwd: scan.cwd.map(PathBuf::from).unwrap_or_default(),
        name,
        first_prompt: scan.first_prompt,
        modified_ms: meta.modified().map(millis).unwrap_or(0),
        len,
    })
}

fn read_at(file: &mut File, start: u64, len: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn cut_after_last_newline(bytes: &[u8]) -> &[u8] {
    match bytes.iter().rposition(|&b| b == b'\n') {
        Some(at) => &bytes[..=at],
        None => &[],
    }
}

fn skip_first_line(bytes: &[u8]) -> &[u8] {
    match bytes.iter().position(|&b| b == b'\n') {
        Some(at) => &bytes[at + 1..],
        None => &[],
    }
}

/// What the records read so far say; later records win for titles.
#[derive(Default)]
struct Scan {
    cwd: Option<String>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    first_prompt: Option<String>,
}

impl Scan {
    fn lines(&mut self, bytes: &[u8]) {
        for line in bytes.split(|&b| b == b'\n') {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if let Ok(record) = serde_json::from_slice::<Value>(line) {
                self.record(&record);
            }
        }
    }

    fn record(&mut self, record: &Value) {
        if self.cwd.is_none()
            && let Some(cwd) = record["cwd"].as_str().filter(|cwd| !cwd.is_empty())
        {
            self.cwd = Some(cwd.to_string());
        }
        let text = |key: &str| {
            record[key]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        match record["type"].as_str() {
            Some("custom-title") => {
                if let Some(title) = text("customTitle") {
                    self.custom_title = Some(title);
                }
            }
            Some("ai-title") => {
                if let Some(title) = text("aiTitle") {
                    self.ai_title = Some(title);
                }
            }
            Some("user") if self.first_prompt.is_none() => {
                self.first_prompt = prompt_text(record);
            }
            _ => {}
        }
    }

    fn name(&self) -> Option<String> {
        self.custom_title.clone().or_else(|| self.ai_title.clone())
    }
}

/// What a user record says when it is a prompt someone typed: not Claude
/// Code's own notes (`isMeta`), a helper's (`isSidechain`), or a tool's
/// result. Reminders the host wrapped it in are left out; a slash command
/// reads as typed (`/review PR 12`).
fn prompt_text(record: &Value) -> Option<String> {
    if record["isMeta"].as_bool() == Some(true) || record["isSidechain"].as_bool() == Some(true) {
        return None;
    }
    let content = &record["message"]["content"];
    if let Some(command) = super::typed_command(content) {
        return Some(command);
    }
    let parts: Vec<&str> = match content {
        Value::String(text) => vec![text.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect(),
        _ => Vec::new(),
    };
    let text = parts
        .iter()
        .map(|part| strip_wrappers(part))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.trim();
    (!text.is_empty() && !text.starts_with("<local-command-")).then(|| text.to_string())
}

/// `text` without the `<system-reminder>` blocks a host adds, and with
/// pasted text (`<pasted_content …>…</pasted_content>`) as its contents.
fn strip_wrappers(text: &str) -> String {
    let mut out = text.to_string();
    while let Some(start) = out.find("<system-reminder>") {
        let end = out[start..]
            .find("</system-reminder>")
            .map(|at| start + at + "</system-reminder>".len())
            .unwrap_or(out.len());
        out.replace_range(start..end, "");
    }
    while let Some(start) = out.find("<pasted_content") {
        let Some(open_end) = out[start..].find('>').map(|at| start + at + 1) else {
            break;
        };
        out.replace_range(start..open_end, "");
        if let Some(close) = out[start..].find("</pasted_content>") {
            let close = start + close;
            out.replace_range(close..close + "</pasted_content>".len(), "");
        }
    }
    out.trim().to_string()
}

fn millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// What an import does with one conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Not at the destination yet: copied.
    New,
    /// Grew at the source since the last import, and the copy was left
    /// alone: copied again.
    Update,
    /// The copy is what the source holds: nothing to do.
    Same,
    /// The copy was continued at the destination (or was there before any
    /// import): kept as it is, so nothing said there is lost.
    Keep,
    /// The copy was deleted at the destination ([`Deleted`]): not brought
    /// back, whatever the source holds by now.
    Deleted,
    /// Not at the destination, and the note of what was deleted there can't
    /// be read: new or deleted, so not brought.
    Unsure,
}

/// One conversation of an import.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    /// Its entry in the [`Record`]: the transcript's path under `projects`,
    /// with `/` between its parts on every system (`C--work/<id>.jsonl`), as
    /// the same id can sit in two project folders.
    pub key: String,
    pub source: PathBuf,
    pub target: PathBuf,
    pub step: Step,
}

/// What each import copied: the source's size and date it copied, and the
/// copy's size and date right after, by the transcript's path under
/// `projects` ([`Item::key`]). A copy that still has its size and date was
/// not continued at the destination.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub conversations: BTreeMap<String, Copied>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Copied {
    pub source_len: u64,
    pub source_modified_ms: i64,
    pub len: u64,
    pub modified_ms: i64,
    /// The size and date (ms) of the copy this one replaces, noted before
    /// it is put in place: a target that still has them was never replaced
    /// (the import stopped first), so it is refreshed again instead of
    /// being taken as continued here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<(u64, i64)>,
}

impl Record {
    /// The record at `path`; empty when there is none or it cannot be read.
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Write it to `path` (through a temporary file beside it).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        save_json(self, path)
    }
}

/// Write `value` to `path` through a temporary file beside it.
fn save_json(value: &impl Serialize, path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = path.with_extension("json.part");
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    fs::write(&part, bytes)?;
    fs::rename(&part, path)
}

/// The conversations deleted at the destination, by their [`Item::key`]:
/// while there is no copy, an import leaves them out. One restored from the
/// trash is there again, so it counts as any other copy. Kept in a file of
/// its own, apart from the [`Record`]: versions from before it save that one
/// whole and would drop it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Deleted {
    pub conversations: BTreeSet<String>,
}

impl Deleted {
    /// The notes at `path`; empty when there is no such file. One that is
    /// there and can't be read is an error, never taken as empty: saving
    /// over it would lose what it says.
    pub fn load(path: &Path) -> io::Result<Self> {
        let read = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => Err(error),
        };
        read.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
    }

    /// Write them to `path` (through a temporary file beside it).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        save_json(self, path)
    }

    /// Whether the conversation `key` was deleted at the destination. Where
    /// folder names ignore case, so does this: the source and the
    /// destination may spell the same project folder differently.
    fn holds(&self, key: &str) -> bool {
        self.conversations.contains(key)
            || (cfg!(any(windows, target_os = "macos"))
                && self
                    .conversations
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(key)))
    }
}

/// A conversation as it is stored under a config folder: what deleting it
/// takes away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub id: String,
    /// Its entry in the [`Record`] ([`Item::key`]).
    pub key: String,
    /// `<config>/projects/<folder>/<id>.jsonl`.
    pub transcript: PathBuf,
    /// The folder `<id>` beside it, when there is one: its helpers'
    /// transcripts and its tools' results.
    pub folder: Option<PathBuf>,
}

/// The conversation whose transcript is `path`, however it is spelled, when
/// that really is one stored under `config`: a file named by its
/// conversation id, right inside a folder of `<config>/projects`, with no
/// link on the way, `config` included (a Windows junction is one too: std
/// takes it for a link, not a folder), and not inside any of `own`, the
/// user's own Claude Code folders, however `config` gets there. `None` for
/// anything else, so nothing outside is ever taken for a conversation.
pub fn stored(config: &Path, own: &[PathBuf], path: &Path) -> Option<Stored> {
    let id = conversation_id(path)?;
    let projects = config.join("projects");
    let is = |path: &Path, kind: fn(&fs::FileType) -> bool| {
        fs::symlink_metadata(path).is_ok_and(|meta| kind(&meta.file_type()))
    };
    if !is(config, fs::FileType::is_dir) || !is(&projects, fs::FileType::is_dir) {
        return None;
    }
    let folder = fs::canonicalize(path.parent()?).ok()?;
    if folder.parent()? != fs::canonicalize(&projects).ok()? {
        return None;
    }
    if own
        .iter()
        .filter_map(|own| fs::canonicalize(own).ok())
        .any(|own| folder.starts_with(own))
    {
        return None;
    }
    let name = folder.file_name()?;
    let project = projects.join(name);
    let transcript = project.join(path.file_name()?);
    if !is(&project, fs::FileType::is_dir) || !is(&transcript, fs::FileType::is_file) {
        return None;
    }
    let beside = project.join(&id);
    Some(Stored {
        key: format!("{}/{id}.jsonl", name.to_string_lossy()),
        transcript,
        folder: is(&beside, fs::FileType::is_dir).then_some(beside),
        id,
    })
}

/// What importing the conversations of config folder `from` into config
/// folder `into` would do, conversation by conversation, given what earlier
/// imports copied and what was `deleted` there (`None` when its notes can't
/// be read). Each keeps its project folder's name, as Claude Code looks for
/// it there. Empty when both name the same folder.
pub fn plan(from: &Path, into: &Path, record: &Record, deleted: Option<&Deleted>) -> Vec<Item> {
    if same_folder(from, into) {
        return Vec::new();
    }
    let projects = from.join("projects");
    transcripts(from)
        .into_iter()
        .filter(|source| read(source).is_some())
        .filter_map(|source| {
            let relative = source.strip_prefix(&projects).ok()?.to_path_buf();
            let id = conversation_id(&source)?;
            let key = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let target = into.join("projects").join(relative);
            let step = step(&source, &target, &key, record, deleted);
            Some(Item {
                id,
                key,
                source,
                target,
                step,
            })
        })
        .collect()
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Size and date (ms) of the file at `path`.
fn stamp(path: &Path) -> Option<(u64, i64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().map(millis).unwrap_or(0)))
}

fn step(
    source: &Path,
    target: &Path,
    key: &str,
    record: &Record,
    deleted: Option<&Deleted>,
) -> Step {
    let Some(now) = stamp(target) else {
        return match deleted {
            None => Step::Unsure,
            Some(deleted) if deleted.holds(key) => Step::Deleted,
            Some(_) => Step::New,
        };
    };
    let Some(source_now) = stamp(source) else {
        return Step::Same;
    };
    match record.conversations.get(key) {
        Some(copied) if now == (copied.len, copied.modified_ms) => {
            if source_now == (copied.source_len, copied.source_modified_ms) {
                Step::Same
            } else {
                Step::Update
            }
        }
        // The copy an import was replacing when it stopped: still the old one.
        Some(copied) if copied.replaced == Some(now) => Step::Update,
        // A copy made before any record, the same size and date as the
        // source, is that source.
        None if now == source_now => Step::Same,
        _ => Step::Keep,
    }
}

/// What [`import`] did with one [`Item`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Imported {
    /// Copied, and noted in the record.
    Copied,
    /// The copy was continued at the destination (before or during the
    /// import): left as it is, so nothing said there is lost.
    Continued,
    /// Nothing to copy: the copy already holds what the source does
    /// (another import made it), the copy was deleted at the destination (or
    /// may have been), or the source is gone.
    Skipped,
}

/// Why [`import`] failed.
#[derive(Debug)]
pub enum ImportError {
    /// The transcript could not be copied; the copy was left as it was.
    Copy(io::Error),
    /// The record could not be saved; the copy was left as it was, as one
    /// the record does not name would never be refreshed.
    Record(io::Error),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Copy(error) | Self::Record(error) => error.fmt(f),
        }
    }
}

/// Carry out one [`Item`]: copy its transcript when its step is
/// [`Step::New`] or [`Step::Update`], and still is by the files, `record` and
/// `deleted` (as [`plan`] takes it) as they are now. The copy is written beside the target first, ends at the
/// last whole line (Claude Code may be writing the source), and takes the
/// source's date, so lists sort it by when it was last used. It is noted in
/// `record` and `save`d before it is moved into place: a copy the record
/// cannot name is never put there, and one that stops between the two
/// leaves the old copy, which the record still knows by
/// [`Copied::replaced`]. A target that changes meanwhile (continued at the
/// destination), checked again right before the move, is left as it is.
pub fn import(
    item: &Item,
    record: &mut Record,
    deleted: Option<&Deleted>,
    mut save: impl FnMut(&Record) -> io::Result<()>,
) -> Result<Imported, ImportError> {
    let unchanged = |step: Step| match step {
        Step::Keep => Imported::Continued,
        _ => Imported::Skipped,
    };
    if !matches!(item.step, Step::New | Step::Update) {
        return Ok(unchanged(item.step));
    }
    // The plan may be old: the copy may have been continued, or made by
    // another import, since.
    let seen = stamp(&item.target);
    let now = step(&item.source, &item.target, &item.key, record, deleted);
    if !matches!(now, Step::New | Step::Update) {
        return Ok(unchanged(now));
    }
    let Some(parent) = item.target.parent() else {
        return Err(ImportError::Copy(io::Error::other(
            "the target has no folder",
        )));
    };
    let mut source = match File::open(&item.source) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Imported::Skipped),
        Err(error) => return Err(ImportError::Copy(error)),
    };
    let copy = |error| ImportError::Copy(error);
    fs::create_dir_all(parent).map_err(copy)?;
    let meta = source.metadata().map_err(copy)?;
    let source_modified = meta.modified().map_err(copy)?;
    let part = item.target.with_extension("jsonl.importing");
    let drop_part = |error| {
        let _ = fs::remove_file(&part);
        error
    };
    write_part(&mut source, meta.len(), source_modified, &part)
        .map_err(|error| drop_part(copy(error)))?;
    if stamp(&item.target) != seen {
        let _ = fs::remove_file(&part);
        return Ok(Imported::Continued);
    }
    // Moving a file keeps its size and date: the copy's, once in place.
    let Some((len, modified_ms)) = stamp(&part) else {
        return Err(drop_part(copy(io::Error::other(
            "the copy could not be read back",
        ))));
    };
    let previous = record.conversations.insert(
        item.key.clone(),
        Copied {
            // The source as it was, not as copied: a last line still being
            // written is left out of the copy, and an unchanged source must
            // still read as copied on the next run.
            source_len: meta.len(),
            source_modified_ms: millis(source_modified),
            len,
            modified_ms,
            replaced: seen,
        },
    );
    let restore = |record: &mut Record| match previous {
        Some(previous) => {
            record.conversations.insert(item.key.clone(), previous);
        }
        None => {
            record.conversations.remove(&item.key);
        }
    };
    if let Err(error) = save(record) {
        restore(record);
        return Err(drop_part(ImportError::Record(error)));
    }
    // Saving took time: the copy may have been continued meanwhile.
    if stamp(&item.target) != seen {
        restore(record);
        let _ = save(record);
        let _ = fs::remove_file(&part);
        return Ok(Imported::Continued);
    }
    if let Err(error) = fs::rename(&part, &item.target) {
        // Back to what the record said: the copy is still the old one.
        restore(record);
        let _ = save(record);
        return Err(drop_part(copy(error)));
    }
    Ok(Imported::Copied)
}

/// Write the first `len` bytes of `source` to `part`, cut back to the last
/// whole line and dated `modified`; the length it kept. The caller removes
/// `part` when this fails.
fn write_part(source: &mut File, len: u64, modified: SystemTime, part: &Path) -> io::Result<u64> {
    let mut out = File::create(part)?;
    let copied = io::copy(&mut source.take(len), &mut out)?;
    let whole = whole_lines_len(part, copied)?;
    if whole < copied {
        out.set_len(whole)?;
    }
    out.flush()?;
    out.set_modified(modified)?;
    Ok(whole)
}

/// The length of the file's first `len` bytes up to and including their
/// last newline (all of them when they end in one or hold none).
fn whole_lines_len(path: &Path, len: u64) -> io::Result<u64> {
    if len == 0 {
        return Ok(0);
    }
    let mut file = File::open(path)?;
    // Back a window at a time until a newline: a line still being written
    // can be far longer than one window (a pasted image, a large result).
    let mut end = len;
    while end > 0 {
        let start = end.saturating_sub(64 * 1024);
        let window = read_at(&mut file, start, end - start)?;
        if let Some(at) = window.iter().rposition(|&b| b == b'\n') {
            return Ok(start + at as u64 + 1);
        }
        end = start;
    }
    // One line and no newline at all: nothing to cut it back to.
    Ok(len)
}

#[cfg(test)]
mod tests;
