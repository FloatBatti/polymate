//! The Handoff button: what the agent is asked, out of the chat, so the
//! work can go on in a fresh conversation from `handoff.md` instead of a
//! compacted one (a summary can keep an agent circling the same error).

/// The file the agent writes, in the tab's folder.
pub const FILE: &str = "handoff.md";

/// The six sections the file has, in order.
pub const SECTIONS: [&str; 6] = [
    "Objective",
    "Current state",
    "Files involved",
    "What changed",
    "What failed and why",
    "Next steps",
];

/// How the prompt opens, the same in every version: a restored
/// conversation recognizes the prompt by it ([`is_prompt`]), whatever the
/// rest of its wording was when it was sent.
pub const OPENING: &str =
    "The user is about to clear this conversation and continue in a fresh one.";

/// Whether `text` is the handoff prompt, from this version or an earlier one.
pub fn is_prompt(text: &str) -> bool {
    text.starts_with(OPENING)
}

/// The prompt the button sends (unseen in the chat).
pub fn prompt() -> String {
    let guide = [
        "what this work is meant to achieve, and why",
        "where the work stands: what is done, what is in progress, what was verified and how, and the task or plan file the work follows, if any (such as `odd/tasks/<feature>.md`)",
        "every file that matters, by path, and its role",
        "the changes made so far and the decisions behind them",
        "each approach, command or fix that did not work, and its cause, so it is not retried blindly",
        "the concrete next actions, in order",
    ];
    let sections: Vec<String> = SECTIONS
        .iter()
        .zip(guide)
        .enumerate()
        .map(|(n, (title, what))| format!("{}. {title}: {what}.", n + 1))
        .collect();
    format!(
        "{OPENING} Write a handoff so that session can pick the work up: create or overwrite `{FILE}` in the \
         current working directory with these six sections, each a `##` heading with this \
         name, in this order:\n\n{}\n\nBe specific and factual: paths, commands, error \
         messages, versions. Write it in the language of this conversation. Change no other \
         file. Then reply with one short line saying it is written.",
        sections.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_asks_for_the_file_and_its_six_sections_in_order() {
        let asked = prompt();
        assert!(asked.contains("`handoff.md`"));
        let mut from = 0;
        for (n, section) in SECTIONS.iter().enumerate() {
            let line = format!("{}. {section}:", n + 1);
            let at = asked[from..]
                .find(&line)
                .unwrap_or_else(|| panic!("{line} missing or out of order"));
            from += at + line.len();
        }
        assert!(asked.contains("Change no other file"));
        assert!(
            asked.contains("odd/tasks/<feature>.md"),
            "names the task file to resume"
        );
    }
}
