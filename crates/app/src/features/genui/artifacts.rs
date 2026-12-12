//! The artifacts kept in the app's data folder (`<data>/polymate/artifacts/`):
//! one folder each, with `meta.json`, a `v<N>.json` per version and
//! `data.json` (format in `gentle_core::genui::artifact`), and
//! `deleted.json` (`{"format": 1, "entries": ["<name>#<page>", ...]}`),
//! each deleted artifact's names (lowercase) with its pages
//! ([`artifact::spec_hash`]), so a reopened conversation doesn't make it
//! again.
//! Every function takes the data folder ([`super::store::dir`]), so tests use
//! their own. Every change runs under one lock, so two pages, saves or
//! screens never undo each other's writes. Blocking: call it off the
//! interface's thread.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gentle_core::genui::artifact::{self, Data, Meta, StorageOp};
use gentle_core::genui::template;
use gpui_kit::{App, Global};
use serde_json::{Value, json};

use super::store::write_atomic;

/// The most deleted pages remembered (the oldest are forgotten).
const MAX_DELETED: usize = 2000;

/// Held by every change to the artifacts.
static STORE: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    STORE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How many times the app changed the artifacts: every list and tab showing
/// them observes it and reads them again.
#[derive(Default)]
pub struct Changes(u64);

impl Global for Changes {}

/// An artifact was saved, restored, renamed or deleted.
pub fn changed(cx: &mut App) {
    cx.default_global::<Changes>().0 += 1;
}

/// The folder the artifacts are kept in.
pub fn root(dir: &Path) -> PathBuf {
    dir.join("artifacts")
}

fn folder(dir: &Path, id: &str) -> Result<PathBuf, String> {
    if artifact::valid_id(id) {
        Ok(root(dir).join(id))
    } else {
        Err(format!("not an artifact id: {id}"))
    }
}

/// The time since the epoch.
fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    write_atomic(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Every artifact, the most recently changed first; unreadable folders are
/// skipped.
pub fn list(dir: &Path) -> Vec<Meta> {
    let Ok(entries) = std::fs::read_dir(root(dir)) else {
        return Vec::new();
    };
    let mut list: Vec<Meta> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path().join("meta.json")).ok()?;
            let meta = Meta::parse(&text).ok()?;
            (artifact::valid_id(&meta.id)
                && entry.file_name().to_str() == Some(meta.id.as_str())
                && !meta.versions.is_empty())
            .then_some(meta)
        })
        .collect();
    list.sort_by(|a, b| b.updated.cmp(&a.updated).then(a.name.cmp(&b.name)));
    list
}

/// The artifact called `name`, or that was called so before a rename.
pub fn find(dir: &Path, name: &str) -> Option<Meta> {
    list(dir).into_iter().find(|meta| meta.answers_to(name))
}

pub fn read(dir: &Path, id: &str) -> Result<Meta, String> {
    let file = folder(dir, id)?.join("meta.json");
    let text =
        std::fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    Meta::parse(&text)
}

/// What [`save`], [`create`] or [`restore`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub meta: Meta,
    /// The version written (a new one, or the latest written again with
    /// new data); `None` when the artifact already held this page.
    pub version: Option<u32>,
}

// ── Deleted pages ────────────────────────────────────────────────────────

fn deleted_file(dir: &Path) -> PathBuf {
    root(dir).join("deleted.json")
}

/// What a deleted artifact leaves behind: one of its names (lowercase)
/// with one of its pages ([`artifact::spec_hash`]).
fn deleted_entry(name: &str, hash: &str) -> String {
    format!("{}#{hash}", name.to_lowercase())
}

/// The deleted artifacts' names with their pages, the oldest first. Older
/// files (`names`, `pages`) hold none.
fn deleted(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(deleted_file(dir))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok())
        .and_then(|value| value.get("entries").and_then(Value::as_array).cloned())
        .map(|pages| {
            pages
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn set_deleted(dir: &Path, entries: &[String]) -> Result<(), String> {
    let text =
        serde_json::to_string_pretty(&json!({ "format": artifact::FORMAT, "entries": entries }))
            .map_err(|error| error.to_string())?
            + "\n";
    write(&deleted_file(dir), &text)
}

/// Whether a deleted artifact called `name` had page `hash`.
fn is_deleted(dir: &Path, name: &str, hash: &str) -> bool {
    let entry = deleted_entry(name, hash);
    deleted(dir).contains(&entry)
}

/// Page `hash` under `name` may be kept again by the agent.
fn forget_deleted(dir: &Path, name: &str, hash: &str) -> Result<(), String> {
    let entry = deleted_entry(name, hash);
    let mut list = deleted(dir);
    let before = list.len();
    list.retain(|e| *e != entry);
    if list.len() == before {
        return Ok(());
    }
    set_deleted(dir, &list)
}

// ── Changes (each under the lock) ────────────────────────────────────────

/// Never the same twice in this run, so no two ids made now are alike.
static SERIAL: AtomicU64 = AtomicU64::new(0);

/// A new artifact called `name`, in a folder no other one has or had: its
/// id is never used again, so a panel still bound to a deleted artifact
/// never reaches a new one.
fn new_meta(dir: &Path, name: &str) -> Meta {
    let secs = now().as_secs();
    loop {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let id = artifact::new_id(name, now().as_nanos(), serial);
        if !root(dir).join(&id).exists() {
            return Meta::new(&id, name, secs);
        }
    }
}

/// How [`put_version`] treats a page.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Put {
    /// Always a new version.
    New,
    /// The agent's update to a page (on screen, or in a panel it made
    /// during a live turn): the latest version's page
    /// with something else changed (its `data`) writes the latest version
    /// again; any other page is a new version, even one an older version
    /// holds (the agent went back to an earlier layout).
    Live,
    /// A page shown again (a reopened conversation, a restored tab): a new
    /// version only when no version holds this page; never rewrites one.
    Replay,
}

/// Keep `spec` as `meta`'s page, as `put` says. Past
/// [`artifact::MAX_VERSIONS`] the oldest version goes.
fn put_version(dir: &Path, meta: &mut Meta, spec: &Value, put: Put) -> Result<Option<u32>, String> {
    let folder = folder(dir, &meta.id)?;
    let hash = artifact::spec_hash(spec);
    let secs = now().as_secs();
    let text = serde_json::to_string_pretty(spec).map_err(|error| error.to_string())? + "\n";
    match put {
        Put::Replay if meta.has(&hash) => return Ok(None),
        Put::Live => {
            let latest = meta
                .latest()
                .filter(|version| version.hash == hash)
                .map(|version| version.number);
            if let Some(latest) = latest {
                let file = folder.join(artifact::version_file(latest));
                let current = std::fs::read_to_string(&file)
                    .ok()
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok());
                if current.as_ref() == Some(spec) {
                    return Ok(None);
                }
                write(&file, &text)?;
                meta.refresh_latest(secs);
                write(&folder.join("meta.json"), &meta.to_json())?;
                return Ok(Some(latest));
            }
        }
        _ => {}
    }
    let number = meta.add_version(&hash, secs);
    let dropped = meta.trim_versions();
    // The version first: a meta that names a missing file never exists.
    write(&folder.join(artifact::version_file(number)), &text)?;
    write(&folder.join("meta.json"), &meta.to_json())?;
    for old in dropped {
        let _ = std::fs::remove_file(folder.join(artifact::version_file(old)));
    }
    Ok(Some(number))
}

/// Artifact `id`'s folder, when the artifact still exists.
fn existing(dir: &Path, id: &str) -> Result<PathBuf, String> {
    let folder = folder(dir, id)?;
    if folder.join("meta.json").is_file() {
        Ok(folder)
    } else {
        Err(format!("the artifact {id} no longer exists"))
    }
}

/// Artifact `id`'s data with `data`'s keys it doesn't have (its own values
/// win), checked against the size cap; `None` when nothing is added.
fn merged_data(dir: &Path, id: &str, data: &Data) -> Result<Option<Data>, String> {
    if data.is_empty() {
        return Ok(None);
    }
    let mut stored = self::data(dir, id)?;
    Ok(stored.add_missing(data)?.then_some(stored))
}

/// Keep `spec` and the merged `data` as `meta`'s, as `put` says. The data
/// is checked first, so a failure writes nothing.
fn put_page(
    dir: &Path,
    meta: &mut Meta,
    spec: &Value,
    data: &Data,
    put: Put,
) -> Result<Option<u32>, String> {
    let merged = merged_data(dir, &meta.id, data)?;
    let version = put_version(dir, meta, spec, put)?;
    if let Some(merged) = merged {
        write(&folder(dir, &meta.id)?.join("data.json"), &merged.to_json())?;
    }
    Ok(version)
}

/// Keep `spec` (an `html` spec the agent named `name`) as a version of the
/// artifact that answers to that name, made when none does. `live`: the
/// agent updated the page during a live turn (see [`Put::Live`]);
/// otherwise the page is shown again ([`Put::Replay`]), and a page the
/// artifact holds adds nothing. `data` is what the page saved before it was kept: the keys the
/// artifact doesn't have are added, its own values win. `None`: no
/// artifact answers to `name` and a deleted one called that had this page
/// (a reopened conversation), so it isn't kept. An artifact that exists is
/// never held back by another one's deletion.
pub fn save(
    dir: &Path,
    name: &str,
    spec: &Value,
    data: &Data,
    live: bool,
) -> Result<Option<Saved>, String> {
    let name = artifact::clean_name(name).ok_or("an artifact needs a name")?;
    let _lock = lock();
    let mut meta = match find(dir, &name) {
        Some(meta) => meta,
        None if is_deleted(dir, &name, &artifact::spec_hash(spec)) => return Ok(None),
        None => new_meta(dir, &name),
    };
    let put = if live { Put::Live } else { Put::Replay };
    let version = put_page(dir, &mut meta, spec, data, put)?;
    Ok(Some(Saved { meta, version }))
}

/// "Save as artifact": a new artifact with `spec` and `data`, called `name`
/// or, when that is taken, `name (2)`, `name (3)`… A deleted artifact's name
/// and page may be used again.
pub fn create(dir: &Path, name: &str, spec: &Value, data: &Data) -> Result<Saved, String> {
    let wanted = artifact::clean_name(name).ok_or("an artifact needs a name")?;
    let _lock = lock();
    let all = list(dir);
    let free = template::free_name(&wanted, |candidate| {
        all.iter().any(|meta| meta.answers_to(candidate))
    });
    let name = artifact::clean_name(&free).unwrap_or(wanted);
    let mut meta = new_meta(dir, &name);
    let version = put_page(dir, &mut meta, spec, data, Put::New)?;
    // Only once it's kept: a failed save leaves the deleted one deleted.
    forget_deleted(dir, &name, &artifact::spec_hash(spec))?;
    Ok(Saved { meta, version })
}

/// Where version `number` of artifact `id` is kept.
pub fn version_path(dir: &Path, id: &str, number: u32) -> Result<PathBuf, String> {
    Ok(folder(dir, id)?.join(artifact::version_file(number)))
}

/// Version `number`'s spec.
pub fn version(dir: &Path, id: &str, number: u32) -> Result<Value, String> {
    let file = version_path(dir, id, number)?;
    let text =
        std::fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", file.display()))
}

/// Make version `number` the latest again (a new version with its page).
pub fn restore(dir: &Path, id: &str, number: u32) -> Result<Saved, String> {
    let _lock = lock();
    let mut meta = read(dir, id)?;
    let spec = version(dir, id, number)?;
    let version = put_version(dir, &mut meta, &spec, Put::New)?;
    Ok(Saved { meta, version })
}

/// Rename an artifact; refused when another one is (or was) called so. The
/// old name stays an alias, so an agent that still uses it reaches this one.
pub fn rename(dir: &Path, id: &str, name: &str) -> Result<Meta, String> {
    let name = artifact::clean_name(name).ok_or("an artifact needs a name")?;
    let _lock = lock();
    let mut meta = read(dir, id)?;
    if let Some(other) = list(dir)
        .into_iter()
        .find(|other| other.id != meta.id && other.answers_to(&name))
    {
        return Err(format!("another artifact is or was called {}", other.name));
    }
    let old = std::mem::replace(&mut meta.name, name);
    meta.aliases
        .retain(|alias| !artifact::same_name(alias, &meta.name));
    if !artifact::same_name(&old, &meta.name)
        && !meta
            .aliases
            .iter()
            .any(|alias| artifact::same_name(alias, &old))
    {
        meta.aliases.push(old);
    }
    meta.updated = now().as_secs();
    write(&folder(dir, id)?.join("meta.json"), &meta.to_json())?;
    Ok(meta)
}

/// Delete an artifact, its versions and its data. Its names are
/// remembered with its pages, so a reopened conversation that showed one
/// doesn't make it again; a new page under its name makes a new artifact,
/// and other artifacts built from the same page are untouched.
pub fn delete(dir: &Path, id: &str) -> Result<(), String> {
    let folder = folder(dir, id)?;
    let _lock = lock();
    if let Ok(meta) = read(dir, id) {
        let mut entries = deleted(dir);
        let names = std::iter::once(&meta.name).chain(meta.aliases.iter());
        for name in names {
            for version in &meta.versions {
                let entry = deleted_entry(name, &version.hash);
                entries.retain(|e| *e != entry);
                entries.push(entry);
            }
        }
        let extra = entries.len().saturating_sub(MAX_DELETED);
        entries.drain(..extra);
        set_deleted(dir, &entries)?;
    }
    std::fs::remove_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))
}

/// Whether artifact `id` still exists.
pub fn exists(dir: &Path, id: &str) -> bool {
    existing(dir, id).is_ok()
}

/// What the artifact's page saved; empty when it saved nothing yet.
pub fn data(dir: &Path, id: &str) -> Result<Data, String> {
    let file = folder(dir, id)?.join("data.json");
    match std::fs::read_to_string(&file) {
        Ok(text) => Data::parse(&text).map_err(|error| format!("{}: {error}", file.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Data::default()),
        Err(error) => Err(format!("{}: {error}", file.display())),
    }
}

/// Run the page's `window.storage` call `op` on artifact `id`'s data, as
/// it is on disk now: the answer for the page. Fails when the artifact is
/// gone (its data never makes it again).
pub fn apply(dir: &Path, id: &str, op: &StorageOp) -> Result<Value, String> {
    let _lock = lock();
    let folder = existing(dir, id)?;
    let mut stored = data(dir, id)?;
    let (answer, changed) = stored.apply(op)?;
    if changed {
        write(&folder.join("data.json"), &stored.to_json())?;
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{apply, create, data, delete, exists, find, list, rename, restore, save, version};
    use gentle_core::genui::artifact::{Data, MAX_VALUE, MAX_VERSIONS, StorageOp};
    use serde_json::{Value, json};

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "polymate-artifacts-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rand_suffix() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }

    /// A panel showing `spec` under `name` opens (a new panel, a reopened
    /// conversation); the page saved nothing before.
    fn keep(dir: &Path, name: &str, spec: &Value) -> Option<super::Saved> {
        save(dir, name, spec, &Data::default(), false).unwrap()
    }

    /// The agent updates a panel on screen to `spec` under `name`.
    fn live(dir: &Path, name: &str, spec: &Value) -> Option<super::Saved> {
        save(dir, name, spec, &Data::default(), true).unwrap()
    }

    fn set(key: &str, value: &str) -> StorageOp {
        StorageOp::Set {
            key: key.into(),
            value: value.into(),
        }
    }

    fn get(dir: &Path, id: &str, key: &str) -> Value {
        apply(dir, id, &StorageOp::Get { key: key.into() }).unwrap()["value"].clone()
    }

    fn page_data(pairs: &[(&str, &str)]) -> Data {
        let mut data = Data::default();
        for (key, value) in pairs {
            data.apply(&set(key, value)).unwrap();
        }
        data
    }

    #[test]
    fn a_name_collects_versions_and_the_same_page_adds_none() {
        let dir = temp();
        let one = json!({"html": "<p>1</p>", "artifact": "Budget"});
        let two = json!({"html": "<p>2</p>", "artifact": "Budget"});
        let first = keep(&dir, "Budget", &one).unwrap();
        assert_eq!(first.version, Some(1));
        assert_eq!(keep(&dir, "budget", &one).unwrap().version, None);
        assert_eq!(keep(&dir, "Budget", &two).unwrap().version, Some(2));
        assert_eq!(list(&dir).len(), 1);
        let id = first.meta.id.clone();
        assert_eq!(version(&dir, &id, 1).unwrap()["html"], "<p>1</p>");
        let back = restore(&dir, &id, 1).unwrap();
        assert_eq!(back.version, Some(3));
        assert_eq!(version(&dir, &id, 3).unwrap()["html"], "<p>1</p>");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn data_survives_and_goes_with_the_artifact() {
        let dir = temp();
        let saved = keep(&dir, "Tracker", &json!({"html": "<p/>"})).unwrap();
        let id = saved.meta.id;
        assert!(data(&dir, &id).unwrap().is_empty());
        let answer = apply(&dir, &id, &set("k", "v")).unwrap();
        assert_eq!(answer, json!({"key": "k", "value": "v"}));
        assert_eq!(data(&dir, &id).unwrap(), page_data(&[("k", "v")]));
        delete(&dir, &id).unwrap();
        assert!(list(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_belongs_to_one_artifact() {
        let dir = temp();
        let a = keep(&dir, "One", &json!({"html": "<p>a</p>"})).unwrap();
        keep(&dir, "Two", &json!({"html": "<p>b</p>"})).unwrap();
        assert!(rename(&dir, &a.meta.id, "two").is_err());
        assert_eq!(rename(&dir, &a.meta.id, "Uno").unwrap().name, "Uno");
        assert!(find(&dir, "uno").is_some());
        assert!(version(&dir, "../etc", 1).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "Save as artifact" never joins another artifact (an untitled panel is
    /// "HTML", like many others): it makes a new one under a free name, with
    /// what the page saved.
    #[test]
    fn save_as_makes_a_new_artifact_under_a_free_name() {
        let dir = temp();
        let page = json!({"html": "<p>1</p>"});
        let first = create(&dir, "Budget", &page, &page_data(&[("rent", "900")])).unwrap();
        let second = create(&dir, "budget", &page, &page_data(&[("rent", "1")])).unwrap();
        assert_eq!(first.meta.name, "Budget");
        assert_eq!(second.meta.name, "budget (2)");
        assert_ne!(first.meta.id, second.meta.id);
        assert_eq!(first.version, Some(1));
        assert_eq!(second.version, Some(1));
        assert_eq!(list(&dir).len(), 2);
        assert_eq!(get(&dir, &first.meta.id, "rent"), "900");
        assert_eq!(get(&dir, &second.meta.id, "rent"), "1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page the agent names joins the artifact by that name: what that
    /// artifact saved wins, and only the keys it lacks come from the page.
    #[test]
    fn joining_an_artifact_keeps_its_data() {
        let dir = temp();
        let spec = json!({"html": "<p>1</p>", "artifact": "Budget"});
        let id = keep(&dir, "Budget", &spec).unwrap().meta.id;
        apply(&dir, &id, &set("rent", "900")).unwrap();
        let page = page_data(&[("rent", "1"), ("food", "300")]);
        let joined = save(&dir, "Budget", &spec, &page, false).unwrap().unwrap();
        assert_eq!(joined.meta.id, id);
        assert_eq!(get(&dir, &id, "rent"), "900");
        assert_eq!(get(&dir, &id, "food"), "300");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two pages on one artifact, each writing its own key: both stay.
    #[test]
    fn two_writers_keep_each_others_keys() {
        let dir = temp();
        let id = keep(&dir, "Shared", &json!({"html": "<p/>"}))
            .unwrap()
            .meta
            .id;
        apply(&dir, &id, &set("a", "1")).unwrap();
        apply(&dir, &id, &set("b", "2")).unwrap();
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let (dir, id) = (dir.clone(), id.clone());
                std::thread::spawn(move || {
                    for n in 0..10 {
                        apply(&dir, &id, &set(&format!("t{t}-{n}"), "x")).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let keys = apply(
            &dir,
            &id,
            &StorageOp::List {
                prefix: String::new(),
            },
        )
        .unwrap();
        assert_eq!(keys["keys"].as_array().unwrap().len(), 42);
        assert_eq!(get(&dir, &id, "a"), "1");
        assert_eq!(get(&dir, &id, "b"), "2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saves of one name at once make one artifact, versions 1..N.
    #[test]
    fn saves_at_once_make_one_artifact_without_gaps() {
        let dir = temp();
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let spec = json!({"html": format!("<p>{n}</p>"), "artifact": "Race"});
                    keep(&dir, "Race", &spec).unwrap();
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let listed = list(&dir);
        assert_eq!(listed.len(), 1);
        let numbers: Vec<u32> = listed[0].versions.iter().map(|v| v.number).collect();
        assert_eq!(numbers, (1..=8).collect::<Vec<u32>>());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The agent's new data for the same page writes the latest version
    /// again; only the latest versions are kept, numbers never reused.
    #[test]
    fn new_data_refreshes_the_latest_version_and_versions_are_capped() {
        let dir = temp();
        let one = json!({"html": "<p>1</p>", "data": {"n": 1}});
        let id = keep(&dir, "Chart", &one).unwrap().meta.id;
        let two = json!({"html": "<p>1</p>", "data": {"n": 2}});
        let refreshed = live(&dir, "Chart", &two).unwrap();
        assert_eq!(refreshed.version, Some(1));
        assert_eq!(refreshed.meta.versions.len(), 1);
        assert_eq!(version(&dir, &id, 1).unwrap()["data"]["n"], 2);
        assert_eq!(live(&dir, "Chart", &two).unwrap().version, None);

        for n in 2..=(MAX_VERSIONS as u32 + 1) {
            keep(&dir, "Chart", &json!({"html": format!("<p>{n}</p>")})).unwrap();
        }
        let meta = find(&dir, "Chart").unwrap();
        assert_eq!(meta.versions.len(), MAX_VERSIONS);
        assert_eq!(meta.versions[0].number, 2);
        assert_eq!(meta.latest().unwrap().number, MAX_VERSIONS as u32 + 1);
        assert!(version(&dir, &id, 1).is_err(), "the oldest file is gone");
        assert!(version(&dir, &id, 2).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page shown again (an older conversation replayed after a newer
    /// one) never writes its older data over the latest version's.
    #[test]
    fn replaying_an_older_page_never_overwrites_newer_data() {
        let dir = temp();
        let old = json!({"html": "<p>H</p>", "artifact": "Chart", "data": {"n": 1}});
        let id = keep(&dir, "Chart", &old).unwrap().meta.id;
        let newer = json!({"html": "<p>H</p>", "artifact": "Chart", "data": {"n": 2}});
        assert_eq!(live(&dir, "Chart", &newer).unwrap().version, Some(1));
        assert_eq!(keep(&dir, "Chart", &old).unwrap().version, None);
        assert_eq!(version(&dir, &id, 1).unwrap()["data"]["n"], 2);
        assert_eq!(find(&dir, "Chart").unwrap().versions.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The agent going back to an earlier layout with new data makes a new
    /// version; the same page shown again doesn't.
    #[test]
    fn a_live_update_back_to_an_earlier_layout_is_a_new_version() {
        let dir = temp();
        let h = json!({"html": "<p>H</p>", "artifact": "Chart"});
        let id = keep(&dir, "Chart", &h).unwrap().meta.id;
        let h2 = json!({"html": "<p>H2</p>", "artifact": "Chart"});
        assert_eq!(live(&dir, "Chart", &h2).unwrap().version, Some(2));
        let back = json!({"html": "<p>H</p>", "artifact": "Chart", "data": {"n": 3}});
        assert_eq!(keep(&dir, "Chart", &back).unwrap().version, None);
        assert_eq!(live(&dir, "Chart", &back).unwrap().version, Some(3));
        assert_eq!(version(&dir, &id, 3).unwrap()["data"]["n"], 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A deleted artifact's pages don't come back from an old conversation
    /// (shown again or updated), and its data never makes its folder again;
    /// a new page under its name starts a new artifact, and "Save as
    /// artifact" may keep its page again.
    #[test]
    fn a_deleted_artifact_stays_deleted() {
        let dir = temp();
        let spec = json!({"html": "<p>1</p>", "artifact": "Budget"});
        let id = keep(&dir, "Budget", &spec).unwrap().meta.id;
        delete(&dir, &id).unwrap();
        assert_eq!(keep(&dir, "budget", &spec), None);
        let updated = json!({"html": "<p>1</p>", "artifact": "Budget", "data": {"n": 2}});
        assert_eq!(live(&dir, "Budget", &updated), None);
        assert!(list(&dir).is_empty());
        assert!(apply(&dir, &id, &set("k", "v")).is_err());
        assert!(!exists(&dir, &id));
        assert!(!dir.join("artifacts").join(&id).exists());

        let other = json!({"html": "<p>2</p>", "artifact": "Budget"});
        let fresh = keep(&dir, "Budget", &other).unwrap();
        assert_ne!(fresh.meta.id, id);
        assert_eq!(fresh.version, Some(1));
        delete(&dir, &fresh.meta.id).unwrap();

        let again = create(&dir, "Budget", &spec, &Data::default()).unwrap();
        assert_eq!(again.meta.name, "Budget");
        let joined = keep(&dir, "Budget", &spec).unwrap();
        assert_eq!(joined.meta.id, again.meta.id);
        // An artifact that exists takes any page, deleted elsewhere or not.
        let more = keep(&dir, "Budget", &other).unwrap();
        assert_eq!(more.meta.id, again.meta.id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An id is never given twice, not even right after its artifact was
    /// deleted (a panel still bound to it must not reach the new one).
    #[test]
    fn an_id_is_never_used_again() {
        let dir = temp();
        let mut seen = std::collections::HashSet::new();
        for n in 0..200 {
            let spec = json!({"html": format!("<p>{n}</p>")});
            let id = create(&dir, "Budget", &spec, &Data::default())
                .unwrap()
                .meta
                .id;
            assert!(seen.insert(id.clone()), "{id} was given twice");
            delete(&dir, &id).unwrap();
        }
        // No folder made in between (as after a delete), at the same moment.
        let ids: std::collections::HashSet<String> = (0..200)
            .map(|_| super::new_meta(&dir, "Budget").id)
            .collect();
        assert_eq!(ids.len(), 200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Deleting one artifact never holds back another built from the same
    /// page: only the deleted one's name is blocked for that page.
    #[test]
    fn deleting_one_artifact_leaves_its_siblings_alone() {
        let dir = temp();
        let a = json!({"html": "<p>budget</p>", "artifact": "Budget 2025", "data": {"y": 2025}});
        let b = json!({"html": "<p>budget</p>", "artifact": "Budget 2026", "data": {"y": 2026}});
        let first = keep(&dir, "Budget 2025", &a).unwrap().meta.id;
        let second = keep(&dir, "Budget 2026", &b).unwrap().meta.id;
        delete(&dir, &first).unwrap();
        assert_eq!(
            keep(&dir, "Budget 2025", &a),
            None,
            "the deleted one stays deleted"
        );
        assert_eq!(keep(&dir, "Budget 2026", &b).unwrap().meta.id, second);
        let c = json!({"html": "<p>budget</p>", "artifact": "Budget 2027"});
        let third = keep(&dir, "Budget 2027", &c).unwrap();
        assert_eq!(third.version, Some(1));
        assert_eq!(list(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `deleted.json` in an older form (names) blocks nothing and is
    /// written in the new form on the next delete.
    #[test]
    fn an_old_deleted_file_still_reads() {
        let dir = temp();
        std::fs::create_dir_all(dir.join("artifacts")).unwrap();
        let file = dir.join("artifacts").join("deleted.json");
        std::fs::write(&file, r#"{"format": 1, "names": ["budget"]}"#).unwrap();
        let spec = json!({"html": "<p>1</p>", "artifact": "Budget"});
        let id = keep(&dir, "Budget", &spec).unwrap().meta.id;
        delete(&dir, &id).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let written: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(written["entries"].as_array().unwrap().len(), 1);
        assert_eq!(keep(&dir, "Budget", &spec), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page whose data won't fit the artifact's writes nothing: no
    /// version, no data.
    #[test]
    fn data_too_big_to_join_writes_no_version() {
        let dir = temp();
        let id = keep(&dir, "Big", &json!({"html": "<p>1</p>"}))
            .unwrap()
            .meta
            .id;
        let big = "x".repeat(MAX_VALUE);
        for n in 0..5 {
            apply(&dir, &id, &set(&format!("a{n}"), &big)).unwrap();
        }
        let mut page = Data::default();
        for n in 0..6 {
            page.apply(&set(&format!("b{n}"), &big)).unwrap();
        }
        let two = json!({"html": "<p>2</p>"});
        assert!(save(&dir, "Big", &two, &page, true).is_err());
        assert_eq!(find(&dir, "Big").unwrap().versions.len(), 1);
        assert!(version(&dir, &id, 2).is_err());
        assert!(get(&dir, &id, "b0").is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A renamed artifact still answers to its old name: the agent's page
    /// under it joins the renamed one, and no other artifact may take it.
    #[test]
    fn a_renamed_artifact_keeps_its_old_name() {
        let dir = temp();
        let one = json!({"html": "<p>1</p>", "artifact": "Budget"});
        let id = keep(&dir, "Budget", &one).unwrap().meta.id;
        let renamed = rename(&dir, &id, "Home budget").unwrap();
        assert_eq!(renamed.aliases, ["Budget"]);
        assert_eq!(keep(&dir, "Budget", &one).unwrap().version, None);
        let two = json!({"html": "<p>2</p>", "artifact": "Budget"});
        let joined = keep(&dir, "Budget", &two).unwrap();
        assert_eq!(
            (joined.meta.id.as_str(), joined.version),
            (id.as_str(), Some(2))
        );
        assert_eq!(list(&dir).len(), 1);

        let other = keep(&dir, "Other", &json!({"html": "<p>o</p>"})).unwrap();
        assert!(rename(&dir, &other.meta.id, "budget").is_err());
        // Renamed back: the name isn't its own alias.
        assert!(rename(&dir, &id, "Budget").unwrap().aliases == ["Home budget"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
