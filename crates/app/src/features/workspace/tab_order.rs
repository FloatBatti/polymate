//! The order of the tabs inside each workspace ([`TabOrder`], `tabOrder` in
//! the app's `settings.json`): pinned tabs first, then the rest by their last
//! activity (a message sent, a reply finished) or by when they were opened,
//! newest first. Only what is drawn follows it: the saved tab list, the
//! active index and drag targets keep the tabs' own positions.
//!
//! A tab forked from another ([`Tab::parent`]) is drawn right under it, one
//! step further in, with the whole family at its first tab's place. A tab
//! that closes passes its children to its own parent.

use std::collections::HashSet;

use gentle_core::workspaces::{
    TabOrder, TabRow, TabStamps, next_stamp, surviving_parent, tab_tree_order,
};

use super::*;
use crate::shared::themes;

/// The order in force.
pub(super) struct Choice(pub(super) TabOrder);

impl Global for Choice {}

/// Read the saved order.
pub fn init(cx: &mut App) {
    let saved = themes::store_path()
        .and_then(|path| themes::read_key(&path, TabOrder::SETTINGS_KEY))
        .map(|value| TabOrder::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(saved));
}

pub fn choice(cx: &App) -> TabOrder {
    cx.try_global::<Choice>()
        .map_or_else(TabOrder::default, |choice| choice.0)
}

/// Choose and save, written at once like the other choices.
pub fn set_choice(choice: TabOrder, cx: &mut App) {
    cx.set_global(Choice(choice));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(&path, TabOrder::SETTINGS_KEY, choice.to_json()) {
        eprintln!("polymate: could not save the tab order: {err}");
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Workspace {
    /// Tab `id`'s stamps; unset for a tab saved before they existed.
    pub(super) fn tab_stamps(&self, id: usize) -> TabStamps {
        self.tab_stamps.get(&id).copied().unwrap_or_default()
    }

    /// Restored tab `id` keeps the stamps it was saved with.
    pub(super) fn restore_tab_stamps(&mut self, id: usize, stamps: TabStamps) {
        self.last_stamp = self.last_stamp.max(stamps.opened).max(stamps.active);
        self.tab_stamps.insert(id, stamps);
    }

    fn next_stamp(&mut self) -> u64 {
        self.last_stamp = next_stamp(self.last_stamp, now_ms());
        self.last_stamp
    }

    /// Every tab without stamps was just opened: stamp it now, in list
    /// order; closed tabs are forgotten, with the folder of another machine
    /// picked for them. Runs before drawing, so a tab is stamped wherever it
    /// was created.
    pub(super) fn sync_tab_stamps(&mut self) {
        let ids: HashSet<usize> = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter().map(|tab| tab.id))
            .collect();
        self.tab_stamps.retain(|id, _| ids.contains(id));
        self.tab_remote_roots.retain(|id, _| ids.contains(id));
        let new: Vec<usize> = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter().map(|tab| tab.id))
            .filter(|id| !self.tab_stamps.contains_key(id))
            .collect();
        for id in new {
            let opened = self.next_stamp();
            self.tab_stamps.insert(id, TabStamps { opened, active: 0 });
        }
        let panes = &self.panes;
        self.pane_homes.retain(|pane, _| panes.contains_key(pane));
        self.relink_tab_parents();
        let alive: HashSet<usize> = self
            .tab_lineage
            .keys()
            .copied()
            .chain(self.pane_homes.values().copied())
            .collect();
        self.fork_tabs.retain(|id| alive.contains(id));
    }

    /// The tabs merged into a split of `space` that its panes came from
    /// ([`Workspace::pane_homes`], or as restored for a tab not built yet),
    /// with the tab holding each now.
    pub(super) fn merged_homes(&self, space: &Space) -> HashMap<usize, usize> {
        let mut homes = HashMap::new();
        for tab in &space.tabs {
            let held: Vec<usize> = match tab.state.unbuilt() {
                Some(saved) => saved.homes.iter().filter_map(|home| home.id).collect(),
                None => tab
                    .leaves()
                    .iter()
                    .filter_map(|pane| self.pane_homes.get(pane).copied())
                    .collect(),
            };
            for home in held {
                if !space.tabs.iter().any(|tab| tab.id == home) {
                    homes.entry(home).or_insert(tab.id);
                }
            }
        }
        homes
    }

    /// The tab `parent` stands for in `space`: itself while open there or
    /// merged into one of its splits, else its closest ancestor that is.
    pub(super) fn present_parent(&self, space: &Space, parent: Option<usize>) -> Option<usize> {
        let homes = self.merged_homes(space);
        let present = |id| space.tabs.iter().any(|tab| tab.id == id) || homes.contains_key(&id);
        surviving_parent(parent, present, &self.tab_lineage)
    }

    /// A restored split tab just built: its panes get back the tabs they
    /// were saved with ([`SavedTab::homes`]); `built` holds the pane made
    /// for each saved leaf, if any.
    pub(super) fn adopt_saved_homes(&mut self, saved: &SavedTab, built: &[Option<PaneId>]) {
        for home in &saved.homes {
            if let (Some(id), Some(pane)) = (home.id, built.get(home.leaf).copied().flatten()) {
                self.pane_homes.entry(pane).or_insert(id);
            }
        }
    }

    /// Tabs whose parent closed (or left for another workspace) go to the
    /// closest of its ancestors still in their workspace, else become
    /// roots; then every tab's parent is remembered for the next time. A
    /// parent merged into a split there still counts, so its forks keep it.
    pub(super) fn relink_tab_parents(&mut self) {
        let homes: Vec<HashMap<usize, usize>> = self
            .spaces
            .iter()
            .map(|space| self.merged_homes(space))
            .collect();
        let lineage = &self.tab_lineage;
        for (space, homes) in self.spaces.iter_mut().zip(&homes) {
            let ids: HashSet<usize> = space.tabs.iter().map(|tab| tab.id).collect();
            for tab in &mut space.tabs {
                tab.parent = surviving_parent(
                    tab.parent,
                    |id| ids.contains(&id) || homes.contains_key(&id),
                    lineage,
                );
            }
        }
        let mut next: HashMap<usize, Option<usize>> = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter().map(|tab| (tab.id, tab.parent)))
            .collect();
        for home in homes.iter().flat_map(|homes| homes.keys()) {
            if let Some(&parent) = self.tab_lineage.get(home) {
                next.entry(*home).or_insert(parent);
            }
        }
        self.tab_lineage = next;
    }

    /// The parent tab `tab` of `space` has now: its own while it is open in
    /// the same workspace, else its closest ancestor that is. A parent
    /// merged into a split is drawn as the tab holding that split, unless
    /// that is `tab` itself, which then goes under that parent's parent.
    pub(super) fn live_parent(&self, space: &Space, tab: &Tab) -> Option<usize> {
        let homes = self.merged_homes(space);
        let present = |id| space.tabs.iter().any(|tab| tab.id == id) || homes.contains_key(&id);
        let mut parent = surviving_parent(tab.parent, present, &self.tab_lineage);
        for _ in 0..space.tabs.len() + homes.len() {
            let at = parent?;
            match homes.get(&at) {
                None => return Some(at),
                Some(&holder) if holder != tab.id => return Some(holder),
                Some(_) => {
                    let above = self.tab_lineage.get(&at).copied().flatten();
                    parent = surviving_parent(above, present, &self.tab_lineage);
                }
            }
        }
        None
    }

    /// The tab pane `pane` was the tab of before it joined a split, when
    /// that tab is not open again: its id and the parent it had. Forgotten
    /// once taken, as the pane leaves the split.
    pub(super) fn take_pane_home(&mut self, pane: PaneId) -> Option<(usize, Option<usize>)> {
        let home = self.pane_homes.remove(&pane)?;
        let open = self
            .spaces
            .iter()
            .any(|space| space.tabs.iter().any(|tab| tab.id == home));
        (!open).then(|| (home, self.tab_lineage.get(&home).copied().flatten()))
    }

    /// Pane `pane` sent a message or finished a reply: its tab, in whatever
    /// workspace, moves to the front of the unpinned tabs. Nothing else
    /// changes: the shown workspace and tab, focus and folds stay.
    pub(super) fn record_tab_activity(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(id) = self
            .spaces
            .iter()
            .flat_map(|space| space.tabs.iter())
            .find(|tab| tab.state.contains(&pane))
            .map(|tab| tab.id)
        else {
            return;
        };
        self.touch_tab(id, cx);
    }

    /// Tab `id` just had activity.
    pub(super) fn touch_tab(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(space) = self
            .spaces
            .iter()
            .position(|space| space.tabs.iter().any(|tab| tab.id == id))
        {
            self.anchor_tab_rows(space, id, cx);
        }
        let active = self.next_stamp();
        self.tab_stamps.entry(id).or_default().active = active;
        self.schedule_save(cx);
        cx.notify();
    }

    /// Show the `n`th tab of the shown workspace as drawn (0: the first).
    pub(super) fn activate_drawn(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Past the end: the last drawn tab, as the shortcuts always did.
        let order = self.tab_display_order(self.current, cx);
        self.reveal_shown_tab();
        match order.get(n).or(order.last()) {
            Some(&index) => self.activate(index, window, cx),
            None => self.activate(n, window, cx),
        }
    }

    /// Show the next or previous tab of the shown workspace as drawn,
    /// wrapping around.
    pub(super) fn step_drawn(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order = self.tab_display_order(self.current, cx);
        let Some(active) = self.space().map(|space| space.active) else {
            return;
        };
        let Some(at) = order.iter().position(|&i| i == active) else {
            return;
        };
        let len = order.len();
        let next = if forward {
            (at + 1) % len
        } else {
            (at + len - 1) % len
        };
        self.reveal_shown_tab();
        self.activate(order[next], window, cx);
    }

    /// The ids of the shown workspace's tabs as drawn: what a Shift-click
    /// range on the horizontal strip spans.
    pub(super) fn drawn_tab_ids(&self, cx: &App) -> Vec<usize> {
        let Some(space) = self.space() else {
            return Vec::new();
        };
        self.tab_display_order(self.current, cx)
            .into_iter()
            .filter_map(|i| space.tabs.get(i).map(|tab| tab.id))
            .collect()
    }

    /// Workspace `space`'s tab positions in the order they are drawn.
    pub(super) fn tab_display_order(&self, space: usize, cx: &App) -> Vec<usize> {
        self.tab_display_rows(space, cx)
            .into_iter()
            .map(|row| row.index)
            .collect()
    }

    /// Workspace `space`'s tabs in the order they are drawn, each with how
    /// many forks deep it sits.
    pub(super) fn tab_display_rows(&self, space: usize, cx: &App) -> Vec<TabRow> {
        let Some(space) = self.spaces.get(space) else {
            return Vec::new();
        };
        let tabs: Vec<(bool, TabStamps)> = space
            .tabs
            .iter()
            .map(|tab| (tab.pinned, self.tab_stamps(tab.id)))
            .collect();
        let parents: Vec<Option<usize>> = space
            .tabs
            .iter()
            .map(|tab| {
                let parent = self.live_parent(space, tab)?;
                space.tabs.iter().position(|tab| tab.id == parent)
            })
            .collect();
        tab_tree_order(&tabs, &parents, choice(cx))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::super::tab_panel::tests::{space_with, with_workspace};

    /// Rows as (tab id, depth), in the order drawn.
    fn drawn(workspace: &super::Workspace, cx: &gpui_kit::App) -> Vec<(usize, usize)> {
        let tabs = &workspace.spaces[0].tabs;
        workspace
            .tab_display_rows(0, cx)
            .into_iter()
            .map(|row| (tabs[row.index].id, row.depth))
            .collect()
    }

    /// Tabs without parents draw as they always did; a fork goes right
    /// under its parent, a fork of the fork under it, and the sidebar
    /// indents them. A closed parent passes its children to its own parent.
    #[gpui::test]
    fn forks_draw_under_their_parent_and_climb_when_it_closes(cx: &mut TestAppContext) {
        with_workspace(cx, vec![space_with("a", &[1, 2, 3, 4])], 0, |ws, _, cx| {
            ws.sync_tab_stamps();
            let flat = gentle_core::workspaces::tab_display_order(
                &ws.spaces[0]
                    .tabs
                    .iter()
                    .map(|tab| (tab.pinned, ws.tab_stamps(tab.id)))
                    .collect::<Vec<_>>(),
                super::choice(cx),
            );
            assert_eq!(ws.tab_display_order(0, cx), flat, "no parents: as before");
            assert_eq!(drawn(ws, cx), [(4, 0), (3, 0), (2, 0), (1, 0)]);

            ws.spaces[0].tabs[1].parent = Some(1);
            ws.spaces[0].tabs[2].parent = Some(2);
            ws.sync_tab_stamps();
            assert_eq!(drawn(ws, cx), [(4, 0), (1, 0), (2, 1), (3, 2)]);
            let depths: Vec<(usize, usize)> = ws
                .sidebar_tabs(0, cx)
                .iter()
                .map(|tab| (tab.id, tab.depth))
                .collect();
            assert_eq!(depths, [(4, 0), (1, 0), (2, 1), (3, 2)]);
            // Saved as positions among the saved tabs.
            let saved: Vec<Option<usize>> = ws.snapshot(cx).workspaces[0]
                .tabs
                .iter()
                .map(|tab| tab.parent)
                .collect();
            assert_eq!(saved, [None, Some(0), Some(1), None]);

            ws.spaces[0].tabs.remove(1);
            ws.sync_tab_stamps();
            assert_eq!(ws.spaces[0].tabs[1].parent, Some(1));
            assert_eq!(drawn(ws, cx), [(4, 0), (1, 0), (3, 1)]);

            ws.spaces[0].tabs.remove(0);
            ws.sync_tab_stamps();
            assert_eq!(ws.spaces[0].tabs[0].parent, None, "a root now");
            assert_eq!(drawn(ws, cx), [(4, 0), (3, 0)]);
        });
    }
}
