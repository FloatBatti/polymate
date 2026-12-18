use std::path::PathBuf;

use super::store::{load_from, save_to};
use super::{
    Badge, BadgeColor, BadgeIcon, SavedPane, SavedState, SavedTab, SavedWindow, SavedWorkspace,
    TabLayout, TabStamps, VERSION,
};
use crate::shared::pane::{PaneKind, PaneTree, SplitAxis};

fn sample() -> SavedState {
    let agent = SavedPane {
        hand_off_child: false,
        hand_off_tool: false,
        claude_fork: None,
        engine: None,
        claude_transcript: None,
        kind: PaneKind::Agent,
        cwd: PathBuf::from("/tmp/project"),
        path: None,
        session: Some(PathBuf::from("/tmp/sessions/a.jsonl")),
        title: None,
        served: None,
    };
    let terminal = SavedPane {
        hand_off_child: false,
        hand_off_tool: false,
        claude_fork: None,
        engine: None,
        claude_transcript: None,
        kind: PaneKind::Terminal,
        cwd: PathBuf::from("/tmp/project"),
        path: None,
        session: None,
        title: None,
        served: None,
    };
    let file = SavedPane {
        hand_off_child: false,
        hand_off_tool: false,
        claude_fork: None,
        engine: None,
        claude_transcript: None,
        kind: PaneKind::File,
        cwd: PathBuf::from("/tmp/project"),
        path: Some(PathBuf::from("/tmp/project/README.md")),
        session: None,
        title: None,
        served: None,
    };
    SavedState {
        version: VERSION,
        current: 1,
        workspaces: vec![
            SavedWorkspace {
                name: "Default".into(),
                root: PathBuf::from("/tmp"),
                tabs: vec![SavedTab {
                    stamps: Default::default(),
                    parent: None,
                    layout: PaneTree::Leaf(agent.clone()),
                    pinned: true,
                    focused: 0,
                    fork: false,
                    homes: Vec::new(),
                }],
                active_tab: 0,
                last_active: 10,
                badge: Badge::default(),
                sidebar_expanded: true,
                claude_profile: None,
            },
            SavedWorkspace {
                name: "project".into(),
                root: PathBuf::from("/tmp/project"),
                tabs: vec![SavedTab {
                    stamps: Default::default(),
                    parent: None,
                    pinned: false,
                    layout: PaneTree::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.4,
                        first: Box::new(PaneTree::Leaf(agent)),
                        second: Box::new(PaneTree::Split {
                            axis: SplitAxis::Vertical,
                            ratio: 0.5,
                            first: Box::new(PaneTree::Leaf(terminal)),
                            second: Box::new(PaneTree::Leaf(file)),
                        }),
                    },
                    focused: 2,
                    fork: false,
                    homes: Vec::new(),
                }],
                active_tab: 0,
                last_active: 20,
                sidebar_expanded: false,
                claude_profile: Some("unity".into()),
                badge: Badge {
                    icon: Some(BadgeIcon::Rocket),
                    color: Some(BadgeColor::Teal),
                },
            },
        ],
        sidebar: false,
        tab_layout: TabLayout::Vertical,
        presentation: None,
        tabs_sidebar_width: 300.,
        files_sidebar_width: 350.,
        sidebar_compact: true,
        tabs_sidebar_hidden: true,
        recent_folders: vec![PathBuf::from("/tmp/deleted"), PathBuf::from("/tmp/project")],
        windows: Vec::new(),
    }
}

/// Recent folders round-trip in order; a file from before them loads with
/// none, and an empty list stays out of the file.
#[test]
fn recent_folders_are_optional() {
    let state = sample();
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["recent_folders"],
        serde_json::json!(["/tmp/deleted", "/tmp/project"])
    );
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back.recent_folders, state.recent_folders);
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("recent_folders");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.recent_folders.is_empty());
    assert_eq!(old.workspaces, state.workspaces);
    let empty = serde_json::to_value(SavedState::default()).unwrap();
    assert!(empty.get("recent_folders").is_none());
}

/// An icon or color saved by a newer build reads as unset, keeping the rest
/// of the badge and the workspace.
#[test]
fn unknown_badge_values_read_as_unset() {
    let mut json = serde_json::to_value(sample()).unwrap();
    json["workspaces"][1]["badge"]["icon"] = "unicorn".into();
    let state: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(
        state.workspaces[1].badge,
        Badge {
            icon: None,
            color: Some(BadgeColor::Teal),
        }
    );
    // A workspace without a chosen badge doesn't write one.
    let plain = serde_json::to_value(&state.workspaces[0]).unwrap();
    assert!(plain.get("badge").is_none());
}

#[test]
fn restores_legacy_compact_rail_and_width() {
    let state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [], "tab_layout": "vertical",
        "sidebar_compact": true, "sidebar_width": 340.
    }))
    .unwrap();
    assert!(state.sidebar_compact);
    assert_eq!(state.tabs_sidebar_width, 340.);
    assert_eq!(state.files_sidebar_width, 260.);
    // A legacy file never had an explicit hidden flag: the panel shows.
    assert!(!state.tabs_sidebar_hidden);
    let stored = serde_json::to_value(state).unwrap();
    assert_eq!(stored["sidebar_width"], 340.);
    assert!(stored.get("tabs_sidebar_width").is_none());
}

#[test]
fn mixed_sidebar_width_keys_keep_workspaces_and_prefer_modern_width() {
    let mut json = serde_json::to_value(sample()).unwrap();
    json["sidebar_width"] = 371.0.into();
    json["tabs_sidebar_width"] = 333.0.into();
    json["files_sidebar_width"] = 302.0.into();
    let state: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(state.workspaces, sample().workspaces);
    assert_eq!(state.tabs_sidebar_width, 333.);
    assert_eq!(state.files_sidebar_width, 302.);
    assert_eq!(serde_json::to_value(&state).unwrap()["sidebar_width"], 333.);
}

#[test]
fn json_round_trip() {
    let state = sample();
    let json = serde_json::to_string(&state).unwrap();
    let back: SavedState = serde_json::from_str(&json).unwrap();
    assert_eq!(back, state);
    // Optional fields stay out of the file and default back in.
    assert!(!json.contains("\"path\":null"));
    let minimal: SavedState =
        serde_json::from_str(r#"{"workspaces":[{"name":"x","root":"/x"}]}"#).unwrap();
    assert_eq!(minimal.workspaces[0].tabs.len(), 0);
    assert_eq!(minimal.current, 0);
    // A file from before the sidebar was saved keeps it showing.
    assert!(minimal.sidebar);
    assert!(minimal.workspaces[0].sidebar_expanded);
    // No profile chosen: the field stays out and reads as the default.
    assert_eq!(minimal.workspaces[0].claude_profile, None);
    assert_eq!(back.workspaces[1].claude_profile.as_deref(), Some("unity"));
    assert_eq!(json.matches("claude_profile").count(), 1);
    assert_eq!(minimal.tab_layout, TabLayout::Horizontal);
    assert!(!minimal.sidebar_compact);
    assert!(back.sidebar_compact);
    assert!(!minimal.tabs_sidebar_hidden);
    assert!(back.tabs_sidebar_hidden);
    assert!(minimal.workspaces[0].tabs.is_empty());
    assert!(back.workspaces[0].tabs[0].pinned);
    // Both sidebar widths round-trip and legacy files default to 260.
    assert_eq!(back.tabs_sidebar_width, 300.);
    assert_eq!(back.files_sidebar_width, 350.);
    assert_eq!(
        minimal.tabs_sidebar_width,
        gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH
    );
    assert_eq!(
        minimal.files_sidebar_width,
        gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH
    );

    // Data saved before this feature must still load without layout or pin fields.
    let mut legacy = serde_json::to_value(&state).unwrap();
    legacy.as_object_mut().unwrap().remove("tab_layout");
    legacy.as_object_mut().unwrap().remove("sidebar_width");
    legacy
        .as_object_mut()
        .unwrap()
        .remove("files_sidebar_width");
    legacy["workspaces"][0]["tabs"][0]
        .as_object_mut()
        .unwrap()
        .remove("pinned");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert_eq!(old.tab_layout, TabLayout::Horizontal);
    assert!(!old.workspaces[0].tabs[0].pinned);
    assert_eq!(old.tabs_sidebar_width, 260.);
    assert_eq!(old.files_sidebar_width, 260.);
    assert_eq!(SavedState::default().sidebar, minimal.sidebar);
}

#[test]
fn file_round_trip() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-test-{}", std::process::id()));
    let path = dir.join("nested").join("workspaces.json");
    let state = sample();
    save_to(&path, &state).unwrap();
    assert_eq!(load_from(&path), Some(state));
    std::fs::write(&path, "not json").unwrap();
    assert_eq!(load_from(&path), None);
    let _ = std::fs::remove_dir_all(dir);
}

/// An Artifacts pane is saved as `artifacts` with the folder of the artifact
/// it had open, next to the panes older files hold. A build from before it
/// reads that kind as unknown ([`unknown_pane_kinds_drop_only_those_panes`]).
#[test]
fn an_artifacts_pane_round_trips() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-artifacts-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    let mut state = sample();
    let mut tab = state.workspaces[0].tabs[0].clone();
    tab.layout = PaneTree::Leaf(SavedPane {
        hand_off_child: false,
        hand_off_tool: false,
        claude_fork: None,
        engine: None,
        claude_transcript: None,
        kind: PaneKind::Artifacts,
        cwd: PathBuf::from("/tmp"),
        path: Some(PathBuf::from("/data/artifacts/budget-1")),
        session: None,
        title: Some("Budget".into()),
        served: None,
    });
    state.workspaces[0].tabs.push(tab);
    save_to(&path, &state).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"artifacts\""), "{text}");
    assert_eq!(load_from(&path).unwrap().workspaces, state.workspaces);
    let _ = std::fs::remove_dir_all(dir);
}

/// A newer build saved a pane kind this one doesn't know (as the History
/// pane was for older builds): the file still loads with every workspace,
/// and only that pane goes.
#[test]
fn unknown_pane_kinds_drop_only_those_panes() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-unknown-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    let mut json = serde_json::to_value(sample()).unwrap();
    // Workspace 1: the file pane (second of the inner split) becomes unknown.
    json["workspaces"][1]["tabs"][0]["layout"]["split"]["second"]["split"]["second"]["leaf"]["kind"] =
        "from_a_newer_build".into();
    // Workspace 0: its only tab is unknown and goes; a second tab stays.
    json["workspaces"][0]["tabs"][0]["layout"]["leaf"]["kind"] = "from_a_newer_build".into();
    let kept = serde_json::to_value(&sample().workspaces[0].tabs[0]).unwrap();
    json["workspaces"][0]["tabs"]
        .as_array_mut()
        .unwrap()
        .push(kept);
    json["workspaces"][0]["active_tab"] = 1.into();
    std::fs::write(&path, json.to_string()).unwrap();

    let state = load_from(&path).expect("loads despite the unknown panes");
    assert_eq!(state.workspaces.len(), 2);
    assert_eq!(state.workspaces[0].tabs.len(), 1);
    assert_eq!(state.workspaces[0].active_tab, 0);
    let tab = &state.workspaces[1].tabs[0];
    let kinds: Vec<PaneKind> = tab.layout.leaves().iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [PaneKind::Agent, PaneKind::Terminal]);
    // The focused pane was the dropped one: focus falls back to the first.
    assert_eq!(tab.focused, 0);
    assert!(!dir.join("workspaces.json.unreadable").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// A fork tab is saved as one, and a file from before forks were marked
/// reads as not one.
#[test]
fn a_fork_is_saved_as_one() {
    let mut state = sample();
    state.workspaces[0].tabs[0].fork = true;
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(json["workspaces"][0]["tabs"][0]["fork"], true);
    assert!(json["workspaces"][1]["tabs"][0].get("fork").is_none());
    let back: SavedState = serde_json::from_value(json).unwrap();
    assert!(back.workspaces[0].tabs[0].fork);
    assert!(!back.workspaces[1].tabs[0].fork);
}

/// A split's homes (the tabs its panes were, with their parent, fork mark
/// and forks) round-trip; a file from before them loads with none, and a
/// tab without any writes none.
#[test]
fn split_homes_round_trip_and_are_optional() {
    let mut state = sample();
    state.workspaces[1].tabs[0].homes = vec![super::SavedHome {
        leaf: 2,
        parent: Some(0),
        parent_leaf: Some(1),
        fork: true,
        children: vec![0],
        id: None,
    }];
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["workspaces"][1]["tabs"][0]["homes"],
        serde_json::json!([
            {"leaf": 2, "parent": 0, "parent_leaf": 1, "fork": true, "children": [0]}
        ])
    );
    assert!(json["workspaces"][0]["tabs"][0].get("homes").is_none());
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back, state);
    // As a build from before homes wrote it.
    let mut legacy = json;
    legacy["workspaces"][1]["tabs"][0]
        .as_object_mut()
        .unwrap()
        .remove("homes");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.workspaces[1].tabs[0].homes.is_empty());
    assert_eq!(old.workspaces, sample().workspaces);
    // A home with only its leaf reads with the rest unset.
    let bare: super::SavedHome = serde_json::from_str(r#"{"leaf": 0}"#).unwrap();
    assert_eq!(
        (bare.parent, bare.parent_leaf, bare.fork),
        (None, None, false)
    );
    assert!(bare.children.is_empty() && bare.id.is_none());
}

/// Dropping an unreadable tab keeps every other tab's `parent` on the tab
/// it named: positions after the dropped one shift down, and a tab forked
/// from the dropped one goes under that one's own parent, else the top.
/// A workspace that lost a tab or a pane it could not read drops its saved
/// homes (their positions would name other tabs and panes); another
/// workspace keeps its own.
#[test]
fn dropping_a_pane_drops_the_workspaces_saved_homes() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-homes-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    let mut tab = serde_json::to_value(&sample().workspaces[0].tabs[0]).unwrap();
    tab["homes"] = serde_json::json!([{"leaf": 0, "fork": true, "forks": [1]}]);
    let mut unknown = serde_json::to_value(&sample().workspaces[0].tabs[0]).unwrap();
    unknown["layout"]["leaf"]["kind"] = "from_a_newer_build".into();
    let mut json = serde_json::to_value(sample()).unwrap();
    json["workspaces"][0]["tabs"] = serde_json::json!([unknown, tab.clone()]);
    json["workspaces"][1]["tabs"] = serde_json::json!([tab]);
    std::fs::write(&path, json.to_string()).unwrap();
    let state = load_from(&path).expect("loads despite the unknown tab");
    assert!(
        state.workspaces[0].tabs[0].homes.is_empty(),
        "positions moved"
    );
    assert_eq!(
        state.workspaces[1].tabs[0].homes.len(),
        1,
        "nothing dropped there"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropped_tabs_keep_the_saved_parents_on_their_tabs() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-parents-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    let tab = |title: &str, parent: Option<usize>| {
        let mut tab = serde_json::to_value(&sample().workspaces[0].tabs[0]).unwrap();
        tab["layout"]["leaf"]["title"] = title.into();
        if let Some(parent) = parent {
            tab["parent"] = parent.into();
        }
        tab
    };
    let titles = |state: &SavedState| -> Vec<(String, Option<usize>)> {
        state.workspaces[0]
            .tabs
            .iter()
            .map(|tab| (tab.layout.leaves()[0].title.clone().unwrap(), tab.parent))
            .collect()
    };
    // [A, X (unknown, forked from A), B, C (forked from X), D (forked from B)].
    let mut unknown = tab("X", Some(0));
    unknown["layout"]["leaf"]["kind"] = "from_a_newer_build".into();
    let mut json = serde_json::to_value(sample()).unwrap();
    json["workspaces"][0]["tabs"] = serde_json::json!([
        tab("A", None),
        unknown.clone(),
        tab("B", None),
        tab("C", Some(1)),
        tab("D", Some(2)),
    ]);
    std::fs::write(&path, json.to_string()).unwrap();
    let state = load_from(&path).expect("loads despite the unknown tab");
    assert_eq!(
        titles(&state),
        [
            ("A".to_string(), None),
            ("B".to_string(), None),
            ("C".to_string(), Some(0)),
            ("D".to_string(), Some(1)),
        ]
    );

    // A dropped tab with no parent of its own leaves its child at the top.
    unknown.as_object_mut().unwrap().remove("parent");
    json["workspaces"][0]["tabs"][1] = unknown;
    std::fs::write(&path, json.to_string()).unwrap();
    let state = load_from(&path).unwrap();
    assert_eq!(titles(&state)[2], ("C".to_string(), None));
    assert_eq!(titles(&state)[3], ("D".to_string(), Some(1)));
    let _ = std::fs::remove_dir_all(dir);
}

/// A file that doesn't read at all is kept aside before the next save
/// replaces it.
#[test]
fn an_unreadable_file_is_copied_aside() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-unreadable-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(load_from(&path), None);
    assert_eq!(
        std::fs::read_to_string(dir.join("workspaces.json.unreadable")).unwrap(),
        "{ not json"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_folder_reached_another_way_keys_the_same_workspace() {
    let base = std::env::temp_dir().join(format!("ws-key-test-{}", std::process::id()));
    std::fs::create_dir_all(base.join("a")).unwrap();
    let canonical = dunce::canonicalize(base.join("a")).unwrap();
    // The explorer builds `dir.join(name)`; `gsd` passes a canonical path.
    assert_eq!(
        super::root_key(base.join("a").join("..").join("a")),
        canonical
    );
    assert_eq!(super::root_key(canonical.clone()), canonical);
    // A folder that can't be resolved keeps its path.
    let missing = base.join("missing");
    assert_eq!(super::root_key(missing.clone()), missing);
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_workspace_saved_with_a_non_canonical_root_is_still_found() {
    let base = std::env::temp_dir().join(format!("ws-find-test-{}", std::process::id()));
    std::fs::create_dir_all(base.join("a")).unwrap();
    std::fs::create_dir_all(base.join("b")).unwrap();
    // Saved before roots were canonical: `a/../a`.
    let roots = [base.join("b"), base.join("a").join("..").join("a")];
    let canonical = dunce::canonicalize(base.join("a")).unwrap();
    assert_eq!(super::find_root(roots.iter(), &canonical), Some(1));
    assert_eq!(super::find_root(roots.iter(), &base.join("missing")), None);
    std::fs::remove_dir_all(&base).unwrap();
}

/// A workspace a build before #199 saved inside gentle-ai's managed install
/// comes back at the profile, with its panes; a folder that is merely missing
/// elsewhere stays, to say so. Windows paths, compared as Windows does.
#[test]
fn folders_saved_inside_the_managed_install_come_back_at_the_profile() {
    let install = PathBuf::from(r"C:\Users\devel\AppData\Local\gentle-shell\install");
    let profile = PathBuf::from(r"C:\Users\devel");
    let housed = PathBuf::from(
        r"C:\Users\devel\AppData\Local\gentle-shell\install\home\AppData\Local\Programs\Gentle Shell",
    );
    let gone = PathBuf::from(r"C:\Users\devel\projects\gone");
    let installer = PathBuf::from(r"C:\Users\devel\AppData\Local\gentle-shell\installer");
    let mut state = sample();
    state.workspaces[0].root = housed.clone();
    state.workspaces[1].root = gone.clone();
    let mut folders = [housed.clone(), gone.clone(), installer.clone()].into_iter();
    for tab in &mut state.workspaces[1].tabs {
        tab.layout
            .for_each_leaf_mut(&mut |pane| pane.cwd = folders.next().unwrap());
    }
    state.recent_folders = vec![
        PathBuf::from(r"c:\users\devel\appdata\local\gentle-shell\install\home"),
        gone.clone(),
    ];

    super::heal_installed_roots(&mut state, &install, &profile, true);

    assert_eq!(state.workspaces[0].root, profile);
    assert_eq!(state.workspaces[1].root, gone);
    let cwds: Vec<PathBuf> = state.workspaces[1].tabs[0]
        .layout
        .leaves()
        .into_iter()
        .map(|pane| pane.cwd)
        .collect();
    assert_eq!(cwds, [profile, gone.clone(), installer]);
    assert_eq!(state.recent_folders, [gone]);
}

/// A tab's stamps round-trip; a tab without them (an older file, or never
/// stamped) writes none and loads unset.
#[test]
fn tab_stamps_round_trip_and_are_optional() {
    let mut state = sample();
    state.workspaces[0].tabs[0].stamps = TabStamps {
        opened: 5,
        active: 9,
    };
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["workspaces"][0]["tabs"][0]["stamps"],
        serde_json::json!({"opened": 5, "active": 9})
    );
    assert!(json["workspaces"][1]["tabs"][0].get("stamps").is_none());
    let back: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(back.workspaces, state.workspaces);
    assert!(back.workspaces[1].tabs[0].stamps.is_unset());
}

/// `sample()` as two windows: its first workspace in one, its second
/// (shown) in the other, with the same settings.
fn two_windows() -> Vec<SavedState> {
    let all = sample();
    let mut first = all.settings();
    first.workspaces = vec![all.workspaces[0].clone()];
    let mut second = all.settings();
    second.workspaces = vec![all.workspaces[1].clone()];
    vec![first, second]
}

/// A file from before windows (no `windows` key) restores as one window
/// holding every workspace, the one shown last still shown; one window
/// saves exactly as before, with no `windows` key.
#[test]
fn an_old_file_without_windows_restores_as_one_window() {
    let state = sample();
    let json = serde_json::to_value(&state).unwrap();
    assert!(json.get("windows").is_none(), "{json}");
    let old: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(old.clone().into_windows(), vec![state.clone()]);
    let joined = SavedState::join(old.into_windows(), &state);
    assert_eq!(joined, state);
}

/// Several windows round-trip through the file, each with its workspaces
/// and the one it showed. `workspaces` keeps every one of them, the first
/// window's first, and `current` the first window's, so a build without
/// windows still restores them all in one.
#[test]
fn several_windows_round_trip_through_the_file() {
    let dir = crate::TestDir::new();
    let path = dir.0.join("workspaces.json");
    let windows = two_windows();
    let joined = SavedState::join(windows.clone(), &sample());
    assert_eq!(joined.workspaces, sample().workspaces);
    assert_eq!(joined.current, 0);
    assert_eq!(
        joined.windows,
        [
            SavedWindow {
                workspaces: vec![0],
                current: 0
            },
            SavedWindow {
                workspaces: vec![1],
                current: 0
            },
        ]
    );
    save_to(&path, &joined).unwrap();
    let loaded = load_from(&path).unwrap();
    assert_eq!(loaded.into_windows(), windows);
    // A build that doesn't know windows reads every workspace.
    let text = std::fs::read_to_string(&path).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value.as_object_mut().unwrap().remove("windows");
    let old: SavedState = serde_json::from_value(value).unwrap();
    assert_eq!(old.workspaces.len(), 2);
}

/// Joining keeps every window's workspaces, whichever window saves, and
/// leaves out a window with none (an empty window is not restored).
#[test]
fn joining_keeps_every_window_s_workspaces_and_drops_empty_windows() {
    let mut windows = two_windows();
    windows.insert(0, sample().settings());
    let joined = SavedState::join(windows, &sample());
    assert_eq!(joined.workspaces, sample().workspaces);
    assert_eq!(joined.windows.len(), 2);
    let back = joined.into_windows();
    assert_eq!(back, two_windows());
    // Only empty windows: one empty window comes back, the explorer's.
    let empty = SavedState::join(vec![sample().settings(), sample().settings()], &sample());
    assert!(empty.workspaces.is_empty() && empty.windows.is_empty());
    let back = empty.into_windows();
    assert_eq!(back.len(), 1);
    assert!(back[0].workspaces.is_empty());
}

/// A workspace no window names (a hand-edited file) goes to the first
/// window; a position past the list, or named twice, counts once; a
/// window left with nothing is not restored. Settings go to every window.
#[test]
fn a_workspace_no_window_names_goes_to_the_first() {
    let mut state = sample();
    state.windows = vec![
        SavedWindow {
            workspaces: vec![9],
            current: 0,
        },
        SavedWindow {
            workspaces: vec![1, 1],
            current: 1,
        },
    ];
    let back = state.into_windows();
    assert_eq!(back.len(), 1);
    let names: Vec<_> = back[0].workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["project", "Default"]);
    assert_eq!(back[0].current, 0);
    assert_eq!(back[0].recent_folders, sample().recent_folders);
    assert!(back[0].windows.is_empty());
}
