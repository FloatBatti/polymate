//! Quitting (⌘Q / Ctrl+Q, the menu, the window's close button) asks first
//! when it would interrupt work ([`Running`]): agents at work or waiting
//! for an answer, subagents, background jobs, commands running in
//! terminals, unsaved files. An agent at work or waiting in this machine's
//! server keeps running without the app: the question says so, and where
//! to stop it. Otherwise the app quits at once, as before.
//!
//! Quitting from the server's icon (`remote::QuitAll`) stops the server too:
//! the icon already said which agents stop, so the app asks only about the
//! rest. A "no" leaves both as they are.
//!
//! Whichever way it quits from here, a tab a hand-off opened that still
//! waits for a new start of its agent first tells the tab it came from why
//! ([`Workspace::report_hand_offs_on_quit`]).

use crate::features::terminal::TerminalView;
use gentle_core::quit::Running;

use super::*;
use crate::shared::language;

/// The question, while it is `up`: another ⌘Q doesn't stack a second one,
/// and Quit from the icon changes the one there.
struct Asking {
    up: bool,
    question: Question,
}

#[derive(Clone)]
struct Question {
    description: String,
    ok: &'static str,
    variant: ButtonVariant,
    /// A yes stops this machine's server too.
    all: bool,
}

impl Global for Asking {}

impl Workspace {
    /// What quitting now would interrupt or lose, in every workspace.
    fn running_work(&self, cx: &App) -> Running {
        let mut running = Running::default();
        if self
            .floating_terminal
            .as_ref()
            .is_some_and(|float| float.view.read(cx).running_command())
        {
            running.terminals += 1;
        }
        for (id, pane) in &self.panes {
            if pane
                .item
                .unsaved
                .as_ref()
                .is_some_and(|unsaved| unsaved(cx))
            {
                running.unsaved += 1;
            }
            if let Ok(terminal) = pane.item.view.clone().downcast::<TerminalView>()
                && terminal.read(cx).running_command()
            {
                running.terminals += 1;
            }
            // A canvas's agent floats in it instead of being the pane's.
            let agent = pane.session.clone().or_else(|| {
                self.canvas_view(*id)
                    .and_then(|canvas| canvas.read(cx).agent_session())
            });
            if let Some(agent) = agent {
                let agent = agent.read(cx);
                let busy = agent.needs_you() || agent.is_running() || agent.is_running_shell();
                if agent.served().is_some() {
                    // It goes on in the server.
                    running.continuing += usize::from(busy);
                } else {
                    if agent.needs_you() {
                        running.agents_waiting += 1;
                    } else if busy {
                        running.agents_working += 1;
                    }
                    let resources = agent.resources();
                    running.subagents += resources.agents_running;
                    running.jobs += resources.jobs_running;
                }
            }
        }
        running
    }

    /// Quit now, or ask first when that would interrupt work.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            cx.quit();
        }
    }

    /// Quit with this machine's server (`remote::QuitAll`). A question comes
    /// forward: the person was in the taskbar.
    pub fn request_quit_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = Running {
            continuing: 0,
            ..self.running_work(cx)
        };
        if self.may_lose(running, true, window, cx) {
            quit_all(cx);
        } else {
            window.activate_window();
            cx.activate(true);
        }
    }

    /// The window's close button: whether it may close now (and the app
    /// quit). When work would stop it asks instead, and quits on
    /// "Quit anyway"; when only agents in the server go on, it says so and
    /// quits on "Quit".
    pub fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = self.running_work(cx);
        self.may_lose(running, false, window, cx)
    }

    /// Whether the app may quit with `running` at stake, or it asks; with
    /// `all`, a yes there stops this machine's server too.
    fn may_lose(
        &mut self,
        running: Running,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(description) = running.warning() else {
            self.report_hand_offs_on_quit(cx);
            return true;
        };
        let (ok, variant) = if running.interrupts() {
            ("workspace.quit.ok", ButtonVariant::Danger)
        } else {
            ("workspace.quit.ok_continuing", ButtonVariant::Primary)
        };
        let question = Question {
            description,
            ok,
            variant,
            all,
        };
        // A question closed by something other than its buttons left it
        // `up`: no dialog up means it isn't asking any more.
        let asking = cx.try_global::<Asking>().is_some_and(|asking| asking.up)
            && window.has_active_dialog(cx);
        if asking && !all {
            return false;
        }
        cx.set_global(Asking { up: true, question });
        if asking {
            window.refresh();
            return false;
        }
        let cancel_label = language::text(cx, "dialog.cancel");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let question = cx.global::<Asking>().question.clone();
            let this = this.clone();
            alert
                .title(language::text(cx, "workspace.quit.title"))
                .description(question.description)
                .ok_text(language::text(cx, question.ok))
                .ok_variant(question.variant)
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.report_hand_offs_on_quit(cx));
                    if cx.global::<Asking>().question.all {
                        quit_all(cx)
                    } else {
                        cx.quit()
                    }
                    true
                })
                .on_close(|_, _, cx| cx.global_mut::<Asking>().up = false)
        });
        false
    }

    /// The app quits now: every tab a hand-off opened that still waits for
    /// a new start of its agent (whose wait would never run out) tells the
    /// tab it came from why at once, best effort, when a tab still shows
    /// that one ([`Self::deliver_hand_off`]). A result that has to wait
    /// there for the agent to be idle is lost with the app.
    pub(super) fn report_hand_offs_on_quit(&mut self, cx: &mut Context<Self>) {
        for session in self.sessions() {
            let report = session.update(cx, |session, cx| session.hand_off_quit_report(cx));
            if let Some((parent, message)) = report {
                self.deliver_hand_off(parent, message, cx);
            }
        }
    }
}

/// Stop this machine's server, then quit.
fn quit_all(cx: &mut App) {
    let stopped = crate::features::remote::stop_this_machine(cx);
    cx.spawn(async move |cx| {
        stopped.await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}
