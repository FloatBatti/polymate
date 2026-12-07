//! The app's own folder: `<data dir>/batrix-ai/` (workspaces,
//! settings, the single-instance record, the toolchain it installs).
//!
//! `BATRIX_AI_DATA_DIR` replaces it. A build started with it is a
//! separate app next to the installed one (its own window, workspaces and
//! settings) while Gentle Shell, its homes and sign-ins stay the real ones,
//! which is how a pull request is tried without setting providers up again
//! (docs/development.md, Isolated testing).

use std::path::PathBuf;

const OVERRIDE: &str = "BATRIX_AI_DATA_DIR";

/// Whether this build runs as an isolated copy (`BATRIX_AI_DATA_DIR`).
pub fn overridden() -> bool {
    std::env::var_os(OVERRIDE).is_some_and(|dir| !dir.is_empty())
}

/// The folder's name before the app was renamed batrix-ai.
const FORMER: &str = "float-ai-ui";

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

/// The folder under the app's former name, which `app` moves to the new
/// one; `None` for an isolated copy or without a data directory. Only
/// Windows keeps a PATH entry inside it (`platform::gsd`).
#[cfg(windows)]
pub fn former() -> Option<PathBuf> {
    if overridden() {
        return None;
    }
    dirs::data_dir().map(|dir| dir.join(FORMER))
}

/// Move the folder of the app's former name to the new one, once, so
/// workspaces and settings carry over, and return the folder to use.
/// Nothing moves when the new folder exists or the former one does not. A
/// failed move (`rename`) keeps using the former folder for this run, so
/// nothing is left behind in it, says why on stderr and tries again on the
/// next start.
fn adopt_former(
    data: &std::path::Path,
    rename: impl FnOnce(&std::path::Path, &std::path::Path) -> std::io::Result<()>,
) -> PathBuf {
    let (former, new) = (data.join(FORMER), data.join("batrix-ai"));
    if former.is_dir()
        && !new.exists()
        && let Err(error) = rename(&former, &new)
    {
        eprintln!(
            "Could not move {} to {}: {error}. Using {} until the next start.",
            former.display(),
            new.display(),
            former.display()
        );
        return former;
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_former_folder_moves_once_and_never_over_a_new_one() {
        let data = std::env::temp_dir().join(format!("batrix-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(data.join(FORMER)).unwrap();
        std::fs::write(data.join(FORMER).join("settings.json"), "{}").unwrap();
        let rename = |from: &std::path::Path, to: &std::path::Path| std::fs::rename(from, to);

        // A move that fails uses the former folder this run and creates no
        // new one, so the next start tries again.
        let failed = adopt_former(&data, |_, _| Err(std::io::Error::other("in use")));
        assert_eq!(failed, data.join(FORMER));
        assert!(failed.join("settings.json").is_file());
        assert!(!data.join("batrix-ai").exists());

        assert_eq!(adopt_former(&data, rename), data.join("batrix-ai"));
        assert!(data.join("batrix-ai").join("settings.json").is_file());
        assert!(!data.join(FORMER).exists());
        // A former folder that comes back later stays where it is.
        std::fs::create_dir_all(data.join(FORMER)).unwrap();
        assert_eq!(adopt_former(&data, rename), data.join("batrix-ai"));
        assert!(data.join(FORMER).is_dir());
        let _ = std::fs::remove_dir_all(&data);
    }
}
