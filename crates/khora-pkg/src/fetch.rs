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
use khora_manifest::address::{escaped, escaped_lines};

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
    /// The full commit id: for an annotated tag, the commit it names.
    pub id: String,
    /// The id of the annotated tag itself, when `rev` is one.
    ///
    /// **Lockfiles hold it.** Toolchains up to 0.5.0-rc.2 recorded the tag
    /// object where the commit belongs, and a pin compared only with the commit
    /// would report every one of those tags as moved.
    pub tag_object: Option<String>,
    /// Whether `rev` is a branch, or another ref that moves, rather than a tag
    /// or a commit id, which do not. A lockfile's pin for a branch is the
    /// commit the branch was at, and stays that until somebody moves it.
    pub branch: bool,
    /// Where the branch of the same name is, when `rev` is a tag that has one.
    ///
    /// **Lockfiles hold this too.** Toolchains up to 0.5.0-rc.2 took the branch,
    /// so a pin that is not the tag's commit need not mean the tag moved.
    pub branch_beside: Option<String>,
}

impl Named {
    /// Whether `pinned`, from a lockfile, is what the `rev` names now.
    pub fn is(&self, pinned: &str) -> bool {
        self.id == pinned || self.tag_object.as_deref() == Some(pinned)
    }
}

/// How many names ending in a `rev` a refusal lists.
const SHOWN: usize = 5;

/// The commit `rev` names in `url`, and whether `rev` is a branch.
///
/// A branch by what `git ls-remote` answers, `refs/heads/...`, not by how the
/// name looks: `main` may be a tag and `v1` a branch.
///
/// **The whole name, and the tag before the branch.** `git ls-remote <url>
/// main` lists every ref whose last part is `main`, `refs/heads/a/main` first,
/// and taking the first line locked another branch without a word. Of a tag
/// and a branch that share a name the tag is taken, as `git rev-parse` does:
/// it is the one that does not move. The branch is still there to ask for as
/// `refs/heads/<name>`.
pub fn resolve_ref(url: &str, rev: &str) -> Result<Named> {
    // Already a full id? `ls-remote` will not find it, and asking is pointless.
    if rev.len() == 40 && rev.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(Named { id: rev.to_string(), tag_object: None, branch: false, branch_beside: None });
    }

    // **Both patterns, because an annotated tag is an object of its own**:
    // the first answers with the tag's id, and only the second, `^{}`, with
    // the commit it names.
    let peeled = format!("{rev}^{{}}");
    let out = git(&["ls-remote", "--", url, rev, &peeled], None)
        .with_context(|| format!("asking {url} what `{rev}` is"))?;
    let listed: Vec<(&str, &str)> =
        out.lines().filter_map(|l| l.split_once(char::is_whitespace)).map(|(id, name)| (id, name.trim())).collect();
    let at = |name: &str| listed.iter().find(|(_, listed)| *listed == name).map(|(id, _)| id.to_string());

    let (tag, branch) = (format!("refs/tags/{rev}"), format!("refs/heads/{rev}"));
    // The last is a name written out in full, and `HEAD`.
    for name in [&tag, &branch, rev] {
        let Some(id) = at(name) else { continue };
        let commit = at(&format!("{name}^{{}}"));
        let is_tag = name.starts_with("refs/tags/");
        return Ok(Named {
            tag_object: commit.is_some().then(|| id.clone()),
            id: commit.unwrap_or(id),
            branch: !is_tag,
            branch_beside: at(&branch).filter(|_| is_tag),
        });
    }
    // Names the repository chose, on their way to a terminal.
    let near: Vec<String> = listed
        .iter()
        .filter(|(_, name)| !name.ends_with("^{}"))
        .map(|(_, name)| name.strip_prefix("refs/heads/").or(name.strip_prefix("refs/tags/")).unwrap_or(name))
        .map(|name| format!("`{}`", escaped(name)))
        .collect();
    if near.is_empty() {
        bail!("{url} has no `{rev}`. Check the tag or branch name")
    }
    let more = if near.len() > SHOWN { format!(", and {} more", near.len() - SHOWN) } else { String::new() };
    let near = near[..near.len().min(SHOWN)].join(", ");
    bail!("{url} has no tag or branch called `{rev}`. A name has to be written whole, and it has {near}{more}")
}

/// Checks `rev` out of `url` into `into`, which must already exist and be empty.
pub fn checkout(url: &str, rev: &str, into: &Path) -> Result<()> {
    checkout_over(None, url, rev, into)
}

/// [`checkout`] from a repository on this machine that is the user's own.
///
/// **`file` whatever `GIT_ALLOW_PROTOCOL` says**, and nothing else. The
/// variable is about where packages may come from, and a machine that allows
/// `https` alone still has to be able to read its own working copy.
pub fn checkout_local(repository: &str, rev: &str, into: &Path) -> Result<()> {
    checkout_over(Some("file"), repository, rev, into)
}

fn checkout_over(transports: Option<&str>, url: &str, rev: &str, into: &Path) -> Result<()> {
    git(&["init", "--quiet"], Some(into))?;
    git(&["remote", "add", "--", "origin", url], Some(into))?;

    // `--depth 1` of one revision: no history, no other branches. A tag or a
    // branch name would work here too, but `rev` is a full commit id by the
    // time it arrives, because `resolve_revision` ran first.
    //
    // **Behind `--`, because `fetch` reads an option wherever it finds one**,
    // after the repository included, and this `rev` may be a lockfile's.
    git_over(transports, &["fetch", "--quiet", "--depth", "1", "--", "origin", rev], Some(into))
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
    git_over(None, args, cwd)
}

/// What tells git which repository it is in, whatever directory it runs in.
/// Git sets them for a hook and for an alias.
const ELSEWHERE: [&str; 5] =
    ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_COMMON_DIR"];

fn git_over(transports: Option<&str>, args: &[&str], cwd: Option<&Path>) -> Result<String> {
    let mut command = crate::git::command();
    command.args(args);
    if let Some(transports) = transports {
        command.env(crate::git::ALLOW, transports);
    }
    if let Some(dir) = cwd {
        command.current_dir(dir);
        // **Or the checkout is of the user's own repository**: run from a
        // hook, `git checkout --detach` moved its `HEAD`.
        for variable in ELSEWHERE {
            command.env_remove(variable);
        }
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
