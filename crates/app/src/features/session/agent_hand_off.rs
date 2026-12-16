//! Hand-off by the agent (Configuration › Agent UI): when the user turns it
//! on, each agent tab starts with [`ENV`]` = 1` and the user's rule for when
//! ([`WHEN_ENV`]), and its Agent UI extension (`gentle-ui.ts`) gives the
//! agent a `polymate_handoff` tool (`mcp__polymate__handoff` in Claude
//! Code). A call asks the app while it runs (its partial result carries
//! the [`request`]) and waits for the app's [`Answer`], sent back with
//! [`answer_command`]: the app opens the other agent in a new tab under
//! this one, as the user's own hand-off does (`hand_off`), or refuses, and
//! the call returns that to the agent. A call no app answers fails on its
//! own. The opened agent's answer comes back the same way as the user's.
//!
//! Off by default: both agents spend tokens without asking. A tab a
//! hand-off opened never hands off (one level only), and a tab has at
//! most [`MAX_PENDING`] of the agent's hand-offs waiting for results: the
//! only place that number lives.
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

/// How this machine's server words its refusal of a variable it doesn't
/// let an agent have (`pi_rpc::remote::relay::Launch::parse`).
const NOT_ALLOWED: &str = " is not a variable an agent may be given";

/// Whether this machine's server refused a launch, for `why`, because it
/// doesn't know the hand-off variables: one older than the app, or of the
/// same version but built before them.
pub(crate) fn refuses_variables(why: &str) -> bool {
    [ENV, WHEN_ENV]
        .iter()
        .any(|name| why.contains(&format!("{name}{NOT_ALLOWED}")))
}

/// Drop the hand-off variables from a launch's `env`; whether it had any.
pub(crate) fn without_variables(env: &mut Vec<(String, String)>) -> bool {
    let before = env.len();
    env.retain(|(key, _)| key != ENV && key != WHEN_ENV);
    env.len() != before
}

/// This machine's server refused the hand-off variables, as last seen in
/// this run. A tab it already runs restarts without them meanwhile (its
/// refusal could not be asked again); a new tab still offers them, and
/// once a server takes them again this is cleared.
struct ServerRefuses(bool);

impl Global for ServerRefuses {}

/// Whether this machine's server was last seen refusing the hand-off
/// variables.
pub(crate) fn server_refuses(cx: &App) -> bool {
    cx.try_global::<ServerRefuses>()
        .is_some_and(|refuses| refuses.0)
}

/// Remember whether this machine's server takes the hand-off variables.
pub(crate) fn set_server_refuses(refuses: bool, cx: &mut App) {
    cx.set_global(ServerRefuses(refuses));
}

/// The task the agent handed off, under the id its call gave it (the
/// id the result block carries back).
#[derive(Debug, Clone, PartialEq)]
pub struct AgentTask {
    pub id: String,
    pub text: String,
}

/// What the agent asked for: `task` for `engine`, in a new tab, before
/// `deadline` (Unix ms), when its call stops waiting for the app.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Request {
    pub engine: pi_rpc::Engine,
    pub task: AgentTask,
    /// None from an extension older than the deadline.
    pub deadline: Option<u64>,
}

/// How long before its call's deadline the app last opens a tab for a
/// request: room for the answer to reach the call while it still waits.
pub(crate) const ANSWER_MARGIN_MS: u64 = 1500;

/// Whether a request with `deadline` comes too late to open its tab at
/// `now` (both Unix ms): its call has stopped waiting, or would before the
/// answer reached it, and told the agent the app was not reachable.
pub(crate) fn too_late(deadline: Option<u64>, now: u64) -> bool {
    deadline.is_some_and(|deadline| now.saturating_add(ANSWER_MARGIN_MS) >= deadline)
}

/// The time now, in Unix ms.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Whether `name` is the hand-off tool, as either engine names it.
pub(super) fn is_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

/// The request a running hand-off call makes of the app: its partial
/// result's `details.handoff`, `{id, agent, task, status: "asking",
/// deadline}`.
/// `None` for anything else (no id, an unknown agent, an empty task).
pub(super) fn request(details: &Value) -> Option<Request> {
    let handoff = &details["handoff"];
    if handoff["status"] != "asking" {
        return None;
    }
    let id = handoff["id"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    let engine = match handoff["agent"].as_str()? {
        "claude" => pi_rpc::Engine::Claude,
        "gentle" => pi_rpc::Engine::Gentle,
        _ => return None,
    };
    let task = handoff["task"].as_str()?.trim();
    (!task.is_empty()).then(|| Request {
        engine,
        task: AgentTask {
            id: id.to_string(),
            text: task.to_string(),
        },
        deadline: handoff["deadline"].as_u64(),
    })
}

/// What the app tells a hand-off call waiting for it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Answer {
    /// The tab opened, titled `tab` for now.
    Opened { tab: String },
    /// Nothing opened, for `reason` (the agent reads it).
    Refused { reason: String },
}

/// The extension command that gives hand-off call `id` the app's `answer`:
/// `/gentle-ui:event {"op":"handoff","id","status",…}`, on one line.
pub(crate) fn answer_command(id: &str, answer: &Answer) -> String {
    let event = match answer {
        Answer::Opened { tab } => {
            json!({"op": "handoff", "id": id, "status": "opened", "tab": tab})
        }
        Answer::Refused { reason } => {
            json!({"op": "handoff", "id": id, "status": "refused", "reason": reason})
        }
    };
    format!("/{} {event}", gentle_core::genui::EVENT_COMMAND)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ANSWER_MARGIN_MS, AgentTask, Answer, ENV, MAX_PENDING, Request, Setting, WHEN_ENV,
        answer_command, is_tool, launch_env, refuses_variables, request, too_late,
        without_variables,
    };
    use pi_rpc::Engine::{Claude, Gentle};

    /// A server that doesn't know the hand-off variables names one of them
    /// in its refusal: only that refusal is read as such, and the launch
    /// goes again without them, keeping every other variable.
    #[test]
    fn a_server_refusing_the_hand_off_variables_is_told_apart() {
        assert!(refuses_variables(
            "POLYMATE_HANDOFF is not a variable an agent may be given"
        ));
        assert!(refuses_variables(
            " POLYMATE_HANDOFF_WHEN is not a variable an agent may be given."
        ));
        for other in [
            "CLAUDE_CONFIG_DIR is not a variable an agent may be given",
            "POLYMATE_HANDOFFS is not a variable an agent may be given",
            "a launch's value must be text of up to 4096 bytes",
            "the folder does not exist: POLYMATE_HANDOFF",
            "",
        ] {
            assert!(!refuses_variables(other), "{other:?}");
        }
        let mut env = vec![
            ("GENTLE_UI_MODE".to_string(), "proactive".to_string()),
            (ENV.to_string(), "1".to_string()),
            (WHEN_ENV.to_string(), "Always".to_string()),
            ("POLYMATE_INSTANCE".to_string(), "/r".to_string()),
        ];
        assert!(without_variables(&mut env));
        assert_eq!(
            env,
            vec![
                ("GENTLE_UI_MODE".to_string(), "proactive".to_string()),
                ("POLYMATE_INSTANCE".to_string(), "/r".to_string()),
            ]
        );
        assert!(!without_variables(&mut env), "none left to drop");
    }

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

    /// A running call's request names its id, agent and task; anything
    /// else (another status, no id, a bad agent, an empty task) is none.
    #[test]
    fn a_running_call_asks_for_a_hand_off() {
        assert!(is_tool("polymate_handoff") && is_tool("mcp__polymate__handoff"));
        assert!(!is_tool("gentle_ui"));
        let ask = |handoff: serde_json::Value| request(&json!({ "handoff": handoff }));
        assert_eq!(
            ask(json!({"id": "handoff-1-x", "agent": "claude",
                "task": " Fix the parser in src/parse.rs ", "status": "asking"})),
            Some(Request {
                engine: Claude,
                task: AgentTask {
                    id: "handoff-1-x".into(),
                    text: "Fix the parser in src/parse.rs".into()
                },
                deadline: None,
            })
        );
        assert_eq!(
            ask(json!({"id": "h", "agent": "gentle", "task": "x", "status": "asking"}))
                .map(|request| request.engine),
            Some(Gentle)
        );
        for handoff in [
            json!({"id": "h", "agent": "claude", "task": "x", "status": "submitted"}),
            json!({"id": "h", "agent": "claude", "task": "x", "status": "opened"}),
            json!({"agent": "claude", "task": "x", "status": "asking"}),
            json!({"id": " ", "agent": "claude", "task": "x", "status": "asking"}),
            json!({"id": "h", "agent": "codex", "task": "x", "status": "asking"}),
            json!({"id": "h", "agent": "claude", "task": "  ", "status": "asking"}),
        ] {
            assert_eq!(ask(handoff.clone()), None, "{handoff}");
        }
        assert_eq!(request(&serde_json::Value::Null), None);
    }

    /// A request names the time its call stops waiting (Unix ms); one the
    /// app takes too close to it, or past it, is too late to open: the call
    /// told the agent the app was not reachable. One without it (an older
    /// extension) is never too late.
    #[test]
    fn a_request_past_its_calls_wait_is_too_late() {
        let asked = request(
            &json!({"handoff": {"id": "h", "agent": "gentle", "task": "x",
            "status": "asking", "deadline": 1_000_000}}),
        )
        .unwrap();
        assert_eq!(asked.deadline, Some(1_000_000));
        assert!(!too_late(asked.deadline, 1_000_000 - ANSWER_MARGIN_MS - 1));
        assert!(too_late(asked.deadline, 1_000_000 - ANSWER_MARGIN_MS));
        assert!(too_late(asked.deadline, 1_000_001));
        assert!(!too_late(None, u64::MAX));
        let older = request(
            &json!({"handoff": {"id": "h", "agent": "gentle", "task": "x",
            "status": "asking", "deadline": "soon"}}),
        )
        .unwrap();
        assert_eq!(older.deadline, None);
    }

    /// The answer goes back as the extension's event command, on one line,
    /// whatever the tab's title or the reason say.
    #[test]
    fn the_answer_is_the_extension_s_event_command() {
        let opened = answer_command(
            "handoff-1-x",
            &Answer::Opened {
                tab: "Fix \"parser\"\nnow".into(),
            },
        );
        let json = opened
            .strip_prefix("/gentle-ui:event ")
            .expect("the event command");
        assert!(!json.contains('\n'), "{opened}");
        let event: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(
            event,
            json!({"op": "handoff", "id": "handoff-1-x", "status": "opened", "tab": "Fix \"parser\"\nnow"})
        );
        let refused = answer_command(
            "h",
            &Answer::Refused {
                reason: "3 wait".into(),
            },
        );
        let event: serde_json::Value =
            serde_json::from_str(refused.strip_prefix("/gentle-ui:event ").unwrap()).unwrap();
        assert_eq!(
            event,
            json!({"op": "handoff", "id": "h", "status": "refused", "reason": "3 wait"})
        );
    }
}
