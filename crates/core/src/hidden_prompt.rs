//! A prompt the app sends the agent out of the chat (the Handoff button).
//! Both engines take it as one command line: Pi runs it as the app's
//! extension command, which adds it to the conversation unseen
//! (`display: false`); Claude Code tabs write it as a user message whose
//! echo is dropped.

use serde_json::{Value, json};

/// The extension command (`gentle-ui.ts`).
pub const COMMAND: &str = "gentle-ui:prompt";

/// The custom message type Pi keeps it as.
pub const MESSAGE: &str = "gentle-ui.prompt";

/// The command line that sends `text` out of the chat.
pub fn command(text: &str) -> String {
    format!("/{COMMAND} {}", json!({ "text": text }))
}

/// The text a [`command`] line carries; `None` for any other message.
pub fn parse(message: &str) -> Option<String> {
    let args = message
        .trim_start()
        .strip_prefix('/')?
        .strip_prefix(COMMAND)?;
    if !args.starts_with(char::is_whitespace) {
        return None;
    }
    let value: Value = serde_json::from_str(args.trim()).ok()?;
    let text = value["text"].as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_carries_its_text_back() {
        let text = "Write handoff.md.\n\n1. \"Objective\"";
        let line = command(text);
        assert!(line.starts_with("/gentle-ui:prompt {"), "{line}");
        assert!(!line.contains('\n'), "one line: {line}");
        assert_eq!(parse(&line).as_deref(), Some(text));
    }

    #[test]
    fn other_messages_are_not_hidden_prompts() {
        assert_eq!(parse("Write handoff.md."), None);
        assert_eq!(parse("/gentle-ui:promptly {\"text\":\"x\"}"), None);
        assert_eq!(parse("/gentle-ui:prompt not json"), None);
        assert_eq!(parse("/gentle-ui:prompt {\"text\":\"  \"}"), None);
        assert_eq!(parse("/gentle-ui:event {\"text\":\"x\"}"), None);
    }
}
