//! Where the server keeps its endpoint and log: one state folder per
//! account, readable by its owner only.
//!
//! `$POLYMATE_SERVER_DIR` when set; else on macOS
//! `~/Library/Application Support/polymate-server`; on Windows
//! `%LOCALAPPDATA%\polymate-server`; elsewhere
//! `$XDG_STATE_HOME/polymate-server`, by default
//! `~/.local/state/polymate-server`.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};

#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
    /// Where clients find the server (`local.rs`): its Unix socket, or on
    /// Windows the file naming its loopback port and token.
    pub endpoint: PathBuf,
    /// What a server started in the background writes.
    pub log: PathBuf,
}

impl Paths {
    pub fn resolve() -> Result<Self> {
        let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let platform = if cfg!(windows) {
            Platform::Windows(var("LOCALAPPDATA").map(PathBuf::from))
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Unix(var("XDG_STATE_HOME").map(PathBuf::from))
        };
        let explicit = var("POLYMATE_SERVER_DIR").map(PathBuf::from);
        let chosen = explicit.is_some();
        let dir = state_dir(explicit, platform, home())
            .ok_or_else(|| anyhow!("no home folder; set POLYMATE_SERVER_DIR"))?;
        let dir = if chosen {
            dir
        } else {
            adopt_former(dir, |from, to| std::fs::rename(from, to))
        };
        Ok(Self::in_dir(&dir))
    }

    pub fn in_dir(dir: &Path) -> Self {
        let endpoint = if cfg!(windows) {
            "server.port"
        } else {
            "server.sock"
        };
        Self {
            dir: dir.to_path_buf(),
            endpoint: dir.join(endpoint),
            log: dir.join("server.log"),
        }
    }

    /// Create the folder, readable by its owner only. On Windows a folder
    /// in `%LOCALAPPDATA%` already is, by the profile's inherited access.
    pub fn create(&self) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)?;
            // A folder that already existed keeps whatever mode it had.
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&self.dir)?;
        Ok(())
    }
}

/// The state folder's name before the app was renamed polymate.
const FORMER: &str = "batrix-ai-server";

/// Move the state folder of the former name (saved sessions, web access) to
/// `dir`, once, and return the folder to use. Nothing moves when `dir`
/// exists or the former one does not. A move that fails because a server
/// still running from the former folder keeps it busy uses that folder
/// until the next start; one that lost to another process uses `dir`.
fn adopt_former(dir: PathBuf, rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>) -> PathBuf {
    let Some(former) = dir.parent().map(|parent| parent.join(FORMER)) else {
        return dir;
    };
    if dir.exists() || !former.is_dir() || rename(&former, &dir).is_ok() || dir.exists() {
        return dir;
    }
    former
}

/// This account's home: `HOME`, else (Windows) `USERPROFILE`.
pub fn home() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// The system, and its own state folder variable.
enum Platform {
    MacOs,
    /// `%LOCALAPPDATA%`.
    Windows(Option<PathBuf>),
    /// `$XDG_STATE_HOME`.
    Unix(Option<PathBuf>),
}

fn state_dir(
    explicit: Option<PathBuf>,
    platform: Platform,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir);
    }
    let name = "polymate-server";
    Some(match platform {
        Platform::MacOs => home?.join("Library/Application Support").join(name),
        Platform::Windows(local) => local
            .or_else(|| home.map(|home| home.join("AppData").join("Local")))?
            .join(name),
        Platform::Unix(xdg) => match xdg.filter(|dir| dir.is_absolute()) {
            Some(dir) => dir.join(name),
            None => home?.join(".local/state").join(name),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_former_state_folder_moves_once() {
        let root = std::env::temp_dir().join(format!("poly-server-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (former, dir) = (root.join(FORMER), root.join("polymate-server"));
        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        // Nothing to move.
        assert_eq!(adopt_former(dir.clone(), rename), dir);
        assert!(!dir.exists());

        std::fs::create_dir_all(&former).unwrap();
        std::fs::write(former.join("sessions.json"), "[]").unwrap();
        // Busy: the former folder is used this time.
        let busy = |_: &Path, _: &Path| Err(std::io::Error::other("in use"));
        assert_eq!(adopt_former(dir.clone(), busy), former);
        assert_eq!(adopt_former(dir.clone(), rename), dir);
        assert!(dir.join("sessions.json").is_file() && !former.exists());
        // A former folder that comes back later stays where it is.
        std::fs::create_dir_all(&former).unwrap();
        assert_eq!(adopt_former(dir.clone(), rename), dir);
        assert!(former.is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_state_folder_follows_the_platform_and_the_overrides() {
        let home = || Some(PathBuf::from("/home/me"));
        assert_eq!(
            state_dir(None, Platform::Unix(None), home()),
            Some("/home/me/.local/state/polymate-server".into())
        );
        // Absolute on the system the test runs on: `/xdg` isn't on Windows.
        let xdg = if cfg!(windows) { "C:\\xdg" } else { "/xdg" };
        assert_eq!(
            state_dir(None, Platform::Unix(Some(xdg.into())), home()),
            Some(PathBuf::from(xdg).join("polymate-server"))
        );
        // A relative XDG folder is ignored, as the spec says.
        assert_eq!(
            state_dir(None, Platform::Unix(Some("rel".into())), home()),
            Some("/home/me/.local/state/polymate-server".into())
        );
        assert_eq!(
            state_dir(None, Platform::MacOs, home()),
            Some("/home/me/Library/Application Support/polymate-server".into())
        );
        assert_eq!(
            state_dir(None, Platform::Windows(Some("/local".into())), home()),
            Some(PathBuf::from("/local").join("polymate-server"))
        );
        assert_eq!(
            state_dir(None, Platform::Windows(None), home()),
            Some(PathBuf::from("/home/me/AppData/Local").join("polymate-server"))
        );
        assert_eq!(
            state_dir(Some("/srv/gs".into()), Platform::Unix(None), None),
            Some("/srv/gs".into())
        );
        assert_eq!(state_dir(None, Platform::Unix(None), None), None);
    }
}
