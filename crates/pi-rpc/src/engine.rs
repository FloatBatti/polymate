//! Which engine runs a tab's agent.

use std::sync::atomic::{AtomicU8, Ordering};

/// The engine the user chose for new tabs (setup asks): 0 while none is,
/// then 1 for Gentle Shell, 2 for Claude Code.
static CHOSEN: AtomicU8 = AtomicU8::new(0);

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

    /// The engine a tab starts on when nothing else says: the one
    /// [`crate::claude::ENGINE_ENV`] names, else the one the user chose
    /// ([`Self::choose`]), else Gentle Shell.
    pub fn for_new_tabs() -> Self {
        Self::resolve(
            std::env::var(crate::claude::ENGINE_ENV).ok().as_deref(),
            Self::chosen(),
        )
    }

    /// Whether new tabs' engine is settled: the environment names one, or
    /// the user chose one. Until then setup asks.
    pub fn settled() -> bool {
        std::env::var_os(crate::claude::ENGINE_ENV).is_some() || Self::chosen().is_some()
    }

    /// The engine the user chose for new tabs, if any.
    pub fn chosen() -> Option<Self> {
        match CHOSEN.load(Ordering::Relaxed) {
            1 => Some(Self::Gentle),
            2 => Some(Self::Claude),
            _ => None,
        }
    }

    /// Record the user's choice for new tabs (`None`: not chosen yet).
    pub fn choose(engine: Option<Self>) {
        let value = match engine {
            None => 0,
            Some(Self::Gentle) => 1,
            Some(Self::Claude) => 2,
        };
        CHOSEN.store(value, Ordering::Relaxed);
    }

    fn resolve(env: Option<&str>, chosen: Option<Self>) -> Self {
        match env {
            Some(engine) if engine.eq_ignore_ascii_case("claude") => Self::Claude,
            Some(_) => Self::Gentle,
            None => chosen.unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_tab_starts_on_the_environment_s_engine_then_the_chosen_one_then_gentle_shell() {
        assert_eq!(Engine::resolve(None, None), Engine::Gentle);
        assert_eq!(Engine::resolve(Some("pi"), None), Engine::Gentle);
        assert_eq!(Engine::resolve(Some("Claude"), None), Engine::Claude);
        assert_eq!(Engine::resolve(None, Some(Engine::Claude)), Engine::Claude);
        assert_eq!(Engine::resolve(None, Some(Engine::Gentle)), Engine::Gentle);
        // The environment wins over the choice.
        assert_eq!(
            Engine::resolve(Some("gentle"), Some(Engine::Claude)),
            Engine::Gentle
        );
        assert_eq!(
            Engine::resolve(Some("claude"), Some(Engine::Gentle)),
            Engine::Claude
        );
        assert_eq!(Engine::default(), Engine::Gentle);
        // Saved with each tab, by name.
        assert_eq!(serde_json::to_value(Engine::Claude).unwrap(), "claude");
        assert_eq!(
            serde_json::from_value::<Engine>(json!("gentle")).unwrap(),
            Engine::Gentle
        );
    }
}
