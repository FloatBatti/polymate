//! Claude profiles: each one is its own Claude Code stack (sign-in,
//! settings, skills, plugins, MCP servers, mods, conversations) kept in the
//! app's data folder, `<data dir>/batrix-ai/profiles/<id>/`.
//!
//! When Claude Code is the engine, every `claude` the app starts (tabs, the
//! sign-in check, the setup terminal through `terminal::with_env`) and every
//! kit run gets the profile's folders; the user's other terminals do not. So
//! nothing the app installs or signs in to touches `~/.claude`, which the
//! terminal and Claude Code Desktop keep using. With Pi as the engine
//! nothing changes: Pi's Claude bridge rides on `~/.claude`.
//!
//! `CLAUDE_CONFIG_DIR` is Claude Code's own setting for its folder (and its
//! `.claude.json`); `BATRIX_STATE_DIR` is where the kit keeps the profile's
//! choices, install record and update check.

use std::path::{Path, PathBuf};

/// The profile every workspace uses until profiles can be chosen.
pub const DEFAULT: &str = "default";

/// Claude Code's folder.
pub const CONFIG_ENV: &str = "CLAUDE_CONFIG_DIR";

/// The kit's folder for choices and records.
pub const STATE_ENV: &str = "BATRIX_STATE_DIR";

/// One profile's folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    root: PathBuf,
}

impl Profile {
    /// The profile `id` under `profiles`; `None` for an id that is not a
    /// plain folder name (see `valid_id`).
    pub fn at(profiles: &Path, id: &str) -> Option<Self> {
        valid_id(id).then(|| Self {
            root: profiles.join(id),
        })
    }

    /// Claude Code's folder for this profile (`CLAUDE_CONFIG_DIR`).
    pub fn claude_dir(&self) -> PathBuf {
        self.root.join("claude")
    }

    /// The kit's folder for this profile (`BATRIX_STATE_DIR`).
    pub fn kit_dir(&self) -> PathBuf {
        self.root.join("kit")
    }

    /// Where Claude Code records the signed-in account for this profile.
    pub fn claude_json(&self) -> PathBuf {
        self.claude_dir().join(".claude.json")
    }

    /// The variables a process needs to use this profile. Creates both
    /// folders first (best effort), so the kit can write its files there.
    pub fn env(&self) -> Vec<(String, String)> {
        let (claude, kit) = (self.claude_dir(), self.kit_dir());
        for dir in [&claude, &kit] {
            let _ = std::fs::create_dir_all(dir);
        }
        vec![
            (
                CONFIG_ENV.to_string(),
                claude.to_string_lossy().into_owned(),
            ),
            (STATE_ENV.to_string(), kit.to_string_lossy().into_owned()),
        ]
    }
}

/// A profile id is a folder name of lowercase letters, digits and `-`, at
/// most 64 long, not starting with `-`, and not a name Windows keeps for a
/// device (`con`, `nul`, `com1`...): never a path, so it cannot reach
/// outside the profiles folder, and a folder every system can create.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !reserved_on_windows(id)
}

fn reserved_on_windows(id: &str) -> bool {
    matches!(id, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|device| {
            id.strip_prefix(device)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        })
}

/// Before profiles, the bundled kit kept the machine's choices in
/// `<former>/float.local.json` (`<data dir>/batrix-ai/kit`): copy them into
/// `profile` once, when it has none yet, so the Kit screen keeps them.
pub fn adopt_kit_choices(profile: &Profile, former: &Path) {
    let (from, to) = (
        former.join("float.local.json"),
        profile.kit_dir().join("float.local.json"),
    );
    if from.is_file() && !to.exists() {
        let _ = std::fs::create_dir_all(profile.kit_dir());
        let _ = std::fs::copy(&from, &to);
    }
}

/// The profile the app's Claude Code processes use now; `None` when Pi is
/// the engine or the system has no data folder, and then nothing is set.
pub fn current() -> Option<Profile> {
    if !pi_rpc::claude::selected() {
        return None;
    }
    let profiles = crate::shared::data_dir::app()?.join("profiles");
    Profile::at(&profiles, DEFAULT)
}

/// `current`'s variables, or none.
pub fn current_env() -> Vec<(String, String)> {
    current().map(|profile| profile.env()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_a_plain_folder_name() {
        for id in ["default", "unity", "unreal-5", "a"] {
            assert!(valid_id(id), "{id}");
        }
        assert!(valid_id("console") && valid_id("com10") && valid_id("lpt"));
        let long = "a".repeat(65);
        for id in [
            "", "..", "../x", "a/b", "a\\b", "Unity", "-x", "a b", "ü", &long, "con", "nul", "aux",
            "prn", "com1", "lpt9",
        ] {
            assert!(!valid_id(id), "{id:?}");
            assert_eq!(Profile::at(Path::new("profiles"), id), None);
        }
    }

    #[test]
    fn a_profile_points_claude_code_and_the_kit_at_its_own_folders() {
        let profiles = std::env::temp_dir().join(format!("batrix-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        let profile = Profile::at(&profiles, "unity").unwrap();
        let root = profiles.join("unity");
        assert_eq!(
            profile.claude_json(),
            root.join("claude").join(".claude.json")
        );
        let env = profile.env();
        assert_eq!(
            env,
            vec![
                (
                    CONFIG_ENV.to_string(),
                    root.join("claude").to_string_lossy().into_owned()
                ),
                (
                    STATE_ENV.to_string(),
                    root.join("kit").to_string_lossy().into_owned()
                ),
            ]
        );
        assert!(root.join("claude").is_dir() && root.join("kit").is_dir());
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn the_machine_s_kit_choices_are_copied_into_a_profile_once() {
        let data = std::env::temp_dir().join(format!("batrix-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let former = data.join("kit");
        let profile = Profile::at(&data.join("profiles"), DEFAULT).unwrap();
        let chosen = profile.kit_dir().join("float.local.json");
        // Nothing to copy: nothing is made.
        adopt_kit_choices(&profile, &former);
        assert!(!chosen.exists());
        std::fs::create_dir_all(&former).unwrap();
        std::fs::write(former.join("float.local.json"), "{\"persona\":\"x\"}").unwrap();
        adopt_kit_choices(&profile, &former);
        assert_eq!(
            std::fs::read_to_string(&chosen).unwrap(),
            "{\"persona\":\"x\"}"
        );
        // The profile's own choices are never replaced.
        std::fs::write(&chosen, "{}").unwrap();
        adopt_kit_choices(&profile, &former);
        assert_eq!(std::fs::read_to_string(&chosen).unwrap(), "{}");
        let _ = std::fs::remove_dir_all(&data);
    }
}
