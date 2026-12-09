//! Bringing the user's own Claude Code conversations into a profile.
//!
//! The `claude` command and Claude Desktop's Code tab keep conversations in
//! the user's Claude Code folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`); a
//! profile keeps its own. An import copies them over, one way: it never
//! writes to or deletes from the user's folder, refreshes a copy only while
//! nothing was said in it here, and can run again at any time
//! (`gentle_core::claude_code::conversations`).

use std::path::{Path, PathBuf};

use gentle_core::claude_code::conversations::{self, Item, Record, Step};

use super::{CONFIG_ENV, Profile};
use crate::shared::language;

/// Where the user's own Claude Code keeps its conversations: its
/// `CLAUDE_CONFIG_DIR` when this app was started with one, else
/// `~/.claude` (the home as Claude Code reads it: `HOME`, `USERPROFILE`).
pub fn source_config() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CONFIG_ENV).filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .map(|home| home.join(".claude"))
}

/// What earlier imports into `profile` copied, beside its Claude Code
/// folder so Claude Code never reads it.
fn record_path(profile: &Profile) -> PathBuf {
    profile.root.join("claude-import.json")
}

/// What an import into `profile` would do. Blocking: call off the UI thread.
pub fn plan(from: &Path, profile: &Profile) -> Vec<Item> {
    conversations::plan(
        from,
        &profile.claude_dir(),
        &Record::load(&record_path(profile)),
    )
}

/// How many of `items` an import would copy, and how many it keeps as they
/// are because they were continued here.
pub fn pending(items: &[Item]) -> (usize, usize) {
    let count = |steps: &[Step]| items.iter().filter(|i| steps.contains(&i.step)).count();
    (count(&[Step::New, Step::Update]), count(&[Step::Keep]))
}

/// What an import did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub copied: usize,
    /// Continued here, so kept as they are.
    pub kept: usize,
    /// Could not be copied (the first error's text, and how many).
    pub failed: usize,
    pub error: Option<String>,
}

/// `key`'s text with `n` in place of `{}`.
fn count(cx: &gpui_kit::App, key: &'static str, n: usize) -> String {
    language::text(cx, key).replace("{}", &n.to_string())
}

/// What a line about the conversations continued here says.
pub fn kept_text(kept: usize, cx: &gpui_kit::App) -> String {
    count(
        cx,
        if kept == 1 {
            "sessions.claude.import.kept.one"
        } else {
            "sessions.claude.import.kept.other"
        },
        kept,
    )
}

/// What an import did, in the interface's language.
pub fn describe(outcome: &Outcome, cx: &gpui_kit::App) -> String {
    let mut parts = vec![match outcome.copied {
        0 => language::text(cx, "sessions.claude.import.up_to_date"),
        1 => count(cx, "sessions.claude.import.done.one", 1),
        n => count(cx, "sessions.claude.import.done.other", n),
    }];
    if outcome.kept > 0 {
        parts.push(kept_text(outcome.kept, cx));
    }
    if outcome.failed > 0 {
        parts.push(count(cx, "sessions.claude.import.failed", outcome.failed));
    }
    if let Some(error) = &outcome.error {
        parts.push(format!("({error})"));
    }
    parts.join(" ")
}

/// Copy `items` into `profile`, calling `progress(done, total)` after each
/// one it copies, and keep the record of what was copied, saved after each
/// copy so one that stops partway loses none. Blocking: call off the UI
/// thread.
pub fn run(profile: &Profile, items: &[Item], mut progress: impl FnMut(usize, usize)) -> Outcome {
    // One import at a time (Sessions, Claude profiles and the offer can each
    // start one): each loads and saves the record whole.
    static RUNNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let path = record_path(profile);
    let mut record = Record::load(&path);
    let total = pending(items).0;
    let mut outcome = Outcome {
        kept: pending(items).1,
        ..Outcome::default()
    };
    // The planned copies handled so far, copied, kept or failed.
    let mut done = 0;
    for item in items {
        match conversations::import(item, &mut record) {
            Ok(true) => {
                outcome.copied += 1;
                done += 1;
                let saved = record.save(&path);
                progress(done, total);
                // A copy the record cannot name would never be refreshed:
                // stop before making more.
                if let Err(error) = saved {
                    outcome.error.get_or_insert_with(|| error.to_string());
                    break;
                }
            }
            // Planned, but continued here since: kept as it is.
            Ok(false) if matches!(item.step, Step::New | Step::Update) => {
                outcome.kept += 1;
                done += 1;
                progress(done, total);
            }
            Ok(false) => {}
            Err(error) => {
                outcome.failed += 1;
                outcome
                    .error
                    .get_or_insert_with(|| format!("{}: {error}", item.id));
                done += 1;
                progress(done, total);
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, SystemTime};

    use gentle_core::claude_code::conversations::Record;

    use super::{Outcome, pending, plan, run};
    use crate::features::claude_profile::Profile;

    const ID: &str = "4101518f-899d-4c0a-a6f8-ebf23c162a12";

    #[test]
    fn an_import_fills_the_profile_and_a_second_one_has_nothing_to_do() {
        let root = std::env::temp_dir().join(format!("poly-claude-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("home/.claude");
        let source = from.join("projects/C--work").join(format!("{ID}.jsonl"));
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(
            &source,
            "{\"type\":\"user\",\"cwd\":\"C:\\\\work\",\"message\":{\"content\":\"Hello\"}}\n",
        )
        .unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();

        let items = plan(&from, &profile);
        assert_eq!(pending(&items), (1, 0));
        let mut seen = Vec::new();
        let outcome = run(&profile, &items, |done, total| seen.push((done, total)));
        assert_eq!(
            outcome,
            Outcome {
                copied: 1,
                ..Outcome::default()
            }
        );
        assert_eq!(seen, [(1, 1)]);
        let copy = profile
            .claude_dir()
            .join("projects/C--work")
            .join(format!("{ID}.jsonl"));
        assert_eq!(fs::read(&copy).unwrap(), fs::read(&source).unwrap());
        // The record sits beside Claude Code's folder, not in it.
        assert!(root.join("profiles/work/claude-import.json").is_file());

        assert_eq!(pending(&plan(&from, &profile)), (0, 0));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn each_copy_is_recorded_as_soon_as_it_is_made() {
        const OTHER: &str = "510e7c5e-2126-4d9a-8fcb-b6d8d490c553";
        let root =
            std::env::temp_dir().join(format!("poly-claude-import-each-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("home/.claude");
        let folder = from.join("projects/C--work");
        fs::create_dir_all(&folder).unwrap();
        for id in [ID, OTHER] {
            fs::write(
                folder.join(format!("{id}.jsonl")),
                "{\"type\":\"user\",\"cwd\":\"C:\\\\work\",\"message\":{\"content\":\"Hello\"}}\n",
            )
            .unwrap();
        }
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        let record_path = root.join("profiles/work/claude-import.json");

        let items = plan(&from, &profile);
        assert_eq!(pending(&items), (2, 0));
        // The second one's source goes away before it is copied.
        fs::remove_file(folder.join(format!("{OTHER}.jsonl"))).unwrap();
        let mut recorded = Vec::new();
        let outcome = run(&profile, &items, |_, _| {
            recorded.push(Record::load(&record_path).conversations.len());
        });

        assert_eq!((outcome.copied, outcome.failed), (1, 1));
        // On disk by the time the first copy is reported.
        assert_eq!(recorded, [1, 1]);
        assert!(
            Record::load(&record_path)
                .conversations
                .contains_key(&format!("C--work/{ID}.jsonl"))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_import_stops_when_its_record_cannot_be_saved() {
        const OTHER: &str = "510e7c5e-2126-4d9a-8fcb-b6d8d490c553";
        let root =
            std::env::temp_dir().join(format!("poly-claude-import-stop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("home/.claude");
        let folder = from.join("projects/C--work");
        fs::create_dir_all(&folder).unwrap();
        for id in [ID, OTHER] {
            fs::write(
                folder.join(format!("{id}.jsonl")),
                "{\"type\":\"user\",\"cwd\":\"C:\\\\work\",\"message\":{\"content\":\"Hello\"}}\n",
            )
            .unwrap();
        }
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        // A folder where the record goes: it cannot be written.
        fs::create_dir_all(root.join("profiles/work/claude-import.json/in-the-way")).unwrap();

        let items = plan(&from, &profile);
        let outcome = run(&profile, &items, |_, _| {});
        assert_eq!(outcome.copied, 1, "{outcome:?}");
        assert!(outcome.error.is_some());
        let copies = fs::read_dir(profile.claude_dir().join("projects/C--work")).unwrap();
        assert_eq!(copies.count(), 1);
        let _ = fs::remove_dir_all(&root);
    }
}
