//! What `khora install` and `khora update` say around the change they make:
//! that it was undone, and that a package may be from another toolchain.

use std::path::Path;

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
    let ours = format!("https://github.com/{}", khora_toolchain::install::repository());
    let from_here = address.trim_end_matches('/').trim_end_matches(".git") == ours;
    let instead = if from_here {
        let path = if path == Path::new(".") { String::new() } else { format!(" --path {}", path.display()) };
        format!("take it from this toolchain's own release:\n    khora install {name} --rev v{running}{path}")
    } else {
        format!("ask its repository for a release made for {running}")
    };
    Some(format!(
        "this is Khora {running}, a pre-release, and {name} {version} may have been released for the stable \
         version before it. If it does not compile, {instead}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
