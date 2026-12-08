//! Gentle Tower's hub on disk, as Gentle Shell keeps it (gentle-pi
//! `lib/tower-hub.ts`, `lib/tower-actions.ts`): one private JSON file per
//! live session in `~/.gentle-shell/tower/sessions` (`GENTLE_TOWER_HOME`
//! overrides it), written to a temporary file and renamed, and an inbox per
//! session in `../inbox/<id>` whose files are read once and removed.
//! Claude Code tabs publish their floors here; Gentle Shell's tabs publish
//! their own.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use gentle_core::tower_floor::{ACTION_MAX_BYTES, MAX_BYTES, safe_id};

/// The hub folder, as the tower server reads it.
pub fn dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("GENTLE_TOWER_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(home));
    }
    Some(
        dirs::home_dir()?
            .join(".gentle-shell")
            .join("tower")
            .join("sessions"),
    )
}

/// The folder only this user reads (0700 on Unix), not a link.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(std::io::Error::other("the tower hub is not a folder"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if meta.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Write `id`'s snapshot (`body`, already JSON) to `dir`: a temporary file,
/// then a rename, so the tower never reads half of it.
pub fn write(dir: &Path, id: &str, body: &str) -> std::io::Result<()> {
    if !safe_id(id) || body.len() > MAX_BYTES {
        return Err(std::io::Error::other("unsafe tower snapshot"));
    }
    private_dir(dir)?;
    let target = dir.join(format!("{id}.json"));
    let temp = dir.join(format!(
        ".{id}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let written = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(body.as_bytes())?;
        drop(file);
        fs::rename(&temp, &target)
    })();
    let _ = fs::remove_file(&temp);
    written
}

/// Remove `id`'s snapshot: the tab closed.
pub fn remove(dir: &Path, id: &str) {
    if safe_id(id) {
        let _ = fs::remove_file(dir.join(format!("{id}.json")));
    }
}

/// `id`'s inbox, beside the hub.
fn inbox(dir: &Path, id: &str) -> Option<PathBuf> {
    safe_id(id).then(|| dir.parent().unwrap_or(dir).join("inbox").join(id))
}

/// The inbox files for `id`, oldest first, each read once and removed;
/// oversized ones are removed unread.
pub fn take_actions(dir: &Path, id: &str) -> Vec<String> {
    let Some(inbox) = inbox(dir, id) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&inbox) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json") && !n.starts_with('.'))
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let path = inbox.join(&name);
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.is_file()
            && meta.len() as usize <= ACTION_MAX_BYTES
            && let Ok(text) = fs::read_to_string(&path)
        {
            out.push(text);
        }
        let _ = fs::remove_file(&path);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("batrix-tower-hub-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("sessions")
    }

    #[test]
    fn writes_replaces_and_removes_a_floor() {
        let dir = scratch("write");
        write(&dir, "batrix-1-2", r#"{"v":1}"#).unwrap();
        write(&dir, "batrix-1-2", r#"{"v":2}"#).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("batrix-1-2.json")).unwrap(),
            r#"{"v":2}"#
        );
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        remove(&dir, "batrix-1-2");
        assert!(!dir.join("batrix-1-2.json").exists());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn refuses_unsafe_ids_and_oversized_snapshots() {
        let dir = scratch("unsafe");
        assert!(write(&dir, "../escape", "{}").is_err());
        assert!(write(&dir, "ok", &"x".repeat(MAX_BYTES + 1)).is_err());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn reads_each_action_once_oldest_first() {
        let dir = scratch("inbox");
        let inbox = dir.parent().unwrap().join("inbox").join("batrix-1-2");
        fs::create_dir_all(&inbox).unwrap();
        fs::write(inbox.join("002.json"), "second").unwrap();
        fs::write(inbox.join("001.json"), "first").unwrap();
        fs::write(inbox.join(".003.tmp"), "partial").unwrap();
        fs::write(inbox.join("004.json"), "x".repeat(ACTION_MAX_BYTES + 1)).unwrap();
        assert_eq!(take_actions(&dir, "batrix-1-2"), ["first", "second"]);
        assert!(take_actions(&dir, "batrix-1-2").is_empty());
        assert!(!inbox.join("004.json").exists());
        assert!(inbox.join(".003.tmp").exists());
        assert!(take_actions(&dir, "../x").is_empty());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }
}
