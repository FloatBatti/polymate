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
//! Quitting counts the work of every window. Closing one window while
//! others stay doesn't quit: its workspaces go to another window, where
//! their tabs open again, so it asks only when work running in it would
//! stop.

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
    /// What quitting now would interrupt or lose, in every workspace of
    /// this window.
    fn running_work(&self, cx: &App) -> Running {
        let mut running = self.running_in(self.panes.keys().copied(), cx);
        if self
            .floating_terminal
            .as_ref()
            .is_some_and(|float| float.view.read(cx).running_command())
        {
            running.terminals += 1;
        }
        running
    }

    /// What moving workspace `index` away would interrupt or lose (its
    /// tabs open again elsewhere); `None` when there is no such workspace.
    pub(super) fn space_running_work(&self, index: usize, cx: &App) -> Option<Running> {
        let space = self.spaces.get(index)?;
        let panes = space.tabs.iter().flat_map(Tab::leaves);
        Some(self.running_in(panes, cx))
    }

    /// What quitting now would interrupt or lose, in every window.
    fn all_running_work(&self, cx: &Context<Self>) -> Running {
        let mut running = self.running_work(cx);
        for other in crate::features::windows::others(cx.entity_id(), cx) {
            if let Some(other) = other.upgrade() {
                running = sum(running, other.read(cx).running_work(cx));
            }
        }
        running
    }

    /// What closing `panes` would interrupt or lose.
    fn running_in(&self, panes: impl IntoIterator<Item = PaneId>, cx: &App) -> Running {
        let mut running = Running::default();
        for id in panes {
            let Some(pane) = self.panes.get(&id) else {
                continue;
            };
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
                self.canvas_view(id)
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

    /// Quit now, or ask first when that would interrupt work in any window.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = self.all_running_work(cx);
        if self.may_lose(running, false, window, cx) {
            cx.quit();
        }
    }

    /// The window's own close button where the app draws it (Linux): close
    /// this window, or quit when it is the last one, asking first as the
    /// platform's close button does ([`Self::may_close`]).
    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_close(window, cx) {
            return;
        }
        if crate::features::windows::count(cx) > 1 {
            window.remove_window();
        } else {
            cx.quit();
        }
    }

    /// Quit with this machine's server (`remote::QuitAll`). A question comes
    /// forward: the person was in the taskbar.
    pub fn request_quit_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = Running {
            continuing: 0,
            ..self.all_running_work(cx)
        };
        if self.may_lose(running, true, window, cx) {
            quit_all(cx);
        } else {
            window.activate_window();
            cx.activate(true);
        }
    }

    /// The window's close button: whether it may close now (and, for the
    /// last window, the app quit). When work would stop it asks instead,
    /// and quits on "Quit anyway"; when only agents in the server go on, it
    /// says so and quits on "Quit". With other windows open, closing hands
    /// this one's workspaces to them: it asks only when work running here
    /// would stop, and closes on "Close anyway".
    pub fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = self.running_work(cx);
        if crate::features::windows::count(cx) > 1 {
            return self.may_close_window(running, window, cx);
        }
        self.may_lose(running, false, window, cx)
    }

    /// Whether this window, not the last, may close with `running` at
    /// stake, or it asks.
    fn may_close_window(
        &mut self,
        running: Running,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !running.interrupts() {
            return true;
        }
        if window.has_active_dialog(cx) {
            return false;
        }
        let cancel_label = language::text(cx, "dialog.cancel");
        window.open_alert_dialog(cx, move |alert, _, cx| {
            alert
                .title(language::text(cx, "workspace.close_window.title"))
                .description(language::text(cx, "workspace.close_window.description"))
                .ok_text(language::text(cx, "workspace.close_window.ok"))
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(|_, window, _| {
                    window.remove_window();
                    true
                })
        });
        false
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
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let question = cx.global::<Asking>().question.clone();
            alert
                .title(language::text(cx, "workspace.quit.title"))
                .description(question.description)
                .ok_text(language::text(cx, question.ok))
                .ok_variant(question.variant)
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(|_, _, cx| {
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

/// Two counts of running work as one.
fn sum(a: Running, b: Running) -> Running {
    Running {
        agents_working: a.agents_working + b.agents_working,
        agents_waiting: a.agents_waiting + b.agents_waiting,
        subagents: a.subagents + b.subagents,
        jobs: a.jobs + b.jobs,
        terminals: a.terminals + b.terminals,
        unsaved: a.unsaved + b.unsaved,
        continuing: a.continuing + b.continuing,
    }
}
