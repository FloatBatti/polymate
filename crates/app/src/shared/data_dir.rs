//! The app's own folder: `<data dir>/polymate/` (workspaces,
//! settings, the single-instance record, the toolchain it installs).
//!
//! `POLYMATE_DATA_DIR` replaces it. A build started with it is a
//! separate app next to the installed one (its own window, workspaces and
//! settings) while Gentle Shell, its homes and sign-ins stay the real ones,
//! which is how a pull request is tried without setting providers up again
//! (docs/development.md, Isolated testing).

use std::path::PathBuf;

const OVERRIDE: &str = "POLYMATE_DATA_DIR";

/// Whether this build runs as an isolated copy (`POLYMATE_DATA_DIR`).
pub fn overridden() -> bool {
    std::env::var_os(OVERRIDE).is_some_and(|dir| !dir.is_empty())
}

/// The folder's names before the app was renamed polymate, newest first.
const FORMERS: [&str; 2] = ["batrix-ai", "float-ai-ui"];

/// The app's folder; `None` when the system has no data directory.
pub fn app() -> Option<PathBuf> {
    match std::env::var_os(OVERRIDE) {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => dirs::data_dir().map(|dir| {
            static FOLDER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
            FOLDER
                .get_or_init(|| adopt_former(&dir, |from, to| std::fs::rename(from, to)))
                .clone()
        }),
    }
}

/// The folders under the app's former names, newest first, which `app`
/// moves to the new one; none for an isolated copy or without a data
/// directory. Only Windows keeps a PATH entry inside them (`platform::gsd`).
#[cfg(windows)]
pub fn formers() -> Vec<PathBuf> {
    match dirs::data_dir() {
        Some(dir) if !overridden() => FORMERS.iter().map(|name| dir.join(name)).collect(),
        _ => Vec::new(),
    }
}

/// Move the folder of the app's newest former name to the new one, once, so
/// workspaces and settings carry over, and return the folder to use.
/// Nothing moves when the new folder exists or no former one does. A
/// failed move (`rename`) keeps using the former folder for this run, so
/// nothing is left behind in it, says why on stderr and tries again on the
/// next start; when another process moved it first, the new folder is used.
/// After a move, the absolute paths saved inside that still name the former
/// folder are pointed at the new one (`finish_repoint`), on this start or,
/// when that walk is cut short, on a later one.
fn adopt_former(
    data: &std::path::Path,
    rename: impl FnOnce(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
) -> PathBuf {
    let new = data.join("polymate");
    let former = FORMERS
        .iter()
        .map(|name| data.join(name))
        .find(|dir| dir.is_dir());
    let mut moved_from = None;
    if let Some(former) = former.filter(|_| !new.exists()) {
        // Written inside the former folder so it moves with it: a start that
        // stops before every saved path is rewritten finds it in the new
        // folder and finishes the walk.
        let marker = former.join(REPOINT_MARKER);
        if let Err(error) = std::fs::write(&marker, former.to_string_lossy().as_bytes()) {
            eprintln!("Could not write {}: {error}", marker.display());
        }
        if let Err(error) = rename(&former, &new) {
            // A later move writes a fresh marker.
            let _ = std::fs::remove_file(&marker);
            // Another instance starting at the same time may have moved it.
            if !new.is_dir() {
                eprintln!(
                    "Could not move {} to {}: {error}. Using {} until the next start.",
                    former.display(),
                    new.display(),
                    former.display()
                );
                return former;
            }
        } else {
            moved_from = Some(former);
        }
    }
    finish_repoint(&new, moved_from.as_deref());
    new
}

/// The file, inside the app's folder, that records the former folder whose
/// saved paths are still being pointed at the new one.
const REPOINT_MARKER: &str = ".polymate-repoint";

/// Point the saved paths in `new` that name the former folder at `new`: the
/// one recorded in `new`'s marker, else `moved_from`, the folder this start
/// just moved. The marker is removed only once every file was rewritten, so
/// a walk cut short runs again on the next start; rewritten paths no longer
/// match, so walking twice changes nothing more.
fn finish_repoint(new: &std::path::Path, moved_from: Option<&std::path::Path>) {
    let marker = new.join(REPOINT_MARKER);
    let recorded = std::fs::read_to_string(&marker).ok().map(PathBuf::from);
    if recorded
        .as_deref()
        .is_some_and(|former| !former.is_absolute())
    {
        // Not a path this app wrote (an empty or cut short marker): it would
        // match text that names no folder, so nothing is walked.
        eprintln!("Ignoring {}: it names no folder.", marker.display());
        let _ = std::fs::remove_file(&marker);
        return;
    }
    let Some(former) = recorded.as_deref().or(moved_from) else {
        return;
    };
    let tries = new.join(REPOINT_TRIES);
    if !repoint_saved_paths(former, new) {
        // A file that can never be rewritten (read-only, unreadable) would
        // make every start walk the whole folder again: after a few walks
        // that each failed, the paths left are said and the walks stop.
        let failed = std::fs::read_to_string(&tries)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0)
            + 1;
        if failed < REPOINT_ATTEMPTS {
            let _ = std::fs::write(&tries, failed.to_string());
            return;
        }
        eprintln!(
            "Stopped pointing saved paths at {} after {failed} attempts: the files named above still name {}.",
            new.display(),
            former.display()
        );
    }
    for file in [&marker, &tries] {
        match std::fs::remove_file(file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("Could not remove {}: {error}", file.display());
            }
            _ => {}
        }
    }
}

/// How many failed walks `finish_repoint` counts so far, next to the marker.
const REPOINT_TRIES: &str = ".polymate-repoint-tries";
/// The walks that may fail before `finish_repoint` stops trying.
const REPOINT_ATTEMPTS: u32 = 3;

/// Folders inside the app's folder that hold no file of the app's own
/// (installed tools, packages, repositories), so the walk skips them.
const NOT_OURS: [&str; 5] = ["node_modules", ".git", "toolchain", "python", "bin"];
/// How deep the walk goes: a profile's `claude/settings.json` is four
/// levels down.
const MAX_DEPTH: usize = 6;
/// Larger files are not the app's settings or records.
const MAX_SIZE: u64 = 5 * 1024 * 1024;

/// Point the absolute paths that the app's JSON files inside `new` saved
/// under `former` at `new`: a workspace's Claude Code transcript, the Gentle
/// AI hooks the kit wrote into a profile's `claude/settings.json`, the kit's
/// record of installed programs. Without it, those paths name a folder that
/// no longer exists. Only `.json` files: Claude Code's own `.jsonl`
/// transcripts are left as they are. A failure is said on stderr and never
/// stops the start; whether every file was read and rewritten is returned.
fn repoint_saved_paths(former: &std::path::Path, new: &std::path::Path) -> bool {
    let spellings = spellings(former, new);
    let mut folders = vec![(new.to_path_buf(), 0)];
    let mut done = true;
    while let Some((dir, depth)) = folders.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                eprintln!("Could not read {}: {error}", dir.display());
                done = false;
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let skipped = entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| NOT_OURS.contains(&name));
                if depth < MAX_DEPTH && !skipped {
                    folders.push((path, depth + 1));
                }
            } else if kind.is_file()
                && path.extension().is_some_and(|ext| ext == "json")
                && entry.metadata().is_ok_and(|meta| meta.len() <= MAX_SIZE)
                && let Err(error) = repoint_file(&path, &spellings)
            {
                eprintln!("Could not update the paths in {}: {error}", path.display());
                done = false;
            }
        }
    }
    done
}

/// The former folder's path and the new one's, in the three ways a JSON
/// file may hold it: as written, JSON-escaped and with forward slashes.
fn spellings(former: &std::path::Path, new: &std::path::Path) -> Vec<(String, String)> {
    let (former, new) = (former.to_string_lossy(), new.to_string_lossy());
    let mut spellings: Vec<(String, String)> = vec![
        (former.to_string(), new.to_string()),
        (former.replace('\\', "\\\\"), new.replace('\\', "\\\\")),
        (former.replace('\\', "/"), new.replace('\\', "/")),
    ];
    spellings.dedup();
    spellings
}

fn repoint_file(path: &std::path::Path, spellings: &[(String, String)]) -> std::io::Result<()> {
    let Ok(text) = std::fs::read_to_string(path) else {
        // Not text: not one of the app's files.
        return Ok(());
    };
    let changed = spellings
        .iter()
        .fold(text.clone(), |text, (from, to)| repoint(&text, from, to));
    if changed == text {
        return Ok(());
    }
    // Named after this process, so two starts finishing the same walk never
    // write into one temporary file.
    let temp = path.with_extension(format!("json.{}.polymate-move.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temp);
    // As `profiles::files::write_atomic` does: private until it takes the
    // original's permissions, which a settings file holding a key keeps.
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        std::io::Write::write_all(&mut file, changed.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::set_permissions(&temp, std::fs::metadata(path)?.permissions())?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// `text` with `from` turned into `to` wherever it is a whole folder: followed
/// by a path separator or a closing quote, so `batrix-ai-old` stays, and not
/// preceded by a byte of a path, so `/mnt/x/home/me/...` stays when `from` is
/// `/home/me/...`. Windows paths compare without regard to case, as the file
/// system does.
fn repoint(text: &str, from: &str, to: &str) -> String {
    let fold = |s: &str| {
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s.to_string()
        }
    };
    // ASCII case folding keeps every byte offset, so matches in the folded
    // text index the original.
    let (haystack, needle) = (fold(text), fold(from));
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (at, _) in haystack.match_indices(&needle) {
        let end = at + needle.len();
        let starts = at
            .checked_sub(1)
            .and_then(|before| text.as_bytes().get(before))
            .is_none_or(|&byte| !is_path_byte(byte));
        if starts && matches!(text.as_bytes().get(end), Some(b'\\' | b'/' | b'"' | b'\'')) {
            out.push_str(&text[last..at]);
            out.push_str(to);
            last = end;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// Whether `byte` may be part of a folder name, so a match right after it is
/// the tail of a longer path rather than the folder itself. A separator, a colon or a quote before a match starts the folder's own
/// path (`file:///`, a `:` list, a `\\?\` path), so those do not count.
fn is_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMER: &str = FORMERS[0];

    #[test]
    fn the_former_folder_moves_once_and_never_over_a_new_one() {
        let data = std::env::temp_dir().join(format!("poly-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(data.join(FORMER)).unwrap();
        std::fs::write(data.join(FORMER).join("settings.json"), "{}").unwrap();
        let rename = |from: &std::path::Path, to: &std::path::Path| std::fs::rename(from, to);

        // A move that fails uses the former folder this run and creates no
        // new one, so the next start tries again.
        let failed = adopt_former(&data, |_, _| Err(std::io::Error::other("in use")));
        assert_eq!(failed, data.join(FORMER));
        assert!(failed.join("settings.json").is_file());
        assert!(!data.join("polymate").exists());
        // A later move writes a fresh marker, so none is left behind.
        assert!(!failed.join(REPOINT_MARKER).exists());

        assert_eq!(adopt_former(&data, rename), data.join("polymate"));
        assert!(data.join("polymate").join("settings.json").is_file());
        assert!(!data.join(FORMER).exists());
        // Every saved path was walked, so the walk is not resumed.
        assert!(!data.join("polymate").join(REPOINT_MARKER).exists());
        // A former folder that comes back later stays where it is.
        std::fs::create_dir_all(data.join(FORMER)).unwrap();
        assert_eq!(adopt_former(&data, rename), data.join("polymate"));
        assert!(data.join(FORMER).is_dir());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_move_another_start_made_first_uses_the_new_folder() {
        let data = std::env::temp_dir().join(format!("poly-raced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(data.join(FORMER)).unwrap();
        let moved = adopt_former(&data, |from, to| {
            std::fs::rename(from, to).unwrap();
            Err(std::io::Error::other("already moved"))
        });
        assert_eq!(moved, data.join("polymate"));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_move_points_the_saved_paths_at_the_new_folder() {
        let data = std::env::temp_dir().join(format!("poly-repoint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let (former, new) = (data.join(FORMER), data.join("polymate"));
        let profile = former.join("profiles").join("work").join("claude");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::create_dir_all(former.join("toolchain")).unwrap();
        let native = former.to_string_lossy().to_string();
        let escaped = native.replace('\\', "\\\\");
        let slashed = native.replace('\\', "/");
        let transcript = format!(
            "{escaped}{sep}transcripts{sep}a.jsonl",
            sep = std::path::MAIN_SEPARATOR_STR.replace('\\', "\\\\")
        );
        std::fs::write(
            former.join("workspaces.json"),
            format!("{{\"claude_transcript\":\"{transcript}\",\"other\":\"{escaped}-old\"}}"),
        )
        .unwrap();
        let hook = format!(
            "{{\"command\":\"\\\"{slashed}/profiles/work/claude/batrix/bin/gentle-ai\\\"\",\"dir\":\"{escaped}\"}}"
        );
        std::fs::write(profile.join("settings.json"), &hook).unwrap();
        let untouched = "{\"cwd\":\"C:/Projects/batrix-ai/src\"}";
        std::fs::write(former.join("settings.json"), untouched).unwrap();
        let transcript_text = format!("{{\"cwd\":\"{escaped}\"}}\n");
        std::fs::write(profile.join("history.jsonl"), &transcript_text).unwrap();
        let tool = format!("{{\"home\":\"{escaped}\"}}");
        std::fs::write(former.join("toolchain").join("package.json"), &tool).unwrap();
        let native_text = format!("{native}{}x", std::path::MAIN_SEPARATOR);
        std::fs::write(former.join("native.json"), &native_text).unwrap();

        assert_eq!(
            adopt_former(&data, |from, to| std::fs::rename(from, to)),
            new
        );
        let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap();
        let new_native = new.to_string_lossy().to_string();
        let new_escaped = new_native.replace('\\', "\\\\");
        let new_slashed = new_native.replace('\\', "/");
        assert_eq!(
            read(new.join("workspaces.json")),
            format!(
                "{{\"claude_transcript\":\"{}\",\"other\":\"{escaped}-old\"}}",
                transcript.replace(&escaped, &new_escaped)
            )
        );
        let settings = new.join("profiles").join("work").join("claude");
        assert_eq!(
            read(settings.join("settings.json")),
            format!(
                "{{\"command\":\"\\\"{new_slashed}/profiles/work/claude/batrix/bin/gentle-ai\\\"\",\"dir\":\"{new_escaped}\"}}"
            )
        );
        assert_eq!(read(new.join("settings.json")), untouched);
        assert_eq!(read(settings.join("history.jsonl")), transcript_text);
        assert_eq!(read(new.join("toolchain").join("package.json")), tool);
        assert_eq!(
            read(new.join("native.json")),
            format!("{new_native}{}x", std::path::MAIN_SEPARATOR)
        );
        assert!(
            std::fs::read_dir(&settings)
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".tmp"))
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn nothing_is_rewritten_when_nothing_moves() {
        let data = std::env::temp_dir().join(format!("poly-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let former = data.join(FORMER);
        std::fs::create_dir_all(&former).unwrap();
        let escaped = former.to_string_lossy().replace('\\', "\\\\");
        let text = format!("{{\"dir\":\"{escaped}\"}}");
        std::fs::write(former.join("workspaces.json"), &text).unwrap();
        let failed = adopt_former(&data, |_, _| Err(std::io::Error::other("in use")));
        assert_eq!(failed, former);
        assert_eq!(
            std::fs::read_to_string(former.join("workspaces.json")).unwrap(),
            text
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn the_newest_former_name_wins_and_an_older_one_still_moves() {
        let data = std::env::temp_dir().join(format!("poly-formers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let rename = |from: &std::path::Path, to: &std::path::Path| std::fs::rename(from, to);
        for name in FORMERS {
            std::fs::create_dir_all(data.join(name)).unwrap();
            std::fs::write(data.join(name).join("from"), name).unwrap();
        }
        assert_eq!(adopt_former(&data, rename), data.join("polymate"));
        let moved = std::fs::read_to_string(data.join("polymate").join("from")).unwrap();
        assert_eq!(moved, "batrix-ai");
        assert!(data.join("float-ai-ui").is_dir());

        // Only the oldest name there: it moves too.
        std::fs::remove_dir_all(data.join("polymate")).unwrap();
        assert_eq!(adopt_former(&data, rename), data.join("polymate"));
        let moved = std::fs::read_to_string(data.join("polymate").join("from")).unwrap();
        assert_eq!(moved, "float-ai-ui");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_walk_cut_short_is_finished_by_a_later_start() {
        let data = std::env::temp_dir().join(format!("poly-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let (former, new) = (data.join(FORMER), data.join("polymate"));
        std::fs::create_dir_all(&former).unwrap();
        let escaped = former.to_string_lossy().replace('\\', "\\\\");
        let new_escaped = new.to_string_lossy().replace('\\', "\\\\");
        let saved = format!("{{\"dir\":\"{escaped}\"}}");
        let rewritten = format!("{{\"dir\":\"{new_escaped}\"}}");
        for name in ["a.json", "b.json"] {
            std::fs::write(former.join(name), &saved).unwrap();
        }
        // A folder where b.json's temporary file goes makes its rewrite fail.
        let blocked = former.join(format!("b.json.{}.polymate-move.tmp", std::process::id()));
        std::fs::create_dir_all(&blocked).unwrap();
        let rename = |from: &std::path::Path, to: &std::path::Path| std::fs::rename(from, to);

        assert_eq!(adopt_former(&data, rename), new);
        let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap();
        assert_eq!(read(new.join("a.json")), rewritten);
        assert_eq!(read(new.join("b.json")), saved);
        assert_eq!(read(new.join(REPOINT_MARKER)), former.to_string_lossy());
        assert_eq!(read(new.join(REPOINT_TRIES)), "1");

        std::fs::remove_dir(new.join(blocked.file_name().unwrap())).unwrap();
        let later = adopt_former(&data, |_, _| panic!("nothing moves twice"));
        assert_eq!(later, new);
        assert_eq!(read(new.join("a.json")), rewritten);
        assert_eq!(read(new.join("b.json")), rewritten);
        assert!(!new.join(REPOINT_MARKER).exists());
        assert!(!new.join(REPOINT_TRIES).exists());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_file_that_never_rewrites_stops_the_walks_after_a_few_starts() {
        let data = std::env::temp_dir().join(format!("poly-giveup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let (former, new) = (data.join(FORMER), data.join("polymate"));
        std::fs::create_dir_all(&former).unwrap();
        let escaped = former.to_string_lossy().replace('\\', "\\\\");
        std::fs::write(former.join("b.json"), format!("{{\"dir\":\"{escaped}\"}}")).unwrap();
        // A folder where b.json's temporary file goes makes every rewrite fail.
        let blocked = format!("b.json.{}.polymate-move.tmp", std::process::id());
        std::fs::create_dir_all(former.join(&blocked)).unwrap();
        let rename = |from: &std::path::Path, to: &std::path::Path| std::fs::rename(from, to);
        assert_eq!(adopt_former(&data, rename), new);
        for _ in 1..REPOINT_ATTEMPTS {
            assert!(new.join(REPOINT_MARKER).exists());
            adopt_former(&data, |_, _| panic!("nothing moves twice"));
        }
        assert!(!new.join(REPOINT_MARKER).exists());
        assert!(!new.join(REPOINT_TRIES).exists());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_path_right_after_a_separator_or_a_colon_is_rewritten() {
        let (from, to) = (
            "/home/me/.local/share/batrix-ai",
            "/home/me/.local/share/polymate",
        );
        assert_eq!(
            repoint(
                r#""/usr/bin:/home/me/.local/share/batrix-ai/bin""#,
                from,
                to
            ),
            r#""/usr/bin:/home/me/.local/share/polymate/bin""#
        );
        assert_eq!(
            repoint(r#""file:///home/me/.local/share/batrix-ai/a""#, from, to),
            r#""file:///home/me/.local/share/polymate/a""#
        );
        assert_eq!(
            repoint(
                r#""\\?\C:\Users\me\AppData\Roaming\batrix-ai\a""#,
                r"C:\Users\me\AppData\Roaming\batrix-ai",
                r"C:\Users\me\AppData\Roaming\polymate",
            ),
            r#""\\?\C:\Users\me\AppData\Roaming\polymate\a""#
        );
    }

    #[test]
    fn a_start_with_no_marker_walks_nothing() {
        let data = std::env::temp_dir().join(format!("poly-unmarked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let (former, new) = (data.join(FORMER), data.join("polymate"));
        std::fs::create_dir_all(&former).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let escaped = former.to_string_lossy().replace('\\', "\\\\");
        let text = format!("{{\"dir\":\"{escaped}\"}}");
        std::fs::write(new.join("workspaces.json"), &text).unwrap();
        assert_eq!(
            adopt_former(&data, |_, _| panic!("the new folder exists")),
            new
        );
        assert_eq!(
            std::fs::read_to_string(new.join("workspaces.json")).unwrap(),
            text
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_match_inside_a_longer_path_is_left_alone() {
        let (from, to) = (
            "/home/me/.local/share/batrix-ai",
            "/home/me/.local/share/polymate",
        );
        let longer = "/mnt/x/home/me/.local/share/batrix-ai/a";
        assert_eq!(repoint(longer, from, to), longer);
        assert_eq!(
            repoint("\"/home/me/.local/share/batrix-ai/a\"", from, to),
            "\"/home/me/.local/share/polymate/a\""
        );
        assert_eq!(
            repoint("/home/me/.local/share/batrix-ai/a", from, to),
            "/home/me/.local/share/polymate/a"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_rewritten_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let data = std::env::temp_dir().join(format!("poly-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let (former, new) = (data.join(FORMER), data.join("polymate"));
        std::fs::create_dir_all(&former).unwrap();
        let settings = former.join("settings.json");
        std::fs::write(&settings, format!("{{\"dir\":\"{}\"}}", former.display())).unwrap();
        std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            adopt_former(&data, |from, to| std::fs::rename(from, to)),
            new
        );
        let moved = new.join("settings.json");
        assert_eq!(
            std::fs::read_to_string(&moved).unwrap(),
            format!("{{\"dir\":\"{}\"}}", new.display())
        );
        let mode = std::fs::metadata(&moved).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&data);
    }
}
