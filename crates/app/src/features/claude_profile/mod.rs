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

pub mod store;

use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// The profile a workspace uses until another one is chosen for it.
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

    /// The profile's id: its folder's name.
    pub fn id(&self) -> &str {
        self.root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    }

    /// Claude Code's folder for this profile (`CLAUDE_CONFIG_DIR`).
    pub fn claude_dir(&self) -> PathBuf {
        self.root.join("claude")
    }

    /// The kit's folder for this profile (`BATRIX_STATE_DIR`).
    pub fn kit_dir(&self) -> PathBuf {
        self.root.join("kit")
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
/// `profile` once, when it has none yet, so the Kit screen keeps them. Only
/// the choices: the `installed` record there describes `~/.claude`, not the
/// profile. The copy is made as a new file, so it never replaces a file a
/// save wrote meanwhile. For the bundled kit and the default profile only.
pub fn adopt_kit_choices(profile: &Profile, former: &Path) {
    use std::io::Write as _;
    let to = profile.kit_dir().join("float.local.json");
    if to.exists() {
        return;
    }
    let Some(mut choices) = std::fs::read_to_string(former.join("float.local.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(serde_json::Value::is_object)
    else {
        return;
    };
    if let Some(object) = choices.as_object_mut() {
        object.remove("installed");
    }
    let Ok(text) = serde_json::to_string_pretty(&choices) else {
        return;
    };
    let _ = std::fs::create_dir_all(profile.kit_dir());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&to)
    {
        let _ = file.write_all(text.as_bytes());
    }
}

/// The folder that holds the profiles: `<data dir>/batrix-ai/profiles`.
pub fn profiles_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("profiles"))
}

/// Where removed profiles are moved: `<data dir>/batrix-ai/profiles-removed`.
pub fn removed_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("profiles-removed"))
}

/// The workspaces' folders and the profile chosen for each, kept by the
/// workspace so work started off the UI thread (a tab's `claude`) can tell
/// which profile its folder uses.
static BINDINGS: RwLock<Vec<(PathBuf, String)>> = RwLock::new(Vec::new());

/// Record the profile chosen for each workspace folder; a folder left out
/// uses the default profile.
pub fn bind(bindings: Vec<(PathBuf, String)>) {
    *BINDINGS.write().unwrap_or_else(|e| e.into_inner()) = bindings;
}

/// The id of the profile for work in `cwd`: the one chosen for the
/// innermost workspace folder holding `cwd`, when it still exists in
/// `profiles`; else the default.
pub fn id_for(cwd: &Path, bindings: &[(PathBuf, String)], profiles: &Path) -> String {
    bindings
        .iter()
        .filter(|(root, _)| cwd.starts_with(root))
        .max_by_key(|(root, _)| root.components().count())
        .map(|(_, id)| id.as_str())
        .filter(|id| store::exists(profiles, id))
        .unwrap_or(DEFAULT)
        .to_string()
}

/// Profile `id` when Claude Code is the engine; `None` with Pi as the
/// engine or without a data folder, and then nothing is set.
pub fn engine_profile(id: &str) -> Option<Profile> {
    if !pi_rpc::claude::selected() {
        return None;
    }
    Profile::at(&profiles_dir()?, id)
}

/// The profile for work in `cwd` (see `id_for`), when Claude Code is the
/// engine.
pub fn for_folder(cwd: &Path) -> Option<Profile> {
    let profiles = profiles_dir()?;
    let bindings = BINDINGS.read().unwrap_or_else(|e| e.into_inner());
    engine_profile(&id_for(cwd, &bindings, &profiles))
}

/// `for_folder`'s variables, or none.
pub fn for_folder_env(cwd: &Path) -> Vec<(String, String)> {
    for_folder(cwd)
        .map(|profile| profile.env())
        .unwrap_or_default()
}

/// The profile a workspace shows as chosen: the one saved for it (`saved`)
/// while it still exists in `profiles`, else the default; the same one
/// `id_for` gives its folder.
pub fn chosen_id(saved: Option<&str>, profiles: &Path) -> String {
    saved
        .filter(|id| store::exists(profiles, id))
        .unwrap_or(DEFAULT)
        .to_string()
}

/// What the sign-in terminal of a profile types.
pub const SIGN_IN: &str = "claude auth login";

/// The command and the variables of the terminal that signs `profile` in:
/// Claude Code's own login, run with the profile's folders.
pub fn sign_in(profile: &Profile) -> (String, Vec<(String, String)>) {
    (SIGN_IN.to_string(), profile.env())
}

/// The default profile, when Claude Code is the engine: the one the
/// first-run screen checks and signs in.
pub fn default_profile() -> Option<Profile> {
    engine_profile(DEFAULT)
}

/// `default_profile`'s variables, or none.
pub fn default_env() -> Vec<(String, String)> {
    default_profile()
        .map(|profile| profile.env())
        .unwrap_or_default()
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
    fn a_folder_uses_the_profile_of_its_innermost_workspace() {
        let profiles = std::env::temp_dir().join(format!("batrix-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        for id in ["unity", "unreal"] {
            std::fs::create_dir_all(profiles.join(id)).unwrap();
        }
        let games = PathBuf::from("games");
        let bindings = vec![
            (games.clone(), "unity".to_string()),
            (games.join("ue"), "unreal".to_string()),
            (PathBuf::from("gone"), "removed".to_string()),
        ];
        let id = |cwd: PathBuf| id_for(&cwd, &bindings, &profiles);
        assert_eq!(id(games.join("tetris")), "unity");
        assert_eq!(id(games.join("ue").join("shooter")), "unreal");
        assert_eq!(id(games.join("ue")), "unreal");
        // `games-old` is not inside `games`.
        assert_eq!(id(PathBuf::from("games-old")), DEFAULT);
        assert_eq!(id(PathBuf::from("docs")), DEFAULT);
        // A profile removed since it was chosen falls back to the default.
        assert_eq!(id(PathBuf::from("gone").join("x")), DEFAULT);
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn signing_a_profile_in_types_claude_s_login_with_its_folders() {
        let profiles = std::env::temp_dir().join(format!("batrix-sign-in-{}", std::process::id()));
        let profile = Profile::at(&profiles, "unreal").unwrap();
        let (command, env) = sign_in(&profile);
        assert_eq!(command, "claude auth login");
        assert_eq!(env, profile.env());
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn a_workspace_shows_its_saved_profile_while_it_exists() {
        let profiles = std::env::temp_dir().join(format!("batrix-chosen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        std::fs::create_dir_all(profiles.join("unity")).unwrap();
        assert_eq!(chosen_id(None, &profiles), DEFAULT);
        assert_eq!(chosen_id(Some("unity"), &profiles), "unity");
        assert_eq!(chosen_id(Some(DEFAULT), &profiles), DEFAULT);
        // Removed since, or never a profile: the default one.
        assert_eq!(chosen_id(Some("unreal"), &profiles), DEFAULT);
        assert_eq!(chosen_id(Some("../unity"), &profiles), DEFAULT);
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
        std::fs::write(
            former.join("float.local.json"),
            r#"{"persona":"x","installed":{"skills":["a"]}}"#,
        )
        .unwrap();
        adopt_kit_choices(&profile, &former);
        // The choices, without the record of what ~/.claude has installed.
        let copied: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&chosen).unwrap()).unwrap();
        assert_eq!(copied, serde_json::json!({ "persona": "x" }));
        // The profile's own choices are never replaced.
        std::fs::write(&chosen, "{}").unwrap();
        adopt_kit_choices(&profile, &former);
        assert_eq!(std::fs::read_to_string(&chosen).unwrap(), "{}");
        let _ = std::fs::remove_dir_all(&data);
    }
}
