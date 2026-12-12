use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::json;

use super::{Deleted, Imported, Record, Step, Stored, list, read, stored};

/// [`super::import`] with nowhere to save the record: whether it copied.
fn import(item: &super::Item, record: &mut Record) -> std::io::Result<bool> {
    match super::import(item, record, Some(&Deleted::default()), |_| Ok(())) {
        Ok(done) => Ok(done == Imported::Copied),
        Err(error) => Err(std::io::Error::other(error.to_string())),
    }
}

/// [`super::plan`] with nothing deleted at the destination.
fn plan(from: &Path, into: &Path, record: &Record) -> Vec<super::Item> {
    super::plan(from, into, record, Some(&Deleted::default()))
}

/// A folder under the system's temp folder, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "polymate-claude-conversations-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const ID_A: &str = "4101518f-899d-4c0a-a6f8-ebf23c162a12";
const ID_B: &str = "510e7c5e-2126-4d9a-8fcb-b6d8d490c553";

fn lines(records: &[serde_json::Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}

fn prompt(cwd: &str, text: &str) -> serde_json::Value {
    json!({"type": "user", "cwd": cwd, "isSidechain": false,
        "message": {"role": "user", "content": text}})
}

fn answer(text: &str) -> serde_json::Value {
    json!({"type": "assistant", "message": {"role": "assistant",
        "content": [{"type": "text", "text": text}]}})
}

/// Write a transcript under `config` and date it `age` ago.
fn write(config: &Path, folder: &str, id: &str, text: &str, age: Duration) -> PathBuf {
    let path = config
        .join("projects")
        .join(folder)
        .join(format!("{id}.jsonl"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    set_age(&path, age);
    path
}

fn set_age(path: &Path, age: Duration) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
}

#[test]
fn a_conversation_is_titled_by_its_latest_name_else_its_first_prompt() {
    let dir = TempDir::new("titles");
    let named = write(
        &dir.0,
        "C--work",
        ID_A,
        &lines(&[
            json!({"type": "user", "isMeta": true, "message": {"content": "<local-command-caveat>x</local-command-caveat>"}}),
            json!({"type": "user", "cwd": "C:\\work", "message": {"content": [
                {"type": "text", "text": "<system-reminder>\nnotes\n</system-reminder>"},
                {"type": "text", "text": "Fix the login bug"}]}}),
            json!({"type": "ai-title", "aiTitle": "Login bug"}),
            json!({"type": "custom-title", "customTitle": "First name"}),
            answer("Done."),
            json!({"type": "custom-title", "customTitle": "Renamed in Claude Desktop"}),
        ]),
        Duration::from_secs(60),
    );
    let conversation = read(&named).unwrap();
    assert_eq!(conversation.id, ID_A);
    assert_eq!(conversation.cwd, PathBuf::from("C:\\work"));
    assert_eq!(conversation.title(), "Renamed in Claude Desktop");
    assert_eq!(
        conversation.first_prompt.as_deref(),
        Some("Fix the login bug")
    );

    let plain = write(
        &dir.0,
        "C--work",
        ID_B,
        &lines(&[
            json!({"type": "user", "cwd": "C:\\work", "message": {"content":
                "<command-name>/review</command-name><command-message>review</command-message><command-args>PR 12</command-args>"}}),
        ]),
        Duration::from_secs(60),
    );
    assert_eq!(read(&plain).unwrap().title(), "/review PR 12");
}

#[test]
fn the_latest_title_is_found_at_the_end_of_a_long_transcript() {
    let dir = TempDir::new("long");
    let mut text = lines(&[prompt("/home/me/app", "Start")]);
    let filler = answer(&"x".repeat(1000));
    while text.len() < 2 * 1024 * 1024 {
        text.push_str(&format!("{filler}\n"));
    }
    text.push_str(&lines(&[
        json!({"type": "custom-title", "customTitle": "Named late"}),
    ]));
    let path = write(&dir.0, "-home-me-app", ID_A, &text, Duration::ZERO);
    let conversation = read(&path).unwrap();
    assert_eq!(conversation.title(), "Named late");
    assert_eq!(conversation.cwd, PathBuf::from("/home/me/app"));
}

#[test]
fn the_list_holds_conversations_only_newest_first() {
    let dir = TempDir::new("list");
    write(
        &dir.0,
        "C--a",
        ID_A,
        &lines(&[prompt("C:\\a", "Older")]),
        Duration::from_secs(3600),
    );
    write(
        &dir.0,
        "C--b",
        ID_B,
        &lines(&[prompt("C:\\b", "Newer")]),
        Duration::from_secs(60),
    );
    // Not conversations: a helper's transcript, a transcript with nothing
    // said, another file, and the folders Claude Code keeps beside them.
    write(
        &dir.0,
        "C--a",
        "agent-a010bc952a0935048",
        &lines(&[prompt("C:\\a", "Helper")]),
        Duration::ZERO,
    );
    write(
        &dir.0,
        "C--a",
        "9e8d7c6b-0000-4000-8000-000000000000",
        &lines(&[answer("Hi")]),
        Duration::ZERO,
    );
    fs::write(dir.0.join("projects/C--a/notes.txt"), "x").unwrap();
    fs::create_dir_all(dir.0.join(format!("projects/C--a/{ID_A}/subagents"))).unwrap();
    fs::create_dir_all(dir.0.join("projects/C--a/memory")).unwrap();

    let titles: Vec<String> = list(&dir.0).iter().map(|c| c.title()).collect();
    assert_eq!(titles, ["Newer", "Older"]);
    assert!(list(&dir.0.join("missing")).is_empty());
}

#[test]
fn an_import_copies_new_conversations_with_their_folder_and_date() {
    let dir = TempDir::new("import-new");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let source = write(
        &from,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "Hello")]),
        Duration::from_secs(7200),
    );
    let mut record = Record::default();

    let items = plan(&from, &into, &record);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].step, Step::New);
    assert_eq!(
        items[0].target,
        into.join("projects/C--work").join(format!("{ID_A}.jsonl"))
    );
    assert!(import(&items[0], &mut record).unwrap());

    assert_eq!(
        fs::read(&items[0].target).unwrap(),
        fs::read(&source).unwrap()
    );
    let copied = &list(&into)[0];
    assert_eq!(copied.modified_ms, read(&source).unwrap().modified_ms);
    // Nothing left beside it, and the source untouched.
    assert_eq!(
        fs::read_dir(items[0].target.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    assert_eq!(list(&from).len(), 1);
    // A second run has nothing to do.
    let again = plan(&from, &into, &record);
    assert_eq!(again[0].step, Step::Same);
    assert!(!import(&again[0], &mut record).unwrap());
}

#[test]
fn an_import_refreshes_a_grown_conversation_and_keeps_one_continued_here() {
    let dir = TempDir::new("import-again");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let grown = write(
        &from,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "One")]),
        Duration::from_secs(7200),
    );
    let continued = write(
        &from,
        "C--work",
        ID_B,
        &lines(&[prompt("C:\\work", "Two")]),
        Duration::from_secs(7200),
    );
    let mut record = Record::default();
    for item in plan(&from, &into, &record) {
        import(&item, &mut record).unwrap();
    }

    // One grew in Claude Desktop; the other was continued in Polymate.
    let more = lines(&[prompt("C:\\work", "One"), answer("More")]);
    fs::write(&grown, &more).unwrap();
    set_age(&grown, Duration::from_secs(60));
    let here = into.join("projects/C--work").join(format!("{ID_B}.jsonl"));
    let mut text = fs::read_to_string(&here).unwrap();
    text.push_str(&lines(&[answer("Said in Polymate")]));
    fs::write(&here, &text).unwrap();
    fs::write(
        &continued,
        lines(&[prompt("C:\\work", "Two"), answer("Said in Claude Desktop")]),
    )
    .unwrap();

    let items = plan(&from, &into, &record);
    let step = |id: &str| items.iter().find(|item| item.id == id).unwrap().step;
    assert_eq!(step(ID_A), Step::Update);
    assert_eq!(step(ID_B), Step::Keep);
    for item in &items {
        import(item, &mut record).unwrap();
    }
    let target = into.join("projects/C--work").join(format!("{ID_A}.jsonl"));
    assert_eq!(fs::read_to_string(target).unwrap(), more);
    assert_eq!(fs::read_to_string(&here).unwrap(), text);
}

#[test]
fn a_copy_continued_here_after_the_plan_is_kept() {
    let dir = TempDir::new("import-continued-late");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let source = write(
        &from,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "One")]),
        Duration::from_secs(7200),
    );
    let mut record = Record::default();
    for item in plan(&from, &into, &record) {
        import(&item, &mut record).unwrap();
    }
    fs::write(&source, lines(&[prompt("C:\\work", "One"), answer("More")])).unwrap();
    set_age(&source, Duration::from_secs(60));
    let items = plan(&from, &into, &record);
    assert_eq!(items[0].step, Step::Update);

    // Continued in Polymate between the plan and the copy.
    let mut text = fs::read_to_string(&items[0].target).unwrap();
    text.push_str(&lines(&[answer("Said in Polymate")]));
    fs::write(&items[0].target, &text).unwrap();

    assert_eq!(
        super::import(
            &items[0],
            &mut record,
            Some(&Deleted::default()),
            |_| Ok(())
        )
        .unwrap(),
        Imported::Continued
    );
    assert_eq!(fs::read_to_string(&items[0].target).unwrap(), text);
    assert_eq!(
        fs::read_dir(items[0].target.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn the_same_id_in_two_project_folders_is_refreshed_in_each() {
    let dir = TempDir::new("import-same-id");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let first = write(
        &from,
        "C--a",
        ID_A,
        &lines(&[prompt("C:\\a", "In a")]),
        Duration::from_secs(7200),
    );
    let second = write(
        &from,
        "C--b",
        ID_A,
        &lines(&[prompt("C:\\b", "In b")]),
        Duration::from_secs(7200),
    );
    let mut record = Record::default();
    for item in plan(&from, &into, &record) {
        assert!(import(&item, &mut record).unwrap());
    }
    assert_eq!(record.conversations.len(), 2);
    assert!(
        record
            .conversations
            .contains_key(&format!("C--a/{ID_A}.jsonl"))
    );

    fs::write(&first, lines(&[prompt("C:\\a", "In a"), answer("More a")])).unwrap();
    set_age(&first, Duration::from_secs(60));
    fs::write(
        &second,
        lines(&[prompt("C:\\b", "In b"), answer("More in b")]),
    )
    .unwrap();
    set_age(&second, Duration::from_secs(60));

    let items = plan(&from, &into, &record);
    assert_eq!(
        items.iter().map(|item| item.step).collect::<Vec<_>>(),
        [Step::Update, Step::Update]
    );
    for item in &items {
        assert!(import(item, &mut record).unwrap());
    }
    for item in &items {
        assert_eq!(
            fs::read(&item.target).unwrap(),
            fs::read(&item.source).unwrap()
        );
    }
}

/// Reading a folder as a file fails only after the part file exists on
/// Unix (Windows refuses to open it at all).
#[cfg(unix)]
#[test]
fn a_failed_copy_leaves_no_part_file() {
    use super::Item;

    let dir = TempDir::new("import-failed");
    let source = dir.0.join("home-claude/projects/C--work").join(ID_A);
    fs::create_dir_all(&source).unwrap();
    // Not empty: some file systems report an empty folder's size as 0, and
    // then nothing would be read from it.
    fs::write(source.join("inside"), "x").unwrap();
    let target = dir
        .0
        .join("profile-claude/projects/C--work")
        .join(format!("{ID_A}.jsonl"));
    let item = Item {
        id: ID_A.to_string(),
        key: format!("C--work/{ID_A}.jsonl"),
        source,
        target: target.clone(),
        step: Step::New,
    };
    assert!(import(&item, &mut Record::default()).is_err());
    assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 0);
}

#[test]
fn a_copy_that_was_here_before_any_import_is_kept() {
    let dir = TempDir::new("import-existing");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    write(
        &from,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "Source")]),
        Duration::from_secs(60),
    );
    let own = write(
        &into,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "Mine")]),
        Duration::from_secs(60),
    );
    let items = plan(&from, &into, &Record::default());
    assert_eq!(items[0].step, Step::Keep);
    assert!(!import(&items[0], &mut Record::default()).unwrap());
    assert_eq!(read(&own).unwrap().title(), "Mine");
}

#[test]
fn a_copy_ends_at_the_last_whole_line() {
    let dir = TempDir::new("import-partial");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let whole = lines(&[prompt("C:\\work", "Hello"), answer("Hi")]);
    write(
        &from,
        "C--work",
        ID_A,
        &format!("{whole}{{\"type\":\"assist"),
        Duration::ZERO,
    );
    let mut record = Record::default();
    let items = plan(&from, &into, &record);
    import(&items[0], &mut record).unwrap();
    assert_eq!(fs::read_to_string(&items[0].target).unwrap(), whole);
}

#[test]
fn nothing_is_imported_into_the_folder_it_comes_from() {
    let dir = TempDir::new("import-same");
    write(
        &dir.0,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "Hello")]),
        Duration::ZERO,
    );
    assert!(plan(&dir.0, &dir.0, &Record::default()).is_empty());
}

#[test]
fn the_record_survives_a_save_and_a_missing_one_is_empty() {
    let dir = TempDir::new("record");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    write(
        &from,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "Hello")]),
        Duration::ZERO,
    );
    let mut record = Record::default();
    for item in plan(&from, &into, &record) {
        import(&item, &mut record).unwrap();
    }
    let path = dir.0.join("profile/claude-import.json");
    record.save(&path).unwrap();
    assert_eq!(Record::load(&path), record);
    assert_eq!(Record::load(&dir.0.join("none.json")), Record::default());
    fs::write(&path, "not json").unwrap();
    assert_eq!(Record::load(&path), Record::default());
}

#[test]
fn a_long_line_still_being_written_is_left_out_of_the_copy() {
    let dir = TempDir::new("import-long-partial");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let whole = lines(&[prompt("C:\\work", "Hello")]);
    let partial = format!(
        "{whole}{{\"type\":\"user\",\"message\":\"{}",
        "x".repeat(100 * 1024)
    );
    write(&from, "C--work", ID_A, &partial, Duration::ZERO);
    let mut record = Record::default();
    let items = plan(&from, &into, &record);
    import(&items[0], &mut record).unwrap();
    assert_eq!(fs::read_to_string(&items[0].target).unwrap(), whole);
}

#[test]
fn a_source_whose_last_line_never_ends_reads_as_copied_on_the_next_run() {
    let dir = TempDir::new("import-unended");
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let whole = lines(&[prompt("C:\\work", "Hello")]);
    write(
        &from,
        "C--work",
        ID_A,
        &format!("{whole}{{\"type\":\"assist"),
        Duration::from_secs(60),
    );
    let mut record = Record::default();
    for item in plan(&from, &into, &record) {
        import(&item, &mut record).unwrap();
    }
    assert_eq!(plan(&from, &into, &record)[0].step, Step::Same);
}

/// A conversation copied once, then grown at the source: its plan says
/// Update. Returns the record and the plan.
fn grown(dir: &TempDir) -> (Record, Vec<super::Item>) {
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    let source = write(
        &from,
        "C--work",
        ID_A,
        &lines(&[prompt("C:\\work", "One")]),
        Duration::from_secs(7200),
    );
    let mut record = Record::default();
    for item in plan(&from, &into, &record) {
        assert!(import(&item, &mut record).unwrap());
    }
    fs::write(&source, lines(&[prompt("C:\\work", "One"), answer("More")])).unwrap();
    set_age(&source, Duration::from_secs(60));
    let items = plan(&from, &into, &record);
    assert_eq!(items[0].step, Step::Update);
    (record, items)
}

/// A copy continued here while the record is being saved is left as it
/// is: the record goes back to what it said, and no part file is left.
#[test]
fn a_copy_continued_while_the_record_is_saved_is_kept() {
    let dir = TempDir::new("import-continued-saving");
    let (mut record, items) = grown(&dir);
    let before = record.clone();
    let target = items[0].target.clone();
    let mut text = fs::read_to_string(&target).unwrap();
    text.push_str(&lines(&[answer("Said in Polymate")]));
    let mut saved = Vec::new();
    let done = super::import(
        &items[0],
        &mut record,
        Some(&Deleted::default()),
        |record| {
            if saved.is_empty() {
                fs::write(&target, &text).unwrap();
            }
            saved.push(record.clone());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(done, Imported::Continued);
    assert_eq!(fs::read_to_string(&target).unwrap(), text);
    assert_eq!(record, before);
    assert_eq!(saved.last(), Some(&before));
    assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
}

/// A copy that cannot be moved into place leaves the old one, and the
/// record saved again says what it said before.
#[test]
fn a_copy_that_cannot_be_moved_into_place_leaves_the_record_as_it_was() {
    let dir = TempDir::new("import-rename-fails");
    let (mut record, items) = grown(&dir);
    let before = record.clone();
    let target = items[0].target.clone();
    let old = fs::read_to_string(&target).unwrap();
    let part = target.with_extension("jsonl.importing");
    let mut saved = Vec::new();
    let result = super::import(
        &items[0],
        &mut record,
        Some(&Deleted::default()),
        |record| {
            // Gone before the move: the rename fails.
            let _ = fs::remove_file(&part);
            saved.push(record.clone());
            Ok(())
        },
    );
    assert!(matches!(result, Err(super::ImportError::Copy(_))));
    assert_eq!(fs::read_to_string(&target).unwrap(), old);
    assert_eq!(record, before);
    assert_eq!(saved.last(), Some(&before));
}

/// An import that stopped after saving its record and before moving the
/// copy in leaves the old copy: the next plan refreshes it again instead of
/// taking it as continued here.
#[test]
fn a_copy_an_import_stopped_replacing_is_refreshed_again() {
    let dir = TempDir::new("import-stopped");
    let (mut record, items) = grown(&dir);
    // What that import saved: the new copy's size and date, and the old one's.
    let entry = record.conversations.get_mut(&items[0].key).unwrap();
    entry.replaced = super::stamp(&items[0].target);
    entry.len += 10;
    entry.source_len += 10;
    let from = dir.0.join("home-claude");
    let into = dir.0.join("profile-claude");
    assert_eq!(plan(&from, &into, &record)[0].step, Step::Update);
    // Without that note, the same copy reads as continued here.
    record
        .conversations
        .get_mut(&items[0].key)
        .unwrap()
        .replaced = None;
    assert_eq!(plan(&from, &into, &record)[0].step, Step::Keep);
}

/// A copy deleted at the destination is neither offered nor brought back,
/// not even when the source grows; nor is one that may have been, while the
/// notes can't be read. Restored from the trash, it is treated as it was
/// before.
#[test]
fn a_deleted_copy_is_not_brought_back_until_it_is_restored() {
    let dir = TempDir::new("deleted");
    let (mut record, items) = grown(&dir);
    let (item, key) = (&items[0], items[0].key.clone());
    let copy = fs::read(&item.target).unwrap();
    let modified = fs::metadata(&item.target).unwrap().modified().unwrap();
    let (from, into) = (dir.0.join("home-claude"), dir.0.join("profile-claude"));
    assert_eq!(item.step, Step::Update);

    fs::remove_file(&item.target).unwrap();
    let deleted = Deleted {
        conversations: [key].into(),
    };
    for (deleted, step) in [(Some(&deleted), Step::Deleted), (None, Step::Unsure)] {
        let planned = super::plan(&from, &into, &record, deleted);
        assert_eq!(planned[0].step, step);
        // Neither does an import planned before the delete bring it back.
        for item in [item, &planned[0]] {
            assert_eq!(
                super::import(item, &mut record, deleted, |_| Ok(())).unwrap(),
                Imported::Skipped
            );
            assert!(!item.target.exists());
        }
    }

    fs::write(&item.target, copy).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&item.target)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let planned = super::plan(&from, &into, &record, Some(&deleted));
    assert_eq!(planned[0].step, Step::Update);
}

/// The notes of what was deleted are read back as saved; none is no notes,
/// and a file that can't be read or isn't one is an error, not empty.
#[test]
fn the_notes_of_deleted_copies_are_never_taken_as_empty() {
    let dir = TempDir::new("deleted-notes");
    let path = dir.0.join("claude-deleted.json");
    assert_eq!(Deleted::load(&path).unwrap(), Deleted::default());
    let deleted = Deleted {
        conversations: [format!("C--work/{ID_B}.jsonl")].into(),
    };
    deleted.save(&path).unwrap();
    assert_eq!(Deleted::load(&path).unwrap(), deleted);

    for text in ["", "{half", "{}", "[]"] {
        fs::write(&path, text).unwrap();
        let error = Deleted::load(&path).unwrap_err().to_string();
        assert!(error.contains("claude-deleted.json"), "{text:?}: {error}");
    }
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(Deleted::load(&path).is_err());
}

/// What a delete may take: a transcript right inside a project folder of
/// this config, named by its conversation id, and the real folder beside it.
#[test]
fn only_a_transcript_of_the_config_is_stored_there() {
    let dir = TempDir::new("stored");
    let config = dir.0.join("claude");
    let text = lines(&[prompt("C:\\work", "Hello")]);
    let path = write(&config, "C--work", ID_A, &text, Duration::ZERO);
    let project = path.parent().unwrap().to_path_buf();
    let found = Stored {
        id: ID_A.into(),
        key: format!("C--work/{ID_A}.jsonl"),
        transcript: path.clone(),
        folder: None,
    };
    assert_eq!(stored(&config, &[], &path), Some(found.clone()));
    // Another spelling of the same file names the same one.
    let spelled = project
        .join("..")
        .join("C--work")
        .join(format!("{ID_A}.jsonl"));
    assert_eq!(stored(&config, &[], &spelled), Some(found.clone()));
    // What sits beside it goes with it only when it is a folder.
    fs::write(project.join(ID_A), "a file").unwrap();
    assert_eq!(stored(&config, &[], &path), Some(found.clone()));
    fs::remove_file(project.join(ID_A)).unwrap();
    fs::create_dir_all(project.join(ID_A).join("subagents")).unwrap();
    assert_eq!(
        stored(&config, &[], &path),
        Some(Stored {
            folder: Some(project.join(ID_A)),
            ..found
        })
    );

    let other = write(&dir.0.join("other"), "C--work", ID_A, &text, Duration::ZERO);
    assert_eq!(stored(&config, &[], &other), None, "another config's");
    let helper = write(&config, "C--work", "agent-a0", &text, Duration::ZERO);
    assert_eq!(stored(&config, &[], &helper), None, "a helper's");
    let deeper = write(&config, "C--work/sub", ID_B, &text, Duration::ZERO);
    assert_eq!(
        stored(&config, &[], &deeper),
        None,
        "not right inside a project"
    );
    let loose = config.join("projects").join(format!("{ID_B}.jsonl"));
    fs::write(&loose, &text).unwrap();
    assert_eq!(stored(&config, &[], &loose), None, "in no project folder");
    assert_eq!(
        stored(&config, &[], &project.join(format!("{ID_B}.jsonl"))),
        None,
        "gone"
    );
    let folder = project.join("6ca95ea6-d1ba-47f2-9222-ae9b240d6243.jsonl");
    fs::create_dir_all(&folder).unwrap();
    assert_eq!(stored(&config, &[], &folder), None, "not a file");
}

/// A link to the folder `to`, at `at`: a junction on Windows, which needs no
/// rights.
fn link_folder(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([at, to])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    assert!(fs::read_dir(at).is_ok(), "the link leads to its folder");
}

/// A profile whose `projects`, project folder or whole config folder is a
/// link holds nothing to delete: what is there is someone else's.
#[test]
fn nothing_is_stored_behind_a_linked_folder() {
    let dir = TempDir::new("stored-linked");
    let text = lines(&[prompt("/work", "Mine")]);
    let own = dir.0.join("home").join(".claude");
    let mine = write(&own, "-work", ID_A, &text, Duration::ZERO);
    let seen = |config: &Path| {
        let path = config
            .join("projects")
            .join("-work")
            .join(mine.file_name().unwrap());
        assert!(path.is_file(), "reached through the link");
        stored(config, &[], &path)
    };

    let projects = dir.0.join("projects").join("claude");
    fs::create_dir_all(&projects).unwrap();
    link_folder(&own.join("projects"), &projects.join("projects"));
    assert_eq!(seen(&projects), None, "projects");

    let project = dir.0.join("project").join("claude");
    fs::create_dir_all(project.join("projects")).unwrap();
    link_folder(
        mine.parent().unwrap(),
        &project.join("projects").join("-work"),
    );
    assert_eq!(seen(&project), None, "a project folder");

    let config = dir.0.join("config");
    link_folder(&own, &config);
    assert_eq!(seen(&config), None, "the config folder");
}

/// Nor is anything inside the user's own Claude folder, whatever leads
/// there: here, a link above the config folder.
#[test]
fn nothing_of_the_user_s_own_claude_folder_is_stored() {
    let dir = TempDir::new("stored-own");
    let text = lines(&[prompt("/work", "Mine")]);
    let own = dir.0.join("home").join(".claude");
    let mine = write(&own.join("claude"), "-work", ID_A, &text, Duration::ZERO);
    let profile = dir.0.join("profile");
    link_folder(&own, &profile);
    let config = profile.join("claude");
    let path = config
        .join("projects")
        .join("-work")
        .join(mine.file_name().unwrap());
    assert!(stored(&config, &[], &path).is_some());
    let gone = dir.0.join("gone");
    assert!(stored(&config, std::slice::from_ref(&gone), &path).is_some());
    assert_eq!(stored(&config, &[gone, own], &path), None);
}

/// Links are never followed into a delete: not a linked transcript, project
/// folder or sibling folder.
#[cfg(unix)]
#[test]
fn a_link_is_not_stored_in_the_config() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new("stored-links");
    let config = dir.0.join("claude");
    let text = lines(&[prompt("/work", "Hello")]);
    let real = write(&config, "-work", ID_A, &text, Duration::ZERO);
    let outside = write(&dir.0.join("out"), "-out", ID_B, &text, Duration::ZERO);
    let project = real.parent().unwrap();

    let linked = project.join(format!("{ID_B}.jsonl"));
    symlink(&outside, &linked).unwrap();
    assert_eq!(stored(&config, &[], &linked), None);
    let folder = config.join("projects").join("-linked");
    symlink(outside.parent().unwrap(), &folder).unwrap();
    assert_eq!(
        stored(&config, &[], &folder.join(format!("{ID_B}.jsonl"))),
        None
    );
    symlink(outside.parent().unwrap(), project.join(ID_A)).unwrap();
    assert_eq!(stored(&config, &[], &real).unwrap().folder, None);
}
