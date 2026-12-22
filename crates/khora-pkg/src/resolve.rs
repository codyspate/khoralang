//! Turning a manifest into a set of directories to compile.
//!
//! Breadth-first from the root package, following each dependency's own
//! manifest, so a dependency's dependencies are found without anybody
//! restating them.
//!
//! # Two kinds of git dependency
//!
//! **`rev` names one commit**, a commit id, a tag or a branch, and there is
//! nothing to choose: two packages asking for different revisions of a third
//! is an error naming both askers.
//!
//! **`version` names a requirement**, and the version is chosen by Minimal
//! Version Selection: for each package, the highest of the minimums anybody
//! in the graph asked for, rounded up to the lowest tag that is accepted.
//! Never the newest tag, so a release published tomorrow changes nothing
//! until somebody raises a requirement, and the answer is a function of the
//! manifests alone. Selection reads the manifest of every version anybody
//! asked for, not only of the one finally chosen. One package name means one
//! version per program: requirements on two lines (`1.x` and `2.x`) are an
//! error naming who asked for which. [`crate::versions`] has the tags.
//!
//! # The lockfile first
//!
//! If every requirement reachable from the manifests is met by the version
//! `khora.lock` records, that is the answer, with no tag listed: the reason
//! an offline rebuild works, and the reason a release elsewhere changes
//! nothing here. What the store lacks is fetched by the commit the lockfile
//! records and checked against its hash, so a fresh machine builds a
//! committed lockfile under `--locked` too; offline, a missing commit sends
//! the resolution to selection, which says what is missing.
//! Otherwise selection runs, with the locked versions as floors, so a
//! re-resolution never quietly moves a package down.
//!
//! **Each commit is fetched once.** The walk that selects versions also
//! acquires every `rev` dependency it passes, and the walk that builds the
//! graph from the selection reads what the first one acquired.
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

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_manifest::{Manifest, Requirement, Version};

use crate::fetch;
use crate::hash::ContentHash;
use crate::lock::{self, Lockfile};
use crate::source::Source;
use crate::store::Store;
use crate::versions::{self, Tag};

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
    /// The version a `version = "..."` requirement selected, for showing;
    /// `source` holds its commit. `None` for a `rev` or `path` dependency.
    pub version: Option<Version>,
    /// Whether the lockfile that was read had no entry for it: the first
    /// resolution, a dependency just added, or a new transitive one.
    ///
    /// What [`crate::reach`] needs to know: a package new to the lockfile has
    /// nothing to compare what it reaches with, and has it written down and
    /// shown. One that was there is held to what was approved however it was
    /// resolved this time -- an edited `rev`, a parent that moved it, a new
    /// `subdir`, `khora update` -- since choosing a version is not reading
    /// what it reaches.
    pub new_to_lock: bool,
}

/// Everything a build needs, plus the lockfile that records it.
#[derive(Debug)]
pub struct Resolution {
    /// Everything the build compiles, dependencies included.
    pub packages: Vec<Resolved>,
    /// What should be on disk after this resolution.
    pub lockfile: Lockfile,
    /// Whether the lockfile differs from the one that was read, and was
    /// written.
    pub changed: bool,
    /// Whether `lockfile` is the one on disk in this toolchain's format: the
    /// same packages at the same commits, with what the older format did not
    /// record. **Not written here**; see [`crate::reach::Settled::upgrade`].
    pub upgrade: bool,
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

/// Which `rev` pins a resolution moves to the commit their `rev` names now.
///
/// **A branch keeps its pin** in every resolution but `khora update`'s: the
/// commit a branch was at when it was locked is what the lockfile means by
/// it, and the branch having moved since is not a request to move.
#[derive(Debug, Clone, Copy)]
pub enum Moving<'a> {
    /// None: the lockfile's pins stand.
    Nothing,
    /// These packages, wherever they are in the graph.
    These(&'a [String]),
    /// Every `rev` dependency.
    All,
}

impl Moving<'_> {
    fn includes(&self, name: &str) -> bool {
        match self {
            Moving::Nothing => false,
            Moving::These(names) => names.iter().any(|n| n == name),
            Moving::All => true,
        }
    }
}

/// Resolves the dependencies of the manifest at `manifest_path`.
///
/// `locked` refuses to change the lockfile, which is what CI wants: a build
/// that would need a new resolution is a build whose lockfile was not committed.
pub fn resolve(manifest_path: &Path, store: &Store, locked: bool) -> Result<Resolution> {
    resolve_inner(manifest_path, store, locked, false, Moving::Nothing, None)
}

/// [`resolve`], with the package `name` at `version` and at no other: what
/// `khora install <url> --version <version>` asked for.
///
/// **What this prevents: a report of one version and a build of another.**
/// The lockfile's versions are floors, so asking for an older release wrote
/// it in `khora.toml`, said so, and went on building the newer one. The floor
/// of `name` alone is dropped here; every other package keeps its own. Where
/// somebody else in the graph needs a later release this is an error naming
/// them, and nothing is written.
pub fn resolve_at(
    manifest_path: &Path,
    store: &Store,
    locked: bool,
    name: &str,
    version: &Version,
) -> Result<Resolution> {
    resolve_inner(manifest_path, store, locked, false, Moving::Nothing, Some((name, version)))
}

/// Reads a locked graph using only packages already in the store.
///
/// A missing git checkout is an error, rather than a fetch that could stall an
/// editor during startup. This never changes a lockfile or manifest.
pub fn resolve_cached(manifest_path: &Path, store: &Store) -> Result<Resolution> {
    resolve_inner(manifest_path, store, true, true, Moving::Nothing, None)
}

/// [`resolve`], moving the `rev` pins `moving` names to the commits their
/// `rev` names now: what `khora update` does for a branch.
pub fn resolve_moving(manifest_path: &Path, store: &Store, moving: Moving<'_>) -> Result<Resolution> {
    resolve_inner(manifest_path, store, false, false, moving, None)
}

fn resolve_inner(
    manifest_path: &Path,
    store: &Store,
    locked: bool,
    cached: bool,
    moving: Moving<'_>,
    chosen: Option<(&str, &Version)>,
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
    // third place that has to remember. `locate` has the fix.
    let (root_dir, workspace, lock_dir) = locate(manifest_path);
    let lock_path = lock_dir.join(lock::LOCKFILE);
    let existing =
        if lock_path.is_file() { Lockfile::read(&lock_path)? } else { Lockfile::default() };
    let older_format = lock_path.is_file() && existing.version < lock::FORMAT_VERSION;

    let root = read_manifest(manifest_path)?;
    let root_name = holder_name(&root, &root_dir);
    let mut roots: Vec<Node> = vec![Node::root(root_name.clone(), root, root_dir.clone())];

    // Every member seeds the walk, so the lock describes the workspace rather
    // than whichever member happened to be built.
    let mut stray_locks = Vec::new();
    if let Some(found) = &workspace {
        // A member that is not found is one whose dependencies would drop out
        // of the lockfile. The editor's cached read writes none, and keeps
        // working while the entry is being typed.
        if !cached {
            found.complete().map_err(|why| anyhow::anyhow!("{why}"))?;
        }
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
            roots.push(Node::root(holder_name(&parsed, member), parsed, member.clone()));
        }
    }

    let mut walk = Walk {
        store,
        existing: &existing,
        locked,
        cached,
        moving,
        chosen,
        absent: None,
        notes: Vec::new(),
        acquired: BTreeMap::new(),
        tag_lists: BTreeMap::new(),
    };
    let picks = match walk.explore(&roots, Mode::FromLock)? {
        Some(picks) => picks,
        // The lockfile answered, and only the package itself is missing: said
        // here, because what selection would report is the listing it could
        // not read, and the way out of that is a lockfile.
        None if walk.absent.is_some() => match (locked, walk.explore(&roots, Mode::Select)) {
            (false, Ok(picks)) => picks.expect("selection always answers"),
            _ => bail!("{}", walk.absent.unwrap_or_default()),
        },
        None if locked => bail!(
            "khora.lock does not meet the manifests' version requirements (or a version it \
             records is missing from the package store), and `--locked` says not to change \
             it. Resolve without `--locked` and commit the result"
        ),
        None => walk.explore(&roots, Mode::Select)?.expect("selection always answers"),
    };

    // The graph, from the roots, through the selected versions only.
    let mut resolved: BTreeMap<String, Resolved> = BTreeMap::new();
    let mut edges: BTreeMap<String, BTreeMap<String, ()>> = BTreeMap::new();
    let mut queue: VecDeque<Node> = roots.into_iter().collect();
    while let Some(node) = queue.pop_front() {
        let holder = &node.holder;
        for (name, dependency) in &node.manifest.dependencies {
            edges.entry(holder.clone()).or_default().insert(name.clone(), ());
            let (package, child) = match dependency.version {
                Some(_) => {
                    let pick = picks.get(name).expect("every versioned dependency has a pick");
                    (pick.resolved(name), Some(pick.visit.manifest.clone()))
                }
                None => {
                    let source = node.source(name, dependency)?;
                    walk.acquired.get(&(name.clone(), source)).cloned().expect("acquired while exploring")
                }
            };

            if let Some(before) = resolved.get_mut(name) {
                if before.source != package.source {
                    bail!(
                        "`{name}` is asked for twice and differently:\n  \
                         {} wants {}\n  {holder} wants {}\n\
                         A name means one package in a program, so the two have to agree",
                        before.requested_by.join(", "),
                        described(before),
                        described(&package)
                    );
                }
                before.requested_by.push(holder.clone());
                continue;
            }
            if let Some(child) = child {
                queue.push_back(node.child(name, child, &package, store));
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
        entry.version = package.version.as_ref().map(Version::to_string);
        // Reach is the reach pass's to change, after the program is read; a
        // resolution keeps what was approved.
        entry.reach = existing.get(name).and_then(|before| before.reach.clone());
        lockfile.packages.push(entry);
    }
    lockfile.normalize();

    for (name, package) in resolved.iter_mut() {
        package.new_to_lock = existing.get(name).is_none();
    }

    let mut before = existing.clone();
    before.normalize();
    let mut changed = before != lockfile || older_format;

    // **A lockfile from before `rev` was recorded is not out of date for
    // lacking it.** Recording it is a rewrite, and refusing that rewrite under
    // `--locked` would fail every CI build on a lockfile that still pins
    // exactly what the manifest asks for. So it is compared as if the new
    // entries had no `rev` where the old ones had none. An older format alone
    // is no difference either.
    let mut as_recorded = lockfile.clone();
    for entry in &mut as_recorded.packages {
        if before.get(&entry.name).is_some_and(|old| old.rev.is_none()) {
            entry.rev = None;
        }
    }
    let same_pins = before == as_recorded;

    let mut upgrade = false;
    if changed && locked {
        if !same_pins {
            bail!(
                "the lockfile does not match the manifest, and `--locked` says not to change \
                 it. Run the build without `--locked` and commit the result"
            );
        }
        lockfile = as_recorded;
        changed = false;
    } else if older_format && same_pins {
        // **Left for the command to write once it has succeeded.** Written
        // here, trying a newer toolchain on a project locked the older one
        // out of it at the first failing check.
        upgrade = true;
        changed = false;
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

    Ok(Resolution { packages, lockfile, changed, upgrade, stray_locks, lock_path, notes: walk.notes })
}

/// Where the lockfile governing the manifest at `manifest_path` is: beside
/// it, or at the root of the workspace that lists it as a member.
pub fn lock_path_for(manifest_path: &Path) -> PathBuf {
    locate(manifest_path).2.join(lock::LOCKFILE)
}

/// The manifest's directory, the workspace it is in if one lists it, and the
/// directory of the lockfile that governs it.
fn locate(manifest_path: &Path) -> (PathBuf, Option<khora_manifest::WorkspaceLayout>, PathBuf) {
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
    (root_dir, workspace, lock_dir)
}

/// A package's source as an error message shows it: the version beside the
/// commit when it has one.
fn described(package: &Resolved) -> String {
    match &package.version {
        Some(version) => format!("{version} ({})", package.source),
        None => package.source.to_string(),
    }
}

/// A manifest to walk: who it is, as an asker is named, what it says, and
/// the directory its relative paths are relative to.
///
/// **`repository` is the difference between the user's manifests and
/// everybody else's.** `None` for a root, and for what a root's `path`
/// reaches. A package git fetched has the checkout it came in, and passes it
/// on to the packages its own `path`s reach, so that no number of steps
/// leads from a fetched manifest to a directory outside what was fetched.
#[derive(Debug, Clone)]
struct Node {
    holder: String,
    manifest: Manifest,
    base: PathBuf,
    repository: Option<PathBuf>,
}

impl Node {
    fn root(holder: String, manifest: Manifest, base: PathBuf) -> Node {
        Node { holder, manifest, base, repository: None }
    }

    /// The node for `package`, which this one's manifest asks for.
    fn child(&self, name: &str, manifest: Manifest, package: &Resolved, store: &Store) -> Node {
        // A checksum is what a package from git has and a path does not.
        let fetched = package.checksum.as_ref().map(|hash| store.path_of(hash));
        Node {
            holder: name.to_string(),
            manifest,
            base: package.directory.clone(),
            repository: fetched.or_else(|| self.repository.clone()),
        }
    }

    /// Where this one's `rev` or `path` dependency `name` comes from.
    ///
    /// **What this prevents: a fetched package naming a directory of this
    /// machine's.** A `path` is taken on trust -- not asked for `publish`,
    /// not hashed, not pinned -- because it is the user's own working copy.
    /// In a fetched manifest it is nobody's, and `/home/someone/project`, or
    /// enough `..`, compiled whatever was there into the program. Asked of
    /// where the path lands and not how it is spelled, since a repository
    /// can hold a link.
    fn source(&self, name: &str, dependency: &khora_manifest::Dependency) -> Result<Source> {
        let source = Source::of(name, dependency, &self.base)?;
        let (Source::Path(directory), Some(repository)) = (&source, &self.repository) else { return Ok(source) };
        if !lands_inside(directory, repository) {
            bail!(
                "{}: `dependencies.{name}.path`: `{}` is outside the repository `{}` was fetched \
                 from, or is not there. A package fetched with git can use `path` for its own \
                 repository's packages only; its author has to name `{name}` with `git`",
                self.base.join("khora.toml").display(),
                dependency.path.as_deref().unwrap_or_default(),
                self.holder
            );
        }
        Ok(source)
    }
}

/// Whether `directory` exists and, with every link followed, is `repository`
/// or under it.
fn lands_inside(directory: &Path, repository: &Path) -> bool {
    match (directory.canonicalize(), repository.canonicalize()) {
        (Ok(directory), Ok(repository)) => directory.starts_with(repository),
        _ => false,
    }
}

/// Who "asks" for a version the lockfile already holds.
const FLOOR: &str = "khora.lock (the version already locked)";

/// One `version = "..."` requirement, and who wrote it.
#[derive(Debug, Clone)]
struct Wanted {
    name: String,
    url: String,
    subdir: Option<String>,
    requirement: Requirement,
    /// The package and version that asked, `shapes 0.2.0`, or a root's name.
    asked_by: String,
    /// The package and version that asked, when that is a version a
    /// requirement chose; `None` for a root, a `rev` or `path` dependency,
    /// and the lock's floor. Whether the asker is in the build decides
    /// whether this can conflict with anything.
    from: Option<(String, Version)>,
}

impl Wanted {
    fn of(holder: &str, name: &str, dependency: &khora_manifest::Dependency) -> Result<Wanted> {
        let text = dependency.version.as_deref().unwrap_or_default();
        // The manifest was checked when it was read, so neither of these
        // fails on one that loaded; each says where if it somehow does.
        let requirement = Requirement::parse(text)
            .map_err(|why| anyhow::anyhow!("`{name}`'s version in `{holder}`: {why}"))?;
        let Some(url) = dependency.git.clone() else {
            bail!("`{name}` (in `{holder}`) has a `version` and no `git`");
        };
        Ok(Wanted {
            name: name.to_string(),
            url,
            subdir: dependency.subdir.clone(),
            requirement,
            asked_by: holder.to_string(),
            from: None,
        })
    }

    fn same_package(&self, other: &Wanted) -> bool {
        self.url == other.url && self.subdir == other.subdir
    }
}

/// One version whose manifest has been read.
#[derive(Debug, Clone)]
struct Visit {
    tag: Tag,
    checksum: ContentHash,
    directory: PathBuf,
    manifest: Manifest,
}

/// One package's selected version, already in the store.
#[derive(Debug, Clone)]
struct Pick {
    url: String,
    subdir: Option<String>,
    visit: Visit,
}

impl Pick {
    fn resolved(&self, name: &str) -> Resolved {
        Resolved {
            name: name.to_string(),
            source: Source::Git {
                url: self.url.clone(),
                rev: self.visit.tag.commit.clone(),
                subdir: self.subdir.clone(),
            },
            directory: self.visit.directory.clone(),
            checksum: Some(self.visit.checksum.clone()),
            requested_by: Vec::new(),
            requested: None,
            version: Some(self.visit.tag.version.clone()),
            new_to_lock: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Every version from the lockfile, or `None`.
    FromLock,
    /// Minimal Version Selection, the lockfile's versions as floors.
    Select,
}

/// What one resolution has acquired, shared by its walks.
struct Walk<'a> {
    store: &'a Store,
    existing: &'a Lockfile,
    locked: bool,
    cached: bool,
    moving: Moving<'a>,
    /// The one version `khora install --version` will take for a package; see
    /// [`resolve_at`].
    chosen: Option<(&'a str, &'a Version)>,
    /// Why the lockfile could not be used as it is, when all that is wrong is
    /// a package the store does not hold while offline.
    absent: Option<String>,
    notes: Vec<String>,
    /// Every `rev` or `path` dependency acquired, by name and source as the
    /// manifest wrote it, with its manifest: so no walk acquires one twice.
    acquired: BTreeMap<(String, Source), (Resolved, Option<Manifest>)>,
    /// Each repository's version tags, listed once per resolution.
    tag_lists: BTreeMap<(String, Option<String>), Vec<Tag>>,
}

impl Walk<'_> {
    /// Walks the graph from `roots`, choosing a version for every `version`
    /// dependency, and acquiring every other one on the way.
    ///
    /// `None` only from [`Mode::FromLock`]: some requirement is not met by
    /// what the lockfile records, or a version it records is not in the store
    /// and cannot be fetched now (offline, or the editor's cached read).
    fn explore(&mut self, roots: &[Node], mode: Mode) -> Result<Option<BTreeMap<String, Pick>>> {
        let mut wanted: Vec<Wanted> = Vec::new();
        // Each (package, version) whose manifest has been read. Selection
        // reads the requirements of every version anybody asked for.
        let mut visited: BTreeMap<(String, String), Visit> = BTreeMap::new();
        let mut walked: BTreeSet<PathBuf> = BTreeSet::new();
        let mut floored: BTreeSet<String> = BTreeSet::new();
        // Which walked manifest is which chosen version: `a 1.2.0` -> (a, 1.2.0).
        let mut versions_of: BTreeMap<String, (String, Version)> = BTreeMap::new();
        let mut queue: VecDeque<Node> = roots.iter().cloned().collect();

        loop {
            while let Some(node) = queue.pop_front() {
                let holder = &node.holder;
                for (name, dependency) in &node.manifest.dependencies {
                    if dependency.version.is_some() {
                        let mut want = Wanted::of(holder, name, dependency)?;
                        want.from = versions_of.get(holder).cloned();
                        let visit = match mode {
                            Mode::FromLock => match self.locked_visit(&want)? {
                                Some(visit) => visit,
                                None => return Ok(None),
                            },
                            Mode::Select => self.visit(&want)?,
                        };
                        note_visit(&want.name, visit, self.store, &mut visited, &mut queue, &mut versions_of);
                        wanted.push(want);
                        continue;
                    }
                    let source = node.source(name, dependency)?;
                    let (package, child) = self
                        .acquire_once(name, &source, holder)
                        .with_context(|| format!("resolving `{name}`, asked for by `{holder}`"))?;
                    if let Some(child) = child {
                        if walked.insert(package.directory.clone()) {
                            queue.push_back(node.child(name, child, &package, self.store));
                        }
                    }
                }
            }
            if mode == Mode::FromLock {
                break;
            }

            // The lock's versions are floors: a re-resolution keeps what was
            // locked unless a requirement moved it up, or moved away from it.
            let mut more = Vec::new();
            for entry in &self.existing.packages {
                let Some(version) = entry.version.as_deref().and_then(|t| Version::parse(t).ok()) else {
                    continue;
                };
                if floored.contains(&entry.name) || self.chosen.is_some_and(|(name, _)| name == entry.name) {
                    continue;
                }
                let asks: Vec<&Wanted> = wanted
                    .iter()
                    .filter(|w| {
                        w.name == entry.name
                            && entry.url.as_deref() == Some(w.url.as_str())
                            && entry.path == w.subdir
                    })
                    .collect();
                if asks.is_empty() || !asks.iter().all(|w| w.requirement.accepts(&version)) {
                    continue;
                }
                floored.insert(entry.name.clone());
                let requirement = Requirement::parse(&format!("={version}"))
                    .map_err(|why| anyhow::anyhow!("the locked version of `{}`: {why}", entry.name))?;
                more.push(Wanted { requirement, asked_by: FLOOR.to_string(), from: None, ..asks[0].clone() });
            }
            for want in more {
                let visit = self.visit(&want)?;
                note_visit(&want.name, visit, self.store, &mut visited, &mut queue, &mut versions_of);
                wanted.push(want);
            }
            if queue.is_empty() {
                break;
            }
        }

        match mode {
            Mode::FromLock => {
                let mut picks = BTreeMap::new();
                for want in &wanted {
                    // Every requirement on this name accepted the one locked
                    // version, so there is exactly one visit of it.
                    let found = visited.iter().find(|((name, _), _)| *name == want.name);
                    if let (false, Some((_, visit))) = (picks.contains_key(&want.name), found) {
                        let pick = Pick { url: want.url.clone(), subdir: want.subdir.clone(), visit: visit.clone() };
                        picks.insert(want.name.clone(), pick);
                    }
                }
                self.note_held(roots, &wanted, &picks);
                Ok(Some(picks))
            }
            Mode::Select => {
                let picks = choose(&wanted, &visited, &self.tag_lists)?;
                self.refuse_another_version(&wanted, &picks)?;
                self.note_held(roots, &wanted, &picks);
                Ok(Some(picks))
            }
        }
    }

    /// An error when the version chosen on the command line is not the one
    /// selected, naming who needs the later one.
    fn refuse_another_version(&self, wanted: &[Wanted], picks: &BTreeMap<String, Pick>) -> Result<()> {
        let Some((name, version)) = self.chosen else { return Ok(()) };
        let Some(taken) = picks.get(name).map(|pick| &pick.visit.tag.version).filter(|taken| *taken != version) else {
            return Ok(());
        };
        let mut askers: Vec<String> = wanted
            .iter()
            .filter(|w| w.name == name && w.requirement.minimum > *version)
            .map(|w| format!("  {} wants {}\n", w.asked_by, w.requirement.describe()))
            .collect();
        askers.dedup();
        bail!(
            "`{name}` cannot be {version} here. This project would build {taken}, because\n{}\
             Ask for {taken}, or change what needs it",
            askers.concat()
        );
    }

    /// Notes each package a root's manifest asks for that is built later than
    /// it asks only because the lockfile holds the later version.
    ///
    /// **What this prevents: an edit of `khora.toml` that does nothing and
    /// says nothing.** Lowering a requirement is how somebody backs out a bad
    /// release, and the floor that keeps a re-resolution from moving down
    /// keeps that from moving down as well. Not said where another package
    /// needs the later version, since the edit is not what is being held.
    ///
    /// Reads no tags from the network. Whether an earlier release exists is
    /// asked of the last listing kept; on a machine that has none, a
    /// requirement below the first release is reported as if it had been
    /// lowered, which is still true of what is built and what is asked for.
    fn note_held(&mut self, roots: &[Node], wanted: &[Wanted], picks: &BTreeMap<String, Pick>) {
        for (name, pick) in picks {
            let taken = &pick.visit.tag.version;
            let people: Vec<&Wanted> = wanted.iter().filter(|w| w.name == *name && w.asked_by != FLOOR).collect();
            let Some(highest) = people.iter().map(|w| &w.requirement.minimum).max() else { continue };
            let root_of = |w: &Wanted| roots.iter().find(|root| root.holder == w.asked_by);
            let Some((ask, root)) = people
                .iter()
                .filter(|w| w.requirement.minimum == *highest)
                .find_map(|w| root_of(w).map(|root| (*w, root)))
            else {
                continue;
            };
            let key = (ask.url.clone(), ask.subdir.clone());
            let kept;
            let tags = match self.tag_lists.get(&key) {
                Some(tags) => tags,
                None => {
                    kept = versions::kept(&ask.url, ask.subdir.as_deref(), &self.store.root().with_file_name("tags"));
                    &kept
                }
            };
            let unheld = versions::lowest_accepted(tags, &ask.requirement).map_or(highest, |tag| &tag.version);
            if unheld >= taken {
                continue;
            }
            let quoted = |text: &str| if text.contains(char::is_whitespace) { format!("\"{text}\"") } else { text.to_string() };
            let subdir = ask.subdir.as_deref().map(|s| format!(" --subdir {}", quoted(s))).unwrap_or_default();
            // The one who asks may be another member, or a package the
            // command was given a path to: without this, the command as
            // pasted adds a dependency to whatever is in the working directory.
            let path = if same(&root.base, Path::new(".")) {
                String::new()
            } else {
                format!(" --path {}", quoted(&from_here(&root.base).display().to_string()))
            };
            self.notes.push(format!(
                "`{name}` is built at {taken}, which khora.lock holds. `{}` asks for {}, and an edit of \
                 khora.toml does not move a locked version down. To move it:\n    \
                 khora install {}{subdir} --version \"{}\"{path}",
                ask.asked_by,
                ask.requirement.describe(),
                quoted(&ask.url),
                ask.requirement
            ));
        }
    }

    /// The version the lockfile records for `want`, if it meets the
    /// requirement and is in the store. Reads nothing from the network.
    fn locked_visit(&mut self, want: &Wanted) -> Result<Option<Visit>> {
        let Some(entry) = self.existing.get(&want.name) else { return Ok(None) };
        if entry.url.as_deref() != Some(want.url.as_str()) || entry.path != want.subdir {
            return Ok(None);
        }
        let Some(version) = entry.version.as_deref().and_then(|t| Version::parse(t).ok()) else {
            return Ok(None);
        };
        if !want.requirement.accepts(&version) {
            return Ok(None);
        }
        if self.chosen.is_some_and(|(name, chosen)| name == want.name && *chosen != version) {
            return Ok(None);
        }
        let (Some(commit), Some(sum)) = (entry.revision.clone(), entry.checksum.as_deref()) else {
            return Ok(None);
        };
        let checksum = ContentHash::from_hex(sum);
        // **A recorded commit the store lacks is fetched by its id**, and
        // checked against the recorded hash: a fresh machine with a
        // committed lockfile, `--locked` in CI. Listing the tags instead
        // would ask again what the lockfile already answers. Offline, and in
        // the editor's cached read, nothing is fetched.
        let directory = if self.store.contains(&checksum) {
            let directory = within(&want.name, self.store.path_of(&checksum), want.subdir.as_deref(), &subdir_key(&want.name))
                .with_context(|| format!("resolving `{}`, asked for by `{}`", want.name, want.asked_by))?;
            published(&want.name, &directory)?;
            directory
        } else if self.cached {
            return Ok(None);
        } else if versions::offline() {
            self.absent = Some(format!(
                "`{}` {version}, which khora.lock records, is not in the package store, and an offline \
                 resolution fetches nothing. Run `khora install` once with the network",
                want.name
            ));
            return Ok(None);
        } else {
            let (_, directory) = materialize(
                &want.name,
                &want.url,
                &commit,
                want.subdir.as_deref(),
                self.store,
                self.existing,
                self.cached,
            )
            .with_context(|| {
                format!(
                    "fetching `{}` {version}, the commit khora.lock records, asked for by `{}`",
                    want.name, want.asked_by
                )
            })?;
            directory
        };
        let manifest = package_manifest(&want.asked_by, &want.name, &directory)?;
        let name = format!("{}v{version}", versions::tag_prefix(want.subdir.as_deref()));
        Ok(Some(Visit { tag: Tag { version, name, commit }, checksum, directory, manifest }))
    }

    /// Lists `want`'s tags, takes the lowest it accepts, and reads that
    /// version's manifest.
    fn visit(&mut self, want: &Wanted) -> Result<Visit> {
        let key = (want.url.clone(), want.subdir.clone());
        if !self.tag_lists.contains_key(&key) {
            let cache_dir = self.store.root().with_file_name("tags");
            let tags = versions::tags(&want.url, want.subdir.as_deref(), &cache_dir)
                .with_context(|| format!("resolving `{}`, asked for by `{}`", want.name, want.asked_by))?;
            self.tag_lists.insert(key.clone(), tags);
        }
        let tags = &self.tag_lists[&key];
        let Some(tag) = versions::lowest_accepted(tags, &want.requirement).cloned() else {
            let offered: Vec<String> = tags.iter().map(|t| t.version.to_string()).collect();
            bail!(
                "`{}` asks for `{}` {}, and {} has no such tag (looked for `{}v*`). It has: {}",
                want.asked_by,
                want.name,
                want.requirement.describe(),
                want.url,
                versions::tag_prefix(want.subdir.as_deref()),
                if offered.is_empty() { "no version tags at all".to_string() } else { offered.join(", ") }
            );
        };

        // A moved tag: the lock says this version was another commit.
        if let Some(entry) = self.existing.get(&want.name) {
            if entry.url.as_deref() == Some(want.url.as_str())
                && entry.version.as_deref() == Some(tag.version.to_string().as_str())
                && entry.revision.as_deref().is_some_and(|locked| locked != tag.commit)
            {
                bail!(
                    "`{}` {}: the tag `{}` in {} now points at {}, but khora.lock recorded {} for \
                     that version.\nSomebody moved a published tag. Builds from the lockfile keep \
                     using the recorded commit; this resolution stops rather than choose between \
                     them. Ask the maintainer why the tag moved. To accept the new commit, delete \
                     `{}`'s entry from khora.lock and resolve again",
                    want.name,
                    tag.version,
                    tag.name,
                    want.url,
                    tag.commit,
                    entry.revision.as_deref().unwrap_or_default(),
                    want.name
                );
            }
        }

        let (checksum, directory) = materialize(
            &want.name,
            &want.url,
            &tag.commit,
            want.subdir.as_deref(),
            self.store,
            self.existing,
            self.cached,
        )
        .with_context(|| {
            format!("fetching `{}` {} ({}), asked for by `{}`", want.name, tag.version, tag.name, want.asked_by)
        })?;
        let manifest = package_manifest(&want.asked_by, &want.name, &directory)?;
        // The tag names a version, and the manifest at that commit has to
        // agree, or the version recorded is not the one built.
        let declared = manifest.package().map(|p| p.version.clone()).unwrap_or_default();
        if Version::parse(&declared).map(|v| v.cmp(&tag.version)) != Ok(std::cmp::Ordering::Equal) {
            bail!(
                "the tag `{}` in {} points at a commit whose khora.toml says version `{declared}`. \
                 A version tag and the version it tags have to agree, or the version recorded is \
                 not the one built; ask the maintainer to tag the right commit",
                tag.name,
                want.url,
            );
        }
        Ok(Visit { tag, checksum, directory, manifest })
    }

    /// [`acquire`], once per name and source in a resolution.
    fn acquire_once(&mut self, name: &str, source: &Source, holder: &str) -> Result<(Resolved, Option<Manifest>)> {
        let key = (name.to_string(), source.clone());
        if let Some(found) = self.acquired.get(&key) {
            return Ok(found.clone());
        }
        let package =
            acquire(name, source, self.store, self.existing, self.locked, self.cached, self.moving, &mut self.notes)?;
        let child = if package.directory.join("khora.toml").is_file() {
            Some(package_manifest(holder, name, &package.directory)?)
        } else {
            None
        };
        self.acquired.insert(key, (package.clone(), child.clone()));
        Ok((package, child))
    }
}

/// Records a version read, and queues its manifest the first time.
fn note_visit(
    name: &str,
    visit: Visit,
    store: &Store,
    visited: &mut BTreeMap<(String, String), Visit>,
    queue: &mut VecDeque<Node>,
    versions_of: &mut BTreeMap<String, (String, Version)>,
) {
    let key = (name.to_string(), visit.tag.version.to_string());
    if let std::collections::btree_map::Entry::Vacant(slot) = visited.entry(key) {
        let holder = format!("{name} {}", visit.tag.version);
        versions_of.insert(holder.clone(), (name.to_string(), visit.tag.version.clone()));
        queue.push_back(Node {
            holder,
            manifest: visit.manifest.clone(),
            base: visit.directory.clone(),
            repository: Some(store.path_of(&visit.checksum)),
        });
        slot.insert(visit);
    }
}

/// For each package, the version Minimal Version Selection takes.
///
/// **Selection reads every version anybody asked for; conflicts only the
/// versions in the build.** The highest minimum counts every requirement
/// read, as Go's MVS does: a requirement of a version that is not chosen
/// can only raise another package, never lower it. But whether two
/// requirements disagree -- two lines, an `=` or a range bound -- is asked
/// only of requirements written by a root, or by the chosen version of a
/// package the build reaches. A version nobody builds does not get to
/// refuse a program: `a = "1.0"` raised to a 1.2.0 by another package
/// leaves a 1.0.0's wish for an older line of `c` out of it.
fn choose(
    wanted: &[Wanted],
    visited: &BTreeMap<(String, String), Visit>,
    tag_lists: &BTreeMap<(String, Option<String>), Vec<Tag>>,
) -> Result<BTreeMap<String, Pick>> {
    let mut by_name: BTreeMap<&str, Vec<&Wanted>> = BTreeMap::new();
    for want in wanted {
        by_name.entry(want.name.as_str()).or_default().push(want);
    }

    // The selection, from every requirement read.
    let mut chosen: BTreeMap<&str, (&Wanted, Tag)> = BTreeMap::new();
    for (name, asks) in &by_name {
        let first = asks[0];
        if let Some(other) = asks.iter().find(|w| !w.same_package(first)) {
            let place = |w: &Wanted| {
                format!("{}{}", w.url, w.subdir.as_deref().map(|s| format!(" ({s})")).unwrap_or_default())
            };
            bail!(
                "`{name}` is asked for from two different places:\n  {} wants {}\n  {} wants {}\n\
                 A name means one package in a program",
                first.asked_by,
                place(first),
                other.asked_by,
                place(other),
            );
        }
        // A floor from the lock is not somebody asking, and never listed as
        // one: it is not somebody to go and upgrade.
        let people: Vec<&Wanted> = asks.iter().copied().filter(|w| w.asked_by != FLOOR).collect();
        // A floor stands only where every person asking accepts it.
        let counted = asks.iter().copied().filter(|w| {
            w.asked_by != FLOOR || people.iter().all(|p| p.requirement.accepts(&w.requirement.minimum))
        });
        let highest = counted
            .max_by(|a, b| a.requirement.minimum.cmp(&b.requirement.minimum))
            .expect("at least one asker");
        let tags = &tag_lists[&(highest.url.clone(), highest.subdir.clone())];
        let tag = versions::lowest_accepted(tags, &highest.requirement).expect("visited, so it has a tag");
        chosen.insert(name, (highest, tag.clone()));
    }

    // Which packages the build reaches, through chosen versions only.
    let mut reached: BTreeSet<&str> = BTreeSet::new();
    loop {
        let before = reached.len();
        for want in wanted.iter().filter(|w| w.asked_by != FLOOR) {
            if asked_in_build(want, &reached, &chosen) {
                reached.insert(want.name.as_str());
            }
        }
        if reached.len() == before {
            break;
        }
    }

    let mut picks = BTreeMap::new();
    for (name, asks) in by_name {
        let (highest, tag) = &chosen[name];
        let people: Vec<&Wanted> = asks
            .iter()
            .copied()
            .filter(|w| w.asked_by != FLOOR && asked_in_build(w, &reached, &chosen))
            .collect();

        // Lines first: two of them is the conflict a person most needs
        // explained, and it is known before any tag is compared.
        let mut lines: BTreeMap<String, Vec<&Wanted>> = BTreeMap::new();
        for want in &people {
            if let Some(line) = want.requirement.line() {
                lines.entry(line).or_default().push(want);
            }
        }
        if lines.len() > 1 {
            let mut text = format!("`{name}` is asked for on {} incompatible lines:\n", lines.len());
            for want in lines.values().flatten() {
                text.push_str(&format!("  {} wants {}\n", want.asked_by, want.requirement.describe()));
            }
            text.push_str(
                "A program holds one version of each package, and versions on different lines \
                 are not promised to be compatible. Move the askers onto one line: upgrade the \
                 one that is behind, or ask its maintainer to.",
            );
            bail!(text);
        }

        if people.iter().any(|w| !w.requirement.accepts(&tag.version)) {
            let mut text = format!(
                "`{name}` has no version every asker accepts: the highest minimum is {}, and\n",
                tag.version
            );
            for want in &people {
                text.push_str(&format!("  {} wants {}\n", want.asked_by, want.requirement.describe()));
            }
            text.push_str(
                "A program holds one version of each package, chosen as the highest minimum \
                 anybody asked for. Change the requirement that stops short of it, or ask its \
                 maintainer to.",
            );
            bail!(text);
        }
        let visit = visited[&(name.to_string(), tag.version.to_string())].clone();
        picks.insert(name.to_string(), Pick { url: highest.url.clone(), subdir: highest.subdir.clone(), visit });
    }
    Ok(picks)
}

/// Whether `want` was written by a root, or by the chosen version of a
/// package the build reaches.
fn asked_in_build(want: &Wanted, reached: &BTreeSet<&str>, chosen: &BTreeMap<&str, (&Wanted, Tag)>) -> bool {
    match &want.from {
        None => true,
        Some((asker, version)) => {
            reached.contains(asker.as_str())
                && chosen.get(asker.as_str()).is_some_and(|(_, tag)| tag.version == *version)
        }
    }
}

/// The manifest of the package `name` at `directory`, refusing a workspace
/// root and a package that answers to another name.
fn package_manifest(holder: &str, name: &str, directory: &Path) -> Result<Manifest> {
    let parsed = read_manifest(&directory.join("khora.toml"))?;
    let Some(declared) = parsed.package() else {
        bail!(
            "`{holder}` asks for `{name}`, but {} is a workspace root rather \
             than a package. Point at one of its members with `subdir`",
            directory.display()
        );
    };
    if declared.name != *name {
        bail!(
            "`{holder}` asks for `{name}`, but the package at {} calls itself \
             `{}`. A dependency's name has to be the name it answers to",
            directory.display(),
            declared.name
        );
    }
    Ok(parsed)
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

/// `directory` as somebody in the working directory would write it, and the
/// same however it was reached: a member is `./two` when it is the one being
/// built and an absolute path when it is another.
fn from_here(directory: &Path) -> PathBuf {
    let Ok(real) = directory.canonicalize() else { return directory.to_path_buf() };
    let here = Path::new(".").canonicalize().ok();
    match here.and_then(|here| real.strip_prefix(here).map(Path::to_path_buf).ok()) {
        Some(below) => below,
        None => khora_manifest::readable(real),
    }
}

/// Whether two paths name the same directory.
fn same(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

/// Gets one `rev` or `path` package's files onto disk, verifying anything the
/// lockfile pins.
#[allow(clippy::too_many_arguments)]
fn acquire(
    name: &str,
    source: &Source,
    store: &Store,
    locked_to: &Lockfile,
    locked: bool,
    cached: bool,
    moving: Moving<'_>,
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
                version: None,
                new_to_lock: false,
            })
        }
        Source::Git { url, rev, subdir } => {
            let offline = versions::offline();
            // A lockfile's revision wins over the manifest's, which is the
            // whole point of having one: `rev = "main"` must keep meaning the
            // commit it meant when it was locked.
            //
            // **But only for the `rev` it was locked for.** Taken by URL alone,
            // the pin also answered an edited `rev`, so `v0.1.0` changed to
            // `v0.2.0` resolved as unchanged and built v0.1.0.
            //
            // **Nor is a pin for a `version` one for a `rev`.** That entry
            // answered a requirement, and taking it as an unrecorded `rev`'s
            // pin built the version's commit for `rev = "main"`, and recorded
            // it as what `main` names.
            let mut asked_for = Some(rev.clone());
            let pinned = locked_to
                .pinned_revision(name, url)
                .filter(|_| locked_to.get(name).is_some_and(|entry| entry.version.is_none()));
            let wanted = match (pinned, locked_to.requested(name)) {
                // `khora update`: the commit the `rev` names now. **A branch
                // moves; a tag or commit id that names another commit than the
                // one recorded for it was moved by somebody**, and is refused
                // as a moved version tag is, rather than shown as one more
                // line of what the update changed.
                _ if moving.includes(name) => {
                    if offline {
                        bail!(
                            "`{name}` cannot be moved to what `rev = \"{rev}\"` names now while \
                             offline: that needs {url}"
                        );
                    }
                    let named = fetch::resolve_ref(url, rev)?;
                    match (pinned, locked_to.requested(name)) {
                        (Some(pinned), Some(asked))
                            if asked == rev
                                && !named.branch
                                && !named.is(pinned)
                                && named.branch_beside.as_deref() != Some(pinned) =>
                        {
                            if named.branch_beside.is_some() {
                                bail!(
                                    "`{name}`: {url} has a tag and a branch called `{rev}`. The tag \
                                     names {}, and khora.lock recorded {pinned}, which is neither: \
                                     Khora up to 0.5.0-rc.2 took the branch, and this one takes the \
                                     tag. Builds from the lockfile keep using the recorded commit. \
                                     Write `rev = \"refs/heads/{rev}\"` to follow the branch, or \
                                     delete `{name}`'s entry from khora.lock and resolve again to \
                                     take the tag",
                                    named.id
                                )
                            }
                            bail!(
                                "`{name}`: `rev = \"{rev}\"` in {url} now names {}, but khora.lock \
                                 recorded {pinned} for it, and it is not a branch.\nSomebody moved \
                                 a published tag. Builds from the lockfile keep using the recorded \
                                 commit; `khora update` stops rather than choose between them. Ask \
                                 the maintainer why the tag moved. To accept the new commit, delete \
                                 `{name}`'s entry from khora.lock and resolve again",
                                named.id
                            )
                        }
                        _ => named.id,
                    }
                }
                (Some(pinned), Some(asked)) if asked == rev => pinned.to_string(),
                // A lockfile that did not record what its pin answered. The
                // editor's cached read and an offline one ask nobody, and keep
                // the pin.
                (Some(pinned), None) if cached || offline => pinned.to_string(),
                (Some(pinned), None) => match fetch::resolve_ref(url, rev) {
                    // **A branch keeps its pin**, as in 0.4: the commit it was
                    // at when locked is what the lockfile means by it, and
                    // the branch having moved since is not a request to move.
                    // Recorded as the pin for this `rev`, so the next build
                    // takes the pin without asking.
                    // So does a name that a tag has too: this lockfile's
                    // toolchain took the branch.
                    Ok(named) if named.branch || named.branch_beside.is_some() => pinned.to_string(),
                    // The commit, or the annotated tag an older toolchain
                    // recorded for it: either way the pin stands.
                    Ok(named) if named.is(pinned) => pinned.to_string(),
                    Ok(named) => {
                        if locked {
                            bail!(
                                "`{name}` is locked to {pinned}, and `rev = \"{rev}\"` names {}; \
                                 `--locked` says not to change the lockfile",
                                named.id
                            );
                        }
                        named.id
                    }
                    // **Nobody to ask** -- the repository moved or went away.
                    // The pin is what this lockfile has been building, and the
                    // store may hold it: keep it, as 0.4 did, and leave `rev`
                    // unrecorded so that the next build that can ask checks
                    // it. Said, because the build is taking the lockfile's
                    // word for a `rev` it could not check.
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
                (Some(_), Some(_)) | (None, _) if offline && !is_commit_id(rev) => bail!(
                    "`{name}` asks for `rev = \"{rev}\"`, and which commit that names is a \
                     question for {url}, which an offline resolution does not ask. Resolve \
                     once with the network, or name a full commit id"
                ),
                (Some(_), Some(_)) | (None, _) => fetch::resolve_revision(url, rev)?,
            };

            let (checksum, root) = materialize(name, url, &wanted, subdir.as_deref(), store, locked_to, cached)?;
            Ok(Resolved {
                name: name.to_string(),
                source: Source::Git { url: url.clone(), rev: wanted, subdir: subdir.clone() },
                directory: root,
                checksum: Some(checksum),
                requested_by: Vec::new(),
                requested: asked_for,
                version: None,
                new_to_lock: false,
            })
        }
    }
}

fn is_commit_id(rev: &str) -> bool {
    rev.len() == 40 && rev.chars().all(|c| c.is_ascii_hexdigit())
}

/// Puts `commit` of `url` in the store unless it is there already, and
/// returns its hash and the package's directory inside it.
///
/// **Found without a fetch** when the lockfile pins this commit to a hash the
/// store holds, or when the store's commit index knows it. The second is what
/// lets a resolution with no lockfile find, offline, what an earlier one
/// fetched: the store is keyed by content, and a commit id says nothing about
/// content until the commit has been fetched once.
pub(crate) fn materialize(
    name: &str,
    url: &str,
    commit: &str,
    subdir: Option<&str>,
    store: &Store,
    locked_to: &Lockfile,
    cached: bool,
) -> Result<(ContentHash, PathBuf)> {
    let source = Source::Git { url: url.to_string(), rev: commit.to_string(), subdir: subdir.map(str::to_string) };
    let pinned = locked_to.pinned(name, &source);
    let known = pinned.clone().or_else(|| store.recall(url, commit));
    if let Some(hash) = known.filter(|hash| store.contains(hash)) {
        let root = within(name, store.path_of(&hash), subdir, &subdir_key(name))?;
        published(name, &root)?;
        return Ok((hash, root));
    }

    if cached {
        bail!("`{name}` is missing from the package store");
    }
    if versions::offline() {
        bail!(
            "`{name}` at {commit} is not in the package store, and an offline resolution \
             fetches nothing. Resolve once with the network"
        );
    }
    let staged = fetched(name, url, commit, store)?;
    let (checksum, directory) = store.insert(&staged)?;

    // The commit id says what the server claimed. This says what arrived.
    // They disagreeing is the case the lockfile exists for.
    if let Some(pinned) = pinned {
        if pinned != checksum {
            bail!(
                "`{name}` at {commit} does not hash to what the lockfile records.\n  \
                 locked:   {pinned}\n  arrived:  {checksum}\n\
                 The same commit id produced different bytes, which should be \
                 impossible. Do not build this until you know why"
            );
        }
    }
    store.remember(url, commit, &checksum);

    let root = within(name, directory, subdir, &subdir_key(name))?;
    published(name, &root)?;
    Ok((checksum, root))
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
///
/// **What this refuses: a checkout whose links lead out of it, and a
/// `subdir` that is one of them.** [`crate::links`] has the first, asked here
/// because every way to a package in the store comes through here. The second
/// is for a link that leaves alone, one named `target`.
/// [`khora_manifest::address::subdir_problem`] has read the spelling only. A
/// directory that is not there passes: the caller is about to look for its
/// `khora.toml` and say so better.
///
/// `package` and `key`, where the `subdir` was written, are for the messages.
pub(crate) fn within(package: &str, checkout: PathBuf, subdir: Option<&str>, key: &str) -> Result<PathBuf> {
    crate::links::contained(package, &checkout)?;
    let Some(inner) = subdir else { return Ok(checkout) };
    let root = checkout.join(inner);
    if root.exists() && !lands_inside(&root, &checkout) {
        bail!(
            "`{key}`: `{inner}` is a link to a directory outside the repository it is in, which is \
             this machine's and not the package's"
        );
    }
    Ok(root)
}

/// `commit` of `url` in a new staging directory, its links looked at.
///
/// **Before [`Store::insert`], which hashes it**: hashing follows links. A
/// checkout refused is removed, or the thousandth try at one would find no
/// name left to stage under.
pub(crate) fn fetched(package: &str, url: &str, commit: &str, store: &Store) -> Result<PathBuf> {
    let staged = store.staging(package)?;
    let done = fetch::checkout(url, commit, &staged).and_then(|()| crate::links::contained(package, &staged));
    if let Err(why) = done {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(why);
    }
    Ok(staged)
}

/// The manifest key of the `subdir` of the dependency `name`.
fn subdir_key(name: &str) -> String {
    format!("dependencies.{name}.subdir")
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
pub(crate) fn published(name: &str, root: &Path) -> Result<()> {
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
