//! Integrations' MCP servers and Maestro pages (Maestro with a way to the
//! devices it tests on). Music and Tower are single sections.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::{
    SettingsView,
    layout::{Tone, note, row, section},
    navigation::SettingsPage,
    snapshot::Snapshot,
};
use crate::shared::language;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use std::path::PathBuf;

/// claude.ai's page where the account's connectors are added and signed in.
const CLAUDE_CONNECTORS_URL: &str = "https://claude.ai/settings/connectors";

/// Gentle Shell's MCP servers and, when Configuration was opened from a
/// Claude Code tab, that tab's MCP servers and claude.ai connectors.
pub(super) fn mcp(
    snapshot: &Snapshot,
    claude: Option<Vec<(String, String)>>,
    rules: Option<Vec<(PathBuf, Vec<String>)>>,
    cx: &mut Context<SettingsView>,
) -> Div {
    let shell = section(
        IconName::Bot,
        language::text(cx, "settings.integrations.mcp.section"),
    )
    .child(row(
        language::text(cx, "settings.integrations.mcp.configured"),
        if snapshot.mcp_servers.is_empty() {
            "—".into()
        } else {
            snapshot.mcp_servers.join(", ")
        },
    ))
    .child(div().pt_2().child(note(
        Tone::Info,
        language::text(cx, "settings.integrations.mcp.note"),
    )));
    v_flex()
        .gap_3()
        .children(claude.map(|servers| claude_mcp(&servers, cx)))
        .children(rules.map(|files| claude_rules(files, cx)))
        .child(shell)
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

/// A Claude Code tab's MCP servers and claude.ai connectors, each with its
/// status; one waiting for a sign-in is signed in on claude.ai.
fn claude_mcp(servers: &[(String, String)], cx: &mut Context<SettingsView>) -> Div {
    let needs_auth = servers.iter().any(|(_, status)| status == "needs-auth");
    let rows = servers.iter().map(|(name, status)| {
        let (key, tone) = mcp_status(status);
        h_flex()
            .gap_2()
            .py_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(name.clone()),
            )
            .child(note(tone, language::text(cx, key)))
    });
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
    .child(v_flex().children(rows))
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
    use super::mcp_status;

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
                "settings.integrations.claude_mcp.status.unknown",
            ),
        ] {
            assert_eq!(mcp_status(status).0, key, "{status}");
        }
    }
}
