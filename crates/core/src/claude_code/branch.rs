//! Going back to an earlier prompt of a Claude Code conversation: the
//! prompts a transcript holds, to pick one, and the transcript as it stood
//! before it.
//!
//! Claude Code resumes a conversation up to one of its entries with
//! `--resume <id> --resume-session-at <entry> --fork-session`: a new
//! conversation holding that entry and the ones it follows, the original
//! left as it was.

use serde_json::Value;
use std::collections::HashMap;

/// A prompt the person sent, as a transcript saved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The prompt's entry (`uuid`).
    pub id: String,
    /// The entry it follows (`parentUuid`): `None` for a conversation's
    /// first prompt, which follows nothing.
    pub parent: Option<String>,
    /// What was typed: a slash command as `/name args`.
    pub text: String,
}

/// The prompts the person sent in transcript `text`, oldest first: neither
/// tool results, nor what Claude Code added (meta, compaction summaries,
/// a subagent's), nor the Handoff button's prompt.
pub fn prompts(text: &str) -> Vec<Prompt> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|record| prompt(&record))
        .collect()
}

fn prompt(record: &Value) -> Option<Prompt> {
    if record["type"] != "user"
        || record["isSidechain"] == true
        || !record["parent_tool_use_id"].is_null()
        || record["isCompactSummary"] == true
        || record["isVisibleInTranscriptOnly"] == true
        || record["isMeta"] == true
    {
        return None;
    }
    let content = &record["message"]["content"];
    let text = match super::typed_command(content) {
        Some(typed) => typed,
        None => match content {
            Value::String(text) => text.clone(),
            Value::Array(blocks) => {
                if blocks.iter().any(|block| block["type"] == "tool_result") {
                    return None;
                }
                blocks
                    .iter()
                    .filter(|block| block["type"] == "text")
                    .filter_map(|block| block["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            _ => return None,
        },
    };
    if crate::handoff::is_prompt(&text) {
        return None;
    }
    Some(Prompt {
        id: record["uuid"].as_str()?.to_string(),
        parent: record["parentUuid"].as_str().map(str::to_string),
        text,
    })
}

/// Transcript `text` cut at entry `at`: only the lines of `at` and the
/// entries it follows, as a resume at `at` holds them. A compaction's
/// boundary, which follows nothing, goes on through the entry it summed up
/// (`logicalParentUuid`). Empty when no entry is `at`.
pub fn until(text: &str, at: &str) -> String {
    let records: Vec<(&str, Value)> = text
        .lines()
        .filter_map(|line| Some((line, serde_json::from_str::<Value>(line).ok()?)))
        .collect();
    let parents: HashMap<&str, Option<&str>> = records
        .iter()
        .filter_map(|(_, record)| {
            let id = record["uuid"].as_str()?;
            let parent = record["parentUuid"]
                .as_str()
                .or_else(|| record["logicalParentUuid"].as_str());
            Some((id, parent))
        })
        .collect();
    let mut kept = std::collections::HashSet::new();
    let mut next = parents.contains_key(at).then_some(at);
    while let Some(id) = next {
        if !kept.insert(id) {
            break;
        }
        next = parents.get(id).copied().flatten();
    }
    records
        .iter()
        .filter(|(_, record)| record["uuid"].as_str().is_some_and(|id| kept.contains(id)))
        .map(|(line, _)| format!("{line}\n"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn transcript(records: &[Value]) -> String {
        records.iter().map(|record| format!("{record}\n")).collect()
    }

    fn user(id: &str, parent: Option<&str>, content: Value) -> Value {
        json!({"type": "user", "uuid": id, "parentUuid": parent, "message": {"role": "user", "content": content}})
    }

    fn assistant(id: &str, parent: &str, text: &str) -> Value {
        json!({"type": "assistant", "uuid": id, "parentUuid": parent, "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
    }

    #[test]
    fn the_prompts_are_what_the_person_typed_with_the_entry_each_follows() {
        let text = transcript(&[
            user("u1", None, json!("first")),
            assistant("a1", "u1", "one"),
            json!({"type": "user", "uuid": "r1", "parentUuid": "a1", "message": {"content": [{"type": "tool_result", "tool_use_id": "t", "content": "ok"}]}}),
            json!({"type": "user", "uuid": "m1", "parentUuid": "r1", "isMeta": true, "message": {"content": "caveat"}}),
            user(
                "u2",
                Some("r1"),
                json!([{"type": "text", "text": "second"}, {"type": "image"}]),
            ),
            user(
                "u3",
                Some("u2"),
                json!("<command-name>/review</command-name><command-args>PR 12</command-args>"),
            ),
            json!({"type": "user", "uuid": "s1", "parentUuid": "u3", "isSidechain": true, "message": {"content": "a subagent's"}}),
        ]);
        assert_eq!(
            prompts(&text),
            [
                Prompt {
                    id: "u1".into(),
                    parent: None,
                    text: "first".into()
                },
                Prompt {
                    id: "u2".into(),
                    parent: Some("r1".into()),
                    text: "second".into()
                },
                Prompt {
                    id: "u3".into(),
                    parent: Some("u2".into()),
                    text: "/review PR 12".into()
                },
            ]
        );
    }

    #[test]
    fn a_transcript_cut_at_an_entry_keeps_it_and_what_it_follows() {
        let text = transcript(&[
            json!({"type": "summary", "summary": "no uuid"}),
            user("u1", None, json!("first")),
            assistant("a1", "u1", "one"),
            user("u2", Some("a1"), json!("second")),
            assistant("a2", "u2", "two"),
            // A branch an earlier rewind left in the same file.
            user("x1", Some("a1"), json!("other")),
        ]);
        let cut = until(&text, "a1");
        assert_eq!(
            cut,
            transcript(
                &text
                    .lines()
                    .skip(1)
                    .take(2)
                    .map(|l| serde_json::from_str(l).unwrap())
                    .collect::<Vec<Value>>()
            )
        );
        let branch = until(&text, "x1");
        assert_eq!(
            prompts(&branch)
                .iter()
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            ["first", "other"]
        );
        assert_eq!(until(&text, "missing"), "");
    }

    #[test]
    fn a_cut_after_a_compaction_goes_on_through_the_entry_it_summed_up() {
        let text = transcript(&[
            user("u1", None, json!("first")),
            assistant("a1", "u1", "one"),
            json!({"type": "system", "subtype": "compact_boundary", "uuid": "b1", "parentUuid": null, "logicalParentUuid": "a1"}),
            user("u2", Some("b1"), json!("second")),
        ]);
        assert_eq!(until(&text, "u2").lines().count(), 4);
    }
}
