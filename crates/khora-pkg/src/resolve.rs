//! Turning a manifest into a set of directories to compile.
//!
//! Breadth-first from the root package, following each dependency's own
//! manifest, so a dependency's dependencies are found without anybody
//! restating them.
//!
//! # What this deliberately does not do
//!
//! **There is no version solving.** Every source names exactly one thing — a
//! commit id, or a directory — so there is nothing to choose between. Two
//! packages asking for different revisions of a third is therefore an error
//! here rather than a resolution problem, and the error names both askers,
//! which is the thing a person needs in order to fix it. When a registry
//! arrives this is where the solver goes, and the diamond case is exactly what
//! it will have to answer.
//!
//! **Nothing is fetched twice.** A package is keyed by name, and a second
//! request for a name already resolved is checked for agreement rather than
//! re-fetched.
//!
//! # One lock for a workspace
//!
//! A workspace resolves as one graph, into one `khora.lock` at the root. Two
//! members cannot then be quietly holding two revisions of a shared
//! dependency: the second one to ask hits the same "asked for twice and
//! differently" error that two packages in one graph already did, and the
//! single-version rule is most of what makes a monorepo coherent rather than a
//! directory of projects. Roadmap 14.15.
//!
//! The cost is real and worth stating: resolving *any* member resolves every
//! member, so a member with no dependencies of its own still pays for the
//! fetches of one that has them, and a member whose manifest does not parse
//! breaks the others. That is the price of the graph being one graph, and
//! Cargo charges it too.
//!
//! What comes *back* is still only what the asking member reaches. The lock
//! covers the workspace; the compilation does not.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_manifest::Manifest;

use crate::fetch;
use crate::hash::ContentHash;
use crate::lock::{self, Lockfile};
use crate::source::Source;
use crate::store::Store;

/// One package, resolved to a directory on disk.
#[derive(Debug, Clone)]
pub struct Resolved {
    /// The name its manifest declares.
    pub name: String,
    /// Where it came from, and what the lockfile records.
    pub source: Source,
    /// Where its files are: in the store for a git package, in place for a path
    /// one.
    pub directory: PathBuf,
    /// What the contents hashed to. `None` for a path dependency, which is a
    /// working copy and is expected to change.
    pub checksum: Option<ContentHash>,
    /// Which packages asked for it, for an error message that names them.
    pub requested_by: Vec<String>,
    /// The `rev` the manifest wrote, for a git package; `source` holds the
    /// commit it resolved to.
    pub requested: Option<String>,
    /// Whether the lockfile that was read had no entry for it: the first
    /// resolution, a dependency just added, or a new transitive one.
    ///
    /// What [`crate::reach`] needs to know: a package new to the lockfile has
    /// nothing to compare what it reaches with, and has it written down and
    /// shown. One that was there is held to what was approved however it was
    /// resolved this time -- an edited `rev`, a parent that moved it, a new
    /// `subdir` -- since choosing a version is not reading what it reaches.
    pub new_to_lock: bool,
}

/// Everything a build needs, plus the lockfile that records it.
#[derive(Debug)]
pub struct Resolution {
    /// Everything the build compiles, dependencies included.
    pub packages: Vec<Resolved>,
    /// What should be on disk after this resolution.
    pub lockfile: Lockfile,
    /// Whether the lockfile differs from the one that was read.
    pub changed: bool,
    /// Member lockfiles that are no longer read, because the root holds the
    /// only one now.
    ///
    /// Returned rather than deleted, and rather than ignored. Deleting a
    /// committed file is not this function's call to make, and a lockfile that
    /// silently stopped being read is the kind of thing somebody finds out
    /// about during an incident.
    pub stray_locks: Vec<PathBuf>,
    /// Where the lockfile is: the workspace root's for a member.
    pub lock_path: PathBuf,
    /// One line each for what the resolution did on the lockfile's word
    /// alone, for the caller to show: a pin kept because the repository could
    /// not be asked what its `rev` names now.
    pub notes: Vec<String>,
}

impl Resolution {
    /// The directories to hand a compilation, dependencies before the root.
    pub fn directories(&self) -> Vec<PathBuf> {
        self.packages.iter().map(|p| p.directory.clone()).collect()
    }

    /// The same, each paired with the name of the package it is.
    ///
    /// **A package owns the module tree rooted at its name**, and deciding
    /// which of a dependency's files a consumer compiles needs both halves:
    /// the directory to walk, and the name a module has to sit under to be
    /// part of what that package published.
    pub fn named_directories(&self) -> Vec<(String, PathBuf)> {
        self.packages
            .iter()
            .map(|p| (p.name.clone(), p.directory.clone()))
            .collect()
    }
}

/// Resolves the dependencies of the manifest at `manifest_path`.
///
/// `locked` refuses to change the lockfile, which is what CI wants: a build
/// that would need a new resolution is a build whose lockfile was not committed.
pub fn resolve(manifest_path: &Path, store: &Store, locked: bool) -> Result<Resolution> {
    resolve_inner(manifest_path, store, locked, false)
}

/// Reads a locked graph using only packages already in the store.
///
/// A missing git checkout is an error, rather than a fetch that could stall an
/// editor during startup. This never changes a lockfile or manifest.
pub fn resolve_cached(manifest_path: &Path, store: &Store) -> Result<Resolution> {
    resolve_inner(manifest_path, store, true, true)
}

fn resolve_inner(
    manifest_path: &Path,
    store: &Store,
    locked: bool,
    cached: bool,
) -> Result<Resolution> {
    // **An empty parent is the working directory, not nowhere.**
    // `Path::new("khora.toml").parent()` is `Some("")` rather than `None`, so
    // the `unwrap_or` below it never fired and `root_dir` became `""`. That is
    // not a directory: `"".canonicalize()` fails, `same` falls back to
    // comparing the text, the workspace filter decides this manifest is not
    // its own workspace root -- and the member seeding below is skipped.
    //
    // The resolution is then whatever this one manifest needs, which for a
    // workspace root is nothing, and it is written over the lockfile that had
    // the whole workspace in it. `khora check std` emptied this repository's
    // `khora.lock`, discarding `postgres`; against a git dependency it would
    // have discarded a pinned revision. Errata 57.
    //
    // `workspace.rs`'s `absolute` has a long comment about the same trap one
    // file over, which is the argument for fixing it here rather than adding a
    // third place that has to remember.
    let root_dir = match manifest_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };

    // The workspace this manifest belongs to, if it belongs to one. Being
    // *under* a root is not being *in* it, which is the same rule inheritance
    // uses: a directory the root does not list keeps its own lockfile.
    let workspace = khora_manifest::enclosing(&root_dir)
        .filter(|found| same(&found.root, &root_dir) || found.members.iter().any(|m| same(m, &root_dir)));

    let lock_dir = workspace.as_ref().map_or_else(|| root_dir.clone(), |found| found.root.clone());
    let lock_path = lock_dir.join(lock::LOCKFILE);
    let existing =
        if lock_path.is_file() { Lockfile::read(&lock_path)? } else { Lockfile::default() };

    let root = read_manifest(manifest_path)?;
    let root_name = holder_name(&root, &root_dir);

    let mut resolved: BTreeMap<String, Resolved> = BTreeMap::new();
    let mut notes: Vec<String> = Vec::new();
    let mut edges: BTreeMap<String, BTreeMap<String, ()>> = BTreeMap::new();
    let mut queue: VecDeque<(String, Manifest, PathBuf)> =
        VecDeque::from([(root_name.clone(), root, root_dir.clone())]);

    // Every member seeds the queue, so the lock describes the workspace rather
    // than whichever member happened to be built.
    let mut stray_locks = Vec::new();
    if let Some(found) = &workspace {
        for member in &found.members {
            let stray = member.join(lock::LOCKFILE);
            if !same(member, &lock_dir) && stray.is_file() {
                stray_locks.push(stray);
            }
            if same(member, &root_dir) {
                continue;
            }
            let manifest = member.join("khora.toml");
            let parsed = read_manifest(&manifest).with_context(|| {
                format!(
                    "resolving the workspace at {}: every member is resolved into the one \
                     lockfile, so this manifest has to parse even to build a different member",
                    found.root.display()
                )
            })?;
            queue.push_back((holder_name(&parsed, member), parsed, member.clone()));
        }
    }

    while let Some((holder, manifest, base)) = queue.pop_front() {
        for (name, dependency) in &manifest.dependencies {
            let source = Source::of(name, dependency, &base)?;
            edges.entry(holder.clone()).or_default().insert(name.clone(), ());

            if let Some(before) = resolved.get_mut(name) {
                if before.source != source {
                    bail!(
                        "`{name}` is asked for twice and differently:\n  \
                         {} wants {}\n  {holder} wants {}\n\
                         There is no version solver yet, so the two have to agree",
                        before.requested_by.join(", "),
                        before.source,
                        source
                    );
                }
                before.requested_by.push(holder.clone());
                continue;
            }

            let package = acquire(name, &source, store, &existing, locked, cached, &mut notes)
                .with_context(|| format!("resolving `{name}`, asked for by `{holder}`"))?;

            // Its own manifest is what says what *it* needs.
            let child = package.directory.join("khora.toml");
            if child.is_file() {
                let parsed = read_manifest(&child)?;
                let Some(declared) = parsed.package() else {
                    bail!(
                        "`{holder}` asks for `{name}`, but {} is a workspace root rather \
                         than a package. Point at one of its members with `subdir`",
                        package.directory.display()
                    );
                };
                if declared.name != *name {
                    bail!(
                        "`{holder}` asks for `{name}`, but the package at {} calls itself \
                         `{}`. A dependency's name has to be the name it answers to",
                        package.directory.display(),
                        declared.name
                    );
                }
                queue.push_back((name.clone(), parsed, package.directory.clone()));
            }

            resolved.insert(name.clone(), Resolved { requested_by: vec![holder.clone()], ..package });
        }
    }

    let mut lockfile = Lockfile { version: lock::FORMAT_VERSION, packages: Vec::new() };
    for (name, package) in &resolved {
        let mut entry = lock::entry(
            name,
            &package.source,
            package.requested.as_deref(),
            package.checksum.as_ref(),
            edges.get(name).cloned().unwrap_or_default(),
            &lock_dir,
        );
        // Reach is the reach pass's to change, after the program is read; a
        // resolution keeps what was approved.
        entry.reach = existing.get(name).and_then(|before| before.reach.clone());
        lockfile.packages.push(entry);
    }
    lockfile.normalize();

    for (name, package) in resolved.iter_mut() {
        package.new_to_lock = existing.get(name).is_none();
    }

    let mut before = existing;
    before.normalize();
    let mut changed = before != lockfile;

    // **A lockfile from before `rev` was recorded is not out of date for
    // lacking it.** Recording it is a rewrite, and refusing that rewrite under
    // `--locked` would fail every CI build on a lockfile that still pins
    // exactly what the manifest asks for. So `--locked` compares as if the
    // new entries had no `rev` where the old ones had none, and leaves them so.
    if changed && locked {
        for entry in &mut lockfile.packages {
            if before.get(&entry.name).is_some_and(|old| old.rev.is_none()) {
                entry.rev = None;
            }
        }
        changed = before != lockfile;
        if changed {
            bail!(
                "the lockfile does not match the manifest, and `--locked` says not to change \
                 it. Run the build without `--locked` and commit the result"
            );
        }
    }
    if changed {
        lockfile.write(&lock_path)?;
    }

    // **The lock covers the workspace; the compilation does not.** Handing a
    // member every package in the workspace would compile its siblings'
    // dependencies into it, and a package that builds only because a sibling
    // happens to depend on something is a package that stops building the day
    // the sibling stops.
    let wanted = reachable(&root_name, &edges);
    let packages =
        resolved.into_iter().filter(|(name, _)| wanted.contains(name)).map(|(_, p)| p).collect();

    Ok(Resolution { packages, lockfile, changed, stray_locks, lock_path, notes })
}

/// The name a manifest goes by when saying who asked for a dependency.
///
/// A workspace root has no package name, and the name is only ever used to say
/// *who asked* -- for which the directory is a perfectly good answer and better
/// than inventing one.
fn holder_name(manifest: &Manifest, directory: &Path) -> String {
    match manifest.package() {
        Some(package) => package.name.clone(),
        None => directory
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "the workspace".to_string()),
    }
}

/// Every package `start` reaches, following the graph the resolution built.
fn reachable(
    start: &str,
    edges: &BTreeMap<String, BTreeMap<String, ()>>,
) -> std::collections::BTreeSet<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut queue = VecDeque::from([start.to_string()]);
    while let Some(here) = queue.pop_front() {
        for name in edges.get(&here).into_iter().flatten().map(|(name, ())| name) {
            if seen.insert(name.clone()) {
                queue.push_back(name.clone());
            }
        }
    }
    seen
}

/// Whether two paths name the same directory.
fn same(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

/// Gets one package's files onto disk, verifying anything the lockfile pins.
fn acquire(
    name: &str,
    source: &Source,
    store: &Store,
    locked_to: &Lockfile,
    locked: bool,
    cached: bool,
    notes: &mut Vec<String>,
) -> Result<Resolved> {
    match source {
        Source::Path(directory) => {
            if !directory.is_dir() {
                bail!(
                    "`{name}` points at {}, which is not a directory",
                    directory.display()
                );
            }
            Ok(Resolved {
                name: name.to_string(),
                source: source.clone(),
                directory: directory.clone(),
                checksum: None,
                requested_by: Vec::new(),
                requested: None,
                new_to_lock: false,
            })
        }
        Source::Git { url, rev, subdir } => {
            // A lockfile's revision wins over the manifest's, which is the
            // whole point of having one: `rev = "main"` must keep meaning the
            // commit it meant when it was locked.
            //
            // **But only for the `rev` it was locked for.** Taken by URL alone,
            // the pin also answered an edited `rev`, so `v0.1.0` changed to
            // `v0.2.0` resolved as unchanged and built v0.1.0.
            let mut asked_for = Some(rev.clone());
            let wanted = match (locked_to.pinned_revision(name, url), locked_to.requested(name)) {
                (Some(pinned), Some(asked)) if asked == rev => pinned.to_string(),
                // A lockfile that did not record what its pin answered. The
                // editor's cached read asks nobody, and keeps the pin.
                (Some(pinned), None) if cached => pinned.to_string(),
                (Some(pinned), None) => match fetch::resolve_ref(url, rev) {
                    // **A branch keeps its pin**, as in 0.4: the commit it was
                    // at when locked is what the lockfile means by it, and
                    // the branch having moved since is not a request to move.
                    // Recorded as the pin for this `rev`, so the next build
                    // takes the pin without asking.
                    Ok(named) if named.branch => pinned.to_string(),
                    Ok(named) => {
                        if named.id != pinned && locked {
                            bail!(
                                "`{name}` is locked to {pinned}, and `rev = \"{rev}\"` names {}; \
                                 `--locked` says not to change the lockfile",
                                named.id
                            );
                        }
                        named.id
                    }
                    // **Nobody to ask** -- offline, or the repository moved or
                    // went away. The pin is what this lockfile has been
                    // building, and the store may hold it: keep it, as 0.4
                    // did, and leave `rev` unrecorded so that the next build
                    // that can ask checks it. Said, because the build is
                    // taking the lockfile's word for a `rev` it could not
                    // check.
                    Err(_) => {
                        asked_for = None;
                        notes.push(format!(
                            "`{name}` builds {pinned}, the commit khora.lock pins: {url} could \
                             not be asked what `rev = \"{rev}\"` names"
                        ));
                        pinned.to_string()
                    }
                },
                (Some(pinned), Some(asked)) if locked => bail!(
                    "`{name}` is locked to {pinned} for `rev = \"{asked}\"`, and the manifest \
                     asks for `rev = \"{rev}\"`; `--locked` says not to change the lockfile"
                ),
                (None, _) if locked => bail!(
                    "`{name}` is not in the lockfile and `--locked` says not to add it"
                ),
                (Some(_), Some(_)) | (None, _) => fetch::resolve_revision(url, rev)?,
            };

            // Already in the store under a hash the lockfile pins? Then there
            // is nothing to fetch, and this is the common case.
            if let Some(pinned) = locked_to.pinned(name, &Source::Git {
                url: url.clone(),
                rev: wanted.clone(),
                subdir: subdir.clone(),
            }) {
                if store.contains(&pinned) {
                    let root = within(store.path_of(&pinned), subdir.as_deref());
                    published(name, &root)?;
                    return Ok(Resolved {
                        name: name.to_string(),
                        source: Source::Git {
                            url: url.clone(),
                            rev: wanted,
                            subdir: subdir.clone(),
                        },
                        directory: root,
                        checksum: Some(pinned),
                        requested_by: Vec::new(),
                        requested: asked_for,
                        new_to_lock: false,
                    });
                }
            }

            if cached {
                bail!("`{name}` is missing from the package store");
            }
            let staged = store.staging(name)?;

            fetch::checkout(url, &wanted, &staged)?;
            let (checksum, directory) = store.insert(&staged)?;

            // The commit id says what the server claimed. This says what
            // arrived. They disagreeing is the case the lockfile exists for.
            if let Some(pinned) = locked_to.pinned(
                name,
                &Source::Git {
                    url: url.clone(),
                    rev: wanted.clone(),
                    subdir: subdir.clone(),
                },
            ) {
                if pinned != checksum {
                    bail!(
                        "`{name}` at {wanted} does not hash to what the lockfile records.\n  \
                         locked:   {pinned}\n  arrived:  {checksum}\n\
                         The same commit id produced different bytes, which should be \
                         impossible. Do not build this until you know why"
                    );
                }
            }

            let root = within(directory, subdir.as_deref());
            published(name, &root)?;
            Ok(Resolved {
                name: name.to_string(),
                source: Source::Git {
                    url: url.clone(),
                    rev: wanted,
                    subdir: subdir.clone(),
                },
                directory: root,
                checksum: Some(checksum),
                requested_by: Vec::new(),
                requested: asked_for,
                new_to_lock: false,
            })
        }
    }
}

/// The manifest at `path`, read for what a resolution needs from it.
///
/// `load_for_resolution` rather than `load`: this reads every member of a
/// workspace in order to build one lockfile, and a member's
/// `[workspace.policy]` standing is not a fact about the lockfile. Reported
/// where somebody asked about that member, and not from underneath a build of
/// a different one.
fn read_manifest(path: &Path) -> Result<Manifest> {
    let parsed = Manifest::load_for_resolution(path).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(parsed.manifest)
}

/// The package's own root inside a checkout.
///
/// A git URL names a repository. Where the two coincide there is nothing to
/// do; where they do not, this is the difference.
fn within(checkout: std::path::PathBuf, subdir: Option<&str>) -> std::path::PathBuf {
    match subdir {
        Some(inner) => checkout.join(inner),
        None => checkout,
    }
}

/// Refuses a package that has not offered itself.
///
/// **An intent marker, not a permission**, and the message says so. Anybody can
/// set `publish`, and anybody can point a `path` dependency at anything — what
/// this prevents is depending on somebody's application, or their unfinished
/// experiment, because it happened to be in a repository you fetched.
///
/// Absent means no. Publishing here is *passive* — a pushed repository is
/// already fetchable — so the active choice is the one that should be written
/// down. That is the opposite of Cargo's default and for the opposite reason:
/// publishing to a registry is an act somebody performs, and opting out is the
/// right shape there.
///
/// A `path` dependency never reaches this. That is your own working copy.
fn published(name: &str, root: &Path) -> Result<()> {
    let manifest = root.join("khora.toml");
    if !manifest.is_file() {
        bail!(
            "`{name}` has no `khora.toml` at {}. A git dependency names a repository, and \
             the package inside it may need `subdir` to say where",
            root.display()
        )
    }
    let parsed = khora_manifest::Manifest::load(&manifest)
        .map_err(|e| anyhow::anyhow!("reading `{name}`'s manifest: {e}"))?;
    if parsed.manifest.package().is_some_and(|p| p.publish == Some(true)) {
        return Ok(());
    }
    bail!(
        "`{name}` does not offer itself as a package: its `khora.toml` has no \
         `publish = true` under `[package]`.\n\
         That flag is how a repository says which of the things in it are libraries — this \
         one may be an application, or unfinished. Ask its author to add it, or depend on a \
         working copy with `path` if it is yours."
    )
}
