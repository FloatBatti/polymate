//! A surface's menu over an html page: the page (a native view, drawn above
//! everything else) hides while it is open, and only then.

use gentle_core::genui::Snapshot;
// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gpui_kit::{
    Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, px,
};
use serde_json::{Value, json};

use super::super::{DiagramEvent, HtmlView, Surface};
use super::Seen;
use crate::features::browser::popovers_open;

/// What the workspace does around a surface: the page hides while a menu is
/// open over the window.
struct Host {
    surface: Option<Surface>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let covered = popovers_open(cx);
        if let Some(surface) = &self.surface {
            surface.set_obscured(covered, cx);
        }
        div().size_full().p_4().children(
            self.surface
                .as_ref()
                .map(|surface| div().w(px(900.)).h(px(460.)).child(surface.view())),
        )
    }
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    kind: &str,
    spec: Value,
) -> (Entity<Host>, Surface, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let snapshot = Snapshot {
        id: format!("ui-{kind}"),
        version: 1,
        kind: kind.into(),
        title: "Page".into(),
        spec,
        closed: false,
    };
    let (host, cx) = cx.add_window_view(|_, cx| {
        let surface = Surface::new(&snapshot, false, cx);
        surface.set_expanded(true, cx);
        Host {
            surface: Some(surface),
        }
    });
    cx.run_until_parked();
    let surface = cx.update(|_, cx| host.read(cx).surface.clone().unwrap());
    (host, surface, cx)
}

fn html(surface: &Surface) -> &Entity<HtmlView> {
    match surface {
        Surface::Html(view) => view,
        _ => panic!("not an html page"),
    }
}

/// Clicks what is drawn as `selector`, and lets the menu open or close.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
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

fn is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| popovers_open(cx))
}

/// The Export menu hides the page it opens over; closed, the same page (not
/// one loaded again) is back.
#[gpui::test]
fn the_export_menu_hides_the_page_and_brings_it_back(cx: &mut TestAppContext) {
    let (_, surface, cx) = open(cx, "html", json!({"html": "<p>hi</p>"}));
    let page = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| html(&surface).read(cx).page_state(cx).unwrap())
    };
    let (shown, covered, loads) = page(cx);
    assert!(!covered);
    click(cx, "genui-export");
    assert!(is_open(cx));
    assert_eq!(page(cx), (shown, true, loads));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!is_open(cx));
    assert_eq!(page(cx), (shown, false, loads));

    // A click outside closes it as well.
    click(cx, "genui-export");
    assert!(is_open(cx));
    cx.simulate_click(gpui_kit::point(px(700.), px(440.)), Modifiers::none());
    settle(cx);
    assert!(!is_open(cx));
    assert_eq!(page(cx), (shown, false, loads));
}

/// The surface goes away, or collapses, with its menu open: pages don't stay
/// hidden behind a menu that is no longer there.
#[gpui::test]
fn a_menu_dropped_while_open_does_not_stay_registered(cx: &mut TestAppContext) {
    let (host, surface, cx) = open(cx, "html", json!({"html": "<p>hi</p>"}));
    click(cx, "genui-export");
    assert!(is_open(cx));
    cx.update(|_, cx| surface.set_expanded(false, cx));
    settle(cx);
    assert!(!is_open(cx), "collapsed");

    cx.update(|_, cx| surface.set_expanded(true, cx));
    settle(cx);
    click(cx, "genui-export");
    assert!(is_open(cx));
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.surface = None;
            cx.notify();
        })
    });
    drop(surface);
    settle(cx);
    assert!(!is_open(cx), "dropped");
}

/// The header's "Artifact · name" badge asks for that artifact in a tab.
#[gpui::test]
fn the_artifact_badge_asks_for_its_tab(cx: &mut TestAppContext) {
    let data = std::env::temp_dir().join(format!("genui-badge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let dir = data.clone();
    cx.update(|cx| cx.set_global(super::super::store::StoreDir(dir)));
    let (_, surface, cx) = open(
        cx,
        "html",
        json!({"html": "<p>hi</p>", "artifact": "Budget"}),
    );
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = asked.clone();
    cx.update(|_, cx| {
        cx.subscribe(html(&surface), move |_, event: &DiagramEvent, _| {
            log.borrow_mut().push(Seen::from(event))
        })
        .detach()
    });
    settle(cx);
    click(cx, "genui-html-artifact");
    let id = super::super::artifacts::find(&data, "Budget").unwrap().id;
    assert_eq!(*asked.borrow(), [Seen::OpenArtifact(id)]);
    let _ = std::fs::remove_dir_all(data);
}

/// A diagram beside a page: its details' menus and a code link's menu count
/// too.
#[gpui::test]
fn the_other_surfaces_menus_are_registered(cx: &mut TestAppContext) {
    let (_, surface, cx) = open(
        cx,
        "checklist",
        json!({"items": [{"id": "a", "label": "Wire it", "ref": "src/a.rs"}]}),
    );
    let at = cx.debug_bounds("genui-item-ref-a").unwrap().center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    settle(cx);
    assert!(is_open(cx), "code link");
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!is_open(cx), "code link, closed");
    drop(surface);
}

#[gpui::test]
fn a_diagrams_details_menus_are_registered(cx: &mut TestAppContext) {
    let (_, surface, cx) = open(
        cx,
        "diagram",
        json!({"nodes": [{"id": "api", "label": "API"}], "edges": []}),
    );
    let Surface::Diagram(view) = &surface else {
        panic!("not a diagram")
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.selection = Some(super::super::diagram::Selection::Node("api".into()));
            cx.notify();
        })
    });
    settle(cx);
    click(cx, "genui-field-kind");
    assert!(is_open(cx));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!is_open(cx));
}
