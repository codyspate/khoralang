//! Where the symbolic links in a fetched package lead.
//!
//! **What this prevents: a repository reading the machine it is fetched to.**
//! A build, the content hash and the reach pass all follow links, so a
//! committed `src/more` pointing at `/home/someone/project` compiled what was
//! there into the program, and one pointing at `/` had the hash walk the disk.
//!
//! One check of the whole checkout, before anything else walks it, rather than
//! one in every walk: a walk that forgot would be the hole again. It is asked
//! again on every resolution, because the store keeps what it was given before
//! anything asked, and a link to nothing leads somewhere once somebody makes
//! the directory. The cost is a directory listing of the checkout each time.
//!
//! **Not asked of a `path` package in the user's own manifest.** That is their
//! directory, and where its links go is their business.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_manifest::address::escaped;

/// How many directories a walk that follows links may visit beyond the ones
/// there are.
///
/// Forty directories holding two links each to the next are no cycle, and a
/// walk of them ends after a million million visits.
const REPEATS: u64 = 100_000;

/// How many directories deep a walk that follows links may go.
///
/// Every walk of a checkout calls itself once for each, this one included, so
/// a repository of a few thousand directories, each linking to the next, ran
/// out of stack.
const DEPTH: usize = 256;

/// Refuses `checkout`, fetched for `package`, if a walk of it that follows
/// links would leave it or not end.
///
/// A link that no build reads is left alone wherever it leads: a `LICENSE`,
/// or a `target`, which every walk skips. (`subdir` and `path` can still name
/// one, and are held to the checkout where they are read.)
pub(crate) fn contained(package: &str, checkout: &Path) -> Result<()> {
    let root = checkout.canonicalize().with_context(|| format!("reading {}", checkout.display()))?;
    let mut scan = Scan { package, root: &root, visits: HashMap::new() };
    let visits = scan.directory(&root, 0)?;
    if visits > scan.visits.len() as u64 + REPEATS {
        bail!(
            "`{package}`: the symbolic links in it lead to the same directories so many times over \
             that reading its sources would not finish"
        );
    }
    Ok(())
}

struct Scan<'a> {
    package: &'a str,
    /// The checkout, canonical, so that where a link lands can be compared.
    root: &'a Path,
    /// How many directories a walk from each one visits, or `None` for one
    /// this is in the middle of: reaching such a one again is a cycle.
    /// Counted once each, so that this ends where the walk would not.
    visits: HashMap<PathBuf, Option<u64>>,
}

impl Scan<'_> {
    /// `directory` is canonical, and `depth` directories below the root as
    /// this reached it.
    fn directory(&mut self, directory: &Path, depth: usize) -> Result<u64> {
        if depth > DEPTH {
            bail!(
                "`{}`: `{}` is more than {DEPTH} directories deep, counting the ones its symbolic \
                 links lead through",
                self.package,
                self.shown(directory)
            );
        }
        self.visits.insert(directory.to_path_buf(), None);
        let reading = || format!("reading the directory {}", directory.display());
        let mut entries = std::fs::read_dir(directory)
            .and_then(Iterator::collect::<std::io::Result<Vec<_>>>)
            .with_context(reading)?;
        // So that of two bad links the same one is named every time.
        entries.sort_by_key(std::fs::DirEntry::file_name);

        let mut visits: u64 = 1;
        for entry in entries {
            let kind = entry.file_type().with_context(reading)?;
            let next = if kind.is_dir() {
                Some(entry.path())
            } else if kind.is_symlink() {
                self.link(&entry.path())?
            } else {
                None
            };
            let Some(next) = next else { continue };
            let under = match self.visits.get(&next) {
                Some(Some(counted)) => *counted,
                Some(None) => bail!(
                    "`{}`: `{}` is a symbolic link that leads back to a directory it is reached \
                     through, so reading the package's sources would not end",
                    self.package,
                    self.shown(&entry.path())
                ),
                None => self.directory(&next, depth + 1)?,
            };
            visits = visits.saturating_add(under);
        }
        self.visits.insert(directory.to_path_buf(), Some(visits));
        Ok(visits)
    }

    /// The directory `link` leads a walk into, if it leads to one.
    fn link(&self, link: &Path) -> Result<Option<PathBuf>> {
        let name = link.file_name().unwrap_or_default().to_string_lossy();
        // In either case, for a filesystem that opens `Khora.toml` as this.
        let lower = name.to_ascii_lowercase();
        let source = lower == "khora.toml" || lower.ends_with(".kh");
        // In this case only, as the walks have it: they go into `Target`.
        let skipped = name == "target" || name == ".git";
        let lands = link.canonicalize().ok();
        let is_dir = lands.as_deref().is_some_and(Path::is_dir);
        if !source && (!is_dir || skipped) {
            return Ok(None);
        }
        let to = || escaped(&std::fs::read_link(link).unwrap_or_default().display().to_string());
        match lands {
            None => bail!(
                "`{}`: `{}` is a symbolic link to `{}`, which is not there",
                self.package,
                self.shown(link),
                to()
            ),
            Some(lands) if !lands.starts_with(self.root) => bail!(
                "`{}`: `{}` is a symbolic link to `{}`, outside the repository the package was \
                 fetched from. What is there is this machine's and not the package's",
                self.package,
                self.shown(link),
                to()
            ),
            Some(lands) => Ok(is_dir.then_some(lands)),
        }
    }

    /// `path` as the repository spells it.
    fn shown(&self, path: &Path) -> String {
        let inside = path.strip_prefix(self.root).unwrap_or(path);
        escaped(&inside.display().to_string().replace('\\', "/"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// No cycle in it, and no walk of it ends.
    #[test]
    fn links_that_multiply_are_refused() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        for level in 0..40 {
            let here = tmp.path().join(level.to_string());
            std::fs::create_dir(&here).expect("a directory");
            for name in ["a", "b"] {
                symlink(format!("../{}", level + 1), here.join(name)).expect("a link");
            }
        }
        std::fs::create_dir(tmp.path().join("40")).expect("a directory");
        let why = contained("dep", tmp.path()).expect_err("refused").to_string();
        assert!(why.contains("`dep`") && why.contains("would not finish"), "{why}");
    }

    /// Each directory links to the next and to nothing else, so there is no
    /// cycle and little to visit; this recursed once for each until the stack
    /// was gone.
    #[test]
    fn a_long_chain_of_links_is_refused_and_does_not_overflow_the_stack() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        for level in 0..5_000 {
            let here = tmp.path().join(format!("{level:05}"));
            std::fs::create_dir(&here).expect("a directory");
            symlink(format!("../{:05}", level + 1), here.join("next")).expect("a link");
        }
        std::fs::create_dir(tmp.path().join("05000")).expect("a directory");
        let why = contained("dep", tmp.path()).expect_err("refused").to_string();
        assert!(why.contains("`dep`") && why.contains("directories deep"), "{why}");
    }

    /// The name is the repository's to choose, and the message goes to a
    /// terminal.
    #[test]
    fn a_links_name_and_target_are_escaped() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        symlink("/\u{1b}[2J", tmp.path().join("\u{1b}[2J.kh")).expect("a link");
        let why = contained("dep", tmp.path()).expect_err("refused").to_string();
        assert!(!why.contains('\u{1b}') && why.contains("`\\u{1b}[2J.kh`") && why.contains("`/\\u{1b}[2J`"), "{why}");
    }
}
