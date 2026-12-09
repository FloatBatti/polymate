//! Releases and versions: the GitHub release answers, version comparison
//! (stable `X.Y.Z` and prerelease `X.Y.Z-beta.N`), the archive name per platform, `SHA256SUMS` parsing and the
//! check's outcome. Pure: no network, files or clock.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use super::{BINARY, Problem, Words};
use gentle_core::version::{is_newer, stable_parts};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    /// `X.Y.Z` or `X.Y.Z-beta.N`, without the tag's `v`.
    pub version: String,
    pub notes_url: String,
    pub assets: Vec<Asset>,
}

impl Release {
    pub(super) fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

/// `X.Y.Z` or `X.Y.Z-<pre>`: the stable parts and the prerelease's
/// dot-separated identifiers (ASCII letters, digits and `-`).
fn parts(version: &str) -> Option<([&str; 3], Option<Vec<&str>>)> {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let core = stable_parts(core)?;
    let pre = match pre {
        None => None,
        Some(pre) => {
            let ids: Vec<&str> = pre.split('.').collect();
            // Semantic versioning: no empty identifier, and no leading zero
            // in a numeric one (`beta.02`), which would sort out of order.
            let valid = |id: &&str| {
                let numeric = id.bytes().all(|b| b.is_ascii_digit());
                !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !(numeric && id.len() > 1 && id.starts_with('0'))
            };
            if !ids.iter().all(valid) {
                return None;
            }
            Some(ids)
        }
    };
    Some((core, pre))
}

/// A `-dev` prerelease is a local build, not a published one.
fn is_dev_tag(pre: &[&str]) -> bool {
    pre.first() == Some(&"dev")
}

/// Development builds (`0.0.0`, `X.Y.Z-dev`, or no version at all): no
/// automatic checks, and any published stable release counts as newer.
pub fn is_dev(version: &str) -> bool {
    version == "0.0.0"
        || match parts(version) {
            None => true,
            Some((_, Some(pre))) => is_dev_tag(&pre),
            Some((_, None)) => false,
        }
}

/// A published prerelease (`X.Y.Z-beta.N`, `-rc.N`): it follows the
/// prereleases too, not only the stable releases.
pub fn is_prerelease(version: &str) -> bool {
    matches!(parts(version), Some((_, Some(pre))) if !is_dev_tag(&pre))
}

/// Semantic-version precedence: `1.0.0-beta.2 < 1.0.0-beta.10 < 1.0.0-rc.1 < 1.0.0`.
fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (a_core, a_pre) = parts(a)?;
    let (b_core, b_pre) = parts(b)?;
    if a_core != b_core {
        return Some(if is_newer(a_core, b_core) {
            Ordering::Greater
        } else {
            Ordering::Less
        });
    }
    Some(match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            fn numeric(id: &str) -> Option<&str> {
                id.bytes().all(|b| b.is_ascii_digit()).then_some(id)
            }
            for (x, y) in a.iter().zip(&b) {
                let order = match (numeric(x), numeric(y)) {
                    (Some(x), Some(y)) => (x.len(), x).cmp(&(y.len(), y)),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return Some(order);
                }
            }
            a.len().cmp(&b.len())
        }
    })
}

/// Whether `latest` should replace `current`. A stable or development build
/// takes only stable releases; a prerelease build takes any newer release.
pub(super) fn is_update(current: &str, latest: &str) -> bool {
    let Some((_, latest_pre)) = parts(latest) else {
        return false;
    };
    if latest_pre.is_some() && !is_prerelease(current) {
        return false;
    }
    if is_dev(current) {
        return true;
    }
    compare(latest, current) == Some(Ordering::Greater)
}

/// The release archive for `(os, arch)` as `std::env::consts` names them.
pub(super) fn asset_name(version: &str, os: &str, arch: &str) -> Option<String> {
    let suffix = match (os, arch) {
        ("macos", "aarch64" | "x86_64") => format!("macos-{arch}.zip"),
        ("windows", "x86_64") => "windows-x86_64.zip".to_string(),
        ("linux", "x86_64") => "linux-x86_64.tar.gz".to_string(),
        _ => return None,
    };
    Some(format!("{BINARY}-{version}-{suffix}"))
}

pub(super) fn platform_asset(release: &Release) -> Option<&Asset> {
    let name = asset_name(
        &release.version,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    release.asset(&name)
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

impl ApiRelease {
    /// A published release with a `vX.Y.Z` tag, or a `vX.Y.Z-<pre>` one when
    /// `prereleases` are wanted; never a draft or a `-dev` tag.
    fn into_release(self, prereleases: bool) -> Option<Release> {
        let version = self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name);
        let (_, pre) = parts(version)?;
        let pre_release = self.prerelease || pre.is_some();
        if self.draft || (pre_release && !prereleases) || pre.is_some_and(|p| is_dev_tag(&p)) {
            return None;
        }
        Some(Release {
            version: version.to_string(),
            notes_url: self.html_url,
            assets: self
                .assets
                .into_iter()
                .map(|a| Asset {
                    name: a.name,
                    url: a.browser_download_url,
                    size: a.size,
                })
                .collect(),
        })
    }
}

/// A GitHub `releases/latest` answer; only published stable `vX.Y.Z` tags count.
pub(super) fn parse_release(json: &str) -> Option<Release> {
    serde_json::from_str::<ApiRelease>(json)
        .ok()?
        .into_release(false)
}

/// The newest published release, prereleases included, in a GitHub
/// `releases` list (which is ordered by date, not by version).
pub(super) fn parse_newest(json: &str) -> Option<Release> {
    serde_json::from_str::<Vec<ApiRelease>>(json)
        .ok()?
        .into_iter()
        .filter_map(|api| api.into_release(true))
        .max_by(|a, b| compare(&a.version, &b.version).unwrap_or(Ordering::Equal))
}

/// `SHA256SUMS` lines: `<64 hex>  <name>` (a `*` binary marker is accepted).
pub(super) fn parse_sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (hash, name) = line.trim().split_once(char::is_whitespace)?;
            let name = name.trim_start();
            let name = name.strip_prefix('*').unwrap_or(name).trim_end();
            (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !name.is_empty())
                .then(|| (hash.to_ascii_lowercase(), name.to_string()))
        })
        .collect()
}

pub fn expected_digest(sums: &str, name: &str) -> Option<String> {
    parse_sums(sums)
        .into_iter()
        .find_map(|(hash, file)| (file == name).then_some(hash))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Refuse anything but an exact match with the published digest.
pub(super) fn verify_digest(
    name: &str,
    actual: &str,
    sums: &str,
    words: &Words,
) -> Result<(), Problem> {
    let expected = expected_digest(sums, name).ok_or_else(|| {
        Problem::new(format!(
            "{} {name}; refusing to install an unverified download.",
            words.sums_no_entry
        ))
    })?;
    if actual.eq_ignore_ascii_case(&expected) {
        Ok(())
    } else {
        Err(Problem::new(format!(
            "{name} {} {actual}, {} {expected}{}",
            words.verification_failed, words.expected, words.nothing_installed
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Outcome {
    UpToDate,
    Available(Release),
    /// Newer, but the user chose to skip it (automatic checks only).
    Skipped(String),
}

/// A manual check shows a skipped version again; the startup check does not.
pub(super) fn decide(
    current: &str,
    release: Release,
    skipped: Option<&str>,
    manual: bool,
) -> Outcome {
    if !is_update(current, &release.version) {
        Outcome::UpToDate
    } else if !manual && skipped == Some(release.version.as_str()) {
        Outcome::Skipped(release.version)
    } else {
        Outcome::Available(release)
    }
}

#[cfg(test)]
mod tests {
    use super::super::SUMS;
    use super::super::test_support::release;
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_update("0.1.0", "0.2.0"));
        assert!(is_update("0.9.0", "0.10.0"));
        assert!(is_update("1.2.3", "1.2.10"));
        assert!(!is_update("0.2.0", "0.2.0"));
        assert!(!is_update("0.3.0", "0.2.9"));
        assert!(!is_update("0.1.0", "0.2.0-beta.1"));
        // Development builds take any stable release.
        assert!(is_update("0.0.0", "0.1.0"));
        assert!(is_update("0.2.0-dev", "0.1.0"));
        assert!(!is_update("0.2.0-dev", "0.3.0-beta.1"));
        assert!(is_dev("0.0.0") && is_dev("0.2.0-dev") && !is_dev("0.1.0"));
    }

    #[test]
    fn a_beta_build_takes_newer_betas_and_the_stable_release() {
        assert!(!is_dev("0.3.0-beta.2") && is_prerelease("0.3.0-beta.2"));
        assert!(!is_prerelease("0.3.0") && !is_prerelease("0.3.0-dev"));
        assert!(is_update("0.3.0-beta.2", "0.3.0-beta.3"));
        assert!(is_update("0.3.0-beta.2", "0.3.0-beta.10"));
        assert!(is_update("0.3.0-beta.2", "0.3.0-rc.1"));
        assert!(is_update("0.3.0-beta.2", "0.3.0"));
        assert!(is_update("0.3.0-beta.2", "0.4.0-beta.1"));
        assert!(!is_update("0.3.0-beta.2", "0.3.0-beta.2"));
        assert!(!is_update("0.3.0-beta.2", "0.3.0-beta.1"));
        assert!(!is_update("0.3.0-beta.2", "0.2.9"));
        assert!(!is_update("0.3.0-beta.2", "0.3.0-beta..2"));
        assert!(!is_update("0.3.0-beta.2", "0.3.0-beta.03"));
    }

    #[test]
    fn picks_the_newest_release_of_a_list_with_prereleases() {
        let entry = |tag: &str, draft: bool| {
            format!(
                r#"{{"tag_name": "{tag}", "html_url": "https://github.com/x/y/releases/tag/{tag}", "draft": {draft}, "prerelease": true, "assets": []}}"#
            )
        };
        let list = format!(
            "[{}, {}, {}, {}, {}]",
            entry("v0.3.0-beta.2", false),
            entry("v0.3.0-beta.10", false),
            entry("v0.4.0-beta.1", true),
            entry("v0.5.0-dev", false),
            entry("v0.3.0-beta.9", false),
        );
        assert_eq!(parse_newest(&list).unwrap().version, "0.3.0-beta.10");
        // The stable release beats its own prereleases, in any list order.
        let stable =
            entry("v0.3.0", false).replace("\"prerelease\": true", "\"prerelease\": false");
        let mixed = format!(
            "[{}, {stable}, {}]",
            entry("v0.3.0-rc.1", false),
            entry("v0.2.9", false)
        );
        assert_eq!(parse_newest(&mixed).unwrap().version, "0.3.0");
        assert_eq!(parse_newest("[]"), None);
        assert_eq!(parse_newest("not json"), None);
    }

    #[test]
    fn decides_with_skips() {
        let r = release("0.2.0");
        assert_eq!(decide("0.2.0", r.clone(), None, true), Outcome::UpToDate);
        assert_eq!(
            decide("0.1.0", r.clone(), Some("0.2.0"), false),
            Outcome::Skipped("0.2.0".into())
        );
        // A manual check shows the skipped version again.
        assert_eq!(
            decide("0.1.0", r.clone(), Some("0.2.0"), true),
            Outcome::Available(r.clone())
        );
        assert_eq!(
            decide("0.1.0", r.clone(), Some("0.1.5"), false),
            Outcome::Available(r)
        );
    }

    #[test]
    fn names_assets_per_platform() {
        let name = |os, arch| asset_name("1.2.3", os, arch);
        assert_eq!(
            name("macos", "aarch64").as_deref(),
            Some("polymate-1.2.3-macos-aarch64.zip")
        );
        assert_eq!(
            name("macos", "x86_64").as_deref(),
            Some("polymate-1.2.3-macos-x86_64.zip")
        );
        assert_eq!(
            name("windows", "x86_64").as_deref(),
            Some("polymate-1.2.3-windows-x86_64.zip")
        );
        assert_eq!(
            name("linux", "x86_64").as_deref(),
            Some("polymate-1.2.3-linux-x86_64.tar.gz")
        );
        assert_eq!(name("linux", "aarch64"), None);
        assert_eq!(name("windows", "aarch64"), None);
        assert_eq!(name("freebsd", "x86_64"), None);
    }

    #[test]
    fn parses_github_release() {
        let json = r#"{
            "tag_name": "v0.2.0", "html_url": "https://github.com/x/y/releases/tag/v0.2.0",
            "draft": false, "prerelease": false,
            "assets": [{"name": "SHA256SUMS", "browser_download_url": "https://d/SHA256SUMS", "size": 300}]
        }"#;
        let parsed = parse_release(json).unwrap();
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.asset(SUMS).unwrap().url, "https://d/SHA256SUMS");
        assert!(parse_release(&json.replace("v0.2.0\"", "v0.2.0-rc.1\"")).is_none());
        assert!(
            parse_release(&json.replace("\"prerelease\": false", "\"prerelease\": true")).is_none()
        );
    }

    #[test]
    fn parses_sums() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let text = format!(
            "{a}  polymate-0.2.0-macos-aarch64.zip\n{b} *polymate-0.2.0-windows-x86_64.zip\n\nnot a line\nabc  short.zip\n"
        );
        let sums = parse_sums(&text);
        assert_eq!(sums.len(), 2);
        assert_eq!(
            expected_digest(&text, "polymate-0.2.0-windows-x86_64.zip"),
            Some("b".repeat(64))
        );
        assert_eq!(expected_digest(&text, "short.zip"), None);
        assert_eq!(expected_digest(&text, "missing.zip"), None);
    }

    #[test]
    fn verifies_checksums() {
        use sha2::{Digest as _, Sha256};
        let digest = hex(&Sha256::digest(b"abc"));
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let sums = format!("{}  app.zip\n", digest.to_uppercase());
        let words = Words::english();
        assert!(verify_digest("app.zip", &digest, &sums, &words).is_ok());
        let wrong = hex(&Sha256::digest(b"abd"));
        assert!(verify_digest("app.zip", &wrong, &sums, &words).is_err());
        assert!(verify_digest("other.zip", &digest, &sums, &words).is_err());
    }
}
