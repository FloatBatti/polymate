//! Claude Code's sign-in per Claude profile, as `claude auth status`
//! reports it, for the Claude profiles page.

use std::time::Duration;

use gpui_kit::*;
use serde_json::Value;

use crate::shared::language;

/// Claude Code's sign-in, as `claude auth status` reports it. The probe runs
/// off the interface's thread, so it reports what it found and the screen puts
/// it in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeAuth {
    /// Claude Code is not installed on this machine.
    NotInstalled,
    /// Signed in, with the method it reported (`claude.ai`, …).
    SignedIn(String),
    NotSignedIn,
    /// `claude auth status` gave no answer.
    NoAnswer,
}

/// The sign-in of a Claude profile (`claude_profile`), its own Claude Code
/// folder's. Not reused: the Profiles page asks once per opening. Blocking.
pub fn profile_auth_status(
    profile: &crate::features::claude_profile::Profile,
) -> Option<ClaudeAuth> {
    probe_auth(&profile.env())
}

/// Whether `claude auth status` says Claude profile `profile` is signed in.
/// Blocking.
pub fn profile_signed_in(profile: &crate::features::claude_profile::Profile) -> bool {
    matches!(profile_auth_status(profile), Some(ClaudeAuth::SignedIn(_)))
}

/// `claude auth status` with `env` on top of the app's own.
fn probe_auth(env: &[(String, String)]) -> Option<ClaudeAuth> {
    let Some(program) = pi_rpc::claude::program() else {
        return Some(ClaudeAuth::NotInstalled);
    };
    let mut claude = pi_rpc::command(program);
    claude
        .args(["auth", "status"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    claude.env("PATH", pi_rpc::child_path());
    claude.envs(env.iter().map(|(key, value)| (key, value)));
    // It may refresh its token over the network: bounded, so a slow
    // answer can't hold the Configuration screen on its loading state.
    match pi_rpc::output_within(&mut claude, Duration::from_secs(15)) {
        Some((_, stdout)) => serde_json::from_str::<Value>(&stdout).ok().map(|v| {
            if v["loggedIn"] == true {
                ClaudeAuth::SignedIn(v["authMethod"].as_str().unwrap_or("claude.ai").to_string())
            } else {
                ClaudeAuth::NotSignedIn
            }
        }),
        None => Some(ClaudeAuth::NoAnswer),
    }
}

/// Claude Code's sign-in, in words.
pub(super) fn describe_auth(auth: &ClaudeAuth, cx: &App) -> String {
    match auth {
        ClaudeAuth::NotInstalled => language::text(cx, "settings.models.claude.not_installed"),
        ClaudeAuth::SignedIn(method) => format!(
            "{} ({method})",
            language::text(cx, "settings.models.claude.signed_in")
        ),
        ClaudeAuth::NotSignedIn => language::text(cx, "settings.models.claude.not_signed_in"),
        ClaudeAuth::NoAnswer => language::text(cx, "settings.models.claude.no_answer"),
    }
}
