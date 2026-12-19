//! What a Claude Code conversation scheduled to go on by itself later
//! (`/loop`, a scheduled prompt) and is not over yet. Only its own process
//! holds that, so stopping it would lose it.
//!
//! Claude Code doesn't say when one fires or ends: its time says it. Each
//! counts until a moment it is surely over, later than the real one, and
//! one whose time can't be read counts until it is deleted.

use serde_json::Value;

use crate::sessions::{days_from_civil, parse_iso_ms};

const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
/// Past its time, what a wake-up may still take to fire.
const GRACE: i64 = 10 * MINUTE;
/// A recurring job's life: 30 days, then it fires once more.
const RECURRING: i64 = 30 * DAY;

/// One call that scheduled something.
struct Scheduled {
    /// The tool call's id.
    call: String,
    /// Over for sure from then on (Unix ms); `None`: can't tell.
    until: Option<i64>,
    /// `CronCreate`'s result, which holds the job's id.
    told: String,
    wake_up: bool,
}

/// A call that ends scheduled ones once its result says it worked.
enum Ends {
    WakeUps,
    Job(String),
}

#[derive(Default)]
pub(super) struct Schedules {
    list: Vec<Scheduled>,
    ending: Vec<(String, Ends)>,
}

impl Schedules {
    /// The saved conversation `text`'s: Claude Code takes up again, as it
    /// resumes, the ones that are not over.
    pub(super) fn read(&mut self, text: &str) {
        let now = super::helpers::now_ms() as i64;
        for line in text.lines() {
            // Most lines are about something else: they are not parsed.
            let about = line.contains("ScheduleWakeup")
                || line.contains("Cron")
                || (line.contains("tool_result")
                    && self
                        .calls()
                        .any(|call| !call.is_empty() && line.contains(call)));
            if !about {
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let at = record["timestamp"].as_str().and_then(parse_iso_ms);
            for block in record["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
            {
                match block["type"].as_str() {
                    Some("tool_use") => self.call(block, at.unwrap_or(now)),
                    Some("tool_result") => self.result(block),
                    _ => {}
                }
            }
        }
    }

    /// A tool call (`tool_use` block) made just now.
    pub(super) fn called(&mut self, block: &Value) {
        self.call(block, super::helpers::now_ms() as i64);
    }

    fn calls(&self) -> impl Iterator<Item = &str> {
        let ending = self.ending.iter().map(|(call, _)| call.as_str());
        self.list.iter().map(|s| s.call.as_str()).chain(ending)
    }

    fn call(&mut self, block: &Value, at: i64) {
        let input = &block["input"];
        let call = block["id"].as_str().unwrap_or_default().to_string();
        let (until, wake_up) = match block["name"].as_str() {
            Some("ScheduleWakeup") if input["stop"] == true => {
                self.ending.push((call, Ends::WakeUps));
                return;
            }
            Some("ScheduleWakeup") => {
                // Claude Code keeps the delay between a minute and an hour.
                let delay = input["delaySeconds"].as_f64().unwrap_or(3600.);
                let delay = delay.clamp(60., 3600.) as i64 * 1000;
                (Some(at + delay + GRACE), true)
            }
            Some("CronCreate") if input["recurring"] == false => {
                let cron = input["cron"].as_str().unwrap_or_default();
                (once_until(cron, at), false)
            }
            Some("CronCreate") => (Some(at + RECURRING + DAY), false),
            Some("CronDelete") => {
                if let Some(id) = input["id"].as_str().filter(|id| !id.is_empty()) {
                    self.ending.push((call, Ends::Job(id.to_string())));
                }
                return;
            }
            _ => return,
        };
        self.list.push(Scheduled {
            call,
            until,
            told: String::new(),
            wake_up,
        });
    }

    /// A tool call's result (`tool_result` block): one that failed
    /// scheduled, or ended, nothing.
    pub(super) fn result(&mut self, block: &Value) {
        let call = block["tool_use_id"].as_str().unwrap_or_default();
        let failed = block["is_error"] == true;
        if let Some(at) = self.ending.iter().position(|(id, _)| id == call) {
            let (_, ends) = self.ending.remove(at);
            match ends {
                _ if failed => {}
                Ends::WakeUps => self.list.retain(|s| !s.wake_up),
                Ends::Job(id) => self.list.retain(|s| !names(&s.told, &id)),
            }
        } else if failed {
            self.list.retain(|s| s.call != call);
        } else if let Some(made) = self.list.iter_mut().find(|s| s.call == call) {
            made.told = block["content"].to_string();
        }
    }

    /// Whether something scheduled is still to come.
    pub(super) fn pending(&self) -> bool {
        let now = super::helpers::now_ms() as i64;
        self.list
            .iter()
            .any(|s| s.until.is_none_or(|until| until > now))
    }
}

/// Whether `told` holds `id` as a word of its own.
fn names(told: &str, id: &str) -> bool {
    told.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .any(|word| word == id)
}

/// When a job scheduled at `at` (Unix ms) to fire once, at the next match
/// of `cron`, is surely over: two days after the last day it can fall on,
/// whatever the time zone. `None` for an expression not read here.
fn once_until(cron: &str, at: i64) -> Option<i64> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [_, _, day, month, weekday] = fields[..] else {
        return None;
    };
    match (day, month, weekday) {
        ("*", "*", "*") => Some(at + 3 * DAY),
        ("*", "*", _) => Some(at + 9 * DAY),
        (_, _, "*") => {
            let (day, month) = (day.parse::<i64>().ok()?, month.parse::<i64>().ok()?);
            // February 29 may take years to come.
            if !(1..=12).contains(&month) || !(1..=31).contains(&day) || (day, month) == (29, 2) {
                return None;
            }
            let from = at.div_euclid(DAY) - 1;
            let date = (1970..)
                .map(|year| days_from_civil(year, month, day))
                .find(|&date| date >= from)?;
            Some((date + 3) * DAY)
        }
        _ => None,
    }
}
