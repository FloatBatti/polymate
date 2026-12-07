//! The checks when Claude Code is the agent engine: Claude Code itself, a
//! signed-in account and batrix, which sets Claude Code up (and Gentle
//! Shell, whose checks show the Kit check too). None of them
//! installs unattended: each hands the person its own installer or command.

use std::path::Path;

use super::{CheckId, Fix, Status, Words, probe};

/// Claude Code's own installer for this OS (code.claude.com/docs/en/setup).
pub(super) fn installer() -> &'static str {
    if cfg!(windows) {
        "irm https://claude.ai/install.ps1 | iex"
    } else {
        "curl -fsSL https://claude.ai/install.sh | bash"
    }
}

/// PowerShell 7's install command for this OS: the kit runs on it.
pub(super) fn pwsh_installer() -> &'static str {
    pwsh_installer_for(std::env::consts::OS)
}

/// The command for `os` (`std::env::consts::OS`): winget on Windows; on
/// macOS and Linux, where no package manager has it by default, a command
/// that opens Microsoft's install page, as a terminal runs it.
fn pwsh_installer_for(os: &str) -> &'static str {
    match os {
        "windows" => "winget install --id Microsoft.PowerShell --source winget",
        "macos" => {
            "open https://learn.microsoft.com/powershell/scripting/install/installing-powershell"
        }
        _ => {
            "xdg-open https://learn.microsoft.com/powershell/scripting/install/installing-powershell"
        }
    }
}

/// The checks shown with Claude Code as the engine, in display order.
pub(super) const ORDER: [CheckId; 5] = [
    CheckId::Claude,
    CheckId::ClaudeLogin,
    CheckId::Kit,
    CheckId::Git,
    CheckId::Engram,
];

/// What `claude --version` printed: its first line.
pub(super) fn check_claude(claude: Option<&Path>, words: &Words) -> (Status, Fix) {
    let found = claude.and_then(|claude| probe::output_of(claude, &["--version"]));
    match found {
        Some(version) => (
            Status::Ok(version.lines().next().unwrap_or_default().to_string()),
            Fix::None,
        ),
        None => (
            Status::Missing(words.not_installed.clone()),
            Fix::Terminal(installer().into()),
        ),
    }
}

/// `claude auth status`: signed in, signed out, or no Claude Code to ask.
pub(super) fn check_login(signed_in: Option<bool>, words: &Words) -> (Status, Fix) {
    match signed_in {
        Some(true) => (Status::Ok(words.claude_signed_in.clone()), Fix::None),
        Some(false) => (
            Status::Missing(words.claude_signed_out.clone()),
            Fix::Terminal("claude auth login".into()),
        ),
        None => (Status::Missing(words.claude_needed.clone()), Fix::None),
    }
}

/// PowerShell 7 and the kit that ships with the app, found the way the
/// kit's screen finds them. Shared with Gentle Shell's checks
/// (`check_order`): the kit sets up both engines.
pub(super) fn check_kit(words: &Words) -> (Status, Fix) {
    use crate::features::kit::{Missing, locate};
    match locate() {
        Ok(found) => (Status::Ok(found.pwsh.display().to_string()), Fix::None),
        Err(Missing::Pwsh) => (
            Status::Missing(words.not_installed.clone()),
            Fix::Terminal(pwsh_installer().into()),
        ),
        Err(Missing::Script) => (Status::Missing(words.kit_missing.clone()), Fix::None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_claude_code_offers_its_installer() {
        let words = Words::english();
        let (status, fix) = check_claude(None, &words);
        assert_eq!(status, Status::Missing(words.not_installed.clone()));
        assert_eq!(fix, Fix::Terminal(installer().into()));
    }

    #[test]
    fn the_powershell_fix_is_a_command_a_terminal_runs_on_every_os() {
        for (os, program) in [
            ("windows", "winget"),
            ("macos", "open"),
            ("linux", "xdg-open"),
        ] {
            let fix = pwsh_installer_for(os);
            assert_eq!(fix.split_whitespace().next(), Some(program), "{os}: {fix}");
        }
    }

    #[test]
    fn sign_in_is_asked_only_when_claude_code_answers() {
        let words = Words::english();
        assert!(matches!(
            check_login(Some(true), &words),
            (Status::Ok(_), Fix::None)
        ));
        assert_eq!(
            check_login(Some(false), &words).1,
            Fix::Terminal("claude auth login".into())
        );
        assert_eq!(check_login(None, &words).1, Fix::None);
    }

    #[test]
    fn the_engine_checks_leave_gentle_shell_out() {
        for gone in [
            CheckId::Node,
            CheckId::Go,
            CheckId::GentleShell,
            CheckId::Setup,
        ] {
            assert!(!ORDER.contains(&gone), "{gone:?}");
        }
    }

    #[test]
    fn the_engine_checks_keep_the_kit_after_the_sign_in() {
        assert_eq!(
            ORDER,
            [
                CheckId::Claude,
                CheckId::ClaudeLogin,
                CheckId::Kit,
                CheckId::Git,
                CheckId::Engram,
            ]
        );
    }
}
