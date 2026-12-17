//! Where a package comes from.
//!
//! A `path` is a directory on this machine; a `git` dependency with `rev` is
//! a repository and a revision inside it. A `git` dependency with `version`
//! is a requirement rather than a source until a version is selected, which
//! [`crate::resolve`] does before anything here sees it.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use khora_manifest::Dependency;

/// Where a package's files come from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// A directory, resolved relative to the manifest that named it.
    ///
    /// Not hashed into the lockfile, and that is deliberate — see
    /// [`crate::lock`]. A path dependency is a working copy somebody is
    /// editing, and pinning its contents would mean re-locking on every save.
    Path(PathBuf),
    /// A git repository at a particular revision.
    ///
    /// `rev` is whatever `git rev-parse` accepts and is resolved to a full
    /// commit id during resolution, so a lockfile never holds a name that can
    /// move.
    Git {
        /// What `git clone` is given.
        url: String,
        /// A branch, tag or commit, resolved to a full commit id on the way
        /// into the lockfile.
        rev: String,
        /// Where in the repository the package is, if it is not the root.
        ///
        /// **A git URL names a repository and not a package.** The two coincide
        /// only in the simplest layout; `packages/postgres` lives inside a
        /// repository that is mostly a compiler, and without this the resolver
        /// looks for `khora.toml` at the root and finds the wrong one.
        subdir: Option<String>,
    },
}

impl Source {
    /// Reads a `[dependencies]` entry that names a `rev` or a `path`.
    ///
    /// `base` is the directory holding the manifest, so a relative `path` means
    /// what it looks like it means.
    pub fn of(name: &str, dependency: &Dependency, base: &Path) -> Result<Self> {
        let git = dependency.git.as_deref();
        let path = dependency.path.as_deref();
        let version = dependency.version.as_deref();

        match (git, path, version) {
            // A version is selected, not read off the entry; the manifest
            // refuses it beside `path` when it is read.
            (_, _, Some(_)) => bail!(
                "`{name}` asks for a version, which names no single commit until one is \
                 selected"
            ),
            (Some(_), Some(_), None) => bail!(
                "`{name}` gives more than one source. Say exactly one of `git` or `path`"
            ),
            (Some(url), None, None) => {
                // A git dependency with no revision is not reproducible, and
                // silently taking the default branch is how a build stops
                // meaning anything. `rev` may be a tag or a branch here; it is
                // resolved to a commit id before it reaches a lockfile.
                let Some(rev) = dependency.rev.as_deref().or(dependency.tag.as_deref()) else {
                    bail!(
                        "`{name}` is a git dependency with no `rev`, `tag` or `version`, so \
                         what it resolves to would change under you. Name one"
                    )
                };
                Ok(Source::Git {
                    url: url.to_string(),
                    rev: rev.to_string(),
                    subdir: dependency.subdir.clone(),
                })
            }
            (None, Some(relative), None) => Ok(Source::Path(here(&base.join(relative)))),
            (None, None, None) => bail!(
                "`{name}` says none of `git`, `path` or `version`, so there is nothing \
                 to resolve"
            ),
        }
    }

    /// Whether the lockfile pins this source's contents.
    ///
    /// A path dependency is a directory somebody is editing; hashing it would
    /// make every save a lockfile change.
    pub fn is_pinned(&self) -> bool {
        matches!(self, Source::Git { .. })
    }
}

/// A path dependency as one directory rather than one route to it.
///
/// **Two members can reach the same directory two ways.** `alpha` writes
/// `../../vendor/shared` and `middle` writes `../shared`, and both land on the
/// same package -- but as strings they are different, and the resolver's
/// "asked for twice and differently" check compares sources. Without this, the
/// most ordinary shape in a monorepo, a diamond, is an error.
///
/// A path that cannot be canonicalized -- pointing at a directory that is not
/// there -- keeps its literal spelling, because the resolver is about to say
/// "which is not a directory" and the spelling is what makes that message
/// useful.
fn here(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(found) => khora_manifest::readable(found),
        Err(_) => path.to_path_buf(),
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Path(p) => write!(f, "path {}", p.display()),
            Source::Git { url, rev, subdir } => match subdir {
                Some(inner) => write!(f, "git {url}#{rev} in {inner}"),
                None => write!(f, "git {url}#{rev}"),
            },
        }
    }
}
