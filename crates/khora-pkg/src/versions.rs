//! Version tags in git repositories, and where their listings are kept.
//!
//! A version is a tag: `v1.2.3` for a package at the repository root, or
//! `<subdir>/v1.2.3` for a package in a subdirectory, so
//! `packages/postgres/v0.5.0` (Go's rule, which needs nothing but the
//! manifest entry to work out). Listed with one `git ls-remote` per
//! repository and package, never a clone. Selection is in
//! [`crate::resolve`]; what a requirement accepts is
//! [`khora_manifest::Requirement`].
//!
//! **Every listing is kept** under `$KHORA_HOME/tags`, and that copy is what
//! an offline resolution reads, and what a resolution falls back on (saying
//! so) when the server cannot be reached. A resolution whose lockfile already
//! satisfies every requirement lists nothing at all.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{bail, Result};
use khora_manifest::address::escaped_lines;
use khora_manifest::{Requirement, Version};
use sha2::{Digest, Sha256};

static OFFLINE: AtomicBool = AtomicBool::new(false);

/// Keeps every later resolution in this process off the network: tags from
/// the cached listings, commits from the store. `--offline` sets it.
pub fn set_offline(offline: bool) {
    OFFLINE.store(offline, Ordering::Relaxed);
}

/// Whether the network is off limits, by [`set_offline`] or by
/// `KHORA_OFFLINE` set to anything but `0`.
pub fn offline() -> bool {
    OFFLINE.load(Ordering::Relaxed) || std::env::var_os("KHORA_OFFLINE").is_some_and(|value| value != "0")
}

/// The tag prefix for a package at `subdir` in its repository: empty at the
/// root, `packages/postgres/` for `subdir = "packages/postgres"`.
pub fn tag_prefix(subdir: Option<&str>) -> String {
    match subdir.map(|s| s.trim_matches('/')).filter(|s| !s.is_empty() && *s != ".") {
        Some(inner) => format!("{inner}/"),
        None => String::new(),
    }
}

/// One version tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// The version the tag names.
    pub version: Version,
    /// The tag itself, `packages/postgres/v0.5.0`.
    pub name: String,
    /// The commit it points at, peeled through an annotated tag.
    pub commit: String,
}

/// The version tags of the package at `subdir` in `url`, lowest first.
///
/// `cache_dir` holds the last listing of each; offline, it is all there is.
pub fn tags(url: &str, subdir: Option<&str>, cache_dir: &Path) -> Result<Vec<Tag>> {
    let prefix = tag_prefix(subdir);
    let cache = cache_file(cache_dir, url, subdir);
    let named = || format!("{url}{}", subdir.map(|s| format!(" ({s})")).unwrap_or_default());

    let listing = if offline() {
        match std::fs::read_to_string(&cache) {
            Ok(text) => text,
            // Without the operating system's "No such file or directory",
            // which reads as something wrong with the project.
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => bail!(
                "listing the versions of {} offline: no listing is cached at {}. Resolve once \
                 with the network",
                named(),
                cache.display()
            ),
            Err(why) => bail!("listing the versions of {} offline: reading {}: {why}", named(), cache.display()),
        }
    } else {
        let pattern = format!("refs/tags/{prefix}v*");
        let output = crate::git::command()
            .args(["ls-remote", "--tags", "--", url, &pattern])
            .output()
            .map_err(|e| anyhow::anyhow!("could not run `git`: {e}. It has to be on the path"))?;
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            // A cache that cannot be written costs the next offline
            // resolution, not this one.
            if let Some(parent) = cache.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = khora_manifest::saving::save(&cache, &text);
            text
        } else {
            let stderr = escaped_lines(&String::from_utf8_lossy(&output.stderr));
            match std::fs::read_to_string(&cache) {
                Ok(text) => {
                    eprintln!(
                        "warning: could not list the versions of {} ({}); using the listing \
                         cached at {}",
                        named(),
                        stderr.trim(),
                        cache.display()
                    );
                    text
                }
                Err(_) => bail!("listing the versions of {}: `git ls-remote` failed:\n{}", named(), stderr.trim()),
            }
        }
    };
    Ok(parse_listing(&listing, &prefix))
}

/// The version tags of the last listing kept for the package at `subdir` in
/// `url`, lowest first. Asks nobody; empty where none was kept.
pub(crate) fn kept(url: &str, subdir: Option<&str>, cache_dir: &Path) -> Vec<Tag> {
    let listing = std::fs::read_to_string(cache_file(cache_dir, url, subdir)).unwrap_or_default();
    parse_listing(&listing, &tag_prefix(subdir))
}

/// Reads `git ls-remote` output into version tags, lowest first.
///
/// An annotated tag appears twice, once as the tag object and once peeled
/// (`^{}`) to its commit; the commit is what is checked out. A tag that is
/// not `<prefix>v<semver>` is ignored rather than refused: a repository has
/// other tags (`vscode-v0.3.3`, the toolchain's own `v0.4.0` beside a
/// package's `packages/postgres/v0.4.0`), and they are not this package's
/// business. **So is one with build metadata**, `v1.2.3+hotfix`: build
/// metadata is not part of a version's order, so two such tags would be one
/// version at two commits.
pub fn parse_listing(listing: &str, prefix: &str) -> Vec<Tag> {
    let mut found: std::collections::BTreeMap<String, (Option<String>, Option<String>)> = Default::default();
    for line in listing.lines() {
        let mut fields = line.split_whitespace();
        let (Some(id), Some(reference)) = (fields.next(), fields.next()) else { continue };
        let Some(tag) = reference.strip_prefix("refs/tags/") else { continue };
        let (tag, peeled) = match tag.strip_suffix("^{}") {
            Some(base) => (base, true),
            None => (tag, false),
        };
        let slot = found.entry(tag.to_string()).or_default();
        if peeled {
            slot.1 = Some(id.to_string());
        } else {
            slot.0 = Some(id.to_string());
        }
    }
    let mut tags: Vec<Tag> = found
        .into_iter()
        .filter_map(|(name, (direct, peeled))| {
            let rest = name.strip_prefix(prefix)?.strip_prefix('v')?;
            if rest.contains('/') {
                return None;
            }
            let version = Version::parse(rest).ok().filter(|v| v.build.is_none())?;
            Some(Tag { version, commit: peeled.or(direct)?, name })
        })
        .collect();
    tags.sort_by(|a, b| a.version.cmp(&b.version));
    tags
}

/// The lowest tag `requirement` accepts: what Minimal Version Selection
/// takes for one requirement on its own.
pub fn lowest_accepted<'t>(tags: &'t [Tag], requirement: &Requirement) -> Option<&'t Tag> {
    tags.iter().find(|tag| requirement.accepts(&tag.version))
}

fn cache_file(cache_dir: &Path, url: &str, subdir: Option<&str>) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update(b"\0");
    hasher.update(tag_prefix(subdir).as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    cache_dir.join(format!("{hex}.txt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(text: &str) -> Requirement {
        Requirement::parse(text).expect("a requirement")
    }

    const LISTING: &str = "\
aaaa\trefs/tags/v1.0.0
bbbb\trefs/tags/v1.1.0
cccc\trefs/tags/v1.2.0
dddd\trefs/tags/v1.3.0-rc.1
eeee\trefs/tags/v2.0.0
ffff\trefs/tags/v2.0.0^{}
1111\trefs/tags/vscode-v0.3.3
2222\trefs/tags/v1.x
3333\trefs/tags/packages/shapes/v0.2.0
4444\trefs/tags/v1.2.1+hotfix
";

    #[test]
    fn a_listing_keeps_only_this_packages_version_tags() {
        let tags = parse_listing(LISTING, "");
        let names: Vec<&str> = tags.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["v1.0.0", "v1.1.0", "v1.2.0", "v1.3.0-rc.1", "v2.0.0"]);
        assert_eq!(tags[4].commit, "ffff", "an annotated tag is peeled to its commit");

        let shapes = parse_listing(LISTING, "packages/shapes/");
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].version.to_string(), "0.2.0");
    }

    #[test]
    fn the_lowest_accepted_tag_is_chosen_not_the_newest() {
        let tags = parse_listing(LISTING, "");
        assert_eq!(lowest_accepted(&tags, &req("1")).unwrap().name, "v1.0.0");
        assert_eq!(lowest_accepted(&tags, &req("1.0.1")).unwrap().name, "v1.1.0");
        assert_eq!(lowest_accepted(&tags, &req("2")).unwrap().name, "v2.0.0");
        assert!(lowest_accepted(&tags, &req("1.2.1")).is_none(), "1.3.0-rc.1 is not offered");
        assert_eq!(lowest_accepted(&tags, &req("1.3.0-rc.1")).unwrap().name, "v1.3.0-rc.1");
        assert!(lowest_accepted(&tags, &req("3")).is_none());
        assert_eq!(lowest_accepted(&tags, &req(">=1.1, <2")).unwrap().name, "v1.1.0");
    }

    /// **For the address the checks upstream miss**: an option handed to git
    /// as a repository is one that does not exist, and creates no marker.
    #[test]
    fn an_address_that_is_an_option_is_not_one_to_git() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let marker = tmp.path().join("ran");
        tags(&format!("--upload-pack=touch {};", marker.display()), None, &tmp.path().join("tags"))
            .expect_err("no such repository");
        assert!(!marker.exists(), "ls-remote ran its repository");
    }

    #[test]
    fn tag_prefixes_come_from_the_subdirectory() {
        assert_eq!(tag_prefix(None), "");
        assert_eq!(tag_prefix(Some("packages/postgres")), "packages/postgres/");
        assert_eq!(tag_prefix(Some("/packages/postgres/")), "packages/postgres/");
        assert_eq!(tag_prefix(Some(".")), "");
    }
}
