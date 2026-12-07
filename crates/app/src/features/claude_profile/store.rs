//! The profiles on disk: one folder each under the profiles folder, named by
//! the profile's id, with `profile.json` holding the name people see. The
//! default profile always exists, whether or not its folder does yet.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{DEFAULT, valid_id};

/// The file in a profile's folder that holds its name.
const META: &str = "profile.json";

/// The longest name a profile may have.
pub const MAX_NAME: usize = 60;

/// A profile as listed: its id (folder) and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub name: String,
}

impl Listed {
    /// The name people see: `default_name` (the interface language's word)
    /// for the default profile until it is given a name of its own.
    pub fn label(&self, default_name: &str) -> String {
        if self.id == DEFAULT && self.name == DEFAULT {
            default_name.to_string()
        } else {
            self.name.clone()
        }
    }
}

/// Every profile in `profiles`: the default one first, then the others by
/// name. A folder without a valid id is not a profile and is left out.
pub fn list(profiles: &Path) -> Vec<Listed> {
    let mut others: Vec<Listed> = std::fs::read_dir(profiles)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|id| valid_id(id) && id != DEFAULT)
        .map(|id| Listed {
            name: name_of(profiles, &id),
            id,
        })
        .collect();
    others.sort_by_key(|profile| profile.name.to_lowercase());
    let default = Listed {
        id: DEFAULT.to_string(),
        name: name_of(profiles, DEFAULT),
    };
    std::iter::once(default).chain(others).collect()
}

/// Whether profile `id` exists in `profiles` (the default one always does).
pub fn exists(profiles: &Path, id: &str) -> bool {
    id == DEFAULT || (valid_id(id) && profiles.join(id).is_dir())
}

/// The name saved for `id`, else the id itself.
fn name_of(profiles: &Path, id: &str) -> String {
    std::fs::read_to_string(profiles.join(id).join(META))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|meta| meta["name"].as_str().map(str::to_string))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| id.to_string())
}

/// `name` trimmed, if it can name a profile: not empty, at most `MAX_NAME`
/// characters.
pub fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= MAX_NAME).then(|| name.to_string())
}

/// A new profile named `name`, in a new folder whose id comes from the name
/// (`Unity 6` → `unity-6`, then `unity-6-2` when that one is taken).
pub fn create(profiles: &Path, name: &str) -> io::Result<Listed> {
    let name = clean_name(name).ok_or_else(|| invalid("a profile needs a name"))?;
    let base = slug(&name);
    std::fs::create_dir_all(profiles)?;
    for n in 1..1000 {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        if id == DEFAULT || !valid_id(&id) {
            continue;
        }
        // `create_dir` fails when the folder exists: two creations at once
        // never share a folder.
        match std::fs::create_dir(profiles.join(&id)) {
            Ok(()) => {
                write_name(profiles, &id, &name)?;
                return Ok(Listed { id, name });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(invalid("too many profiles with this name"))
}

/// Give profile `id` the name `name`; its id (folder) stays.
pub fn rename(profiles: &Path, id: &str, name: &str) -> io::Result<()> {
    let name = clean_name(name).ok_or_else(|| invalid("a profile needs a name"))?;
    if !exists(profiles, id) {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no such profile"));
    }
    std::fs::create_dir_all(profiles.join(id))?;
    write_name(profiles, id, &name)
}

/// Take profile `id` out of the list by moving its folder (sign-in,
/// choices, conversations) into `removed`, as `<id>-<seconds>`, so it can be
/// brought back by hand. The default profile cannot be removed.
pub fn remove(profiles: &Path, removed: &Path, id: &str) -> io::Result<PathBuf> {
    if id == DEFAULT {
        return Err(invalid("the default profile cannot be removed"));
    }
    if !valid_id(id) || !profiles.join(id).is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no such profile"));
    }
    std::fs::create_dir_all(removed)?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let mut to = removed.join(format!("{id}-{seconds}"));
    let mut n = 2;
    while to.exists() {
        to = removed.join(format!("{id}-{seconds}-{n}"));
        n += 1;
    }
    std::fs::rename(profiles.join(id), &to)?;
    Ok(to)
}

/// The id a name gives: lowercase ASCII letters and digits, the rest as
/// single `-`, at most 48 long; `profile` when nothing is left.
pub fn slug(name: &str) -> String {
    let mut id = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            id.push(c);
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
        if id.len() >= 48 {
            break;
        }
    }
    let id = id.trim_end_matches('-').to_string();
    match id.as_str() {
        "" => "profile".to_string(),
        _ if !valid_id(&id) => format!("{id}-profile"),
        _ => id,
    }
}

fn write_name(profiles: &Path, id: &str, name: &str) -> io::Result<()> {
    let text = serde_json::to_string_pretty(&json!({ "name": name }))?;
    std::fs::write(profiles.join(id).join(META), text)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("batrix-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_name_gives_a_folder_id() {
        assert_eq!(slug("Unity 6"), "unity-6");
        assert_eq!(slug("  Unreal Engine!! 5.4 "), "unreal-engine-5-4");
        assert_eq!(slug("Ñandú"), "and");
        assert_eq!(slug("日本"), "profile");
        assert_eq!(slug("CON"), "con-profile");
        assert_eq!(slug(&"x".repeat(80)).len(), 48);
        for name in ["Unity 6", "Ñandú", "日本", "CON", "-a-", "com1"] {
            assert!(valid_id(&slug(name)), "{name}");
        }
    }

    #[test]
    fn the_default_profile_shows_its_own_label_until_renamed() {
        let listed = |id: &str, name: &str| Listed {
            id: id.into(),
            name: name.into(),
        };
        assert_eq!(
            listed(DEFAULT, DEFAULT).label("Predeterminado"),
            "Predeterminado"
        );
        assert_eq!(listed(DEFAULT, "Everyday").label("Default"), "Everyday");
        assert_eq!(listed("unity", "Unity").label("Default"), "Unity");
        // A profile someone named "default" keeps that name.
        assert_eq!(listed("default-2", DEFAULT).label("Default"), DEFAULT);
    }

    #[test]
    fn profiles_are_created_renamed_listed_and_removed() {
        let root = scratch("crud");
        let (profiles, removed) = (root.join("profiles"), root.join("removed"));
        assert_eq!(
            list(&profiles),
            vec![Listed {
                id: DEFAULT.into(),
                name: DEFAULT.into()
            }]
        );
        let unity = create(&profiles, " Unity ").unwrap();
        assert_eq!((unity.id.as_str(), unity.name.as_str()), ("unity", "Unity"));
        assert_eq!(create(&profiles, "unity").unwrap().id, "unity-2");
        assert_eq!(create(&profiles, "Default").unwrap().id, "default-2");
        assert!(create(&profiles, "   ").is_err());
        assert!(create(&profiles, &"n".repeat(MAX_NAME + 1)).is_err());

        rename(&profiles, "unity", "Unity 6").unwrap();
        rename(&profiles, DEFAULT, "Everyday").unwrap();
        assert!(rename(&profiles, "missing", "x").is_err());
        let names: Vec<_> = list(&profiles).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Everyday", "Default", "unity", "Unity 6"]);
        assert!(exists(&profiles, "unity") && !exists(&profiles, "../unity"));

        assert!(remove(&profiles, &removed, DEFAULT).is_err());
        assert!(remove(&profiles, &removed, "missing").is_err());
        let moved = remove(&profiles, &removed, "unity").unwrap();
        assert!(moved.starts_with(&removed) && moved.join(META).is_file());
        assert!(!exists(&profiles, "unity"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
