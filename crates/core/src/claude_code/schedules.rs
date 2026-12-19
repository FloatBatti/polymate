//! What a Claude Code conversation scheduled to go on by itself later
//! (`/loop`, a scheduled prompt) and is not known to be over. Only its own
//! process holds that, so stopping it would lose it, with nothing said.
//!
//! Claude Code doesn't say when one ends, and the clock doesn't either: a
//! computer that slept past a wake-up's time still has it to come. So each
//! counts until something in the conversation shows it is over: for a
//! wake-up, a turn after its time (an overdue one starts its own as soon
//! as the conversation is idle, long before its server would stop it).

use serde_json::Value;

use crate::sessions::parse_iso_ms;

/// One call that scheduled something.
struct Scheduled {
    /// The tool call's id.
    call: String,
    kind: Kind,
}

enum Kind {
    /// `ScheduleWakeup`: its delay, and when it is due (Unix ms), counted
    /// from its result: until then nothing is scheduled yet.
    WakeUp { delay: i64, due: Option<i64> },
    /// `CronCreate`: its result, which holds the job's id.
    Job { told: String },
}

/// A call that ends scheduled ones once its result says it worked.
enum Ends {
    /// The wake-ups of these calls: the ones there were when it was made.
    WakeUps(Vec<String>),
    Job(String),
}

#[derive(Default)]
pub(super) struct Schedules {
    list: Vec<Scheduled>,
    ending: Vec<(String, Ends)>,
    /// The calls above with no result yet.
    waiting: Vec<String>,
}

impl Schedules {
    /// The saved conversation `text`'s: Claude Code takes up again, as it
    /// resumes, the ones that are not over.
    pub(super) fn read(&mut self, text: &str) {
        for line in text.lines() {
            // Most lines are about something else: they are not parsed.
            let turn = self.due().is_some() && line.contains("\"type\":\"assistant\"");
            let about = line.contains("ScheduleWakeup")
                || line.contains("Cron")
                || self.waiting.iter().any(|call| line.contains(call.as_str()));
            if !turn && !about {
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let at = record["timestamp"].as_str().and_then(parse_iso_ms);
            // A subagent's records say nothing of the conversation's turns.
            if let Some(at) = at
                && record["type"] == "assistant"
                && record["isSidechain"] != true
            {
                self.turn(at);
            }
            for block in record["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
            {
                match block["type"].as_str() {
                    Some("tool_use") => self.call(block),
                    Some("tool_result") => self.answered(block, at.unwrap_or_else(now)),
                    _ => {}
                }
            }
        }
    }

    /// A tool call (`tool_use` block).
    pub(super) fn call(&mut self, block: &Value) {
        let input = &block["input"];
        let call = block["id"].as_str().unwrap_or_default().to_string();
        let kind = match block["name"].as_str() {
            Some("ScheduleWakeup") if input["stop"] == true => {
                let wake_ups = self
                    .list
                    .iter()
                    .filter(|s| s.wakes())
                    .map(|s| s.call.clone());
                let ends = Ends::WakeUps(wake_ups.collect());
                self.ending.push((call.clone(), ends));
                None
            }
            Some("ScheduleWakeup") => {
                // Claude Code keeps the delay between a minute and an hour.
                let delay = input["delaySeconds"].as_f64().unwrap_or(3600.);
                let delay = delay.clamp(60., 3600.) as i64 * 1000;
                Some(Kind::WakeUp { delay, due: None })
            }
            Some("CronCreate") => Some(Kind::Job {
                told: String::new(),
            }),
            Some("CronDelete") => {
                let id = input["id"].as_str().unwrap_or_default().to_string();
                self.ending.push((call.clone(), Ends::Job(id)));
                None
            }
            _ => return,
        };
        if !call.is_empty() {
            self.waiting.push(call.clone());
        }
        self.list.extend(kind.map(|kind| Scheduled { call, kind }));
    }

    /// A tool call's result (`tool_result` block), just now.
    pub(super) fn result(&mut self, block: &Value) {
        if !self.waiting.is_empty() {
            self.answered(block, now());
        }
    }

    /// A tool call's result, at `at` (Unix ms): one that failed scheduled,
    /// or ended, nothing.
    fn answered(&mut self, block: &Value, at: i64) {
        let call = block["tool_use_id"].as_str().unwrap_or_default();
        let Some(waited) = self.waiting.iter().position(|id| id == call) else {
            return;
        };
        self.waiting.remove(waited);
        let failed = block["is_error"] == true;
        if let Some(found) = self.ending.iter().position(|(id, _)| id == call) {
            let (_, ends) = self.ending.remove(found);
            match ends {
                _ if failed => {}
                Ends::WakeUps(calls) => self.list.retain(|s| !calls.contains(&s.call)),
                Ends::Job(id) => self.list.retain(|s| !s.is_job(&id)),
            }
        } else if failed {
            self.list.retain(|s| s.call != call);
        } else if let Some(made) = self.list.iter_mut().find(|s| s.call == call) {
            match &mut made.kind {
                Kind::WakeUp { delay, due } => *due = Some(at + *delay),
                Kind::Job { told } => *told = block["content"].to_string(),
            }
        }
    }

    /// A turn started just now.
    pub(super) fn started(&mut self) {
        if self.due().is_some() {
            self.turn(now());
        }
    }

    /// The conversation went on at `at` (Unix ms): a wake-up due before
    /// then fired, or does as soon as it is idle.
    fn turn(&mut self, at: i64) {
        self.list
            .retain(|s| !matches!(s.kind, Kind::WakeUp { due: Some(due), .. } if due <= at));
    }

    /// When the first wake-up is due.
    fn due(&self) -> Option<i64> {
        let dues = self.list.iter().filter_map(|s| match s.kind {
            Kind::WakeUp { due, .. } => due,
            Kind::Job { .. } => None,
        });
        dues.min()
    }

    /// Every wake-up's time has come.
    #[cfg(test)]
    pub(super) fn make_due(&mut self) {
        for scheduled in &mut self.list {
            if let Kind::WakeUp { due: Some(due), .. } = &mut scheduled.kind {
                *due = now();
            }
        }
    }

    /// Whether something scheduled may still be to come.
    pub(super) fn pending(&self) -> bool {
        !self.list.is_empty()
    }
}

impl Scheduled {
    fn wakes(&self) -> bool {
        matches!(self.kind, Kind::WakeUp { .. })
    }

    /// Whether it is the job `id`: its result holds it as a word.
    fn is_job(&self, id: &str) -> bool {
        let Kind::Job { told } = &self.kind else {
            return false;
        };
        !id.is_empty()
            && told
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .any(|word| word == id)
    }
}

fn now() -> i64 {
    super::helpers::now_ms() as i64
}
