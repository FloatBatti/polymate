//! The permission rules Claude Code remembers (`permissions.allow` in its
//! settings files): read to list them, and one taken out at the person's
//! request, the rest of the file left as it was.

use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};

/// Claude Code's settings files that may hold rules for a tab working in
/// `folder` with Claude Code's folder `config`, the broadest last: this
/// project's, for you (`.claude/settings.local.json`); this project's, for
/// everyone (`.claude/settings.json`); every project's (`settings.json` in
/// the profile's folder).
pub fn settings_files(folder: &Path, config: &Path) -> [PathBuf; 3] {
    [
        folder.join(".claude").join("settings.local.json"),
        folder.join(".claude").join("settings.json"),
        config.join("settings.json"),
    ]
}

/// The allow rules settings file `file` holds, as written
/// (`Bash(npm test:*)`): none when it is missing or unreadable.
pub fn allow_rules(file: &Path) -> Vec<String> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|settings| {
            Some(
                settings["permissions"]["allow"]
                    .as_array()?
                    .iter()
                    .filter_map(|rule| rule.as_str().map(str::to_string))
                    .collect(),
            )
        })
        .unwrap_or_default()
}

/// Take allow rule `rule` out of settings file `file`, keeping everything
/// else in it, in its order, and the file's permissions; a link (a dotfiles
/// setup) stays a link and the file it points to changes. `Ok(false)` when
/// the file does not hold it; an error, with the file untouched, when it
/// cannot be read as settings or written back.
pub fn remove_allow_rule(file: &Path, rule: &str) -> io::Result<bool> {
    let linked;
    let file = match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            linked = match std::fs::canonicalize(file) {
                Ok(target) => target,
                // A link to nothing holds no rule.
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error),
            };
            linked.as_path()
        }
        _ => file,
    };
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut settings: Value = serde_json::from_str(&text)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let Some(allow) = settings
        .get_mut("permissions")
        .and_then(|permissions| permissions.get_mut("allow"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(false);
    };
    let before = allow.len();
    allow.retain(|kept| kept.as_str() != Some(rule));
    if allow.len() == before {
        return Ok(false);
    }
    let mut written = serde_json::to_string_pretty(&settings).map_err(io::Error::other)?;
    written.push('\n');
    let permissions = std::fs::metadata(file)?.permissions();
    // A read-only file is left alone: Windows refuses to replace it, and the
    // person made it so.
    if permissions.readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the settings file is read-only",
        ));
    }
    let staged = file.with_extension("json.polymate-tmp");
    std::fs::write(&staged, written)?;
    std::fs::set_permissions(&staged, permissions)
        .and_then(|()| std::fs::rename(&staged, file))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&staged);
        })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gentle-rules-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_files_go_from_this_project_to_every_project() {
        let [local, shared, user] = settings_files(Path::new("w"), Path::new("p"));
        assert_eq!(
            local,
            Path::new("w").join(".claude").join("settings.local.json")
        );
        assert_eq!(shared, Path::new("w").join(".claude").join("settings.json"));
        assert_eq!(user, Path::new("p").join("settings.json"));
    }

    #[test]
    fn a_rule_comes_out_and_the_rest_of_the_file_stays() {
        let dir = temp("remove");
        let file = dir.join("settings.json");
        std::fs::write(
            &file,
            r#"{"model": "opus", "permissions": {"allow": ["Bash(npm test:*)", "Read", 3], "deny": ["Bash(rm:*)"]}, "env": {"A": "1"}}"#,
        )
        .unwrap();
        assert_eq!(allow_rules(&file), ["Bash(npm test:*)", "Read"]);
        assert!(remove_allow_rule(&file, "Bash(npm test:*)").unwrap());
        assert_eq!(allow_rules(&file), ["Read"]);
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            after,
            serde_json::json!({"model": "opus", "permissions": {"allow": ["Read", 3], "deny": ["Bash(rm:*)"]}, "env": {"A": "1"}})
        );
        let keys: Vec<&String> = after.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "permissions", "env"], "in its order");
        assert!(!remove_allow_rule(&file, "Write").unwrap(), "not there");
        assert!(!dir.join("settings.json.polymate-tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A settings file kept private, or linked from elsewhere, stays so.
    #[cfg(unix)]
    #[test]
    fn a_linked_private_file_stays_linked_and_private() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = temp("linked");
        let real = dir.join("dotfiles-settings.json");
        std::fs::write(&real, r#"{"permissions": {"allow": ["Read", "Write"]}}"#).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join("settings.json");
        symlink(&real, &link).unwrap();
        assert!(remove_allow_rule(&link, "Write").unwrap());
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(allow_rules(&real), ["Read"]);
        let mode = std::fs::metadata(&real).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A link to nothing holds no rule, as a missing file does.
    #[cfg(unix)]
    #[test]
    fn a_link_to_nothing_holds_no_rule() {
        let dir = temp("dangling");
        let link = dir.join("settings.json");
        std::os::unix::fs::symlink(dir.join("gone.json"), &link).unwrap();
        assert!(!remove_allow_rule(&link, "Read").unwrap());
        assert!(allow_rules(&link).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On Windows a link needs Developer Mode (or an elevated process):
    /// without one the check is skipped.
    #[cfg(windows)]
    #[test]
    fn a_linked_file_stays_linked() {
        let dir = temp("linked-win");
        let real = dir.join("dotfiles-settings.json");
        std::fs::write(&real, r#"{"permissions": {"allow": ["Read", "Write"]}}"#).unwrap();
        let link = dir.join("settings.json");
        if std::os::windows::fs::symlink_file(&real, &link).is_err() {
            return;
        }
        assert!(remove_allow_rule(&link, "Write").unwrap());
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(allow_rules(&real), ["Read"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_only_file_is_left_alone() {
        let dir = temp("read-only");
        let file = dir.join("settings.json");
        let text = r#"{"permissions": {"allow": ["Read"]}}"#;
        std::fs::write(&file, text).unwrap();
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions.clone()).unwrap();
        let refused = remove_allow_rule(&file, "Read").unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert!(!dir.join("settings.json.polymate-tmp").exists());
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&file, permissions).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_or_broken_file_lists_nothing_and_is_never_rewritten() {
        let dir = temp("broken");
        let missing = dir.join("none.json");
        assert!(allow_rules(&missing).is_empty());
        assert!(!remove_allow_rule(&missing, "Read").unwrap());
        assert!(!missing.exists());
        let broken = dir.join("settings.json");
        std::fs::write(&broken, "{ not json").unwrap();
        assert!(allow_rules(&broken).is_empty());
        assert!(remove_allow_rule(&broken, "Read").is_err());
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), "{ not json");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
