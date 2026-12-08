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
/// next start.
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
    if !new.exists()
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
