//! Local stats input: Gentle Shell's session files under `sessions/` and
//! Claude Code's transcripts in each Claude profile (streamed once, then
//! cached by mtime and length for the app's life) and the local UTC offset.

use std::collections::HashMap;
use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gentle_core::claude_code::conversations::{conversation_id, transcripts};
use gentle_core::usage::stats::{
    SessionRecord, UNKNOWN, claude_usage_record, text_or, usage_record,
};
use gentle_core::usage::time::parse_iso_ms;
use pi_rpc::file_cache::{FileCache, Stamp};
use serde_json::Value;

/// Session files above this size are skipped rather than streamed.
pub(super) const MAX_SESSION_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct StatsData {
    pub sessions: Vec<SessionRecord>,
    pub files: usize,
    /// How many of `files` are Claude Code transcripts.
    pub claude_files: usize,
    pub skipped_large: Vec<(PathBuf, u64)>,
    pub unreadable: usize,
}

/// Streams one session file: the header line, then only lines that mention
/// `"assistant"`. `None` for a file without a session header.
fn read_session_file(path: &Path, dir: &str) -> std::io::Result<Option<SessionRecord>> {
    let mut reader = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut line = Vec::new();
    let mut record: Option<SessionRecord> = None;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let Some(session) = record.as_mut() else {
            if text.trim().is_empty() {
                continue;
            }
            let header: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if header.get("type").and_then(Value::as_str) != Some("session") {
                return Ok(None);
            }
            record = Some(SessionRecord {
                id: text_or(header.get("id"), UNKNOWN),
                cwd: text_or(header.get("cwd"), ""),
                dir: dir.to_string(),
                started_at: header
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms),
                messages: Vec::new(),
            });
            continue;
        };
        if !text.contains("\"assistant\"") {
            continue;
        }
        if let Some(usage) = serde_json::from_str::<Value>(&text)
            .ok()
            .as_ref()
            .and_then(usage_record)
        {
            session.messages.push(usage);
        }
    }
    if let Some(record) = record.as_mut()
        && record.started_at.is_none()
    {
        record.started_at = record.messages.first().map(|m| m.timestamp);
    }
    Ok(record)
}

/// Streams one Claude Code transcript: only lines that mention
/// `"assistant"`, one usage per message id (the last record wins). The
/// conversation's id is the file's name and its folder the first `cwd`.
fn read_claude_file(path: &Path, dir: &str) -> std::io::Result<Option<SessionRecord>> {
    let Some(id) = conversation_id(path) else {
        return Ok(None);
    };
    let mut reader = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut line = Vec::new();
    let mut cwd = String::new();
    let mut by_message: HashMap<String, usize> = HashMap::new();
    let mut messages = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        if !text.contains("\"assistant\"") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some((message, usage)) = claude_usage_record(&entry) else {
            continue;
        };
        if cwd.is_empty() {
            cwd = text_or(entry.get("cwd"), "");
        }
        match by_message.get(&message) {
            Some(&index) => messages[index] = usage,
            None => {
                by_message.insert(message, messages.len());
                messages.push(usage);
            }
        }
    }
    Ok(Some(SessionRecord {
        id,
        cwd,
        dir: dir.to_string(),
        started_at: messages.iter().map(|m| m.timestamp).min(),
        messages,
    }))
}

/// The Claude Code folder of every Claude profile under `profiles`.
pub fn claude_configs(profiles: &Path) -> Vec<PathBuf> {
    let mut configs: Vec<PathBuf> = std::fs::read_dir(profiles)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.path().join("claude"))
        .filter(|config| config.is_dir())
        .collect();
    configs.sort();
    configs
}

fn last_usage_at(record: &SessionRecord) -> i64 {
    record
        .messages
        .iter()
        .map(|m| m.timestamp)
        .max()
        .unwrap_or(i64::MIN)
}

/// Parsed session files, kept for the app's life so opening Stats again
/// only reads new or changed ones.
static SESSION_RECORDS: FileCache<Option<SessionRecord>> = FileCache::new(16_384);

/// Which reader a file takes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Shell,
    Claude,
}

/// Gentle Shell's top-level session files (`sessions/<dir>/*.jsonl`; nested
/// subagent runs live deeper and are excluded, like Pi's
/// `listSessionFiles`) and the conversations in each Claude Code folder of
/// `claude` (its helpers' transcripts are left out the same way). Copies of
/// one session id keep the richer one.
pub fn load_sessions(root: &Path, claude: &[PathBuf], max_bytes: u64) -> StatsData {
    load_sessions_in(&SESSION_RECORDS, root, claude, max_bytes)
}

fn load_sessions_in(
    cache: &FileCache<Option<SessionRecord>>,
    root: &Path,
    claude: &[PathBuf],
    max_bytes: u64,
) -> StatsData {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = entry.file_name().to_string_lossy().into_owned();
        for child in std::fs::read_dir(entry.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = child.path();
            if child.file_type().is_ok_and(|t| t.is_file())
                && path.extension().is_some_and(|e| e == "jsonl")
            {
                files.push((Kind::Shell, path, dir.clone()));
            }
        }
    }
    for config in claude {
        for path in transcripts(config) {
            let dir = path
                .parent()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            files.push((Kind::Claude, path, dir));
        }
    }
    files.sort();
    let mut data = StatsData {
        files: files.len(),
        claude_files: files
            .iter()
            .filter(|(kind, ..)| *kind == Kind::Claude)
            .count(),
        ..StatsData::default()
    };
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for (kind, path, dir) in files {
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                data.unreadable += 1;
                continue;
            }
        };
        let size = meta.len();
        if size > max_bytes {
            data.skipped_large.push((path, size));
            continue;
        }
        let stamp = Stamp::from_metadata(&meta);
        let read = match cache.get(&path, stamp) {
            Some(cached) => Ok(cached),
            // Read errors are not cached; the next load tries again.
            None => match kind {
                Kind::Shell => read_session_file(&path, &dir),
                Kind::Claude => read_claude_file(&path, &dir),
            }
            .inspect(|record| cache.insert(&path, stamp, record.clone())),
        };
        let record = match read {
            Ok(Some(record)) => record,
            Ok(None) => continue,
            Err(_) => {
                data.unreadable += 1;
                continue;
            }
        };
        if record.id == UNKNOWN {
            data.sessions.push(record);
            continue;
        }
        match by_id.get(&record.id) {
            Some(&index) => {
                let kept = &data.sessions[index];
                let replace = if record.messages.len() != kept.messages.len() {
                    record.messages.len() > kept.messages.len()
                } else {
                    last_usage_at(&record) > last_usage_at(kept)
                };
                if replace {
                    data.sessions[index] = record;
                }
            }
            None => {
                by_id.insert(record.id.clone(), data.sessions.len());
                data.sessions.push(record);
            }
        }
    }
    data
}

/// The local UTC offset in seconds right now (DST drift across a 30-day
/// chart is ignored). Falls back to UTC when it cannot be determined.
/// Render paths call this, so the probe runs at most once per
/// [`OFFSET_REFRESH`] process-wide instead of spawning on every frame.
pub(crate) fn local_offset_secs() -> i64 {
    static CACHE: Mutex<Option<(Instant, i64)>> = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cached_offset(&mut cache, Instant::now(), probe_offset_secs)
}

/// How long a probed offset is reused before asking again, so a DST change
/// still lands within a minute.
const OFFSET_REFRESH: Duration = Duration::from_secs(60);

/// The offset in `cache` while it is younger than [`OFFSET_REFRESH`] at
/// `now`; otherwise `probe`s again. A failed probe keeps the previous
/// offset (UTC when there is none) until the next refresh.
fn cached_offset(
    cache: &mut Option<(Instant, i64)>,
    now: Instant,
    probe: impl FnOnce() -> Option<i64>,
) -> i64 {
    if let Some((at, offset)) = *cache
        && now.saturating_duration_since(at) < OFFSET_REFRESH
    {
        return offset;
    }
    let offset = probe().unwrap_or_else(|| cache.map_or(0, |(_, offset)| offset));
    *cache = Some((now, offset));
    offset
}

/// Asks the system for the local UTC offset; `None` when it cannot tell.
#[cfg(not(windows))]
fn probe_offset_secs() -> Option<i64> {
    let output = pi_rpc::command("date").arg("+%z").output();
    if let Ok(output) = output {
        let text = String::from_utf8_lossy(&output.stdout);
        let t = text.trim().as_bytes();
        if t.len() == 5 && matches!(t[0], b'+' | b'-') && t[1..].iter().all(u8::is_ascii_digit) {
            let n = |i: usize| (t[i] - b'0') as i64;
            let secs = ((n(1) * 10 + n(2)) * 60 + n(3) * 10 + n(4)) * 60;
            return Some(if t[0] == b'-' { -secs } else { secs });
        }
    }
    None
}

/// Asks the system for the local UTC offset; `None` when it cannot tell.
#[cfg(windows)]
fn probe_offset_secs() -> Option<i64> {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: it only fills the struct it is given.
    let season = unsafe { GetTimeZoneInformation(&mut zone) };
    windows_offset_secs(season, zone.Bias, zone.StandardBias, zone.DaylightBias)
}

/// The UTC offset in what `GetTimeZoneInformation` answered: `season` (0 no
/// daylight saving, 1 standard time, 2 daylight time, anything else failed)
/// and the minutes to add to local time to get UTC.
#[cfg(windows)]
fn windows_offset_secs(season: u32, bias: i32, standard: i32, daylight: i32) -> Option<i64> {
    let minutes = match season {
        0 => bias,
        1 => bias + standard,
        2 => bias + daylight,
        _ => return None,
    };
    Some(-i64::from(minutes) * 60)
}

#[cfg(test)]
mod tests {
    use super::{MAX_SESSION_BYTES, OFFSET_REFRESH, cached_offset, load_sessions};
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    #[cfg(windows)]
    #[test]
    fn windows_gives_the_offset_of_the_season_it_is_in() {
        use super::windows_offset_secs as offset;
        // Buenos Aires has no daylight saving; Madrid, winter and summer.
        assert_eq!(offset(0, 180, 0, -60), Some(-3 * 3600));
        assert_eq!(offset(1, -60, 0, -60), Some(3600));
        assert_eq!(offset(2, -60, 0, -60), Some(2 * 3600));
        assert_eq!(offset(u32::MAX, 180, 0, 0), None);
    }

    /// What the app shows must be the clock's own zone, not a UTC fallback.
    #[test]
    fn the_system_tells_its_offset() {
        assert!(super::probe_offset_secs().is_some());
    }

    #[test]
    fn the_local_offset_is_probed_at_most_once_a_minute() {
        let probes = Cell::new(0);
        let probe = |answer: Option<i64>| {
            let probes = &probes;
            move || {
                probes.set(probes.get() + 1);
                answer
            }
        };
        let start = Instant::now();
        let mut cache = None;

        assert_eq!(
            cached_offset(&mut cache, start, probe(Some(-10_800))),
            -10_800
        );
        assert_eq!(probes.get(), 1);

        // Within the minute: no probe, the cached offset.
        let soon = start + OFFSET_REFRESH - Duration::from_secs(1);
        assert_eq!(cached_offset(&mut cache, soon, probe(Some(3_600))), -10_800);
        assert_eq!(probes.get(), 1);

        // After the minute: probed again, so a DST change lands.
        let later = start + OFFSET_REFRESH;
        assert_eq!(
            cached_offset(&mut cache, later, probe(Some(-7_200))),
            -7_200
        );
        assert_eq!(probes.get(), 2);

        // A failed probe keeps the previous offset.
        let after = later + OFFSET_REFRESH;
        assert_eq!(cached_offset(&mut cache, after, probe(None)), -7_200);
        assert_eq!(probes.get(), 3);

        // With nothing cached, a failed probe falls back to UTC.
        let mut empty = None;
        assert_eq!(cached_offset(&mut empty, start, probe(None)), 0);
        assert_eq!(probes.get(), 4);
    }
    use crate::features::usage::now_ms;
    use gentle_core::usage::stats::{StatsRange, aggregate_stats};
    use gentle_core::usage::time::{DAY, civil_from_days};
    use serde_json::json;

    const NOW: i64 = 1_762_400_000_000;

    fn iso(ms: i64) -> String {
        let days = ms.div_euclid(DAY * 1000);
        let rem = ms.rem_euclid(DAY * 1000) / 1000;
        let (y, m, d) = civil_from_days(days);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
            rem / 3600,
            (rem % 3600) / 60,
            rem % 60
        )
    }

    fn assistant(
        ms: i64,
        provider: &str,
        model: &str,
        input: u64,
        output: u64,
        cost: f64,
    ) -> String {
        json!({
            "type": "message",
            "timestamp": iso(ms),
            "message": { "role": "assistant", "provider": provider, "model": model,
                         "usage": { "input": input, "output": output, "cacheRead": 10, "cacheWrite": 0, "cost": { "total": cost } } }
        })
        .to_string()
    }

    #[test]
    fn stats_aggregate_over_synthetic_session_dir() {
        let root = std::env::temp_dir().join(format!(
            "gentle-usage-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let day = DAY * 1000;
        let write = |dir: &str, name: &str, lines: &[String]| {
            let path = root.join(dir);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(name), lines.join("\n")).unwrap();
        };
        let header = |id: &str, cwd: &str, ms: i64| {
            json!({ "type": "session", "id": id, "cwd": cwd, "timestamp": iso(ms) }).to_string()
        };
        write(
            "--Users-me-alpha--",
            "a.jsonl",
            &[
                header("s1", "/Users/me/alpha", NOW - 2 * day),
                json!({ "type": "message", "timestamp": iso(NOW - 2 * day), "message": { "role": "user", "content": "hi" } }).to_string(),
                assistant(NOW - 2 * day, "anthropic", "claude", 100, 50, 0.5),
                assistant(NOW - day, "openai-codex", "gpt", 200, 100, 0.25),
                "{ not json \"assistant\"".into(),
            ],
        );
        // A second copy of s1 with fewer records loses.
        write(
            "--Users-me-alpha--",
            "b.jsonl",
            &[
                header("s1", "/Users/me/alpha", NOW - 2 * day),
                assistant(NOW, "x", "x", 1, 1, 9.0),
            ],
        );
        write(
            "--Users-me-beta--",
            "c.jsonl",
            &[
                header("s2", "", NOW - 40 * day),
                assistant(NOW - 40 * day, "anthropic", "claude", 1000, 0, 1.0),
                assistant(NOW, "anthropic", "claude", 10, 0, 0.0),
            ],
        );
        write("--Users-me-beta--", "notes.txt", &["ignored".into()]);
        write(
            "--Users-me-beta--",
            "no-header.jsonl",
            &[assistant(NOW, "anthropic", "claude", 1, 1, 1.0)],
        );
        write(
            "--Users-me-beta--/nested",
            "sub.jsonl",
            &[
                header("s3", "", NOW),
                assistant(NOW, "a", "nested", 5, 5, 5.0),
            ],
        );

        let data = load_sessions(&root, &[], MAX_SESSION_BYTES);
        assert_eq!(data.files, 4, "only sessions/<dir>/*.jsonl");
        assert_eq!(data.sessions.len(), 2);
        assert!(data.skipped_large.is_empty());

        let all = aggregate_stats(&data.sessions, StatsRange::All, NOW, 0);
        assert_eq!(all.sessions, 2);
        assert_eq!(all.messages, 4);
        assert_eq!(all.totals.input, 1310);
        assert_eq!(all.totals.output, 150);
        assert_eq!(all.totals.cache_read, 40);
        assert_eq!(all.totals.total, 1310 + 150 + 40);
        assert!((all.totals.cost - 1.75).abs() < 1e-9);
        assert_eq!(all.models[0].model, "claude");
        assert_eq!(all.models[0].messages, 3);
        assert_eq!(all.models[0].tokens, 160 + 1010 + 20);
        assert_eq!(all.models[1].model, "gpt");
        assert_eq!(all.projects.len(), 2);
        assert_eq!(
            all.projects[0].project, "--Users-me-beta--",
            "a header without cwd falls back to the session dir"
        );
        assert_eq!(all.projects[0].sessions, 1);
        assert_eq!(all.projects[1].project, "/Users/me/alpha");
        assert_eq!(all.projects[1].messages, 2);
        assert_eq!(all.daily.len(), 30);
        assert_eq!(all.daily.last().unwrap().tokens, 20);
        assert_eq!(all.daily[29 - 2].tokens, 160);
        assert!((all.daily[29 - 1].cost - 0.25).abs() < 1e-9);
        assert_eq!(all.active_days, 4);

        let week = aggregate_stats(&data.sessions, StatsRange::Week, NOW, 0);
        assert_eq!(week.messages, 3, "the 40-day-old message is outside 7d");
        assert_eq!(week.sessions, 2);
        assert_eq!(week.daily, all.daily, "the chart ignores the range");

        let capped = load_sessions(&root, &[], 10);
        assert_eq!(capped.skipped_large.len(), 4);
        assert!(capped.sessions.is_empty());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn session_records_are_cached_by_mtime_and_len() {
        use pi_rpc::file_cache::FileCache;
        use std::time::{Duration, UNIX_EPOCH};
        let root = std::env::temp_dir().join(format!(
            "gentle-usage-cache-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let dir = root.join("--w--");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.jsonl");
        let write = |cost: f64| {
            let lines = [
                json!({ "type": "session", "id": "s1", "cwd": "/w", "timestamp": iso(NOW) })
                    .to_string(),
                assistant(NOW, "anthropic", "claude", 100, 50, cost),
            ];
            std::fs::write(&path, lines.join("\n")).unwrap();
        };
        let set_mtime = |secs: u64| {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        };
        let cost = |data: &super::StatsData| data.sessions[0].messages[0].cost;
        let cache = FileCache::new(8);

        write(0.5);
        set_mtime(7_000_000);
        let first = super::load_sessions_in(&cache, &root, &[], MAX_SESSION_BYTES);
        assert_eq!(cost(&first), 0.5);

        // Same mtime and length: the cached record, not the new cost.
        write(0.7);
        set_mtime(7_000_000);
        let cached = super::load_sessions_in(&cache, &root, &[], MAX_SESSION_BYTES);
        assert_eq!(cached.sessions, first.sessions);

        set_mtime(7_000_001);
        let fresh = super::load_sessions_in(&cache, &root, &[], MAX_SESSION_BYTES);
        assert_eq!(cost(&fresh), 0.7);
        assert_eq!(
            fresh.sessions,
            load_sessions(&root, &[], MAX_SESSION_BYTES).sessions
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn claude_code_conversations_count_once_per_message_beside_gentle_shell_s() {
        let root = std::env::temp_dir().join(format!(
            "gentle-usage-claude-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let sessions = root.join("sessions");
        let profiles = root.join("profiles");
        let project = profiles.join("default/claude/projects/C--work");
        std::fs::create_dir_all(sessions.join("--w--")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(profiles.join("empty")).unwrap();
        std::fs::write(
            sessions.join("--w--/a.jsonl"),
            [
                json!({ "type": "session", "id": "s1", "cwd": "/w", "timestamp": iso(NOW) })
                    .to_string(),
                assistant(NOW, "openai", "gpt", 100, 50, 0.5),
            ]
            .join("\n"),
        )
        .unwrap();
        let claude = |ms: i64, id: &str, output: u64| {
            json!({
                "type": "assistant", "timestamp": iso(ms), "cwd": "C:\\work",
                "message": { "id": id, "model": "claude-opus-5-5",
                             "usage": { "input_tokens": 10, "output_tokens": output } }
            })
            .to_string()
        };
        let conversation = "0b6c1a2e-1111-2222-3333-444455556666";
        std::fs::write(
            project.join(format!("{conversation}.jsonl")),
            [
                json!({ "type": "user", "cwd": "C:\\work", "message": { "role": "user", "content": "hi" } })
                    .to_string(),
                // One message written as two records repeats its usage.
                claude(NOW - 2_000, "msg_1", 5),
                claude(NOW - 1_000, "msg_1", 5),
                claude(NOW, "msg_2", 20),
            ]
            .join("\n"),
        )
        .unwrap();
        // A helper's transcript is not a conversation.
        std::fs::write(project.join("agent-x.jsonl"), claude(NOW, "msg_9", 99)).unwrap();

        let configs = super::claude_configs(&profiles);
        assert_eq!(configs, vec![profiles.join("default").join("claude")]);
        let data = load_sessions(&sessions, &configs, MAX_SESSION_BYTES);
        assert_eq!((data.files, data.claude_files), (2, 1));
        let summary = aggregate_stats(&data.sessions, StatsRange::All, NOW, 0);
        assert_eq!(summary.sessions, 2);
        assert_eq!(summary.messages, 3);
        assert_eq!(summary.totals.total, 160 + 15 + 30);
        let claude_project = summary
            .projects
            .iter()
            .find(|p| p.project == "C:\\work")
            .unwrap();
        assert_eq!((claude_project.messages, claude_project.cost), (2, 0.0));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
