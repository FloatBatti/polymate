use super::merge_settings;
use crate::features::workspaces::{SavedState, TabLayout};

/// Each shared setting is the one changed last, whichever window changed
/// it: a window that changed only the tab layout doesn't put back the
/// widths another window changed meanwhile, and recent folders are left to
/// their own path.
#[test]
fn each_shared_setting_is_the_one_changed_last() {
    let start = SavedState::default();
    let mut shared = start.clone();
    // Window A widened the tabs sidebar.
    let a = SavedState {
        tabs_sidebar_width: 333.,
        ..start.clone()
    };
    merge_settings(&mut shared, &start, &a);
    assert_eq!(shared.tabs_sidebar_width, 333.);
    // Window B, still at the old width, switched to vertical tabs.
    let b = SavedState {
        tab_layout: TabLayout::Vertical,
        recent_folders: vec!["/stale".into()],
        ..start.clone()
    };
    merge_settings(&mut shared, &start, &b);
    assert_eq!(shared.tabs_sidebar_width, 333., "B didn't change the width");
    assert_eq!(shared.tab_layout, TabLayout::Vertical);
    assert!(shared.recent_folders.is_empty());
}
