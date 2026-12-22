//! Starting git.
//!
//! **Every git the toolchain runs starts here**, so that none of them can be
//! the one that forgot to narrow the transports. The other half is the
//! caller's: a value from outside goes after `--`, or after
//! `--end-of-options` where git wants a revision and `--` would end the
//! revisions instead (git 2.24 and later). [`khora_manifest::address`]
//! refuses the values that would matter; this is for the one it misses.

use std::process::Command;

use khora_manifest::address::TRANSPORTS;

/// What git reads the transports it may use from.
pub(crate) const ALLOW: &str = "GIT_ALLOW_PROTOCOL";

/// `git`, allowed to fetch over [`TRANSPORTS`] and nothing else.
///
/// **What this prevents: an ordinary address becoming a command.** The user's
/// configuration can rewrite an address (`insteadOf`) and can allow `ext::`,
/// whose address *is* a command, and which transports git allows by default
/// has changed between versions. The variable overrides all of it.
///
/// The cost is the user's own remote helper: an `insteadOf` onto one works
/// for `git clone` and not for a package. Where the variable is set already
/// it is narrowed and never widened, so a machine that allows only `https`
/// still does.
pub fn command() -> Command {
    let mut command = Command::new("git");
    command.env(ALLOW, allowed(std::env::var_os(ALLOW).map(|set| set.to_string_lossy().into_owned()).as_deref()));
    command
}

/// The transports to allow, given what the environment allows already.
///
/// An empty answer allows none, which is what git reads an empty variable as.
fn allowed(already: Option<&str>) -> String {
    let kept = |transport: &&str| already.is_none_or(|set| set.split(':').any(|one| one == *transport));
    TRANSPORTS.iter().copied().filter(kept).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_narrows_the_transports_and_never_widens_them() {
        assert_eq!(allowed(None), "https:ssh:http:git:file");
        assert_eq!(allowed(Some("ext:https")), "https");
        assert_eq!(allowed(Some("")), "");
    }

    /// The address runs a command, and git has been told to let it.
    #[test]
    fn a_transport_that_runs_a_command_is_not_used_even_when_git_allows_it() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let marker = tmp.path().join("ran");
        let out = command()
            .args(["-c", "protocol.ext.allow=always", "ls-remote", "--"])
            .arg(format!("ext::sh -c touch% {}", marker.display()))
            .output()
            .expect("git on the path");
        assert!(!marker.exists(), "git ran the address");
        assert!(!out.status.success());
    }
}
