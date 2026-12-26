//! Adding a dependency to a manifest, and raising one.
//!
//! `khora install <url>` is a convenience over editing `khora.toml` by hand,
//! and it is worth being clear that it is only that. The URL is the address;
//! `khora install <name>` looks the name up in the package index
//! ([`crate::index`]) and then writes exactly what `install <url>` would, so
//! the manifest names the repository and never the index. What the command
//! buys is the four things a person gets wrong doing it manually:
//!
//! - **The package's real name.** A dependency's key has to match what the
//!   package calls itself, and the only way to know that is to look. Guessing
//!   from the last segment of a URL is right often enough to be a trap.
//! - **Whether it is offered at all.** A repository says which of the things in
//!   it are libraries with `publish = true`; finding that out before the entry
//!   is written is better than a failed build afterwards.
//! - **Where in the repository it is.** A git URL names a repository, so a
//!   package in a subdirectory needs `subdir`, and forgetting it produces a
//!   confusing error about the wrong package.
//! - **A version to ask for.** With neither `--version` nor `--rev`, the
//!   newest release (`v<semver>` tag, or `<subdir>/v<semver>`) that is not a
//!   pre-release, written as the minimum.
//!
//! The commit inspected is put in the store and recorded in its commit index,
//! so the resolution that follows finds it there rather than fetching it a
//! second time.
//!
//! `khora update` is here too: it raises a `version` requirement to the
//! newest release on the requirement's line, in the manifest, because a
//! library's manifest is what its dependents' selection reads.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_manifest::requirement::Bound;
use khora_manifest::{address, Manifest, Requirement, Version};

use crate::hash::ContentHash;
use crate::versions::{self, Tag};
use crate::{fetch, Lockfile, Store};

/// What `install` did, for the caller to report.
pub struct Installed {
    /// The name the package calls itself, which is the key that was written.
    pub name: String,
    /// Its version, for the sake of saying so.
    pub version: String,
    /// The commit inspected: what `rev` names, or the release the
    /// requirement selects on its own.
    pub revision: String,
    /// The `version = ".."` requirement written, if one was.
    pub requirement: Option<String>,
    /// The release that requirement selects on its own, which is what a
    /// caller reporting `version` has to resolve to: see
    /// [`crate::resolve_at`]. `None` for a `rev`.
    pub selected: Option<Version>,
    /// What the manifest edit came to.
    pub outcome: Outcome,
}

/// What `khora install <url>` depends on.
#[derive(Debug, Clone, Copy)]
pub enum Asked<'a> {
    /// `--rev`: a branch, tag or commit.
    Rev(&'a str),
    /// `--version`: a requirement.
    Version(&'a str),
    /// Neither: the newest release that is not a pre-release.
    NewestRelease,
}

/// What writing the dependency in amounted to.
///
/// `Unchanged` is worth distinguishing from `Updated`: running the same install
/// twice is a common thing to do, and reporting it as a change teaches people
/// to distrust the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// There was no entry of this name.
    Added,
    /// There was one, naming something else.
    Updated,
    /// There was one, saying exactly this.
    Unchanged,
}

impl Outcome {
    /// The past-tense verb to report it with.
    pub fn verb(self) -> &'static str {
        match self {
            Outcome::Added => "added",
            Outcome::Updated => "updated",
            Outcome::Unchanged => "already had",
        }
    }
}

/// Adds a git dependency to the manifest at `manifest_path`.
///
/// Fetches first and writes second, so a URL that does not offer a package
/// leaves the manifest untouched rather than needing to be undone.
///
/// `expected_name` is the name the package was looked up by in the index,
/// for `khora install <name>`: a package there that calls itself something
/// else is refused before anything is written, because the dependency's key
/// has to be the package's own name and the person asked for another.
pub fn install(
    manifest_path: &Path,
    url: &str,
    asked: Asked<'_>,
    subdir: Option<&str>,
    expected_name: Option<&str>,
    store: &Store,
) -> Result<Installed> {
    let rev = match asked {
        Asked::Rev(rev) => Some(rev),
        Asked::Version(_) | Asked::NewestRelease => None,
    };
    let given = [
        ("the address to install", address::git_problem(url), url),
        ("`--rev`", rev.and_then(address::rev_problem), rev.unwrap_or_default()),
        ("`--subdir`", subdir.and_then(address::subdir_problem), subdir.unwrap_or_default()),
    ];
    for (what, problem, value) in given {
        if let Some(why) = problem {
            bail!("{what}: `{}` {why}", address::escaped(value));
        }
    }

    let text = std::fs::read_to_string(manifest_path)
        .with_context(|| format!("reading {}", manifest_path.display()))?;
    // Parsed only to fail early on a manifest this cannot safely edit.
    Manifest::load(manifest_path).map_err(|e| anyhow::anyhow!("{e}"))?;

    let (revision, pin, selected) = match asked {
        Asked::Rev(rev) => (fetch::resolve_revision(url, rev)?, Pin::Rev(rev.to_string()), None),
        Asked::Version(text) => {
            let requirement = Requirement::parse(text).map_err(|why| anyhow::anyhow!("{why}"))?;
            let tags = tags_of(url, subdir, store)?;
            let Some(tag) = versions::lowest_accepted(&tags, &requirement) else {
                bail!("{}", no_release(url, subdir, &tags, Some(&requirement)));
            };
            (tag.commit.clone(), Pin::Version(requirement.to_string()), Some(tag.version.clone()))
        }
        Asked::NewestRelease => {
            let tags = tags_of(url, subdir, store)?;
            let Some(tag) = tags.iter().rev().find(|t| t.version.pre.is_none()) else {
                bail!("{}", no_release(url, subdir, &tags, None));
            };
            (tag.commit.clone(), Pin::Version(tag.version.to_string()), Some(tag.version.clone()))
        }
    };
    let offered = inspect(url, &revision, subdir, store)?;
    if let Some(expected) = expected_name.filter(|expected| *expected != offered.name) {
        bail!(
            "the package index lists `{expected}` at {url}{}, but the package there calls itself \
             `{}`. Nothing was written: a dependency's key has to be the package's own name. \
             The index entry is wrong; install it by address if `{}` is what you want",
            subdir.map(|s| format!(" ({s})")).unwrap_or_default(),
            offered.name,
            offered.name
        );
    }

    let entry = entry_line(&offered.name, url, &pin, subdir);
    let (edited, outcome) = with_entry(&text, &offered.name, &entry);
    if outcome != Outcome::Unchanged {
        khora_manifest::saving::save(manifest_path, edited)
            .with_context(|| format!("writing {}", manifest_path.display()))?;
    }

    let requirement = match pin {
        Pin::Version(text) => Some(text),
        Pin::Rev(_) => None,
    };
    Ok(Installed { name: offered.name, version: offered.version, revision, requirement, selected, outcome })
}

/// The manifests and the lockfile as they were before a command changed them.
///
/// **What this prevents: a failed `khora update` or `khora install` leaving a
/// project that no longer builds.** The manifest has to be written before it
/// can be resolved, since resolution reads it from the disk, and a conflict
/// is only known afterward; the raised requirement stayed behind, and every
/// build failed on it as the update had.
///
/// It holds the files in memory, so a process killed between the write and
/// [`Before::put_back`] still leaves the change. Fetched packages stay in the
/// store, where nothing refers to them.
pub struct Before {
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
}

impl Before {
    /// Reads what a change to the manifest at `manifest_path` could touch: it,
    /// each member's for a workspace root, and the lockfile that governs it.
    pub fn of(manifest_path: &Path) -> Result<Before> {
        let manifests = manifests_of(manifest_path)?.into_iter().map(|(path, _)| path);
        let mut files = Vec::new();
        // The manifest named, again: a workspace root is not among the
        // packages `manifests_of` lists.
        for path in manifests.chain([manifest_path.to_path_buf(), crate::resolve::lock_path_for(manifest_path)]) {
            let text = match std::fs::read(&path) {
                Ok(text) => Some(text),
                Err(why) if why.kind() == std::io::ErrorKind::NotFound => None,
                Err(why) => return Err(why).with_context(|| format!("reading {}", path.display())),
            };
            files.push((path, text));
        }
        Ok(Before { files })
    }

    /// Writes back each file that has changed since, removing one that was
    /// not there, and answers whether any had. One that cannot be written
    /// does not keep the others from being: the error is the first, after all
    /// of them were tried.
    pub fn put_back(&self) -> Result<bool> {
        let mut changed = false;
        let mut failed = None;
        for (path, before) in &self.files {
            if std::fs::read(path).ok() == *before {
                continue;
            }
            changed = true;
            let done = match before {
                Some(text) => khora_manifest::saving::save(path, text),
                None => std::fs::remove_file(path),
            };
            if let Err(why) = done.with_context(|| format!("putting {} back as it was", path.display())) {
                failed.get_or_insert(why);
            }
        }
        failed.map_or(Ok(changed), Err)
    }

    /// Whether any of the files is different now.
    pub fn changed(&self) -> bool {
        self.files.iter().any(|(path, before)| std::fs::read(path).ok() != *before)
    }
}

/// The refusal for a repository with no release a request can take.
fn no_release(url: &str, subdir: Option<&str>, tags: &[Tag], requirement: Option<&Requirement>) -> String {
    let prefix = versions::tag_prefix(subdir);
    let have: Vec<String> = tags.iter().map(|t| t.version.to_string()).collect();
    let have = if have.is_empty() { "no version tags at all".to_string() } else { have.join(", ") };
    match requirement {
        Some(requirement) => format!(
            "{url} has no release `{requirement}` accepts (looked for `{prefix}v*` tags). It has: {have}"
        ),
        None => format!(
            "{url} has no release to depend on: no `{prefix}v<version>` tag that is not a \
             pre-release (it has: {have}). Name a commit, tag or branch with `--rev`, or a \
             pre-release with `--version`"
        ),
    }
}

fn tags_of(url: &str, subdir: Option<&str>, store: &Store) -> Result<Vec<Tag>> {
    versions::tags(url, subdir, &store.root().with_file_name("tags"))
}

struct Offered {
    name: String,
    version: String,
}

/// Puts the revision in the store and reads what the package says about
/// itself.
fn inspect(url: &str, revision: &str, subdir: Option<&str>, store: &Store) -> Result<Offered> {
    let stored = match store.recall(url, revision).filter(|hash| store.contains(hash)) {
        Some(hash) => store.path_of(&hash),
        None => {
            let staged = crate::resolve::fetched(url, url, revision, store)?;
            let (hash, directory): (ContentHash, PathBuf) = store.insert(&staged)?;
            store.remember(url, revision, &hash);
            directory
        }
    };

    let root = crate::resolve::within(url, stored, subdir, "--subdir")?;
    let manifest = root.join("khora.toml");
    if !manifest.is_file() {
        let hint = match subdir {
            Some(inner) => format!(
                "there is no `{inner}/khora.toml` in {url} at {revision}. Check the \
                 `--subdir` path"
            ),
            None => format!(
                "there is no `khora.toml` at the root of {url}. A git URL names a \
                 repository, not a package -- if the package is in a subdirectory, say \
                 which with `--subdir`"
            ),
        };
        bail!("{hint}");
    }

    // *Loaded* rather than parsed: with `--subdir` this is a member of a
    // monorepo, and its `version` may live in the workspace root two
    // directories up, which is in the same checkout.
    let parsed = Manifest::load(&manifest).map_err(|e| anyhow::anyhow!("{e}"))?;
    let Some(package) = parsed.manifest.package else {
        bail!(
            "{url}{} is a workspace root rather than a package: it has a `[workspace]` table \
             and no `[package]` one.\n\
             Depend on one of its members instead -- the URL needs a `subdir` naming which.",
            subdir.map(|s| format!(" ({s})")).unwrap_or_default()
        );
    };

    if package.publish != Some(true) {
        bail!(
            "`{}` does not offer itself as a package: its `khora.toml` has no \
             `publish = true` under `[package]`.\n\
             That flag is how a repository says which of the things in it are libraries -- \
             this one may be an application, or unfinished. Ask its author to add it, or \
             depend on a working copy with `path` if it is yours.",
            package.name
        );
    }

    Ok(Offered { name: package.name, version: package.version })
}

/// What a dependency line pins.
enum Pin {
    Rev(String),
    Version(String),
}

/// The line for `name` in `[dependencies]`.
///
/// **Each value is written as a TOML string and not between two quotes**: a
/// path or a tag may hold a `"`, and what followed it was manifest, so an
/// address could end its own entry and add keys to it.
fn entry_line(name: &str, url: &str, pin: &Pin, subdir: Option<&str>) -> String {
    let quoted = |value: &str| toml::Value::from(value).to_string();
    let pin = match pin {
        Pin::Rev(rev) => format!("rev = {}", quoted(rev)),
        Pin::Version(requirement) => format!("version = {}", quoted(requirement)),
    };
    let subdir = subdir.map(|inner| format!(", subdir = {}", quoted(inner))).unwrap_or_default();
    format!("{name} = {{ git = {}, {pin}{subdir} }}", quoted(url))
}

/// Returns the manifest with `entry` written in as `name`'s line, and what
/// that came to.
///
/// Textual rather than a TOML round trip on purpose: a manifest is a file a
/// person wrote, with their comments and their ordering in it, and reformatting
/// the whole thing to add one line is not a fair trade.
fn with_entry(text: &str, name: &str, entry: &str) -> (String, Outcome) {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();

    let Some(header) = lines.iter().position(|l| l.trim() == "[dependencies]") else {
        // No table yet. Append one, with a blank line before it unless the file
        // already ends in one.
        let mut out = text.trim_end_matches(['\n', '\r']).to_string();
        out.push_str(newline);
        out.push_str(newline);
        out.push_str("[dependencies]");
        out.push_str(newline);
        out.push_str(entry);
        out.push_str(newline);
        return (out, Outcome::Added);
    };

    let end = table_end(&lines, header);

    // An entry already there is replaced in place, which keeps the ordering and
    // is what somebody installing a different revision means.
    for line in lines[header + 1..end].iter_mut() {
        if key_of(line) == Some(name) {
            let same = line.trim() == entry;
            *line = entry.to_string();
            let outcome = if same { Outcome::Unchanged } else { Outcome::Updated };
            return (lines.join(newline) + newline, outcome);
        }
    }

    // Otherwise after the last non-blank line of the table, so a blank line
    // separating it from what follows stays where it was.
    let at = lines[header + 1..end]
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(header + 1, |offset| header + offset + 2);
    lines.insert(at, entry.to_string());
    (lines.join(newline) + newline, Outcome::Added)
}

/// The line after the last one of the table whose header is at `header`.
fn table_end(lines: &[String], header: usize) -> usize {
    lines[header + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |offset| header + 1 + offset)
}

/// The key a `name = ...` line assigns to, ignoring comments and blanks.
fn key_of(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if trimmed.starts_with('#') {
        return None;
    }
    let (key, _) = trimmed.split_once('=')?;
    let key = key.trim().trim_matches('"');
    if key.is_empty() {
        None
    } else {
        Some(key)
    }
}

/// The manifest with `name`'s `version = ".."` changed to `requirement`, or
/// `None` where the entry is not written in a shape this can find.
///
/// The two shapes a dependency is written in: one line in `[dependencies]`,
/// `name = { git = "..", version = ".." }`, or a `[dependencies.name]` table
/// with a `version = ".."` line. Only the quoted value changes; everything
/// around it, comments included, stays as the person wrote it.
fn with_requirement(text: &str, name: &str, requirement: &str) -> Option<String> {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if let Some(header) = lines.iter().position(|l| l.trim() == "[dependencies]") {
        let end = table_end(&lines, header);
        if let Some(line) = lines[header + 1..end].iter_mut().find(|l| key_of(l) == Some(name)) {
            *line = replace_version(line, requirement)?;
            return Some(lines.join(newline) + newline);
        }
    }
    let headers = [format!("[dependencies.{name}]"), format!("[dependencies.\"{name}\"]")];
    let header = lines.iter().position(|l| headers.iter().any(|h| l.trim() == h))?;
    let end = table_end(&lines, header);
    let line = lines[header + 1..end].iter_mut().find(|l| key_of(l) == Some("version"))?;
    *line = replace_version(line, requirement)?;
    Some(lines.join(newline) + newline)
}

/// `line` with the string after its `version =` key replaced.
fn replace_version(line: &str, requirement: &str) -> Option<String> {
    let mut from = 0;
    while let Some(found) = line[from..].find("version") {
        let at = from + found;
        let before = line[..at].chars().last();
        let rest = line[at + "version".len()..].trim_start();
        let is_key = before.is_none_or(|c| c == '{' || c == ',' || c.is_whitespace());
        if let (true, Some(value)) = (is_key, rest.strip_prefix('=')) {
            let value = value.trim_start();
            if let Some(quoted) = value.strip_prefix('"') {
                let close = quoted.find('"')?;
                let start = line.len() - quoted.len();
                return Some(format!("{}{requirement}{}", &line[..start], &line[start + close..]));
            }
        }
        from = at + "version".len();
    }
    None
}

/// One requirement `khora update` raised, or added.
#[derive(Debug, Clone)]
pub struct Raised {
    /// The dependency.
    pub name: String,
    /// The manifest that was written.
    pub manifest: PathBuf,
    /// The requirement before, or `None` where one was added for a
    /// dependency of a dependency.
    pub from: Option<String>,
    /// The requirement now.
    pub to: String,
}

/// A newer release on a line `khora update` does not move to.
#[derive(Debug, Clone)]
pub struct OtherLine {
    /// The dependency.
    pub name: String,
    /// The newest release, on its own line.
    pub newest: Version,
    /// The line the requirement stays on, `1.x`.
    pub line: String,
    /// The requirement that would ask for the newest line, `"2"`.
    pub suggested: String,
}

/// A release `khora update` did not take because the requirement is exact.
#[derive(Debug, Clone)]
pub struct Pinned {
    /// The dependency.
    pub name: String,
    /// The requirement as written, `=0.1.0`.
    pub written: String,
    /// The newest release on its line.
    pub newest: Version,
}

/// What `khora update` did to the manifests.
#[derive(Debug, Clone, Default)]
pub struct Updated {
    /// Requirements raised or added.
    pub raised: Vec<Raised>,
    /// Requirements already at the newest release on their line, with it.
    pub newest_already: Vec<(String, Version)>,
    /// Newer releases on other lines, named and not taken.
    pub other_lines: Vec<OtherLine>,
    /// Exact pins with a newer release, named and not raised.
    pub pinned: Vec<Pinned>,
}

/// Raises the `version` requirements of the manifest at `manifest_path` (or
/// of every member, for a workspace root) to the newest release on each
/// requirement's own line: `names`, or every one when `names` is empty.
///
/// **An exact requirement, `=1.2.0`, is never raised**, named or not: it was
/// written to stay on that release, and moving it is an edit of the manifest
/// and not an update within it.
///
/// **A name the manifests do not declare** but the lockfile holds at a
/// version -- a dependency of a dependency -- gains a requirement in the
/// manifest at `manifest_path`, at the newest release on the locked
/// version's line: selection takes the highest minimum, so raising another
/// package's dependency means asking for it. A name the lockfile holds by
/// `rev` has nothing to raise; the resolution `khora update` runs next moves
/// its pin. A name neither declares is refused.
///
/// Writes manifests only; the caller resolves.
pub fn update(manifest_path: &Path, store: &Store, names: &[String]) -> Result<Updated> {
    let manifests = manifests_of(manifest_path)?;
    let lock_path = crate::resolve::lock_path_for(manifest_path);
    let lock = if lock_path.is_file() { Lockfile::read(&lock_path)? } else { Lockfile::default() };
    let mut updated = Updated::default();
    let mut found: Vec<&str> = Vec::new();

    for (path, manifest) in &manifests {
        let mut text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut wrote = false;
        for (name, dependency) in &manifest.dependencies {
            if !names.is_empty() && !names.contains(name) {
                continue;
            }
            found.push(name);
            let (Some(written), Some(url)) = (dependency.version.as_deref(), dependency.git.as_deref()) else {
                continue;
            };
            let requirement = Requirement::parse(written).map_err(|why| anyhow::anyhow!("`{name}`: {why}"))?;
            let tags = tags_of(url, dependency.subdir.as_deref(), store)?;
            let target = newest_on_line(&tags, &requirement);
            note_other_line(name, &tags, target.as_ref().unwrap_or(&requirement.minimum), &mut updated);
            match target {
                Some(newest) if newest > requirement.minimum && requirement.bound == Bound::Exact => {
                    updated.pinned.push(Pinned { name: name.clone(), written: written.to_string(), newest });
                }
                Some(newest) if newest > requirement.minimum => {
                    let raised = requirement.raised_to(&newest).to_string();
                    text = with_requirement(&text, name, &raised).ok_or_else(|| {
                        anyhow::anyhow!(
                            "could not find `{name}`'s `version` in {} to raise it; change it to \
                             \"{raised}\" by hand",
                            path.display()
                        )
                    })?;
                    wrote = true;
                    updated.raised.push(Raised {
                        name: name.clone(),
                        manifest: path.clone(),
                        from: Some(written.to_string()),
                        to: raised,
                    });
                }
                Some(newest) => updated.newest_already.push((name.clone(), newest)),
                None => updated.newest_already.push((name.clone(), requirement.minimum.clone())),
            }
        }
        if wrote {
            khora_manifest::saving::save(path, &text).with_context(|| format!("writing {}", path.display()))?;
        }
    }

    for name in names.iter().filter(|n| !found.contains(&n.as_str())) {
        let Some(entry) = lock.get(name) else {
            let known: Vec<&str> = lock.packages.iter().map(|p| p.name.as_str()).collect();
            bail!(
                "`{name}` is not a dependency here{}",
                if known.is_empty() { String::new() } else { format!(". Its dependencies: {}", known.join(", ")) }
            );
        };
        let (Some(locked), Some(url)) = (entry.version.as_deref(), entry.url.as_deref()) else {
            continue;
        };
        let locked = Version::parse(locked).map_err(|why| anyhow::anyhow!("`{name}` in khora.lock: {why}"))?;
        let is_package = Manifest::load(manifest_path).map_err(|e| anyhow::anyhow!("{e}"))?.manifest.package.is_some();
        if !is_package {
            bail!(
                "`{name}` is a dependency of a dependency, and raising it means a requirement in a \
                 package's manifest; {} is a workspace root. Run `khora update {name} --path \
                 <member>`",
                manifest_path.display()
            );
        }
        let line = Requirement::parse(&locked.to_string()).map_err(|why| anyhow::anyhow!("{why}"))?;
        let tags = tags_of(url, entry.path.as_deref(), store)?;
        let newest = newest_on_line(&tags, &line).unwrap_or(locked);
        note_other_line(name, &tags, &newest, &mut updated);
        let entry_text = entry_line(name, url, &Pin::Version(newest.to_string()), entry.path.as_deref());
        let text = std::fs::read_to_string(manifest_path)?;
        let (edited, _) = with_entry(&text, name, &entry_text);
        khora_manifest::saving::save(manifest_path, edited).with_context(|| format!("writing {}", manifest_path.display()))?;
        updated.raised.push(Raised {
            name: name.clone(),
            manifest: manifest_path.to_path_buf(),
            from: None,
            to: newest.to_string(),
        });
    }
    Ok(updated)
}

/// The manifests `khora update` reads: the one named, and for a workspace
/// root each member's.
fn manifests_of(manifest_path: &Path) -> Result<Vec<(PathBuf, Manifest)>> {
    let load = |path: &Path| Manifest::load(path).map(|p| p.manifest).map_err(|e| anyhow::anyhow!("{e}"));
    let mut out = Vec::new();
    let root = load(manifest_path)?;
    let members = khora_manifest::read_workspace(manifest_path).map_err(|e| anyhow::anyhow!("{e}"))?;
    let root_dir = manifest_path.parent().map(Path::to_path_buf).unwrap_or_default();
    if root.package.is_some() {
        out.push((manifest_path.to_path_buf(), root));
    }
    for member in members.map(|w| w.members).unwrap_or_default() {
        if member.canonicalize().ok() == root_dir.canonicalize().ok() {
            continue;
        }
        let path = member.join("khora.toml");
        let manifest = load(&path)?;
        out.push((path, manifest));
    }
    Ok(out)
}

/// The newest release `requirement`'s own line holds, not a pre-release:
/// the major from 1.0 on, `0.minor` before, the patch at `0.0.z`. For a
/// range, the newest the range accepts.
fn newest_on_line(tags: &[Tag], requirement: &Requirement) -> Option<Version> {
    let line = khora_manifest::requirement::line(&requirement.minimum);
    tags.iter()
        .rev()
        .map(|t| &t.version)
        .filter(|v| v.pre.is_none())
        .find(|v| match requirement.line() {
            Some(_) => khora_manifest::requirement::line(v) == line && **v >= requirement.minimum,
            None => requirement.accepts(v),
        })
        .cloned()
}

/// Names the newest release when it is on a line past `on`'s.
fn note_other_line(name: &str, tags: &[Tag], on: &Version, updated: &mut Updated) {
    let line = khora_manifest::requirement::line(on);
    let Some(newest) = tags.iter().rev().map(|t| &t.version).find(|v| v.pre.is_none()) else { return };
    if newest > on && khora_manifest::requirement::line(newest) != line {
        let suggested = if newest.major > 0 {
            newest.major.to_string()
        } else if newest.minor > 0 {
            format!("0.{}", newest.minor)
        } else {
            newest.to_string()
        };
        updated.other_lines.push(OtherLine { name: name.to_string(), newest: newest.clone(), line, suggested });
    }
}

#[cfg(test)]
mod tests {
    use super::{entry_line, with_entry, with_requirement, Before, Outcome, Pin};

    /// A file that cannot be put back is an error, and not the end of it: the
    /// lockfile after it in the list is still restored.
    #[test]
    fn one_file_that_cannot_be_put_back_does_not_stop_the_rest() {
        let dir = tempfile::tempdir().expect("a directory");
        let (manifest, lock) = (dir.path().join("khora.toml"), dir.path().join("khora.lock"));
        std::fs::write(&manifest, "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").expect("writing");
        std::fs::write(&lock, "before").expect("writing");
        let before = Before::of(&manifest).expect("both read");
        assert!(!before.changed());

        std::fs::remove_file(&manifest).expect("removing");
        std::fs::create_dir(&manifest).expect("a directory in its place");
        std::fs::write(&lock, "after").expect("writing");
        assert!(before.changed());
        let why = before.put_back().expect_err("a directory cannot be written");
        assert!(why.to_string().contains("khora.toml"), "{why}");
        assert_eq!(std::fs::read_to_string(&lock).expect("reading"), "before");
    }

    fn with_dependency(text: &str, name: &str, url: &str, rev: &str, subdir: Option<&str>) -> (String, Outcome) {
        with_entry(text, name, &entry_line(name, url, &Pin::Rev(rev.to_string()), subdir))
    }

    #[test]
    fn a_missing_table_is_created() {
        let (out, outcome) =
            with_dependency("[package]\nname = \"app\"\n", "pg", "u", "main", None);
        assert_eq!(outcome, Outcome::Added);
        assert_eq!(out, "[package]\nname = \"app\"\n\n[dependencies]\npg = { git = \"u\", rev = \"main\" }\n");
    }

    #[test]
    fn an_existing_table_is_added_to_and_the_comments_survive() {
        let before = "[package]\nname = \"app\"\n\n\
                      # what this needs\n[dependencies]\na = { path = \"../a\" }\n\n\
                      [permissions]\nextern = []\n";
        let (out, outcome) = with_dependency(before, "pg", "u", "main", Some("packages/pg"));
        assert_eq!(outcome, Outcome::Added);
        assert!(out.contains("# what this needs"), "comments should survive: {out}");
        assert!(out.contains("a = { path = \"../a\" }"), "so should the other entry: {out}");
        assert!(out.contains("[permissions]"), "and everything after: {out}");
        let deps = out.find("[dependencies]").expect("the table");
        let pg = out.find("pg = ").expect("the new entry");
        let perms = out.find("[permissions]").expect("the next table");
        assert!(deps < pg && pg < perms, "the entry belongs inside the table: {out}");
        assert!(out.contains("subdir = \"packages/pg\""));
    }

    /// Installing again at a different revision replaces rather than duplicates
    /// -- two entries of one name is a TOML error, so appending would produce a
    /// manifest that no longer parses.
    #[test]
    fn installing_over_an_entry_replaces_it() {
        let before = "[package]\nname = \"app\"\n\n[dependencies]\npg = { git = \"u\", rev = \"old\" }\n";
        let (out, outcome) = with_dependency(before, "pg", "u", "new", None);
        assert_eq!(outcome, Outcome::Updated);
        assert_eq!(out.matches("pg = ").count(), 1, "not twice: {out}");
        assert!(out.contains("rev = \"new\""));
    }

    #[test]
    fn windows_line_endings_stay_windows() {
        let (out, _) =
            with_dependency("[package]\r\nname = \"app\"\r\n", "pg", "u", "main", None);
        assert!(!out.contains('\n') || out.contains("\r\n"));
        assert_eq!(out.matches('\n').count(), out.matches("\r\n").count());
    }

    /// Running the same install twice is a common thing to do, and it should
    /// say so rather than claim a change.
    #[test]
    fn installing_the_same_entry_twice_changes_nothing() {
        let before = "[package]\nname = \"app\"\n";
        let (once, _) = with_dependency(before, "pg", "u", "main", None);
        let (twice, outcome) = with_dependency(&once, "pg", "u", "main", None);
        assert_eq!(outcome, Outcome::Unchanged);
        assert_eq!(once, twice);
    }

    /// `khora update` changes the quoted requirement and nothing else, in
    /// either shape a dependency is written in.
    #[test]
    fn a_requirement_is_raised_in_place() {
        let inline = "[package]\nname = \"app\"\n\n[dependencies]\n\
                      # colors for the UI\n\
                      colors = { git = \"https://example.com/version.git\", version = \"1.1\" } # pinned low\n\
                      other = { git = \"u\", version = \"1.1\" }\n";
        let out = with_requirement(inline, "colors", "1.4.0").expect("found");
        assert!(out.contains("colors = { git = \"https://example.com/version.git\", version = \"1.4.0\" } # pinned low"), "{out}");
        assert!(out.contains("other = { git = \"u\", version = \"1.1\" }"), "{out}");
        assert!(out.contains("# colors for the UI"), "{out}");

        let table = "[package]\nname = \"app\"\n\n[dependencies.colors]\ngit = \"u\"\nversion = \"^1.1\"\n";
        let out = with_requirement(table, "colors", "^1.4.0").expect("found");
        assert!(out.contains("version = \"^1.4.0\""), "{out}");
        assert!(with_requirement(table, "absent", "1").is_none());
    }
}
