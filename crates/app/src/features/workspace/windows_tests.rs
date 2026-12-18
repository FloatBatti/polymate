//! Several windows: each workspace lives in one of them, the file keeps
//! every window's, and quitting counts every window's work.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Context, Entity, TestAppContext};

use super::tab_panel::tests::{space_with, with_workspace};
use super::{Invisible, Pane, PaneItem, PaneKind, Space, Workspace, workspaces};
use crate::features::windows;
use crate::features::workspaces::SavedState;
use gentle_core::workspace_commands::Command;

/// A folder of its own under the system temp dir, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "gentle-windows-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(workspaces::root_key(path))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Opened = (Entity<Workspace>, AnyWindowHandle);

/// A window holding `spaces`, registered as the app registers its windows.
fn window(cx: &mut TestAppContext, spaces: Vec<Space>) -> Opened {
    let out: Rc<RefCell<Option<Opened>>> = Rc::default();
    let kept = out.clone();
    with_workspace(cx, spaces, 0, move |ws, window, cx| {
        windows::register(ws.snapshot(cx), window, cx);
        *kept.borrow_mut() = Some((cx.entity(), window.window_handle()));
    });
    out.borrow_mut().take().unwrap()
}

/// Run `f` on `opened`'s workspace, in its window.
fn on<R: 'static>(
    cx: &mut TestAppContext,
    opened: &Opened,
    f: impl FnOnce(&mut Workspace, &mut gpui_kit::Window, &mut Context<Workspace>) -> R,
) -> R {
    let (workspace, handle) = opened.clone();
    cx.update(|cx| {
        handle
            .update(cx, |_, window, cx| {
                workspace.update(cx, |ws, cx| f(ws, window, cx))
            })
            .unwrap()
    })
}

fn roots(cx: &mut TestAppContext, opened: &Opened) -> Vec<PathBuf> {
    cx.read(|cx| {
        opened
            .0
            .read(cx)
            .spaces
            .iter()
            .map(|s| s.root.clone())
            .collect()
    })
}

/// Saves go to a file of the test's own.
fn write_to_scratch(cx: &mut TestAppContext) -> crate::TestDir {
    let dir = crate::TestDir::new();
    let file = dir.0.join("workspaces.json");
    cx.update(|cx| windows::write_to(file, cx));
    dir
}

/// A file with edits not saved.
fn unsaved_pane(cx: &mut Context<Workspace>) -> Pane {
    Pane {
        item: PaneItem {
            kind: PaneKind::File,
            view: cx.new(|_| Invisible).into(),
            focus: cx.focus_handle(),
            title: Rc::new(|_| "notes.md".into()),
            unsaved: Some(Rc::new(|_| true)),
        },
        session: None,
        cwd: std::env::temp_dir(),
        path: None,
        session_file: None,
        conversation: 0,
        title: "notes.md".into(),
        running: false,
        needs_you: false,
        todo: None,
        _subscriptions: Vec::new(),
    }
}

/// Opening a folder another window holds brings that window forward and
/// shows the folder's workspace there, with the tab asked for; nothing is
/// created here. A folder no window holds still opens here.
#[gpui::test]
fn opening_a_folder_another_window_holds_shows_it_there(cx: &mut TestAppContext) {
    let (a_root, b_root, new_root) = (
        Folder::new("owner-a"),
        Folder::new("owner-b"),
        Folder::new("owner-new"),
    );
    let a = window(
        cx,
        vec![
            Space::new("other".into(), std::env::temp_dir()),
            Space::new("A".into(), a_root.0.clone()),
        ],
    );
    let b = window(cx, vec![Space::new("B".into(), b_root.0.clone())]);
    let folder = a_root.0.clone();
    on(cx, &b, move |ws, window, cx| {
        let open =
            |this: &mut Workspace, window: &mut gpui_kit::Window, cx: &mut Context<Workspace>| {
                let root = this.root();
                this.open_tab(PaneKind::Terminal, root, None, None, window, cx);
            };
        ws.open_folder(folder, open, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        roots(cx, &b),
        std::slice::from_ref(&b_root.0),
        "no duplicate here"
    );
    cx.read(|cx| {
        let ws = a.0.read(cx);
        assert_eq!(ws.spaces[ws.current].root, a_root.0, "shown there");
        assert_eq!(ws.spaces[ws.current].tabs.len(), 1, "with its tab");
        assert!(b.0.read(cx).panes.is_empty());
    });
    // A folder no window holds opens here, as with one window.
    let folder = new_root.0.clone();
    on(cx, &b, move |ws, window, cx| {
        ws.open_folder(folder, |_, _, _| {}, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(roots(cx, &b), [b_root.0.clone(), new_root.0.clone()]);
    assert_eq!(roots(cx, &a).len(), 2);
}

/// Later launches and `gsd workspace` commands go to the window holding
/// their folder or workspace, else to the one in front; a workspace one
/// window just created is found at once, before any save.
#[gpui::test]
fn requests_go_to_the_window_holding_their_folder(cx: &mut TestAppContext) {
    let (a_root, b_root, c_root) = (
        Folder::new("route-a"),
        Folder::new("route-b"),
        Folder::new("route-c"),
    );
    let a = window(cx, vec![Space::new("A".into(), a_root.0.clone())]);
    let b = window(cx, vec![Space::new("B".into(), b_root.0.clone())]);
    let window_of = |target: Option<windows::Target>| target.map(|t| t.window);
    cx.update(|cx| {
        assert_eq!(
            window_of(windows::target_for_folder(Some(&a_root.0), cx)),
            Some(a.1)
        );
        assert_eq!(
            window_of(windows::target_for(
                &Command::Switch { name: "b".into() },
                cx
            )),
            Some(b.1)
        );
        let open = Command::OpenTab {
            kind: gentle_core::workspace_commands::TabKind::Terminal,
            root: a_root.0.clone(),
        };
        assert_eq!(window_of(windows::target_for(&open, cx)), Some(a.1));
    });
    // A workspace created in B just now is B's.
    let folder = c_root.0.clone();
    on(cx, &b, move |ws, window, cx| {
        ws.show_folder(folder, window, cx)
    });
    cx.update(|cx| {
        assert_eq!(
            window_of(windows::target_for_folder(Some(&c_root.0), cx)),
            Some(b.1)
        );
        // An unknown folder goes to the window in front.
        let front = windows::active(cx).map(|t| t.window);
        assert!(front.is_some());
        assert_eq!(
            window_of(windows::target_for_folder(Some(&std::env::temp_dir()), cx)),
            front
        );
    });
}

/// Whichever window saves, the file keeps every window's workspaces, each
/// window's group and the one it showed, and comes back as those windows.
#[gpui::test]
fn saving_one_window_keeps_every_window_s_workspaces(cx: &mut TestAppContext) {
    let dir = write_to_scratch(cx);
    let file = dir.0.join("workspaces.json");
    let a = window(cx, vec![space_with("A", &[]), space_with("A2", &[])]);
    let b = window(cx, vec![space_with("B", &[])]);
    on(cx, &a, |ws, window, cx| {
        ws.switch_workspace(1, window, cx);
        ws.save_now(cx);
    });
    let saved = workspaces::load_from(&file).unwrap();
    let names: Vec<_> = saved.workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["A", "A2", "B"]);
    assert_eq!(saved.current, 1, "the first window's shown one");
    // B saving keeps A's too.
    on(cx, &b, |ws, _, cx| ws.save_now(cx));
    let back = workspaces::load_from(&file).unwrap().into_windows();
    let groups: Vec<Vec<&str>> = back
        .iter()
        .map(|w| w.workspaces.iter().map(|s| s.name.as_str()).collect())
        .collect();
    assert_eq!(groups, [vec!["A", "A2"], vec!["B"]]);
    assert_eq!(back[0].current, 1);
}

/// One window saves as it always did: no `windows` in the file.
#[gpui::test]
fn one_window_saves_as_before(cx: &mut TestAppContext) {
    let dir = write_to_scratch(cx);
    let file = dir.0.join("workspaces.json");
    let a = window(cx, vec![space_with("A", &[]), space_with("A2", &[])]);
    on(cx, &a, |ws, _, cx| ws.save_now(cx));
    let text = std::fs::read_to_string(&file).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(value.get("windows").is_none(), "{value}");
    assert_eq!(value["workspaces"].as_array().unwrap().len(), 2);
}

/// A window that closes while another stays hands its workspaces over:
/// the file keeps them at once, and the window left shows them with the
/// tabs they had. An empty window that closes leaves nothing behind.
#[gpui::test]
fn a_closing_window_hands_its_workspaces_to_another(cx: &mut TestAppContext) {
    let dir = write_to_scratch(cx);
    let file = dir.0.join("workspaces.json");
    let a = window(cx, vec![space_with("A", &[1])]);
    let b = window(cx, vec![space_with("B", &[2, 3])]);
    let empty = window(cx, Vec::new());
    cx.update(|cx| {
        let gone = empty.0.read(cx).snapshot(cx);
        windows::release(empty.0.entity_id(), gone, cx);
        windows::closed(b.1.window_id(), cx);
        // Its workspace released after its window closed writes nothing:
        // the file would lose A's workspaces otherwise.
        let late = b.0.read(cx).snapshot(cx);
        windows::release(b.0.entity_id(), late, cx);
    });
    let names: Vec<String> = workspaces::load_from(&file)
        .unwrap()
        .workspaces
        .into_iter()
        .map(|w| w.name)
        .collect();
    assert_eq!(names, ["A", "B"], "in the file at once");
    cx.run_until_parked();
    cx.read(|cx| {
        let ws = a.0.read(cx);
        let names: Vec<&str> = ws.spaces.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
        assert_eq!(ws.spaces[1].tabs.len(), 2, "with its tabs");
        assert_eq!(ws.current, 0, "the window keeps what it showed");
        assert_eq!(windows::count(cx), 1);
    });
}

/// "Open in new window" takes the workspace out of this window, its tabs
/// with it, and opens a new window with exactly that workspace; the one
/// used before it shows here. A window given workspaces while empty shows
/// the first of them.
#[gpui::test]
fn open_in_new_window_moves_the_workspace(cx: &mut TestAppContext) {
    let asked: Rc<RefCell<Vec<SavedState>>> = Rc::default();
    let seen = asked.clone();
    cx.update(|cx| windows::set_opener(Rc::new(move |saved, _| seen.borrow_mut().push(saved)), cx));
    let a = window(cx, vec![space_with("A", &[1]), space_with("B", &[2, 3])]);
    on(cx, &a, |ws, window, cx| {
        ws.switch_workspace(1, window, cx);
        ws.confirm_open_in_new_window(1, window, cx);
    });
    cx.run_until_parked();
    let names: Vec<String> =
        cx.read(|cx| a.0.read(cx).spaces.iter().map(|s| s.name.clone()).collect());
    assert_eq!(names, ["A"]);
    let asked = asked.borrow();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].workspaces.len(), 1);
    assert_eq!(asked[0].workspaces[0].name, "B");
    assert_eq!(asked[0].workspaces[0].tabs.len(), 2);
    // The new window gets it: an empty window shows it.
    let fresh = window(cx, Vec::new());
    let moved = asked[0].workspaces.clone();
    on(cx, &fresh, move |ws, window, cx| {
        ws.adopt(moved, window, cx)
    });
    cx.read(|cx| {
        let ws = fresh.0.read(cx);
        assert_eq!(ws.spaces.len(), 1);
        assert_eq!(ws.spaces[ws.current].name, "B");
        assert_eq!(ws.spaces[0].tabs.len(), 2);
    });
}

/// Moving a workspace with unsaved edits asks first; nothing moves before
/// the answer.
#[gpui::test]
fn open_in_new_window_asks_when_work_would_stop(cx: &mut TestAppContext) {
    let asked: Rc<RefCell<usize>> = Rc::default();
    let seen = asked.clone();
    cx.update(|cx| windows::set_opener(Rc::new(move |_, _| *seen.borrow_mut() += 1), cx));
    let a = window(cx, vec![space_with("A", &[]), space_with("B", &[])]);
    on(cx, &a, |ws, window, cx| {
        ws.open_tab(
            PaneKind::Terminal,
            std::env::temp_dir(),
            None,
            None,
            window,
            cx,
        );
        let pane = ws.focused_pane().unwrap();
        let dirty = unsaved_pane(cx);
        ws.panes.insert(pane, dirty);
        ws.confirm_open_in_new_window(0, window, cx);
        assert!(window.has_active_dialog(cx));
    });
    cx.run_until_parked();
    assert_eq!(*asked.borrow(), 0);
    assert_eq!(roots(cx, &a).len(), 2);
}

/// Quitting counts every window's work: an unsaved file in another window
/// makes ⌘Q ask here. Closing this idle window while that one stays asks
/// nothing (its work isn't touched); with the work here, it asks.
#[gpui::test]
fn quitting_counts_every_window_s_work(cx: &mut TestAppContext) {
    let a = window(cx, vec![space_with("A", &[])]);
    let b = window(cx, vec![space_with("B", &[])]);
    on(cx, &b, |ws, _, cx| {
        let dirty = unsaved_pane(cx);
        ws.panes.insert(1, dirty);
    });
    on(cx, &a, |ws, window, cx| {
        assert!(ws.may_close(window, cx), "B's work stays where it is");
        assert!(!window.has_active_dialog(cx));
        ws.request_quit(window, cx);
        assert!(window.has_active_dialog(cx), "B's unsaved file asks");
    });
    on(cx, &b, |ws, window, cx| {
        assert!(!ws.may_close(window, cx));
        assert!(window.has_active_dialog(cx));
    });
}

/// New window opens with no workspace and the settings every window
/// shares, as the window that changed them last has them.
#[gpui::test]
fn a_new_window_starts_empty_with_the_shared_settings(cx: &mut TestAppContext) {
    let _dir = write_to_scratch(cx);
    let asked: Rc<RefCell<Vec<SavedState>>> = Rc::default();
    let seen = asked.clone();
    cx.update(|cx| windows::set_opener(Rc::new(move |saved, _| seen.borrow_mut().push(saved)), cx));
    let a = window(cx, vec![space_with("A", &[])]);
    on(cx, &a, |ws, _, cx| {
        ws.tabs_sidebar_width = 345.;
        ws.save_now(cx);
    });
    cx.update(windows::open_empty);
    let asked = asked.borrow();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].workspaces.is_empty());
    assert_eq!(asked[0].tabs_sidebar_width, 345.);
}

/// The recent folders are the app's: a folder one window opens is recent
/// in every window, most recent first.
#[gpui::test]
fn recent_folders_are_shared_by_every_window(cx: &mut TestAppContext) {
    let (x, y) = (Folder::new("recent-x"), Folder::new("recent-y"));
    let a = window(
        cx,
        vec![
            Space::new("X".into(), x.0.clone()),
            Space::new("Y".into(), y.0.clone()),
        ],
    );
    let b = window(cx, vec![space_with("B", &[])]);
    on(cx, &a, |ws, window, cx| ws.switch_workspace(1, window, cx));
    let seen = on(cx, &b, |ws, _, cx| ws.recent_folders(cx));
    assert_eq!(seen, std::slice::from_ref(&y.0));
    on(cx, &b, |ws, window, cx| ws.switch_workspace(0, window, cx));
    let seen = on(cx, &a, |ws, _, cx| ws.recent_folders(cx));
    assert_eq!(
        seen,
        [workspaces::root_key(std::env::temp_dir()), y.0.clone()]
    );
}

/// GPUI hands every window's keys to every interceptor: the leader pressed
/// in one window starts that window's guide only, and its choice resolves
/// there; the other window's state doesn't change.
#[gpui::test]
fn a_leader_pressed_in_one_window_is_that_window_s(cx: &mut TestAppContext) {
    let a = window(cx, vec![space_with("A", &[])]);
    let b = window(cx, vec![space_with("B", &[])]);
    for opened in [&a, &b] {
        on(cx, opened, |_, window, cx| {
            let own = window.window_handle();
            super::leader::watch_leader_keys(cx.weak_entity(), own, cx).detach();
        });
    }
    cx.update(|cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "ctrl-space w",
            super::BrowseTabs,
            None,
        )])
    });
    let b_focus = cx.read(|cx| b.0.read(cx).pane_mode_focus.clone());
    cx.simulate_keystrokes(a.1, "ctrl-space");
    cx.read(|cx| {
        assert!(a.0.read(cx).leader.is_some(), "A's guide starts");
        assert!(b.0.read(cx).leader.is_none(), "B's doesn't");
    });
    on(cx, &a, |ws, window, _| {
        assert!(ws.pane_mode_focus.is_focused(window), "focus parks on A's");
        assert!(!b_focus.is_focused(window));
    });
    cx.simulate_keystrokes(a.1, "w");
    cx.read(|cx| {
        assert!(a.0.read(cx).leader.is_none(), "A's choice resolved");
        assert!(b.0.read(cx).leader.is_none());
    });
}
