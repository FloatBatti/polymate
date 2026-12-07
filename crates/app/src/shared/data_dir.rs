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
            static MOVED: std::sync::Once = std::sync::Once::new();
            MOVED.call_once(|| adopt_former(&dir));
            dir.join("batrix-ai")
        }),
    }
}

/// Move the folder of the app's former name to the new one, once, so
/// workspaces and settings carry over. Nothing happens when the new folder
/// exists or the former one does not; a failed move leaves both as they are.
fn adopt_former(data: &std::path::Path) {
    let (former, new) = (data.join(FORMER), data.join("batrix-ai"));
    if former.is_dir() && !new.exists() {
        let _ = std::fs::rename(former, new);
    }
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
        adopt_former(&data);
        assert!(data.join("batrix-ai").join("settings.json").is_file());
        assert!(!data.join(FORMER).exists());
        // A former folder that comes back later stays where it is.
        std::fs::create_dir_all(data.join(FORMER)).unwrap();
        adopt_former(&data);
        assert!(data.join(FORMER).is_dir());
        let _ = std::fs::remove_dir_all(&data);
    }
}
