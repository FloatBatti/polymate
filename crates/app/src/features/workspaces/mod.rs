//! Named workspaces (Tern calls them sessions): each has a root folder and its
//! own tabs. The list, with every tab's pane layout, is kept as JSON in
//! `<data dir>/polymate/workspaces.json` and restored on launch.
//!
//! This module holds the serialized model; `store` reads and writes the file.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName;
use serde::{Deserialize, Serialize};

use crate::shared::language;
use crate::shared::pane::{PaneKind, PaneTree};

mod presentation;
mod store;

pub use presentation::{LayoutPreset, LayoutProfile, LayoutProfiles, LayoutTool, ToolPlacement};
#[cfg(test)]
mod tests;

pub use gentle_core::workspaces::{TabStamps, unique_name};
pub use store::{load, save};
#[cfg(test)]
pub(crate) use store::{load_from, save_to};

/// One pane as saved: enough to build it again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedPane {
    pub kind: PaneKind,
    pub cwd: PathBuf,
    /// The file a file or canvas pane shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// The conversation an agent pane had, resumed when it still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<PathBuf>,
    /// What the pane was called (an agent's session name or first prompt),
    /// shown on its tab until the pane is built again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What ran an agent pane, Gentle Shell or Claude Code; one saved
    /// before tabs kept their own starts as new tabs do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<pi_rpc::Engine>,
    /// The transcript Claude Code saved for a Claude Code pane's
    /// conversation, resumed when it still exists. Kept apart from
    /// `session`, which is only ever a Gentle Shell session file: a build
    /// that does not know `engine` never hands it to Gentle Shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_transcript: Option<PathBuf>,
    /// The session of this machine's server an agent pane ran in: the
    /// pane follows it again when it still runs there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served: Option<String>,
    /// A Claude Code pane forked from another conversation that Claude
    /// Code hasn't saved as its own yet (no first turn): the pane starts
    /// the same fork again. Its transcript, once it has one, takes over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_fork: Option<ClaudeFork>,
    /// An agent pane a hand-off opened (`session::hand_off`): it never
    /// gets the agent's hand-off, restored or forked. The tab it reported
    /// to is not kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hand_off_child: bool,
    /// Whether the agent an agent pane ran was launched with the agent's
    /// hand-off tool (`session::agent_hand_off`), when the app knows: a
    /// pane that follows it again in this machine's server, whose launch
    /// variables don't apply then, takes its hand-off requests only if
    /// `true`, and says it was not started with it if `false`. Absent (no
    /// record, or a pane saved before the field) it asks that server.
    /// Written as `false` only when known, so builds that read the field as
    /// a plain flag still read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_off_tool: Option<bool>,
}

/// Where a Claude Code fork goes on from: conversation `session`, up to
/// entry `at` (`--resume <session> --resume-session-at <at>
/// --fork-session`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeFork {
    pub session: String,
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    pub layout: PaneTree<SavedPane>,
    /// Pinned tabs stay ahead of ordinary tabs.
    #[serde(default)]
    pub pinned: bool,
    /// Index of the focused pane among the layout's leaves.
    #[serde(default)]
    pub focused: usize,
    /// When it was opened and last active, for the tab order.
    #[serde(default, skip_serializing_if = "TabStamps::is_unset")]
    pub stamps: TabStamps,
    /// The position, among its workspace's saved tabs, of the tab this one
    /// was forked from (it is drawn under that one). Files from before forks
    /// nested have none; one naming no other saved tab is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    /// It was opened as a fork of another tab: marked as one even once that
    /// tab is gone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork: bool,
    /// The tabs its panes were before those tabs were dropped into its
    /// split: each pane gets its tab back, forks and all, when it leaves the
    /// split. Files from before have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub homes: Vec<SavedHome>,
}

/// A tab merged into a split, kept for the pane it became
/// ([`SavedTab::homes`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedHome {
    /// Index of that pane among the split tab's layout leaves.
    pub leaf: usize,
    /// The position, among its workspace's saved tabs, of the tab it was
    /// forked from, as [`SavedTab::parent`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    /// With `parent`: that tab is the home of this leaf of the tab there,
    /// merged into its split too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_leaf: Option<usize>,
    /// It was opened as a fork of another tab.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork: bool,
    /// The positions of the saved tabs forked from it. Their own `parent`
    /// names the split's tab, where builds that don't know homes put them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<usize>,
    /// The tab id it has while the app runs, given when restored; never
    /// saved.
    #[serde(skip)]
    pub id: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWorkspace {
    pub name: String,
    pub root: PathBuf,
    #[serde(default)]
    pub tabs: Vec<SavedTab>,
    #[serde(default)]
    pub active_tab: usize,
    /// Unix seconds.
    #[serde(default)]
    pub last_active: u64,
    /// The workspace's badge as the person chose it.
    #[serde(default, skip_serializing_if = "Badge::is_default")]
    pub badge: Badge,
    /// Older layouts show all workspaces expanded by default.
    #[serde(default = "shown")]
    pub sidebar_expanded: bool,
    /// The Claude profile its agents use (`claude_profile`); none means the
    /// default profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_profile: Option<String>,
}

/// How a workspace's badge looks: an icon in place of its initials, and a
/// theme color in place of the one its name picks. Either can be left unset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Badge {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known_or_none"
    )]
    pub icon: Option<BadgeIcon>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known_or_none"
    )]
    pub color: Option<BadgeColor>,
}

impl Badge {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The icons a workspace badge can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeIcon {
    Folder,
    Code,
    Terminal,
    Globe,
    Bot,
    Brain,
    Rocket,
    Zap,
    Flame,
    Leaf,
    Database,
    Server,
    Cloud,
    Smartphone,
    Palette,
    Pen,
    Book,
    Music,
    Package,
    Shield,
    Sparkles,
    Star,
    Heart,
    Gem,
    Crown,
    Coffee,
    Gamepad,
    Flask,
    Atom,
    Bug,
    Puzzle,
    Cat,
}

impl BadgeIcon {
    pub const ALL: [Self; 32] = [
        Self::Folder,
        Self::Code,
        Self::Terminal,
        Self::Globe,
        Self::Bot,
        Self::Brain,
        Self::Rocket,
        Self::Zap,
        Self::Flame,
        Self::Leaf,
        Self::Database,
        Self::Server,
        Self::Cloud,
        Self::Smartphone,
        Self::Palette,
        Self::Pen,
        Self::Book,
        Self::Music,
        Self::Package,
        Self::Shield,
        Self::Sparkles,
        Self::Star,
        Self::Heart,
        Self::Gem,
        Self::Crown,
        Self::Coffee,
        Self::Gamepad,
        Self::Flask,
        Self::Atom,
        Self::Bug,
        Self::Puzzle,
        Self::Cat,
    ];

    pub fn icon(self) -> IconName {
        match self {
            Self::Folder => IconName::Folder,
            Self::Code => IconName::CodeXml,
            Self::Terminal => IconName::Terminal,
            Self::Globe => IconName::Globe,
            Self::Bot => IconName::Bot,
            Self::Brain => IconName::Brain,
            Self::Rocket => IconName::Rocket,
            Self::Zap => IconName::Zap,
            Self::Flame => IconName::Flame,
            Self::Leaf => IconName::Leaf,
            Self::Database => IconName::Database,
            Self::Server => IconName::Server,
            Self::Cloud => IconName::Cloud,
            Self::Smartphone => IconName::Smartphone,
            Self::Palette => IconName::Palette,
            Self::Pen => IconName::PenTool,
            Self::Book => IconName::BookOpen,
            Self::Music => IconName::Music,
            Self::Package => IconName::Package,
            Self::Shield => IconName::Shield,
            Self::Sparkles => IconName::Sparkles,
            Self::Star => IconName::Star,
            Self::Heart => IconName::Heart,
            Self::Gem => IconName::Gem,
            Self::Crown => IconName::Crown,
            Self::Coffee => IconName::Coffee,
            Self::Gamepad => IconName::Gamepad2,
            Self::Flask => IconName::FlaskConical,
            Self::Atom => IconName::Atom,
            Self::Bug => IconName::Bug,
            Self::Puzzle => IconName::Puzzle,
            Self::Cat => IconName::Cat,
        }
    }
}

/// The theme colors a badge can take; each follows the active theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeColor {
    Accent,
    Info,
    Teal,
    Success,
    Champagne,
    Warning,
    Danger,
    Purple,
}

impl BadgeColor {
    pub const ALL: [Self; 8] = [
        Self::Accent,
        Self::Info,
        Self::Teal,
        Self::Success,
        Self::Champagne,
        Self::Warning,
        Self::Danger,
        Self::Purple,
    ];

    pub fn label(self, cx: &gpui_kit::App) -> String {
        let key = match self {
            Self::Accent => "workspace.badge.color.accent",
            Self::Info => "workspace.badge.color.info",
            Self::Teal => "workspace.badge.color.teal",
            Self::Success => "workspace.badge.color.success",
            Self::Champagne => "workspace.badge.color.champagne",
            Self::Warning => "workspace.badge.color.warning",
            Self::Danger => "workspace.badge.color.danger",
            Self::Purple => "workspace.badge.color.purple",
        };
        language::text(cx, key)
    }

    /// The color a workspace's name picks while none is chosen: stable for
    /// a name, and still one of the theme's.
    pub fn for_name(name: &str) -> Self {
        let hash = name
            .bytes()
            .fold(5381u32, |h, b| h.wrapping_mul(33) ^ u32::from(b));
        Self::ALL[hash as usize % Self::ALL.len()]
    }
}

/// A value saved by a newer build that this one doesn't know reads as unset.
fn known_or_none<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(Option::<serde_json::Value>::deserialize(d)?.and_then(|v| T::deserialize(v).ok()))
}

/// Which presentation the workspace uses for its tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabLayout {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedStateOnDisk")]
pub struct SavedState {
    #[serde(default)]
    pub version: u32,
    /// Index of the workspace the window showed last.
    #[serde(default)]
    pub current: usize,
    #[serde(default)]
    pub workspaces: Vec<SavedWorkspace>,
    /// The files sidebar (⌘B) was showing.
    #[serde(default = "shown")]
    pub sidebar: bool,
    /// Older workspaces.json files keep the familiar horizontal layout.
    #[serde(default)]
    pub tab_layout: TabLayout,
    /// Expanded navigator width (px at 100 % interface size).
    #[serde(rename = "sidebar_width")]
    pub tabs_sidebar_width: f32,
    /// Width of the right Files sidebar (px at 100 % interface size).
    #[serde(default = "default_sidebar_width")]
    pub files_sidebar_width: f32,
    /// Whether the vertical navigator uses its narrow icon rail.
    #[serde(default)]
    pub sidebar_compact: bool,
    /// Whether the vertical navigator is hidden. Independent of the rail:
    /// compacting stops at the rail, hiding removes the panel.
    #[serde(default)]
    pub tabs_sidebar_hidden: bool,
    /// Optional for compatibility with older workspace snapshots.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known_or_none"
    )]
    pub presentation: Option<LayoutProfiles>,
    /// Folders last opened or closed as workspaces (canonical roots), most
    /// recent first: the explorer's and the palette's recent folders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_folders: Vec<PathBuf>,
    /// With more than one window, the workspaces each one held: positions
    /// in `workspaces`, which keeps all of them, the first window's first
    /// (and `current` is that window's), so a build without windows still
    /// restores every one in a single window. Empty for one window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<SavedWindow>,
}

/// One of several windows, as saved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindow {
    /// Its workspaces, as positions in [`SavedState::workspaces`], in the
    /// window's order.
    pub workspaces: Vec<usize>,
    /// The one it showed: a position in its own list.
    #[serde(default)]
    pub current: usize,
}

impl SavedState {
    /// Everything but the workspaces: the settings every window shares
    /// (layout, presentation, recent folders).
    pub fn settings(&self) -> SavedState {
        SavedState {
            version: self.version,
            current: 0,
            workspaces: Vec::new(),
            sidebar: self.sidebar,
            tab_layout: self.tab_layout,
            tabs_sidebar_width: self.tabs_sidebar_width,
            files_sidebar_width: self.files_sidebar_width,
            sidebar_compact: self.sidebar_compact,
            tabs_sidebar_hidden: self.tabs_sidebar_hidden,
            presentation: self.presentation.clone(),
            recent_folders: self.recent_folders.clone(),
            windows: Vec::new(),
        }
    }

    /// The windows this state restores as: each with its own workspaces,
    /// the one it showed and the shared settings. A file without windows is
    /// one window. A workspace no window names goes to the first one, a
    /// position named twice or past the list counts once or not at all, and
    /// a window left with none is not restored; with no workspace at all,
    /// one empty window is.
    pub fn into_windows(self) -> Vec<SavedState> {
        let settings = self.settings();
        let total = self.workspaces.len();
        let mut taken = vec![false; total];
        let mut groups: Vec<(Vec<usize>, usize)> = Vec::new();
        for window in &self.windows {
            let mut mine = Vec::new();
            let mut current = 0;
            for (position, &index) in window.workspaces.iter().enumerate() {
                if index < total && !taken[index] {
                    taken[index] = true;
                    if position == window.current {
                        current = mine.len();
                    }
                    mine.push(index);
                }
            }
            if !mine.is_empty() {
                groups.push((mine, current));
            }
        }
        if groups.is_empty() {
            groups.push((Vec::new(), self.current));
        }
        groups[0]
            .0
            .extend((0..total).filter(|index| !taken[*index]));
        let mut slots: Vec<Option<SavedWorkspace>> =
            self.workspaces.into_iter().map(Some).collect();
        groups
            .into_iter()
            .map(|(indices, current)| {
                let workspaces: Vec<SavedWorkspace> = indices
                    .into_iter()
                    .filter_map(|index| slots[index].take())
                    .collect();
                SavedState {
                    current: current.min(workspaces.len().saturating_sub(1)),
                    workspaces,
                    ..settings.clone()
                }
            })
            .collect()
    }

    /// One state of every window's (`windows`: each with its workspaces and
    /// the one it showed) and `settings`' shared settings: every workspace,
    /// the first window's first, `current` that window's. A window without
    /// workspaces is left out; one window writes no `windows`, as before.
    pub fn join(windows: Vec<SavedState>, settings: &SavedState) -> SavedState {
        let mut state = settings.settings();
        state.version = VERSION;
        let kept: Vec<SavedState> = windows
            .into_iter()
            .filter(|window| !window.workspaces.is_empty())
            .collect();
        let several = kept.len() > 1;
        for (n, window) in kept.into_iter().enumerate() {
            let start = state.workspaces.len();
            let len = window.workspaces.len();
            let current = window.current.min(len - 1);
            if n == 0 {
                state.current = start + current;
            }
            state.workspaces.extend(window.workspaces);
            if several {
                state.windows.push(SavedWindow {
                    workspaces: (start..start + len).collect(),
                    current,
                });
            }
        }
        state
    }
}

// Read both spellings independently so a mixed-version file is not rejected
// as a duplicate field. Write the original key for older binaries.
#[derive(Deserialize)]
struct SavedStateOnDisk {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    current: usize,
    #[serde(default)]
    workspaces: Vec<SavedWorkspace>,
    #[serde(default = "shown")]
    sidebar: bool,
    #[serde(default)]
    tab_layout: TabLayout,
    sidebar_width: Option<f32>,
    tabs_sidebar_width: Option<f32>,
    #[serde(default = "default_sidebar_width")]
    files_sidebar_width: f32,
    #[serde(default)]
    sidebar_compact: bool,
    #[serde(default)]
    tabs_sidebar_hidden: bool,
    #[serde(default, deserialize_with = "known_or_none")]
    presentation: Option<LayoutProfiles>,
    #[serde(default)]
    recent_folders: Vec<PathBuf>,
    /// One that doesn't read restores every workspace in one window.
    #[serde(default, deserialize_with = "known_or_none")]
    windows: Option<Vec<SavedWindow>>,
}

impl From<SavedStateOnDisk> for SavedState {
    fn from(state: SavedStateOnDisk) -> Self {
        Self {
            version: state.version,
            current: state.current,
            workspaces: state.workspaces,
            sidebar: state.sidebar,
            tab_layout: state.tab_layout,
            tabs_sidebar_width: state
                .tabs_sidebar_width
                .or(state.sidebar_width)
                .unwrap_or_else(default_sidebar_width),
            files_sidebar_width: state.files_sidebar_width,
            sidebar_compact: state.sidebar_compact,
            tabs_sidebar_hidden: state.tabs_sidebar_hidden,
            presentation: state.presentation,
            recent_folders: state.recent_folders,
            windows: state.windows.unwrap_or_default(),
        }
    }
}

fn shown() -> bool {
    true
}

fn default_sidebar_width() -> f32 {
    gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH
}

/// A first launch shows the sidebar, as a file from before it was saved does.
impl Default for SavedState {
    fn default() -> Self {
        Self {
            version: 0,
            current: 0,
            workspaces: Vec::new(),
            sidebar: true,
            tab_layout: TabLayout::Horizontal,
            tabs_sidebar_width: default_sidebar_width(),
            files_sidebar_width: default_sidebar_width(),
            sidebar_compact: false,
            tabs_sidebar_hidden: false,
            presentation: None,
            recent_folders: Vec::new(),
            windows: Vec::new(),
        }
    }
}

pub const VERSION: u32 = 1;

/// How a workspace root is compared: canonical, so a folder reached through
/// a symlink, `..` or another drive-letter case finds the same workspace as
/// `gsd` (which passes canonical paths). Unresolvable paths stay as given.
pub fn root_key(path: PathBuf) -> PathBuf {
    dunce::canonicalize(&path).unwrap_or(path)
}

/// The position of the root that is `folder` (already a [`root_key`]),
/// comparing saved roots canonically too: older saves and other entry points
/// may hold a root reached another way.
pub fn find_root<'a>(
    roots: impl Iterator<Item = &'a PathBuf>,
    folder: &std::path::Path,
) -> Option<usize> {
    roots
        .map(|root| root_key(root.clone()))
        .position(|root| root == folder)
}

/// `state` without the folders older builds saved inside gentle-ai's managed
/// install (`install`): before #199 the first tab opened where the Windows
/// shortcut started the app, inside the install, whose `home` stands in for
/// the profile there, so such a root never was a workspace and the installer
/// replaces it anyway. Every workspace root and pane folder there comes back
/// at `neutral`, and the recent folders there go. A folder that is merely
/// missing elsewhere is kept, to report itself missing. `ignore_case`: the
/// file system doesn't tell `Install` from `install` apart.
fn heal_installed_roots(state: &mut SavedState, install: &Path, neutral: &Path, ignore_case: bool) {
    let install = install.to_string_lossy();
    let inside =
        |path: &Path| gentle_core::paths::within(&path.to_string_lossy(), &install, ignore_case);
    for space in &mut state.workspaces {
        if inside(&space.root) {
            space.root = neutral.to_path_buf();
        }
        for tab in &mut space.tabs {
            tab.layout.for_each_leaf_mut(&mut |pane| {
                if inside(&pane.cwd) {
                    pane.cwd = neutral.to_path_buf();
                }
            });
        }
    }
    state.recent_folders.retain(|folder| !inside(folder));
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
