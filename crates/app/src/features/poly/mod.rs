//! Poly, the help assistant: a small chat over the workspace that answers
//! how to use Polymate and its best practices. It answers with the engine
//! of the tab in front (the one new tabs open on, with no tab), from the
//! documentation built into the app and a read-only snapshot of this
//! installation ([`snapshot`]). It has no tools, so it never changes
//! anything: it says what to click or run. A tab that follows another
//! machine's session counts as no tab: Poly runs on this computer. A
//! question runs until it is answered, stopped, or the screen closes.
//!
//! Its microphone starts [`live`] Poly, which does act, under its own rules,
//! and goes on after the screen closes.

pub mod ask;
pub mod live;
pub mod snapshot;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gentle_core::poly::Turn;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;

pub use ask::Engine;

pub enum PolyEvent {
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    Waiting,
    Said(String),
    Failed(String),
    /// The user stopped it.
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Exchange {
    question: String,
    answer: Answer,
}

pub struct PolyView {
    engine: Engine,
    exchanges: Vec<Exchange>,
    input: Entity<TextareaState>,
    scroll: ScrollHandle,
    /// The screen shows live Poly's conversation instead of the answers.
    live: bool,
    /// How many of its lines were drawn, to follow new ones.
    live_lines: usize,
    task: Option<Task<()>>,
    /// Stops the running question: set by Stop and when the screen goes.
    cancel: Arc<AtomicBool>,
    _subscriptions: Vec<Subscription>,
}

impl Drop for PolyView {
    /// However the screen closes, a running question's calls end with it.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

impl EventEmitter<PolyEvent> for PolyView {}

impl Focusable for PolyView {
    /// The question field.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl PolyView {
    pub fn new(engine: Engine, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder(language::text(cx, "poly.placeholder"))
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.submit(window, cx);
                }
            });
        Self {
            engine,
            exchanges: Vec::new(),
            input,
            scroll: ScrollHandle::new(),
            live: live::on(cx),
            live_lines: 0,
            task: None,
            cancel: Arc::new(AtomicBool::new(false)),
            _subscriptions: vec![subscription],
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.input.read(cx).value().trim().to_string();
        if question.is_empty() || self.task.is_some() {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value(String::new(), window, cx));
        self.live = live::on(cx);
        if self.live {
            live::typed(&question, cx);
            cx.notify();
            return;
        }
        let history = answered(&self.exchanges);
        self.exchanges.push(Exchange {
            question: question.clone(),
            answer: Answer::Waiting,
        });
        let engine = self.engine.clone();
        let name = engine_name(&engine);
        let failed = language::text(cx, "poly.failed");
        let failed_reason = language::text(cx, "poly.failed_reason");
        let missing = language::text(cx, "poly.missing").replace("{}", name);
        let no_answer = language::text(cx, "poly.no_answer");
        // Engine name, then the error.
        let not_started = language::text(cx, "poly.not_started").replacen("{}", name, 1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move {
                    let snapshot = snapshot::render(&gather(&engine));
                    ask::answer(&engine, &snapshot, &history, &question, &cancel)
                })
                .await;
            let answer = match reply {
                Ok(text) => Answer::Said(text),
                Err(ask::Failure::Missing) => Answer::Failed(missing),
                Err(ask::Failure::NoAnswer) => Answer::Failed(no_answer),
                Err(ask::Failure::NotStarted(error)) => {
                    Answer::Failed(not_started.replacen("{}", &error, 1))
                }
                Err(ask::Failure::Stopped) => Answer::Stopped,
                Err(ask::Failure::Failed(said)) if said.is_empty() => Answer::Failed(failed),
                Err(ask::Failure::Failed(said)) => {
                    Answer::Failed(failed_reason.replace("{}", &said))
                }
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(last) = this.exchanges.last_mut() {
                    last.answer = answer;
                }
                this.task = None;
                this.scroll.scroll_to_bottom();
                cx.notify();
            });
        }));
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// The microphone: start live Poly, or cut it.
    fn toggle_live(&mut self, cx: &mut Context<Self>) {
        if live::on(cx) {
            live::stop(cx);
        } else {
            self.live = true;
            self.live_lines = 0;
            live::start_from_screen(self.engine.clone(), cx);
        }
        cx.notify();
    }

    /// Stop the running question; it ends as stopped.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::SeqCst);
        cx.notify();
    }
}

/// The agent of the tab in front, as Poly needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontAgent {
    pub claude: bool,
    pub cwd: PathBuf,
    /// Its model (`provider/id`), if it reported one.
    pub model: Option<String>,
    /// Whether the tab follows another machine's session.
    pub remote: bool,
}

/// The engine Poly answers with: the front tab's agent's, else the one new
/// tabs open on (`new_tabs_claude`), from `cwd`. A remote front tab counts
/// as none: its agent and model run on the other machine, not here.
pub fn engine_for(front: Option<FrontAgent>, cwd: PathBuf, new_tabs_claude: bool) -> Engine {
    match front.filter(|front| !front.remote) {
        Some(FrontAgent {
            claude: true, cwd, ..
        }) => Engine::Claude { cwd },
        Some(FrontAgent { cwd, model, .. }) => Engine::Gentle { cwd, model },
        None if new_tabs_claude => Engine::Claude { cwd },
        None => Engine::Gentle { cwd, model: None },
    }
}

/// The earlier exchanges that got an answer, as the model is told them.
fn answered(exchanges: &[Exchange]) -> Vec<Turn> {
    exchanges
        .iter()
        .filter_map(|exchange| match &exchange.answer {
            Answer::Said(answer) => Some(Turn {
                question: exchange.question.clone(),
                answer: answer.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// The engine's name, as the screen says it.
fn engine_name(engine: &Engine) -> &'static str {
    match engine {
        Engine::Claude { .. } => "Claude Code",
        Engine::Gentle { .. } => "Gentle Shell",
    }
}

/// What Poly is told about this installation. Blocking: it reads a few
/// small files.
pub fn gather(engine: &Engine) -> snapshot::Facts {
    let cwd = match engine {
        Engine::Claude { cwd } | Engine::Gentle { cwd, .. } => cwd.clone(),
    };
    let profile = crate::features::claude_profile::for_folder(&cwd);
    let answering = match (engine, &profile) {
        (Engine::Claude { .. }, Some(profile)) => {
            format!("Claude Code, Claude profile \"{}\"", profile.id())
        }
        (
            Engine::Gentle {
                model: Some(model), ..
            },
            _,
        ) => format!("Gentle Shell, model {model}"),
        (engine, _) => engine_name(engine).to_string(),
    };
    snapshot::Facts {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        backend: crate::features::backend::saved().label(),
        new_tab_engine: if pi_rpc::Engine::for_new_tabs().is_claude() {
            "Claude Code".into()
        } else {
            "Gentle Shell".into()
        },
        answering,
        claude_dir: profile.map(|profile| profile.claude_dir()),
        gentle_prefix: gentle_prefix(),
        gentle_on_path: snapshot::on_path(&pi_rpc::child_path()),
        claude_program: pi_rpc::claude::program(),
    }
}

/// Gentle Shell's self-contained install, where the app looks for it.
fn gentle_prefix() -> Option<PathBuf> {
    let launcher = pi_rpc::bundled_launcher()?;
    let install = pi_rpc::bundled_install(&launcher)?;
    snapshot::prefix_of(&install.package).or_else(|| {
        launcher
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
    })
}

impl Render for PolyView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.task.is_some();
        let listening = live::on(cx);
        let cost = if listening {
            language::text(cx, "poly.live.cost")
        } else {
            language::text(cx, "poly.cost")
        }
        .replace("{}", engine_name(&self.engine));
        let said = if self.live {
            live::lines(cx)
        } else {
            Vec::new()
        };
        if said.len() != self.live_lines {
            self.live_lines = said.len();
            self.scroll.scroll_to_bottom();
        }
        let subtitle = language::text(cx, "poly.subtitle").replace("{}", engine_name(&self.engine));
        let rows: Vec<AnyElement> = if !said.is_empty() {
            said.into_iter().map(live::bar::line).collect()
        } else if self.exchanges.is_empty() || self.live {
            [
                language::text(cx, "poly.intro"),
                language::text(cx, "poly.live.intro").replace("{}", engine_name(&self.engine)),
                match live::talk_key(cx) {
                    Some(key) => language::text(cx, "poly.live.anywhere_key").replace("{}", key),
                    None => language::text(cx, "poly.live.anywhere"),
                },
            ]
            .into_iter()
            .map(|text| {
                div()
                    .text_sm()
                    .text_color(ui::muted())
                    .child(text)
                    .into_any_element()
            })
            .collect()
        } else {
            self.exchanges
                .iter()
                .enumerate()
                .flat_map(|(index, exchange)| {
                    let question = h_flex().justify_end().child(
                        div()
                            .max_w(rems(36.))
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .bg(ui::raised())
                            .text_sm()
                            .text_color(ui::fg())
                            .child(exchange.question.clone()),
                    );
                    let answer = match &exchange.answer {
                        Answer::Waiting => h_flex()
                            .gap_2()
                            .text_sm()
                            .text_color(ui::muted())
                            .child(Spinner::new().small().color(ui::accent()))
                            .child(language::text(cx, "poly.thinking"))
                            .into_any_element(),
                        Answer::Said(text) => div()
                            .text_sm()
                            .child(
                                TextView::markdown(
                                    SharedString::from(format!("poly-answer-{index}")),
                                    text.clone(),
                                )
                                .selectable(true)
                                .style(ui::prose_style())
                                .list_style(ui::prose_list_style()),
                            )
                            .into_any_element(),
                        Answer::Failed(text) => div()
                            .text_sm()
                            .text_color(ui::danger())
                            .child(text.clone())
                            .into_any_element(),
                        Answer::Stopped => div()
                            .text_sm()
                            .text_color(ui::muted())
                            .child(language::text(cx, "poly.stopped"))
                            .into_any_element(),
                    };
                    [question.into_any_element(), answer]
                })
                .collect()
        };
        let (backdrop, panel) = ui::workspace_screen(Some(760.));
        backdrop.occlude().child(ui::pop_in(
            "poly-screen",
            panel
                .w_full()
                .max_w(rems(760. / 16.))
                .child(
                    ui::screen_header()
                        .child(Icon::new(IconName::Bird).small().text_color(ui::accent()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(language::text(cx, "poly.title")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(subtitle),
                        )
                        .child(
                            ActionButton::new("poly-close")
                                .debug_selector(|| "poly-close".into())
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(PolyEvent::Close))),
                        ),
                )
                // The panel's height is its content's, up to the screen's:
                // the log shrinks inside it as a flex item, so it scrolls
                // once the conversation is taller than the screen (a
                // percentage height there would grow with it instead).
                .child(
                    v_flex()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(
                            v_flex()
                                .id("poly-log")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .px_4()
                                .py_3()
                                .gap_3()
                                .children(rows),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
                .when(listening, |panel| {
                    panel.child(
                        live::bar::status(cx)
                            .flex_none()
                            .px_4()
                            .py_2()
                            .border_t_1()
                            .border_color(ui::border()),
                    )
                })
                .child(
                    h_flex()
                        .flex_none()
                        .items_end()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .border_t_1()
                        .border_color(ui::border())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .bg(ui::well())
                                .border_1()
                                .border_color(ui::border())
                                .child(Textarea::new(&self.input).appearance(false).small()),
                        )
                        .child(
                            ActionButton::new("poly-live")
                                .debug_selector(|| "poly-live".into())
                                .small()
                                .tooltip(if listening {
                                    language::text(cx, "poly.live.stop_hint")
                                } else {
                                    language::text(cx, "poly.live.start")
                                })
                                .icon(if listening {
                                    Icon::new(IconName::Square).text_color(ui::danger())
                                } else {
                                    Icon::new(IconName::Mic)
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_live(cx))),
                        )
                        .child(if busy {
                            ActionButton::new("poly-stop")
                                .debug_selector(|| "poly-stop".into())
                                .small()
                                .tooltip(language::text(cx, "poly.stop"))
                                .icon(Icon::new(IconName::Square))
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                        } else {
                            ActionButton::new("poly-send")
                                .debug_selector(|| "poly-send".into())
                                .small()
                                .icon(Icon::new(IconName::ArrowUp))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                )
                        }),
                )
                .child(
                    // Every question is two model calls on the engine's
                    // plan or provider, so the screen says so.
                    div()
                        .flex_none()
                        .px_4()
                        .pb_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(cost),
                ),
        ))
    }
}

#[cfg(test)]
mod tests {
    /// The front tab's agent decides; with none in front, the engine new
    /// tabs open on, never another tab's.
    #[test]
    fn poly_answers_with_the_front_agent_else_the_new_tab_engine() {
        let folder = PathBuf::from("/work");
        let gentle = FrontAgent {
            claude: false,
            cwd: PathBuf::from("/tab"),
            model: Some("anthropic/x".into()),
            remote: false,
        };
        assert_eq!(
            engine_for(Some(gentle.clone()), folder.clone(), true),
            Engine::Gentle {
                cwd: PathBuf::from("/tab"),
                model: Some("anthropic/x".into())
            }
        );
        // A tab following another machine's session: its agent runs there,
        // so Poly answers with this computer's new-tab engine, no model.
        let remote = FrontAgent {
            remote: true,
            ..gentle.clone()
        };
        assert_eq!(
            engine_for(Some(remote.clone()), folder.clone(), true),
            Engine::Claude {
                cwd: folder.clone()
            }
        );
        assert_eq!(
            engine_for(Some(remote), folder.clone(), false),
            Engine::Gentle {
                cwd: folder.clone(),
                model: None
            }
        );
        let claude = FrontAgent {
            claude: true,
            ..gentle
        };
        assert_eq!(
            engine_for(Some(claude), folder.clone(), false),
            Engine::Claude {
                cwd: PathBuf::from("/tab")
            }
        );
        assert_eq!(
            engine_for(None, folder.clone(), true),
            Engine::Claude {
                cwd: folder.clone()
            }
        );
        assert_eq!(
            engine_for(None, folder.clone(), false),
            Engine::Gentle {
                cwd: folder,
                model: None
            }
        );
    }

    use std::path::PathBuf;

    use gentle_core::poly::Turn;

    use super::{Answer, Engine, Exchange, FrontAgent, answered, engine_for, engine_name};

    #[test]
    fn only_answered_exchanges_are_told_to_the_model() {
        let exchanges = [
            Exchange {
                question: "a".into(),
                answer: Answer::Said("one".into()),
            },
            Exchange {
                question: "b".into(),
                answer: Answer::Failed("no".into()),
            },
            Exchange {
                question: "c".into(),
                answer: Answer::Stopped,
            },
        ];
        let told = answered(&exchanges);
        assert_eq!(
            told,
            [Turn {
                question: "a".into(),
                answer: "one".into()
            }]
        );
        assert_eq!(
            engine_name(&Engine::Claude {
                cwd: PathBuf::new()
            }),
            "Claude Code"
        );
    }
}
