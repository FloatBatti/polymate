//! A Claude Code tab as a floor of Gentle Tower. Gentle Shell's tabs publish
//! their own floors (its tower extension); a Claude Code tab running on this
//! computer gets one from the app: once a second it builds the snapshot
//! ([`gentle_core::tower_floor`]), writes it to the hub when it changed, and
//! takes the actions the tower queued for it: a message goes to the agent as
//! the person's, a helper's cancel stops it. The file goes when the tab does.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gentle_core::tower_floor::{self, Action, Floor, Helper, Notice, Todo};
use gpui_kit::{Context, Task};

use super::SessionView;
use crate::features::tower::hub;
use crate::shared::language;

/// What the tab last published, and where.
#[derive(Default)]
pub(super) struct TowerFloor {
    /// The hub and this tab's id there, once it published.
    published: Option<(PathBuf, String)>,
    /// The floor last written, its clock left at 0, to skip unchanged ones.
    last: Option<Floor>,
    /// The result of the last action the tower asked for.
    notice: Option<Notice>,
    _ticker: Option<Task<()>>,
}

impl TowerFloor {
    /// Remove the floor: the tab closed, or stopped being one.
    pub(super) fn withdraw(&mut self) {
        if let Some((dir, id)) = self.published.take() {
            hub::remove(&dir, &id);
        }
        self.last = None;
    }

    /// The person closed the tab: the floor goes now and nothing publishes
    /// it again, though the view may outlive the close for a while.
    pub(super) fn close(&mut self) {
        self._ticker = None;
        self.withdraw();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl SessionView {
    /// Start publishing this tab's floor while it is a Claude Code tab on
    /// this computer; a second's tick reads everything and writes only
    /// what changed.
    pub(super) fn run_tower_ticker(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.tower_tick(cx)).is_err() {
                    break;
                }
            }
        });
        self.tower._ticker = Some(task);
    }

    /// The tab's id in the hub: this app's process and the tab.
    fn tower_id(&self, cx: &Context<Self>) -> String {
        format!("batrix-{}-{}", std::process::id(), cx.entity_id())
    }

    fn publishes_floor(&self) -> bool {
        self.claude()
            && !self.is_remote()
            && self.credential_backend() == gentle_core::backend::Backend::Local
    }

    fn tower_tick(&mut self, cx: &mut Context<Self>) {
        if !self.publishes_floor() {
            self.tower.withdraw();
            return;
        }
        let Some(dir) = hub::dir() else {
            return;
        };
        let id = self.tower_id(cx);
        for raw in hub::take_actions(&dir, &id) {
            if let Some(action) = tower_floor::parse_action(&raw, &id) {
                self.take_tower_action(action, cx);
            }
        }
        let floor = self.tower_floor(id.clone());
        if self.tower.last.as_ref() == Some(&floor) {
            return;
        }
        let mut stamped = floor.clone();
        stamped.now = now_ms();
        let Ok(body) = serde_json::to_string(&tower_floor::snapshot(&stamped)) else {
            return;
        };
        if hub::write(&dir, &id, &body).is_ok() {
            self.tower.published = Some((dir, id));
            self.tower.last = Some(floor);
        }
    }

    /// What the tower shows of this tab, its clock at 0.
    fn tower_floor(&self, session_id: String) -> Floor {
        let helpers = self
            .helpers()
            .iter()
            .map(|helper| Helper {
                id: helper.id().to_string(),
                agent: helper.agent().to_string(),
                label: helper.label().map(str::to_string),
                status: helper.status().to_string(),
                last_step: helper.last_step(),
                cost: helper.cost().unwrap_or(0.0),
                tokens: helper.tokens().unwrap_or(0),
            })
            .collect();
        Floor {
            session_id,
            name: self.title(),
            cwd: self.cwd().to_string_lossy().into_owned(),
            model: self.models.current.as_ref().map(|m| m.id.clone()),
            effort: Some(self.models.thinking.clone()).filter(|t| !t.is_empty() && t != "off"),
            context_percent: self.usage.context_percent,
            context_window: self.context_window().unwrap_or(0),
            cost: self.usage.cost,
            todos: self
                .todo
                .tasks
                .iter()
                .map(|task| Todo {
                    title: task.title.clone(),
                    status: task.status.clone(),
                    note: task.note.clone(),
                })
                .collect(),
            helpers,
            permission: self.mode.map(|mode| mode.id().to_string()),
            waiting: self.needs_you(),
            notice: self.tower.notice.clone(),
            chat: tower_floor::chat(&self.transcript.items),
            pid: std::process::id(),
            now: 0,
        }
    }

    /// Do what the tower asked, and say how it went on the floor.
    fn take_tower_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let (ok, key) = match action {
            // A message is the person's words to the agent, never a command
            // or a shell line: those are run from the app only.
            Action::Message(text) if text.starts_with('/') || text.starts_with('!') => {
                (false, "session.tower.no_commands")
            }
            Action::Message(text) => {
                self.send_prompt(text, cx);
                (true, "session.tower.sent")
            }
            Action::CancelHelper(id) => {
                if self.helpers().iter().any(|helper| helper.id() == id) {
                    self.stop_agent(&id, cx);
                    (true, "session.tower.stopping")
                } else {
                    (false, "session.tower.no_helper")
                }
            }
            Action::Unsupported(_) => (false, "session.tower.unsupported"),
        };
        self.tower.notice = Some(Notice {
            text: language::text(cx, key),
            ok,
            at: now_ms(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_the_tab_removes_its_floor_and_stops_publishing() {
        let dir = std::env::temp_dir()
            .join(format!("batrix-tower-close-{}", std::process::id()))
            .join("sessions");
        hub::write(&dir, "batrix-1-2", r#"{"version":1}"#).unwrap();
        let mut floor = TowerFloor {
            published: Some((dir.clone(), "batrix-1-2".into())),
            _ticker: Some(Task::ready(())),
            ..TowerFloor::default()
        };
        floor.close();
        assert!(!dir.join("batrix-1-2.json").exists());
        assert!(floor._ticker.is_none());
        assert!(floor.published.is_none());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
