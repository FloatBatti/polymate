//! Claude Code's plan windows, kept per Claude profile. The windows belong
//! to the account a profile signs in with, not to a tab, and Claude Code
//! reports them only with a turn: each tab of the profile shows the newest
//! any of its tabs got, so a turn in one updates them all.

use std::collections::HashMap;

use gpui_kit::{App, BorrowAppContext, Global};
use pi_rpc::desktop_rpc::ProviderUsage;

/// The newest plan windows of each Claude profile, by profile id.
#[derive(Default)]
pub(crate) struct ClaudePlans(HashMap<String, ProviderUsage>);

impl Global for ClaudePlans {}

impl ClaudePlans {
    /// Keep `usage` for `profile` unless what is kept is newer; whether it
    /// was kept.
    fn record(&mut self, profile: &str, usage: ProviderUsage) -> bool {
        let newer = self
            .0
            .get(profile)
            .is_none_or(|kept| usage.fetched_at.unwrap_or(0.0) >= kept.fetched_at.unwrap_or(0.0));
        if newer {
            self.0.insert(profile.to_string(), usage);
        }
        newer
    }

    fn get(&self, profile: &str) -> Option<&ProviderUsage> {
        self.0.get(profile)
    }
}

/// Keep `usage`, reported by a tab of `profile`, for every tab of it; the
/// Claude Code tabs observing [`ClaudePlans`] redraw.
pub(crate) fn record(profile: &str, usage: ProviderUsage, cx: &mut App) {
    cx.default_global::<ClaudePlans>();
    cx.update_global::<ClaudePlans, _>(|plans, _| {
        plans.record(profile, usage);
    });
}

/// The newest plan windows `profile`'s tabs got, if any.
pub(crate) fn newest(profile: &str, cx: &App) -> Option<ProviderUsage> {
    cx.try_global::<ClaudePlans>()?.get(profile).cloned()
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::UsageStatus;

    use super::*;

    fn usage(at: f64) -> ProviderUsage {
        ProviderUsage {
            provider: "anthropic".into(),
            status: UsageStatus::Ok,
            fetched_at: Some(at),
            plan: None,
            refresh: None,
            limits: Vec::new(),
        }
    }

    #[test]
    fn each_profile_keeps_its_newest_windows() {
        let mut plans = ClaudePlans::default();
        assert!(plans.record("default", usage(10.0)));
        assert!(plans.record("work", usage(5.0)));
        // A tab reporting later than another wins; an older report does not.
        assert!(plans.record("default", usage(20.0)));
        assert!(!plans.record("default", usage(15.0)));
        assert_eq!(plans.get("default").and_then(|u| u.fetched_at), Some(20.0));
        // Another profile's account is never mixed in.
        assert_eq!(plans.get("work").and_then(|u| u.fetched_at), Some(5.0));
        assert!(plans.get("other").is_none());
    }
}
