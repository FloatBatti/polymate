//! Which engine runs a tab's agent.

/// What runs a tab's agent: Gentle Shell (every provider it signs in to),
/// or Claude Code (the user's own Claude subscription, on Anthropic's
/// unmodified `claude`). Each tab keeps the one it started on.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Gentle,
    Claude,
}

impl Engine {
    pub fn is_claude(self) -> bool {
        self == Self::Claude
    }

    /// The engine a tab starts on when nothing else says: Claude Code when
    /// [`crate::claude::ENGINE_ENV`] asks for it, else Gentle Shell.
    pub fn for_new_tabs() -> Self {
        Self::from_env(std::env::var(crate::claude::ENGINE_ENV).ok().as_deref())
    }

    fn from_env(value: Option<&str>) -> Self {
        match value {
            Some(engine) if engine.eq_ignore_ascii_case("claude") => Self::Claude,
            _ => Self::Gentle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_tab_starts_on_gentle_shell_unless_the_environment_asks_for_claude_code() {
        assert_eq!(Engine::from_env(None), Engine::Gentle);
        assert_eq!(Engine::from_env(Some("pi")), Engine::Gentle);
        assert_eq!(Engine::from_env(Some("Claude")), Engine::Claude);
        assert_eq!(Engine::default(), Engine::Gentle);
        // Saved with each tab, by name.
        assert_eq!(serde_json::to_value(Engine::Claude).unwrap(), "claude");
        assert_eq!(
            serde_json::from_value::<Engine>(json!("gentle")).unwrap(),
            Engine::Gentle
        );
    }
}
