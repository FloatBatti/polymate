//! Bringing the user's own Claude Code conversations into a profile.
//!
//! The `claude` command and Claude Desktop's Code tab keep conversations in
//! the user's Claude Code folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`); a
//! profile keeps its own. An import copies them over, one way: it never
//! writes to or deletes from the user's folder, refreshes a copy only while
//! nothing was said in it here, leaves out the copies deleted here
//! ([`delete_copy`]), and can run again at any time
//! (`gentle_core::claude_code::conversations`).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gentle_core::claude_code::config_import;
use gentle_core::claude_code::conversations::{
    self, Deleted, ImportError, Imported, Item, Record, Step,
};

use super::{CONFIG_ENV, Profile};
use crate::shared::language;

/// Where the user's own Claude Code keeps its conversations: its
/// `CLAUDE_CONFIG_DIR` when this app was started with one, else
/// `~/.claude` (the home as Claude Code reads it: `HOME`, `USERPROFILE`).
pub fn source_config() -> Option<PathBuf> {
    if let Some(dir) = source_config_env() {
        return Some(dir);
    }
    source_home().map(|home| home.join(".claude"))
}

/// The `CLAUDE_CONFIG_DIR` this app was started with, if any.
fn source_config_env() -> Option<PathBuf> {
    std::env::var_os(CONFIG_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// The home folder as Claude Code reads it: `HOME`, `USERPROFILE`.
fn source_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
}

/// The user's own Claude Code settings file, where its MCP servers are
/// (`gentle_core::claude_code::config_import::global_config_file`):
/// `.claude.json` in `CLAUDE_CONFIG_DIR` when set, else in the home folder.
pub fn source_claude_json() -> Option<PathBuf> {
    let env = source_config_env();
    // The home only matters without `CLAUDE_CONFIG_DIR`.
    let home = match (&env, source_home()) {
        (_, Some(home)) => home,
        (Some(_), None) => PathBuf::new(),
        (None, None) => return None,
    };
    Some(config_import::global_config_file(env.as_deref(), &home))
}

/// The user's own Claude Code folders, where nothing is ever deleted from
/// `profile`: [`source_config`], and `~/.claude` whatever `CLAUDE_CONFIG_DIR`
/// says. The profile's own folder is none: an app started from one of its
/// terminals has it as its `CLAUDE_CONFIG_DIR`.
pub fn own_configs(profile: &Profile) -> Vec<PathBuf> {
    [
        source_config(),
        source_home().map(|home| home.join(".claude")),
    ]
    .into_iter()
    .flatten()
    .filter(|own| *own != profile.claude_dir())
    .collect()
}

/// The user's own Claude Code skills folder.
pub fn source_skills() -> Option<PathBuf> {
    source_config().map(|config| config.join("skills"))
}

/// What earlier imports into `profile` copied, beside its Claude Code
/// folder so Claude Code never reads it.
fn record_path(profile: &Profile) -> PathBuf {
    profile.root.join("claude-import.json")
}

/// The conversations deleted from `profile`, beside the record: a file of its
/// own, which versions from before it leave alone.
fn deleted_path(profile: &Profile) -> PathBuf {
    profile.root.join("claude-deleted.json")
}

/// What an import into `profile` would do. Blocking: call off the UI thread.
pub fn plan(from: &Path, profile: &Profile) -> Vec<Item> {
    conversations::plan(
        from,
        &profile.claude_dir(),
        &Record::load(&record_path(profile)),
        Deleted::load(&deleted_path(profile)).ok().as_ref(),
    )
}

/// What an import of `items` leaves out because the notes of what was
/// deleted from `profile` can't be read: the conversations that aren't there,
/// new or deleted. `None` when there is none. Blocking: call off the UI
/// thread.
pub fn unsure(profile: &Profile, items: &[Item]) -> Option<Outcome> {
    let failed = items.iter().filter(|i| i.step == Step::Unsure).count();
    if failed == 0 {
        return None;
    }
    let error = Deleted::load(&deleted_path(profile)).err()?;
    Some(Outcome {
        kept: pending(items).1,
        failed,
        error: Some(error.to_string()),
        ..Outcome::default()
    })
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
    let mut parts = match outcome.copied {
        // Not "all here" when some could not be brought.
        0 if outcome.failed > 0 => Vec::new(),
        0 => vec![language::text(cx, "sessions.claude.import.up_to_date")],
        1 => vec![count(cx, "sessions.claude.import.done.one", 1)],
        n => vec![count(cx, "sessions.claude.import.done.other", n)],
    };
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

/// Held while the record and the copies it names change: one import at a time
/// (Sessions, Claude profiles and the offer can each start one), and no
/// delete of a copy meanwhile, as each loads and saves the record whole.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static RUNNING: Mutex<()> = Mutex::new(());
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Delete `profile`'s conversation `key` (`conversations::Stored::key`) with
/// `delete`, noting it first ([`Deleted`]), so no import brings it back. Every
/// conversation is noted, wherever it came from: the user's own Claude Code
/// may have it now or later, and a note about one it never has does nothing.
/// When `delete` fails the note is taken back. `Err` when it could not be
/// noted, also when the earlier notes can't be read: nothing was deleted
/// then, and that file stays as it is. Waits for a running import; blocking:
/// call off the UI thread.
pub fn delete_copy<T, E>(
    profile: &Profile,
    key: &str,
    delete: impl FnOnce() -> Result<T, E>,
) -> io::Result<Result<T, E>> {
    let _one = one_at_a_time();
    let path = deleted_path(profile);
    let mut notes = Deleted::load(&path)?;
    let noted = notes.conversations.insert(key.to_string());
    if noted {
        notes.save(&path)?;
    }
    let deleted = delete();
    if deleted.is_err() && noted {
        // Left there, the note would say nothing while the copy is.
        notes.conversations.remove(key);
        let _ = notes.save(&path);
    }
    Ok(deleted)
}

/// Copy `items` into `profile`, calling `progress(done, total)` after each
/// planned copy it handles, and keep the record of what was copied, saved
/// before each copy is put in place so none is ever there without it; an
/// import whose record cannot be saved stops there. While the notes of what
/// was deleted can't be read, what isn't in `profile` counts as not copied,
/// as it may have been deleted. Blocking: call off the UI thread.
pub fn run(profile: &Profile, items: &[Item], mut progress: impl FnMut(usize, usize)) -> Outcome {
    let _one = one_at_a_time();
    let path = record_path(profile);
    let mut record = Record::load(&path);
    let deleted = Deleted::load(&deleted_path(profile));
    let total = pending(items).0;
    let mut outcome = unsure(profile, items).unwrap_or_else(|| Outcome {
        kept: pending(items).1,
        ..Outcome::default()
    });
    // The planned copies handled so far, whatever became of them.
    let mut done = 0;
    for item in items {
        if !matches!(item.step, Step::New | Step::Update) {
            continue;
        }
        done += 1;
        if let (Step::New, Err(error)) = (item.step, &deleted) {
            outcome.failed += 1;
            outcome.error.get_or_insert_with(|| error.to_string());
            progress(done, total);
            continue;
        }
        let result = conversations::import(item, &mut record, deleted.as_ref().ok(), |record| {
            record.save(&path)
        });
        let stop = match result {
            Ok(Imported::Copied) => {
                outcome.copied += 1;
                false
            }
            // Continued here since the plan: kept as it is.
            Ok(Imported::Continued) => {
                outcome.kept += 1;
                false
            }
            // Made by another import meanwhile, or its source is gone.
            Ok(Imported::Skipped) => false,
            Err(ImportError::Copy(error)) => {
                outcome.failed += 1;
                outcome
                    .error
                    .get_or_insert_with(|| format!("{}: {error}", item.id));
                false
            }
            // Every copy after it would go unrecorded too: stop here, with
            // this one and the rest not copied.
            Err(ImportError::Record(error)) => {
                outcome.failed += total + 1 - done;
                outcome.error.get_or_insert_with(|| error.to_string());
                true
            }
        };
        progress(done, total);
        if stop {
            break;
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, SystemTime};

    use gentle_core::claude_code::conversations::{Deleted, Record};

    use super::{Outcome, delete_copy, pending, plan, run, unsure};
    use crate::features::claude_profile::Profile;

    const ID: &str = "4101518f-899d-4c0a-a6f8-ebf23c162a12";
    /// One whole conversation line.
    const LINE: &str =
        "{\"type\":\"user\",\"cwd\":\"C:\\\\work\",\"message\":{\"content\":\"Hello\"}}\n";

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

        // A source gone before its copy is nothing to copy, not a failure.
        assert_eq!((outcome.copied, outcome.failed), (1, 0));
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
        // No copy is put in place without its record: none is made, the
        // import stops at the first, and both read as not copied.
        assert_eq!((outcome.copied, outcome.failed), (0, 2), "{outcome:?}");
        assert!(outcome.error.is_some());
        let folder = profile.claude_dir().join("projects/C--work");
        assert_eq!(fs::read_dir(&folder).map_or(0, Iterator::count), 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// A refresh whose record cannot be saved leaves the old copy, so the
    /// next import still sees it as one to refresh instead of one continued
    /// here.
    #[test]
    fn a_refresh_whose_record_cannot_be_saved_is_offered_again() {
        let root =
            std::env::temp_dir().join(format!("poly-claude-import-again-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("home/.claude");
        let source = from.join("projects/C--work").join(format!("{ID}.jsonl"));
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        let first = LINE;
        fs::write(&source, first).unwrap();
        aged(&source, 3600);
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        assert_eq!(run(&profile, &plan(&from, &profile), |_, _| {}).copied, 1);

        // The source grows, and the record cannot be written this time.
        fs::write(&source, format!("{first}{first}")).unwrap();
        aged(&source, 60);
        // A folder where the record's temporary file goes: the record still
        // reads, but cannot be written.
        let part = root.join("profiles/work/claude-import.json.part");
        fs::create_dir_all(part.join("in-the-way")).unwrap();
        let items = plan(&from, &profile);
        assert_eq!(pending(&items), (1, 0));
        let outcome = run(&profile, &items, |_, _| {});
        assert_eq!((outcome.copied, outcome.failed), (0, 1), "{outcome:?}");
        assert!(outcome.error.is_some());
        let copy = profile
            .claude_dir()
            .join("projects/C--work")
            .join(format!("{ID}.jsonl"));
        assert_eq!(fs::read_to_string(&copy).unwrap(), first);

        // Once it can be written again, the copy is refreshed.
        fs::remove_dir_all(&part).unwrap();
        let items = plan(&from, &profile);
        assert_eq!(pending(&items), (1, 0));
        assert_eq!(run(&profile, &items, |_, _| {}).copied, 1);
        assert_eq!(
            fs::read_to_string(&copy).unwrap(),
            format!("{first}{first}")
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// Only copies continued here count as kept: one another import already
    /// made, or one whose source is gone, is nothing to report.
    #[test]
    fn copies_already_made_or_whose_source_is_gone_are_not_counted_as_kept() {
        const OTHER: &str = "510e7c5e-2126-4d9a-8fcb-b6d8d490c553";
        let root =
            std::env::temp_dir().join(format!("poly-claude-import-count-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("home/.claude");
        let folder = from.join("projects/C--work");
        fs::create_dir_all(&folder).unwrap();
        for id in [ID, OTHER] {
            let source = folder.join(format!("{id}.jsonl"));
            fs::write(&source, LINE).unwrap();
            aged(&source, 3600);
        }
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        let items = plan(&from, &profile);
        assert_eq!(pending(&items), (2, 0));
        // Another import copies the first meanwhile; the second's source goes.
        run(&profile, &items[..1], |_, _| {});
        fs::remove_file(folder.join(format!("{OTHER}.jsonl"))).unwrap();

        let mut seen = Vec::new();
        let outcome = run(&profile, &items, |done, total| seen.push((done, total)));
        assert_eq!(outcome, Outcome::default());
        assert_eq!(seen, [(1, 2), (2, 2)]);
        let _ = fs::remove_dir_all(&root);
    }

    /// A deleted copy is not offered again, not even when its source grows,
    /// and an import planned before the delete doesn't bring it back; nothing
    /// of the user's own folder changes. Restored, it is refreshed as before.
    #[test]
    fn a_deleted_copy_is_not_brought_back() {
        let root =
            std::env::temp_dir().join(format!("poly-claude-import-gone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("home/.claude");
        let source = from.join("projects/C--work").join(format!("{ID}.jsonl"));
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, LINE).unwrap();
        aged(&source, 3600);
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        run(&profile, &plan(&from, &profile), |_, _| {});
        let copy = profile
            .claude_dir()
            .join("projects/C--work")
            .join(format!("{ID}.jsonl"));
        let grown = format!("{LINE}{LINE}");
        fs::write(&source, &grown).unwrap();
        aged(&source, 60);
        let planned = plan(&from, &profile);
        assert_eq!(pending(&planned), (1, 0));

        let key = format!("C--work/{ID}.jsonl");
        let trash = root.join("trash.jsonl");
        let record_path = root.join("profiles/work/claude-import.json");
        let record = fs::read(&record_path).unwrap();
        let notes = || {
            Deleted::load(&root.join("profiles/work/claude-deleted.json"))
                .unwrap()
                .conversations
        };
        // One that fails leaves the copy, and no note of it.
        let failed = delete_copy(&profile, &key, || Err::<(), _>("in use")).unwrap();
        assert_eq!(failed, Err("in use"));
        assert!(notes().is_empty());
        assert_eq!(pending(&plan(&from, &profile)), (1, 0));

        delete_copy(&profile, &key, || {
            // Noted by the time the copy goes.
            assert!(notes().contains(&key));
            fs::rename(&copy, &trash)
        })
        .unwrap()
        .unwrap();
        assert_eq!(pending(&plan(&from, &profile)), (0, 0));
        assert_eq!(run(&profile, &planned, |_, _| {}), Outcome::default());
        assert!(!copy.exists());
        assert_eq!(fs::read_to_string(&source).unwrap(), grown);
        // The notes have a file of their own: the record stays as older
        // versions know it, and they leave the notes alone.
        assert_eq!(fs::read(&record_path).unwrap(), record);

        fs::rename(&trash, &copy).unwrap();
        let items = plan(&from, &profile);
        assert_eq!(pending(&items), (1, 0));
        assert_eq!(run(&profile, &items, |_, _| {}).copied, 1);
        assert_eq!(fs::read_to_string(&copy).unwrap(), grown);
        let _ = fs::remove_dir_all(&root);
    }

    /// A delete that cannot be noted deletes nothing: the next import would
    /// bring the copy back.
    #[test]
    fn a_delete_that_cannot_be_noted_deletes_nothing() {
        let root =
            std::env::temp_dir().join(format!("poly-claude-import-note-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        // A folder where the notes' temporary file goes.
        fs::create_dir_all(root.join("profiles/work/claude-deleted.json.part/in-the-way")).unwrap();
        let result = delete_copy(&profile, "C--work/a.jsonl", || -> Result<(), ()> {
            panic!("nothing may be deleted")
        });
        assert!(result.is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// Notes that can't be read stay as they are: nothing more is deleted, and
    /// an import brings nothing that may have been, saying which file it is;
    /// what is here is still refreshed.
    #[test]
    fn unreadable_notes_stop_deletes_and_new_copies() {
        const OTHER: &str = "510e7c5e-2126-4d9a-8fcb-b6d8d490c553";
        let root =
            std::env::temp_dir().join(format!("poly-claude-import-notes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("home/.claude");
        let folder = from.join("projects/C--work");
        fs::create_dir_all(&folder).unwrap();
        let source = folder.join(format!("{ID}.jsonl"));
        fs::write(&source, LINE).unwrap();
        aged(&source, 3600);
        let profile = Profile::at(&root.join("profiles"), "work").unwrap();
        run(&profile, &plan(&from, &profile), |_, _| {});
        fs::write(&source, format!("{LINE}{LINE}")).unwrap();
        fs::write(folder.join(format!("{OTHER}.jsonl")), LINE).unwrap();
        let before = plan(&from, &profile);
        assert_eq!(pending(&before), (2, 0));
        assert_eq!(unsure(&profile, &before), None);

        let notes = root.join("profiles/work/claude-deleted.json");
        fs::write(&notes, "{half").unwrap();
        let deleted = delete_copy(&profile, "C--work/a.jsonl", || -> Result<(), ()> {
            panic!("nothing may be deleted")
        });
        let why = deleted.unwrap_err().to_string();
        assert!(why.contains("claude-deleted.json"), "{why}");
        assert_eq!(fs::read_to_string(&notes).unwrap(), "{half");

        let items = plan(&from, &profile);
        assert_eq!(pending(&items), (1, 0), "only what is here is offered");
        let told = unsure(&profile, &items).expect("the screen says why");
        assert_eq!((told.copied, told.failed), (0, 1));
        // Planned before or after they broke.
        for items in [before, items] {
            let outcome = run(&profile, &items, |_, _| {});
            assert_eq!(outcome.failed, 1, "{outcome:?}");
            assert!(outcome.error.unwrap().contains("claude-deleted.json"));
        }
        let copies = profile.claude_dir().join("projects/C--work");
        assert!(!copies.join(format!("{OTHER}.jsonl")).exists());
        assert_eq!(
            fs::read_to_string(copies.join(format!("{ID}.jsonl"))).unwrap(),
            format!("{LINE}{LINE}")
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// Date `path` `secs` seconds back.
    fn aged(path: &std::path::Path, secs: u64) {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(secs))
            .unwrap();
    }
}
