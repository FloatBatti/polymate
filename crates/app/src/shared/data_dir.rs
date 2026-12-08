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
/// folder are pointed at the new one (`repoint_saved_paths`).
fn adopt_former(
    data: &std::path::Path,
    rename: impl FnOnce(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
) -> PathBuf {
    let new = data.join("polymate");
    let Some(former) = FORMERS
        .iter()
        .map(|name| data.join(name))
        .find(|dir| dir.is_dir())
    else {
        return new;
    };
    if new.exists() {
        return new;
    }
    if let Err(error) = rename(&former, &new) {
        // Another instance starting at the same time may have moved it.
        if new.is_dir() {
            return new;
        }
        eprintln!(
            "Could not move {} to {}: {error}. Using {} until the next start.",
            former.display(),
            new.display(),
            former.display()
        );
        return former;
    }
    repoint_saved_paths(&former, &new);
    new
}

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
/// stops the start.
fn repoint_saved_paths(former: &std::path::Path, new: &std::path::Path) {
    let spellings = spellings(former, new);
    let mut folders = vec![(new.to_path_buf(), 0)];
    while let Some((dir, depth)) = folders.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                eprintln!("Could not read {}: {error}", dir.display());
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
            }
        }
    }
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
    let temp = path.with_extension("json.polymate-move.tmp");
    std::fs::write(&temp, &changed)
        .and_then(|()| std::fs::rename(&temp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
}

/// `text` with `from` turned into `to` wherever it is a whole folder: followed
/// by a path separator or a closing quote, so `batrix-ai-old` stays. Windows
/// paths compare without regard to case, as the file system does.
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
        if matches!(text.as_bytes().get(end), Some(b'\\' | b'/' | b'"' | b'\'')) {
            out.push_str(&text[last..at]);
            out.push_str(to);
            last = end;
        }
    }
    out.push_str(&text[last..]);
    out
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

        assert_eq!(adopt_former(&data, rename), data.join("polymate"));
        assert!(data.join("polymate").join("settings.json").is_file());
        assert!(!data.join(FORMER).exists());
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
}
