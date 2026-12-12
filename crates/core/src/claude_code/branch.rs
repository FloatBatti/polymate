//! Going back to an earlier prompt of a Claude Code conversation: the
//! prompts a transcript holds, to pick one, and the transcript as it stood
//! before it.
//!
//! Claude Code resumes a conversation up to one of its entries with
//! `--resume <id> --resume-session-at <entry> --fork-session`: a new
//! conversation holding that entry and the ones it follows, the original
//! left as it was.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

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
/// a subagent's, its own notes), nor the Handoff button's prompt.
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
        || super::own_note(record)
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
///
/// Calls an answer makes at once are saved one an entry, and so are their
/// results, each following its call: the entries after them follow only the
/// last result saved. The rest of such an answer (the entries with its
/// `message.id`) and its calls' results are kept too, as far as `at`.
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
    let mut chain = HashSet::new();
    let mut next = parents.contains_key(at).then_some(at);
    while let Some(id) = next {
        if !chain.insert(id) {
            break;
        }
        next = parents.get(id).copied().flatten();
    }
    let chained = |record: &Value| record["uuid"].as_str().is_some_and(|id| chain.contains(id));
    let mut answers = HashSet::new();
    // The calls that have their result: another one is another branch's.
    let mut ended = HashSet::new();
    for (_, record) in records.iter().filter(|(_, record)| chained(record)) {
        if record["type"] == "assistant" {
            answers.extend(record["message"]["id"].as_str());
        }
        ended.extend(block_ids(record, "tool_result", "tool_use_id"));
    }
    let mut calls = HashSet::new();
    let mut past = false;
    records
        .iter()
        .filter(|(_, record)| {
            let Some(id) = record["uuid"].as_str() else {
                return false;
            };
            let keep = chained(record)
                || !past
                    && match record["type"].as_str() {
                        Some("assistant") => record["message"]["id"]
                            .as_str()
                            .is_some_and(|id| answers.contains(id)),
                        Some("user") => block_ids(record, "tool_result", "tool_use_id")
                            .any(|call| calls.contains(call) && !ended.contains(call)),
                        _ => false,
                    };
            if keep {
                calls.extend(block_ids(record, "tool_use", "id"));
                ended.extend(block_ids(record, "tool_result", "tool_use_id"));
            }
            past |= id == at;
            keep
        })
        .map(|(line, _)| format!("{line}\n"))
        .collect()
}

/// The `key` of each of `record`'s content blocks of `kind`.
fn block_ids<'a>(
    record: &'a Value,
    kind: &'static str,
    key: &'static str,
) -> impl Iterator<Item = &'a str> {
    record["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |block| block["type"] == kind)
        .filter_map(move |block| block[key].as_str())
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

    /// The tab shows neither, and a rewind finds a message by its place
    /// among the prompts.
    #[test]
    fn claude_codes_own_notes_are_not_prompts() {
        let text = transcript(&[
            user("u1", None, json!("yes")),
            user(
                "n1",
                Some("u1"),
                json!("<local-command-stdout>Set model to `opus`</local-command-stdout>"),
            ),
            user(
                "n2",
                Some("n1"),
                json!("<task-notification>\n<task-id>b1</task-id>\n</task-notification>"),
            ),
            user("u2", Some("n2"), json!("yes")),
        ]);
        let ids: Vec<String> = prompts(&text).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["u1", "u2"]);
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

    /// An assistant entry of answer `message` that calls tool `call`.
    fn calls(id: &str, parent: &str, message: &str, call: &str) -> Value {
        json!({"type": "assistant", "uuid": id, "parentUuid": parent, "message": {"id": message, "role": "assistant", "content": [
            {"type": "tool_use", "id": call, "name": "TaskCreate", "input": {"subject": call}}]}})
    }

    fn result(id: &str, parent: &str, call: &str) -> Value {
        json!({"type": "user", "uuid": id, "parentUuid": parent, "sourceToolAssistantUUID": parent, "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": call, "content": "ok"}]}})
    }

    /// The entries of `records` a cut at `at` keeps, in its order.
    fn kept(records: &[Value], at: &str) -> Vec<String> {
        until(&transcript(records), at)
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .map(|record| record["uuid"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_cut_keeps_parallel_calls_with_their_results() {
        let start = [
            user("u1", None, json!("go")),
            calls("a1", "u1", "m1", "c1"),
            calls("a2", "a1", "m1", "c2"),
        ];
        // The results in the calls' order: the first is off the chain.
        let in_order = [
            &start[..],
            &[
                result("r1", "a1", "c1"),
                result("r2", "a2", "c2"),
                user("u2", Some("r2"), json!("next")),
            ],
        ]
        .concat();
        assert_eq!(kept(&in_order, "r2"), ["u1", "a1", "a2", "r1", "r2"]);
        assert_eq!(kept(&in_order, "u2"), ["u1", "a1", "a2", "r1", "r2", "u2"]);
        // Out of order: the second call is off the chain with its result.
        let out_of_order = [
            &start[..],
            &[
                result("r2", "a2", "c2"),
                result("r1", "a1", "c1"),
                user("u2", Some("r1"), json!("next")),
            ],
        ]
        .concat();
        assert_eq!(kept(&out_of_order, "r1"), ["u1", "a1", "a2", "r2", "r1"]);
        assert_eq!(
            kept(&out_of_order, "u2"),
            ["u1", "a1", "a2", "r2", "r1", "u2"]
        );
        // What comes after the entry stays out, of the same answer too.
        assert_eq!(kept(&out_of_order, "a1"), ["u1", "a1"]);
        assert_eq!(kept(&out_of_order, "r2"), ["u1", "a1", "a2", "r2"]);

        // The fork's history shows both calls, each with its result.
        let messages = super::super::transcript_messages(&until(&transcript(&out_of_order), "r1"));
        let ended: Vec<&str> = messages
            .iter()
            .filter_map(|message| message["toolCallId"].as_str())
            .collect();
        assert_eq!(ended, ["c2", "c1"]);
        assert_eq!(messages[1]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_cut_leaves_out_the_calls_of_another_branch() {
        let records = [
            user("u1", None, json!("go")),
            // An answer made again: the first one is another branch.
            calls("x1", "u1", "m0", "c0"),
            calls("x2", "x1", "m0", "c9"),
            result("y1", "x1", "c0"),
            result("y2", "x2", "c9"),
            calls("a1", "u1", "m1", "c1"),
            calls("a2", "a1", "m1", "c2"),
            // Another branch's end for a call the chain has a result of.
            result("z2", "a2", "c2"),
            result("r1", "a1", "c1"),
            result("r2", "a2", "c2"),
            user("u2", Some("r2"), json!("next")),
            user("w2", Some("r2"), json!("other")),
        ];
        assert_eq!(kept(&records, "u2"), ["u1", "a1", "a2", "r1", "r2", "u2"]);
        assert_eq!(kept(&records, "y2"), ["u1", "x1", "x2", "y1", "y2"]);
    }
}
