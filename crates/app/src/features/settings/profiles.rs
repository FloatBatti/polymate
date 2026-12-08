//! Configuration › Agents › Claude profiles: the profiles in the app's data
//! folder (`claude_profile`), each its own Claude Code stack. Lists them with
//! their sign-in, creates, renames and removes them, and signs one in through
//! a terminal that carries its folders. Only offered while Claude Code is
//! the engine.

use std::collections::HashMap;

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::claude::{ClaudeAuth, describe_auth, profile_auth_status};
use super::layout::{Tone, note, section_described};
use super::{SettingsEvent, SettingsView};
use crate::features::claude_profile::{
    self, DEFAULT,
    store::{self, Listed},
};
use crate::shared::{language, ui};

/// The Claude profiles page's state.
pub(super) struct ProfilesUi {
    /// The profiles, as last read.
    list: Vec<Listed>,
    /// Each profile's sign-in by id, once checked (`None` inside: no
    /// readable answer).
    auth: HashMap<String, Option<ClaudeAuth>>,
    /// The sign-in checks running.
    checks: Vec<Task<()>>,
    /// The last change's outcome: its text and whether it went well.
    note: Option<(String, bool)>,
    /// The new profile's name.
    new_name: Entity<InputState>,
    _new_name: Subscription,
    /// The profile being renamed, with its field.
    renaming: Option<Renaming>,
    /// The profile whose removal waits for confirmation.
    removing: Option<String>,
    /// The profile the user's Claude Code conversations are being brought
    /// into, and that import.
    importing: Option<(String, Task<()>)>,
}

struct Renaming {
    id: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl ProfilesUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let new_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "settings.profiles.new_placeholder"))
        });
        let subscription = cx.subscribe_in(
            &new_name,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.create_profile(window, cx);
                }
            },
        );
        Self {
            list: Vec::new(),
            auth: HashMap::new(),
            checks: Vec::new(),
            note: None,
            new_name,
            _new_name: subscription,
            renaming: None,
            removing: None,
            importing: None,
        }
    }

    /// The new-profile field's prompt in the interface language.
    pub(super) fn refresh_placeholder(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let prompt = language::text(cx, "settings.profiles.new_placeholder");
        self.new_name
            .update(cx, |state, cx| state.set_placeholder(prompt, window, cx));
    }
}

impl SettingsView {
    /// Opening the page reads the profiles and checks each one's sign-in.
    pub(super) fn profiles_opened(&mut self, cx: &mut Context<Self>) {
        self.profiles.auth.clear();
        self.profiles.checks.clear();
        self.reload_profiles();
        let ids = self.profiles.list.iter().map(|p| p.id.clone()).collect();
        self.check_profiles(ids, cx);
    }

    fn reload_profiles(&mut self) {
        self.profiles.list = claude_profile::profiles_dir()
            .map(|profiles| store::list(&profiles))
            .unwrap_or_default();
    }

    /// `claude auth status` for each of `ids`, one after another off the
    /// interface's thread, shown as each answers.
    fn check_profiles(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            for id in ids {
                let Some(profile) = claude_profile::engine_profile(&id) else {
                    continue;
                };
                let auth = cx
                    .background_executor()
                    .spawn(async move { profile_auth_status(&profile) })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    this.profiles.auth.insert(id, auth);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        });
        self.profiles.checks.push(task);
    }

    /// Bring the user's own Claude Code conversations (`~/.claude`) into
    /// profile `id`, then say what it did.
    fn import_conversations(&mut self, id: String, cx: &mut Context<Self>) {
        if self.profiles.importing.is_some() {
            return;
        }
        let (Some(profile), Some(from)) = (
            claude_profile::engine_profile(&id),
            claude_profile::import::source_config(),
        ) else {
            return;
        };
        self.profiles.note = Some((language::text(cx, "settings.profiles.import_running"), true));
        let task = cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let items = claude_profile::import::plan(&from, &profile);
                    claude_profile::import::run(&profile, &items, |_, _| {})
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.profiles.importing = None;
                let count = |key: &'static str, n: usize| {
                    language::text(cx, key).replace("{}", &n.to_string())
                };
                let mut text = count("sessions.claude.import.done", outcome.copied);
                if outcome.kept > 0 {
                    text = format!(
                        "{text} {}",
                        count("sessions.claude.import.kept", outcome.kept)
                    );
                }
                if outcome.failed > 0 {
                    text = format!(
                        "{text} {}",
                        count("sessions.claude.import.failed", outcome.failed)
                    );
                }
                if let Some(error) = &outcome.error {
                    text = format!("{text} ({error})");
                }
                this.profiles.note = Some((text, outcome.failed == 0 && outcome.error.is_none()));
                cx.notify();
            });
        });
        self.profiles.importing = Some((id, task));
        cx.notify();
    }

    fn profiles_failed(&mut self, key: &'static str, error: impl std::fmt::Display, cx: &App) {
        self.profiles.note = Some((format!("{} {error}", language::text(cx, key)), false));
    }

    fn create_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.profiles.new_name.read(cx).value().to_string();
        if store::clean_name(&name).is_none() {
            self.profiles.note = Some((language::text(cx, "settings.profiles.name_needed"), false));
            cx.notify();
            return;
        }
        let Some(profiles) = claude_profile::profiles_dir() else {
            self.profiles_failed("settings.profiles.create_failed", "", cx);
            cx.notify();
            return;
        };
        match store::create(&profiles, &name) {
            Ok(created) => {
                self.profiles
                    .new_name
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.profiles.note = Some((
                    format!(
                        "{} {}",
                        language::text(cx, "settings.profiles.created"),
                        created.name
                    ),
                    true,
                ));
                self.reload_profiles();
                self.check_profiles(vec![created.id], cx);
            }
            Err(error) => self.profiles_failed("settings.profiles.create_failed", error, cx),
        }
        cx.notify();
    }

    fn start_rename(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(name, window, cx);
            state
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.save_rename(cx);
            }
        });
        self.profiles.removing = None;
        self.profiles.renaming = Some(Renaming {
            id,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn save_rename(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = self.profiles.renaming.as_ref() else {
            return;
        };
        let name = renaming.input.read(cx).value().to_string();
        if store::clean_name(&name).is_none() {
            self.profiles.note = Some((language::text(cx, "settings.profiles.name_needed"), false));
            cx.notify();
            return;
        }
        let id = renaming.id.clone();
        let result = match claude_profile::profiles_dir() {
            Some(profiles) => store::rename(&profiles, &id, &name),
            None => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
        };
        match result {
            Ok(()) => {
                self.profiles.renaming = None;
                self.profiles.note = Some((language::text(cx, "settings.profiles.renamed"), true));
                self.reload_profiles();
            }
            Err(error) => self.profiles_failed("settings.profiles.rename_failed", error, cx),
        }
        cx.notify();
    }

    /// The confirmation's answer: move the profile's folder away, or not.
    fn answer_remove(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        let Some(id) = self.profiles.removing.take() else {
            return;
        };
        if confirmed {
            let result = match (
                claude_profile::profiles_dir(),
                claude_profile::removed_dir(),
            ) {
                (Some(profiles), Some(removed)) => store::remove(&profiles, &removed, &id),
                _ => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
            };
            match result {
                Ok(moved) => {
                    self.profiles.auth.remove(&id);
                    self.profiles.note = Some((
                        format!(
                            "{} {}",
                            language::text(cx, "settings.profiles.removed"),
                            moved.display()
                        ),
                        true,
                    ));
                    self.reload_profiles();
                    cx.emit(SettingsEvent::ProfileRemoved(id));
                }
                Err(error) => self.profiles_failed("settings.profiles.remove_failed", error, cx),
            }
        }
        cx.notify();
    }

    pub(super) fn profiles_page(&self, cx: &mut Context<Self>) -> Div {
        let head = section_described(
            IconName::Users,
            language::text(cx, "settings.nav.agents.profiles"),
            language::text(cx, "settings.profiles.description"),
        );
        let ui_state = &self.profiles;
        let mut list = v_flex().pt_2();
        for (index, profile) in ui_state.list.iter().enumerate() {
            list = list.child(self.profile_row(index, profile, cx));
        }
        head.child(note(
            Tone::Info,
            language::text(cx, "settings.profiles.explain"),
        ))
        .child(list)
        .when_some(ui_state.removing.as_ref(), |d, id| {
            let name = ui_state
                .list
                .iter()
                .find(|profile| &profile.id == id)
                .map(|profile| profile.name.clone())
                .unwrap_or_else(|| id.clone());
            d.child(div().pt_2().child(remove_confirm_card(name, cx)))
        })
        .child(
            h_flex()
                .pt_3()
                .gap_2()
                .child(
                    ui::field()
                        .flex_1()
                        .min_w_0()
                        .child(Icon::new(IconName::Plus).small().text_color(ui::faint()))
                        .child(Input::new(&ui_state.new_name).appearance(false).small()),
                )
                .child(
                    ActionButton::new("claude-profile-create")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Plus))
                        .label(language::text(cx, "settings.profiles.create"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.create_profile(window, cx)),
                        ),
                ),
        )
        .when_some(ui_state.note.clone(), |d, (text, ok)| {
            d.child(
                div()
                    .pt_2()
                    .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
            )
        })
    }

    /// One profile: its name, id and sign-in, and what can be done with it.
    fn profile_row(&self, index: usize, profile: &Listed, cx: &mut Context<Self>) -> Div {
        let default_name = language::text(cx, "settings.profiles.default_name");
        let name = profile.label(&default_name);
        let renaming = self
            .profiles
            .renaming
            .as_ref()
            .filter(|renaming| renaming.id == profile.id);
        let status = match self.profiles.auth.get(&profile.id) {
            None => h_flex()
                .gap_2()
                .text_xs()
                .text_color(ui::muted())
                .child(Spinner::new().xsmall().color(ui::muted()))
                .child(language::text(cx, "settings.models.claude.checking")),
            Some(auth) => {
                let auth = auth.clone().unwrap_or(ClaudeAuth::NoAnswer);
                let color = if matches!(auth, ClaudeAuth::SignedIn(_)) {
                    ui::success()
                } else {
                    ui::muted()
                };
                h_flex()
                    .text_xs()
                    .text_color(color)
                    .child(describe_auth(&auth, cx))
            }
        };
        let identity = match renaming {
            Some(renaming) => h_flex()
                .gap_2()
                .child(
                    ui::field()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&renaming.input).appearance(false).small()),
                )
                .child(
                    ActionButton::new(("claude-profile-rename-save", index))
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Check))
                        .label(language::text(cx, "settings.profiles.save"))
                        .on_click(cx.listener(|this, _, _, cx| this.save_rename(cx))),
                )
                .child(
                    ActionButton::new(("claude-profile-rename-cancel", index))
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::X))
                        .tooltip(language::text(cx, "settings.profiles.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.profiles.renaming = None;
                            cx.notify();
                        })),
                ),
            None => h_flex()
                .gap_2()
                .items_baseline()
                .child(div().text_sm().text_color(ui::fg()).child(name.clone()))
                .child(
                    div()
                        .text_size(ui::code_rems(11.))
                        .font_family(ui::mono())
                        .text_color(ui::faint())
                        .child(profile.id.clone()),
                ),
        };
        let sign_in = profile.id.clone();
        let import = profile.id.clone();
        let importing = self
            .profiles
            .importing
            .as_ref()
            .is_some_and(|(id, _)| *id == profile.id);
        let (rename, rename_name) = (profile.id.clone(), name);
        let remove = profile.id.clone();
        h_flex()
            .w_full()
            .py_2()
            .gap_3()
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
                    .child(identity)
                    .child(status),
            )
            .when(renaming.is_none(), |row| {
                row.child(
                    h_flex()
                        .gap_1()
                        .child(
                            ActionButton::new(("claude-profile-sign-in", index))
                                .secondary()
                                .small()
                                .icon(Icon::new(IconName::LogIn))
                                .label(language::text(cx, "settings.profiles.sign_in"))
                                .tooltip(language::text(cx, "settings.profiles.sign_in_tooltip"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(SettingsEvent::SignInProfile(sign_in.clone()))
                                })),
                        )
                        .child(
                            ActionButton::new(("claude-profile-import", index))
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::Download))
                                .loading(importing)
                                .tooltip(language::text(cx, "settings.profiles.import_tooltip"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.import_conversations(import.clone(), cx)
                                })),
                        )
                        .child(
                            ActionButton::new(("claude-profile-rename", index))
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::Pencil))
                                .tooltip(language::text(cx, "settings.profiles.rename"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.start_rename(
                                        rename.clone(),
                                        rename_name.clone(),
                                        window,
                                        cx,
                                    )
                                })),
                        )
                        .when(profile.id != DEFAULT, |d| {
                            d.child(
                                ActionButton::new(("claude-profile-remove", index))
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Trash))
                                    .tooltip(language::text(cx, "settings.profiles.remove"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.profiles.renaming = None;
                                        this.profiles.removing = Some(remove.clone());
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
    }
}

/// Asks before a profile's folder is moved out of the list.
fn remove_confirm_card(name: String, cx: &mut Context<SettingsView>) -> Div {
    let title = format!(
        "{} {name}",
        language::text(cx, "settings.profiles.remove_title")
    );
    v_flex()
        .gap_2()
        .p_3()
        .rounded_xl()
        .bg(ui::surface())
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::fg())
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .whitespace_normal()
                .child(language::text(cx, "settings.profiles.remove_body")),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    ActionButton::new("claude-profile-remove-confirm")
                        .danger()
                        .small()
                        .icon(Icon::new(IconName::Trash))
                        .label(language::text(cx, "settings.profiles.remove"))
                        .on_click(cx.listener(|this, _, _, cx| this.answer_remove(true, cx))),
                )
                .child(
                    ActionButton::new("claude-profile-remove-cancel")
                        .secondary()
                        .small()
                        .label(language::text(cx, "settings.profiles.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.answer_remove(false, cx))),
                ),
        )
}
