//! Gentle Shell versions: strict stable `X.Y.Z` parsing, numeric comparison
//! and the "newer release" offer the launcher's startup check makes; and
//! Polymate's own, which have prereleases (`X.Y.Z-beta.N`) too.

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOffer {
    pub current: String,
    pub latest: String,
    pub notes_url: String,
}

/// `X.Y.Z` with no leading zeros, prefixes or prerelease tags.
pub fn stable_parts(version: &str) -> Option<[&str; 3]> {
    let mut parts = version.split('.');
    let out = [parts.next()?, parts.next()?, parts.next()?];
    let valid = |p: &&str| {
        !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (*p == "0" || !p.starts_with('0'))
    };
    (parts.next().is_none() && out.iter().all(valid)).then_some(out)
}

/// Decimal comparison by length then digits, so huge parts never round.
pub fn is_newer(latest: [&str; 3], current: [&str; 3]) -> bool {
    for (l, c) in latest.iter().zip(current) {
        if *l != c {
            return (l.len(), *l) > (c.len(), c);
        }
    }
    false
}

/// `X.Y.Z` or `X.Y.Z-<pre>`: the stable parts and the prerelease's
/// dot-separated identifiers (ASCII letters, digits and `-`).
pub fn parts(version: &str) -> Option<([&str; 3], Option<Vec<&str>>)> {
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

/// Semantic-version precedence: `1.0.0-beta.2 < 1.0.0-beta.10 < 1.0.0-rc.1 < 1.0.0`;
/// `None` when either can't be read.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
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

pub fn offer_for(current: &str, latest: &str, skipped: Option<&str>) -> Option<UpdateOffer> {
    let current_parts = stable_parts(current)?;
    if Some(latest) == skipped {
        return None;
    }
    is_newer(stable_parts(latest)?, current_parts).then(|| UpdateOffer {
        current: current.to_string(),
        latest: latest.to_string(),
        notes_url: format!(
            "https://github.com/Gentleman-Programming/gentle-shell/releases/tag/v{latest}"
        ),
    })
}

/// Whether a cached `latest`, checked `age_ms` ago, can stand in for asking
/// the registry again. It must be younger than `ttl_ms`; and when it offers
/// nothing it only holds for `recheck_ms`, so a release published after
/// the check shows up soon instead of a day later.
pub fn cached_answer_holds(
    current: &str,
    latest: &str,
    skipped: Option<&str>,
    age_ms: u64,
    ttl_ms: u64,
    recheck_ms: u64,
) -> bool {
    age_ms < ttl_ms && (age_ms < recheck_ms || offer_for(current, latest, skipped).is_some())
}

/// `gentle-shell 4.6.0` (from `--version`) → `4.6.0`.
pub fn current_from_versions(versions: &[String]) -> Option<&str> {
    versions
        .iter()
        .find_map(|line| line.strip_prefix("gentle-shell "))
        .map(str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_newer_stable_unskipped_releases() {
        assert_eq!(offer_for("4.6.0", "4.7.0", None).unwrap().latest, "4.7.0");
        assert!(offer_for("4.6.0", "4.6.0", None).is_none());
        assert!(offer_for("4.6.0", "4.5.9", None).is_none());
        assert!(
            offer_for("4.6.0", "4.10.0", None).is_some(),
            "numeric, not lexical"
        );
        assert!(
            offer_for("4.6.0", "4.7.0", Some("4.7.0")).is_none(),
            "skipped"
        );
        assert!(
            offer_for("4.6.0", "4.8.0", Some("4.7.0")).is_some(),
            "skip is per version"
        );
        assert!(
            offer_for("4.6.0", "4.7.0-beta.1", None).is_none(),
            "prerelease"
        );
        assert!(offer_for("4.6.0", "04.7.0", None).is_none(), "leading zero");
        assert!(offer_for("dev", "4.7.0", None).is_none(), "unknown current");
        assert_eq!(
            offer_for("4.6.0", "4.7.0", None).unwrap().notes_url,
            "https://github.com/Gentleman-Programming/gentle-shell/releases/tag/v4.7.0"
        );
    }

    #[test]
    fn prereleases_sort_before_their_release_and_by_number() {
        let order = [
            "0.2.9",
            "0.3.0-beta.2",
            "0.3.0-beta.10",
            "0.3.0-rc.1",
            "0.3.0",
            "0.10.0-beta.1",
        ];
        for pair in order.windows(2) {
            assert_eq!(compare(pair[0], pair[1]), Some(Ordering::Less), "{pair:?}");
            assert_eq!(compare(pair[1], pair[0]), Some(Ordering::Greater));
        }
        assert_eq!(
            compare("0.3.0-beta.2", "0.3.0-beta.2"),
            Some(Ordering::Equal)
        );
        assert_eq!(compare("dev", "0.3.0"), None);
        assert_eq!(compare("0.3.0", "0.3.0-beta.03"), None);
    }

    #[test]
    fn reads_the_version_line() {
        let lines = ["gentle-shell 4.6.0".to_string(), "pi 1.5.0".to_string()];
        assert_eq!(current_from_versions(&lines), Some("4.6.0"));
    }

    #[test]
    fn a_cached_no_is_rechecked_sooner_than_a_cached_yes() {
        const HOUR: u64 = 60 * 60 * 1000;
        let holds = |latest, age| cached_answer_holds("4.7.0", latest, None, age, 24 * HOUR, HOUR);
        // "4.7.0 is the latest" from 2 hours ago: ask again (4.8.0 may be out).
        assert!(holds("4.7.0", HOUR / 2));
        assert!(!holds("4.7.0", 2 * HOUR));
        // "4.8.0 is out" stays good for the day.
        assert!(holds("4.8.0", 20 * HOUR));
        assert!(!holds("4.8.0", 24 * HOUR));
        // A skipped release offers nothing, so it's rechecked like a no.
        assert!(!cached_answer_holds(
            "4.7.0",
            "4.8.0",
            Some("4.8.0"),
            2 * HOUR,
            24 * HOUR,
            HOUR
        ));
    }
}
