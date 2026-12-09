//! Auto-compaction on Claude Code tabs, as the context panel's switch sets
//! it: on unless turned off, saved for every Claude Code tab in the app's
//! `settings.json` (`claudeAutoCompaction`). Claude Code reads it only as it
//! starts (`DISABLE_AUTO_COMPACT`), so a change restarts the tab on its
//! conversation (`SessionView::set_claude_auto_compaction`).

use std::path::PathBuf;

use gpui_kit::{App, Global};

/// The key in the app's `settings.json`.
pub const KEY: &str = "claudeAutoCompaction";

/// The choice, and the file it is saved in (none in tests).
struct Choice {
    enabled: bool,
    path: Option<PathBuf>,
}

impl Global for Choice {}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    let path = crate::shared::themes::store_path();
    let saved = path
        .as_deref()
        .and_then(|path| crate::shared::themes::read_key(path, KEY));
    cx.set_global(Choice {
        enabled: from_json(saved.as_ref()),
        path,
    });
}

/// `true` unless the saved value is `false`.
fn from_json(value: Option<&serde_json::Value>) -> bool {
    value.and_then(serde_json::Value::as_bool).unwrap_or(true)
}

/// Whether new Claude Code tabs compact by themselves.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<Choice>()
        .is_none_or(|choice| choice.enabled)
}

/// Choose and save it; the error says why it could not be saved.
pub fn set(enabled: bool, cx: &mut App) -> std::io::Result<()> {
    let path = cx
        .try_global::<Choice>()
        .and_then(|choice| choice.path.clone());
    if let Some(path) = &path {
        crate::shared::themes::write_key(path, KEY, serde_json::Value::Bool(enabled))?;
    }
    cx.set_global(Choice { enabled, path });
    Ok(())
}

/// The variable a Claude Code tab starts with, for `enabled`.
pub fn launch_env(enabled: bool) -> Option<(String, String)> {
    (!enabled).then(|| {
        (
            pi_rpc::claude::AUTO_COMPACT_OFF.to_string(),
            "1".to_string(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_saved_false_turns_it_off() {
        assert!(from_json(None));
        assert!(from_json(Some(&serde_json::json!(true))));
        assert!(from_json(Some(&serde_json::json!("off"))));
        assert!(!from_json(Some(&serde_json::json!(false))));
    }

    #[test]
    fn a_tab_with_it_off_starts_with_claude_code_s_variable() {
        assert_eq!(launch_env(true), None);
        assert_eq!(
            launch_env(false),
            Some(("DISABLE_AUTO_COMPACT".into(), "1".into()))
        );
    }

    #[gpui::test]
    fn the_choice_is_saved_where_init_read_it(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("polymate-compaction-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"Matrix"}"#).unwrap();
        cx.update(|cx| {
            assert!(enabled(cx), "on before any choice");
            cx.set_global(Choice {
                enabled: true,
                path: Some(path.clone()),
            });
            set(false, cx).unwrap();
            assert!(!enabled(cx));
        });
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved[KEY], false);
        assert_eq!(saved["theme"], "Matrix", "other settings stay");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
