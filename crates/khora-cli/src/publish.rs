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
use khora_manifest::{Manifest, Version};
use khora_pkg::versions::{self, Tag};

use crate::test_report::TestFormat;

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
    if package.publish != Some(true) {
        found.refuse(
            "the manifest has no `publish = true` under `[package]`: that line is how a \
             repository says a package is offered, and resolvers refuse one without it"
                .to_string(),
        );
    }

    clean(&top, subdir.as_deref(), &mut found)?;
    agrees(&top, &head, subdir.as_deref(), &package.name, &version, &tag, &mut found);
    let origin = git(&top, &["remote", "get-url", "origin"]).ok().map(|url| url.trim().to_string());
    let remote = on_remote(&top, &head, origin.as_deref(), &mut found);

    let local = git(&top, &["show-ref", "--tags", "-d"]).unwrap_or_default();
    let tags = versions::parse_listing(&format!("{}\n{local}", remote.unwrap_or_default()), &prefix);
    ordered(&tags, &tag, &version, &mut found);
    dependencies(&parsed, &mut found);

    let previous = previous_release(&tags, &version);
    match previous {
        None => println!("  first release: there is no earlier version to compare the API with"),
        Some(previous) => api(&top, &head, subdir.as_deref(), origin.is_some(), previous, &version, &mut found)?,
    }

    checks(&directory, &mut found);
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
fn agrees(
    top: &Path,
    head: &str,
    subdir: Option<&str>,
    name: &str,
    version: &Version,
    tag: &str,
    found: &mut Findings,
) {
    match committed_package(top, head, subdir) {
        Ok((committed_name, committed)) => {
            if committed != *version {
                found.refuse(format!(
                    "the manifest says version {version}, so the tag would be `{tag}`, but the commit \
                     it would tag ({}) says version {committed}. Resolvers refuse a tag that \
                     disagrees with its commit's manifest. Commit the version change first",
                    &head[..12.min(head.len())]
                ));
            }
            if committed_name != name {
                found.refuse(format!(
                    "the manifest says the package is `{name}`, but at the commit it would tag it is \
                     `{committed_name}`. Commit the change first"
                ));
            }
        }
        Err(why) => found.refuse(format!("reading the manifest at the commit it would tag: {why:#}")),
    }
}

/// The package's name and version as the manifest says at `rev`, after
/// workspace inheritance: what a resolver reading the tag will see.
fn committed_package(top: &Path, rev: &str, subdir: Option<&str>) -> Result<(String, Version)> {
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
    let parsed = Manifest::load_for_resolution(&own).map_err(|e| anyhow::anyhow!("{e}"))?.manifest;
    let package = parsed.package.context("the manifest at that commit has no `[package]`")?;
    let version = Version::parse(&package.version).map_err(|why| anyhow::anyhow!("`version`: {why}"))?;
    Ok((package.name, version))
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
    let on_line: Vec<&Tag> = tags.iter().filter(|t| line(&t.version) == line(version)).collect();
    match on_line.iter().map(|t| &t.version).max() {
        Some(newest) if newest > version => found.refuse(format!(
            "{newest} is already out on the {} line, and a release has to be newer than every \
             release on its line",
            line(version)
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
                "`{name}` is a `path` dependency, which exists only on this machine: a dependent \
                 resolving this release could not follow it. Depend on a release of it instead"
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

/// Compares the public API at `head` with `previous`'s, prints the
/// difference and the smallest version it allows, and refuses a version on
/// the same line that is smaller than that.
fn api(
    top: &Path,
    head: &str,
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
    let before = api_at(top, &previous.commit, subdir).with_context(|| format!("reading the API at `{}`", previous.name))?;
    let after = api_at(top, head, subdir).context("reading the API at the commit to tag")?;
    let changes = api_diff::diff(&before, &after);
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

/// The public API of the package at `rev`: every `.kh` file under its
/// `src`, read as `khora doc` reads them.
fn api_at(top: &Path, rev: &str, subdir: Option<&str>) -> Result<Vec<khora_doc::Module>> {
    let source = match subdir {
        Some(inner) => format!("{inner}/src"),
        None => "src".to_string(),
    };
    let listing = git(top, &["ls-tree", "-r", "--name-only", "--end-of-options", rev, "--", &source])?;
    let mut modules = Vec::new();
    for file in listing.lines().filter(|f| f.ends_with(".kh")) {
        let text = git(top, &["show", "--end-of-options", &format!("{rev}:{file}")])?;
        let parsed = khora_syntax::parse(&text);
        if !parsed.ok() {
            bail!("{file} does not parse at {rev}");
        }
        modules.push(khora_doc::module_of(&parsed.source_file()));
    }
    Ok(khora_doc::merge(modules))
}

/// `khora check`, `khora fmt --check`, `khora test`, and the documentation,
/// on the package as it is on disk -- which is the commit, when the tree is
/// clean.
fn checks(directory: &Path, found: &mut Findings) {
    let here = [directory.to_path_buf()];
    let steps: [(&str, Result<bool>); 4] = [
        ("khora check", super::check_one(&here)),
        ("khora fmt --check", super::fmt(&here, true, None)),
        ("khora test", super::test(directory, None, false, TestFormat::Human)),
        ("documentation", documents(directory)),
    ];
    for (step, outcome) in steps {
        match outcome {
            Ok(true) => println!("  ok: {step}"),
            Ok(false) => found.refuse(format!("`{step}` failed (its output is above)")),
            Err(why) => found.refuse(format!("`{step}` failed: {why:#}")),
        }
    }
}

/// Whether every source file reads as `khora doc` needs it to.
fn documents(directory: &Path) -> Result<bool> {
    let source = directory.join("src");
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
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Result<Scratch> {
        let base = std::env::temp_dir();
        for attempt in 0..1000 {
            let candidate = base.join(format!("khora-{label}-{}-{attempt}", std::process::id()));
            if std::fs::create_dir(&candidate).is_ok() {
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

    #[test]
    fn the_manifest_chain_walks_up_to_the_root() {
        assert_eq!(manifest_chain(None), ["khora.toml"]);
        assert_eq!(
            manifest_chain(Some("packages/postgres")),
            ["packages/postgres/khora.toml", "packages/khora.toml", "khora.toml"]
        );
    }
}
