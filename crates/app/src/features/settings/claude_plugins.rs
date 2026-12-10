//! Configuration › Agents › Claude plugins: each Claude profile's Claude Code
//! plugins (`claude_profile::plugins`), installed into the profile's own
//! folder. Lists what the profile has, searches what its marketplaces offer,
//! installs, uninstalls, turns plugins on and off, and adds or removes
//! marketplaces. One change runs at a time; a plugin whose marketplace
//! declares a command to run shows it and waits for the person to accept it.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section_described, setting, switch};
use crate::features::claude_profile::{
    self, DEFAULT,
    plugins::{self, Catalog, Change, Outcome, Problem},
    store::{self, Listed},
};
use crate::shared::{language, ui};

/// A change the person is asked to accept first: a marketplace's command,
/// or a marketplace's removal.
#[derive(Clone)]
enum Asking {
    Command {
        /// The profile it was offered for: accepted only while shown.
        profile: String,
        change: Change,
        command: String,
        sha256: String,
    },
    RemoveMarketplace(String),
}

/// The Claude plugins page's state.
pub(super) struct PluginsUi {
    profiles: Vec<Listed>,
    /// The profile shown.
    profile: String,
    /// Its plugins, once read (`Err`: why they could not be).
    catalog: Option<Result<Catalog, Problem>>,
    reading: Option<Task<()>>,
    /// The change running, in words, and its task.
    running: Option<(String, Task<()>)>,
    asking: Option<Asking>,
    /// The last change's outcome: its text and whether it went well.
    note: Option<(String, bool)>,
    search: Entity<InputState>,
    _search: Subscription,
    market: Entity<InputState>,
    _market: Subscription,
}

impl PluginsUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "settings.plugins.search_placeholder"))
        });
        let _search = cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let market = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "settings.plugins.market_placeholder"))
        });
        let _market = cx.subscribe_in(
            &market,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.add_marketplace(window, cx);
                }
            },
        );
        Self {
            profiles: Vec::new(),
            profile: DEFAULT.to_string(),
            catalog: None,
            reading: None,
            running: None,
            asking: None,
            note: None,
            search,
            _search,
            market,
            _market,
        }
    }

    pub(super) fn refresh_placeholder(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let search = language::text(cx, "settings.plugins.search_placeholder");
        self.search
            .update(cx, |state, cx| state.set_placeholder(search, window, cx));
        let market = language::text(cx, "settings.plugins.market_placeholder");
        self.market
            .update(cx, |state, cx| state.set_placeholder(market, window, cx));
    }
}

impl SettingsView {
    /// Opening the page lists the profiles and reads the shown one's
    /// plugins.
    pub(super) fn plugins_opened(&mut self, cx: &mut Context<Self>) {
        self.plugins.profiles = claude_profile::profiles_dir()
            .map(|profiles| store::list(&profiles))
            .unwrap_or_default();
        if !self
            .plugins
            .profiles
            .iter()
            .any(|profile| profile.id == self.plugins.profile)
        {
            // The profile shown was removed: nothing offered for it stays.
            self.plugins.profile = DEFAULT.to_string();
            self.plugins.asking = None;
            self.plugins.note = None;
        }
        self.read_plugins(cx);
    }

    fn read_plugins(&mut self, cx: &mut Context<Self>) {
        self.plugins.catalog = None;
        let Some(profile) = claude_profile::engine_profile(&self.plugins.profile) else {
            let gone = language::text(cx, "settings.plugins.no_profile");
            self.plugins.catalog = Some(Err(Problem::Said(gone)));
            return;
        };
        let id = self.plugins.profile.clone();
        self.plugins.reading = Some(cx.spawn(async move |this, cx| {
            let catalog = cx
                .background_executor()
                .spawn(async move { plugins::read(&profile) })
                .await;
            let _ = this.update(cx, |this, cx| {
                // A profile chosen meanwhile reads its own.
                if this.plugins.profile == id {
                    this.plugins.catalog = Some(catalog);
                    this.plugins.reading = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn choose_plugins_profile(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(profile) = self.plugins.profiles.get(index) else {
            return;
        };
        if profile.id == self.plugins.profile || self.plugins.running.is_some() {
            return;
        }
        self.plugins.profile = profile.id.clone();
        self.plugins.asking = None;
        self.plugins.note = None;
        self.read_plugins(cx);
    }

    /// Make `change` to the shown profile, accepting the shown command
    /// whose `sha256` the person accepted, if any; then read its plugins
    /// again.
    fn change_plugins(&mut self, change: Change, accept: Option<String>, cx: &mut Context<Self>) {
        if self.plugins.running.is_some() {
            return;
        }
        let Some(profile) = claude_profile::engine_profile(&self.plugins.profile) else {
            return;
        };
        self.plugins.asking = None;
        self.plugins.note = None;
        let words = describe(&change, cx);
        let shown_profile = self.plugins.profile.clone();
        let task = cx.spawn(async move |this, cx| {
            let asked = change.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { plugins::apply(&profile, &change, accept.as_deref()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.plugins.running = None;
                match outcome {
                    Outcome::Done(message) => {
                        let done = language::text(cx, "settings.plugins.done");
                        this.plugins.note =
                            Some((if message.is_empty() { done } else { message }, true));
                        this.read_plugins(cx);
                    }
                    Outcome::Failed(problem) => {
                        let failed = language::text(cx, "settings.plugins.failed");
                        let reason = problem_text(&problem, cx);
                        this.plugins.note = Some((format!("{failed} {reason}"), false));
                        // It may have done part of its work before failing.
                        this.read_plugins(cx);
                    }
                    Outcome::Confirm { command, sha256 } => {
                        this.plugins.asking = Some(Asking::Command {
                            profile: shown_profile,
                            change: asked,
                            command,
                            sha256,
                        });
                    }
                }
                cx.notify();
            });
        });
        self.plugins.running = Some((words, task));
        cx.notify();
    }

    fn add_marketplace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.plugins.market.read(cx).value().trim().to_string();
        if source.is_empty() || self.plugins.running.is_some() {
            return;
        }
        self.plugins
            .market
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.change_plugins(Change::AddMarketplace(source), None, cx);
    }

    pub(super) fn plugins_page(&self, cx: &mut Context<Self>) -> Div {
        let ui_state = &self.plugins;
        let default_name = language::text(cx, "settings.profiles.default_name");
        let names: Vec<String> = ui_state
            .profiles
            .iter()
            .map(|profile| profile.label(&default_name))
            .collect();
        let chosen = ui_state
            .profiles
            .iter()
            .position(|profile| profile.id == ui_state.profile);
        let busy = ui_state.running.is_some();
        let mut page = section_described(
            IconName::Puzzle,
            language::text(cx, "settings.nav.agents.plugins"),
            language::text(cx, "settings.plugins.description"),
        )
        .child(note(
            Tone::Info,
            language::text(cx, "settings.plugins.restart"),
        ))
        .when(names.len() > 1, |d| {
            d.child(setting(
                language::text(cx, "settings.plugins.profile"),
                None,
                ui::segmented(
                    "claude-plugins-profile",
                    &names,
                    chosen,
                    cx.listener(|this, index: &usize, _, cx| {
                        this.choose_plugins_profile(*index, cx)
                    }),
                ),
            ))
        });
        page = match &ui_state.catalog {
            None => page.child(
                h_flex()
                    .py_3()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::muted()))
                    .child(language::text(cx, "settings.plugins.reading")),
            ),
            Some(Err(problem)) => page.child(unreadable(problem, cx)),
            Some(Ok(catalog)) => self.plugin_lists(catalog, busy, cx, page),
        };
        page.when_some(ui_state.asking.clone(), |d, asking| {
            d.child(div().pt_2().child(asking_card(asking, cx)))
        })
        .when_some(ui_state.running.as_ref(), |d, (words, _)| {
            d.child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent()))
                    .child(format!("{words}…")),
            )
        })
        .when_some(ui_state.note.clone(), |d, (text, ok)| {
            d.child(
                div()
                    .pt_2()
                    .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
            )
        })
    }

    /// The installed plugins, the search and the marketplaces.
    fn plugin_lists(
        &self,
        catalog: &Catalog,
        busy: bool,
        cx: &mut Context<Self>,
        mut page: Div,
    ) -> Div {
        page = page.child(group_title(language::text(
            cx,
            "settings.plugins.installed",
        )));
        if let Some(problem) = &catalog.plugins_problem {
            page = page.child(unreadable(problem, cx));
        } else if catalog.installed.is_empty() {
            page = page.child(empty(language::text(cx, "settings.plugins.none_installed")));
        }
        for (index, plugin) in catalog.installed.iter().enumerate() {
            let (name, market) = plugins::split_id(&plugin.id);
            let hint = match &plugin.version {
                Some(version) => format!("{market} · {version}"),
                None => market.to_string(),
            };
            let (toggle, remove) = (plugin.id.clone(), plugin.id.clone());
            let enabled = plugin.enabled;
            page = page.child(setting(
                name.to_string(),
                Some(hint.into()),
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(switch(
                        ("claude-plugin-enabled", index),
                        enabled,
                        cx.listener(move |this, _: &bool, _, cx| {
                            let change = if enabled {
                                Change::Disable(toggle.clone())
                            } else {
                                Change::Enable(toggle.clone())
                            };
                            this.change_plugins(change, None, cx);
                        }),
                    ))
                    .child(
                        ActionButton::new(("claude-plugin-uninstall", index))
                            .xsmall()
                            .secondary()
                            .icon(Icon::new(IconName::Trash))
                            .tooltip(language::text(cx, "settings.plugins.uninstall"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change_plugins(Change::Uninstall(remove.clone()), None, cx)
                            })),
                    ),
            ));
        }

        page = page
            .child(group_title(language::text(cx, "settings.plugins.find")))
            .child(
                ui::field()
                    .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
                    .child(Input::new(&self.plugins.search).appearance(false).small()),
            );
        let query = self.plugins.search.read(cx).value().to_string();
        let found = plugins::search(catalog, &query);
        if !query.trim().is_empty() && found.is_empty() {
            page = page.child(empty(language::text(cx, "settings.plugins.none_found")));
        }
        for (index, plugin) in found.into_iter().enumerate() {
            let (name, market) = plugins::split_id(&plugin.id);
            let id = plugin.id.clone();
            let hint = if plugin.description.is_empty() {
                market.to_string()
            } else {
                format!("{market} · {}", plugin.description)
            };
            page = page.child(found_row(
                name.to_string(),
                hint,
                h_flex()
                    .gap_2()
                    .items_center()
                    .when_some(plugin.installs, |d, installs| {
                        d.child(ui::chip(
                            format!(
                                "{installs} {}",
                                language::text(cx, "settings.plugins.installs")
                            ),
                            ui::muted(),
                        ))
                    })
                    .child(
                        ActionButton::new(("claude-plugin-install", index))
                            .small()
                            .primary()
                            .icon(Icon::new(IconName::ArrowDown))
                            .label(language::text(cx, "settings.plugins.install"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change_plugins(Change::Install(id.clone()), None, cx)
                            })),
                    ),
            ));
        }

        page = page.child(group_title(language::text(
            cx,
            "settings.plugins.marketplaces",
        )));
        for (index, market) in catalog.marketplaces.iter().enumerate() {
            let name = market.name.clone();
            page = page.child(setting(
                market.name.clone(),
                Some(market.source.clone().into()),
                ActionButton::new(("claude-plugin-market-remove", index))
                    .xsmall()
                    .secondary()
                    .icon(Icon::new(IconName::Trash))
                    .tooltip(language::text(cx, "settings.plugins.market_remove"))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.plugins.asking = Some(Asking::RemoveMarketplace(name.clone()));
                        cx.notify();
                    })),
            ));
        }
        page.child(
            h_flex()
                .pt_3()
                .gap_2()
                .child(
                    ui::field()
                        .flex_1()
                        .min_w_0()
                        .child(Icon::new(IconName::Plus).small().text_color(ui::faint()))
                        .child(Input::new(&self.plugins.market).appearance(false).small()),
                )
                .child(
                    ActionButton::new("claude-plugin-market-add")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Plus))
                        .label(language::text(cx, "settings.plugins.market_add"))
                        .disabled(busy)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.add_marketplace(window, cx)),
                        ),
                ),
        )
    }
}

/// A change in words, while it runs.
fn describe(change: &Change, cx: &App) -> String {
    let (key, what) = match change {
        Change::Install(id) => ("settings.plugins.installing", id),
        Change::Uninstall(id) => ("settings.plugins.uninstalling", id),
        Change::Enable(id) => ("settings.plugins.enabling", id),
        Change::Disable(id) => ("settings.plugins.disabling", id),
        Change::AddMarketplace(source) => ("settings.plugins.adding_market", source),
        Change::RemoveMarketplace(name) => ("settings.plugins.removing_market", name),
    };
    format!("{} {what}", language::text(cx, key))
}

/// Asks before a marketplace's command runs or a marketplace is removed.
fn asking_card(asking: Asking, cx: &mut Context<SettingsView>) -> Div {
    let (title, detail, command, accept_key) = match &asking {
        Asking::Command {
            change, command, ..
        } => {
            let id = match change {
                Change::Install(id) => id.clone(),
                _ => String::new(),
            };
            (
                format!(
                    "{} {id}",
                    language::text(cx, "settings.plugins.command_title")
                ),
                language::text(cx, "settings.plugins.command_detail"),
                Some(command.clone()),
                "settings.plugins.command_accept",
            )
        }
        Asking::RemoveMarketplace(name) => (
            format!(
                "{} {name}",
                language::text(cx, "settings.plugins.market_remove_title")
            ),
            language::text(cx, "settings.plugins.market_remove_detail"),
            None,
            "settings.plugins.market_remove",
        ),
    };
    ui::well_box()
        .px_3()
        .py_2()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::fg())
                .child(title),
        )
        .child(div().text_xs().text_color(ui::muted()).child(detail))
        .children(command.map(|command| {
            div()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(ui::surface())
                .text_size(ui::code_rems(12.))
                .font_family(ui::mono())
                .text_color(ui::fg())
                .child(command)
        }))
        .child(
            h_flex()
                .gap_2()
                .child(
                    ActionButton::new("claude-plugin-ask-accept")
                        .small()
                        .danger()
                        .label(language::text(cx, accept_key))
                        .on_click(cx.listener(move |this, _, _, cx| match asking.clone() {
                            // Accepted only for the profile it was offered for.
                            Asking::Command {
                                profile,
                                change,
                                sha256,
                                ..
                            } => {
                                if profile == this.plugins.profile {
                                    this.change_plugins(change, Some(sha256), cx)
                                } else {
                                    this.plugins.asking = None;
                                    cx.notify();
                                }
                            }
                            Asking::RemoveMarketplace(name) => {
                                this.change_plugins(Change::RemoveMarketplace(name), None, cx)
                            }
                        })),
                )
                .child(
                    ActionButton::new("claude-plugin-ask-cancel")
                        .small()
                        .ghost()
                        .label(language::text(cx, "settings.profiles.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.plugins.asking = None;
                            cx.notify();
                        })),
                ),
        )
}

/// A problem, in words.
fn problem_text(problem: &Problem, cx: &App) -> String {
    match problem {
        Problem::Missing => language::text(cx, "settings.models.claude.not_installed"),
        Problem::NoAnswer => language::text(cx, "settings.plugins.no_answer"),
        Problem::Unsafe => language::text(cx, "settings.plugins.unsafe_value"),
        Problem::Said(text) if text.trim().is_empty() => {
            language::text(cx, "settings.plugins.no_reason")
        }
        Problem::Said(text) => text.clone(),
    }
}

/// Why a list could not be read, with a way to read it again.
fn unreadable(problem: &Problem, cx: &mut Context<SettingsView>) -> Div {
    v_flex()
        .pt_2()
        .gap_2()
        .child(note(
            Tone::Danger,
            format!(
                "{} {}",
                language::text(cx, "settings.plugins.unreadable"),
                problem_text(problem, cx)
            ),
        ))
        .child(
            h_flex().child(
                ActionButton::new("claude-plugins-read-again")
                    .small()
                    .secondary()
                    .icon(Icon::new(IconName::RefreshCw))
                    .label(language::text(cx, "settings.plugins.read_again"))
                    .on_click(cx.listener(|this, _, _, cx| this.read_plugins(cx))),
            ),
        )
}

fn group_title(text: String) -> Div {
    div()
        .pt_4()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::muted())
        .child(text)
}

/// A search result: its name and at most two lines of what it does, its
/// install button on the right.
fn found_row(name: String, hint: String, control: impl IntoElement) -> Div {
    h_flex()
        .w_full()
        .py_3()
        .gap_x_4()
        .gap_y_2()
        .flex_wrap()
        .items_center()
        .justify_between()
        .border_t_1()
        .border_color(ui::border().opacity(0.5))
        .child(
            v_flex()
                .flex_1()
                .min_w(rems(180. / 16.))
                .gap_0p5()
                .child(div().text_sm().text_color(ui::fg()).child(name))
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .line_clamp(2)
                        .child(hint),
                ),
        )
        .child(div().flex_none().max_w_full().child(control))
}

fn empty(text: String) -> Div {
    div().py_2().text_xs().text_color(ui::muted()).child(text)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_change_is_worded() {
        let catalog = gentle_core::locale::Catalog::builtin();
        for key in [
            "settings.plugins.installing",
            "settings.plugins.uninstalling",
            "settings.plugins.enabling",
            "settings.plugins.disabling",
            "settings.plugins.adding_market",
            "settings.plugins.removing_market",
            "settings.plugins.command_title",
            "settings.plugins.command_detail",
            "settings.plugins.command_accept",
            "settings.plugins.market_remove_title",
            "settings.plugins.market_remove_detail",
        ] {
            for language in ["en", "es"] {
                assert_ne!(catalog.text(language, key), key, "{key} in {language}");
            }
        }
    }
}
