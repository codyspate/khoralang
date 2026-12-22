//! Getting a package's files onto this machine.
//!
//! # Why `git` the program, and not a git library
//!
//! Linking one would add a large dependency and a second implementation of
//! authentication, and it would still be worse at the job: whoever runs this
//! already has git configured — credentials, SSH agents, proxies, `insteadOf`
//! rewrites, whatever their company does — and shelling out inherits all of it
//! for free. The cost is that git has to be on the path, which is true of
//! everyone who obtained Khora, and an error message says so plainly.
//!
//! The checkout is deliberately shallow and detached. Nothing here wants
//! history, and a working copy with a branch checked out is a working copy
//! somebody might expect to be able to commit in.

use std::path::Path;

use anyhow::{bail, Context, Result};
use khora_manifest::address::escaped_lines;

/// The full commit id `rev` names in `url`.
///
/// Resolved before anything is written down, so a lockfile never records a
/// branch or a tag — both of which can be moved, which would make a locked
/// build mean something different tomorrow.
pub fn resolve_revision(url: &str, rev: &str) -> Result<String> {
    resolve_ref(url, rev).map(|named| named.id)
}

/// What a `rev` named when the repository was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The full commit id.
    pub id: String,
    /// Whether `rev` is a branch, which moves, rather than a tag or a commit
    /// id, which do not. A lockfile's pin for a branch is the commit the
    /// branch was at, and stays that until somebody moves it.
    pub branch: bool,
}

/// The commit `rev` names in `url`, and whether `rev` is a branch.
///
/// A branch by what `git ls-remote` answers, `refs/heads/...`, not by how the
/// name looks: `main` may be a tag and `v1` a branch.
pub fn resolve_ref(url: &str, rev: &str) -> Result<Named> {
    // Already a full id? `ls-remote` will not find it, and asking is pointless.
    if rev.len() == 40 && rev.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(Named { id: rev.to_string(), branch: false });
    }

    let out = git(&["ls-remote", "--", url, rev], None)
        .with_context(|| format!("asking {url} what `{rev}` is"))?;
    let Some(line) = out.lines().next() else {
        bail!("{url} has no `{rev}`. Check the tag or branch name")
    };
    let mut fields = line.split_whitespace();
    let Some(id) = fields.next() else {
        bail!("`git ls-remote {url} {rev}` answered `{line}`, which has no commit id in it")
    };
    let branch = fields.next().is_some_and(|reference| reference.starts_with("refs/heads/"));
    Ok(Named { id: id.to_string(), branch })
}

/// Checks `rev` out of `url` into `into`, which must already exist and be empty.
pub fn checkout(url: &str, rev: &str, into: &Path) -> Result<()> {
    git(&["init", "--quiet"], Some(into))?;
    git(&["remote", "add", "--", "origin", url], Some(into))?;

    // `--depth 1` of one revision: no history, no other branches. A tag or a
    // branch name would work here too, but `rev` is a full commit id by the
    // time it arrives, because `resolve_revision` ran first.
    //
    // **Behind `--`, because `fetch` reads an option wherever it finds one**,
    // after the repository included, and this `rev` may be a lockfile's.
    git(&["fetch", "--quiet", "--depth", "1", "--", "origin", rev], Some(into))
        .with_context(|| format!("fetching {rev} from {url}"))?;
    git(&["checkout", "--quiet", "--detach", "FETCH_HEAD"], Some(into))
        .with_context(|| format!("checking out {rev}"))?;

    // The store hashes what is here, and `.git` holds a different hash of the
    // same content — plus pack files whose bytes depend on how the fetch went.
    // Leaving it would make one revision hash differently on two machines.
    std::fs::remove_dir_all(into.join(".git"))
        .with_context(|| format!("removing the .git directory under {}", into.display()))?;
    Ok(())
}

fn git(args: &[&str], cwd: Option<&Path>) -> Result<String> {
    let mut command = crate::git::command();
    command.args(args);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }

    let output = command.output().map_err(|e| {
        anyhow::anyhow!(
            "could not run `git`: {e}. Khora resolves git dependencies by running it, so \
             it has to be on the path"
        )
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("`git {}` failed:\n{}", args.join(" "), escaped_lines(stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **For the value the checks upstream miss**: handed to git as it is, an
    /// option is a repository or a revision that does not exist. Each would
    /// create the marker.
    #[test]
    fn a_value_that_is_an_option_is_not_one_to_git() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let marker = tmp.path().join("ran");
        let option = format!("--upload-pack=touch {};", marker.display());
        let repository = tmp.path().join("repository");
        std::fs::create_dir(&repository).expect("a directory");
        git(&["init", "--quiet"], Some(&repository)).expect("a repository");
        let url = repository.display().to_string();
        let staged = |name: &str| {
            let at = tmp.path().join(name);
            std::fs::create_dir(&at).expect("a directory");
            at
        };

        resolve_ref(&option, "main").expect_err("no such repository");
        assert!(!marker.exists(), "ls-remote ran its repository");
        checkout(&url, &option, &staged("by-rev")).expect_err("no such revision");
        assert!(!marker.exists(), "fetch ran its revision");
        let why = checkout(&option, "main", &staged("by-url")).expect_err("no such repository");
        assert!(!marker.exists(), "the remote's address was run");
        assert!(format!("{why:#}").contains("fetching main"), "`remote add` took it for an option: {why:#}");
    }
}
