//! Reading the checks: readiness, the install plan, row tone and the
//! install log's tail. No GPUI here.

use std::collections::VecDeque;

use crate::features::setup::{Check, CheckId, Fix, Need, Status};

/// Install output kept per run (the failure view shows the tail).
const LOG_KEEP: usize = 200;

pub(super) fn is_ok(check: &Check) -> bool {
    matches!(check.status, Status::Ok(_))
}

/// A Required check that holds up Continue. Signing in to a provider is
/// required to chat but can wait: Providers and the chat's own "Sign in"
/// take care of it later. Claude Code's sign-in, required only with Claude
/// Code chosen, holds it: a Claude Code tab does nothing signed out.
pub(super) fn blocks(check: &Check) -> bool {
    check.need == Need::Required && check.fix != Fix::SignIn
}

/// Every Required check that holds up Continue passes.
pub(super) fn required_ok(checks: &[Check]) -> bool {
    checks.iter().filter(|c| blocks(c)).all(is_ok)
}

/// Every check passes, the recommended ones included.
pub(super) fn all_set(checks: &[Check]) -> bool {
    checks.iter().all(is_ok)
}

/// Signing in is still pending, with Claude Code as the engine (`claude`)
/// or not: a model provider's sign-in, or with Claude Code its own sign-in
/// check (fixed in a terminal, not on Providers).
pub(super) fn needs_sign_in(checks: &[Check], claude: bool) -> bool {
    checks
        .iter()
        .any(|c| (c.fix == Fix::SignIn || (claude && c.id == CheckId::ClaudeLogin)) && !is_ok(c))
}

/// The agent can start: the engine new tabs start on is in place, with
/// what it runs on (setup and sign-in can still be pending; the launcher
/// handles those). That engine's programs are the required ones: Node, Go
/// and gentle-shell's launcher, or Claude Code with new tabs on it.
pub(super) fn usable(checks: &[Check]) -> bool {
    checks
        .iter()
        .filter(|c| {
            matches!(
                c.id,
                CheckId::Node | CheckId::Go | CheckId::GentleShell | CheckId::Claude
            ) && c.need == Need::Required
        })
        .all(is_ok)
}

/// What "Install everything" runs, in screen order: every Required or
/// Recommended check an unattended install fixes that isn't done.
pub(super) fn install_plan(checks: &[Check]) -> VecDeque<CheckId> {
    checks
        .iter()
        .filter(|c| c.fix == Fix::Auto && !is_ok(c))
        .map(|c| c.id)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Good,
    Warn,
    Bad,
}

/// Green when done; red for a missing requirement or a failure; amber for
/// anything outdated or missing that can wait.
pub(super) fn tone(check: &Check) -> Tone {
    match &check.status {
        Status::Ok(_) => Tone::Good,
        Status::Failed(_) => Tone::Bad,
        Status::Missing(_) if blocks(check) => Tone::Bad,
        Status::Missing(_) | Status::Outdated(_) => Tone::Warn,
    }
}

pub(super) fn status_text(status: &Status) -> &str {
    match status {
        Status::Ok(s) | Status::Missing(s) | Status::Outdated(s) | Status::Failed(s) => s,
    }
}

/// Append install output, one entry per non-empty line, keeping the tail.
pub(super) fn push_lines(log: &mut Vec<String>, chunk: &str) {
    log.extend(
        chunk
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .map(str::to_string),
    );
    if log.len() > LOG_KEEP {
        log.drain(..log.len() - LOG_KEEP);
    }
}

/// What Claude Code's check found: its `claude --version` line, or `None`
/// when it is missing (or this look has no Claude Code check).
pub(super) fn claude_version(checks: &[Check]) -> Option<String> {
    checks
        .iter()
        .find(|c| c.id == CheckId::Claude)
        .and_then(|c| match &c.status {
            Status::Ok(version) => Some(version.clone()),
            _ => None,
        })
}

/// The catalog key of a setup screen's text with Claude Code as the engine
/// (`claude`) or not: with it the lines that name what Gentle Shell needs
/// name Claude Code instead; every other key stays.
pub(crate) fn engine_key(key: &'static str, claude: bool) -> &'static str {
    if !claude {
        return key;
    }
    match key {
        "onboarding.looking" => "onboarding.looking.claude",
        "onboarding.hero.setup_line" => "onboarding.hero.setup_line.claude",
        "onboarding.hero.set_line" => "onboarding.hero.set_line.claude",
        "welcome.heading.ready_sign_in_line" => "welcome.heading.ready_sign_in_line.claude",
        "welcome.heading.ready_line" => "welcome.heading.ready_line.claude",
        _ => key,
    }
}

/// What "Copy log" puts on the clipboard: the kept output, one line each,
/// then the failure that ended it.
pub(super) fn log_text(log: &[String], failure: &str) -> String {
    let mut text =
        String::with_capacity(log.iter().map(|line| line.len() + 1).sum::<usize>() + failure.len());
    for line in log {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(failure);
    text
}

/// The provider check as Gentle Shell's own model registry answers it
/// (`get_auth_status` of the active agent tab), over what the files and
/// environment suggested: signed in when it has credentials for any
/// provider; otherwise missing, keeping the look's own fix when it already
/// said so and offering the Providers screen when it guessed otherwise.
pub(super) fn with_registry(checks: &mut [Check], answer: &Result<String, String>) {
    for check in checks.iter_mut().filter(|c| c.id == CheckId::Provider) {
        match answer {
            Ok(found) => {
                check.status = Status::Ok(found.clone());
                check.fix = Fix::None;
            }
            Err(missing) => {
                if is_ok(check) {
                    check.fix = Fix::SignIn;
                }
                check.status = Status::Missing(missing.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::{
        Check, CheckId, Fix, LOG_KEEP, Need, Status, Tone, all_set, claude_version, engine_key,
        install_plan, needs_sign_in, push_lines, required_ok, tone, usable, with_registry,
    };

    #[test]
    fn a_signed_out_claude_code_asks_to_sign_in() {
        let signed_out = vec![
            ok(CheckId::Claude, Need::Required),
            check(
                CheckId::ClaudeLogin,
                Need::Required,
                Status::Missing("signed out".into()),
                Fix::Terminal("claude auth login".into()),
            ),
        ];
        assert!(needs_sign_in(&signed_out, true));
        // Claude Code waiting to be installed: its sign-in is pending too.
        let unknown = vec![check(
            CheckId::ClaudeLogin,
            Need::Required,
            Status::Missing("needs Claude Code".into()),
            Fix::None,
        )];
        assert!(needs_sign_in(&unknown, true));
        let signed_in = vec![
            ok(CheckId::Claude, Need::Required),
            ok(CheckId::ClaudeLogin, Need::Required),
        ];
        assert!(!needs_sign_in(&signed_in, true));
        // With Pi only a provider's sign-in counts, as before.
        assert!(!needs_sign_in(&signed_out, false));
        let provider = vec![check(
            CheckId::Provider,
            Need::Required,
            Status::Missing("none".into()),
            Fix::SignIn,
        )];
        assert!(needs_sign_in(&provider, false));
        assert!(needs_sign_in(&provider, true));
        assert!(!needs_sign_in(
            &[ok(CheckId::Provider, Need::Required)],
            false
        ));
    }

    /// With Claude Code chosen its sign-in holds Continue: a Claude Code tab
    /// does nothing signed out. A provider's sign-in can wait (it happens on
    /// Providers, inside the app), and so can Claude's while only
    /// recommended.
    #[test]
    fn a_required_claude_sign_in_holds_continue() {
        let signed_out = |need| {
            vec![
                ok(CheckId::Claude, Need::Required),
                check(
                    CheckId::ClaudeLogin,
                    need,
                    Status::Missing("signed out".into()),
                    Fix::Terminal("claude auth login".into()),
                ),
            ]
        };
        assert!(!required_ok(&signed_out(Need::Required)));
        assert!(required_ok(&signed_out(Need::Recommended)));
        assert!(required_ok(&[
            ok(CheckId::Claude, Need::Required),
            ok(CheckId::ClaudeLogin, Need::Required),
        ]));
        assert!(required_ok(&[check(
            CheckId::Provider,
            Need::Required,
            Status::Missing("none".into()),
            Fix::SignIn,
        )]));
    }

    #[test]
    fn a_missing_claude_code_never_keeps_gentle_shell_from_starting() {
        let missing_claude = check(
            CheckId::Claude,
            Need::Recommended,
            Status::Missing("not installed".into()),
            Fix::Terminal("installer".into()),
        );
        let checks = vec![
            ok(CheckId::Node, Need::Required),
            ok(CheckId::GentleShell, Need::Required),
            missing_claude.clone(),
        ];
        assert!(usable(&checks));
        // Never installed unasked: its fix is a terminal you open yourself.
        assert!(install_plan(&checks).is_empty());
        // With new tabs on Claude Code, it is what they need.
        let required = Check {
            need: Need::Required,
            ..missing_claude
        };
        let checks = vec![ok(CheckId::Node, Need::Recommended), required];
        assert!(!usable(&checks));
    }

    #[test]
    fn claude_codes_version_is_what_its_check_found() {
        let found = vec![
            ok(CheckId::Git, Need::Recommended),
            check(
                CheckId::Claude,
                Need::Required,
                Status::Ok("2.1.337 (Claude Code)".into()),
                Fix::None,
            ),
        ];
        assert_eq!(claude_version(&found), Some("2.1.337 (Claude Code)".into()));
        let missing = vec![check(
            CheckId::Claude,
            Need::Required,
            Status::Missing("not installed".into()),
            Fix::Terminal("installer".into()),
        )];
        assert_eq!(claude_version(&missing), None);
        assert_eq!(
            claude_version(&[ok(CheckId::GentleShell, Need::Required)]),
            None
        );
    }

    #[test]
    fn setup_texts_name_what_the_engine_needs() {
        let swapped = [
            "onboarding.looking",
            "onboarding.hero.setup_line",
            "onboarding.hero.set_line",
            "welcome.heading.ready_sign_in_line",
            "welcome.heading.ready_line",
        ];
        let catalog = gentle_core::locale::Catalog::builtin();
        for key in swapped {
            // With Pi every text stays.
            assert_eq!(engine_key(key, false), key);
            let claude = engine_key(key, true);
            assert_ne!(claude, key);
            for language in ["en", "es"] {
                let text = catalog.text(language, claude);
                assert_ne!(text, claude, "{claude} in {language}");
                assert!(!text.contains("Gentle") && !text.contains("Node"), "{text}");
                assert!(text.contains("Claude Code"), "{text}");
            }
        }
        assert_eq!(
            engine_key("onboarding.hero.setup_title", true),
            "onboarding.hero.setup_title"
        );
    }

    /// The registry's answer replaces the files' guess for the provider
    /// check only.
    #[test]
    fn the_registry_decides_the_provider_check() {
        let look = || {
            vec![
                ok(CheckId::Node, Need::Required),
                check(
                    CheckId::Provider,
                    Need::Required,
                    Status::Missing("No provider signed in".into()),
                    Fix::Terminal("gentle-shell".into()),
                ),
            ]
        };
        let mut signed_in = look();
        with_registry(&mut signed_in, &Ok("Signed in: anthropic".into()));
        assert_eq!(
            signed_in[1].status,
            Status::Ok("Signed in: anthropic".into())
        );
        assert_eq!(signed_in[1].fix, Fix::None);
        assert_eq!(signed_in[0].status, Status::Ok("1".into()));

        let mut none = look();
        with_registry(&mut none, &Err("No provider signed in".into()));
        assert_eq!(
            none[1].fix,
            Fix::Terminal("gentle-shell".into()),
            "its own fix"
        );
        let mut stale = vec![ok(CheckId::Provider, Need::Required)];
        with_registry(&mut stale, &Err("No provider signed in".into()));
        assert_eq!(
            (&stale[0].status, &stale[0].fix),
            (
                &Status::Missing("No provider signed in".into()),
                &Fix::SignIn
            )
        );
    }

    fn check(id: CheckId, need: Need, status: Status, fix: Fix) -> Check {
        Check {
            id,
            title: "t",
            summary: "s",
            need,
            status,
            fix,
        }
    }

    fn ok(id: CheckId, need: Need) -> Check {
        check(id, need, Status::Ok("1".into()), Fix::None)
    }

    #[test]
    fn plan_runs_needed_unattended_fixes_in_order() {
        let checks = vec![
            ok(CheckId::Node, Need::Required),
            check(
                CheckId::GentleShell,
                Need::Required,
                Status::Missing("not found".into()),
                Fix::Auto,
            ),
            check(
                CheckId::Setup,
                Need::Required,
                Status::Failed("exit 1".into()),
                Fix::Auto,
            ),
            check(
                CheckId::Provider,
                Need::Required,
                Status::Missing("none".into()),
                Fix::SignIn,
            ),
            check(
                CheckId::Git,
                Need::Recommended,
                Status::Missing("none".into()),
                Fix::Terminal("sudo apt install git".into()),
            ),
            check(
                CheckId::Engram,
                Need::Recommended,
                Status::Missing("none".into()),
                Fix::Auto,
            ),
        ];
        assert_eq!(
            install_plan(&checks),
            VecDeque::from([CheckId::GentleShell, CheckId::Setup, CheckId::Engram])
        );
    }

    #[test]
    fn readiness_ignores_extras() {
        let mut checks = vec![
            ok(CheckId::Node, Need::Required),
            ok(CheckId::GentleShell, Need::Required),
        ];
        assert!(required_ok(&checks));
        assert!(all_set(&checks));
        assert!(usable(&checks));
        checks.push(check(
            CheckId::Git,
            Need::Recommended,
            Status::Outdated("2.0".into()),
            Fix::None,
        ));
        assert!(required_ok(&checks));
        assert!(!all_set(&checks));
        checks.push(check(
            CheckId::Provider,
            Need::Required,
            Status::Missing("none".into()),
            Fix::SignIn,
        ));
        // Signing in can wait: Continue doesn't, and gentle-shell can start.
        assert!(required_ok(&checks));
        assert!(usable(&checks));
        // Engram installs with everything else, but a missing one doesn't
        // hold up Continue.
        let mut no_engram = checks.clone();
        no_engram.push(check(
            CheckId::Engram,
            Need::Recommended,
            Status::Missing("none".into()),
            Fix::Auto,
        ));
        assert!(required_ok(&no_engram));
        checks.push(check(
            CheckId::GentleShell,
            Need::Required,
            Status::Missing("none".into()),
            Fix::Auto,
        ));
        assert!(!required_ok(&checks));
    }

    #[test]
    fn tones_follow_need_and_status() {
        let missing = |need| check(CheckId::Git, need, Status::Missing("x".into()), Fix::None);
        assert_eq!(tone(&missing(Need::Required)), Tone::Bad);
        // Signing in is required to chat but can wait.
        assert_eq!(
            tone(&check(
                CheckId::Provider,
                Need::Required,
                Status::Missing("x".into()),
                Fix::SignIn
            )),
            Tone::Warn
        );
        assert_eq!(tone(&missing(Need::Recommended)), Tone::Warn);
        assert_eq!(
            tone(&check(
                CheckId::Node,
                Need::Required,
                Status::Outdated("v20".into()),
                Fix::Auto
            )),
            Tone::Warn
        );
        assert_eq!(
            tone(&check(
                CheckId::Engram,
                Need::Recommended,
                Status::Failed("x".into()),
                Fix::Auto
            )),
            Tone::Bad
        );
        assert_eq!(tone(&ok(CheckId::Node, Need::Required)), Tone::Good);
    }

    #[test]
    fn log_keeps_non_empty_lines_and_the_tail() {
        let mut log = Vec::new();
        push_lines(&mut log, "a\n\n  \nb  \r\nc");
        assert_eq!(log, ["a", "b", "c"]);
        for i in 0..LOG_KEEP {
            push_lines(&mut log, &i.to_string());
        }
        assert_eq!(log.len(), LOG_KEEP);
        assert_eq!(log.last().map(String::as_str), Some("199"));
    }
}
