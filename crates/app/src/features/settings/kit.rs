//! Configuration › Agents › poly: the setup poly keeps for Claude Code
//! and Gentle Shell, chosen and run from the app. The choices come from `poly api state`
//! and go back through `poly api save`; Install, Check and the updates
//! run poly with JSON events, shown as they arrive. The work itself is
//! `features::kit`.

use std::path::{Path, PathBuf};

use crate::shared::button::ActionButton;
use gentle_core::kit::{
    Action, CUSTOM_PRESET, Choices, Event, EventKind, Installed, SkillOption, State,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, actions, note, row, section_described, setting, stacked, switch};
use crate::features::claude_profile::{self, Profile, store::Listed};
use crate::features::kit::{self, Kit, Missing};
use crate::shared::{language, ui};

/// Output lines kept on screen.
const LOG_KEEP: usize = 400;

/// The element ids of one Discard and Save row. Each section's row needs
/// its own: two buttons with one id share their click state, and the second
/// one's clicks are lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SaveRow {
    discard: &'static str,
    save: &'static str,
}

/// The row under "Your choices".
const CHOICES_ROW: SaveRow = SaveRow {
    discard: "poly-discard-choices",
    save: "poly-save-choices",
};

/// The row under the subagents' models.
const MODELS_ROW: SaveRow = SaveRow {
    discard: "poly-discard-models",
    save: "poly-save-models",
};

/// Each subagent's model and effort pickers (ids must be static).
const MODEL_IDS: [&str; 12] = [
    "poly-model-0",
    "poly-model-1",
    "poly-model-2",
    "poly-model-3",
    "poly-model-4",
    "poly-model-5",
    "poly-model-6",
    "poly-model-7",
    "poly-model-8",
    "poly-model-9",
    "poly-model-10",
    "poly-model-11",
];
const EFFORT_IDS: [&str; 12] = [
    "poly-effort-0",
    "poly-effort-1",
    "poly-effort-2",
    "poly-effort-3",
    "poly-effort-4",
    "poly-effort-5",
    "poly-effort-6",
    "poly-effort-7",
    "poly-effort-8",
    "poly-effort-9",
    "poly-effort-10",
    "poly-effort-11",
];

#[derive(Default)]
pub(super) struct KitUi {
    /// poly and PowerShell 7 on this machine, once looked for.
    found: Option<Result<Kit, Missing>>,
    /// `api state`'s answer, or why it failed.
    state: Option<Result<State, String>>,
    /// The choices as edited here; `None` until something changes.
    draft: Option<Choices>,
    /// Whether the choices are this workspace's folder's, not the machine's.
    project: bool,
    /// The Claude profile the page sets up, by id, whatever the engine;
    /// until chosen here, the one of the workspace's folder
    /// (`claude_profile::kit_folder_profile`).
    profile: Option<String>,
    /// The profiles to choose from, whatever the engine.
    profiles: Vec<Listed>,
    loading: bool,
    saving: bool,
    /// The action running, by its label.
    job: Option<String>,
    log: Vec<Event>,
    /// Keeps the log at its newest line while an action runs.
    log_scroll: ScrollHandle,
    /// The last action's outcome, under the actions: its text and tone.
    note: Option<(String, Tone)>,
    /// The last save's outcome, beside Save: the button sits far below the
    /// actions, so its answer is shown where it was pressed.
    saved: Option<(String, bool)>,
    task: Option<Task<()>>,
}

impl KitUi {
    fn busy(&self) -> bool {
        self.loading || self.saving || self.job.is_some()
    }

    fn state(&self) -> Option<&State> {
        self.state.as_ref().and_then(|s| s.as_ref().ok())
    }

    /// The choices on screen: the draft, else the saved ones.
    fn choices(&self) -> Option<&Choices> {
        self.draft
            .as_ref()
            .or_else(|| self.state().map(|s| &s.choices))
    }

    fn edited(&self) -> bool {
        match (&self.draft, self.state()) {
            (Some(draft), Some(state)) => draft != &state.choices,
            _ => false,
        }
    }

    /// A save ended with `outcome`; the last action's note stays.
    fn finish_save(&mut self, outcome: (String, bool)) {
        self.saving = false;
        self.saved = Some(outcome);
    }

    /// Something new was edited or started: earlier outcomes no longer apply.
    fn forget_outcomes(&mut self) {
        self.note = None;
        self.saved = None;
    }
}

impl SettingsView {
    fn kit_project(&self) -> Option<PathBuf> {
        self.kit.project.then(|| self.cwd.clone())
    }

    /// The profile the page sets up, the workspace folder's until another
    /// one is chosen here, or when the one chosen here was removed since.
    fn kit_profile(&mut self) -> Option<String> {
        self.kit.profile = kept_profile(self.kit.profile.take(), profile_exists);
        if self.kit.profile.is_none() {
            let folder = claude_profile::kit_folder_profile(&self.cwd);
            self.kit.profile = initial_profile(None, folder.as_ref());
        }
        self.kit.profile.clone()
    }

    /// Set up profile `id` instead: its state is read again.
    fn choose_kit_profile(&mut self, id: String, cx: &mut Context<Self>) {
        if self.kit.profile.as_deref() == Some(id.as_str()) || self.kit.busy() {
            return;
        }
        self.kit.profile = Some(id);
        self.kit.forget_outcomes();
        self.kit.log.clear();
        self.load_kit(cx);
    }

    /// Looks for poly (the first time) and reads its state.
    pub(super) fn load_kit(&mut self, cx: &mut Context<Self>) {
        if self.kit.busy() {
            return;
        }
        self.kit.loading = true;
        let project = self.kit_project();
        let profile = self.kit_profile();
        let language = language::code(cx);
        let found = self.kit.found.clone();
        let no_profile = language::text(cx, "settings.kit.no_profile");
        self.kit.task = Some(cx.spawn(async move |this, cx| {
            let (found, state, profiles) = cx
                .background_executor()
                .spawn(async move {
                    let found = match found {
                        Some(Ok(found)) => Ok(found),
                        _ => kit::locate(),
                    }
                    .map(|found| with_profile(found, profile.as_deref()));
                    let state = found.as_ref().ok().map(|f| {
                        if profile_ready(f) {
                            f.state(project.as_deref(), &language)
                        } else {
                            Err(no_profile)
                        }
                    });
                    (found, state, kit_profiles())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.kit;
                ui.loading = false;
                ui.found = Some(found);
                ui.state = state;
                ui.profiles = profiles;
                ui.draft = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Opening the page reads poly's state the first time, and the
    /// profiles every time: some may have been made or removed on the
    /// Profiles page since. A removed one chosen here gives way to the
    /// workspace folder's, whose state is read.
    pub(super) fn kit_opened(&mut self, cx: &mut Context<Self>) {
        self.kit.profiles = kit_profiles();
        if self.kit.busy() {
            return;
        }
        let chosen = self.kit.profile.clone();
        let changed = chosen.is_some() && self.kit_profile() != chosen;
        if self.kit.state.is_none() || changed {
            self.load_kit(cx);
        }
    }

    /// Whether `found` may run: never without a profile, whatever the
    /// engine (it would set up `~/.claude`); else the page says so.
    fn kit_may_run(&mut self, found: &Kit, cx: &mut Context<Self>) -> bool {
        if profile_ready(found) {
            return true;
        }
        self.kit.note = Some((language::text(cx, "settings.kit.no_profile"), Tone::Danger));
        cx.notify();
        false
    }

    fn edit_kit(&mut self, edit: impl FnOnce(&mut Choices, &State), cx: &mut Context<Self>) {
        let Some(state) = self.kit.state().cloned() else {
            return;
        };
        let draft = self.kit.draft.get_or_insert_with(|| state.choices.clone());
        edit(draft, &state);
        self.kit.forget_outcomes();
        cx.notify();
    }

    fn save_kit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(Ok(found)), Some(draft)) = (&self.kit.found, &self.kit.draft) else {
            return;
        };
        if self.kit.busy() {
            return;
        }
        let found = with_profile(found.clone(), self.kit.profile.as_deref());
        let draft = draft.clone();
        if !self.kit_may_run(&found, cx) {
            return;
        }
        let project = self.kit_project();
        let language = language::code(cx);
        self.kit.saving = true;
        self.kit.saved = None;
        self.kit.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { found.save(&draft, project.as_deref(), &language) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let outcome = match result {
                    Ok(_) => (language::text(cx, "settings.kit.saved"), true),
                    Err(error) => (
                        format!("{} {error}", language::text(cx, "settings.kit.save_failed")),
                        false,
                    ),
                };
                let toast = if outcome.1 {
                    Notification::success(outcome.0.clone())
                } else {
                    Notification::warning(outcome.0.clone())
                };
                window.push_notification(toast, cx);
                this.kit.finish_save(outcome);
                this.load_kit(cx);
            });
        }));
        cx.notify();
    }

    fn run_kit(&mut self, action: Action, label: String, cx: &mut Context<Self>) {
        let Some(Ok(found)) = self.kit.found.clone() else {
            return;
        };
        if self.kit.busy() {
            return;
        }
        let found = with_profile(found, self.kit.profile.as_deref());
        if !self.kit_may_run(&found, cx) {
            return;
        }
        self.kit.job = Some(label.clone());
        self.kit.log.clear();
        self.kit.forget_outcomes();
        let project = self.kit_project();
        let language = language::code(cx);
        let reload = action.changes_state();
        let check = matches!(action, Action::Doctor);
        let (tx, rx) = async_channel::unbounded::<Event>();
        self.kit.task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                let send = move |event: Event| {
                    let _ = tx.send_blocking(event);
                };
                found.run(&action, project.as_deref(), &language, &send)
            });
            // A check's differences, counted apart from the log, which keeps
            // only its last lines.
            let mut differences = 0;
            while let Ok(event) = rx.recv().await {
                if event.kind == EventKind::Drift {
                    differences += 1;
                }
                let alive = this.update(cx, |this, cx| {
                    this.kit.log_scroll.scroll_to_bottom();
                    let log = &mut this.kit.log;
                    log.push(event);
                    let extra = log.len().saturating_sub(LOG_KEEP);
                    log.drain(..extra);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                this.kit.job = None;
                this.kit.log_scroll.scroll_to_bottom();
                let words = NoteWords {
                    finished: language::text(cx, "settings.kit.finished"),
                    failed: language::text(cx, "settings.kit.failed"),
                    differences: language::text(cx, "settings.kit.differences"),
                };
                this.kit.note = Some(action_note(&label, check, &result, differences, &words));
                if reload {
                    this.load_kit(cx);
                } else {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn kit_page(&self, cx: &mut Context<Self>) -> Div {
        let ui = &self.kit;
        let head = section_described(
            IconName::Wrench,
            "poly",
            language::text(cx, "settings.kit.description"),
        )
        .when_some(self.kit_profile_picker(cx), |head, picker| {
            head.child(picker)
        });
        match &ui.found {
            None => return head.child(looking(cx)),
            Some(Err(missing)) => {
                let key = match missing {
                    Missing::Script => "settings.kit.missing_script",
                    Missing::Pwsh => "settings.kit.missing_pwsh",
                };
                return head
                    .child(note(Tone::Warning, language::text(cx, key)))
                    .child(actions().mt_3().child(self.kit_button(
                        "poly-retry",
                        IconName::RefreshCw,
                        language::text(cx, "settings.kit.check_again"),
                        cx,
                        |this, cx| {
                            this.kit.found = None;
                            this.load_kit(cx);
                        },
                    )))
                    .child(
                        actions().mt_2().child(
                            ActionButton::new("poly-docs")
                                .small()
                                .secondary()
                                .icon(Icon::new(IconName::ExternalLink))
                                .label(language::text(cx, "settings.kit.get_it"))
                                .on_click(|_, _, cx| {
                                    cx.open_url("https://learn.microsoft.com/powershell/scripting/install/installing-powershell")
                                }),
                        ),
                    );
            }
            Some(Ok(_)) => {}
        }
        let state = match &ui.state {
            Some(Ok(state)) => state,
            Some(Err(error)) => {
                return head
                    .child(note(
                        Tone::Danger,
                        format!("{} {error}", language::text(cx, "settings.kit.read_failed")),
                    ))
                    .child(
                        actions()
                            .mt_3()
                            // A folder the kit refuses (the home folder, say)
                            // must not trap the page in this folder's scope.
                            .when(ui.project, |row| {
                                row.child(self.kit_button(
                                    "poly-scope-global",
                                    IconName::Globe,
                                    language::text(cx, "settings.kit.scope_global"),
                                    cx,
                                    |this, cx| {
                                        this.kit.project = false;
                                        this.load_kit(cx);
                                    },
                                ))
                            })
                            .child(self.kit_button(
                                "poly-retry",
                                IconName::RefreshCw,
                                language::text(cx, "settings.kit.check_again"),
                                cx,
                                |this, cx| this.load_kit(cx),
                            )),
                    );
            }
            None => return head.child(looking(cx)),
        };
        v_flex()
            .gap_3()
            .child(self.kit_overview(head, state, cx))
            .child(self.kit_choices(state, cx))
            .child(self.kit_models(state, cx))
    }

    /// Which Claude profile the page sets up, and the others to switch to.
    fn kit_profile_picker(&self, cx: &mut Context<Self>) -> Option<Div> {
        let ui = &self.kit;
        if ui.profiles.is_empty() {
            return None;
        }
        let default_name = language::text(cx, "settings.profiles.default_name");
        let labels: Vec<String> = ui
            .profiles
            .iter()
            .map(|profile| profile.label(&default_name))
            .collect();
        let ids: Vec<String> = ui.profiles.iter().map(|p| p.id.clone()).collect();
        let selected = ui
            .profile
            .as_ref()
            .and_then(|id| ids.iter().position(|candidate| candidate == id));
        Some(setting(
            language::text(cx, "settings.kit.profile"),
            Some(language::text(cx, "settings.kit.profile_hint").into()),
            ui::segmented(
                "poly-profile",
                &labels,
                selected,
                cx.listener(move |this, index: &usize, _, cx| {
                    if let Some(id) = ids.get(*index) {
                        this.choose_kit_profile(id.clone(), cx);
                    }
                }),
            ),
        ))
    }

    fn kit_button(
        &self,
        id: &'static str,
        icon: IconName,
        label: String,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> ActionButton {
        ActionButton::new(id)
            .small()
            .secondary()
            .icon(Icon::new(icon))
            .label(label)
            .disabled(self.kit.busy())
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
    }

    /// Version, scope, updates, the actions and their output.
    fn kit_overview(&self, head: Div, state: &State, cx: &mut Context<Self>) -> Div {
        let ui = &self.kit;
        let updates = &state.updates;
        let scopes = vec![
            language::text(cx, "settings.kit.scope_global"),
            language::text(cx, "settings.kit.scope_project"),
        ];
        let tools = updates.tools().to_vec();
        let skills = updates.skills().to_vec();
        let mut chips = h_flex().gap_2().flex_wrap();
        match updates.kit {
            Some(0) => {
                chips = chips.child(ui::chip(
                    language::text(cx, "settings.kit.up_to_date"),
                    ui::success(),
                ))
            }
            Some(_) => {
                chips = chips.child(ui::chip(
                    language::text(cx, "settings.kit.update_available"),
                    ui::warning(),
                ))
            }
            None => {}
        }
        for tool in &tools {
            chips = chips.child(ui::chip(format!("★ {tool}"), ui::warning()));
        }
        for skill in &skills {
            chips = chips.child(ui::chip(
                format!(
                    "★ {} {skill}",
                    language::text(cx, "settings.kit.skill_chip")
                ),
                ui::warning(),
            ));
        }
        head.child(row(
            language::text(cx, "settings.kit.version"),
            if state.version.is_empty() {
                "—".to_string()
            } else {
                state.version.clone()
            },
        ))
        .child(setting(
            language::text(cx, "settings.kit.scope"),
            Some(state.scope.label.clone().into()),
            ui::segmented(
                "poly-scope",
                &scopes,
                Some(usize::from(ui.project)),
                cx.listener(|this, index: &usize, _, cx| {
                    let project = *index == 1;
                    if this.kit.project != project && !this.kit.busy() {
                        this.kit.project = project;
                        this.load_kit(cx);
                    }
                }),
            ),
        ))
        .child(chips.pt_2())
        .child(
            actions()
                .mt_3()
                .child(
                    ActionButton::new("poly-install")
                        .small()
                        .primary()
                        .icon(Icon::new(IconName::ArrowDown))
                        .label(language::text(cx, "settings.kit.install"))
                        .tooltip(language::text(cx, "settings.kit.install_tooltip"))
                        .disabled(ui.busy() || ui.edited())
                        .on_click(cx.listener(|this, _, _, cx| {
                            let label = language::text(cx, "settings.kit.install");
                            this.run_kit(Action::Install, label, cx)
                        })),
                )
                .child(
                    self.kit_button(
                        "poly-doctor",
                        IconName::ListChecks,
                        language::text(cx, "settings.kit.doctor"),
                        cx,
                        |this, cx| {
                            let label = language::text(cx, "settings.kit.doctor");
                            this.run_kit(Action::Doctor, label, cx)
                        },
                    )
                    .tooltip(language::text(cx, "settings.kit.doctor_tooltip")),
                )
                // The kit that ships with the app updates with the app.
                .when(
                    updates.kit_behind() && !matches!(&ui.found, Some(Ok(found)) if found.bundled),
                    |d| {
                        d.child(self.kit_button(
                            "poly-upgrade",
                            IconName::Rocket,
                            language::text(cx, "settings.kit.upgrade"),
                            cx,
                            |this, cx| {
                                let label = language::text(cx, "settings.kit.upgrade");
                                this.run_kit(Action::Upgrade, label, cx)
                            },
                        ))
                    },
                )
                .when(!tools.is_empty(), |d| {
                    let tools = tools.clone();
                    d.child(self.kit_button(
                        "poly-tools",
                        IconName::Package,
                        language::text(cx, "settings.kit.update_tools"),
                        cx,
                        move |this, cx| {
                            let label = language::text(cx, "settings.kit.update_tools");
                            this.run_kit(Action::UpdateTools(tools.clone()), label, cx)
                        },
                    ))
                })
                .when(!skills.is_empty(), |d| {
                    let skills = skills.clone();
                    d.child(self.kit_button(
                        "poly-skills",
                        IconName::Sparkles,
                        language::text(cx, "settings.kit.update_skills"),
                        cx,
                        move |this, cx| {
                            let label = language::text(cx, "settings.kit.update_skills");
                            this.run_kit(Action::UpdateSkills(skills.clone()), label, cx)
                        },
                    ))
                })
                .child(self.kit_button(
                    "poly-check-updates",
                    IconName::CloudDownload,
                    language::text(cx, "settings.kit.check_updates"),
                    cx,
                    |this, cx| {
                        let label = language::text(cx, "settings.kit.check_updates");
                        this.run_kit(Action::CheckUpdates, label, cx)
                    },
                ))
                .child(self.kit_button(
                    "poly-refresh",
                    IconName::RefreshCw,
                    language::text(cx, "settings.kit.check_again"),
                    cx,
                    |this, cx| this.load_kit(cx),
                )),
        )
        .when(ui.edited(), |d| {
            d.child(div().pt_2().child(note(
                Tone::Info,
                language::text(cx, "settings.kit.save_first"),
            )))
        })
        .when(ui.loading || ui.saving, |d| {
            d.child(div().pt_2().child(looking(cx)))
        })
        .when_some(ui.job.clone(), |d, job| {
            d.child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent()))
                    .child(format!("{job}…")),
            )
        })
        .when(!ui.log.is_empty(), |d| {
            d.child(log_view(&ui.log, &ui.log_scroll))
        })
        .when_some(ui.note.clone(), |d, (text, tone)| {
            d.child(div().pt_2().child(note(tone, text)))
        })
    }

    /// Persona, answers, permissions, components, plugins and skills.
    fn kit_choices(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let ui = &self.kit;
        let Some(choices) = ui.choices().cloned() else {
            return div();
        };
        let options = &state.options;
        let single = |id: &'static str,
                      title: &'static str,
                      list: &[gentle_core::kit::Choice],
                      current: &str,
                      pick: fn(&mut Choices, String),
                      cx: &mut Context<Self>| {
            let labels: Vec<String> = list.iter().map(|c| c.label.clone()).collect();
            let values: Vec<String> = list.iter().map(|c| c.value.clone()).collect();
            let selected = values.iter().position(|v| v == current);
            let hint = selected.map(|i| SharedString::from(list[i].detail.clone()));
            stacked(
                language::text(cx, title),
                hint,
                ui::segmented(
                    id,
                    &labels,
                    selected,
                    cx.listener(move |this, index: &usize, _, cx| {
                        if let Some(value) = values.get(*index).cloned() {
                            this.edit_kit(|choices, _| pick(choices, value), cx);
                        }
                    }),
                ),
            )
        };
        let mut section = section_described(
            IconName::Settings2,
            language::text(cx, "settings.kit.choices"),
            language::text(cx, "settings.kit.choices_description"),
        )
        .child(single(
            "poly-persona",
            "settings.kit.persona",
            &options.personas,
            &choices.persona,
            |c, v| c.persona = v,
            cx,
        ))
        .child(single(
            "poly-verbosity",
            "settings.kit.verbosity",
            &options.verbosity,
            &choices.verbosity,
            |c, v| c.verbosity = v,
            cx,
        ))
        .child(single(
            "poly-permissions",
            "settings.kit.permissions",
            &options.permissions,
            &choices.permissions,
            |c, v| c.permissions = v,
            cx,
        ));

        section = section.child(group_title(language::text(cx, "settings.kit.components")));
        let all_components: Vec<String> =
            options.components.iter().map(|c| c.value.clone()).collect();
        for (index, component) in options.components.iter().enumerate() {
            let value = component.value.clone();
            let all = all_components.clone();
            section = section.child(setting(
                component.label.clone(),
                Some(component.detail.clone().into()),
                switch(
                    ("poly-component", index),
                    choices.components.contains(&component.value),
                    cx.listener(move |this, _: &bool, _, cx| {
                        let (value, all) = (value.clone(), all.clone());
                        this.edit_kit(
                            move |c, _| Choices::toggle(&mut c.components, &value, &all),
                            cx,
                        );
                    }),
                ),
            ));
        }

        section = section.child(group_title(language::text(cx, "settings.kit.plugins")));
        for (index, plugin) in options.plugins.iter().enumerate() {
            let id = plugin.id.clone();
            section = section.child(setting(
                plugin.name.clone(),
                Some(plugin.source.clone().into()),
                switch(
                    ("poly-plugin", index),
                    choices.plugins.contains(&plugin.id),
                    cx.listener(move |this, _: &bool, _, cx| {
                        let id = id.clone();
                        this.edit_kit(
                            move |c, s| {
                                Choices::toggle(&mut c.plugins, &id, &s.choices.all_plugins)
                            },
                            cx,
                        );
                    }),
                ),
            ));
        }

        let (poly, extras) = skill_groups(&options.skills);
        for (title, group) in [
            ("settings.kit.skills_poly", poly),
            ("settings.kit.skills_extras", extras),
        ] {
            if group.is_empty() {
                continue;
            }
            section = section.child(group_title(language::text(cx, title)));
            for (index, skill) in group {
                let name = skill.name.clone();
                let mut control = h_flex().gap_2().flex_wrap().items_center();
                for mark in skill_marks(skill) {
                    let color = match mark.good {
                        Some(true) => ui::success(),
                        Some(false) => ui::warning(),
                        None => ui::muted(),
                    };
                    let state = language::text(cx, mark.state);
                    let text = match mark.engine {
                        Some(engine) => format!("{} · {state}", language::text(cx, engine)),
                        None => state,
                    };
                    control = control.child(ui::chip(text, color));
                }
                section = section.child(setting(
                    skill.name.clone(),
                    Some(skill.description.clone().into()),
                    control.child(switch(
                        ("poly-skill", index),
                        choices.skills.contains(&skill.name),
                        cx.listener(move |this, _: &bool, _, cx| {
                            let name = name.clone();
                            this.edit_kit(
                                move |c, s| {
                                    Choices::toggle(&mut c.skills, &name, &s.choices.all_skills)
                                },
                                cx,
                            );
                        }),
                    )),
                ));
            }
        }
        section.child(self.kit_save_row(CHOICES_ROW, cx))
    }

    /// The subagents' model preset and, for the custom one, each agent's
    /// model and effort.
    fn kit_models(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let Some(choices) = self.kit.choices().cloned() else {
            return div();
        };
        let presets = &state.options.model_presets;
        let mut names: Vec<String> = presets.iter().map(|p| p.value.clone()).collect();
        if !names.iter().any(|n| n == CUSTOM_PRESET) {
            names.push(CUSTOM_PRESET.to_string());
        }
        let selected = names.iter().position(|n| n == &choices.model_preset);
        let hint = presets
            .iter()
            .find(|p| p.value == choices.model_preset)
            .map(|p| SharedString::from(p.detail.clone()));
        let picks = names.clone();
        let mut section = section_described(
            IconName::Bot,
            language::text(cx, "settings.kit.models"),
            language::text(cx, "settings.kit.models_description"),
        )
        .child(stacked(
            language::text(cx, "settings.kit.preset"),
            hint,
            ui::segmented(
                "poly-preset",
                &names,
                selected,
                cx.listener(move |this, index: &usize, _, cx| {
                    if let Some(preset) = picks.get(*index).cloned() {
                        this.edit_kit(
                            move |c, s| c.pick_preset(&preset, &s.options.model_presets),
                            cx,
                        );
                    }
                }),
            ),
        ));
        let custom = choices.model_preset == CUSTOM_PRESET;
        let models = state.options.models.clone();
        let efforts = state.options.efforts.clone();
        for (index, (agent, current)) in choices.models.iter().enumerate() {
            let label = if current.effort.is_empty() {
                current.model.clone()
            } else {
                format!("{} · {}", current.model, current.effort)
            };
            if !custom {
                section = section.child(row(agent.clone(), label));
                continue;
            }
            let model_labels = models.clone();
            let effort_labels: Vec<String> = efforts
                .iter()
                .map(|e| {
                    if e.is_empty() {
                        "—".to_string()
                    } else {
                        e.clone()
                    }
                })
                .collect();
            let (agent_m, agent_e) = (agent.clone(), agent.clone());
            let (models_m, efforts_e) = (models.clone(), efforts.clone());
            section = section.child(stacked(
                agent.clone(),
                None,
                v_flex()
                    .gap_2()
                    .child(ui::segmented(
                        MODEL_IDS[index % MODEL_IDS.len()],
                        &model_labels,
                        models.iter().position(|m| m == &current.model),
                        cx.listener(move |this, i: &usize, _, cx| {
                            let (agent, model) = (agent_m.clone(), models_m.get(*i).cloned());
                            if let Some(model) = model {
                                this.edit_kit(
                                    move |c, _| set_model(c, &agent, Some(model), None),
                                    cx,
                                );
                            }
                        }),
                    ))
                    .when(current.model != "haiku", |d| {
                        d.child(ui::segmented(
                            EFFORT_IDS[index % EFFORT_IDS.len()],
                            &effort_labels,
                            efforts.iter().position(|e| e == &current.effort),
                            cx.listener(move |this, i: &usize, _, cx| {
                                let (agent, effort) = (agent_e.clone(), efforts_e.get(*i).cloned());
                                if let Some(effort) = effort {
                                    this.edit_kit(
                                        move |c, _| set_model(c, &agent, None, Some(effort)),
                                        cx,
                                    );
                                }
                            }),
                        ))
                    }),
            ));
        }
        section.child(self.kit_save_row(MODELS_ROW, cx))
    }

    /// Discard and Save under a section; `ids` are the row's own (see
    /// [`SaveRow`]).
    fn kit_save_row(&self, ids: SaveRow, cx: &mut Context<Self>) -> Div {
        let ui = &self.kit;
        let buttons = actions()
            .when(ui.edited(), |d| {
                d.child(self.kit_button(
                    ids.discard,
                    IconName::Undo2,
                    language::text(cx, "settings.kit.discard"),
                    cx,
                    |this, cx| {
                        this.kit.draft = None;
                        this.kit.forget_outcomes();
                        cx.notify();
                    },
                ))
            })
            .child(
                ActionButton::new(ids.save)
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Save))
                    .label(language::text(cx, "settings.kit.save"))
                    .loading(ui.saving)
                    .disabled(!ui.edited() || ui.busy())
                    .on_click(cx.listener(|this, _, window, cx| this.save_kit(window, cx))),
            );
        v_flex()
            .mt_3()
            .gap_2()
            .child(buttons)
            .when_some(ui.saved.clone(), |d, (text, ok)| {
                d.child(
                    div()
                        .debug_selector(|| "kit-save-outcome".into())
                        .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
                )
            })
    }
}

/// Sets one agent's model or effort; haiku takes no effort.
fn set_model(choices: &mut Choices, agent: &str, model: Option<String>, effort: Option<String>) {
    let entry = choices.models.entry(agent.to_string()).or_default();
    if let Some(model) = model {
        entry.model = model;
    }
    if let Some(effort) = effort {
        entry.effort = effort;
    }
    if entry.model == "haiku" {
        entry.effort.clear();
    }
}

/// The profile the page opens on: the one chosen here, else the one of
/// the workspace's folder (none only without a data folder).
fn initial_profile(chosen: Option<String>, folder: Option<&Profile>) -> Option<String> {
    chosen.or_else(|| folder.map(|profile| profile.id().to_string()))
}

/// The profile chosen here, while it still exists (`exists`); `None` sends
/// the page back to the workspace folder's.
fn kept_profile(chosen: Option<String>, exists: impl Fn(&str) -> bool) -> Option<String> {
    chosen.filter(|id| exists(id))
}

/// Whether profile `id` is in the profiles folder (`store::exists`).
fn profile_exists(id: &str) -> bool {
    claude_profile::profiles_dir().is_some_and(|dir| claude_profile::store::exists(&dir, id))
}

/// The profiles to choose from, whatever the engine; none without a data
/// folder.
fn kit_profiles() -> Vec<Listed> {
    claude_profile::profiles_dir()
        .map(|dir| claude_profile::store::list(&dir))
        .unwrap_or_default()
}

/// `found` set to install into and keep the choices of profile `id`,
/// whatever the engine (`claude_profile::kit_profile`).
fn with_profile(found: Kit, id: Option<&str>) -> Kit {
    with_profile_in(found, id, claude_profile::profiles_dir().as_deref())
}

/// `with_profile` with the profiles folder given: nothing set without one,
/// without an id or for a removed profile.
fn with_profile_in(mut found: Kit, id: Option<&str>, profiles: Option<&Path>) -> Kit {
    found.profile = profiles
        .zip(id)
        .and_then(|(profiles, id)| claude_profile::existing(profiles, id));
    found
}

/// Whether `found` may run: only with a profile, whatever the engine, so
/// the kit never sets up `~/.claude` instead.
fn profile_ready(found: &Kit) -> bool {
    found.profile.is_some()
}

fn looking(cx: &App) -> Div {
    h_flex()
        .gap_2()
        .text_xs()
        .text_color(ui::muted())
        .child(Spinner::new().xsmall().color(ui::accent()))
        .child(language::text(cx, "settings.kit.looking"))
}

/// The kit's skills split in two, each with its index in the kit's list:
/// the ones that come with poly, then the catalog extras.
#[allow(clippy::type_complexity)]
fn skill_groups(
    skills: &[SkillOption],
) -> (Vec<(usize, &SkillOption)>, Vec<(usize, &SkillOption)>) {
    skills
        .iter()
        .enumerate()
        .partition(|(_, skill)| skill.comes_with_poly())
}

/// Where a skill is installed in one engine, as text keys: `good` is
/// `Some(true)` for there as it should be, `Some(false)` for there but not
/// as poly puts it, `None` for not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mark {
    /// `None` for the one mark of a skill installed everywhere it should be.
    engine: Option<&'static str>,
    state: &'static str,
    good: Option<bool>,
}

/// A skill's marks: one when it is installed as it should be in every
/// engine poly puts it in; else one per engine, Claude Code's first. None
/// for an engine poly does not put it in, nor from a kit that does not say.
fn skill_marks(skill: &SkillOption) -> Vec<Mark> {
    let Some(installed) = &skill.installed else {
        return Vec::new();
    };
    let marks: Vec<Mark> = [
        ("settings.kit.engine.claude", installed.claude),
        ("settings.kit.engine.gentle", installed.gentle),
    ]
    .into_iter()
    .filter_map(|(engine, state)| {
        let (state, good) = match state? {
            Installed::Ok => ("settings.kit.installed.ok", Some(true)),
            Installed::Builtin => ("settings.kit.installed.builtin", Some(true)),
            Installed::Outdated => ("settings.kit.installed.outdated", Some(false)),
            Installed::Untracked => ("settings.kit.installed.untracked", Some(false)),
            Installed::Missing => ("settings.kit.installed.missing", None),
            Installed::Unknown => ("settings.kit.installed.unknown", None),
        };
        Some(Mark {
            engine: Some(engine),
            state,
            good,
        })
    })
    .collect();
    // Installed as it should be everywhere: one mark says so.
    if !marks.is_empty() && marks.iter().all(|mark| mark.good == Some(true)) {
        return vec![Mark {
            engine: None,
            state: "settings.kit.installed.ok",
            good: Some(true),
        }];
    }
    marks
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

/// What an action's note says once it ends. A check (`doctor`) that ends
/// with exit 1 after reporting `differences` found them, which Install
/// brings in line: a warning, not a failure. Anything else that ends badly
/// failed.
struct NoteWords {
    finished: String,
    failed: String,
    /// With `{}` for the count.
    differences: String,
}

fn action_note(
    label: &str,
    check: bool,
    result: &Result<(), String>,
    differences: usize,
    words: &NoteWords,
) -> (String, Tone) {
    match result {
        Ok(()) => (format!("{label}: {}", words.finished), Tone::Success),
        Err(error) if check && differences > 0 && error == "exit 1" => (
            format!(
                "{label}: {}",
                words.differences.replace("{}", &differences.to_string())
            ),
            Tone::Warning,
        ),
        Err(error) => (format!("{label}: {} ({error})", words.failed), Tone::Danger),
    }
}

/// The action's output, one line per event, colored by kind, with a
/// scrollbar; `scroll` follows the newest line.
fn log_view(log: &[Event], scroll: &ScrollHandle) -> impl IntoElement {
    div()
        .relative()
        .mt_2()
        .child(log_lines(log, scroll))
        .vertical_scrollbar(scroll)
}

fn log_lines(log: &[Event], scroll: &ScrollHandle) -> impl IntoElement {
    ui::well_box()
        .id("poly-log")
        .px_3()
        .py_2()
        .gap_0p5()
        .max_h(rems(22.))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .text_xs()
        .font_family(ui::mono())
        .children(log.iter().map(|event| {
            let (mark, color) = match event.kind {
                EventKind::Section => ("◆", ui::accent()),
                EventKind::Step => ("·", ui::fg()),
                EventKind::Ok | EventKind::Done => ("✓", ui::success()),
                EventKind::Warn | EventKind::Drift | EventKind::Update => ("!", ui::warning()),
                EventKind::Error => ("✗", ui::danger()),
                EventKind::Note | EventKind::Say => (" ", ui::muted()),
                EventKind::Output | EventKind::Raw => (" ", ui::faint()),
            };
            let line = h_flex()
                .gap_2()
                .child(div().w(rems(0.8)).flex_none().text_color(color).child(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(color)
                        .child(event.text.clone()),
                );
            if event.kind == EventKind::Section {
                line.pt_2()
            } else {
                line
            }
        }))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        CHOICES_ROW, KitUi, MODELS_ROW, Mark, NoteWords, Tone, action_note, initial_profile,
        kept_profile, profile_ready, skill_groups, skill_marks, with_profile_in,
    };

    #[test]
    fn each_save_row_has_ids_of_its_own() {
        let ids = [
            CHOICES_ROW.discard,
            CHOICES_ROW.save,
            MODELS_ROW.discard,
            MODELS_ROW.save,
        ];
        for (i, id) in ids.iter().enumerate() {
            assert!(!ids[i + 1..].contains(id), "{id} is used twice");
        }
    }
    use crate::features::claude_profile::Profile;
    use crate::features::kit::Kit;
    use gentle_core::kit::{Installed, SkillInstalled, SkillOption};

    fn skill(name: &str, kind: &str, installed: Option<SkillInstalled>) -> SkillOption {
        SkillOption {
            name: name.into(),
            kind: kind.into(),
            installed,
            ..Default::default()
        }
    }

    /// The skills that come with poly first, then the catalog extras,
    /// each group in the kit's order.
    #[test]
    fn the_skills_that_come_with_poly_are_listed_apart_from_the_extras() {
        let skills = vec![
            skill("judgment-day", "repository", None),
            skill("anatomy", "catalog", None),
            skill("chained-pr", "repository", None),
            skill("brag", "catalog", None),
        ];
        let (poly, extras) = skill_groups(&skills);
        let names = |group: &[(usize, &SkillOption)]| {
            group
                .iter()
                .map(|(_, s)| s.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&poly), ["judgment-day", "chained-pr"]);
        assert_eq!(names(&extras), ["anatomy", "brag"]);
        assert_eq!(poly[1].0, 2, "each keeps its index for its switch");
    }

    /// A skill installed as it should be wherever poly puts it shows one
    /// mark; otherwise it shows where it is installed, engine by engine. An
    /// engine poly does not put it in shows nothing, and a kit that does
    /// not say shows no mark at all.
    #[test]
    fn a_skill_shows_where_it_is_installed() {
        let marks = |installed| skill_marks(&skill("x", "catalog", installed));
        let all_set = [Mark {
            engine: None,
            state: "settings.kit.installed.ok",
            good: Some(true),
        }];
        assert_eq!(
            marks(Some(SkillInstalled {
                claude: Some(Installed::Ok),
                gentle: Some(Installed::Builtin),
            })),
            all_set
        );
        assert_eq!(
            marks(Some(SkillInstalled {
                claude: Some(Installed::Ok),
                gentle: Some(Installed::Ok),
            })),
            all_set
        );
        assert_eq!(
            marks(Some(SkillInstalled {
                claude: Some(Installed::Ok),
                gentle: None,
            })),
            all_set
        );
        assert_eq!(
            marks(Some(SkillInstalled {
                claude: Some(Installed::Ok),
                gentle: Some(Installed::Missing),
            })),
            [
                Mark {
                    engine: Some("settings.kit.engine.claude"),
                    state: "settings.kit.installed.ok",
                    good: Some(true),
                },
                Mark {
                    engine: Some("settings.kit.engine.gentle"),
                    state: "settings.kit.installed.missing",
                    good: None,
                },
            ]
        );
        assert_eq!(
            marks(Some(SkillInstalled {
                claude: Some(Installed::Outdated),
                gentle: Some(Installed::Builtin),
            })),
            [
                Mark {
                    engine: Some("settings.kit.engine.claude"),
                    state: "settings.kit.installed.outdated",
                    good: Some(false),
                },
                Mark {
                    engine: Some("settings.kit.engine.gentle"),
                    state: "settings.kit.installed.builtin",
                    good: Some(true),
                },
            ]
        );
        let untracked = marks(Some(SkillInstalled {
            claude: Some(Installed::Untracked),
            gentle: None,
        }));
        assert_eq!(untracked.len(), 1);
        assert_eq!(untracked[0].state, "settings.kit.installed.untracked");
        assert_eq!(untracked[0].good, Some(false));
        assert!(marks(None).is_empty());
    }

    #[test]
    fn a_save_reports_beside_save_and_keeps_the_last_action_s_note() {
        let mut ui = KitUi {
            saving: true,
            note: Some(("Check: failed".into(), Tone::Danger)),
            ..KitUi::default()
        };
        ui.finish_save(("Choices saved.".into(), true));
        assert!(!ui.saving);
        assert_eq!(ui.saved, Some(("Choices saved.".to_string(), true)));
        assert_eq!(ui.note, Some(("Check: failed".to_string(), Tone::Danger)));
    }

    /// A check that finds differences says how many and that Install fixes
    /// them, as a warning; a check that breaks, or any other action that
    /// ends badly, still failed.
    #[test]
    fn a_check_with_differences_is_not_a_failure() {
        let words = NoteWords {
            finished: "finished.".into(),
            failed: "failed".into(),
            differences: "found {} difference(s); Install brings them in line.".into(),
        };
        let exit_1: Result<(), String> = Err("exit 1".into());
        assert_eq!(
            action_note("Check", true, &exit_1, 2, &words),
            (
                "Check: found 2 difference(s); Install brings them in line.".to_string(),
                Tone::Warning
            )
        );
        assert_eq!(
            action_note("Check", true, &Ok(()), 0, &words),
            ("Check: finished.".to_string(), Tone::Success)
        );
        // Exit 1 with nothing reported: the check itself broke.
        assert_eq!(
            action_note("Check", true, &exit_1, 0, &words),
            ("Check: failed (exit 1)".to_string(), Tone::Danger)
        );
        // Install never reports differences as its outcome.
        assert_eq!(
            action_note("Install", false, &exit_1, 3, &words),
            ("Install: failed (exit 1)".to_string(), Tone::Danger)
        );
        assert_eq!(
            action_note("Check", true, &Err("exit 2".into()), 3, &words).1,
            Tone::Danger
        );
    }

    #[test]
    fn a_new_edit_or_action_clears_both_outcomes() {
        let mut ui = KitUi {
            saved: Some(("Choices saved.".into(), true)),
            note: Some(("Check: done".into(), Tone::Success)),
            ..KitUi::default()
        };
        ui.forget_outcomes();
        assert_eq!(ui.saved, None);
        assert_eq!(ui.note, None);
    }

    #[test]
    fn the_page_opens_on_the_workspace_folder_s_profile_until_one_is_chosen() {
        let unity = Profile::at(Path::new("profiles"), "unity").unwrap();
        assert_eq!(
            initial_profile(None, Some(&unity)).as_deref(),
            Some("unity")
        );
        assert_eq!(
            initial_profile(Some("unreal".into()), Some(&unity)).as_deref(),
            Some("unreal")
        );
        // No data folder: no profile at all.
        assert_eq!(initial_profile(None, None), None);
    }

    #[test]
    fn whatever_the_engine_the_kit_gets_the_chosen_profile() {
        let profiles = std::env::temp_dir().join(format!("poly-kit-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profiles);
        std::fs::create_dir_all(profiles.join("unity")).unwrap();
        let kit = Kit {
            script: PathBuf::from("poly.ps1"),
            pwsh: PathBuf::from("pwsh"),
            bundled: true,
            profile: Profile::at(&profiles, "default"),
        };
        let with = |id: Option<&str>, dir: Option<&Path>| with_profile_in(kit.clone(), id, dir);
        assert_eq!(
            with(Some("unity"), Some(&profiles)).profile,
            Profile::at(&profiles, "unity")
        );
        assert_eq!(
            with(Some("default"), Some(&profiles)).profile,
            Profile::at(&profiles, "default")
        );
        // A removed profile, none chosen or no data folder: nothing is set,
        // and the page refuses to run (`profile_ready`).
        assert_eq!(with(Some("unreal"), Some(&profiles)).profile, None);
        assert_eq!(with(None, Some(&profiles)).profile, None);
        assert_eq!(with(Some("unity"), None).profile, None);
        let _ = std::fs::remove_dir_all(&profiles);
    }

    #[test]
    fn a_removed_profile_chosen_here_gives_way_to_the_folder_s() {
        let exists = |id: &str| id == "unity";
        assert_eq!(
            kept_profile(Some("unity".into()), exists).as_deref(),
            Some("unity")
        );
        assert_eq!(kept_profile(Some("unreal".into()), exists), None);
        assert_eq!(kept_profile(None, exists), None);
    }

    #[test]
    fn whatever_the_engine_the_kit_never_runs_without_a_profile() {
        let kit = |profile| Kit {
            script: PathBuf::from("poly.ps1"),
            pwsh: PathBuf::from("pwsh"),
            bundled: true,
            profile,
        };
        let unity = Profile::at(Path::new("profiles"), "unity");
        assert!(profile_ready(&kit(unity)));
        // Claude Code or Gentle Shell: without a profile the kit would set
        // up `~/.claude`, so it never runs.
        assert!(!profile_ready(&kit(None)));
    }
}
