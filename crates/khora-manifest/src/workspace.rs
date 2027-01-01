//! Finding a workspace, and the members it holds.
//!
//! A workspace is a `khora.toml` with a `[workspace]` table. Its members are
//! directories, each with a `khora.toml` of its own, and every command that
//! takes a package takes a workspace root instead by running over all of them.
//!
//! # Why the patterns are not globs
//!
//! `members = ["packages/*", "examples/*"]` is what a monorepo actually
//! writes, and a trailing `*` matching one level of directory covers it. `**`,
//! character classes and brace expansion are a syntax to document, a
//! dependency to carry, and a set of edge cases to get subtly wrong — for a
//! feature whose whole job is "which directories". A member that does not fit
//! is listed by name, which reads better than a clever pattern anyway.
//!
//! # What is not a member
//!
//! A directory with no `khora.toml`. Silently, and that is deliberate:
//! `examples/*` should not break because somebody left a `notes/` directory
//! there. `exclude` exists for the directory that *does* have a manifest and
//! should still be left out.

use std::path::{Path, PathBuf};

use crate::model::Workspace as WorkspaceTable;
use crate::{Manifest, ManifestError};

/// A workspace root and the members under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The directory holding the root `khora.toml`.
    pub root: PathBuf,
    /// Each member's directory, in the order the patterns named them.
    pub members: Vec<PathBuf>,
    /// The `members` entries with no wildcard that name no package, as
    /// written. See [`Workspace::complete`].
    pub missing: Vec<String>,
}

impl Workspace {
    /// An error if a member named outright is not there.
    ///
    /// **What this prevents: a misspelled member passing its tests.**
    /// `members = ["packages/reprot"]` matched nothing and said nothing, so
    /// `khora test` ran the members it did find and reported them clean. A
    /// pattern is different: `examples/*` over an empty directory is a
    /// workspace with no examples yet.
    ///
    /// [`read`] asks this for every caller. [`enclosing`] does not: it is a
    /// walk upwards from a directory that may belong to somebody else's
    /// repository, and refusing there would answer "no workspace", which is
    /// how a member grows a lockfile of its own.
    pub fn complete(&self) -> Result<(), ManifestError> {
        let Some(entry) = self.missing.first() else { return Ok(()) };
        let why = if entry.contains('*') {
            format!("`{entry}` matches nothing: the only wildcard is a `*` that ends the entry, as in `packages/*`")
        } else {
            format!(
                "`{entry}` is not a package: there is no `{}/khora.toml`. A member that is not found is one \
                 no command checks, so correct the entry or remove it",
                entry.trim_end_matches('/')
            )
        };
        Err(ManifestError::invalid_value("workspace.members", why).with_file(self.root.join("khora.toml")))
    }
}

/// Reads the workspace rooted at `manifest`, if that manifest is a root.
///
/// `Ok(None)` for an ordinary package manifest, which is not an error — most
/// manifests are not workspace roots and every caller has to cope with that
/// anyway. A root naming a member that is not there is one: see
/// [`Workspace::complete`].
pub fn read(manifest: &Path) -> Result<Option<Workspace>, ManifestError> {
    let found = layout(manifest)?;
    if let Some(workspace) = &found {
        workspace.complete()?;
    }
    Ok(found)
}

/// [`read`], with the members that are not there listed rather than refused.
fn layout(manifest: &Path) -> Result<Option<Workspace>, ManifestError> {
    let text = std::fs::read_to_string(manifest)
        .map_err(|why| ManifestError::io(&format!("reading {}", manifest.display()), &why))?;
    // **A member is not a root, and that is known before its fields are
    // filled in.** `version.workspace = true` cannot be resolved from text
    // alone, so asking a member's manifest whether it was a root was an
    // error, "there is no workspace root above this manifest", with the root
    // two directories up.
    let raw: crate::model::RawManifest =
        toml::from_str(&text).map_err(|error| ManifestError::from_toml(error, &text))?;
    if raw.workspace.is_none() {
        return Ok(None);
    }
    let parsed = Manifest::parse(&text)?.manifest;
    let Some(table) = parsed.workspace else { return Ok(None) };

    // An empty parent is the manifest in the working directory, which is `.`
    // rather than nowhere. Left as `""` it canonicalizes to nothing, and every
    // path built from it comes out as a relative walk from wherever the command
    // happened to run.
    let root = match manifest.parent() {
        Some(directory) if !directory.as_os_str().is_empty() => directory.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let excluded: Vec<PathBuf> =
        table.exclude.iter().map(|entry| root.join(entry)).collect();

    let mut members: Vec<PathBuf> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for pattern in &table.members {
        if !pattern.ends_with('*') && !root.join(pattern).join("khora.toml").is_file() {
            missing.push(pattern.clone());
            continue;
        }
        for candidate in expand(&root, pattern) {
            if excluded.iter().any(|skip| same(skip, &candidate)) {
                continue;
            }
            if !candidate.join("khora.toml").is_file() {
                continue;
            }
            if !members.iter().any(|seen| same(seen, &candidate)) {
                members.push(candidate);
            }
        }
    }

    Ok(Some(Workspace { root, members, missing }))
}

/// The workspace `start` belongs to, searching upwards.
///
/// **Upwards from the member, not downwards from the root**, which is what
/// lets `khora check` inside `examples/core_demo` know it is in a workspace
/// without being told. The first `khora.toml` with a `[workspace]` table wins;
/// a member's own manifest is passed over rather than stopping the walk.
pub fn enclosing(start: &Path) -> Option<Workspace> {
    let from = absolute(if start.is_dir() { start } else { start.parent()? });
    let mut here = Some(from.as_path());
    while let Some(directory) = here {
        let candidate = directory.join("khora.toml");
        if candidate.is_file() {
            if let Ok(Some(found)) = layout(&candidate) {
                return Some(found);
            }
        }
        here = directory.parent();
    }
    None
}

/// Whether `directory`, met while walking a package for its sources, is a
/// symbolic link that a walk must not follow: one that leads out of the
/// package, or back to a directory the walk is in.
///
/// **What this prevents: a link reading the rest of the machine into a
/// program.** A link to `/etc` below a manifest made `khora check` fail on a
/// file nobody may read, and one to a home directory compiled, and formatted
/// in place, whatever was there. One rule for every walk, so that the
/// commands, a dependent's build and the editor agree on what a package is.
///
/// The package is the nearest `khora.toml` above the link, as the path is
/// written. With none there is nothing to lead out of, and only a link back up
/// is refused: that is the standard library, which a package manager may
/// install as links.
///
/// **The package's own `src` may be a link to anywhere**, and is then part of
/// the package: it is one link, at the place whose name says that the sources
/// are there. Refused, a package laid out so had no sources at all. A link
/// below it is held to the package or to where `src` leads.
///
/// What it costs: sources shared between packages by a linked directory are
/// not compiled. A `path` dependency is how to share them, or a link to each
/// file, which is followed wherever it leads: naming one file is not a walk.
pub fn leads_out(directory: &Path) -> bool {
    if !directory.symlink_metadata().is_ok_and(|found| found.file_type().is_symlink()) {
        return false;
    }
    let parent = directory.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let (Ok(holder), Ok(target)) = (parent.canonicalize(), directory.canonicalize()) else { return true };
    if holder.starts_with(&target) {
        return true;
    }
    // As written first: below a linked `src`, the real path is in some other
    // directory, which may be in another package or in none. It stops at a
    // `..`, above which the written path is not where the link is.
    let named = std::path::absolute(parent).unwrap_or_else(|_| parent.to_path_buf());
    let is_package = |dir: &&Path| dir.join("khora.toml").is_file();
    let written = named.ancestors().take_while(|dir| dir.file_name().is_some()).find(is_package);
    let Some(package) = written.or_else(|| holder.ancestors().find(is_package)) else { return false };
    // A linked `src` is where `src` leads, so it passes here as well.
    ![package.to_path_buf(), package.join("src")]
        .iter()
        .any(|root| root.canonicalize().is_ok_and(|root| target.starts_with(root)))
}

/// `start` as an absolute path, so that a walk upwards can leave the working
/// directory.
///
/// **The reason this is not optional.** `examples/ledger_service` has two
/// parents as a relative path -- `examples`, then `""` -- and the walk stops
/// there. Run from the repository root that finds the root manifest by luck,
/// because `""/khora.toml` is `khora.toml`; run from `examples/` and the same
/// member is suddenly in no workspace at all. A lockfile that moves depending
/// on which directory somebody stood in is not a lockfile.
fn absolute(path: &Path) -> PathBuf {
    if let Ok(found) = path.canonicalize() {
        return crate::readable(found);
    }
    // Canonicalizing an empty path fails, and an empty path is what
    // `Path::new("member").parent()` gives -- meaning the working directory,
    // not nowhere.
    match std::env::current_dir() {
        Ok(here) => here.join(path),
        Err(_) => path.to_path_buf(),
    }
}

/// A workspace root, for inheritance: its table, and who it lists.
pub(crate) struct Root {
    /// The directory holding the root manifest.
    pub(crate) directory: PathBuf,
    /// The `[workspace]` table itself, which is what a member inherits from.
    pub(crate) table: WorkspaceTable,
    /// The members, expanded.
    members: Vec<PathBuf>,
}

impl Root {
    /// Whether the root lists `directory` as a member.
    pub(crate) fn lists(&self, directory: &Path) -> bool {
        self.members.iter().any(|member| same(member, directory))
    }

    /// The package name of each member, for checking a policy against them.
    ///
    /// A member whose manifest does not parse contributes no name, which is
    /// the right failure here: the policy check would otherwise refuse the
    /// *root* over a mistake in a member, and reporting that member is
    /// somebody else's job.
    pub(crate) fn member_names(&self) -> Vec<String> {
        self.members
            .iter()
            .filter_map(|member| {
                // `load_for_resolution`, for two reasons that pull the same
                // way: a member that inherits its version cannot be read from
                // text alone, and a read that enforced the policy would
                // recurse -- the policy check is what is asking.
                let parsed = Manifest::load_for_resolution(&member.join("khora.toml")).ok()?;
                Some(parsed.manifest.package()?.name.clone())
            })
            .collect()
    }
}

/// The nearest workspace root at or above `start`.
///
/// **Only reached by a manifest that actually inherits something**, which is
/// why expanding the member list here is affordable: it costs a `read_dir` per
/// pattern, and a manifest that writes all its own fields never asks.
///
/// The walk stops at the first root rather than looking for one that lists the
/// member. A workspace inside a workspace is not supported, and "your root is
/// this one, and it does not list you" is a better thing to be told than a
/// silent search past it.
pub(crate) fn enclosing_root(start: &Path) -> Option<Root> {
    let from = absolute(start);
    let mut here = Some(from.as_path());
    while let Some(directory) = here {
        let candidate = directory.join("khora.toml");
        if candidate.is_file() {
            // Parsed rather than loaded, because a root does not inherit:
            // loading it would look above it for a root of its own.
            if let Ok(text) = std::fs::read_to_string(&candidate) {
                if let Ok(parsed) = Manifest::parse(&text) {
                    if let Some(table) = parsed.manifest.workspace.clone() {
                        let found = layout(&candidate).ok().flatten();
                        return Some(Root {
                            directory: directory.to_path_buf(),
                            table,
                            members: found.map(|w| w.members).unwrap_or_default(),
                        });
                    }
                }
            }
        }
        here = directory.parent();
    }
    None
}

/// Whether the workspace rooted at `root` lists `directory`, or will as soon as
/// there is a package in it.
///
/// For `khora new`, whose manifest depends on the answer and is what makes the
/// directory a package. **Asked of the entries and not of the disk**, so that
/// nothing has to be put there first, and be left there by a Ctrl-C.
pub fn lists(root: &Path, directory: &Path) -> bool {
    let table = std::fs::read_to_string(root.join("khora.toml"))
        .ok()
        .and_then(|text| Manifest::parse(&text).ok())
        .and_then(|parsed| parsed.manifest.workspace);
    let Some(table) = table else { return false };
    let here = resolved(directory);
    let holder = std::path::absolute(directory).ok().and_then(|at| at.parent().map(resolved));
    let named = |entry: &String| resolved(&root.join(entry)) == here;
    !table.exclude.iter().any(named)
        && table.members.iter().any(|entry| match wildcard(entry) {
            Some(prefix) => holder.as_ref() == Some(&resolved(&root.join(prefix))),
            None => named(entry),
        })
}

/// `path` with the links in it followed, as far as there is anything there:
/// `packages/app` is the same place before and after `packages` is made.
fn resolved(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let there = path.ancestors().find_map(|at| Some((at.canonicalize().ok()?, path.strip_prefix(at).ok()?)));
    match there {
        // Joined with nothing, a path gets a separator at its end.
        Some((found, rest)) if rest.as_os_str().is_empty() => found,
        Some((found, rest)) => found.join(rest),
        None => path,
    }
}

/// The directory whose directories `pattern` names, if it ends in a wildcard.
fn wildcard(pattern: &str) -> Option<&str> {
    pattern.strip_suffix("/*").or_else(|| pattern.strip_suffix("*")).map(|prefix| prefix.trim_end_matches('/'))
}

/// The directories one pattern names.
fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let Some(prefix) = wildcard(pattern) else {
        let named = root.join(pattern);
        return if named.is_dir() { vec![named] } else { Vec::new() };
    };
    let parent = root.join(prefix);
    let Ok(entries) = std::fs::read_dir(&parent) else { return Vec::new() };

    let mut found: Vec<PathBuf> =
        entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    // The filesystem's order is not an order. Sorted, so that a command over a
    // workspace reports its members the same way twice.
    found.sort();
    found
}

/// Whether two paths name the same directory.
///
/// By `canonicalize` where it works, because `examples/core_demo` and
/// `./examples/core_demo/` are the same member written twice and a workspace
/// that listed both should not run it twice.
fn same(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}
