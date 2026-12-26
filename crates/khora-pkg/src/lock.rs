//! `khora.lock`: what the last resolution decided.
//!
//! Committed, read on every build, and rewritten only when the manifest asks
//! for something it does not already answer. The point is that two people, and
//! a CI machine, and this machine six months from now, all compile the same
//! bytes.
//!
//! # What is pinned, and what is not
//!
//! A git dependency is pinned twice over: to a full commit id, and to the
//! SHA-256 of the tree that commit produced. The second is not redundant. A
//! commit id says what a server *said* it was serving; the content hash says
//! what arrived. If a rewritten history, a compromised mirror or a broken
//! transfer ever makes those disagree, the build stops and says so instead of
//! compiling something nobody wrote.
//!
//! A `path` dependency is recorded but not hashed. It is a directory somebody
//! is editing, and pinning its contents would mean a lockfile change on every
//! save — which trains people to stop reading lockfile diffs, and a lockfile
//! nobody reads is not a security property.
//!
//! # Format
//!
//! TOML, one `[[package]]` per resolved package, sorted by name so that a diff
//! shows what changed rather than how the resolver happened to walk.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use khora_manifest::address;
use serde::{Deserialize, Serialize};

use crate::hash::ContentHash;
use crate::source::Source;

/// The name of the file, everywhere.
pub const LOCKFILE: &str = "khora.lock";

/// How a path dependency is written down, relative to the lockfile.
///
/// **Not the path the resolution happened to build.** A workspace's lock lives
/// at the root, and a `path` dependency reached through a member arrives as
/// `examples/ledger_service/../../packages/postgres` -- which is correct, and
/// is also a sentence nobody should have to read in a committed file. Worse,
/// it depends on which member asked and on the working directory the command
/// ran in, and a lockfile whose text depends on where you stood is one that
/// rewrites itself on alternate builds.
///
/// Canonicalized first, so `..` is gone and the answer is the same from
/// anywhere. A path that cannot be canonicalized -- a dependency pointing at a
/// directory that is not there -- keeps its literal spelling, because the
/// resolution is about to fail anyway and the spelling is the clue.
///
/// **A dependency outside the lockfile's directory is reached with `..`**,
/// never written absolute. An absolute path names the machine and the
/// checkout the lock was last resolved in, so every build in any other
/// checkout rewrote a committed lockfile: the TechEmpower app's lock named
/// one developer's clone, and a build in a worktree swapped in its own. Only
/// a path with no directory in common with the lockfile's (another drive on
/// Windows) is written absolute, since no relative spelling reaches it.
fn relative_to(lock_dir: &Path, path: &Path) -> String {
    let written = match (lock_dir.canonicalize(), path.canonicalize()) {
        (Ok(base), Ok(full)) => climbing(&base, &full),
        _ => path.to_path_buf(),
    };
    written.display().to_string().replace('\\', "/")
}

/// `full` spelled from `base`, both canonical: up out of `base` with `..`
/// as far as the two share, then down. `full` itself when they share
/// nothing, not even a root.
fn climbing(base: &Path, full: &Path) -> std::path::PathBuf {
    let base_parts: Vec<_> = base.components().collect();
    let full_parts: Vec<_> = full.components().collect();
    let shared = base_parts.iter().zip(&full_parts).take_while(|(a, b)| a == b).count();
    if shared == 0 {
        return full.to_path_buf();
    }
    let mut out = std::path::PathBuf::new();
    for _ in shared..base_parts.len() {
        out.push("..");
    }
    for part in &full_parts[shared..] {
        out.push(part);
    }
    out
}

/// A parsed `khora.lock`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lockfile {
    /// Bumped only for a change that an older toolchain cannot read.
    ///
    /// A reader that does not know a version refuses the file rather than
    /// guessing, because guessing here means building the wrong source.
    pub version: u32,
    /// Every package the build resolved to, sorted by name so two runs over
    /// unchanged input produce identical bytes.
    #[serde(default, rename = "package")]
    pub packages: Vec<LockedPackage>,
}

/// The version this toolchain writes.
///
/// **2: `version` and `reach` on an entry.** Both are read by a toolchain
/// that knows format 1 and dropped on its next write -- the floors a
/// re-resolution keeps, and the reach a build holds a dependency to -- so a
/// lockfile that has them says 2, and that toolchain refuses it rather than
/// losing them. Format 1 still reads, and is written as 2, with nothing it
/// held dropped, when a dependency changes or when a command that builds or
/// checks with it succeeds.
pub const FORMAT_VERSION: u32 = 2;

/// One resolved package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedPackage {
    /// The name its own manifest declares, not the one that asked for it.
    pub name: String,
    /// The version a `version = "..."` requirement selected, read from the
    /// tag it was resolved through. Absent for a `rev` or `path` dependency.
    ///
    /// **What this prevents: a re-resolution quietly moving a package down.**
    /// Recorded versions are floors when the graph changes and selection
    /// runs again, and the reason a lockfile that still satisfies every
    /// requirement is used as it is, with no network at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// `git`, or `path`.
    pub source: String,
    /// The repository URL, for a git package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The `rev` the manifest asked for, as written: a tag, a branch or a
    /// commit id. For a git package.
    ///
    /// **What this prevents: an edited `rev` building the old commit.** The
    /// pin below answers one request, and without the request written beside
    /// it a lockfile cannot tell `rev = "v0.2.0"` from the `"v0.1.0"` it was
    /// made for, so the old commit kept being built. Absent in a lockfile
    /// written before it was recorded; the resolver then asks what the `rev`
    /// names and keeps the pin only if it is that commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// The full commit id — never a tag or a branch, which can move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// The directory, for a path package, relative to the manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// SHA-256 of the package's visible files. Absent for a path package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    /// What this package itself depends on, by name. Sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    /// What this package's code can reach beyond plain computation, as the
    /// root approved it: one line per item, sorted. See [`crate::reach`].
    ///
    /// **`None` is "not recorded yet", and is not the empty list.** A
    /// lockfile written before reach was recorded has none, and the next
    /// build records it with a note rather than refusing; `Some(vec![])` is a
    /// package approved to reach nothing, which a build refuses to let grow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<Vec<String>>,
}

impl LockedPackage {
    /// Why this entry cannot be used as written, if it cannot.
    ///
    /// **A lockfile is a source of its own, not an echo of the manifests.**
    /// `revision` goes to `git fetch` as it stands, and `khora update` of a
    /// dependency's dependency takes `url` from here with no manifest beside
    /// it. `checksum` names a directory in the store. A lockfile that came
    /// with a repository somebody cloned is as much a stranger's as a
    /// dependency's manifest is.
    fn problem(&self) -> Option<String> {
        // `path` is a repository's subdirectory only beside a `url`. A path
        // package's is a directory anywhere, and is written and never read.
        let subdir = self.url.as_ref().and(self.path.as_ref());
        let checks: [(&str, Option<&String>, address::Problem); 5] = [
            ("url", self.url.as_ref(), address::git_problem),
            ("rev", self.rev.as_ref(), address::rev_problem),
            ("revision", self.revision.as_ref(), address::rev_problem),
            ("path", subdir, address::subdir_problem),
            ("checksum", self.checksum.as_ref(), |sum| {
                (!ContentHash::is_one(sum)).then(|| "is not a checksum Khora writes: 64 lowercase hex digits".to_string())
            }),
        ];
        checks.into_iter().find_map(|(key, value, problem)| {
            let value = value?;
            problem(value).map(|why| format!("`{key} = \"{}\"` {why}", address::escaped(value)))
        })
    }
}

impl Lockfile {
    /// Reads a lockfile, refusing one written by a newer toolchain, or one
    /// naming a source no fetch should be handed.
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let parsed: Lockfile =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;

        if parsed.version > FORMAT_VERSION {
            bail!(
                "{} is version {}, and this toolchain understands up to {}. Upgrade Khora \
                 rather than deleting the lockfile — it was written by something that knew \
                 more than this does",
                path.display(),
                parsed.version,
                FORMAT_VERSION
            );
        }
        for package in &parsed.packages {
            if let Some(why) = package.problem() {
                bail!("{}: `{}`'s {why}", path.display(), address::escaped(&package.name));
            }
        }
        Ok(parsed)
    }

    /// Writes it, header comment and all.
    pub fn write(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self)
            .context("serializing the lockfile")?;
        khora_manifest::saving::save(path, format!("{HEADER}{text}"))
            .with_context(|| format!("writing {}", path.display()))
    }

    /// The entry for `name`, if it has one.
    pub fn get(&self, name: &str) -> Option<&LockedPackage> {
        self.packages.iter().find(|p| p.name == name)
    }

    /// The pinned checksum for a source, if this lockfile pins one.
    ///
    /// Returns `None` both when the package is absent and when it is a path
    /// dependency, which is right: neither is a mismatch, both mean "no opinion".
    /// **And when the commit differs from the pinned one**: a checksum is the
    /// hash of one commit's tree, and held against another commit's it would
    /// call an ordinary new revision a tampered one.
    pub fn pinned(&self, name: &str, source: &Source) -> Option<ContentHash> {
        let entry = self.get(name)?;
        match source {
            Source::Git { url, rev, .. }
                if entry.url.as_deref() == Some(url.as_str())
                    && entry.revision.as_deref() == Some(rev.as_str()) =>
            {
                entry.checksum.as_deref().map(ContentHash::from_hex)
            }
            _ => None,
        }
    }

    /// The revision a git dependency was locked to, if the URL still matches.
    pub fn pinned_revision(&self, name: &str, url: &str) -> Option<&str> {
        let entry = self.get(name)?;
        (entry.url.as_deref() == Some(url)).then_some(entry.revision.as_deref())?
    }

    /// The `rev` the pin for `name` answered, if the lockfile recorded one.
    pub fn requested(&self, name: &str) -> Option<&str> {
        self.get(name)?.rev.as_deref()
    }

    /// Sorts, so that a diff shows a change rather than a walk order.
    pub fn normalize(&mut self) {
        self.version = FORMAT_VERSION;
        for package in &mut self.packages {
            package.dependencies.sort();
            package.dependencies.dedup();
        }
        self.packages.sort_by(|a, b| a.name.cmp(&b.name));
    }
}

const HEADER: &str = "\
# Written by Khora. Commit this file.
#
# It records the exact source every dependency resolved to, so that this
# project builds the same way on another machine and in six months. Editing it
# by hand is not useful: the next resolution rewrites what it disagrees with,
# and a checksum you change yourself only makes the build refuse to start.

";

/// Builds a lockfile entry.
///
/// `requested` is the `rev` the manifest wrote, for a git package; `source`
/// carries the commit it was resolved to.
pub fn entry(
    name: &str,
    source: &Source,
    requested: Option<&str>,
    checksum: Option<&ContentHash>,
    dependencies: BTreeMap<String, ()>,
    lock_dir: &Path,
) -> LockedPackage {
    match source {
        Source::Git { url, rev, subdir } => LockedPackage {
            version: None,
            name: name.to_string(),
            source: "git".into(),
            url: Some(url.clone()),
            rev: requested.map(str::to_string),
            revision: Some(rev.clone()),
            // Reusing `path` for the subdirectory rather than adding a field:
            // for a git package it has no other meaning, and the pair
            // (`source`, `path`) already reads as "where, and where inside".
            path: subdir.clone(),
            checksum: checksum.map(|c| c.to_string()),
            dependencies: dependencies.into_keys().collect(),
            reach: None,
        },
        Source::Path(p) => LockedPackage {
            version: None,
            name: name.to_string(),
            source: "path".into(),
            url: None,
            rev: None,
            revision: None,
            path: Some(relative_to(lock_dir, p)),
            checksum: None,
            dependencies: dependencies.into_keys().collect(),
            reach: None,
        },
    }
}
