use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One stdout record.
#[derive(Debug, Clone)]
pub enum Record {
    Response(Response),
    Ui(UiRequest),
    /// Any other record is a session event; kept as JSON because its shape
    /// depends on `type` and Pi adds event types over time.
    Event(Value),
    /// A blank line.
    Empty,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Response {
    pub id: Option<String>,
    #[serde(default)]
    pub command: String,
    pub success: bool,
    #[serde(default)]
    pub data: Value,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UiRequest {
    pub id: String,
    /// Dialogs auto-resolve on the agent side after this many milliseconds.
    pub timeout: Option<u64>,
    #[serde(flatten)]
    pub method: UiMethod,
}
/// The answer (`UiAnswer::Value`) to a confirm dialog that offers to allow
/// from now on ([`UiMethod::Confirm`]'s `always`).
pub const ALWAYS: &str = "always";

/// The field of an `extension_ui_request` record a server adds for a Claude
/// Code confirm that offers [`ALWAYS`]: what it remembers. Only a tab that
/// knows its session runs Claude Code reads it ([`claude_always`]).
pub const CLAUDE_ALWAYS: &str = "claudeAlways";

impl UiRequest {
    /// This request as the `extension_ui_request` record Pi would write,
    /// with [`CLAUDE_ALWAYS`] when it offers to allow from now on.
    pub fn to_record(&self) -> Value {
        let mut record = serde_json::to_value(self).unwrap_or_default();
        if let Some(object) = record.as_object_mut() {
            object.insert("type".into(), "extension_ui_request".into());
            object.retain(|_, value| !value.is_null());
            if let UiMethod::Confirm {
                always: Some(always),
                ..
            } = &self.method
            {
                object.insert(
                    CLAUDE_ALWAYS.into(),
                    serde_json::to_value(always).unwrap_or_default(),
                );
            }
        }
        record
    }
}

/// What a Claude Code confirm `record` relayed by a server offers to allow
/// from now on ([`UiRequest::to_record`]); `None` when it offers nothing.
pub fn claude_always(record: &Value) -> Option<Vec<Remembered>> {
    let always: Vec<Remembered> =
        serde_json::from_value(record.get(CLAUDE_ALWAYS)?.clone()).ok()?;
    (!always.is_empty()).then_some(always)
}

/// One thing allowing from now on remembers, for the app to put in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remembered {
    pub what: Remember,
    /// Where Claude Code keeps it.
    pub place: RememberPlace,
}

/// What [`Remembered`] allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Remember {
    /// These rules, as Claude Code writes them (`Bash(npm test:*)`).
    Rules(Vec<String>),
    /// Editing files without asking.
    AcceptEdits,
    /// Working in these folders too.
    Folders(Vec<String>),
}

/// Where Claude Code keeps a [`Remembered`] permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RememberPlace {
    /// This conversation only.
    Session,
    /// This project, for you: `.claude/settings.local.json`.
    Local,
    /// This project, for everyone: `.claude/settings.json`.
    Project,
    /// Every project: the Claude profile's `settings.json`.
    User,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "method")]
pub enum UiMethod {
    #[serde(rename = "select")]
    Select {
        #[serde(default)]
        title: String,
        #[serde(default)]
        options: Vec<String>,
    },
    #[serde(rename = "confirm")]
    Confirm {
        #[serde(default)]
        title: String,
        #[serde(default)]
        message: String,
        /// What answering [`ALWAYS`] remembers, when the dialog offers it:
        /// only a Claude Code tab's permission prompt does, never a record
        /// read from an agent.
        #[serde(skip)]
        always: Option<Vec<Remembered>>,
    },
    #[serde(rename = "input")]
    Input {
        #[serde(default)]
        title: String,
        placeholder: Option<String>,
    },
    #[serde(rename = "editor")]
    Editor {
        #[serde(default)]
        title: String,
        prefill: Option<String>,
    },
    #[serde(rename = "notify")]
    Notify {
        #[serde(default)]
        message: String,
        #[serde(rename = "notifyType")]
        notify_type: Option<String>,
    },
    #[serde(rename = "setStatus")]
    SetStatus {
        #[serde(rename = "statusKey")]
        key: String,
        #[serde(rename = "statusText")]
        text: Option<String>,
    },
    #[serde(rename = "setWidget")]
    SetWidget {
        #[serde(rename = "widgetKey")]
        key: String,
        #[serde(rename = "widgetLines")]
        lines: Option<Vec<String>>,
        #[serde(rename = "widgetPlacement")]
        placement: Option<String>,
    },
    #[serde(rename = "setTitle")]
    SetTitle {
        #[serde(default)]
        title: String,
    },
    #[serde(rename = "set_editor_text")]
    SetEditorText {
        #[serde(default)]
        text: String,
    },
    #[serde(other)]
    Unknown,
}

impl UiMethod {
    /// Dialog methods block the extension until answered.
    pub fn is_dialog(&self) -> bool {
        matches!(
            self,
            Self::Select { .. } | Self::Confirm { .. } | Self::Input { .. } | Self::Editor { .. }
        )
    }

    /// Whether this dialog can take `answer`: any can be cancelled, a
    /// confirm takes yes or no, a select one of its options, an input or an
    /// editor any text.
    pub fn accepts(&self, answer: &crate::UiAnswer) -> bool {
        use crate::UiAnswer;
        match (self, answer) {
            (_, UiAnswer::Cancelled) => true,
            (Self::Confirm { .. }, UiAnswer::Confirmed(_)) => true,
            // Allow from now on, where the prompt offers it.
            (
                Self::Confirm {
                    always: Some(always),
                    ..
                },
                UiAnswer::Value(value),
            ) => value == ALWAYS && !always.is_empty(),
            (Self::Select { options, .. }, UiAnswer::Value(value)) => options.contains(value),
            (Self::Input { .. } | Self::Editor { .. }, UiAnswer::Value(_)) => true,
            _ => false,
        }
    }
}

/// Parse one LF-terminated record (the terminator and an optional CR are stripped).
pub fn parse_record(line: &[u8]) -> Result<Record> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(Record::Empty);
    }
    let value: Value = serde_json::from_slice(line)?;
    Ok(match value.get("type").and_then(Value::as_str) {
        Some("response") => Record::Response(serde_json::from_value(value)?),
        Some("extension_ui_request") => Record::Ui(serde_json::from_value(value)?),
        _ => Record::Event(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_line_separators_stay_inside_one_record() {
        let line = "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"delta\":\"a\u{2028}b\"}}\r\n";
        let Record::Event(event) = parse_record(line.as_bytes()).unwrap() else {
            panic!("expected event");
        };
        assert_eq!(event["assistantMessageEvent"]["delta"], "a\u{2028}b");
    }

    /// A confirm takes Always only where it offers it: a server checks a
    /// device's answer before Claude Code gets it.
    #[test]
    fn a_confirm_takes_always_only_where_it_offers_it() {
        use crate::UiAnswer;
        let confirm = |always: Option<Vec<Remembered>>| UiMethod::Confirm {
            title: "Bash".into(),
            message: "npm test".into(),
            always,
        };
        let offered = confirm(Some(vec![Remembered {
            what: Remember::AcceptEdits,
            place: RememberPlace::Session,
        }]));
        assert!(offered.accepts(&UiAnswer::Value(ALWAYS.into())));
        assert!(!offered.accepts(&UiAnswer::Value("sometimes".into())));
        assert!(!confirm(None).accepts(&UiAnswer::Value(ALWAYS.into())));
        assert!(!confirm(Some(Vec::new())).accepts(&UiAnswer::Value(ALWAYS.into())));
        assert!(confirm(None).accepts(&UiAnswer::Confirmed(true)));
    }

    #[test]
    fn responses_and_failures_parse() {
        let ok = br#"{"id":"gs-1","type":"response","command":"get_state","success":true,"data":{"isStreaming":false}}"#;
        let Record::Response(r) = parse_record(ok).unwrap() else {
            panic!()
        };
        assert_eq!(r.id.as_deref(), Some("gs-1"));
        assert!(r.success);
        assert_eq!(r.data["isStreaming"], false);

        let parse_error = br#"{"type":"response","command":"parse","success":false,"error":"bad"}"#;
        let Record::Response(r) = parse_record(parse_error).unwrap() else {
            panic!()
        };
        assert!(r.id.is_none() && !r.success);
        assert_eq!(r.error.as_deref(), Some("bad"));
    }

    #[test]
    fn ui_requests_map_wire_names() {
        let widget = br#"{"type":"extension_ui_request","id":"u1","method":"setWidget","widgetKey":"gentle-agents","widgetLines":["{}"]}"#;
        let Record::Ui(req) = parse_record(widget).unwrap() else {
            panic!()
        };
        assert_eq!(req.id, "u1");
        match req.method {
            UiMethod::SetWidget { key, lines, .. } => {
                assert_eq!(key, "gentle-agents");
                assert_eq!(lines.unwrap(), vec!["{}".to_string()]);
            }
            other => panic!("unexpected {other:?}"),
        }

        // A cleared status omits statusText.
        let clear = br#"{"type":"extension_ui_request","id":"u2","method":"setStatus","statusKey":"gentle:yolo"}"#;
        let Record::Ui(req) = parse_record(clear).unwrap() else {
            panic!()
        };
        assert!(matches!(req.method, UiMethod::SetStatus { text: None, .. }));

        let select = br#"{"type":"extension_ui_request","id":"u3","method":"select","title":"Allow?","options":["Allow","Block"],"timeout":1000}"#;
        let Record::Ui(req) = parse_record(select).unwrap() else {
            panic!()
        };
        assert!(req.method.is_dialog());

        let future = br#"{"type":"extension_ui_request","id":"u4","method":"somethingNew"}"#;
        let Record::Ui(req) = parse_record(future).unwrap() else {
            panic!()
        };
        assert!(matches!(req.method, UiMethod::Unknown));

        // Only a Claude Code tab's own prompt offers to allow from now on:
        // an agent's record cannot.
        let confirm = br#"{"type":"extension_ui_request","id":"u5","method":"confirm","title":"Go?","always":"everything"}"#;
        let Record::Ui(req) = parse_record(confirm).unwrap() else {
            panic!()
        };
        assert!(matches!(req.method, UiMethod::Confirm { always: None, .. }));
    }
}
