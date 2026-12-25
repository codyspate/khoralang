//! What `khora install` and `khora update` say around the change they make:
//! that it was undone, and that a package may be from another toolchain.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::{bail, Result};
use khora_pkg::Before;

/// Refuses a `--path` that names nothing.
///
/// **What this prevents: a typo changing another project.** The manifest is
/// looked for in the directories above the path, and those of `nosuch` include
/// the working directory: `khora update --path nosuch` updated the project it
/// was run in, or outside one went on to the toolchain's own updater.
pub fn must_exist(path: &Path) -> Result<()> {
    if !path.exists() {
        bail!("there is no `{}` for `--path` to name", path.display());
    }
    Ok(())
}

/// `why`, after putting back what the failed command had written.
///
/// `tried` is what it had raised, which the person has not been told: the
/// conflict in `why` names a requirement their `khora.toml` does not have.
pub fn undone(before: &Before, tried: &[String], why: anyhow::Error) -> anyhow::Error {
    let tried = match tried {
        [] => String::new(),
        lines => format!(". What was tried:\n  {}", lines.join("\n  ")),
    };
    match before.put_back() {
        Ok(true) => anyhow::anyhow!("{why:#}\nkhora.toml and khora.lock are put back as they were{tried}"),
        Ok(false) => why,
        Err(worse) => anyhow::anyhow!("{why:#}\nand undoing the change failed as well: {worse:#}{tried}"),
    }
}

/// `why` a dependency's reach was refused, saying that the change stays.
///
/// It has to stay, or `khora approve` would have nothing to approve; but the
/// project does not build until then, and the refusal alone does not say that
/// `khora.toml` is different from what it was. `written` is whether it is;
/// without that the lockfile alone may have moved, as for a branch.
pub fn kept(before: &Before, written: bool, why: anyhow::Error) -> anyhow::Error {
    let keep = match (written, before.changed()) {
        (true, _) => "khora.toml and khora.lock keep the new version",
        (false, true) => "khora.lock keeps the new commit",
        (false, false) => return why,
    };
    anyhow::anyhow!("{why:#}\n{keep} meanwhile, and builds are refused until then")
}

/// What to say after `khora install <name>` on a pre-release toolchain.
///
/// **The newest release of a package may be the last stable toolchain's**, and
/// may not compile on the candidate for the next one: the errors point into
/// the package's source and say nothing of versions. This cannot tell whether
/// it does. A package from the toolchain's own repository has a commit that
/// does, the toolchain's tag, so the command for that is given; for another
/// there is only its author to ask.
///
/// `None` on a stable toolchain.
pub fn may_not_fit(running: &str, name: &str, version: &str, address: &str, path: &Path) -> Option<String> {
    khora_manifest::Version::parse(running).ok()?.pre?;
    let instead = one_that_fits(running, name, address, path);
    Some(format!(
        "this is Khora {running}, a pre-release, and {name} {version} may have been released for the stable \
         version before it. If it does not compile, {instead}"
    ))
}

/// How to get a release of `name` that compiles on `running`.
fn one_that_fits(running: &str, name: &str, address: &str, path: &Path) -> String {
    let ours = format!("https://github.com/{}", khora_toolchain::install::repository());
    if address.trim_end_matches('/').trim_end_matches(".git") == ours {
        let path = if path == Path::new(".") { String::new() } else { format!(" --path {}", path.display()) };
        format!("take it from this toolchain's own release:\n    khora install {name} --rev v{running}{path}")
    } else {
        format!("ask its repository for a release made for {running}")
    }
}

/// A package this run fetched, for [`misfits`] to name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Fetched {
    name: String,
    /// The release or `rev` taken, as the manifest asked for it.
    at: String,
    address: String,
    /// Where its files are, canonical.
    directory: PathBuf,
    /// The package that asked for it, when that one was fetched too, so that no
    /// manifest of the reader's names this one.
    through: Option<String>,
    /// The directory of the manifest that names it: the project's, as the
    /// command spelled it, or that of a `path` package below it.
    project: PathBuf,
}

/// Every package fetched so far. Kept here rather than carried, because what
/// is reported is an error in a file, far from where the file was resolved.
static FETCHED: Mutex<Vec<Fetched>> = Mutex::new(Vec::new());

/// Remembers the packages of `resolution` that came from a repository, for
/// [`misfits`]. A `path` dependency is somebody's working copy and is left
/// out: an error there is theirs to mend, and so is what its manifest asks for.
///
/// What was remembered of the same files before is replaced. `khora check` at a
/// workspace's root resolves one member after another, and the advice is for
/// the member whose errors are being shown.
pub fn remember(resolution: &khora_pkg::Resolution, project: Option<&str>, manifest: &Path) {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let directory = manifest.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let here = if real(directory) == real(Path::new(".")) { Path::new(".") } else { directory };
    // Where the manifest of `name` is, if it is one the reader edits.
    let own = |name: &str| {
        if Some(name) == project {
            return Some(here.to_path_buf());
        }
        let holder = resolution.packages.iter().find(|package| package.name == name)?;
        matches!(holder.source, khora_pkg::Source::Path(_)).then(|| holder.directory.clone())
    };
    let mut held = FETCHED.lock().unwrap_or_else(PoisonError::into_inner);
    for package in &resolution.packages {
        let khora_pkg::Source::Git { url, rev, .. } = &package.source else { continue };
        let asked_here = package.requested_by.iter().find_map(|by| own(by));
        let fetched = Fetched {
            name: package.name.clone(),
            at: match (&package.version, &package.requested) {
                (Some(version), _) => version.to_string(),
                (None, Some(requested)) => format!("`{requested}`"),
                (None, None) => format!("`{rev}`"),
            },
            address: url.clone(),
            directory: real(&package.directory),
            through: if asked_here.is_some() { None } else { package.requested_by.first().cloned() },
            project: asked_here.unwrap_or_else(|| here.to_path_buf()),
        };
        held.retain(|before| before.directory != fetched.directory);
        held.push(fetched);
    }
}

/// What to say after errors in `files`, one path per error, about the fetched
/// packages some of them are in.
///
/// **What this prevents: 24 errors in files nobody here wrote, and nothing to
/// do about them.** A project whose pin was moved to a new Khora, and whose
/// `postgres` was not, was shown every line of the old `postgres` that the new
/// compiler refuses. No edit in the project mends those.
pub fn misfits(files: &[&Path]) -> Vec<String> {
    let held = FETCHED.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let real: Vec<PathBuf> =
        files.iter().map(|path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf())).collect();
    held.iter()
        .filter_map(|package| {
            let count = real.iter().filter(|file| file.starts_with(&package.directory)).count();
            (count > 0).then(|| misfit(khora_toolchain::RUNNING, package, count))
        })
        .collect()
}

fn misfit(running: &str, package: &Fetched, count: usize) -> String {
    let Fetched { name, at, address, through, project, .. } = package;
    let said = format!(
        "{count} of these errors {} in the package `{name}`, which does not compile on Khora {running} at {at}",
        if count == 1 { "is" } else { "are" }
    );
    match through {
        None => format!("{said}. To get one that does, {}", one_that_fits(running, name, address, project)),
        Some(parent) => {
            format!("{said}. `{parent}` asks for that one, so it is a newer release of `{parent}` that is needed")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command has to work as pasted, and a package pulled in by another
    /// is not one the project can move.
    #[test]
    fn a_package_that_does_not_compile_is_named_with_the_way_out() {
        let postgres = Fetched {
            name: "postgres".into(),
            at: "`v0.4.0`".into(),
            address: HERE.into(),
            directory: PathBuf::from("/store/x"),
            through: None,
            project: PathBuf::from("."),
        };
        assert_eq!(
            misfit("0.5.0-rc.5", &postgres, 24),
            "24 of these errors are in the package `postgres`, which does not compile on Khora 0.5.0-rc.5 at \
             `v0.4.0`. To get one that does, take it from this toolchain's own release:\n    \
             khora install postgres --rev v0.5.0-rc.5"
        );
        let beside = Fetched { project: PathBuf::from("app"), ..postgres.clone() };
        assert!(misfit("0.5.0-rc.5", &beside, 1).ends_with("--rev v0.5.0-rc.5 --path app"));
        let elsewhere = Fetched { address: "https://example.com/pg".into(), ..postgres.clone() };
        assert!(misfit("0.5.0", &elsewhere, 1).ends_with("ask its repository for a release made for 0.5.0"));
        let deeper = Fetched { through: Some("orm".into()), ..postgres };
        let said = misfit("0.5.0", &deeper, 2);
        assert!(said.ends_with("a newer release of `orm` that is needed") && !said.contains("khora install"), "{said}");
    }

    const HERE: &str = "https://github.com/codyspate/khoralang";

    /// The command has to work as pasted, `--path` included.
    #[test]
    fn a_candidate_says_how_to_take_a_package_at_its_own_tag() {
        let said = may_not_fit("0.5.0-rc.2", "postgres", "0.1.0", HERE, Path::new(".")).expect("a note");
        assert!(said.contains("postgres 0.1.0 may have been released for the stable version before it"), "{said}");
        assert!(said.ends_with("khora install postgres --rev v0.5.0-rc.2"), "{said}");
        let said = may_not_fit("0.5.0-rc.2", "postgres", "0.1.0", &format!("{HERE}.git"), Path::new("app"));
        assert!(said.expect("a note").ends_with("--rev v0.5.0-rc.2 --path app"));
    }

    /// The toolchain's tag names nothing in somebody else's repository.
    #[test]
    fn a_package_from_elsewhere_gets_no_command_that_cannot_work() {
        let said = may_not_fit("0.5.0-rc.2", "shapes", "1.0.0", "https://example.com/shapes", Path::new("."));
        let said = said.expect("a note");
        assert!(!said.contains("--rev"), "{said}");
    }

    #[test]
    fn a_stable_toolchain_says_nothing() {
        assert_eq!(may_not_fit("0.5.0", "postgres", "0.2.0", HERE, Path::new(".")), None);
    }
}
