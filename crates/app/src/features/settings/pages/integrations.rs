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

/// claude.ai's page where the account's connectors are added and signed in.
const CLAUDE_CONNECTORS_URL: &str = "https://claude.ai/settings/connectors";

/// Gentle Shell's MCP servers and, when Configuration was opened from a
/// Claude Code tab, that tab's MCP servers and claude.ai connectors.
pub(super) fn mcp(
    snapshot: &Snapshot,
    claude: Option<Vec<(String, String)>>,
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
        .child(shell)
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
