//! Configuration › Agents › float-ai: the Claude Code setup float-ai keeps,
//! chosen and run from the app. The choices come from `float-ai api state`
//! and go back through `float-ai api save`; Install, Check and the updates
//! run float-ai with JSON events, shown as they arrive. The work itself is
//! `features::float_ai`.

use std::path::PathBuf;

use crate::shared::button::ActionButton;
use gentle_core::float_ai::{Action, CUSTOM_PRESET, Choices, Event, EventKind, State};
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, actions, note, row, section_described, setting, stacked, switch};
use crate::features::float_ai::{self, FloatAi, Missing};
use crate::shared::{language, ui};

/// Output lines kept on screen.
const LOG_KEEP: usize = 400;

/// Each subagent's model and effort pickers (ids must be static).
const MODEL_IDS: [&str; 12] = [
    "float-ai-model-0",
    "float-ai-model-1",
    "float-ai-model-2",
    "float-ai-model-3",
    "float-ai-model-4",
    "float-ai-model-5",
    "float-ai-model-6",
    "float-ai-model-7",
    "float-ai-model-8",
    "float-ai-model-9",
    "float-ai-model-10",
    "float-ai-model-11",
];
const EFFORT_IDS: [&str; 12] = [
    "float-ai-effort-0",
    "float-ai-effort-1",
    "float-ai-effort-2",
    "float-ai-effort-3",
    "float-ai-effort-4",
    "float-ai-effort-5",
    "float-ai-effort-6",
    "float-ai-effort-7",
    "float-ai-effort-8",
    "float-ai-effort-9",
    "float-ai-effort-10",
    "float-ai-effort-11",
];

#[derive(Default)]
pub(super) struct FloatAiUi {
    /// float-ai and PowerShell 7 on this machine, once looked for.
    found: Option<Result<FloatAi, Missing>>,
    /// `api state`'s answer, or why it failed.
    state: Option<Result<State, String>>,
    /// The choices as edited here; `None` until something changes.
    draft: Option<Choices>,
    /// Whether the choices are this workspace's folder's, not the machine's.
    project: bool,
    loading: bool,
    saving: bool,
    /// The action running, by its label.
    job: Option<String>,
    log: Vec<Event>,
    /// The last save's or action's outcome: its text and whether it went well.
    note: Option<(String, bool)>,
    task: Option<Task<()>>,
}

impl FloatAiUi {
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
}

impl SettingsView {
    fn float_ai_project(&self) -> Option<PathBuf> {
        self.float_ai.project.then(|| self.cwd.clone())
    }

    /// Looks for float-ai (the first time) and reads its state.
    pub(super) fn load_float_ai(&mut self, cx: &mut Context<Self>) {
        if self.float_ai.busy() {
            return;
        }
        self.float_ai.loading = true;
        let project = self.float_ai_project();
        let language = language::code(cx);
        let found = self.float_ai.found.clone();
        self.float_ai.task = Some(cx.spawn(async move |this, cx| {
            let (found, state) = cx
                .background_executor()
                .spawn(async move {
                    let found = match found {
                        Some(Ok(found)) => Ok(found),
                        _ => float_ai::locate(),
                    };
                    let state = found
                        .as_ref()
                        .ok()
                        .map(|f| f.state(project.as_deref(), &language));
                    (found, state)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.float_ai;
                ui.loading = false;
                ui.found = Some(found);
                ui.state = state;
                ui.draft = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Opening the page reads float-ai's state the first time.
    pub(super) fn float_ai_opened(&mut self, cx: &mut Context<Self>) {
        if self.float_ai.state.is_none() && !self.float_ai.busy() {
            self.load_float_ai(cx);
        }
    }

    fn edit_float_ai(&mut self, edit: impl FnOnce(&mut Choices, &State), cx: &mut Context<Self>) {
        let Some(state) = self.float_ai.state().cloned() else {
            return;
        };
        let draft = self
            .float_ai
            .draft
            .get_or_insert_with(|| state.choices.clone());
        edit(draft, &state);
        self.float_ai.note = None;
        cx.notify();
    }

    fn save_float_ai(&mut self, cx: &mut Context<Self>) {
        let (Some(Ok(found)), Some(draft)) = (&self.float_ai.found, &self.float_ai.draft) else {
            return;
        };
        if self.float_ai.busy() {
            return;
        }
        let (found, draft) = (found.clone(), draft.clone());
        let project = self.float_ai_project();
        let language = language::code(cx);
        self.float_ai.saving = true;
        self.float_ai.task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { found.save(&draft, project.as_deref(), &language) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.float_ai.saving = false;
                this.float_ai.note = Some(match result {
                    Ok(_) => (language::text(cx, "settings.float_ai.saved"), true),
                    Err(error) => (
                        format!(
                            "{} {error}",
                            language::text(cx, "settings.float_ai.save_failed")
                        ),
                        false,
                    ),
                });
                this.load_float_ai(cx);
            });
        }));
        cx.notify();
    }

    fn run_float_ai(&mut self, action: Action, label: String, cx: &mut Context<Self>) {
        let Some(Ok(found)) = self.float_ai.found.clone() else {
            return;
        };
        if self.float_ai.busy() {
            return;
        }
        self.float_ai.job = Some(label.clone());
        self.float_ai.log.clear();
        self.float_ai.note = None;
        let project = self.float_ai_project();
        let language = language::code(cx);
        let reload = action.changes_state();
        let (tx, rx) = async_channel::unbounded::<Event>();
        self.float_ai.task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                let send = move |event: Event| {
                    let _ = tx.send_blocking(event);
                };
                found.run(&action, project.as_deref(), &language, &send)
            });
            while let Ok(event) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    let log = &mut this.float_ai.log;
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
                this.float_ai.job = None;
                this.float_ai.note = Some(match result {
                    Ok(()) => (
                        format!(
                            "{label}: {}",
                            language::text(cx, "settings.float_ai.finished")
                        ),
                        true,
                    ),
                    Err(error) => (
                        format!(
                            "{label}: {} ({error})",
                            language::text(cx, "settings.float_ai.failed")
                        ),
                        false,
                    ),
                });
                if reload {
                    this.load_float_ai(cx);
                } else {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn float_ai_page(&self, cx: &mut Context<Self>) -> Div {
        let ui = &self.float_ai;
        let head = section_described(
            IconName::Wrench,
            "float-ai",
            language::text(cx, "settings.float_ai.description"),
        );
        match &ui.found {
            None => return head.child(looking(cx)),
            Some(Err(missing)) => {
                let key = match missing {
                    Missing::Script => "settings.float_ai.missing_script",
                    Missing::Pwsh => "settings.float_ai.missing_pwsh",
                };
                return head
                    .child(note(Tone::Warning, language::text(cx, key)))
                    .child(actions().mt_3().child(self.float_ai_button(
                        "float-ai-retry",
                        IconName::RefreshCw,
                        language::text(cx, "settings.float_ai.check_again"),
                        cx,
                        |this, cx| {
                            this.float_ai.found = None;
                            this.load_float_ai(cx);
                        },
                    )))
                    .child(
                        actions().mt_2().child(
                            ActionButton::new("float-ai-docs")
                                .small()
                                .secondary()
                                .icon(Icon::new(IconName::ExternalLink))
                                .label(language::text(cx, "settings.float_ai.get_it"))
                                .on_click(|_, _, cx| {
                                    cx.open_url("https://github.com/FloatBatti/float-ai")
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
                        format!(
                            "{} {error}",
                            language::text(cx, "settings.float_ai.read_failed")
                        ),
                    ))
                    .child(actions().mt_3().child(self.float_ai_button(
                        "float-ai-retry",
                        IconName::RefreshCw,
                        language::text(cx, "settings.float_ai.check_again"),
                        cx,
                        |this, cx| this.load_float_ai(cx),
                    )));
            }
            None => return head.child(looking(cx)),
        };
        v_flex()
            .gap_3()
            .child(self.float_ai_overview(head, state, cx))
            .child(self.float_ai_choices(state, cx))
            .child(self.float_ai_models(state, cx))
    }

    fn float_ai_button(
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
            .disabled(self.float_ai.busy())
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
    }

    /// Version, scope, updates, the actions and their output.
    fn float_ai_overview(&self, head: Div, state: &State, cx: &mut Context<Self>) -> Div {
        let ui = &self.float_ai;
        let updates = &state.updates;
        let scopes = vec![
            language::text(cx, "settings.float_ai.scope_global"),
            language::text(cx, "settings.float_ai.scope_project"),
        ];
        let tools = updates.tools().to_vec();
        let skills = updates.skills().to_vec();
        let mut chips = h_flex().gap_2().flex_wrap();
        match updates.float_ai {
            Some(0) => {
                chips = chips.child(ui::chip(
                    language::text(cx, "settings.float_ai.up_to_date"),
                    ui::success(),
                ))
            }
            Some(_) => {
                chips = chips.child(ui::chip(
                    language::text(cx, "settings.float_ai.update_available"),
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
                    language::text(cx, "settings.float_ai.skill_chip")
                ),
                ui::warning(),
            ));
        }
        head.child(row(
            language::text(cx, "settings.float_ai.version"),
            if state.version.is_empty() {
                "—".to_string()
            } else {
                state.version.clone()
            },
        ))
        .child(setting(
            language::text(cx, "settings.float_ai.scope"),
            Some(state.scope.label.clone().into()),
            ui::segmented(
                "float-ai-scope",
                &scopes,
                Some(usize::from(ui.project)),
                cx.listener(|this, index: &usize, _, cx| {
                    let project = *index == 1;
                    if this.float_ai.project != project && !this.float_ai.busy() {
                        this.float_ai.project = project;
                        this.load_float_ai(cx);
                    }
                }),
            ),
        ))
        .child(chips.pt_2())
        .child(
            actions()
                .mt_3()
                .child(
                    ActionButton::new("float-ai-install")
                        .small()
                        .primary()
                        .icon(Icon::new(IconName::ArrowDown))
                        .label(language::text(cx, "settings.float_ai.install"))
                        .tooltip(language::text(cx, "settings.float_ai.install_tooltip"))
                        .disabled(ui.busy() || ui.edited())
                        .on_click(cx.listener(|this, _, _, cx| {
                            let label = language::text(cx, "settings.float_ai.install");
                            this.run_float_ai(Action::Install, label, cx)
                        })),
                )
                .child(
                    self.float_ai_button(
                        "float-ai-doctor",
                        IconName::ListChecks,
                        language::text(cx, "settings.float_ai.doctor"),
                        cx,
                        |this, cx| {
                            let label = language::text(cx, "settings.float_ai.doctor");
                            this.run_float_ai(Action::Doctor, label, cx)
                        },
                    )
                    .tooltip(language::text(cx, "settings.float_ai.doctor_tooltip")),
                )
                .when(updates.float_ai_behind(), |d| {
                    d.child(self.float_ai_button(
                        "float-ai-upgrade",
                        IconName::Rocket,
                        language::text(cx, "settings.float_ai.upgrade"),
                        cx,
                        |this, cx| {
                            let label = language::text(cx, "settings.float_ai.upgrade");
                            this.run_float_ai(Action::Upgrade, label, cx)
                        },
                    ))
                })
                .when(!tools.is_empty(), |d| {
                    let tools = tools.clone();
                    d.child(self.float_ai_button(
                        "float-ai-tools",
                        IconName::Package,
                        language::text(cx, "settings.float_ai.update_tools"),
                        cx,
                        move |this, cx| {
                            let label = language::text(cx, "settings.float_ai.update_tools");
                            this.run_float_ai(Action::UpdateTools(tools.clone()), label, cx)
                        },
                    ))
                })
                .when(!skills.is_empty(), |d| {
                    let skills = skills.clone();
                    d.child(self.float_ai_button(
                        "float-ai-skills",
                        IconName::Sparkles,
                        language::text(cx, "settings.float_ai.update_skills"),
                        cx,
                        move |this, cx| {
                            let label = language::text(cx, "settings.float_ai.update_skills");
                            this.run_float_ai(Action::UpdateSkills(skills.clone()), label, cx)
                        },
                    ))
                })
                .child(self.float_ai_button(
                    "float-ai-check-updates",
                    IconName::CloudDownload,
                    language::text(cx, "settings.float_ai.check_updates"),
                    cx,
                    |this, cx| {
                        let label = language::text(cx, "settings.float_ai.check_updates");
                        this.run_float_ai(Action::CheckUpdates, label, cx)
                    },
                ))
                .child(self.float_ai_button(
                    "float-ai-refresh",
                    IconName::RefreshCw,
                    language::text(cx, "settings.float_ai.check_again"),
                    cx,
                    |this, cx| this.load_float_ai(cx),
                )),
        )
        .when(ui.edited(), |d| {
            d.child(div().pt_2().child(note(
                Tone::Info,
                language::text(cx, "settings.float_ai.save_first"),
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
        .when(!ui.log.is_empty(), |d| d.child(log_view(&ui.log)))
        .when_some(ui.note.clone(), |d, (text, ok)| {
            d.child(
                div()
                    .pt_2()
                    .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
            )
        })
    }

    /// Persona, answers, permissions, components, plugins and skills.
    fn float_ai_choices(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let ui = &self.float_ai;
        let Some(choices) = ui.choices().cloned() else {
            return div();
        };
        let options = &state.options;
        let single = |id: &'static str,
                      title: &'static str,
                      list: &[gentle_core::float_ai::Choice],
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
                            this.edit_float_ai(|choices, _| pick(choices, value), cx);
                        }
                    }),
                ),
            )
        };
        let mut section = section_described(
            IconName::Settings2,
            language::text(cx, "settings.float_ai.choices"),
            language::text(cx, "settings.float_ai.choices_description"),
        )
        .child(single(
            "float-ai-persona",
            "settings.float_ai.persona",
            &options.personas,
            &choices.persona,
            |c, v| c.persona = v,
            cx,
        ))
        .child(single(
            "float-ai-verbosity",
            "settings.float_ai.verbosity",
            &options.verbosity,
            &choices.verbosity,
            |c, v| c.verbosity = v,
            cx,
        ))
        .child(single(
            "float-ai-permissions",
            "settings.float_ai.permissions",
            &options.permissions,
            &choices.permissions,
            |c, v| c.permissions = v,
            cx,
        ));

        section = section.child(group_title(language::text(
            cx,
            "settings.float_ai.components",
        )));
        let all_components: Vec<String> =
            options.components.iter().map(|c| c.value.clone()).collect();
        for (index, component) in options.components.iter().enumerate() {
            let value = component.value.clone();
            let all = all_components.clone();
            section = section.child(setting(
                component.label.clone(),
                Some(component.detail.clone().into()),
                switch(
                    ("float-ai-component", index),
                    choices.components.contains(&component.value),
                    cx.listener(move |this, _: &bool, _, cx| {
                        let (value, all) = (value.clone(), all.clone());
                        this.edit_float_ai(
                            move |c, _| Choices::toggle(&mut c.components, &value, &all),
                            cx,
                        );
                    }),
                ),
            ));
        }

        section = section.child(group_title(language::text(cx, "settings.float_ai.plugins")));
        for (index, plugin) in options.plugins.iter().enumerate() {
            let id = plugin.id.clone();
            section = section.child(setting(
                plugin.name.clone(),
                Some(plugin.source.clone().into()),
                switch(
                    ("float-ai-plugin", index),
                    choices.plugins.contains(&plugin.id),
                    cx.listener(move |this, _: &bool, _, cx| {
                        let id = id.clone();
                        this.edit_float_ai(
                            move |c, s| {
                                Choices::toggle(&mut c.plugins, &id, &s.choices.all_plugins)
                            },
                            cx,
                        );
                    }),
                ),
            ));
        }

        section = section.child(group_title(language::text(cx, "settings.float_ai.skills")));
        for (index, skill) in options.skills.iter().enumerate() {
            let name = skill.name.clone();
            section = section.child(setting(
                skill.name.clone(),
                Some(skill.description.clone().into()),
                switch(
                    ("float-ai-skill", index),
                    choices.skills.contains(&skill.name),
                    cx.listener(move |this, _: &bool, _, cx| {
                        let name = name.clone();
                        this.edit_float_ai(
                            move |c, s| {
                                Choices::toggle(&mut c.skills, &name, &s.choices.all_skills)
                            },
                            cx,
                        );
                    }),
                ),
            ));
        }
        section.child(self.float_ai_save_row(cx))
    }

    /// The subagents' model preset and, for the custom one, each agent's
    /// model and effort.
    fn float_ai_models(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let Some(choices) = self.float_ai.choices().cloned() else {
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
            language::text(cx, "settings.float_ai.models"),
            language::text(cx, "settings.float_ai.models_description"),
        )
        .child(stacked(
            language::text(cx, "settings.float_ai.preset"),
            hint,
            ui::segmented(
                "float-ai-preset",
                &names,
                selected,
                cx.listener(move |this, index: &usize, _, cx| {
                    if let Some(preset) = picks.get(*index).cloned() {
                        this.edit_float_ai(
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
                                this.edit_float_ai(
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
                                    this.edit_float_ai(
                                        move |c, _| set_model(c, &agent, None, Some(effort)),
                                        cx,
                                    );
                                }
                            }),
                        ))
                    }),
            ));
        }
        section.child(self.float_ai_save_row(cx))
    }

    fn float_ai_save_row(&self, cx: &mut Context<Self>) -> Div {
        let ui = &self.float_ai;
        actions()
            .mt_3()
            .when(ui.edited(), |d| {
                d.child(self.float_ai_button(
                    "float-ai-discard",
                    IconName::Undo2,
                    language::text(cx, "settings.float_ai.discard"),
                    cx,
                    |this, cx| {
                        this.float_ai.draft = None;
                        cx.notify();
                    },
                ))
            })
            .child(
                ActionButton::new("float-ai-save")
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Save))
                    .label(language::text(cx, "settings.float_ai.save"))
                    .disabled(!ui.edited() || ui.busy())
                    .on_click(cx.listener(|this, _, _, cx| this.save_float_ai(cx))),
            )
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

fn looking(cx: &App) -> Div {
    h_flex()
        .gap_2()
        .text_xs()
        .text_color(ui::muted())
        .child(Spinner::new().xsmall().color(ui::accent()))
        .child(language::text(cx, "settings.float_ai.looking"))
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

/// The action's output, one line per event, colored by kind.
fn log_view(log: &[Event]) -> impl IntoElement {
    ui::well_box()
        .id("float-ai-log")
        .mt_2()
        .px_3()
        .py_2()
        .gap_0p5()
        .max_h(rems(22.))
        .overflow_y_scroll()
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
