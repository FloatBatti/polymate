//! The engine new agent tabs start on, as the user chose it in setup: Gentle
//! Shell or Claude Code, saved in the app's `settings.json` under
//! [`SETTINGS_KEY`]. Until one is chosen setup asks, and nothing is assumed
//! for the user; `POLYMATE_ENGINE` still wins over the choice.

use std::path::Path;

/// The `settings.json` key: `"gentle"` or `"claude"`.
pub const SETTINGS_KEY: &str = "newTabEngine";

/// Read the saved choice into [`pi_rpc::Engine::for_new_tabs`].
pub fn init() {
    pi_rpc::Engine::choose(saved(crate::shared::themes::store_path().as_deref()));
}

/// Choose and save the engine new tabs start on.
pub fn choose(engine: pi_rpc::Engine) {
    pi_rpc::Engine::choose(Some(engine));
    save(crate::shared::themes::store_path().as_deref(), engine);
}

/// The choice `path`'s settings hold; `None` when none was made or the value
/// is not one the app wrote.
fn saved(path: Option<&Path>) -> Option<pi_rpc::Engine> {
    let value = crate::shared::themes::read_key(path?, SETTINGS_KEY)?;
    serde_json::from_value(value).ok()
}

fn save(path: Option<&Path>, engine: pi_rpc::Engine) {
    let Some(path) = path else {
        return;
    };
    let value = serde_json::to_value(engine).unwrap_or_default();
    if let Err(err) = crate::shared::themes::write_key(path, SETTINGS_KEY, value) {
        eprintln!("polymate: could not save the engine for new tabs: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_is_saved_and_read_back_and_nothing_is_assumed_before_it() {
        let dir = std::env::temp_dir().join(format!("engine-choice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        assert_eq!(saved(Some(&path)), None, "nothing chosen yet");
        assert_eq!(saved(None), None, "no data folder");

        save(Some(&path), pi_rpc::Engine::Claude);
        assert_eq!(saved(Some(&path)), Some(pi_rpc::Engine::Claude));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"newTabEngine\": \"claude\""),
            "saved by name"
        );
        save(Some(&path), pi_rpc::Engine::Gentle);
        assert_eq!(saved(Some(&path)), Some(pi_rpc::Engine::Gentle));

        crate::shared::themes::write_key(&path, SETTINGS_KEY, serde_json::json!("codex")).unwrap();
        assert_eq!(saved(Some(&path)), None, "a value the app never wrote");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
