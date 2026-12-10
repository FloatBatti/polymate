//! The artifacts kept in the app's data folder (`<data>/polymate/artifacts/`):
//! one folder each, with `meta.json`, a `v<N>.json` per version and
//! `data.json` (format in `gentle_core::genui::artifact`). Every function
//! takes the data folder ([`super::store::dir`]), so tests use their own.
//! Blocking: call it off the interface's thread.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::genui::artifact::{self, Data, Meta};
use serde_json::Value;

use super::store::write_atomic;

fn root(dir: &Path) -> PathBuf {
    dir.join("artifacts")
}

fn folder(dir: &Path, id: &str) -> Result<PathBuf, String> {
    if artifact::valid_id(id) {
        Ok(root(dir).join(id))
    } else {
        Err(format!("not an artifact id: {id}"))
    }
}

fn now() -> (u64, u128) {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (since.as_secs(), since.as_millis())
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

pub fn find(dir: &Path, name: &str) -> Option<Meta> {
    list(dir)
        .into_iter()
        .find(|meta| artifact::same_name(&meta.name, name))
}

pub fn read(dir: &Path, id: &str) -> Result<Meta, String> {
    let file = folder(dir, id)?.join("meta.json");
    let text =
        std::fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    Meta::parse(&text)
}

/// What [`save`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub meta: Meta,
    /// The version written; `None` when the artifact already held this
    /// page.
    pub version: Option<u32>,
}

/// Keep `spec` (an `html` spec) as a version of the artifact called
/// `name`, made when none has that name. The same page twice adds nothing
/// (a reopened conversation shows its panels again), unless `always`.
pub fn save(dir: &Path, name: &str, spec: &Value, always: bool) -> Result<Saved, String> {
    let name = artifact::clean_name(name).ok_or("an artifact needs a name")?;
    let (secs, millis) = now();
    let mut meta = match find(dir, &name) {
        Some(meta) => meta,
        None => Meta::new(&artifact::new_id(&name, millis), &name, secs),
    };
    let hash = artifact::spec_hash(spec);
    if !always && meta.has(&hash) {
        return Ok(Saved {
            meta,
            version: None,
        });
    }
    let folder = folder(dir, &meta.id)?;
    let number = meta.add_version(&hash, secs);
    let text = serde_json::to_string_pretty(spec).map_err(|error| error.to_string())? + "\n";
    // The version first: a meta that names a missing file never exists.
    write(&folder.join(artifact::version_file(number)), &text)?;
    write(&folder.join("meta.json"), &meta.to_json())?;
    Ok(Saved {
        meta,
        version: Some(number),
    })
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
    let meta = read(dir, id)?;
    let spec = version(dir, id, number)?;
    save(dir, &meta.name, &spec, true)
}

/// Rename an artifact; refused when another one has that name.
pub fn rename(dir: &Path, id: &str, name: &str) -> Result<Meta, String> {
    let name = artifact::clean_name(name).ok_or("an artifact needs a name")?;
    let mut meta = read(dir, id)?;
    if let Some(other) = find(dir, &name).filter(|other| other.id != meta.id) {
        return Err(format!("another artifact is called {}", other.name));
    }
    meta.name = name;
    meta.updated = now().0;
    write(&folder(dir, id)?.join("meta.json"), &meta.to_json())?;
    Ok(meta)
}

/// Delete an artifact, its versions and its data.
pub fn delete(dir: &Path, id: &str) -> Result<(), String> {
    let folder = folder(dir, id)?;
    std::fs::remove_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))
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

pub fn write_data(dir: &Path, id: &str, data: &Data) -> Result<(), String> {
    write(&folder(dir, id)?.join("data.json"), &data.to_json())
}

#[cfg(test)]
mod tests {
    use super::{data, delete, find, list, rename, restore, save, version, write_data};
    use gentle_core::genui::artifact::{Data, StorageOp};
    use serde_json::json;

    fn temp() -> std::path::PathBuf {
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

    #[test]
    fn a_name_collects_versions_and_the_same_page_adds_none() {
        let dir = temp();
        let one = json!({"html": "<p>1</p>", "artifact": "Budget"});
        let two = json!({"html": "<p>2</p>", "artifact": "Budget"});
        let first = save(&dir, "Budget", &one, false).unwrap();
        assert_eq!(first.version, Some(1));
        assert_eq!(save(&dir, "budget", &one, false).unwrap().version, None);
        assert_eq!(save(&dir, "Budget", &two, false).unwrap().version, Some(2));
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
        let saved = save(&dir, "Tracker", &json!({"html": "<p/>"}), false).unwrap();
        let id = saved.meta.id;
        assert!(data(&dir, &id).unwrap().is_empty());
        let mut stored = Data::default();
        stored
            .apply(&StorageOp::Set {
                key: "k".into(),
                value: "v".into(),
            })
            .unwrap();
        write_data(&dir, &id, &stored).unwrap();
        assert_eq!(data(&dir, &id).unwrap(), stored);
        delete(&dir, &id).unwrap();
        assert!(list(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_belongs_to_one_artifact() {
        let dir = temp();
        let a = save(&dir, "One", &json!({"html": "<p>a</p>"}), false).unwrap();
        save(&dir, "Two", &json!({"html": "<p>b</p>"}), false).unwrap();
        assert!(rename(&dir, &a.meta.id, "two").is_err());
        assert_eq!(rename(&dir, &a.meta.id, "Uno").unwrap().name, "Uno");
        assert!(find(&dir, "uno").is_some());
        assert!(version(&dir, "../etc", 1).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
