//! Build-time Olo release identity stamped into release binaries (`OLO_RELEASE_TAG`,
//! `OLO_RELEASE_VERSION` and `OLO_RELEASE_REPO`).
//!
//! Dev builds leave them unset so a dev daemon never tries to download a release archive or
//! report release-mismatch pending updates.

/// GitHub release tag stamped at release build time (for example `"v2026.12.10.3"`).
pub const BUILD_RELEASE_TAG: Option<&str> = option_env!("OLO_RELEASE_TAG");

/// Release archive version stamped at release build time (for example `"2026.12.10-12345678"`).
pub const BUILD_RELEASE_VERSION: Option<&str> = option_env!("OLO_RELEASE_VERSION");

/// GitHub repository (`owner/name`) that publishes the release this binary was built for
/// (for example `"benmyles/olo"`). A fork's release is in the fork alone, so whatever asks
/// for a release by this binary's tag asks this repository for it.
pub const BUILD_RELEASE_REPO: Option<&str> = option_env!("OLO_RELEASE_REPO");

/// Non-empty release tag stamped into this binary, if it is a release build.
pub fn build_release_tag() -> Option<&'static str> {
    BUILD_RELEASE_TAG.map(str::trim).filter(|s| !s.is_empty())
}

/// Non-empty release version stamped into this binary, if it is a release build.
pub fn build_release_version() -> Option<&'static str> {
    BUILD_RELEASE_VERSION.map(str::trim).filter(|s| !s.is_empty())
}

/// Non-empty publishing repository stamped into this binary. None for a dev build, and for
/// a release built by a script that stamps no repository: whatever installs by its tag then
/// uses the installer's own choice of repository.
pub fn build_release_repo() -> Option<&'static str> {
    BUILD_RELEASE_REPO.map(str::trim).filter(|s| !s.is_empty())
}

/// The official repository, `olo_protocol::updates::OFFICIAL_REPO` (the daemon, built
/// static, links none of olo-protocol).
pub const OFFICIAL_RELEASE_REPO: &str = "benmyles/olo";

/// The app translates these recovery instructions when it reads a failed
/// host update in Activity. Older clients can still show the plain reason.
pub const SCREENS_MISSING: &str = "the helper ended without leaving Agent Screens in place (no bin/olo-screen)";
pub const SCREENS_NEWER: &str = "the host now has a newer release of Agent Screens";

/// Whether `installed_repo`, the repository an installed piece's record names, is
/// `target_repo`, the one that publishes the target release. GitHub ignores case in an owner
/// and a name, and so does this. A record that names no repository is official: Olo began
/// recording the repository on 2026-12-10, together with installing from forks. A target
/// that names none (a build without the stamp) is published by whichever repository
/// installed the piece.
pub fn same_publisher(installed_repo: Option<&str>, target_repo: Option<&str>) -> bool {
    let Some(target) = target_repo.map(str::trim).filter(|s| !s.is_empty()) else { return true };
    installed_repo.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(OFFICIAL_RELEASE_REPO).eq_ignore_ascii_case(target)
}

/// [`release_matches`] for a target whose repository is known as well. Two repositories can
/// each publish a release under the same tag, so a target with a repository matches only
/// that repository's release, and only the same version where both versions are known.
pub fn release_matches_from(
    installed_tag: Option<&str>,
    installed_version: Option<&str>,
    installed_repo: Option<&str>,
    target_tag: Option<&str>,
    target_version: Option<&str>,
    target_repo: Option<&str>,
) -> bool {
    if !release_matches(installed_tag, installed_version, target_tag, target_version) {
        return false;
    }
    if target_repo.map(str::trim).is_none_or(str::is_empty) {
        return true;
    }
    fn known(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|s| !s.is_empty())
    }
    same_publisher(installed_repo, target_repo)
        && match (known(installed_version), known(target_version)) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

/// Whether this binary was built as a tagged Olo release.
pub fn is_release_build() -> bool {
    build_release_tag().is_some() || build_release_version().is_some()
}

/// Exact release selector to pass to `--tag` (`v2026.12.10.3` preferred over `2026.12.10-12345678`).
pub fn release_spec<'a>(tag: Option<&'a str>, version: Option<&'a str>) -> Option<&'a str> {
    tag.map(str::trim).filter(|s| !s.is_empty()).or_else(|| version.map(str::trim).filter(|s| !s.is_empty()))
}

/// Human-readable release name people see (`v2026.12.10.3`), never a raw commit hash.
pub fn format_release_name(tag: Option<&str>, version: Option<&str>) -> Option<String> {
    if let Some(t) = tag.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(t.to_owned());
    }
    let v = version.map(str::trim).filter(|s| !s.is_empty())?;
    let base = match v.rsplit_once('-') {
        Some((head, tail)) if !head.is_empty() && tail.len() >= 6 && tail.bytes().all(|b| b.is_ascii_hexdigit()) => head,
        _ => v,
    };
    if base.starts_with('v') {
        Some(base.to_owned())
    } else if base.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        Some(format!("v{base}"))
    } else {
        Some(base.to_owned())
    }
}

/// Whether an installed piece (`installed_tag`, `installed_version`) matches a target release
/// (`target_tag`, `target_version`). Compares exact tags when both have tags, exact versions
/// when both have versions, and avoids false matches between two releases made on the same day.
pub fn release_matches(installed_tag: Option<&str>, installed_version: Option<&str>, target_tag: Option<&str>, target_version: Option<&str>) -> bool {
    let it = installed_tag.map(str::trim).filter(|s| !s.is_empty());
    let iv = installed_version.map(str::trim).filter(|s| !s.is_empty());
    let tt = target_tag.map(str::trim).filter(|s| !s.is_empty());
    let tv = target_version.map(str::trim).filter(|s| !s.is_empty());

    if let (Some(a), Some(b)) = (it, tt) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (iv, tv) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (it, tv)
        && a == b
    {
        return true;
    }
    if let (Some(a), Some(b)) = (iv, tt)
        && (a == b || format!("v{a}") == b)
    {
        return true;
    }
    false
}

/// Compare two Olo release tags such as `"v2026.12.10"` and `"v2026.12.10.3"` numerically by
/// dot-separated components so `"v2026.12.10.10" > "v2026.12.10.3" > "v2026.12.10"`.
pub fn compare_release_tags(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u64> {
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let s = s.split('-').next().unwrap_or(s);
        s.split('.').filter_map(|p| p.parse::<u64>().ok()).collect()
    };
    let (pa, pb) = (parse(a), parse(b));
    if !pa.is_empty() && !pb.is_empty() {
        let len = pa.len().max(pb.len());
        for i in 0..len {
            let va = *pa.get(i).unwrap_or(&0);
            let vb = *pb.get(i).unwrap_or(&0);
            match va.cmp(&vb) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            }
        }
        return std::cmp::Ordering::Equal;
    }
    a.cmp(b)
}

/// Compare two optional Olo release identities (`(installed_tag, installed_version)` against
/// `(target_tag, target_version)`). Returns `None` if either side has no release identity
/// (dev build), so callers fall back to build-hash rules.
pub fn release_ordering(
    installed_tag: Option<&str>,
    installed_version: Option<&str>,
    target_tag: Option<&str>,
    target_version: Option<&str>,
) -> Option<std::cmp::Ordering> {
    let installed = format_release_name(installed_tag, installed_version)?;
    let target = format_release_name(target_tag, target_version)?;
    Some(compare_release_tags(&installed, &target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_names_show_tags_and_never_hashes() {
        assert_eq!(format_release_name(Some("v2026.12.10.3"), Some("2026.12.10-12345678")).as_deref(), Some("v2026.12.10.3"));
        assert_eq!(format_release_name(None, Some("2026.12.07-9951366e")).as_deref(), Some("v2026.12.07"));
        assert_eq!(format_release_name(None, Some("2026.12.07")).as_deref(), Some("v2026.12.07"));
        assert_eq!(format_release_name(None, None), None);
    }

    #[test]
    fn release_matching_distinguishes_same_day_updates() {
        assert!(release_matches(Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"), Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb")));
        assert!(!release_matches(Some("v2026.12.10.2"), Some("2026.12.10-aaaaaaaa"), Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb")));
        assert!(!release_matches(None, Some("2026.12.07-9951366e"), Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb")));
        assert!(release_matches(None, Some("2026.12.10-bbbbbbbb"), Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb")));
    }

    #[test]
    fn a_release_from_another_repository_is_another_release() {
        let (tag, ver) = (Some("v2026.12.10.3"), Some("2026.12.10-bbbbbbbb"));
        // The same tag from the official repository, or from a record that names none.
        assert!(!release_matches_from(tag, Some("2026.12.10-aaaaaaaa"), Some("benmyles/olo"), tag, ver, Some("dana/olo")));
        assert!(!release_matches_from(tag, ver, Some("benmyles/olo"), tag, ver, Some("dana/olo")));
        assert!(!release_matches_from(tag, ver, None, tag, ver, Some("dana/olo")));
        assert!(release_matches_from(tag, ver, None, tag, ver, Some("benmyles/olo")));
        // GitHub ignores case in owner and name.
        assert!(release_matches_from(tag, ver, Some("Dana/OLO"), tag, ver, Some("dana/olo")));
        // The same repository and tag, built again: the version tells them apart.
        assert!(!release_matches_from(tag, Some("2026.12.10-aaaaaaaa"), Some("dana/olo"), tag, ver, Some("dana/olo")));
        // A target without a repository compares as before.
        assert!(release_matches_from(tag, Some("2026.12.10-aaaaaaaa"), Some("benmyles/olo"), tag, ver, None));
    }

    #[test]
    fn the_official_repository_is_olo_protocols() {
        assert_eq!(OFFICIAL_RELEASE_REPO, olo_protocol::updates::OFFICIAL_REPO);
    }

    #[test]
    fn release_tag_ordering_handles_multi_digit_updates() {
        use std::cmp::Ordering;
        assert_eq!(compare_release_tags("v2026.12.10.10", "v2026.12.10.3"), Ordering::Greater);
        assert_eq!(compare_release_tags("v2026.12.10.2", "v2026.12.10"), Ordering::Greater);
        assert_eq!(compare_release_tags("v2026.12.07", "v2026.12.10"), Ordering::Less);
        assert_eq!(compare_release_tags("v2026.12.10.3", "v2026.12.10.3"), Ordering::Equal);
        assert_eq!(compare_release_tags("2026.12.10", "v2026.12.10"), Ordering::Equal);
        assert_eq!(release_ordering(Some("v2026.12.11"), None, Some("v2026.12.10.3"), None), Some(Ordering::Greater));
        assert_eq!(release_ordering(Some("v2026.12.10.3"), None, None, None), None);
    }
}
