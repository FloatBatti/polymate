//! Hand-off by the agent (Configuration › Agent UI): when the user turns it
//! on, each agent tab starts with [`ENV`]` = 1` and the user's rule for when
//! ([`WHEN_ENV`]), and its Agent UI extension (`gentle-ui.ts`) gives the
//! agent a `polymate_handoff` tool (`mcp__polymate__handoff` in Claude
//! Code). A call returns at once; the app reads the finished call
//! ([`request`]) and opens the other agent in a new tab under this one, as
//! the user's own hand-off does (`hand_off`), and that agent's answer comes
//! back the same way.
//!
//! Off by default: both agents spend tokens without asking. A tab a
//! hand-off opened never gets the tool (one level only), and a tab has at
//! most [`MAX_PENDING`] of the agent's hand-offs waiting for results.
//!
//! Saved in the app's `settings.json` as `agentHandOff`:
//! `{"enabled": bool, "when": "…"}` (no `when`: the interface's default).
//! A change applies to the tabs started (or restarted) after it.

use gpui_kit::{App, Global};
use serde_json::{Value, json};

use crate::shared::language;

/// `1` in a tab's environment when its agent may hand tasks off.
pub(crate) const ENV: &str = "POLYMATE_HANDOFF";

/// The user's rule for when to hand off, in a tab's environment.
pub(crate) const WHEN_ENV: &str = "POLYMATE_HANDOFF_WHEN";

/// The key in the app's `settings.json`.
const SETTINGS_KEY: &str = "agentHandOff";

/// The catalog key of the rule a tab gets when the user wrote none.
pub(crate) const DEFAULT_WHEN_KEY: &str = "settings.agents.hand_off.when_default";

/// The most characters of the rule a tab gets (the server takes values of
/// up to 4096 bytes).
const WHEN_CHARS: usize = 500;

/// The most of the agent's hand-offs that may wait for their results at
/// once, per tab: one more is refused, and the agent is told so.
pub(crate) const MAX_PENDING: usize = 3;

/// The tool, as each engine names it.
const TOOL_NAMES: [&str; 2] = ["polymate_handoff", "mcp__polymate__handoff"];

/// The user's choice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setting {
    /// Whether agent tabs get the hand-off tool.
    pub enabled: bool,
    /// When to hand off, in the user's words; `None` for the default.
    pub when: Option<String>,
}

impl Setting {
    fn from_json(value: &Value) -> Self {
        Self {
            enabled: value["enabled"].as_bool().unwrap_or(false),
            when: value["when"]
                .as_str()
                .map(str::trim)
                .filter(|when| !when.is_empty())
                .map(str::to_string),
        }
    }

    fn to_json(&self) -> Value {
        match &self.when {
            Some(when) => json!({"enabled": self.enabled, "when": when}),
            None => json!({"enabled": self.enabled}),
        }
    }
}

struct Saved(Setting);

impl Global for Saved {}

/// The user's choice: as last set in this run, else as `settings.json`
/// has it.
pub fn setting(cx: &App) -> Setting {
    if let Some(saved) = cx.try_global::<Saved>() {
        return saved.0.clone();
    }
    crate::features::genui::store::dir(cx)
        .and_then(|dir| crate::shared::themes::read_key(&dir.join("settings.json"), SETTINGS_KEY))
        .map(|value| Setting::from_json(&value))
        .unwrap_or_default()
}

/// Choose and save. Written at once, as Agent UI's mode is.
pub fn set(setting: Setting, cx: &mut App) {
    let value = setting.to_json();
    cx.set_global(Saved(setting));
    let Some(path) = crate::features::genui::store::dir(cx).map(|dir| dir.join("settings.json"))
    else {
        return;
    };
    if let Err(err) = crate::shared::themes::write_key(&path, SETTINGS_KEY, value) {
        eprintln!("polymate: could not save the agent's hand-off: {err}");
    }
}

/// The choice for this run only, never saved (tests).
#[cfg(test)]
pub(crate) fn set_for_test(setting: Setting, cx: &mut App) {
    cx.set_global(Saved(setting));
}

/// The rule the tab gets: the user's, else the interface's default.
pub(crate) fn when(setting: &Setting, cx: &App) -> String {
    setting
        .when
        .clone()
        .unwrap_or_else(|| language::text(cx, DEFAULT_WHEN_KEY))
}

/// The variables a tab starts with: none unless the user turned the
/// hand-off on, and never for a tab a hand-off opened (`child`). The rule
/// goes on one line, cut to [`WHEN_CHARS`] characters.
pub(crate) fn launch_env(setting: &Setting, child: bool, when: &str) -> Vec<(String, String)> {
    if !setting.enabled || child {
        return Vec::new();
    }
    let when: String = when
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(WHEN_CHARS)
        .collect();
    vec![(ENV.into(), "1".into()), (WHEN_ENV.into(), when)]
}

/// What the agent asked for: `task` for `engine`, in a new tab.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Request {
    pub engine: pi_rpc::Engine,
    pub task: String,
}

/// Whether `name` is the hand-off tool, as either engine names it.
pub(super) fn is_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

/// The request a finished hand-off call carries: its result's
/// `details.handoff` (`{id, agent, task, status: "submitted"}`), else the
/// call's arguments (`args`, `{agent, task}`), for a result whose details
/// did not reach the app. `None` for anything else.
pub(super) fn request(details: &Value, args: Option<&Value>) -> Option<Request> {
    let handoff = &details["handoff"];
    let (agent, task) = if handoff.is_object() {
        if handoff["status"] != "submitted" {
            return None;
        }
        (&handoff["agent"], &handoff["task"])
    } else {
        let args = args?;
        (&args["agent"], &args["task"])
    };
    let engine = match agent.as_str()? {
        "claude" => pi_rpc::Engine::Claude,
        "gentle" => pi_rpc::Engine::Gentle,
        _ => return None,
    };
    let task = task.as_str()?.trim();
    (!task.is_empty()).then(|| Request {
        engine,
        task: task.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ENV, MAX_PENDING, Request, Setting, WHEN_ENV, is_tool, launch_env, request};
    use pi_rpc::Engine::{Claude, Gentle};

    /// Off, a tab gets nothing; on, the switch and the user's rule on one
    /// line; a tab a hand-off opened gets nothing either way.
    #[test]
    fn only_an_enabled_tab_that_no_hand_off_opened_gets_the_variables() {
        let off = Setting::default();
        assert!(!off.enabled, "off by default");
        assert_eq!(launch_env(&off, false, "Only when I ask you to"), vec![]);
        let on = Setting {
            enabled: true,
            when: None,
        };
        assert_eq!(
            launch_env(&on, false, "  Only when\n I ask   you to "),
            vec![
                (ENV.to_string(), "1".to_string()),
                (WHEN_ENV.to_string(), "Only when I ask you to".to_string()),
            ]
        );
        assert_eq!(launch_env(&on, true, "Always"), vec![], "a hand-off's tab");
        let long = "x".repeat(2000);
        assert_eq!(launch_env(&on, false, &long)[1].1.len(), 500);
        assert_eq!(MAX_PENDING, 3);
    }

    /// The choice is saved as one object, a blank rule as the default.
    #[test]
    fn the_setting_reads_back_what_it_saves() {
        let mine = Setting {
            enabled: true,
            when: Some("When the task is a review".into()),
        };
        assert_eq!(Setting::from_json(&mine.to_json()), mine);
        assert_eq!(
            Setting::from_json(&json!({"enabled": true, "when": "  "})),
            Setting {
                enabled: true,
                when: None
            }
        );
        assert_eq!(Setting::from_json(&json!("on")), Setting::default());
    }

    /// The finished call's details make the request; without them, its
    /// arguments do. A bad agent or an empty task makes none.
    #[test]
    fn a_finished_call_becomes_a_hand_off_request() {
        assert!(is_tool("polymate_handoff") && is_tool("mcp__polymate__handoff"));
        assert!(!is_tool("gentle_ui"));
        let details = json!({"handoff": {"id": "handoff-1-c1", "agent": "claude",
            "task": " Fix the parser in src/parse.rs ", "status": "submitted"}});
        assert_eq!(
            request(&details, None),
            Some(Request {
                engine: Claude,
                task: "Fix the parser in src/parse.rs".into()
            })
        );
        let args = json!({"agent": "gentle", "task": "Review the tests"});
        assert_eq!(
            request(&serde_json::Value::Null, Some(&args)),
            Some(Request {
                engine: Gentle,
                task: "Review the tests".into()
            })
        );
        assert_eq!(request(&serde_json::Value::Null, None), None);
        let other = json!({"handoff": {"agent": "claude", "task": "x", "status": "done"}});
        assert_eq!(request(&other, Some(&args)), None);
        assert_eq!(
            request(&json!(null), Some(&json!({"agent": "codex", "task": "x"}))),
            None
        );
        assert_eq!(
            request(
                &json!(null),
                Some(&json!({"agent": "claude", "task": "  "}))
            ),
            None
        );
    }
}
