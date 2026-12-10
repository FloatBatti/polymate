//! poly, the Claude Code setup tool, as the app sees it: what
//! `poly api state` answers, the choices `poly api save` takes, the
//! JSON events its actions print under `POLYMATE_EVENTS=json`, and the command
//! line of each action. Running it is the app's (`features::kit`).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

/// The model preset whose models the person picks one by one.
pub const CUSTOM_PRESET: &str = "custom";

/// `poly api state`: the current choices, every option and the saved
/// update check.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    /// poly's branch and commit, as "main @ 778a520"; empty outside a
    /// git checkout.
    pub version: String,
    pub scope: Scope,
    pub language: String,
    pub choices: Choices,
    pub options: Options,
    pub updates: Updates,
}

/// Where the choices apply: the whole machine, or one project.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Scope {
    /// The project folder; empty for the whole machine.
    pub project: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Choices {
    pub persona: String,
    pub verbosity: String,
    pub components: Vec<String>,
    pub permissions: String,
    /// Every plugin the repository offers; `plugins` is the chosen part.
    pub all_plugins: Vec<String>,
    pub plugins: Vec<String>,
    /// Every skill the repository offers; `skills` is the chosen part.
    pub all_skills: Vec<String>,
    pub skills: Vec<String>,
    pub model_preset: String,
    /// Each subagent's model and effort.
    #[serde(deserialize_with = "null_as_default")]
    pub models: BTreeMap<String, AgentModel>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AgentModel {
    pub model: String,
    /// Empty for models that take no effort (haiku).
    pub effort: String,
}

/// One value of a single choice, as poly words it in its language.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PluginOption {
    /// `name@marketplace`, the value `choices.plugins` holds.
    pub id: String,
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SkillOption {
    pub name: String,
    /// `repository` (kept in poly) or `catalog` (from its own repository).
    pub kind: String,
    pub description: String,
    pub repo: Option<String>,
    /// Where it is installed; `None` from a kit that does not say.
    pub installed: Option<SkillInstalled>,
}

impl SkillOption {
    /// One that comes with poly (`repository`), not a catalog extra.
    pub fn comes_with_poly(&self) -> bool {
        self.kind == "repository"
    }
}

/// Where a skill is installed, each `None` where poly does not put it
/// (Gentle Shell not found, a project scope, a skill for Claude Code only).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SkillInstalled {
    /// In the Claude Code folder of the profile the kit installs into.
    pub claude: Option<Installed>,
    /// In Gentle Shell's skills folder, or `Builtin` when it comes with it.
    pub gentle: Option<Installed>,
}

/// A skill's state in one engine's skills folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Installed {
    /// There, as install puts it.
    Ok,
    /// There, but not what install puts there now.
    Outdated,
    /// A folder of that name poly did not install.
    Untracked,
    /// Not there.
    Missing,
    /// Comes with the engine itself.
    Builtin,
    /// A state this app does not know yet.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ModelPreset {
    pub value: String,
    pub detail: String,
    /// Empty for the custom preset, which names no models of its own.
    #[serde(deserialize_with = "null_as_default")]
    pub agents: BTreeMap<String, AgentModel>,
}

/// poly writes `null` where a preset has no models (the custom one).
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub personas: Vec<Choice>,
    pub verbosity: Vec<Choice>,
    pub permissions: Vec<Choice>,
    pub components: Vec<Choice>,
    pub plugins: Vec<PluginOption>,
    pub skills: Vec<SkillOption>,
    pub model_presets: Vec<ModelPreset>,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
}

/// The last update check; `None` where nobody checked yet.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Updates {
    /// Commits the kit is behind its remote: the kit's `poly` key, or
    /// `floatAi`, which a kit from before the rename still answers with.
    #[serde(rename = "poly", alias = "floatAi")]
    pub kit: Option<u32>,
    /// Tools with a newer version.
    pub tools: Option<Vec<String>>,
    /// Selected skills with a newer commit.
    pub skills: Option<Vec<String>>,
}

impl Updates {
    pub fn kit_behind(&self) -> bool {
        self.kit.is_some_and(|behind| behind > 0)
    }

    pub fn tools(&self) -> &[String] {
        self.tools.as_deref().unwrap_or_default()
    }

    pub fn skills(&self) -> &[String] {
        self.skills.as_deref().unwrap_or_default()
    }
}

/// Reads `poly api state`'s output (PowerShell may start it with a BOM).
/// One of the kit's events (`{"type": "error", "text": …}`, printed when
/// the state could not be read) is not a state: its text is the error,
/// rather than a page of empty choices.
pub fn parse_state(text: &str) -> Result<State, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if value.get("type").is_some_and(Value::is_string) {
        let said = value
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or(text)
            .to_string();
        return Err(said);
    }
    serde_json::from_value(value).map_err(|e| e.to_string())
}

/// What `poly api save` answers: the file it wrote, or why it refused.
pub fn parse_save(text: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}').trim())
        .map_err(|_| text.trim().to_string())?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return Err(error.to_string());
    }
    match value.get("saved").and_then(Value::as_bool) {
        Some(true) => Ok(value
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()),
        _ => Err(text.trim().to_string()),
    }
}

impl Choices {
    /// The JSON `poly api save` takes: every choice the person can
    /// change, the models only for the custom preset (any other preset
    /// names its own).
    pub fn to_save(&self) -> Value {
        let mut out = Map::new();
        out.insert("persona".into(), json!(self.persona));
        out.insert("verbosity".into(), json!(self.verbosity));
        out.insert("components".into(), json!(self.components));
        out.insert("permissions".into(), json!(self.permissions));
        out.insert("plugins".into(), json!(self.plugins));
        out.insert("skills".into(), json!(self.skills));
        out.insert("modelPreset".into(), json!(self.model_preset));
        if self.model_preset == CUSTOM_PRESET {
            let models: Map<String, Value> = self
                .models
                .iter()
                .map(|(agent, m)| {
                    let mut entry = Map::new();
                    entry.insert("model".into(), json!(m.model));
                    if !m.effort.is_empty() {
                        entry.insert("effort".into(), json!(m.effort));
                    }
                    (agent.clone(), Value::Object(entry))
                })
                .collect();
            out.insert("models".into(), Value::Object(models));
        }
        Value::Object(out)
    }

    /// Adds `value` to a list choice, or takes it out, keeping `all`'s order
    /// so a save does not reorder the file.
    pub fn toggle(list: &mut Vec<String>, value: &str, all: &[String]) {
        if list.iter().any(|v| v == value) {
            list.retain(|v| v != value);
        } else {
            list.push(value.to_string());
            if !all.is_empty() {
                list.sort_by_key(|v| all.iter().position(|a| a == v).unwrap_or(usize::MAX));
            }
        }
    }

    /// Picks a model preset; a named one brings its agents' models, the
    /// custom one keeps the models on screen to edit.
    pub fn pick_preset(&mut self, preset: &str, presets: &[ModelPreset]) {
        self.model_preset = preset.to_string();
        if let Some(found) = presets
            .iter()
            .find(|p| p.value == preset && !p.agents.is_empty())
        {
            self.models = found.agents.clone();
        }
    }
}

/// One line of an action's output under `POLYMATE_EVENTS=json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Section,
    Step,
    Ok,
    Warn,
    Drift,
    Note,
    Say,
    /// A program's own output (git, claude, npm).
    Output,
    Update,
    Done,
    Error,
    /// A line that is not a JSON event (a program poly does not wrap yet).
    Raw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub kind: EventKind,
    pub text: String,
}

/// Reads one output line; `None` for a blank one.
pub fn parse_event(line: &str) -> Option<Event> {
    let line = line.trim_start_matches('\u{feff}').trim_end();
    if line.trim().is_empty() {
        return None;
    }
    let raw = || Event {
        kind: EventKind::Raw,
        text: line.to_string(),
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(line) else {
        return Some(raw());
    };
    let (Some(kind), Some(text)) = (
        map.get("type").and_then(Value::as_str),
        map.get("text").and_then(Value::as_str),
    ) else {
        return Some(raw());
    };
    let kind = match kind {
        "section" => EventKind::Section,
        "step" => EventKind::Step,
        "ok" => EventKind::Ok,
        "warn" => EventKind::Warn,
        "drift" => EventKind::Drift,
        "note" => EventKind::Note,
        "say" => EventKind::Say,
        "output" => EventKind::Output,
        "update" => EventKind::Update,
        "done" => EventKind::Done,
        "error" => EventKind::Error,
        _ => return Some(raw()),
    };
    Some(Event {
        kind,
        text: text.to_string(),
    })
}

/// What the poly screen can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Brings the machine (or the project) to the saved choices.
    Install,
    /// Reports what differs, changing nothing.
    Doctor,
    /// Pulls the newest poly and installs it.
    Upgrade,
    /// Updates these tools.
    UpdateTools(Vec<String>),
    /// Installs these skills at their newest commit.
    UpdateSkills(Vec<String>),
    /// Asks what is newer and saves the answer for `api state`.
    CheckUpdates,
}

impl Action {
    /// poly's arguments for it; `project` adds `-Project` where the
    /// command takes one.
    pub fn args(&self, project: Option<&str>) -> Vec<String> {
        let mut args: Vec<String> = match self {
            Action::Install => vec!["install".into()],
            Action::Doctor => vec!["doctor".into()],
            Action::Upgrade => vec!["upgrade".into()],
            Action::UpdateTools(names) => std::iter::once("tools".to_string())
                .chain(names.iter().cloned())
                .collect(),
            Action::UpdateSkills(names) => std::iter::once("skills".to_string())
                .chain(names.iter().cloned())
                .collect(),
            Action::CheckUpdates => vec!["check-updates".into()],
        };
        let scoped = matches!(
            self,
            Action::Install | Action::Doctor | Action::UpdateSkills(_)
        );
        if let (true, Some(project)) = (scoped, project) {
            args.push("-Project".into());
            args.push(project.to_string());
        }
        args
    }

    /// Whether it changes the machine, so the choices on screen are read
    /// again once it ends.
    pub fn changes_state(&self) -> bool {
        !matches!(self, Action::Doctor)
    }
}

/// `api state` and `api save` for a scope.
pub fn api_args(verb: &str, project: Option<&str>) -> Vec<String> {
    let mut args = vec!["api".to_string(), verb.to_string()];
    if let Some(project) = project {
        args.push("-Project".into());
        args.push(project.to_string());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "\u{feff}{
      \"version\": \"main @ 51e8918\",
      \"scope\": {\"project\": \"\", \"label\": \"global (all projects)\"},
      \"language\": \"en\",
      \"choices\": {
        \"persona\": \"gentleman\", \"verbosity\": \"concise\",
        \"components\": [\"workflow\", \"memory\"], \"permissions\": \"ask\",
        \"allPlugins\": [\"a@m\", \"b@m\", \"c@m\"], \"plugins\": [\"a@m\", \"c@m\"],
        \"allSkills\": [\"x\", \"y\"], \"skills\": [\"x\"],
        \"modelPreset\": \"balanced\",
        \"models\": {\"odd-worker\": {\"model\": \"opus\", \"effort\": \"high\"}}
      },
      \"options\": {
        \"personas\": [{\"value\": \"gentleman\", \"label\": \"Gentleman\", \"detail\": \"warm mentor\"}],
        \"plugins\": [{\"id\": \"a@m\", \"name\": \"a\", \"source\": \"m\"}],
        \"skills\": [{\"name\": \"x\", \"kind\": \"catalog\", \"description\": \"d\", \"repo\": \"o/r\"}],
        \"modelPresets\": [{\"value\": \"economy\", \"detail\": \"cheap\",
          \"agents\": {\"odd-worker\": {\"model\": \"haiku\", \"effort\": \"\"}}},
          {\"value\": \"custom\", \"detail\": \"choose each\", \"agents\": null}],
        \"models\": [\"opus\", \"sonnet\", \"haiku\"], \"efforts\": [\"\", \"low\", \"high\"]
      },
      \"updates\": {\"poly\": 2, \"tools\": [\"codegraph\"], \"skills\": null}
    }";

    #[test]
    fn state_reads_every_part_and_skips_the_bom() {
        let state = parse_state(STATE).unwrap();
        assert_eq!(state.version, "main @ 51e8918");
        assert_eq!(state.choices.plugins, vec!["a@m", "c@m"]);
        assert_eq!(state.choices.models["odd-worker"].model, "opus");
        assert_eq!(state.options.skills[0].repo.as_deref(), Some("o/r"));
        assert!(state.options.model_presets[1].agents.is_empty());
        assert!(state.updates.kit_behind());
        assert_eq!(state.updates.tools(), ["codegraph"]);
        assert!(state.updates.skills().is_empty());
    }

    #[test]
    fn a_kit_from_before_the_rename_still_says_it_is_behind() {
        let state = parse_state(r#"{"updates": {"floatAi": 3}}"#).unwrap();
        assert_eq!(state.updates.kit, Some(3));
    }

    /// Each skill says where it is installed: the Claude Code folder, and
    /// Gentle Shell's or with it; a kit from before says nothing.
    #[test]
    fn a_skill_says_where_it_is_installed() {
        let state = parse_state(
            r#"{"options": {"skills": [
              {"name": "judgment-day", "kind": "repository", "description": "d",
               "installed": {"claude": "outdated", "gentle": "builtin"}},
              {"name": "anatomy", "kind": "catalog", "description": "d",
               "installed": {"claude": "ok", "gentle": null}},
              {"name": "brag", "kind": "catalog", "description": "d",
               "installed": {"claude": "missing", "gentle": "untracked"}},
              {"name": "old", "kind": "catalog", "description": "d"},
              {"name": "new", "kind": "catalog", "description": "d",
               "installed": {"claude": "someday"}}
            ]}}"#,
        )
        .unwrap();
        let skills = &state.options.skills;
        assert!(skills[0].comes_with_poly());
        assert!(!skills[1].comes_with_poly());
        let installed = |i: usize| skills[i].installed.clone().unwrap();
        assert_eq!(installed(0).claude, Some(Installed::Outdated));
        assert_eq!(installed(0).gentle, Some(Installed::Builtin));
        assert_eq!(installed(1).claude, Some(Installed::Ok));
        assert_eq!(installed(1).gentle, None);
        assert_eq!(installed(2).claude, Some(Installed::Missing));
        assert_eq!(installed(2).gentle, Some(Installed::Untracked));
        assert_eq!(skills[3].installed, None);
        assert_eq!(installed(4).claude, Some(Installed::Unknown));
    }

    #[test]
    fn state_rejects_text_that_is_not_json() {
        assert!(parse_state("poly: unknown command").is_err());
    }

    /// The kit prints an error event when it cannot read a folder's
    /// choices; that is the error, not an empty state.
    #[test]
    fn an_error_event_is_not_a_state() {
        assert_eq!(
            parse_state(r#"{"type":"error","text":"poly.local.json is not valid JSON"}"#),
            Err("poly.local.json is not valid JSON".to_string())
        );
        assert!(parse_state(r#"{"updates": {"floatAi": 3}}"#).is_ok());
    }

    #[test]
    fn save_sends_models_only_for_the_custom_preset() {
        let mut choices = parse_state(STATE).unwrap().choices;
        let named = choices.to_save();
        assert!(named.get("models").is_none());
        assert!(named.get("allPlugins").is_none());
        assert_eq!(named["plugins"], json!(["a@m", "c@m"]));
        choices.model_preset = CUSTOM_PRESET.into();
        choices.models.insert(
            "jd-judge-a".into(),
            AgentModel {
                model: "haiku".into(),
                effort: String::new(),
            },
        );
        let custom = choices.to_save();
        assert_eq!(
            custom["models"]["odd-worker"],
            json!({"model": "opus", "effort": "high"})
        );
        assert_eq!(custom["models"]["jd-judge-a"], json!({"model": "haiku"}));
    }

    #[test]
    fn save_answers_read_as_path_or_error() {
        assert_eq!(
            parse_save("{\"saved\":true,\"path\":\"C:/f/poly.local.json\"}"),
            Ok("C:/f/poly.local.json".to_string())
        );
        assert_eq!(
            parse_save("{\"error\":\"unknown persona: pirate\"}"),
            Err("unknown persona: pirate".to_string())
        );
        assert!(parse_save("boom").is_err());
    }

    #[test]
    fn toggling_keeps_the_repository_order() {
        let all: Vec<String> = ["a@m", "b@m", "c@m"].map(String::from).to_vec();
        let mut list: Vec<String> = vec!["c@m".into()];
        Choices::toggle(&mut list, "a@m", &all);
        assert_eq!(list, vec!["a@m", "c@m"]);
        Choices::toggle(&mut list, "c@m", &all);
        assert_eq!(list, vec!["a@m"]);
    }

    #[test]
    fn picking_a_named_preset_brings_its_models() {
        let state = parse_state(STATE).unwrap();
        let mut choices = state.choices.clone();
        choices.pick_preset("economy", &state.options.model_presets);
        assert_eq!(choices.models["odd-worker"].model, "haiku");
        choices.pick_preset(CUSTOM_PRESET, &state.options.model_presets);
        assert_eq!(choices.model_preset, CUSTOM_PRESET);
        assert_eq!(choices.models["odd-worker"].model, "haiku");
    }

    #[test]
    fn events_read_by_type_and_other_lines_stay_raw() {
        assert_eq!(
            parse_event("{\"type\":\"section\",\"text\":\"MCP servers\"}"),
            Some(Event {
                kind: EventKind::Section,
                text: "MCP servers".into()
            })
        );
        assert_eq!(
            parse_event("{\"type\":\"drift\",\"text\":\"differs: CLAUDE.md\"}")
                .unwrap()
                .kind,
            EventKind::Drift
        );
        assert_eq!(
            parse_event("Already up to date.").unwrap().kind,
            EventKind::Raw
        );
        assert_eq!(
            parse_event("{\"type\":\"new\",\"text\":\"x\"}")
                .unwrap()
                .kind,
            EventKind::Raw
        );
        assert_eq!(parse_event("   "), None);
    }

    #[test]
    fn actions_add_the_project_only_where_it_applies() {
        assert_eq!(
            Action::Install.args(Some("C:/p")),
            ["install", "-Project", "C:/p"]
        );
        assert_eq!(Action::Upgrade.args(Some("C:/p")), ["upgrade"]);
        assert_eq!(
            Action::UpdateTools(vec!["codegraph".into()]).args(None),
            ["tools", "codegraph"]
        );
        assert_eq!(
            api_args("state", Some("C:/p")),
            ["api", "state", "-Project", "C:/p"]
        );
        assert!(!Action::Doctor.changes_state());
    }
}
