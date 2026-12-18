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
//!
//! Whichever way it quits from here, a tab a hand-off opened that still
//! waits for a new start of its agent settles first
//! ([`Workspace::report_hand_offs_on_quit`]). It tells the tab it came from
//! why only when that tab follows an idle agent in this machine's server:
//! the result starts a turn there that goes on without the app, so the
//! question counts that agent among those that keep working and says it
//! gets the result. An agent that stops with the app (or with the server,
//! from the icon) gets nothing: the turn would be cut short.

use crate::features::terminal::TerminalView;
use gentle_core::quit::Running;

use super::*;
use crate::shared::language;

/// The question, while it is `up`: another ⌘Q doesn't stack a second one,
/// and Quit from the icon changes the one there. There is one for the
/// whole app, in `window`: asked from another window, that one comes
/// forward instead.
struct Asking {
    up: bool,
    question: Question,
    window: AnyWindowHandle,
}

/// What closing some panes drops for good, besides the work [`Running`]
/// counts: browser cards and other machines' tabs (never saved), and
/// hand-offs still waiting for their answer (a tab that closes sends
/// "closed" instead, and one opened again owes nothing).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Dropped {
    pub(super) browser_cards: usize,
    pub(super) remote_tabs: usize,
    pub(super) hand_offs: usize,
}

impl Dropped {
    pub(super) fn any(&self) -> bool {
        self.browser_cards + self.remote_tabs + self.hand_offs > 0
    }

    /// `description`, then a short line for each thing dropped.
    pub(super) fn describe(&self, description: String, cx: &App) -> String {
        let mut text = description;
        for (n, one, many) in [
            (
                self.browser_cards,
                "workspace.dropped.browser.one",
                "workspace.dropped.browser.many",
            ),
            (
                self.remote_tabs,
                "workspace.dropped.remote.one",
                "workspace.dropped.remote.many",
            ),
            (
                self.hand_offs,
                "workspace.dropped.hand_off.one",
                "workspace.dropped.hand_off.many",
            ),
        ] {
            let line = match n {
                0 => continue,
                1 => language::text(cx, one),
                n => language::text(cx, many).replace("{}", &n.to_string()),
            };
            text.push('\n');
            text.push_str(&line);
        }
        text
    }
}

#[derive(Clone)]
struct Question {
    description: String,
    ok: &'static str,
    variant: ButtonVariant,
    /// A yes stops this machine's server too.
    all: bool,
    /// The tabs a waiting hand-off's result goes to on a yes
    /// ([`Workspace::hand_off_parents_on_quit`]), as the question says.
    told: Vec<EntityId>,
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
        // An idle agent in the server that a waiting hand-off's result
        // sets working: it goes on too.
        running.continuing += self.hand_off_parents_on_quit(cx).len();
        running
    }

    /// What moving workspace `index` away would interrupt or lose (its
    /// tabs open again elsewhere); `None` when there is no such workspace.
    pub(super) fn space_running_work(&self, index: usize, cx: &App) -> Option<Running> {
        let space = self.spaces.get(index)?;
        let panes = space.tabs.iter().flat_map(Tab::leaves);
        Some(self.running_in(panes, cx))
    }

    /// The panes of workspace `index`'s tabs.
    pub(super) fn space_panes(&self, index: usize) -> Vec<PaneId> {
        self.spaces
            .get(index)
            .map(|space| space.tabs.iter().flat_map(Tab::leaves).collect())
            .unwrap_or_default()
    }

    /// What closing `panes` drops for good ([`Dropped`]). `cards`: the
    /// whole window closes, with its browser cards; otherwise only the
    /// cards docked in those panes go.
    pub(super) fn dropped_in(&self, panes: &[PaneId], cards: Option<usize>, cx: &App) -> Dropped {
        let mut dropped = Dropped {
            browser_cards: cards.unwrap_or_default(),
            ..Dropped::default()
        };
        let mut closing = std::collections::HashSet::new();
        for id in panes {
            let Some(pane) = self.panes.get(id) else {
                continue;
            };
            if pane.item.kind == PaneKind::Browser {
                dropped.browser_cards += usize::from(cards.is_none());
                continue;
            }
            let remote = pane
                .terminal_view()
                .is_some_and(|view| view.read(cx).is_remote())
                || pane.machine_folder(cx).is_some()
                || pane
                    .session
                    .as_ref()
                    .is_some_and(|s| s.read(cx).is_remote());
            dropped.remote_tabs += usize::from(remote);
            if let Some(session) = &pane.session {
                closing.insert(session.entity_id());
                // It owes its answer to a tab: that one hears "closed".
                dropped.hand_offs += usize::from(session.read(cx).hand_off_reports_to().is_some());
            }
        }
        // A tab that stays, waiting on one that closes.
        for (id, pane) in &self.panes {
            if panes.contains(id) {
                continue;
            }
            let waits = pane.session.as_ref().is_some_and(|session| {
                session
                    .read(cx)
                    .hand_off_reports_to()
                    .is_some_and(|parent| closing.contains(&parent))
            });
            dropped.hand_offs += usize::from(waits);
        }
        dropped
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

    /// The tabs a waiting hand-off's result would go to if the app quit now
    /// (each once): those following an idle agent in this machine's server,
    /// whose turn on it goes on without the app. Any other tab it came from
    /// gets nothing.
    fn hand_off_parents_on_quit(&self, cx: &App) -> Vec<EntityId> {
        let mut parents = Vec::new();
        for session in self.sessions() {
            let Some(parent) = session.read(cx).hand_off_quit_parent() else {
                continue;
            };
            let goes_on = self
                .open_session(parent)
                .is_some_and(|parent| parent.read(cx).hand_off_result_goes_on_after_quit());
            if goes_on && !parents.contains(&parent) {
                parents.push(parent);
            }
        }
        parents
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
        } else if cx
            .try_global::<Asking>()
            .is_none_or(|asking| asking.window == window.window_handle())
        {
            // The question is here (another window's brought itself forward).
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
        let panes: Vec<PaneId> = self.panes.keys().copied().collect();
        let dropped = self.dropped_in(&panes, Some(self.stages.len()), cx);
        if !running.interrupts() && !dropped.any() {
            return true;
        }
        if window.has_active_dialog(cx) {
            return false;
        }
        let description =
            dropped.describe(language::text(cx, "workspace.close_window.description"), cx);
        let this = cx.entity().downgrade();
        let cancel_label = language::text(cx, "dialog.cancel");
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let this = this.clone();
            alert
                .title(language::text(cx, "workspace.close_window.title"))
                .description(description.clone())
                .ok_text(language::text(cx, "workspace.close_window.ok"))
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(cancel_label.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    if crate::features::windows::count(cx) > 1 {
                        window.remove_window();
                        return true;
                    }
                    // The others closed meanwhile: this is the last window,
                    // and closing it quits, asked as quitting asks.
                    let this = this.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = this.update(cx, |this, cx| this.request_quit(window, cx));
                    });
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
        // Stopping the server stops those agents too: none gets a result.
        let told = if all {
            Vec::new()
        } else {
            self.all_hand_off_parents_on_quit(cx)
        };
        let Some(mut description) = running.warning() else {
            self.report_hand_offs_everywhere(&told, cx);
            return true;
        };
        if !told.is_empty() {
            description.push(' ');
            description.push_str(&language::text(cx, "workspace.quit.hand_off_result"));
        }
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
            told,
        };
        // A question closed by something other than its buttons left it
        // `up`: no dialog up where it was means it isn't asking any more.
        // One shows in another window: that one comes forward (with Quit
        // from the icon, changed to stop the server too).
        let here = window.window_handle();
        let asking = cx
            .try_global::<Asking>()
            .filter(|asking| asking.up)
            .map(|asking| asking.window)
            .filter(|&there| {
                if there == here {
                    window.has_active_dialog(cx)
                } else {
                    there
                        .update(cx, |_, window, cx| window.has_active_dialog(cx))
                        .unwrap_or(false)
                }
            });
        if let Some(there) = asking {
            if all {
                cx.set_global(Asking {
                    up: true,
                    question,
                    window: there,
                });
            }
            if there == here {
                window.refresh();
            } else {
                let _ = there.update(cx, |_, window, _| {
                    window.activate_window();
                    window.refresh();
                });
                cx.activate(true);
            }
            return false;
        }
        cx.set_global(Asking {
            up: true,
            question,
            window: here,
        });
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
                    let _ = this.update(cx, |this, cx| this.report_told_hand_offs(cx));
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

    /// The question got a yes: the hand-offs' results it told of go out,
    /// to the tabs it named that still keep working after the quit (one
    /// that restarted through the app in the meantime gets nothing).
    pub(super) fn report_told_hand_offs(&mut self, cx: &mut Context<Self>) {
        let told = cx
            .try_global::<Asking>()
            .map(|asking| asking.question.told.clone())
            .unwrap_or_default();
        let still = self.all_hand_off_parents_on_quit(cx);
        let told: Vec<EntityId> = told.into_iter().filter(|id| still.contains(id)).collect();
        self.report_hand_offs_everywhere(&told, cx);
    }

    /// [`Self::hand_off_parents_on_quit`] for every window: quitting ends
    /// them all.
    fn all_hand_off_parents_on_quit(&self, cx: &Context<Self>) -> Vec<EntityId> {
        let mut parents = self.hand_off_parents_on_quit(cx);
        for other in crate::features::windows::others(cx.entity_id(), cx) {
            if let Some(other) = other.upgrade() {
                parents.extend(other.read(cx).hand_off_parents_on_quit(cx));
            }
        }
        parents
    }

    /// [`Self::report_hand_offs_on_quit`] in every window, one result per
    /// tab in all.
    fn report_hand_offs_everywhere(&mut self, told: &[EntityId], cx: &mut Context<Self>) {
        let mut sent = Vec::new();
        self.report_hand_offs_on_quit(told, &mut sent, cx);
        for other in crate::features::windows::others(cx.entity_id(), cx) {
            if let Some(other) = other.upgrade() {
                other.update(cx, |ws, cx| {
                    ws.report_hand_offs_on_quit(told, &mut sent, cx)
                });
            }
        }
    }

    /// The app quits now: every tab a hand-off opened that still waits for
    /// a new start of its agent (whose wait would never run out) settles
    /// once, dropping its task, and tells the tab it came from why at once
    /// only when that tab is one the question `told` of
    /// ([`Self::hand_off_parents_on_quit`], [`Self::deliver_hand_off`]).
    /// Every other one gets nothing, and so does a second result for a
    /// tab that already got one: the question named one result per agent.
    pub(super) fn report_hand_offs_on_quit(
        &mut self,
        told: &[EntityId],
        sent: &mut Vec<EntityId>,
        cx: &mut Context<Self>,
    ) {
        for session in self.sessions() {
            let report = session.update(cx, |session, cx| session.hand_off_quit_report(cx));
            if let Some((parent, message)) = report
                && told.contains(&parent)
                && !sent.contains(&parent)
            {
                sent.push(parent);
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

/// The quit question's text while it is set, for tests.
#[cfg(test)]
pub(super) fn question_for_test(cx: &App) -> Option<String> {
    cx.try_global::<Asking>()
        .map(|asking| asking.question.description.clone())
}
