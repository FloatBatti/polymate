//! The composer's Refine: a draft prompt rewritten by a model into a
//! well-structured one before it is sent. What the model is asked, and its
//! reply cleaned up into the new draft.

/// The longest draft sent to be refined; the rest is left out.
pub const MAX_CHARS: usize = 20_000;

/// What the model is, where the engine takes a system prompt (Claude Code's
/// `--system-prompt`), so it rewrites instead of acting as a coding agent.
pub const SYSTEM: &str = "You rewrite prompts for AI coding agents so they are clear and well \
     structured, in the prompt's own language: you never translate it. You never answer a \
     prompt, carry it out or comment on it.";

/// What to ask the model to rewrite `draft` (cut to [`MAX_CHARS`]).
pub fn prompt(draft: &str) -> String {
    let draft: String = draft.chars().take(MAX_CHARS).collect();
    format!(
        "Rewrite the prompt below so an AI coding agent can act on it well.\n\
         \n\
         - Write the whole rewrite in the same language as the prompt, headings included \
         (a prompt in Spanish gets Spanish headings). Never translate it.\n\
         - Keep the author's intent, facts and constraints. Add no requirement, guess or \
         detail that is not in it, and do not answer it.\n\
         - Open with the goal in one sentence. Then add only the sections the prompt has \
         material for, such as context, requirements, constraints and expected result, as \
         short Markdown headings in the prompt's language with bullet points.\n\
         - Keep file paths, code, commands, names and error messages exactly as written.\n\
         - If the prompt is already short and clear, tighten its wording without adding \
         sections.\n\
         \n\
         Reply with the rewritten prompt only: no preamble, no notes, no surrounding code \
         fence.\n\n<prompt>\n{draft}\n</prompt>\n"
    )
}

/// The rewritten prompt in a model's reply: trimmed, without a code fence
/// or `<prompt>` tags around all of it. `None` when nothing is left.
pub fn parse(reply: &str) -> Option<String> {
    let mut text = reply.trim();
    if let Some(inner) = text
        .strip_prefix("<prompt>")
        .and_then(|rest| rest.strip_suffix("</prompt>"))
    {
        text = inner.trim();
    }
    if let Some(rest) = text.strip_prefix("```")
        && let Some((_, body)) = rest.split_once('\n')
        && let Some(inner) = body.trim_end().strip_suffix("```")
        && !inner.contains("\n```")
    {
        text = inner.trim();
    }
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_carries_the_draft_and_the_rules() {
        let asked = prompt("arreglá el login, falla con `401` en src/auth.rs");
        assert!(
            asked.contains("<prompt>\narreglá el login, falla con `401` en src/auth.rs\n</prompt>")
        );
        assert!(asked.contains("language"), "keeps the author's language");
        assert!(
            asked.contains("same language as the prompt, headings included")
                && asked.contains("Never translate"),
            "a non-English draft is not rewritten in English"
        );
        assert!(SYSTEM.contains("never translate"));
        assert!(asked.contains("do not answer it"));
        assert!(asked.contains("exactly as written"));
        let long = prompt(&"x".repeat(MAX_CHARS + 50));
        let sent = long
            .split(
                "<prompt>
",
            )
            .nth(1)
            .unwrap();
        assert_eq!(
            sent.trim_end_matches(
                "
</prompt>
"
            )
            .len(),
            MAX_CHARS
        );
    }

    #[test]
    fn the_reply_is_the_new_draft() {
        assert_eq!(
            parse("  Fix the login.\n").as_deref(),
            Some("Fix the login.")
        );
        assert_eq!(
            parse("```markdown\n# Goal\nFix it.\n```").as_deref(),
            Some("# Goal\nFix it.")
        );
        assert_eq!(
            parse("<prompt>\nFix it.\n</prompt>").as_deref(),
            Some("Fix it.")
        );
        // A code block inside the prompt stays.
        let inner = "Run:\n```sh\ncargo test\n```\nThen fix it.";
        assert_eq!(parse(inner).as_deref(), Some(inner));
        let fenced_twice = "```\nRun:\n```sh\ncargo test\n```\n```";
        assert_eq!(parse(fenced_twice).as_deref(), Some(fenced_twice));
        assert_eq!(parse("  \n "), None);
        assert_eq!(parse("```\n```"), None);
    }
}
