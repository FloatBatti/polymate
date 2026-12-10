//! Artifacts: `html` pages kept in the app's data folder, with every version
//! the agent made and the data the page saved through `window.storage`.
//!
//! One folder per artifact under `<data>/polymate/artifacts/<id>/`:
//! `meta.json` ([`Meta`]), `v<N>.json` (version N's `html` spec as the
//! agent sent it) and `data.json` ([`Data`]). An artifact is found by its
//! name, so an agent that shows a page under the same name again (in this
//! conversation or another) adds a version to it.
//!
//! Pure: the app reads and writes the files.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The newest `meta.json` and `data.json` format this build reads.
pub const FORMAT: u64 = 1;
/// The longest name, in characters.
pub const MAX_NAME: usize = 80;
/// The longest `window.storage` key, in characters.
pub const MAX_KEY: usize = 200;
/// The largest value one key holds, in bytes.
pub const MAX_VALUE: usize = 1024 * 1024;
/// The most one artifact's data holds, keys and values, in bytes.
pub const MAX_DATA: usize = 10 * 1024 * 1024;
/// The methods a page calls for `window.storage` start with this.
pub const STORAGE_METHOD: &str = "polymate/storage/";

/// `meta.json`: what the artifact is and its versions, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub format: u64,
    pub id: String,
    pub name: String,
    /// Unix seconds.
    pub created: u64,
    pub updated: u64,
    pub versions: Vec<Version>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Version {
    /// 1, 2, 3…: `v<number>.json`.
    pub number: u32,
    /// Unix seconds.
    pub saved: u64,
    /// [`spec_hash`] of the spec, so the same page shown again (a reopened
    /// conversation replays its panels) never adds a version.
    pub hash: String,
}

impl Meta {
    pub fn new(id: &str, name: &str, now: u64) -> Self {
        Self {
            format: FORMAT,
            id: id.to_string(),
            name: name.to_string(),
            created: now,
            updated: now,
            versions: Vec::new(),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let meta: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|error| error.to_string())?;
        if meta.format > FORMAT {
            return Err(format!(
                "meta.json is format {}, newer than this app reads ({FORMAT})",
                meta.format
            ));
        }
        Ok(meta)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default() + "\n"
    }

    pub fn latest(&self) -> Option<&Version> {
        self.versions.last()
    }

    /// Whether a version holds the spec with this [`spec_hash`].
    pub fn has(&self, hash: &str) -> bool {
        self.versions.iter().any(|version| version.hash == hash)
    }

    /// Record a new version (its file is the caller's to write) and return
    /// its number.
    pub fn add_version(&mut self, hash: &str, now: u64) -> u32 {
        let number = self.latest().map_or(1, |version| version.number + 1);
        self.versions.push(Version {
            number,
            saved: now,
            hash: hash.to_string(),
        });
        self.updated = now;
        number
    }
}

/// `name` as an artifact's name: trimmed, inner whitespace as single
/// spaces, at most [`MAX_NAME`] characters; `None` when nothing is left.
pub fn clean_name(name: &str) -> Option<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(MAX_NAME).collect();
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Whether two names are the same artifact's (letter case aside).
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// A new artifact's folder name: its name as a slug and when it was made,
/// so two artifacts never share one.
pub fn new_id(name: &str, now_millis: u128) -> String {
    format!("{}-{}", super::template::stem(name), to_base36(now_millis))
}

fn to_base36(mut n: u128) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Version `number`'s file.
pub fn version_file(number: u32) -> String {
    format!("v{number}.json")
}

/// Whether `id` is a folder name [`new_id`] could have made (no separators
/// or dots), so a name read from disk never leads outside the folder.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A page's identity across versions: its spec without the `artifact`
/// name, hashed (FNV-1a 64). The spec's keys keep the order they came in.
pub fn spec_hash(spec: &Value) -> String {
    let mut spec = spec.clone();
    if let Some(object) = spec.as_object_mut() {
        object.remove("artifact");
    }
    let text = serde_json::to_string(&spec).unwrap_or_default();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

// ── window.storage ───────────────────────────────────────────────────────

/// One `window.storage` call from the page.
#[derive(Debug, Clone, PartialEq)]
pub enum StorageOp {
    Get { key: String },
    Set { key: String, value: String },
    Delete { key: String },
    List { prefix: String },
}

/// The storage call `method` names, read from its `params`; `None` when
/// `method` isn't a storage method at all.
pub fn parse_storage(method: &str, params: &Value) -> Option<Result<StorageOp, String>> {
    let op = method.strip_prefix(STORAGE_METHOD)?;
    let key = || match params.get("key").and_then(Value::as_str) {
        Some("") => Err("key must not be empty".to_string()),
        Some(key) if key.chars().count() > MAX_KEY => {
            Err(format!("key is longer than {MAX_KEY} characters"))
        }
        Some(key) => Ok(key.to_string()),
        None => Err("key must be a string".to_string()),
    };
    Some(match op {
        "get" => key().map(|key| StorageOp::Get { key }),
        "delete" => key().map(|key| StorageOp::Delete { key }),
        "set" => key().and_then(|key| match params.get("value") {
            Some(Value::String(value)) if value.len() > MAX_VALUE => Err(format!(
                "value is {} KiB, at most {} KiB",
                value.len().div_ceil(1024),
                MAX_VALUE / 1024
            )),
            Some(Value::String(value)) => Ok(StorageOp::Set {
                key,
                value: value.clone(),
            }),
            _ => Err("value must be a string (JSON.stringify an object first)".to_string()),
        }),
        "list" => match params.get("prefix") {
            None | Some(Value::Null) => Ok(StorageOp::List {
                prefix: String::new(),
            }),
            Some(Value::String(prefix)) => Ok(StorageOp::List {
                prefix: prefix.clone(),
            }),
            Some(_) => Err("prefix must be a string".to_string()),
        },
        other => Err(format!("unknown storage method {other}")),
    })
}

/// `data.json`: what the page saved, key → value.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Data {
    items: BTreeMap<String, String>,
}

impl Data {
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|error| error.to_string())?;
        let format = value.get("format").and_then(Value::as_u64).unwrap_or(1);
        if format > FORMAT {
            return Err(format!(
                "data.json is format {format}, newer than this app reads ({FORMAT})"
            ));
        }
        let items = value
            .get("items")
            .and_then(Value::as_object)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self { items })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(&json!({ "format": FORMAT, "items": self.items }))
            .unwrap_or_default()
            + "\n"
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Keys and values, in bytes.
    pub fn size(&self) -> usize {
        self.items.iter().map(|(k, v)| k.len() + v.len()).sum()
    }

    /// Run `op`: its answer for the page, and whether the data changed
    /// (and must be saved).
    pub fn apply(&mut self, op: &StorageOp) -> Result<(Value, bool), String> {
        Ok(match op {
            StorageOp::Get { key } => (
                self.items
                    .get(key)
                    .map_or(Value::Null, |value| json!({ "key": key, "value": value })),
                false,
            ),
            StorageOp::Set { key, value } => {
                let before = self.items.get(key).map_or(0, |old| key.len() + old.len());
                let after = self.size() - before + key.len() + value.len();
                if after > MAX_DATA {
                    return Err(format!(
                        "storage is full: an artifact keeps at most {} MiB",
                        MAX_DATA / (1024 * 1024)
                    ));
                }
                let changed = self.items.get(key) != Some(value);
                self.items.insert(key.clone(), value.clone());
                (json!({ "key": key, "value": value }), changed)
            }
            StorageOp::Delete { key } => {
                let deleted = self.items.remove(key).is_some();
                (json!({ "key": key, "deleted": deleted }), deleted)
            }
            StorageOp::List { prefix } => (
                json!({
                    "keys": self
                        .items
                        .keys()
                        .filter(|key| key.starts_with(prefix.as_str()))
                        .collect::<Vec<_>>(),
                    "prefix": prefix,
                }),
                false,
            ),
        })
    }
}

/// `window.storage` for the page: `get`, `set`, `delete` and `list`, each
/// a promise, answered by the app through the MCP Apps channel (the page
/// runs with an opaque origin and no storage of its own). Opened as a file
/// of its own (an exported artifact), it keeps the data in `localStorage`.
pub const STORAGE_SHIM: &str = r#"<script>(function(){if(window.storage)return;var hosted=window.parent!==window,next=1,waiting={};
if(hosted)addEventListener("message",function(e){var m=e.data;if(!m||m.jsonrpc!=="2.0"||typeof m.id!=="string"||!waiting[m.id])return;var w=waiting[m.id];delete waiting[m.id];if(m.error)w[1](new Error(m.error.message));else w[0](m.result)});
function call(op,params){return new Promise(function(ok,ko){if(!hosted){try{ok(local(op,params))}catch(err){ko(err)}return}var id="polymate-storage-"+next++;waiting[id]=[ok,ko];parent.postMessage({jsonrpc:"2.0",id:id,method:"polymate/storage/"+op,params:params},"*")})}
function local(op,p){var s=window.localStorage,k="artifact:"+(p.key||"");if(op==="get"){var v=s.getItem(k);return v===null?null:{key:p.key,value:v}}if(op==="set"){if(typeof p.value!=="string")throw new Error("value must be a string (JSON.stringify an object first)");s.setItem(k,p.value);return{key:p.key,value:p.value}}if(op==="delete"){var had=s.getItem(k)!==null;s.removeItem(k);return{key:p.key,deleted:had}}var keys=[];for(var i=0;i<s.length;i++){var n=s.key(i);if(n.indexOf("artifact:"+p.prefix)===0)keys.push(n.slice(9))}return{keys:keys.sort(),prefix:p.prefix}}
Object.defineProperty(window,"storage",{value:Object.freeze({get:function(key){return call("get",{key:key})},set:function(key,value){return call("set",{key:key,value:value})},delete:function(key){return call("delete",{key:key})},list:function(prefix){return call("list",{prefix:prefix==null?"":String(prefix)})}})})})()</script>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_count_up_and_a_page_seen_before_is_known() {
        let mut meta = Meta::new("budget-1", "Budget", 10);
        assert_eq!(meta.add_version("aaa", 11), 1);
        assert_eq!(meta.add_version("bbb", 12), 2);
        assert!(meta.has("aaa") && !meta.has("ccc"));
        assert_eq!(meta.updated, 12);
        let again = Meta::parse(&meta.to_json()).unwrap();
        assert_eq!(again, meta);
        assert!(Meta::parse(&meta.to_json().replace("\"format\": 1", "\"format\": 9")).is_err());
    }

    #[test]
    fn names_are_cleaned_and_compared_without_case() {
        assert_eq!(
            clean_name("  Budget \n tracker "),
            Some("Budget tracker".into())
        );
        assert_eq!(clean_name("   "), None);
        assert_eq!(
            clean_name(&"x".repeat(200)).unwrap().chars().count(),
            MAX_NAME
        );
        assert!(same_name("Budget Tracker", "budget tracker "));
    }

    #[test]
    fn ids_are_folder_names() {
        let id = new_id("Budget tracker!", 1_700_000_000_000);
        assert!(id.starts_with("budget-tracker-"), "{id}");
        assert!(valid_id(&id));
        assert!(!valid_id("../x") && !valid_id("a.b") && !valid_id(""));
    }

    #[test]
    fn the_name_is_not_part_of_the_page() {
        let a = json!({"html": "<p>1</p>", "artifact": "One"});
        let b = json!({"html": "<p>1</p>", "artifact": "Two"});
        let c = json!({"html": "<p>2</p>"});
        assert_eq!(spec_hash(&a), spec_hash(&b));
        assert_ne!(spec_hash(&a), spec_hash(&c));
    }

    #[test]
    fn storage_calls_are_read_and_checked() {
        let get = parse_storage("polymate/storage/get", &json!({"key": "k"}));
        assert_eq!(get, Some(Ok(StorageOp::Get { key: "k".into() })));
        assert_eq!(parse_storage("ui/message", &json!({})), None);
        assert!(matches!(
            parse_storage("polymate/storage/set", &json!({"key": "k", "value": 3})),
            Some(Err(_))
        ));
        assert!(matches!(
            parse_storage("polymate/storage/get", &json!({"key": ""})),
            Some(Err(_))
        ));
        assert_eq!(
            parse_storage("polymate/storage/list", &json!({})),
            Some(Ok(StorageOp::List {
                prefix: String::new()
            }))
        );
    }

    #[test]
    fn data_answers_like_claude_ai_storage_and_says_when_it_changed() {
        let mut data = Data::default();
        let set = StorageOp::Set {
            key: "todo:1".into(),
            value: "milk".into(),
        };
        assert_eq!(
            data.apply(&set).unwrap(),
            (json!({"key": "todo:1", "value": "milk"}), true)
        );
        assert!(!data.apply(&set).unwrap().1, "same value: nothing to save");
        assert_eq!(
            data.apply(&StorageOp::Get { key: "nope".into() })
                .unwrap()
                .0,
            Value::Null
        );
        assert_eq!(
            data.apply(&StorageOp::List {
                prefix: "todo:".into()
            })
            .unwrap()
            .0,
            json!({"keys": ["todo:1"], "prefix": "todo:"})
        );
        assert_eq!(
            data.apply(&StorageOp::Delete {
                key: "todo:1".into()
            })
            .unwrap(),
            (json!({"key": "todo:1", "deleted": true}), true)
        );
        let again = Data::parse(&data.to_json()).unwrap();
        assert_eq!(again, data);
    }

    #[test]
    fn data_is_capped() {
        let mut data = Data::default();
        let big = "x".repeat(MAX_VALUE);
        for n in 0..(MAX_DATA / MAX_VALUE) - 1 {
            data.apply(&StorageOp::Set {
                key: format!("k{n}"),
                value: big.clone(),
            })
            .unwrap();
        }
        let full = data.apply(&StorageOp::Set {
            key: "last".into(),
            value: big,
        });
        assert!(full.is_err());
    }
}
