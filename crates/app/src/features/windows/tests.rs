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

/// The presentation merges field by field: a window that changed the
/// minimal layout's dock doesn't put back the files width another window
/// changed in the same layout, nor the preset it chose.
#[test]
fn each_presentation_field_is_the_one_changed_last() {
    use crate::features::workspaces::{LayoutPreset, LayoutProfiles};
    let start = SavedState {
        presentation: Some(LayoutProfiles::default()),
        ..SavedState::default()
    };
    let mut shared = start.clone();
    // Window A widened the minimal layout's files panel and chose it.
    let mut a = start.clone();
    let layout = a.presentation.as_mut().unwrap();
    layout.minimal.files_width = 444.;
    layout.active = LayoutPreset::Minimal;
    merge_settings(&mut shared, &start, &a);
    // Window B, with the old presentation, hid the minimal layout's sidebar.
    let mut b = start.clone();
    let layout = b.presentation.as_mut().unwrap();
    layout.minimal.sidebar_visible = !layout.minimal.sidebar_visible;
    merge_settings(&mut shared, &start, &b);
    let merged = shared.presentation.unwrap();
    assert_eq!(merged.minimal.files_width, 444., "A's width stays");
    assert_eq!(merged.active, LayoutPreset::Minimal, "A's preset stays");
    assert_eq!(
        merged.minimal.sidebar_visible,
        b.presentation.unwrap().minimal.sidebar_visible
    );
}
