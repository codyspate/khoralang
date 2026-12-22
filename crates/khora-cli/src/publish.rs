//! `khora publish`: a release is a version tag, created behind checks.
//!
//! There is no registry server, so publishing a version means tagging the
//! commit `<subdir>/v<version>` (or `v<version>` for a package at the
//! repository root) and pushing the tag. Dependents' resolvers find it there.
//! What this command adds over typing `git tag` is everything that should
//! stop the tag:
//!
//! - **a tag the resolver would refuse.** The tag's version has to be what
//!   the manifest says *at the tagged commit*, after workspace inheritance;
//!   a resolver refuses a tag that disagrees, so a release that disagreed
//!   would be a version nobody can depend on. Read from the commit, not from
//!   the working tree, because the commit is what gets tagged.
//! - **a bump smaller than the API change.** The public API at the commit is
//!   compared with the previous release's (`khora_doc::api_diff`), and a
//!   removed or changed item on the same line is refused, naming each one.
//!   There is no override: the fix is the right version number.
//! - **a release that is not newer than its line,** or one that starts a
//!   line anywhere but `x.0.0` (or `0.y.0`), or one that already exists.
//! - **a tag nobody else can fetch:** uncommitted changes in the package, or
//!   a commit the remote does not have.
//! - **a package that does not build, test, format or document,** and a
//!   `path` dependency, which no dependent can follow.
//! - **a package only its author can build.** Those checks run on a copy of
//!   the commit, not on the working tree, whose files git ignores are in no
//!   release; every module it exports has to be under its own name; and a
//!   program that does nothing but depend on it has to compile.
//!
//! **What the copy costs** is a checkout of the repository at one commit into
//! the temporary directory, a build with nothing reused from the working
//! tree's, and one more check for the dependent. A `path` sibling in the same
//! repository is in the copy, and one outside it is not; either is refused
//! anyway. A generated file has to be committed, as it does for anybody who
//! depends on the package. An interrupted run leaves the copy behind.
//!
//! **`--dry-run` runs every check and reports every problem**, rather than
//! stopping at the first, and creates nothing. Without it, any problem
//! refuses, and the tag is created and pushed only when there are none.
//!
//! What it cannot see: a behavior change behind an unchanged signature. The
//! API comparison is syntactic, and its errors all run toward asking for a
//! larger bump than needed.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_doc::api_diff::{self, Bump, Change};
use khora_manifest::requirement::line;
use khora_manifest::{Dependency, Manifest, Requirement, Version};
use khora_pkg::versions::{self, Tag};

/// What a run found that stops the tag, and what it found worth saying.
#[derive(Default)]
struct Findings {
    refused: Vec<String>,
}

impl Findings {
    fn refuse(&mut self, why: String) {
        println!("  refused: {why}");
        self.refused.push(why);
    }
}

/// Checks, tags and pushes the package at or above `path`; with `dry_run`,
/// checks and reports only. Answers whether everything passed.
pub fn publish(path: &Path, dry_run: bool) -> Result<bool> {
    let manifest_path = super::nearest_manifest(path).with_context(|| {
        format!("no `khora.toml` in {} or any directory above it, so there is no package to publish", path.display())
    })?;
    let parsed = Manifest::load(&manifest_path).map_err(|e| anyhow::anyhow!("{e}"))?.manifest;
    let Some(package) = parsed.package.clone() else {
        bail!(
            "{} is a workspace root, and a release is of one package. Run it in a member, or \
             with `--path <member>`",
            manifest_path.display()
        );
    };
    let directory = manifest_path
        .parent()
        .unwrap_or(Path::new("."))
        .canonicalize()
        .with_context(|| format!("finding the directory of {}", manifest_path.display()))?;
    let top = PathBuf::from(
        git(&directory, &["rev-parse", "--show-toplevel"])
            .context("a release is a git tag, so the package has to be in a git repository")?
            .trim(),
    )
    .canonicalize()
    .context("finding the repository's root")?;
    let subdir = relative(&directory, &top);
    let prefix = versions::tag_prefix(subdir.as_deref());
    let version = Version::parse(&package.version).map_err(|why| anyhow::anyhow!("`version`: {why}"))?;
    let tag = format!("{prefix}v{version}");
    let head = git(&top, &["rev-parse", "HEAD"])?.trim().to_string();
    println!("{} {} {version} as `{tag}`", if dry_run { "checking" } else { "publishing" }, package.name);

    let mut found = Findings::default();
    if version.build.is_some() {
        found.refuse(format!(
            "`{version}` carries build metadata, which is not part of a version's order: two such \
             tags would be one version at two commits, and resolvers ignore them"
        ));
    }

    clean(&top, subdir.as_deref(), &mut found)?;
    // The commit's manifest from here on: it is the one a resolver reads.
    let committed = match committed_manifest(&top, &head, subdir.as_deref()) {
        Ok(manifest) => {
            agrees(&manifest, &head, &package.name, &version, &tag, &mut found);
            manifest
        }
        Err(why) => {
            found.refuse(format!("reading the manifest at the commit it would tag: {why:#}"));
            parsed
        }
    };
    if committed.package().is_some_and(|p| p.publish != Some(true)) {
        found.refuse(
            "the manifest has no `publish = true` under `[package]`: that line is how a \
             repository says a package is offered, and resolvers refuse one without it"
                .to_string(),
        );
    }
    let origin = git(&top, &["remote", "get-url", "origin"]).ok().map(|url| url.trim().to_string());
    let remote = on_remote(&top, &head, origin.as_deref(), &mut found);

    let local = git(&top, &["show-ref", "--tags", "-d"]).unwrap_or_default();
    let remote = remote.map(|listing| versions::parse_listing(&listing, &prefix));
    let mut tags = versions::parse_listing(&local, &prefix);
    if let Some(remote) = remote {
        // **A tag that is only here is no release.** An interrupted run
        // leaves one, and it was reported as a version already published.
        if tags.iter().any(|t| t.name == tag) && !remote.iter().any(|t| t.name == tag) {
            found.refuse(format!(
                "`{tag}` exists in this repository and not on `origin`, so {version} is not released: \
                 an interrupted publish leaves such a tag. Delete it with `git tag -d {tag}` and \
                 publish again"
            ));
            tags.retain(|t| t.name != tag);
        }
        // Where both have a tag, what `origin` has is what a dependent gets.
        tags.retain(|t| !remote.iter().any(|r| r.name == t.name));
        tags.extend(remote);
        tags.sort_by(|a, b| a.version.cmp(&b.version));
    }
    ordered(&tags, &tag, &version, &mut found);
    dependencies(&committed, &mut found);

    let previous = previous_release(&tags, &version);
    match previous {
        None => println!("  first release: there is no earlier version to compare the API with"),
        Some(previous) => {
            let after = Released { commit: &head, manifest: &committed };
            api(&top, after, subdir.as_deref(), origin.is_some(), previous, &version, &mut found)?;
        }
    }

    checks(&top, &directory, &head, subdir.as_deref(), &package.name, &mut found);
    index_hint(&package.name, origin.as_deref(), subdir.as_deref());

    if !found.refused.is_empty() {
        println!();
        println!(
            "{} {} problem(s); nothing was tagged:",
            if dry_run { "a publish would refuse:" } else { "refused:" },
            found.refused.len()
        );
        for why in &found.refused {
            println!("  - {why}");
        }
        return Ok(false);
    }

    let message = format!("{} {version}", package.name);
    if dry_run {
        println!();
        println!("dry run: every check passed and nothing was tagged. `khora publish` would run:");
        println!("  git tag -a {tag} -m \"{message}\" {head}");
        println!("  git push origin refs/tags/{tag}");
        return Ok(true);
    }
    git(&top, &["tag", "-a", "-m", &message, "--", &tag, &head])?;
    if let Err(why) = git(&top, &["push", "--quiet", "--", "origin", &format!("refs/tags/{tag}")]) {
        // A tag only this machine has is one somebody will push later by
        // accident, from whatever the commit is by then.
        let _ = git(&top, &["tag", "-d", "--", &tag]);
        return Err(why.context(format!("pushing `{tag}`; the local tag was deleted again")));
    }
    println!();
    println!("published {} {version}: `{tag}` at {head}", package.name);
    Ok(true)
}

/// `inner` relative to `top`, with `/` separators, or `None` at the root.
fn relative(inner: &Path, top: &Path) -> Option<String> {
    let rest = inner.strip_prefix(top).ok()?;
    let parts: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// The manifests a package's own manifest can inherit from: every
/// `khora.toml` on the way from `subdir` up to the repository root.
fn manifest_chain(subdir: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut here: Vec<&str> = subdir.map(|s| s.split('/').collect()).unwrap_or_default();
    loop {
        out.push(if here.is_empty() { "khora.toml".to_string() } else { format!("{}/khora.toml", here.join("/")) });
        if here.pop().is_none() {
            break;
        }
    }
    out
}

/// Refuses uncommitted changes to the package or to a manifest it inherits
/// from: those are what the tag's commit would not have. Changes elsewhere
/// in the repository are not the package's, and do not stop it.
fn clean(top: &Path, subdir: Option<&str>, found: &mut Findings) -> Result<()> {
    let mut watched = vec![subdir.unwrap_or(".").to_string()];
    watched.extend(manifest_chain(subdir).into_iter().skip(1).filter(|m| top.join(m).is_file()));
    let mut args = vec!["status", "--porcelain", "--untracked-files=all", "--"];
    args.extend(watched.iter().map(String::as_str));
    let status = git(top, &args)?;
    if !status.trim().is_empty() {
        let files: Vec<&str> = status.lines().map(|l| l.get(3..).unwrap_or(l)).collect();
        found.refuse(format!(
            "uncommitted changes, which the tag's commit would not have: {}. Commit them first",
            files.join(", ")
        ));
    }
    Ok(())
}

/// Refuses a tag whose commit's manifest says another version, or another
/// name, than the one being published -- the tag a resolver refuses.
fn agrees(committed: &Manifest, head: &str, name: &str, version: &Version, tag: &str, found: &mut Findings) {
    let Some(package) = committed.package() else {
        found.refuse("the manifest at the commit it would tag has no `[package]`".to_string());
        return;
    };
    // Compared as versions, so that two spellings of one are not a change.
    if Version::parse(&package.version).as_ref() != Ok(version) {
        found.refuse(format!(
            "the manifest says version {version}, so the tag would be `{tag}`, but the commit \
             it would tag ({}) says version {}. Resolvers refuse a tag that \
             disagrees with its commit's manifest. Commit the version change first",
            &head[..12.min(head.len())],
            package.version
        ));
    }
    if package.name != name {
        found.refuse(format!(
            "the manifest says the package is `{name}`, but at the commit it would tag it is \
             `{}`. Commit the change first",
            package.name
        ));
    }
}

/// The package's manifest as it is at `rev`, after workspace inheritance:
/// what a resolver reading the tag will see.
fn committed_manifest(top: &Path, rev: &str, subdir: Option<&str>) -> Result<Manifest> {
    let scratch = Scratch::new("publish-manifest")?;
    for manifest in manifest_chain(subdir) {
        let Ok(text) = git(top, &["show", "--end-of-options", &format!("{rev}:{manifest}")]) else { continue };
        let at = scratch.0.join(&manifest);
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&at, text)?;
    }
    let own = scratch.0.join(manifest_chain(subdir).remove(0));
    if !own.is_file() {
        bail!("there is no `khora.toml` for the package at {rev}");
    }
    Ok(Manifest::load_for_resolution(&own).map_err(|e| anyhow::anyhow!("{e}"))?.manifest)
}

/// Refuses a commit `origin` does not have, and answers what `origin` lists
/// (`git ls-remote` output) for the tag checks.
fn on_remote(top: &Path, head: &str, origin: Option<&str>, found: &mut Findings) -> Option<String> {
    let Some(origin) = origin else {
        found.refuse(
            "the repository has no remote called `origin`: a release is published by pushing its \
             tag there, and dependents fetch it from there"
                .to_string(),
        );
        return None;
    };
    let listing = match git(top, &["ls-remote", "origin"]) {
        Ok(listing) => listing,
        Err(why) => {
            found.refuse(format!("could not ask {origin} what it has: {why:#}"));
            return None;
        }
    };
    let heads: Vec<&str> = listing
        .lines()
        .filter_map(|l| l.split_once(char::is_whitespace))
        .filter(|(_, reference)| reference.trim().starts_with("refs/heads/"))
        .map(|(id, _)| id)
        .collect();
    let reachable = heads.iter().any(|id| {
        *id == head || git(top, &["merge-base", "--is-ancestor", "--", head, id]).is_ok()
    });
    if !reachable {
        found.refuse(format!(
            "{origin} has no branch containing {}: push the commit first, or dependents could \
             find the tag and not the commit it names",
            &head[..12.min(head.len())]
        ));
    }
    Some(listing)
}

/// Refuses a version that is already tagged, that is not newer than every
/// release on its line, or that starts a line anywhere but its beginning.
fn ordered(tags: &[Tag], tag: &str, version: &Version, found: &mut Findings) {
    if let Some(existing) = tags.iter().find(|t| t.name == tag) {
        found.refuse(format!(
            "`{tag}` already exists, at {}: {version} is published, and a published version is \
             never moved. Raise `version` in the manifest",
            &existing.commit[..12.min(existing.commit.len())]
        ));
        return;
    }
    // **At `0.0.z` every version is a line of its own**, so "newer than its
    // line" would ask nothing, and 0.0.3 went out after 0.0.5. There the
    // whole of 0.0 is what a release has to be newer than.
    let zero = |v: &Version| v.major == 0 && v.minor == 0;
    let beside = |v: &Version| line(v) == line(version) || (zero(v) && zero(version));
    match tags.iter().map(|t| &t.version).filter(|v| beside(v)).max() {
        Some(newest) if newest > version => found.refuse(format!(
            "{newest} is already out on the {} line, and a release has to be newer than every \
             release on its line",
            if zero(version) { "0.0.x".to_string() } else { line(version) }
        )),
        Some(_) => {}
        None => {
            let starts = if version.major > 0 {
                version.minor == 0 && version.patch == 0
            } else {
                version.minor == 0 || version.patch == 0
            };
            if !starts {
                let first = if version.major > 0 {
                    format!("{}.0.0", version.major)
                } else {
                    format!("0.{}.0", version.minor)
                };
                found.refuse(format!(
                    "{version} would be the first release on the {} line, which starts at {first}",
                    line(version)
                ));
            }
        }
    }
}

/// Refuses a `path` dependency, which a dependent cannot follow, and warns
/// about a `rev` one, which pins a commit nobody released.
fn dependencies(manifest: &Manifest, found: &mut Findings) {
    for (name, dependency) in &manifest.dependencies {
        if dependency.path.is_some() {
            found.refuse(format!(
                "`{name}` is a `path` dependency, which a dependent resolving this release cannot \
                 follow, in the same repository or not. Depend on a release of it instead"
            ));
        } else if let Some(rev) = &dependency.rev {
            println!(
                "  warning: `{name}` is pinned by `rev = \"{rev}\"`, a commit rather than a release; \
                 a dependent gets that commit whatever else asks for `{name}`"
            );
        }
    }
}

/// The release to compare with: the newest release on `version`'s own line
/// that is not newer than it (the version itself, when it is out already,
/// so that the answer says what to raise it to), or, for the first release
/// of a line, the newest release before it at all.
///
/// **Never a pre-release.** A candidate promises nothing to code written
/// against an earlier candidate, while the release it leads to promises
/// everything the release before it did. Compared with `1.3.0-rc.1`, every
/// `1.3.0-rc.2` was refused (a candidate's next version is its own release),
/// and a removal made after the candidate went out as `1.3.0`.
fn previous_release<'t>(tags: &'t [Tag], version: &Version) -> Option<&'t Tag> {
    let releases = || tags.iter().filter(|t| t.version.pre.is_none());
    releases()
        .filter(|t| line(&t.version) == line(version) && t.version <= *version)
        .max_by(|a, b| a.version.cmp(&b.version))
        .or_else(|| releases().filter(|t| t.version < *version).max_by(|a, b| a.version.cmp(&b.version)))
}

/// The start of a changed dependency's path in the list of changes. No item's
/// path starts so: each has its module first.
const DEPENDENCY: &str = "dependency ";

/// The dependencies `now` asks for in a way that conflicts with how `before`
/// asked, as breaking changes.
///
/// **One program holds one version of each package**, so this release cannot
/// be built beside anything that still asks for the dependency as the last
/// one did. With `c` moved from `1.1` to `2.0`, every program that also uses
/// `c` 1.x stops resolving when it takes the release, with no code changed on
/// either side. What it costs: a larger bump than the library's own API needs
/// each time a dependency moves to a new line, even when none of its users
/// use that dependency themselves, which nothing here can see.
///
/// A dependency added is not one: only a program that already uses another
/// line of it notices. One removed conflicts with nothing.
fn moved_dependencies(before: &Manifest, now: &Manifest) -> Vec<Change> {
    let written = |d: &Dependency| {
        [("git", &d.git), ("subdir", &d.subdir), ("version", &d.version), ("rev", &d.rev), ("tag", &d.tag)]
            .iter()
            .filter_map(|(key, value)| value.as_ref().map(|value| format!("{key} = \"{value}\"")))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut moved = Vec::new();
    for (name, was) in &before.dependencies {
        let Some(is) = now.dependencies.get(name) else { continue };
        // A `path` one could not be followed, so nobody holds it.
        if was.path.is_none() && is.path.is_none() && conflicts(was, is) {
            moved.push(Change::Changed {
                path: format!("{DEPENDENCY}{name}"),
                before: written(was),
                after: written(is),
            });
        }
    }
    moved
}

/// Whether a program asking for a package as `was` does, on the line `was`
/// starts from, cannot also hold what `is` asks for.
fn conflicts(was: &Dependency, is: &Dependency) -> bool {
    if (&was.git, &was.subdir) != (&is.git, &is.subdir) {
        return true;
    }
    let requirement = |d: &Dependency| d.version.as_deref().and_then(|text| Requirement::parse(text).ok());
    match (requirement(was), requirement(is)) {
        (Some(was), Some(is)) => {
            let Ok(line) = Requirement::parse(&was.minimum.to_string()) else { return true };
            // What selection would choose for the two, if both accept it.
            let highest = std::cmp::max(&was.minimum, &is.minimum);
            !line.accepts(highest) || !is.accepts(highest)
        }
        // The same commit, by the same name.
        (None, None) => (&was.rev, &was.tag) != (&is.rev, &is.tag),
        // A commit and a version are never taken for one another.
        (Some(_), None) | (None, Some(_)) => true,
    }
}

/// A commit being released, and its manifest.
struct Released<'a> {
    commit: &'a str,
    manifest: &'a Manifest,
}

impl Released<'_> {
    fn name(&self) -> String {
        self.manifest.package().map(|p| p.name.clone()).unwrap_or_default()
    }
}

/// Compares the public API at `after` with `previous`'s, prints the
/// difference and the smallest version it allows, and refuses a version on
/// the same line that is smaller than that.
fn api(
    top: &Path,
    after: Released<'_>,
    subdir: Option<&str>,
    has_origin: bool,
    previous: &Tag,
    version: &Version,
    found: &mut Findings,
) -> Result<()> {
    if git(top, &["cat-file", "-e", "--", &format!("{}^{{commit}}", previous.commit)]).is_err() && has_origin {
        // Into FETCH_HEAD only: no ref is created in somebody's repository.
        git(top, &["fetch", "--quiet", "--", "origin", &format!("refs/tags/{}", previous.name)])
            .with_context(|| format!("fetching `{}` to compare with", previous.name))?;
    }
    let now = sources_at(top, after.commit, subdir, &after.name()).context("reading the API at the commit to tag")?;
    let before = committed_manifest(top, &previous.commit, subdir)
        .map(|manifest| Released { commit: &previous.commit, manifest: &manifest }.name())
        .or_else(|_| Ok(after.name()))
        .and_then(|name| sources_at(top, &previous.commit, subdir, &name));
    let mut changes = match before {
        Ok(before) => changed(&before, &now),
        // A release this toolchain cannot read is no reason never to make
        // another, but on its line nothing says what this one would break.
        Err(why) if line(&previous.version) == line(version) => {
            found.refuse(format!(
                "the API at `{}` cannot be read, so nothing says whether {version} breaks code written against \
                 it: {why:#}. The first version of a new line may break anything",
                previous.name
            ));
            return Ok(());
        }
        Err(why) => {
            println!("  warning: the API at `{}` cannot be read, so it was not compared: {why:#}", previous.name);
            return Ok(());
        }
    };
    match committed_manifest(top, &previous.commit, subdir) {
        Ok(before) => changes.extend(moved_dependencies(&before, after.manifest)),
        // Nobody can depend on that release with this toolchain either.
        Err(why) => println!(
            "  warning: the manifest at `{}` cannot be read, so its dependencies were not compared: {why:#}",
            previous.name
        ),
    }
    println!("  public API since {} (`{}`):", previous.version, previous.name);
    if changes.is_empty() {
        println!("    no change");
    }
    for change in &changes {
        match change {
            Change::Removed { path, before } => println!("    - removed  {path}\n               was: {before}"),
            Change::Changed { path, before, after } => {
                println!("    ~ changed  {path}\n               was: {before}\n               now: {after}")
            }
            Change::Added { path, breaking: true } => {
                println!("    + added    {path} (every implementor or `match` has to handle it)")
            }
            Change::Added { path, breaking: false } => println!("    + added    {path}"),
        }
    }
    let bump = api_diff::required(&changes, previous.version.major);
    let proposed = next(&previous.version, bump);
    println!("  the smallest version these changes allow: {proposed}");

    // A pre-release stands for the release it is a candidate for: `1.3.0-rc.2`
    // is as large a step as `1.3.0`.
    let mut stands_for = version.clone();
    stands_for.pre = None;
    stands_for.build = None;
    if line(&previous.version) == line(version) && stands_for < proposed {
        let breaking: Vec<String> = changes
            .iter()
            .filter(|c| c.is_breaking())
            .map(|c| match c {
                Change::Removed { path, .. } => format!("removed `{path}`"),
                Change::Changed { path, .. } if path.starts_with(DEPENDENCY) => {
                    format!("changed `{path}`, and one program cannot hold both")
                }
                Change::Changed { path, .. } => format!("changed `{path}`"),
                Change::Added { path, .. } => format!("added `{path}`, which every implementor or `match` has to handle"),
            })
            .collect();
        let why = if !breaking.is_empty() {
            format!("it breaks code written against {}: {}", previous.version, breaking.join("; "))
        } else if changes.is_empty() {
            format!("it is not newer than {}", previous.version)
        } else {
            let added: Vec<&str> = changes.iter().map(Change::path).collect();
            format!("it adds {} since {}", added.join(", "), previous.version)
        };
        found.refuse(format!(
            "{version} is too small a step: {why}. The smallest version that allows it is {proposed}"
        ));
    }
    Ok(())
}

/// The version `bump` moves `from` to. A pre-release moves to its own
/// release, which is what it was a candidate for.
fn next(from: &Version, bump: Bump) -> Version {
    let mut next = from.clone();
    next.build = None;
    if next.pre.take().is_some() {
        return next;
    }
    match bump {
        Bump::Major => {
            next.major += 1;
            next.minor = 0;
            next.patch = 0;
        }
        Bump::Minor => {
            next.minor += 1;
            next.patch = 0;
        }
        Bump::Patch => next.patch += 1,
    }
    next
}

/// One source file of a release, by its path in the repository, and its API.
type Source = (PathBuf, khora_doc::Module);

/// The API of every file of the package `name` at `rev` that a dependent
/// compiles, read as `khora doc` reads it.
///
/// **Which files those are is a dependent's rule and not `src`**: every
/// module under the package's name, wherever in the package it is, and none
/// of the programs in `src/bin`, of a package nested in this one, or of what
/// a build leaves. See [`khora_pkg::offered_files`].
fn sources_at(top: &Path, rev: &str, subdir: Option<&str>, name: &str) -> Result<Vec<Source>> {
    // `-z`, because without it a name outside ASCII is quoted, and `"src/\303\251.kh"`
    // does not end in `.kh`: its whole API was left out.
    let listing = git(top, &["ls-tree", "-r", "-z", "--name-only", "--end-of-options", rev, "--", subdir.unwrap_or(".")])?;
    let prefix = versions::tag_prefix(subdir);
    let files: Vec<&str> = listing.split('\0').filter_map(|file| file.strip_prefix(&prefix)).collect();
    let mut sources = Vec::new();
    for file in khora_pkg::offered_files(&files) {
        let text = git(top, &["show", "--end-of-options", &format!("{rev}:{prefix}{file}")])?;
        let parsed = khora_syntax::parse(&text);
        if !parsed.ok() {
            bail!("{prefix}{file} does not parse at {rev}");
        }
        let module = khora_doc::module_of(&parsed.source_file());
        if khora_pkg::module_belongs_to(module.path.as_deref(), name) {
            sources.push((PathBuf::from(file), module));
        }
    }
    Ok(sources)
}

/// What changed from `before` to `now` on any platform.
///
/// **Once for each, because a module may be written once for each**, as
/// `socket_linux.kh` and `socket_windows.kh`. Taken together they are one
/// module with the first file's signatures, and a function that changed in
/// the second had changed for nobody. WebAssembly and plugins are asked about
/// only if the release before had a file for them: a package that never ran
/// there breaks nobody there.
fn changed(before: &[Source], now: &[Source]) -> Vec<Change> {
    let on = |sources: &[Source], target: &str| {
        let files = sources.iter().filter(|(file, _)| khora_db::selected_for_target(file, target));
        khora_doc::merge(files.map(|(_, module)| module.clone()).collect())
    };
    let native = ["linux", "macos", "windows"];
    let special = |file: &Path| !native.iter().any(|target| khora_db::selected_for_target(file, target));
    let mut out: Vec<Change> = Vec::new();
    for target in ["linux", "macos", "windows", "wasm", "plugin"] {
        let wanted = native.contains(&target)
            || before.iter().any(|(file, _)| special(file) && khora_db::selected_for_target(file, target));
        if !wanted {
            continue;
        }
        for change in api_diff::diff(&on(before, target), &on(now, target)) {
            if !out.contains(&change) {
                out.push(change);
            }
        }
    }
    out.sort_by(|a, b| a.path().cmp(b.path()));
    out
}

/// `khora check`, `khora fmt --check`, `khora test`, and the documentation,
/// on a copy of `head`, and then a program that depends on that copy.
///
/// **What this prevents: a check that passes on files the tag does not
/// have.** The working tree of a clean repository still holds what git
/// ignores, and a source file among it compiled here and for nobody else.
fn checks(top: &Path, directory: &Path, head: &str, subdir: Option<&str>, name: &str, found: &mut Findings) {
    let (scratch, package) = match copied(top, head, subdir, name) {
        Ok(copied) => copied,
        Err(why) => return found.refuse(format!("making a copy of the commit to check: {why:#}")),
    };
    println!(
        "  checking a copy of {}, which is what a dependent gets: {}",
        &head[..12.min(head.len())],
        package.display()
    );
    let before = found.refused.len();
    let here = [package.clone()];
    let checked = super::check_one(&here);
    let compiles = matches!(checked, Ok(true));
    let steps: [(&str, Result<bool>); 4] = [
        ("khora check", checked),
        ("khora fmt --check", super::fmt(&here, true, None)),
        ("khora test", super::test_inside(&package)),
        ("documentation", documents(&package)),
    ];
    for (step, outcome) in steps {
        match outcome {
            Ok(true) => println!("  ok: {step}"),
            Ok(false) => found.refuse(format!("`{step}` failed (its output is above)")),
            Err(why) => found.refuse(format!("`{step}` failed: {why:#}")),
        }
    }
    match khora_pkg::unimportable(&package, name) {
        Ok(problems) => problems.into_iter().for_each(|why| found.refuse(why)),
        Err(why) => found.refuse(format!("reading the modules it offers: {why:#}")),
    }
    // A package that does not compile says the same again as a dependency.
    if compiles {
        match depended_on(&scratch.0, &package, name) {
            Ok(true) => println!("  ok: a program that depends on it"),
            Ok(false) => found.refuse(
                "a program that depends on this release does not compile (the errors are above), though the \
                 package itself does. It has the package's modules without the programs in `src/bin`, and the \
                 lowest versions of the dependencies that the manifest allows, not the ones in khora.lock"
                    .to_string(),
            ),
            Err(why) => found.refuse(format!("a program that depends on this release cannot be made: {why:#}")),
        }
    }
    ignored(directory, found.refused.len() > before, found);
}

/// Where the copy being checked is, and the repository it is of.
static COPY: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();

/// `note`, from a resolution of the copy, naming the project instead.
///
/// **What this prevents: a command that cannot be run.** The note about a
/// version `khora.lock` holds ends in the `khora install --path` that moves
/// it, and the copy it would name is deleted before anybody has read it.
pub fn of_the_project(note: &str) -> String {
    let Some((copy, project)) = COPY.get() else { return note.to_string() };
    // The note quotes a path with a space in it. A copy without one is not
    // quoted there, and the project it stands for may need it.
    let quote = project.contains(char::is_whitespace) && !copy.contains(char::is_whitespace);
    note.replace(copy, &if quote { format!("\"{project}\"") } else { project.clone() })
}

/// `head` in a new temporary directory, and where the package is in it.
fn copied(top: &Path, head: &str, subdir: Option<&str>, name: &str) -> Result<(Scratch, PathBuf)> {
    let scratch = Scratch::new("publish")?;
    // Canonical, since the tests are run from inside it by an absolute path.
    let root = scratch.0.canonicalize().context("finding the temporary directory")?.join("release");
    std::fs::create_dir(&root)?;
    khora_pkg::export(name, top, head, &root)?;
    let shown = |path: &Path| khora_manifest::readable(path.to_path_buf()).display().to_string();
    let _ = COPY.set((shown(&root), shown(top)));
    let package = subdir.map_or(root.clone(), |inner| root.join(inner));
    if !package.join("khora.toml").is_file() {
        bail!("there is no `khora.toml` for the package at {head}");
    }
    Ok((scratch, package))
}

/// Checks a program in `scratch` whose only dependency is the copy of the
/// package, so that what compiles is what a dependent compiles: resolved with
/// no lockfile, since theirs will not be this one, and without the package's
/// own programs.
fn depended_on(scratch: &Path, package: &Path, name: &str) -> Result<bool> {
    let program = scratch.join("dependent");
    std::fs::create_dir_all(program.join("src"))?;
    // A JSON string is a TOML one.
    let path = serde_json::to_string(&package.display().to_string())?;
    let manifest = program.join("khora.toml");
    std::fs::write(
        &manifest,
        format!("[package]\nname = \"publish_dependent\"\nversion = \"0.0.0\"\n\n[dependencies]\n{name} = {{ path = {path} }}\n"),
    )?;
    std::fs::write(program.join("src/main.kh"), "module publish_dependent::main;\n\npub fn main() -> Int {\n  0\n}\n")?;
    // Locked here, whatever `KHORA_LOCKED` says of the project's own.
    let resolution = khora_pkg::resolve(&manifest, &khora_pkg::Store::open()?, false)?;
    khora_pkg::reach::settle(&resolution, khora_pkg::reach::Approval::Build { locked: false })?;
    super::check_one(&[program])
}

/// Names the source files git ignores, which are here and not in the
/// release: as a problem when something `failed`, since a missing module is
/// all the compiler can say, and as a warning otherwise.
fn ignored(directory: &Path, failed: bool, found: &mut Findings) {
    let args = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--", "."];
    let Ok(listing) = git(directory, &args) else { return };
    let files: Vec<&str> = listing.split('\0').collect();
    let sources = khora_pkg::offered_files(&files);
    if sources.is_empty() {
        return;
    }
    let why = format!("git ignores {}, so the release does not have it", sources.join(", "));
    if failed {
        found.refuse(format!("{why}. Commit it if the package needs it"));
    } else {
        println!("  warning: {why}");
    }
}

/// Whether every source file reads as `khora doc` needs it to.
fn documents(directory: &Path) -> Result<bool> {
    // `src` is a habit and not a rule: `lib.kh` beside the manifest is a
    // package too.
    let source = Some(directory.join("src")).filter(|src| src.is_dir()).unwrap_or(directory.to_path_buf());
    let files = super::documentable(std::slice::from_ref(&source))?;
    for file in files {
        let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
        if !khora_syntax::parse(&text).ok() {
            bail!("{} does not parse", file.display());
        }
    }
    Ok(true)
}

/// For a package the index does not list, the entry to propose. Saying
/// nothing when the index cannot be read: listing a package there is a
/// separate step from releasing it, and not one to block a release on.
fn index_hint(name: &str, origin: Option<&str>, subdir: Option<&str>) {
    let Ok(store) = khora_pkg::Store::locate() else { return };
    let Ok(index) = khora_pkg::index::open(&store.root().with_file_name("index"), khora_pkg::index::Refresh::IfStale)
    else {
        return;
    };
    if index.find(name).is_some() {
        return;
    }
    let git = origin.unwrap_or("<the repository's URL>");
    println!(
        "  note: `{name}` is not in the package index at {}, so `khora search` and `khora \
         install {name}` will not find it. To list it, open a pull request there adding \
         `packages/{name}.toml`:",
        index.location
    );
    for line in khora_pkg::index::entry_text(name, git, subdir, "<one line on what it is for>").lines() {
        println!("      {line}");
    }
}

/// Runs git in `cwd`, answering its standard output.
fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = khora_pkg::git::command()
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|e| anyhow::anyhow!("could not run `git`: {e}. It has to be on the path"))?;
    if !output.status.success() {
        bail!("`git {}` failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A directory under the system's temporary directory, removed when dropped.
///
/// **For its owner alone**: it holds a checkout, the repository may be a
/// private one, and `/tmp` is everybody's.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Result<Scratch> {
        let base = std::env::temp_dir();
        for attempt in 0..1000 {
            let candidate = base.join(format!("khora-{label}-{}-{attempt}", std::process::id()));
            let directory = std::fs::DirBuilder::new();
            #[cfg(unix)]
            let directory = {
                let mut directory = directory;
                std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
                directory
            };
            if directory.create(&candidate).is_ok() {
                return Ok(Scratch(candidate));
            }
        }
        bail!("could not create a temporary directory under {}", base.display())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    #[test]
    fn the_next_version_follows_the_caret_rule() {
        assert_eq!(next(&v("1.2.0"), Bump::Minor), v("1.3.0"));
        assert_eq!(next(&v("1.2.3"), Bump::Patch), v("1.2.4"));
        assert_eq!(next(&v("1.2.3"), Bump::Major), v("2.0.0"));
        assert_eq!(next(&v("0.4.2"), Bump::Minor), v("0.5.0"));
        assert_eq!(next(&v("1.3.0-rc.1"), Bump::Major), v("1.3.0"), "a candidate's own release");
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("publish-test").expect("a directory");
        let mode = std::fs::metadata(&scratch.0).expect("its metadata").permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }

    #[test]
    fn the_manifest_chain_walks_up_to_the_root() {
        assert_eq!(manifest_chain(None), ["khora.toml"]);
        assert_eq!(
            manifest_chain(Some("packages/postgres")),
            ["packages/postgres/khora.toml", "packages/khora.toml", "khora.toml"]
        );
    }
}
