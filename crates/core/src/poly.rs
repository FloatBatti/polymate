//! Poly, the app's help assistant: it explains how to use Polymate and its
//! best practices, from the app's own documentation and a read-only
//! snapshot of this installation. It has no tools: every answer is one
//! model call that is given the text it may use.
//!
//! An answer takes two calls on the same engine. The first sees only the
//! documentation's table of contents and picks the sections the question
//! needs ([`route_prompt`], [`parse_route`]); the second answers from those
//! sections ([`answer_prompt`]). The documentation is too long to send
//! whole with every question, and a question in Spanish shares few words
//! with English docs, so the model picks the sections, not a word match.

/// What Poly is, as the engine's system prompt.
pub const SYSTEM: &str = "You are Poly, the help assistant built into Polymate, a desktop app \
     that hosts AI coding agents (Gentle Shell and Claude Code). You only explain how to use \
     Polymate, its kit and the agents it hosts, and good practices with them, from the \
     documentation and the installation snapshot you are given. You have no tools: you \
     cannot read files, run commands or change anything. When something must be done, say \
     exactly what the person should click or run, and why. Never ask for passwords, tokens \
     or keys, and never repeat one. When the documentation and the snapshot do not answer \
     the question, say so plainly instead of guessing. When the problem looks like a bug in \
     Polymate itself, say so and write a short bug report the person can send: what they \
     did, what happened, what they expected, and the snapshot's relevant lines. Always \
     answer in the language the person wrote in.";

/// The most sections an answer is given.
pub const MAX_SECTIONS: usize = 4;

/// The most earlier exchanges sent with a question, newest kept.
pub const MAX_HISTORY: usize = 6;

/// The longest question or earlier answer sent; the rest is left out.
pub const MAX_TURN_CHARS: usize = 4_000;

/// One documentation section: its id (`doc:n`), its title path and text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub text: String,
}

/// One earlier exchange of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub question: String,
    pub answer: String,
}

/// `markdown` split at its `##` and `###` headings, each section titled by
/// its heading path (`Agents and control › Kit`) and keyed `<doc>:<n>`. The
/// text before the first heading is the document's introduction. A heading
/// inside a fenced code block is code, not a heading.
pub fn sections(doc: &str, doc_title: &str, markdown: &str) -> Vec<Section> {
    let mut out = Vec::new();
    let mut parent = String::new();
    let mut title = doc_title.to_string();
    let mut text = String::new();
    let mut fenced = false;
    let push = |title: &str, text: &mut String, out: &mut Vec<Section>| {
        let body = text.trim();
        if !body.is_empty() {
            out.push(Section {
                id: format!("{doc}:{}", out.len() + 1),
                title: title.to_string(),
                text: body.to_string(),
            });
        }
        text.clear();
    };
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let heading = (!fenced)
            .then(|| {
                line.strip_prefix("### ")
                    .map(|h| (3, h))
                    .or_else(|| line.strip_prefix("## ").map(|h| (2, h)))
            })
            .flatten();
        match heading {
            Some((level, name)) => {
                push(&title, &mut text, &mut out);
                let name = name.trim();
                if level == 2 {
                    parent = name.to_string();
                    title = format!("{doc_title} › {name}");
                } else if parent.is_empty() {
                    title = format!("{doc_title} › {name}");
                } else {
                    title = format!("{doc_title} › {parent} › {name}");
                }
            }
            None => {
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    push(&title, &mut text, &mut out);
    out
}

/// One line per section: `id — title`.
pub fn table_of_contents(sections: &[Section]) -> String {
    sections
        .iter()
        .map(|section| format!("{} — {}", section.id, section.title))
        .collect::<Vec<_>>()
        .join("\n")
}

fn clip(text: &str) -> String {
    let mut clipped: String = text.chars().take(MAX_TURN_CHARS).collect();
    if clipped.len() < text.len() {
        clipped.push('…');
    }
    clipped
}

fn history_block(history: &[Turn]) -> String {
    let start = history.len().saturating_sub(MAX_HISTORY);
    history[start..]
        .iter()
        .map(|turn| {
            format!(
                "Person: {}\nPoly: {}",
                clip(&turn.question),
                clip(&turn.answer)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The first call: which sections the question needs.
pub fn route_prompt(toc: &str, snapshot: &str, history: &[Turn], question: &str) -> String {
    let history = history_block(history);
    format!(
        "Pick the documentation sections needed to answer the person's question.\n\
         Reply with their ids only, one per line, at most {MAX_SECTIONS}, most useful first. \
         Reply NONE when the question needs no documentation (a greeting, or something the \
         snapshot alone answers). Write nothing else.\n\
         \n\
         <table_of_contents>\n{toc}\n</table_of_contents>\n\
         \n\
         <installation_snapshot>\n{snapshot}\n</installation_snapshot>\n\
         \n\
         <conversation>\n{history}\n</conversation>\n\
         \n\
         <question>\n{}\n</question>",
        clip(question)
    )
}

/// The ids the first call picked, in order, known ones only, at most
/// [`MAX_SECTIONS`].
pub fn parse_route<'a>(reply: &str, sections: &'a [Section]) -> Vec<&'a Section> {
    let mut picked: Vec<&Section> = Vec::new();
    for token in reply.split(|c: char| c.is_whitespace() || c == ',' || c == '`') {
        let token = token.trim_matches(|c: char| !c.is_alphanumeric() && c != ':' && c != '-');
        if let Some(section) = sections.iter().find(|section| section.id == token)
            && !picked.iter().any(|kept| kept.id == section.id)
        {
            picked.push(section);
        }
        if picked.len() == MAX_SECTIONS {
            break;
        }
    }
    picked
}

/// The second call: the answer, from the picked sections.
pub fn answer_prompt(
    picked: &[&Section],
    snapshot: &str,
    history: &[Turn],
    question: &str,
) -> String {
    let docs = if picked.is_empty() {
        "(none needed)".to_string()
    } else {
        picked
            .iter()
            .map(|section| format!("## {}\n\n{}", section.title, section.text))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let history = history_block(history);
    format!(
        "Answer the person's question as Poly, in the language they wrote in. Use the \
         documentation and the installation snapshot below; say when they do not cover it. \
         Be brief and concrete: name the exact buttons, menus and commands. Use short \
         paragraphs or a short list, and a fenced code block for any command.\n\
         \n\
         <documentation>\n{docs}\n</documentation>\n\
         \n\
         <installation_snapshot>\n{snapshot}\n</installation_snapshot>\n\
         \n\
         <conversation>\n{history}\n</conversation>\n\
         \n\
         <question>\n{}\n</question>",
        clip(question)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "Intro line.\n\
        \n\
        ## Agents\n\
        \n\
        About agents.\n\
        \n\
        ### Kit — setup\n\
        \n\
        Install and check.\n\
        \n\
        ```md\n\
        ## not a heading\n\
        ```\n\
        \n\
        ## Empty\n\
        \n\
        ### Usage\n\
        \n\
        Windows.\n";

    #[test]
    fn a_document_splits_at_its_headings_with_their_path() {
        let found = sections("features", "Features", DOC);
        let titles: Vec<(&str, &str)> = found
            .iter()
            .map(|s| (s.id.as_str(), s.title.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                ("features:1", "Features"),
                ("features:2", "Features › Agents"),
                ("features:3", "Features › Agents › Kit — setup"),
                ("features:4", "Features › Empty › Usage"),
            ],
            "an empty section is left out"
        );
        assert!(
            found[2].text.contains("## not a heading"),
            "a heading inside code stays in the text"
        );
        assert_eq!(
            table_of_contents(&found[..2]),
            "features:1 — Features\nfeatures:2 — Features › Agents"
        );
    }

    #[test]
    fn the_route_keeps_known_ids_in_order_without_repeats() {
        let found = sections("features", "Features", DOC);
        let picked = |reply: &str| -> Vec<String> {
            parse_route(reply, &found)
                .into_iter()
                .map(|s| s.id.clone())
                .collect()
        };
        assert_eq!(
            picked("features:3\n- `features:2`, features:3\nfeatures:99"),
            ["features:3", "features:2"]
        );
        assert!(picked("NONE").is_empty());
        let many = (0..10)
            .map(|_| "features:1 features:2 features:3 features:4 ")
            .collect::<String>();
        assert_eq!(picked(&many).len(), MAX_SECTIONS.min(4));
    }

    #[test]
    fn the_prompts_carry_what_they_need_and_cap_the_conversation() {
        let found = sections("features", "Features", DOC);
        let history: Vec<Turn> = (0..10)
            .map(|n| Turn {
                question: format!("q{n}"),
                answer: format!("a{n}"),
            })
            .collect();
        let routed = route_prompt(
            "features:1 — Features",
            "Gentle Shell: 1.6.0",
            &history,
            "¿Cómo?",
        );
        assert!(routed.contains("features:1 — Features"));
        assert!(routed.contains("Gentle Shell: 1.6.0"));
        assert!(routed.contains("¿Cómo?"));
        assert!(!routed.contains("q3"), "only the last exchanges");
        assert!(routed.contains("q4") && routed.contains("a9"));

        let answer = answer_prompt(&[&found[2]], "snap", &[], &"x".repeat(MAX_TURN_CHARS + 50));
        assert!(answer.contains("## Features › Agents › Kit — setup"));
        assert!(answer.contains("Install and check."));
        assert!(answer.contains(&format!("{}…", "x".repeat(MAX_TURN_CHARS))));
        assert!(answer_prompt(&[], "snap", &[], "hola").contains("(none needed)"));
    }
}
