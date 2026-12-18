//! Page composition for Configuration.
//!
//! Navigation selects a page; each page shows the sections that belong to
//! it. Interactive state, subscriptions and persistence continue to be
//! handled by the existing feature modules until their ownership can be
//! migrated safely.

mod about;
mod appearance;
mod devices;
mod general;
mod hotkeys;
mod integrations;
mod remote_access;
mod updates;

use super::{SettingsView, models, navigation::SettingsPage, snapshot::Snapshot};
use crate::shared::{language, ui};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::*;

impl SettingsView {
    /// A page that reads Gentle Shell's configuration files (`snapshot`)
    /// waits for them; every other page shows at once (so `/hotkeys` opens
    /// its shortcuts without waiting, for one).
    pub(super) fn render_page(
        &self,
        page: SettingsPage,
        snapshot: Option<&Snapshot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Exhaustive dispatch keeps every page and its sections in sync.
        // Only the selected page renders, so existing async actions remain
        // scoped to the selected configuration section.
        let page_ = v_flex().gap_3();
        let sections: Option<Div> = match page {
            SettingsPage::GeneralShell => snapshot.map(|s| general::shell(self, s, cx)),
            SettingsPage::GeneralBackend => Some(page_.child(self.runs_on_section(cx))),
            SettingsPage::GeneralWorkspaces => Some(page_.child(self.workspaces_section(cx))),
            // The telemetry consent is gentle-ai's, for Gentle Shell's tabs.
            SettingsPage::GeneralDiagnostics => Some(
                page_
                    .child(self.diagnostics_section(cx))
                    .child(self.telemetry_section(cx)),
            ),
            SettingsPage::GeneralFeedback => Some(page_.child(self.bug_report_section(cx))),
            SettingsPage::AppearanceWorkspace
            | SettingsPage::AppearanceTools
            | SettingsPage::AppearanceTypography
            | SettingsPage::AppearanceThemes
            | SettingsPage::AppearanceEffects
            | SettingsPage::AppearanceTerminal => appearance::render(self, page, snapshot, cx),
            SettingsPage::KeyboardKeymap => Some(page_.child(self.keyboard_section(cx))),
            SettingsPage::KeyboardShortcuts => Some(
                page_
                    .child(self.shortcuts_section(cx))
                    .child(hotkeys::render(self, cx)),
            ),
            SettingsPage::AgentsKit => Some(page_.child(self.kit_page(cx))),
            SettingsPage::AgentsProfiles => Some(page_.child(self.profiles_page(cx))),
            SettingsPage::AgentsPlugins => Some(page_.child(self.plugins_page(cx))),
            SettingsPage::AgentsGentleAi => {
                snapshot.map(|s| page_.child(self.gentle_ai_section(s, cx)))
            }
            SettingsPage::AgentsAgentUi => Some(
                page_
                    .child(self.agent_ui_section(cx))
                    .child(self.hand_off_section(cx)),
            ),
            SettingsPage::ModelsDefaults => {
                snapshot.map(|s| page_.child(models::models_section(s, cx)))
            }
            SettingsPage::ModelsProviders => {
                snapshot.map(|s| page_.child(models::providers_section(s, cx)))
            }
            SettingsPage::DevicesDevices => Some(devices::devices(self, cx)),
            SettingsPage::DevicesBrowser => Some(page_.child(self.browser_section(cx))),
            SettingsPage::IntegrationsMcp => {
                let claude = self.claude_mcp_servers(cx);
                let not_loaded = claude
                    .as_deref()
                    .map(|live| self.claude_mcp_not_loaded(live))
                    .unwrap_or_default();
                let rules = self.claude_rules(cx);
                let servers = self.mcp_servers_page(cx);
                let signs_in = self.signs_in_to_claude_mcp(cx);
                Some(page_.child(integrations::mcp(
                    servers, claude, not_loaded, signs_in, rules, cx,
                )))
            }
            SettingsPage::IntegrationsMaestro => Some(integrations::maestro(self, cx)),
            SettingsPage::IntegrationsMusic => Some(page_.child(self.music_section(cx))),
            SettingsPage::IntegrationsTower => Some(page_.child(self.tower_section(cx))),
            SettingsPage::RemoteAccess => Some(remote_access::render(self, cx)),
            SettingsPage::NotificationsAlerts => Some(page_.child(self.notifications_section(cx))),
            SettingsPage::NotificationsWater => Some(page_.child(self.hydration_section(cx))),
            SettingsPage::Extensions => snapshot.map(|s| page_.child(self.packages_section(s, cx))),
            SettingsPage::UpdatesNews => Some(page_.child(self.changelog_section(cx))),
            SettingsPage::UpdatesApp => Some(page_.child(super::app::app_section(cx))),
            SettingsPage::UpdatesTools => {
                snapshot.map(|s| page_.child(updates::backend_updates_section(self, s, cx)))
            }
            SettingsPage::AboutApp => Some(page_.child(about::about_section(cx))),
            SettingsPage::AboutCredits => Some(page_.child(about::credits_section(cx))),
            SettingsPage::AboutThirdParty => Some(page_.child(about::third_party_section(cx))),
        };
        match sections {
            Some(sections) => ui::appear("settings-content", sections.p_4()).into_any_element(),
            None => reading_configuration(cx),
        }
    }
}

/// The catalog key of a Configuration text with Claude Code as the engine
/// (`claude`) or not: with it the texts that name Gentle Shell or its
/// commands say what applies to Claude Code; every other key stays.
pub(super) fn engine_key(key: &'static str, claude: bool) -> &'static str {
    if !claude {
        return key;
    }
    match key {
        "settings.reading" => "settings.reading.claude",
        "settings.integrations.music.description" => {
            "settings.integrations.music.description_claude"
        }
        _ => key,
    }
}

/// While the configuration files are read.
fn reading_configuration(cx: &App) -> AnyElement {
    h_flex()
        .p_6()
        .gap_2()
        .justify_center()
        .text_sm()
        .text_color(ui::muted())
        .child(Spinner::new().small().color(ui::accent()))
        .child(language::text(cx, engine_key("settings.reading", false)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::engine_key;

    #[test]
    fn configuration_texts_name_gentle_shell_only_on_it() {
        let swapped = [
            "settings.reading",
            "settings.integrations.music.description",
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
                assert!(
                    !text.contains("Gentle") && !text.contains("/gentle:"),
                    "{text}"
                );
            }
        }
        assert_eq!(
            engine_key("settings.integrations.music.section", true),
            "settings.integrations.music.section"
        );
    }
}
