//! Claude profiles: each one is its own Claude Code stack (sign-in,
//! settings, skills, plugins, MCP servers, mods, conversations) kept in the
//! app's data folder, `<data dir>/polymate/profiles/<id>/`.
//!
//! When Claude Code is the engine, every `claude` the app starts (tabs, the
//! sign-in check, the setup terminal through `terminal::with_env`) gets the
//! profile's folders (`engine_profile`, `for_folder`). Every kit run gets
//! them whatever the engine (`kit_profile`, `kit_folder_profile`): the kit
//! sets up Claude Code and Gentle Shell together, so a Gentle Shell tab's
//! kit run installs into a profile too. The user's other terminals get
//! none. So nothing the app installs or signs in to touches `~/.claude`,
//! which the terminal and Claude Code Desktop keep using. With Pi as the
//! engine its tabs get no profile.
//!
//! `CLAUDE_CONFIG_DIR` is Claude Code's own setting for its folder (and its
//! `.claude.json`); `POLYMATE_STATE_DIR` is where the kit keeps the profile's
//! choices, install record and update check.

pub mod import;
pub mod plugins;
pub mod store;

use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// The profile a workspace uses until another one is chosen for it.
pub const DEFAULT: &str = "default";

/// Claude Code's folder.
pub const CONFIG_ENV: &str = "CLAUDE_CONFIG_DIR";

/// The kit's folder for choices and records.
pub const STATE_ENV: &str = "POLYMATE_STATE_DIR";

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

    /// The kit's folder for this profile (`POLYMATE_STATE_DIR`).
    pub fn kit_dir(&self) -> PathBuf {
        self.root.join("kit")
    }

    /// The variables a process needs to use this profile. Creates both
    /// folders first (best effort), so the kit can write its files there,
    /// but only for the default profile or one whose folder exists: a
    /// profile removed meanwhile is never brought back.
    pub fn env(&self) -> Vec<(String, String)> {
        let (claude, kit) = (self.claude_dir(), self.kit_dir());
        if self.id() == DEFAULT || self.root.is_dir() {
            for dir in [&claude, &kit] {
                let _ = std::fs::create_dir_all(dir);
            }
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

/// The kit's choices file, and its name before the rename (which the kit
/// still reads while the new one is missing).
const CHOICES: [&str; 2] = ["poly.local.json", "float.local.json"];

/// Before profiles, the bundled kit kept the machine's choices in
/// `<former>/poly.local.json` (`<data dir>/polymate/kit`, `float.local.json`
/// before the rename): copy them into `profile` once, when it has none yet
/// under either name, so the Kit screen keeps them. Only
/// the choices: the `installed` record there describes `~/.claude`, not the
/// profile. The copy is made as a new file, so it never replaces a file a
/// save wrote meanwhile. For the bundled kit and the default profile only.
pub fn adopt_kit_choices(profile: &Profile, former: &Path) {
    use std::io::Write as _;
    let to = profile.kit_dir().join(CHOICES[0]);
    if CHOICES
        .iter()
        .any(|name| profile.kit_dir().join(name).exists())
    {
        return;
    }
    let Some(mut choices) = CHOICES
        .iter()
        .find_map(|name| std::fs::read_to_string(former.join(name)).ok())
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

/// The folder that holds the profiles: `<data dir>/polymate/profiles`.
pub fn profiles_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("profiles"))
}

/// Where removed profiles are moved: `<data dir>/polymate/profiles-removed`.
pub fn removed_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("profiles-removed"))
}

/// The workspaces' folders and the profile chosen for each, kept by the
/// workspace so work started off the UI thread (a tab's `claude`) can tell
/// which profile its folder uses.
static BINDINGS: RwLock<Vec<(PathBuf, String)>> = RwLock::new(Vec::new());

#[cfg(test)]
thread_local! {
    /// The last bindings recorded from this thread, so a test can tell what
    /// its own workspace bound without racing other tests on `BINDINGS`.
    static BOUND_HERE: std::cell::RefCell<Option<Vec<(PathBuf, String)>>> =
        const { std::cell::RefCell::new(None) };
}

/// Each window's bindings, the window in front first.
type ByWindow = Vec<(u64, Vec<(PathBuf, String)>)>;

static BY_WINDOW: RwLock<ByWindow> = RwLock::new(Vec::new());

/// Record the profile chosen for each workspace folder of `window` (see
/// `bindings`), next to every other window's: the window in front comes
/// first (a new window is in front; [`bring_forward`] follows the others),
/// so the workspace shown where you work wins a folder another window
/// holds too. Binding again (a save in the background) keeps the window
/// where it is. A folder under none of them uses the default profile.
pub fn bind(window: u64, bindings: Vec<(PathBuf, String)>) {
    #[cfg(test)]
    BOUND_HERE.with(|bound| *bound.borrow_mut() = Some(bindings.clone()));
    rebind_windows(window, Bound::Set(bindings));
}

/// `window` closed: its folders are no longer bound.
pub fn unbind(window: u64) {
    rebind_windows(window, Bound::Gone);
}

/// `window` came to the front: its bindings come first.
pub fn bring_forward(window: u64) {
    rebind_windows(window, Bound::Front);
}

/// What changed for a window's bindings.
enum Bound {
    Set(Vec<(PathBuf, String)>),
    Gone,
    Front,
}

fn rebind_windows(window: u64, change: Bound) {
    let mut by_window = BY_WINDOW.write().unwrap_or_else(|e| e.into_inner());
    let all = merge(&mut by_window, window, change);
    *BINDINGS.write().unwrap_or_else(|e| e.into_inner()) = all;
}

/// `by_window` with `window`'s bindings replaced where they are (a new
/// window's put first), taken out, or brought first; then every window's,
/// in that order.
fn merge(by_window: &mut ByWindow, window: u64, change: Bound) -> Vec<(PathBuf, String)> {
    let at = by_window.iter().position(|(id, _)| *id == window);
    match (change, at) {
        (Bound::Set(bindings), Some(at)) => by_window[at].1 = bindings,
        (Bound::Set(bindings), None) => by_window.insert(0, (window, bindings)),
        (Bound::Gone, Some(at)) => {
            by_window.remove(at);
        }
        (Bound::Front, Some(at)) => {
            let entry = by_window.remove(at);
            by_window.insert(0, entry);
        }
        (Bound::Gone | Bound::Front, None) => {}
    }
    by_window
        .iter()
        .flat_map(|(_, bindings)| bindings.iter().cloned())
        .collect()
}

/// What `bind` last recorded from this thread.
#[cfg(test)]
pub fn bound_here() -> Option<Vec<(PathBuf, String)>> {
    BOUND_HERE.with(|bound| bound.borrow().clone())
}

/// What `bind` takes from the workspaces, given as each one's folder and
/// saved profile (`None`: the default one): every workspace, the ones on
/// the default profile bound to `DEFAULT` too, so a workspace inside
/// another one keeps its own choice. The shown workspace (`current`) comes
/// first, so it wins over others at the same folder (see `id_for`).
pub fn bindings<'a>(
    spaces: impl IntoIterator<Item = (&'a Path, Option<&'a str>)>,
    current: usize,
) -> Vec<(PathBuf, String)> {
    let mut all: Vec<(PathBuf, String)> = spaces
        .into_iter()
        .map(|(root, id)| (root.to_path_buf(), id.unwrap_or(DEFAULT).to_string()))
        .collect();
    if current < all.len() {
        let shown = all.remove(current);
        all.insert(0, shown);
    }
    all
}

/// The id of the profile for work in `cwd`: the one chosen for the
/// innermost workspace folder holding `cwd`; when several bindings share
/// that folder, the first one listed wins. A profile that no longer exists
/// in `profiles` gives the default.
pub fn id_for(cwd: &Path, bindings: &[(PathBuf, String)], profiles: &Path) -> String {
    let mut innermost: Option<(usize, &str)> = None;
    for (root, id) in bindings.iter().filter(|(root, _)| cwd.starts_with(root)) {
        let depth = root.components().count();
        // Strictly deeper only: a tie keeps the one listed first.
        if innermost.is_none_or(|(best, _)| depth > best) {
            innermost = Some((depth, id.as_str()));
        }
    }
    innermost
        .map(|(_, id)| id)
        .filter(|id| store::exists(profiles, id))
        .unwrap_or(DEFAULT)
        .to_string()
}

/// Profile `id` under `profiles` while it exists (the default one always
/// does); `None` for a removed one, so nothing points at its folder.
pub fn existing(profiles: &Path, id: &str) -> Option<Profile> {
    Profile::at(profiles, id).filter(|_| store::exists(profiles, id))
}

/// Profile `id` while it exists; `None` without a data folder or for a
/// removed profile, and then nothing is set.
pub fn engine_profile(id: &str) -> Option<Profile> {
    existing(&profiles_dir()?, id)
}

/// The profile a Claude Code tab in `cwd` runs on (see `id_for`).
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

/// Profile `id` for the kit, whatever the engine: every kit run from the
/// app installs into a Claude profile, never into `~/.claude`. `None`
/// without a data folder or for a removed profile.
pub fn kit_profile(id: &str) -> Option<Profile> {
    existing(&profiles_dir()?, id)
}

/// The profile the kit sets up for work in `cwd` (see `id_for`), whatever
/// the engine; `None` without a data folder.
pub fn kit_folder_profile(cwd: &Path) -> Option<Profile> {
    let profiles = profiles_dir()?;
    let bindings = BINDINGS.read().unwrap_or_else(|e| e.into_inner());
    kit_folder_profile_in(cwd, &bindings, &profiles)
}

/// `kit_folder_profile` with the bindings and profiles folder given.
fn kit_folder_profile_in(
    cwd: &Path,
    bindings: &[(PathBuf, String)],
    profiles: &Path,
) -> Option<Profile> {
    existing(profiles, &id_for(cwd, bindings, profiles))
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

    /// Every window's folders are bound together, the window in front
    /// first (its shown workspace wins a folder two windows hold); a window
    /// that binds again (a save in the background) replaces only its own,
    /// where it is; one that comes to the front comes first; one that
    /// closes takes only its own away.
    #[test]
    fn every_window_s_folders_are_bound_together() {
        let a = vec![(PathBuf::from("/a"), "unity".to_string())];
        let b = vec![
            (PathBuf::from("/b"), DEFAULT.to_string()),
            (PathBuf::from("/a"), "unreal".to_string()),
        ];
        let mut windows = Vec::new();
        assert_eq!(merge(&mut windows, 1, Bound::Set(a.clone())), a);
        let both = merge(&mut windows, 2, Bound::Set(b.clone()));
        assert_eq!(both, [b.clone(), a.clone()].concat(), "a new window first");
        let rebound = merge(&mut windows, 1, Bound::Set(a.clone()));
        assert_eq!(rebound, [b.clone(), a.clone()].concat(), "stays behind");
        let front = merge(&mut windows, 1, Bound::Front);
        assert_eq!(front, [a.clone(), b.clone()].concat(), "in front, first");
        assert_eq!(merge(&mut windows, 1, Bound::Gone), b);
        assert!(merge(&mut windows, 2, Bound::Gone).is_empty());
    }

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
        let profiles = std::env::temp_dir().join(format!("poly-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        let profile = Profile::at(&profiles, "unity").unwrap();
        let root = profiles.join("unity");
        std::fs::create_dir_all(&root).unwrap();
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
        let profiles = std::env::temp_dir().join(format!("poly-bind-{}", std::process::id()));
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
    fn a_removed_profile_is_never_brought_back() {
        let profiles = std::env::temp_dir().join(format!("poly-revive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        // Its folder is gone: the variables name it, nothing is created.
        let removed = Profile::at(&profiles, "unity").unwrap();
        assert_eq!(removed.env().len(), 2);
        assert!(!profiles.join("unity").exists());
        assert_eq!(existing(&profiles, "unity"), None);
        // The default profile always exists and gets its folders.
        let default = existing(&profiles, DEFAULT).unwrap();
        default.env();
        assert!(default.claude_dir().is_dir() && default.kit_dir().is_dir());
        std::fs::create_dir_all(profiles.join("unity")).unwrap();
        assert_eq!(existing(&profiles, "unity"), Some(removed));
        assert_eq!(existing(&profiles, "../unity"), None);
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn every_workspace_is_bound_and_the_shown_one_comes_first() {
        let (games, ue) = (PathBuf::from("games"), PathBuf::from("games").join("ue"));
        let spaces = [
            (games.as_path(), Some("unity")),
            (ue.as_path(), None),
            (games.as_path(), Some("unreal")),
        ];
        assert_eq!(
            bindings(spaces, 0),
            vec![
                (games.clone(), "unity".to_string()),
                (ue.clone(), DEFAULT.to_string()),
                (games.clone(), "unreal".to_string()),
            ]
        );
        assert_eq!(
            bindings(spaces, 2),
            vec![
                (games.clone(), "unreal".to_string()),
                (games.clone(), "unity".to_string()),
                (ue.clone(), DEFAULT.to_string()),
            ]
        );
        // No workspace shown (none yet): the order stays.
        assert_eq!(bindings(spaces, 9).len(), 3);
    }

    #[test]
    fn a_default_workspace_inside_another_and_shared_folders_resolve_as_chosen() {
        let profiles = std::env::temp_dir().join(format!("poly-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        for id in ["unity", "unreal"] {
            std::fs::create_dir_all(profiles.join(id)).unwrap();
        }
        let (games, ue) = (PathBuf::from("games"), PathBuf::from("games").join("ue"));
        let spaces = [
            (games.as_path(), Some("unity")),
            (ue.as_path(), None),
            (games.as_path(), Some("unreal")),
        ];
        let id = |current: usize, cwd: &Path| id_for(cwd, &bindings(spaces, current), &profiles);
        // The default workspace inside `games` keeps the default profile.
        assert_eq!(id(0, &ue.join("shooter")), DEFAULT);
        assert_eq!(id(0, &games.join("tetris")), "unity");
        // Two workspaces at `games`: the shown one's profile, wherever listed.
        assert_eq!(id(2, &games.join("tetris")), "unreal");
        assert_eq!(id(1, &games.join("tetris")), "unity");
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn the_kit_s_profile_does_not_depend_on_the_engine() {
        let profiles = std::env::temp_dir().join(format!("poly-kit-for-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        std::fs::create_dir_all(profiles.join("unity")).unwrap();
        let games = PathBuf::from("games");
        let bindings = vec![
            (games.clone(), "unity".to_string()),
            (PathBuf::from("gone"), "removed".to_string()),
        ];
        let kit = |cwd: &Path| kit_folder_profile_in(cwd, &bindings, &profiles);
        assert_eq!(kit(&games.join("tetris")), Profile::at(&profiles, "unity"));
        // Outside every workspace, or on a removed profile: the default one.
        assert_eq!(kit(Path::new("docs")), Profile::at(&profiles, DEFAULT));
        assert_eq!(
            kit(&PathBuf::from("gone").join("x")),
            Profile::at(&profiles, DEFAULT)
        );
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn signing_a_profile_in_types_claude_s_login_with_its_folders() {
        let profiles = std::env::temp_dir().join(format!("poly-sign-in-{}", std::process::id()));
        let profile = Profile::at(&profiles, "unreal").unwrap();
        let (command, env) = sign_in(&profile);
        assert_eq!(command, "claude auth login");
        assert_eq!(env, profile.env());
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn a_workspace_shows_its_saved_profile_while_it_exists() {
        let profiles = std::env::temp_dir().join(format!("poly-chosen-{}", std::process::id()));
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
        let data = std::env::temp_dir().join(format!("poly-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let former = data.join("kit");
        let profile = Profile::at(&data.join("profiles"), DEFAULT).unwrap();
        let chosen = profile.kit_dir().join("poly.local.json");
        // Nothing to copy: nothing is made.
        adopt_kit_choices(&profile, &former);
        assert!(!chosen.exists());
        std::fs::create_dir_all(&former).unwrap();
        std::fs::write(
            former.join("poly.local.json"),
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

    #[test]
    fn kit_choices_saved_under_the_former_name_are_adopted_and_kept() {
        let data = std::env::temp_dir().join(format!("poly-adopt-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let former = data.join("kit");
        let profile = Profile::at(&data.join("profiles"), DEFAULT).unwrap();
        let chosen = profile.kit_dir().join("poly.local.json");
        std::fs::create_dir_all(&former).unwrap();
        std::fs::write(former.join("float.local.json"), r#"{"persona":"old"}"#).unwrap();
        // A profile whose choices still have the former name keeps them.
        std::fs::create_dir_all(profile.kit_dir()).unwrap();
        std::fs::write(
            profile.kit_dir().join("float.local.json"),
            r#"{"persona":"own"}"#,
        )
        .unwrap();
        adopt_kit_choices(&profile, &former);
        assert!(!chosen.exists());
        // Without them, the machine's choices under the former name are copied.
        std::fs::remove_file(profile.kit_dir().join("float.local.json")).unwrap();
        adopt_kit_choices(&profile, &former);
        let copied: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&chosen).unwrap()).unwrap();
        assert_eq!(copied, serde_json::json!({ "persona": "old" }));
        let _ = std::fs::remove_dir_all(&data);
    }
}
