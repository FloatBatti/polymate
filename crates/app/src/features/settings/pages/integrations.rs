//! Integrations' MCP servers and Maestro pages (Maestro with a way to the
//! devices it tests on). Music and Tower are single sections.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::{
    SettingsView,
    layout::{Tone, note, section, status_row},
    navigation::SettingsPage,
};
use crate::features::session::mcp::{McpServer, NEEDS_AUTH};
use crate::shared::language;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use std::path::PathBuf;

/// claude.ai's page where the account's connectors are added and signed in.
const CLAUDE_CONNECTORS_URL: &str = "https://claude.ai/settings/connectors";

/// When Configuration was opened from a Claude Code tab, that tab's MCP
/// servers and claude.ai connectors with their status, the servers of its
/// profile it has not loaded (`not_loaded`), and the rules it allows; then
/// both engines' configured servers and the add form (`servers`,
/// [`super::super::mcp_servers`]).
pub(super) fn mcp(
    servers: Div,
    claude: Option<Vec<McpServer>>,
    not_loaded: Vec<String>,
    signs_in: bool,
    rules: Option<Vec<(PathBuf, Vec<String>)>>,
    cx: &mut Context<SettingsView>,
) -> Div {
    v_flex()
        .gap_3()
        .children(claude.map(|servers| claude_mcp(&servers, &not_loaded, signs_in, cx)))
        .children(rules.map(|files| claude_rules(files, cx)))
        .child(servers)
}

/// The rules a Claude Code tab's Claude Code allows without asking (what
/// Always in a permission prompt remembers), by the file that holds them,
/// each with a button that takes it out.
fn claude_rules(files: Vec<(PathBuf, Vec<String>)>, cx: &mut Context<SettingsView>) -> Div {
    const PLACES: [&str; 3] = [
        "settings.integrations.claude_rules.local",
        "settings.integrations.claude_rules.shared",
        "settings.integrations.claude_rules.user",
    ];
    let empty = files.iter().all(|(_, rules)| rules.is_empty());
    let remove = language::text(cx, "settings.integrations.claude_rules.remove");
    let mut list = v_flex().gap_2();
    for (at, (file, rules)) in files.into_iter().enumerate() {
        if rules.is_empty() {
            continue;
        }
        let place = language::text(cx, PLACES.get(at).copied().unwrap_or(PLACES[2]));
        let rows = rules.into_iter().enumerate().map(|(n, rule)| {
            let (file, removed) = (file.clone(), rule.clone());
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().text_sm().child(rule))
                .child(
                    ActionButton::new(("claude-rule-remove", at * 1000 + n))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Trash))
                        .tooltip(remove.clone())
                        .on_click(cx.listener(move |_, _, window, cx| {
                            if let Err(error) =
                                gentle_core::claude_code::rules::remove_allow_rule(&file, &removed)
                            {
                                window.push_notification(
                                    Notification::warning(format!("{}: {error}", file.display())),
                                    cx,
                                );
                            }
                            cx.notify();
                        })),
                )
        });
        list = list.child(
            v_flex()
                .child(
                    div()
                        .text_xs()
                        .text_color(crate::shared::ui::faint())
                        .child(format!("{place} · {}", file.display())),
                )
                .children(rows),
        );
    }
    section(
        IconName::ShieldCheck,
        language::text(cx, "settings.integrations.claude_rules.section"),
    )
    .when(empty, |d| {
        d.child(note(
            Tone::Info,
            language::text(cx, "settings.integrations.claude_rules.empty"),
        ))
    })
    .child(list)
    .child(div().pt_2().child(note(
        Tone::Info,
        language::text(cx, "settings.integrations.claude_rules.note"),
    )))
}

/// What a server's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Connect {
    Again,
    SignIn,
}

/// The button `server` offers: signing in when it waits for it (a claude.ai
/// connector signs in on claude.ai, and then connects again), else
/// connecting again, also when it says it is connected: one whose program
/// ended says so until it is used. None while it connects, or when it is
/// switched off. `signs_in`: whether its sign-in page can come back here.
fn connects(server: &McpServer, signs_in: bool) -> Option<Connect> {
    match server.status.as_str() {
        "pending" | "disabled" => None,
        NEEDS_AUTH if signs_in && !server.name.starts_with("claude.ai ") => Some(Connect::SignIn),
        _ => Some(Connect::Again),
    }
}

/// A Claude Code tab's MCP servers and claude.ai connectors, each with its
/// status, why it failed, and a button to connect it again or sign in;
/// then the servers of its profile it has not loaded (`not_loaded`: added
/// after it started), with a button that opens a new Claude Code tab,
/// which loads them.
fn claude_mcp(
    servers: &[McpServer],
    not_loaded: &[String],
    signs_in: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let needs_auth = servers
        .iter()
        .any(|server| server.status == NEEDS_AUTH && server.name.starts_with("claude.ai "));
    // Each server's name, then its status: a full-width note beside the
    // name left the name no room at all.
    let rows = servers.iter().enumerate().map(|(at, server)| {
        let (key, tone) = mcp_status(&server.status);
        let status = language::text(cx, key);
        let says = match &server.error {
            Some(error) => format!("{status}: {error}"),
            None => status,
        };
        let button = connects(server, signs_in).map(|connect| {
            let name = server.name.clone();
            let (icon, label) = match connect {
                Connect::Again => (
                    IconName::RefreshCw,
                    "settings.integrations.claude_mcp.reconnect",
                ),
                Connect::SignIn => (
                    IconName::ExternalLink,
                    "settings.integrations.claude_mcp.sign_in",
                ),
            };
            ActionButton::new(("claude-mcp-connect", at))
                .when(server.status == "connected", |b| b.ghost())
                .when(server.status != "connected", |b| b.secondary())
                .xsmall()
                .icon(Icon::new(icon))
                .label(language::text(cx, label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.connect_claude_mcp(&name, connect == Connect::SignIn, cx)
                }))
        });
        status_row(server.name.clone(), tone, says).children(button)
    });
    let absent = language::text(cx, "settings.integrations.claude_mcp.status.not_loaded");
    let absent_rows = not_loaded
        .iter()
        .map(|name| status_row(name.clone(), Tone::Warning, absent.clone()));
    section(
        IconName::Bot,
        language::text(cx, "settings.integrations.claude_mcp.section"),
    )
    .when(servers.is_empty(), |d| {
        d.child(note(
            Tone::Info,
            language::text(cx, "settings.integrations.claude_mcp.empty"),
        ))
    })
    .child(v_flex().children(rows).children(absent_rows))
    .when(!not_loaded.is_empty(), |d| {
        d.child(
            v_flex()
                .pt_2()
                .gap_2()
                .child(note(
                    Tone::Warning,
                    language::text(cx, "settings.integrations.claude_mcp.not_loaded_note"),
                ))
                .child(
                    h_flex().child(
                        ActionButton::new("integrations-claude-new-tab")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Plus))
                            .label(language::text(
                                cx,
                                "settings.integrations.claude_mcp.new_tab",
                            ))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(super::super::SettingsEvent::NewClaudeTab)
                            })),
                    ),
                ),
        )
    })
    .child(div().pt_2().child(note(
        Tone::Info,
        language::text(cx, "settings.integrations.claude_mcp.note"),
    )))
    .child(
        h_flex().pt_2().child(
            ActionButton::new("integrations-claude-connectors")
                .when(needs_auth, |b| b.primary())
                .when(!needs_auth, |b| b.secondary())
                .small()
                .icon(Icon::new(IconName::ExternalLink))
                .label(language::text(cx, "settings.integrations.claude_mcp.open"))
                .on_click(|_, _, cx| cx.open_url(CLAUDE_CONNECTORS_URL)),
        ),
    )
}

/// Claude Code's status of an MCP server: its words and tone.
fn mcp_status(status: &str) -> (&'static str, Tone) {
    match status {
        "connected" => (
            "settings.integrations.claude_mcp.status.connected",
            Tone::Success,
        ),
        "needs-auth" => (
            "settings.integrations.claude_mcp.status.needs_auth",
            Tone::Warning,
        ),
        "failed" => (
            "settings.integrations.claude_mcp.status.failed",
            Tone::Danger,
        ),
        "pending" => (
            "settings.integrations.claude_mcp.status.pending",
            Tone::Info,
        ),
        "disabled" => (
            "settings.integrations.claude_mcp.status.disabled",
            Tone::Info,
        ),
        _ => (
            "settings.integrations.claude_mcp.status.unknown",
            Tone::Info,
        ),
    }
}

pub(super) fn maestro(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    v_flex().gap_3().child(view.maestro_section(cx)).child(
        h_flex().child(
            ActionButton::new("integrations-device-settings")
                .secondary()
                .small()
                .icon(Icon::new(IconName::Smartphone))
                .label(language::text(cx, "settings.integrations.devices"))
                .on_click(
                    cx.listener(|this, _, _, cx| {
                        this.navigate_to(SettingsPage::DevicesDevices, cx)
                    }),
                ),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::{Connect, McpServer, connects, mcp_status};

    #[test]
    fn a_server_offers_what_connects_it() {
        let offers = |name: &str, status: &str, signs_in: bool| {
            let server = McpServer {
                name: name.into(),
                status: status.into(),
                error: None,
            };
            connects(&server, signs_in)
        };
        for status in ["connected", "failed", "unknown"] {
            assert_eq!(offers("Unity", status, true), Some(Connect::Again));
        }
        assert_eq!(offers("Unity", "pending", true), None);
        assert_eq!(offers("Unity", "disabled", true), None);
        assert_eq!(offers("Jira", "needs-auth", true), Some(Connect::SignIn));
        // Another machine's, and claude.ai's own connectors.
        assert_eq!(offers("Jira", "needs-auth", false), Some(Connect::Again));
        assert_eq!(
            offers("claude.ai Gmail", "needs-auth", true),
            Some(Connect::Again)
        );
    }

    #[test]
    fn each_claude_code_status_reads_in_its_own_words() {
        for (status, key) in [
            (
                "connected",
                "settings.integrations.claude_mcp.status.connected",
            ),
            (
                "needs-auth",
                "settings.integrations.claude_mcp.status.needs_auth",
            ),
            ("failed", "settings.integrations.claude_mcp.status.failed"),
            ("pending", "settings.integrations.claude_mcp.status.pending"),
            (
                "disabled",
                "settings.integrations.claude_mcp.status.disabled",
            ),
            ("new", "settings.integrations.claude_mcp.status.unknown"),
        ] {
            assert_eq!(mcp_status(status).0, key, "{status}");
        }
    }
}
