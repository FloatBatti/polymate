//! Artifacts tabs: real panes of the app's factories over a data folder of
//! the test's own.

use std::path::{Path, PathBuf};

use gentle_core::genui::artifact::Data;
use gpui_kit::{
    App, Context, Entity, EntityId, Modifiers, TestAppContext, VisualTestContext, Window,
};
use serde_json::json;

// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use super::view::tests::workspace_window;
use super::{
    Category, PaneId, PaneKind, PaneTree, ReopenClosed, SavedPane, SavedTab, SplitAxis, Tab,
    TabLayout, TabState, Workspace, isolate_test_homes, sidebars,
};
use crate::features::genui::artifacts;
use crate::features::genui::store::StoreDir;

struct DataDir(PathBuf);

impl Drop for DataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start(name: &str, cx: &mut TestAppContext) -> (DataDir, Entity<Workspace>, VisualTestContext) {
    let data = std::env::temp_dir().join(format!(
        "polymate-artifacts-tab-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let (workspace, mut cx) = workspace_window(cx);
    cx.update(|_, cx| {
        cx.set_reduce_motion(true);
        cx.set_global(StoreDir(data.clone()));
        crate::app::integration::register(cx);
    });
    (DataDir(data), workspace, cx)
}

/// Keep a page named `name`; its id.
fn keep(data: &Path, name: &str) -> String {
    let spec = json!({"html": format!("<p>{name}</p>")});
    artifacts::save(data, name, &spec, &Data::default(), false)
        .unwrap()
        .unwrap()
        .meta
        .id
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    cx.run_until_parked();
}

fn act<R>(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
) -> R {
    let result = cx.update(|window, cx| workspace.update(cx, |ws, cx| f(ws, window, cx)));
    settle(cx);
    result
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
}

/// The web view of pane `id`'s page, whether it is hidden, and its loads.
fn page(ws: &Workspace, id: PaneId, cx: &App) -> (EntityId, bool, u64) {
    let view = ws.artifacts_view(id).expect("an Artifacts pane");
    view.read(cx).page_state(cx).expect("a page open")
}

fn title(workspace: &Entity<Workspace>, id: PaneId, cx: &VisualTestContext) -> String {
    workspace.read_with(cx, |ws, _| ws.panes[&id].title.to_string())
}

/// The page hides under a menu, a screen, another pane's zoom and another
/// tab, and comes back as it was: the same web view, not loaded again.
#[gpui::test]
fn an_artifacts_page_hides_when_something_is_over_it(cx: &mut TestAppContext) {
    let (data, workspace, mut cx) = start("covered", cx);
    let cx = &mut cx;
    let (one, two) = (keep(&data.0, "One"), keep(&data.0, "Two"));
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifact(&one, window, cx)
    });
    let first = workspace.read_with(cx, |ws, _| ws.focused_pane().unwrap());
    let state = |id, cx: &VisualTestContext| workspace.read_with(cx, |ws, cx| page(ws, id, cx));
    let (view, covered, loads) = state(first, cx);
    assert!(!covered, "shown");

    // The title bar's + menu.
    cx.update(|window, cx| crate::features::browser::popover_open("new-tab", true, window, cx));
    settle(cx);
    assert_eq!(state(first, cx), (view, true, loads), "under a menu");
    cx.update(|window, cx| crate::features::browser::popover_open("new-tab", false, window, cx));
    settle(cx);
    assert_eq!(state(first, cx), (view, false, loads));

    // A composer's popover, which may reach past its own pane.
    cx.update(|window, cx| crate::features::genui::test_popover(true, window, cx));
    settle(cx);
    assert_eq!(state(first, cx), (view, true, loads), "under a popover");
    cx.update(|window, cx| crate::features::genui::test_popover(false, window, cx));
    settle(cx);
    assert_eq!(state(first, cx), (view, false, loads));

    // A screen.
    act(&workspace, cx, |ws, window, cx| {
        ws.open_palette(Category::Commands, window, cx)
    });
    assert_eq!(state(first, cx), (view, true, loads), "under a screen");
    act(&workspace, cx, |ws, window, cx| {
        ws.close_overlay(window, cx)
    });
    assert_eq!(state(first, cx), (view, false, loads));

    // Another artifact beside it, zoomed and back.
    act(&workspace, cx, |ws, window, cx| {
        ws.split(SplitAxis::Horizontal, None, false, window, cx)
    });
    let second = workspace.read_with(cx, |ws, _| ws.focused_pane().unwrap());
    assert_ne!(first, second);
    act(&workspace, cx, |ws, _, cx| {
        let view = ws.artifacts_view(second).expect("the same kind beside");
        view.update(cx, |view, cx| view.open_artifact(&two, None, cx));
    });
    assert_eq!(state(first, cx), (view, false, loads));
    let (other, covered, other_loads) = state(second, cx);
    assert!(!covered, "both side by side");
    act(&workspace, cx, |ws, window, cx| {
        ws.toggle_pane_zoom(window, cx)
    });
    assert_eq!(state(first, cx), (view, true, loads), "another is zoomed");
    assert_eq!(state(second, cx), (other, false, other_loads));
    act(&workspace, cx, |ws, window, cx| {
        ws.toggle_pane_zoom(window, cx)
    });
    assert_eq!(state(first, cx), (view, false, loads));

    // Another tab, where a page opened while hidden starts hidden.
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifacts(window, cx)
    });
    assert_eq!(state(first, cx), (view, true, loads), "tab hidden");
    assert_eq!(state(second, cx), (other, true, other_loads));
    act(&workspace, cx, |ws, _, cx| {
        let view = ws.artifacts_view(second).unwrap();
        view.update(cx, |view, cx| view.open_artifact(&one, None, cx));
    });
    assert!(state(second, cx).1, "opened in a hidden tab");
    act(&workspace, cx, |ws, window, cx| ws.activate(0, window, cx));
    assert_eq!(state(first, cx), (view, false, loads));
    assert!(!state(second, cx).1);
}

/// The tab is called after the artifact it shows, "Artifacts" on the list,
/// and follows a rename made in another tab.
#[gpui::test]
fn the_tab_is_called_after_the_open_artifact(cx: &mut TestAppContext) {
    let (data, workspace, mut cx) = start("title", cx);
    let cx = &mut cx;
    let id = keep(&data.0, "Budget");
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifacts(window, cx)
    });
    let pane = workspace.read_with(cx, |ws, _| ws.focused_pane().unwrap());
    assert_eq!(title(&workspace, pane, cx), "Artifacts");
    assert!(cx.debug_bounds("artifacts-folder").is_some(), "its folder");
    assert!(cx.debug_bounds("artifacts-open-folder").is_some());

    click(cx, "artifacts-row-0");
    assert!(cx.debug_bounds("artifacts-page").is_some());
    assert_eq!(title(&workspace, pane, cx), "Budget");

    artifacts::rename(&data.0, &id, "Home budget").unwrap();
    cx.update(|_, cx| artifacts::changed(cx));
    settle(cx);
    assert_eq!(title(&workspace, pane, cx), "Home budget");

    click(cx, "artifacts-back");
    assert!(cx.debug_bounds("artifacts-list").is_some());
    assert_eq!(title(&workspace, pane, cx), "Artifacts");
    // One an agent keeps while the list is on screen shows up in it.
    assert!(cx.debug_bounds("artifacts-row-1").is_none());
    keep(&data.0, "Tracker");
    cx.update(|_, cx| artifacts::changed(cx));
    settle(cx);
    assert!(cx.debug_bounds("artifacts-row-1").is_some());
}

/// A tab is saved with the artifact it shows and opens it again; one deleted
/// since opens the list, as does a tab saved on the list.
#[gpui::test]
fn a_saved_tab_opens_its_artifact_again(cx: &mut TestAppContext) {
    let (data, workspace, mut cx) = start("restore", cx);
    let cx = &mut cx;
    let id = keep(&data.0, "Budget");
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifacts(window, cx)
    });
    let pane = workspace.read_with(cx, |ws, _| ws.focused_pane().unwrap());
    let save = |pane, cx: &VisualTestContext| {
        workspace.read_with(cx, |ws, cx| ws.saved_pane(pane, cx).unwrap())
    };
    let on_list = save(pane, cx);
    assert_eq!(on_list.kind, PaneKind::Artifacts);
    assert_eq!((&on_list.path, &on_list.title), (&None, &None));
    let name = |saved: &SavedPane, cx: &mut VisualTestContext| {
        cx.update(|_, cx| sidebars::saved_title(saved, cx).to_string())
    };
    assert_eq!(name(&on_list, cx), "Artifacts");

    act(&workspace, cx, |ws, _, cx| {
        let view = ws.artifacts_view(pane).unwrap();
        view.update(cx, |view, cx| view.open_artifact(&id, None, cx));
    });
    let saved = save(pane, cx);
    assert_eq!(saved.path, Some(data.0.join("artifacts").join(&id)));
    assert_eq!(name(&saved, cx), "Budget");
    // Through the file, as the next start reads it.
    let json = serde_json::to_value(&saved).unwrap();
    assert_eq!(json["kind"], "artifacts");
    let saved: SavedPane = serde_json::from_value(json).unwrap();

    // Named and saved as itself before its page is read.
    let restore = |saved: &SavedPane, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws
                    .restore_pane_in_space(0, saved, window, cx)
                    .expect("restored");
                assert_eq!(ws.saved_pane(pane, cx).as_ref(), Some(saved));
                ws.push_pane_tab(pane, window, cx);
                pane
            })
        })
    };
    let back = restore(&saved, cx);
    assert_eq!(title(&workspace, back, cx), "Budget");
    settle(cx);
    let (_, covered, _) = workspace.read_with(cx, |ws, cx| page(ws, back, cx));
    assert!(!covered);

    let listed = restore(&on_list, cx);
    settle(cx);
    assert_eq!(title(&workspace, listed, cx), "Artifacts");

    artifacts::delete(&data.0, &id).unwrap();
    let gone = restore(&saved, cx);
    settle(cx);
    assert!(cx.debug_bounds("artifacts-list").is_some());
    assert_eq!(title(&workspace, gone, cx), "Artifacts");
    assert_eq!(save(gone, cx).path, None, "not asked for again");
}

/// Closed with ⌘W and reopened, the tab shows its artifact again.
#[gpui::test]
fn a_closed_tab_comes_back_on_its_artifact(cx: &mut TestAppContext) {
    let (data, workspace, mut cx) = start("reopen", cx);
    let cx = &mut cx;
    let id = keep(&data.0, "Budget");
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifacts(window, cx)
    });
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifact(&id, window, cx)
    });
    let pane = workspace.read_with(cx, |ws, _| ws.focused_pane().unwrap());
    act(&workspace, cx, |ws, window, cx| {
        ws.close_pane_now(pane, window, cx)
    });
    assert!(workspace.read_with(cx, |ws, _| !ws.panes.contains_key(&pane)));
    act(&workspace, cx, |ws, window, cx| {
        ws.on_reopen_closed(&ReopenClosed, window, cx)
    });
    let back = workspace.read_with(cx, |ws, _| ws.focused_pane().unwrap());
    assert_eq!(title(&workspace, back, cx), "Budget");
    workspace.read_with(cx, |ws, cx| page(ws, back, cx));
}

/// The ways in: the palette, the title bar's + menu and the workspace's
/// menus each open a tab of their own on the list.
#[gpui::test]
fn every_entry_opens_an_artifacts_tab(cx: &mut TestAppContext) {
    let (_data, workspace, mut cx) = start("entries", cx);
    let cx = &mut cx;
    let tabs = |cx: &VisualTestContext| {
        workspace.read_with(cx, |ws, _| {
            let space = ws.space().unwrap();
            let kinds = space.tabs.iter().filter_map(|tab| tab.focused());
            assert!(
                kinds
                    .into_iter()
                    .all(|id| ws.panes[&id].item.kind == PaneKind::Artifacts)
            );
            space.tabs.len()
        })
    };
    act(&workspace, cx, |ws, window, cx| {
        ws.run_palette_action(
            crate::features::palette::PaletteAction::Artifacts,
            window,
            cx,
        )
    });
    assert_eq!(tabs(cx), 1, "palette");

    act(&workspace, cx, |ws, _, cx| {
        ws.set_tab_layout(TabLayout::Vertical, cx);
        ws.set_tab_layout(TabLayout::Horizontal, cx)
    });
    click(cx, "new-tab");
    click(cx, "Artifacts tab");
    assert_eq!(tabs(cx), 2, "title bar's +");

    // The workspace's own menus: counted from the end, where Gentle Tower
    // (and, in the second, New workspace, Open in new window and Delete)
    // comes after it.
    let at = gpui_kit::point(gpui_kit::px(200.), gpui_kit::px(200.));
    act(&workspace, cx, |ws, window, cx| {
        ws.open_workspace_add_menu(0, at, window, cx)
    });
    cx.simulate_keystrokes("up up enter");
    settle(cx);
    assert_eq!(tabs(cx), 3, "workspace row's +");
    act(&workspace, cx, |ws, window, cx| {
        ws.open_workspace_menu(0, super::menu::WorkspaceMenuSource::Chip, at, window, cx)
    });
    cx.simulate_keystrokes("up up up up up enter");
    settle(cx);
    assert_eq!(tabs(cx), 4, "workspace's right-click menu");
}

/// A panel's "Artifact · name" badge opens that artifact in a tab, once.
#[gpui::test]
fn the_badge_opens_its_artifact_in_one_tab(cx: &mut TestAppContext) {
    let (data, workspace, mut cx) = start("badge", cx);
    let cx = &mut cx;
    let (one, two) = (keep(&data.0, "One"), keep(&data.0, "Two"));
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifact(&one, window, cx)
    });
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifact(&two, window, cx)
    });
    let (count, shown) = workspace.read_with(cx, |ws, _| {
        (ws.space().unwrap().tabs.len(), ws.focused_pane().unwrap())
    });
    assert_eq!((count, title(&workspace, shown, cx)), (2, "Two".into()));
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifact(&one, window, cx)
    });
    let (count, shown) = workspace.read_with(cx, |ws, _| {
        (ws.space().unwrap().tabs.len(), ws.focused_pane().unwrap())
    });
    assert_eq!((count, title(&workspace, shown, cx)), (2, "One".into()));
}

/// After a restart the badge shows the restored tab on that artifact, not
/// built yet, with its pane focused: in the shown workspace or another one.
#[gpui::test]
fn the_badge_finds_a_restored_tab_not_shown_yet(cx: &mut TestAppContext) {
    let (data, workspace, mut cx) = start("badge-restored", cx);
    let cx = &mut cx;
    let saved = |name: &str| SavedPane {
        kind: PaneKind::Artifacts,
        cwd: std::env::temp_dir(),
        path: Some(artifacts::root(&data.0).join(keep(&data.0, name))),
        session: None,
        title: Some(name.into()),
        engine: None,
        claude_transcript: None,
        served: None,
        hand_off_child: false,
        hand_off_tool: false,
        claude_fork: None,
    };
    let id = |pane: &SavedPane| {
        let folder = pane.path.as_ref().unwrap().file_name().unwrap();
        folder.to_str().unwrap().to_string()
    };
    for space in [0, 1] {
        let (left, right) = (
            saved(&format!("Left {space}")),
            saved(&format!("Right {space}")),
        );
        let wanted = id(&right);
        act(&workspace, cx, |ws, window, cx| {
            if space == 0 {
                ws.open_artifacts(window, cx);
            }
            let tab = Tab {
                id: ws.alloc_id(),
                pinned: false,
                parent: None,
                state: TabState::Unbuilt(Box::new(SavedTab {
                    layout: PaneTree::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.5,
                        first: Box::new(PaneTree::Leaf(left)),
                        second: Box::new(PaneTree::Leaf(right)),
                    },
                    pinned: false,
                    focused: 0,
                    stamps: Default::default(),
                    parent: None,
                    fork: false,
                    homes: Vec::new(),
                })),
            };
            ws.spaces[space].tabs.push(tab);
        });
        let tabs = |cx: &VisualTestContext| {
            workspace.read_with(cx, |ws, _| {
                ws.spaces.iter().map(|s| s.tabs.len()).collect::<Vec<_>>()
            })
        };
        let before = tabs(cx);
        for _ in 0..2 {
            act(&workspace, cx, |ws, window, cx| {
                ws.open_artifact(&wanted, window, cx)
            });
            assert_eq!(tabs(cx), before, "no second tab");
            let (current, shown) =
                workspace.read_with(cx, |ws, _| (ws.current, ws.focused_pane().unwrap()));
            assert_eq!(current, space);
            assert_eq!(title(&workspace, shown, cx), format!("Right {space}"));
        }
    }
}

/// "Send to agent" opens an agent tab in the workspace's folder.
#[gpui::test]
fn sending_an_artifact_opens_an_agent_tab(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::workspace::artifacts_tests::sending_an_artifact_opens_an_agent_tab",
    ) {
        return;
    }
    let (data, workspace, mut cx) = start("send", cx);
    let cx = &mut cx;
    cx.update(|_, cx| {
        cx.set_global(crate::features::session::InertTestBackend(
            Default::default(),
        ))
    });
    let id = keep(&data.0, "Budget");
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifact(&id, window, cx)
    });
    click(cx, "artifacts-open-send");
    workspace.read_with(cx, |ws, cx| {
        assert_eq!(ws.space().unwrap().tabs.len(), 2);
        let session = ws.active_session().expect("an agent tab");
        assert_eq!(session.read(cx).cwd(), &ws.root());
    });
}

/// Side by side, a narrow pane keeps every button of the header inside it.
#[gpui::test]
fn a_narrow_pane_keeps_the_header_inside(cx: &mut TestAppContext) {
    let (data, workspace, mut cx) = start("narrow", cx);
    let cx = &mut cx;
    let id = keep(&data.0, "A long name for a page that tracks every expense");
    act(&workspace, cx, |ws, window, cx| {
        ws.open_artifact(&id, window, cx)
    });
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(420.), gpui_kit::px(700.)));
    settle(cx);
    let pane = cx.debug_bounds("artifacts-page").unwrap();
    for button in ["artifacts-back", "artifacts-open-send"] {
        let at = cx.debug_bounds(button).unwrap();
        assert!(
            at.left() >= pane.left() && at.right() <= pane.right(),
            "{button} at {at:?}, outside {pane:?}"
        );
    }
}
