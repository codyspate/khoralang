//! Several Khora versions on one machine, and which one a project wants.
//!
//! Two halves, and only the first is interesting. A project says which compiler
//! it expects; a machine holds several; something has to pick. That picking is
//! pure and lives here. Actually replacing the running process with the chosen
//! one is the caller's job, because it is an `exec` and cannot be tested.
//!
//! # The pin lives in `khora.toml`
//!
//! ```toml
//! [toolchain]
//! version = "0.1.0"
//! ```
//!
//! Rust and Node both put this in a file of its own — `rust-toolchain.toml`,
//! `.nvmrc` — and the argument for that is that a toolchain is not a property
//! of the package. The argument against it is that a project then has two files
//! that both have to be found, both have to be committed, and only one of which
//! anybody remembers. One file that says everything about how to build this is
//! easier to keep true.
//!
//! # What a missing version does
//!
//! It stops, and names what is missing. Falling back to whatever is installed
//! is the failure mode this whole feature exists to prevent: a build that
//! quietly used a different compiler than the one the project asked for is
//! worse than no pin at all, because it looks like it worked.
//!
//! # Two ways a toolchain gets here
//!
//! [`install`](install::install) downloads a published release. `link`
//! registers one already on disk, which is what somebody with two checkouts of
//! this repository needs and what no download can provide.
//!
//! # What an unpinned directory gets
//!
//! Whatever is on `PATH`, unless [`install::set_default`] has said otherwise.
//! A default is a machine-wide preference and a pin is a project's
//! requirement, so a pin always wins — see [`wanted_version`].

#![deny(missing_docs)]

pub mod install;

use std::io::{BufRead as _, Read as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

/// The version of the toolchain doing the asking.
///
/// `CARGO_PKG_VERSION` unless a packaged build said otherwise. A release
/// candidate is tagged `v0.2.0-rc.1` while the manifest still says `0.2.0` —
/// bumping every crate for each candidate is churn, and the two disagreeing is
/// worse than either: a pin on `0.2.0-rc.1` would find a toolchain that
/// reports `0.2.0` and decide it was the wrong one.
///
/// `scripts/package.sh` sets `KHORA_RELEASE` from the tag, so what a released
/// binary reports is what it was published as.
pub const RUNNING: &str = match option_env!("KHORA_RELEASE") {
    Some(named) => named,
    None => env!("CARGO_PKG_VERSION"),
};

/// What `khora --version` prints: the version, the commit, and the target.
///
/// **[`RUNNING`] alone is what a *pin* compares against and is deliberately
/// just the version.** This is the other question — "which compiler is this,
/// exactly?" — and a bug report needs its answer. Two builds of `0.1.0` from
/// either side of a fix report the same `RUNNING`, and during a release
/// candidate most reports come from people building the compiler themselves,
/// where the version says almost nothing. `build.rs` assembles it, so a build
/// with no `git` and no repository still gets the version and the target.
pub const VERSION_LINE: &str = env!("KHORA_VERSION_LINE");

/// Set on a toolchain that was handed a command, to the version it was filed
/// under, so `khora` cannot re-exec forever.
///
/// A link pointing at the wrong binary, or a toolchain whose reported version
/// disagrees with the directory it is filed under, would otherwise be an
/// infinite chain of `exec`s that looks like a hang.
///
/// It says that a hand-over happened, and not that it was the right one: up to
/// 0.5.0-rc.3 they choose by the working directory and never by the project
/// named. [`FINAL`] is what ends the chain.
pub const ACTIVE: &str = "KHORA_TOOLCHAIN";

/// Set beside [`ACTIVE`] on a toolchain that was handed a command by one that
/// had been handed it too. That one keeps the command whatever it is.
///
/// A second name rather than a second meaning for `ACTIVE`, whose value every
/// published version sets the same way. Those up to 0.5.0-rc.3 do not read this
/// one, and need not: `ACTIVE` alone stops them.
pub const FINAL: &str = "KHORA_TOOLCHAIN_FINAL";

/// Where toolchains and the package store live.
///
/// `$KHORA_HOME`, or `~/.khora`. The same root `khora-pkg` uses, so a machine
/// has one Khora directory rather than two.
pub fn home() -> Result<PathBuf> {
    if let Some(explicit) = std::env::var_os("KHORA_HOME") {
        return Ok(PathBuf::from(explicit));
    }
    let base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    match base {
        Some(h) => Ok(h.join(".khora")),
        None => bail!(
            "no home directory: neither HOME nor USERPROFILE is set. Set KHORA_HOME to \
             say where Khora should keep its toolchains"
        ),
    }
}

/// `<home>/toolchains`.
pub fn toolchains_dir() -> Result<PathBuf> {
    Ok(home()?.join("toolchains"))
}

/// One installed toolchain.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Toolchain {
    /// The version it is filed under, which is the directory's name.
    pub version: String,
    /// The executable to run.
    pub binary: PathBuf,
}

/// The name a Khora executable has on this platform.
pub(crate) fn executable() -> String {
    format!("khora{}", std::env::consts::EXE_SUFFIX)
}

/// Every toolchain under `<home>/toolchains`, sorted.
///
/// A directory with no executable in it is skipped rather than reported: an
/// interrupted `link` leaves one, and it is not the caller's problem.
pub fn installed() -> Result<Vec<Toolchain>> {
    let dir = toolchains_dir()?;
    let Ok(entries) = std::fs::read_dir(&dir) else { return Ok(Vec::new()) };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(version) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let binary = path.join("bin").join(executable());
        if binary.is_file() {
            out.push(Toolchain { version: version.to_string(), binary });
        }
    }
    out.sort();
    Ok(out)
}

/// What a directory's manifests say about which Khora to run.
///
/// **"No pin" and "no answer" are different**, and telling them apart is the
/// whole reason this is not just an `Option`. A pin is required, so a project
/// without one has to be stopped -- but a manifest that does not parse has not
/// said it has no pin, it has said nothing at all, and reporting *that* as a
/// missing `[toolchain]` tells somebody to add a table they are looking at.
/// It was how `[toolchain]` with a typo in the version came back as "this
/// project does not say which Khora builds it".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pin {
    /// A manifest named a version, or a channel.
    Found(String),
    /// Every manifest up the tree parsed, and none of them pins anything.
    ///
    /// The path is the nearest one, which is where the pin should go.
    Missing(PathBuf),
    /// A manifest could not be read, so it has not answered. Carries the
    /// rendered error, which already names the file, because **nothing else
    /// reports this one**.
    ///
    /// The obvious thing was to stay quiet and leave it to the command that
    /// checks manifests. There is no such command: `khora check khora.toml`
    /// reads it as Khora source and says `expected a declaration` at
    /// `[package]`. So a `[toolchain]` with no `version` in it -- a project
    /// with no working pin, now that a pin is required -- produced no
    /// diagnostic from any command at all.
    Unreadable(String),
    /// No manifest anywhere above. Not a Khora project, and entitled to no
    /// opinion: `khora --version` in an empty directory has to work.
    NoProject,
}

/// Walks up from `start` looking for a pin.
///
/// **Does not stop at the first manifest it finds.** A workspace member has its
/// own manifest and almost never its own pin -- two members built together
/// under different compilers is not a thing anybody means -- so stopping there
/// found the member's, saw no `[toolchain]`, and reported that the project pins
/// nothing. The pin belongs to the workspace, and the workspace is further up.
pub fn pin_status(start: &Path) -> Pin {
    match found_pin(start) {
        Ok(Some((version, _))) => Pin::Found(version),
        Ok(None) => Pin::NoProject,
        Err(pin) => pin,
    }
}

/// The pin governing `start`, and the manifest that supplied it.
///
/// **Which manifest answered is a fact somebody asks for.** `khora toolchain
/// which` has to say *why* a version is the answer, and "this project pins it"
/// and "the workspace pins it" are different sentences: the second one tells a
/// member's owner that the file to edit is not the one they are standing in.
pub fn pinned_at(start: &Path) -> Option<(String, PathBuf)> {
    found_pin(start).ok().flatten()
}

/// The walk both of the above are.
///
/// `Err` carries the two answers that are not a pin and not "nothing above" --
/// a manifest that would not parse, and a tree of manifests none of which pins
/// anything -- because they are [`Pin`]'s business and not [`pinned_at`]'s.
fn found_pin(start: &Path) -> Result<Option<(String, PathBuf)>, Pin> {
    // **Absolute first, because the walk cannot climb out of a relative
    // path.** `pin_status(Path::new("."))` in a workspace member walked `.`,
    // then `""` -- which joins to the same `khora.toml` all over again -- and
    // then ran out of parents one directory below where the pin was. So a
    // member with no `[toolchain]` of its own, which is every member `khora
    // new` scaffolds, reported no pin and fell through to the machine's
    // default: two developers with different defaults got different compilers
    // for the same member, and nothing said so. `khora_manifest::workspace`
    // makes the same walk absolute for the same reason.
    let from = absolute(if start.is_dir() { start } else { start.parent().unwrap_or(Path::new(".")) });
    let mut here: Option<&Path> = Some(from.as_path());
    let mut nearest = None;
    while let Some(dir) = here {
        let candidate = dir.join("khora.toml");
        if candidate.is_file() {
            let parsed = match khora_manifest::Manifest::load(&candidate) {
                Ok(parsed) => parsed,
                Err(why) => return Err(Pin::Unreadable(why.to_string())),
            };
            if let Some(toolchain) = parsed.manifest.toolchain {
                return Ok(Some((toolchain.version, candidate)));
            }
            nearest.get_or_insert(candidate);
        }
        here = dir.parent();
    }
    match nearest {
        Some(path) => Err(Pin::Missing(path)),
        None => Ok(None),
    }
}

/// `path` as an absolute path, so a walk upwards can leave the working
/// directory.
///
/// Canonicalizing an empty path fails, and an empty path is what
/// `Path::new("member").parent()` gives -- meaning the working directory,
/// not nowhere.
fn absolute(path: &Path) -> PathBuf {
    if let Ok(found) = path.canonicalize() {
        return khora_manifest::readable(found);
    }
    match std::env::current_dir() {
        Ok(here) => here.join(path),
        Err(_) => path.to_path_buf(),
    }
}

/// The version a project asks for, if it asks.
///
/// [`pin_status`] with the reasons for `None` collapsed, for the callers that
/// only need the version.
pub fn pinned_version(start: &Path) -> Option<String> {
    match pin_status(start) {
        Pin::Found(version) => Some(version),
        _ => None,
    }
}

/// A pin that names "the newest one" rather than a version.
///
/// **Resolved against installed toolchains, never over the network.** Asking
/// GitHub which release is newest would put an HTTP request in front of every
/// `khora` invocation -- including the ones an editor makes while somebody
/// types -- so a channel here means the newest toolchain *on this machine*.
/// `khora update` is what makes a new one available; a channel decides which
/// of the ones already present to run.
///
/// The cost is that a channel is not reproducible, and that is the point of it:
/// the project that most wants to build against whatever compiler was
/// installed this morning is the one developing the compiler. A project that
/// needs the same answer twice writes a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// `latest`: the newest release, candidates excluded.
    Stable,
    /// `latest.rc`: the newest of anything, candidates included.
    Any,
}

impl Channel {
    /// The channel `pin` names, if it names one.
    pub fn of(pin: &str) -> Option<Channel> {
        match pin {
            "latest" => Some(Channel::Stable),
            "latest.rc" => Some(Channel::Any),
            _ => None,
        }
    }

    /// The newest installed version this channel accepts.
    ///
    /// `running` is a candidate alongside `have`, so that a binary somebody
    /// built, or a machine before its first `khora toolchain install`, still
    /// resolves to something. A version that does not parse is skipped rather
    /// than ordered arbitrarily -- a directory under `toolchains` is named by
    /// whoever created it, and one named `scratch` is not a release.
    pub fn newest(self, running: &str, have: &[Toolchain]) -> Option<String> {
        have.iter()
            .map(|t| t.version.as_str())
            .chain(std::iter::once(running))
            .filter_map(|text| khora_manifest::Version::parse(text).ok().map(|v| (v, text)))
            .filter(|(version, _)| match self {
                Channel::Any => true,
                Channel::Stable => version.pre.is_none(),
            })
            .max_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, text)| text.to_string())
    }
}

/// What to do about a pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// No pin, or the pin names the version already running.
    Proceed,
    /// Hand over to another toolchain.
    Handover(Toolchain),
    /// The pin names something not installed.
    Missing {
        /// The version the project asked for.
        wanted: String,
        /// What is installed instead, for the message.
        available: Vec<String>,
    },
}

/// Decides what a `khora` invocation should do about the project's pin.
///
/// About one process only. A toolchain filed under a version it does not
/// report is told to hand over to itself every time it asks, so whoever acts
/// on the answer has to count; see [`ACTIVE`] and [`FINAL`].
pub fn decide(pin: Option<&str>, running: &str, have: &[Toolchain]) -> Decision {
    let Some(wanted) = pin else { return Decision::Proceed };
    // **A channel is resolved here, against what is installed.** `latest` is
    // not a version anybody can hand over to, and it must become one before
    // any of the comparisons below mean anything. The candidates are the
    // installed toolchains plus the binary already running, so a machine with
    // an empty `toolchains` directory still resolves rather than reporting
    // that `latest` is not installed.
    let resolved;
    let wanted = match Channel::of(wanted) {
        None => wanted,
        Some(channel) => match channel.newest(running, have) {
            Some(version) => {
                resolved = version;
                resolved.as_str()
            }
            // Only reachable when the running version does not parse, since it
            // is always a candidate. Proceeding is the right answer: there is
            // nothing else to run.
            None => return Decision::Proceed,
        },
    };
    if wanted == running {
        return Decision::Proceed;
    }
    match have.iter().find(|t| t.version == wanted) {
        Some(found) => Decision::Handover(found.clone()),
        None => Decision::Missing {
            wanted: wanted.to_string(),
            available: have.iter().map(|t| t.version.clone()).collect(),
        },
    }
}

/// `decision`, or the `khora` on this machine that is the missing version
/// without being filed under `toolchains`.
///
/// **What this prevents: "0.4.0 is not installed", said to somebody running
/// it.** The installer unpacks a version into `<home>/bin` and files nothing.
/// With 0.4.0 there and a newer default, `khora check app` for an `app` that
/// pins 0.4.0 starts in 0.4.0, which hands it to the default without looking
/// at `app`; and the default knew only the directory.
///
/// Looks in `<home>/bin` and then along `PATH`, and asks each `khora` it finds
/// for its version. **That runs them**, which is why it is done only where the
/// command would otherwise be refused. A build of somebody's own that reports
/// the pinned version counts, as it does when it is the one typed.
pub fn or_the_one_on_the_path(decision: Decision) -> Decision {
    let Decision::Missing { wanted, available } = decision else { return decision };
    let along_the_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).filter(|dir| dir.is_absolute()).collect::<Vec<_>>())
        .unwrap_or_default();
    let real = |path: &Path| path.canonicalize().ok();
    // This one has said already that it is not the version wanted.
    let mut asked: Vec<PathBuf> = std::env::current_exe().ok().and_then(|exe| real(&exe)).into_iter().collect();
    for dir in home().ok().map(|home| home.join("bin")).into_iter().chain(along_the_path) {
        let binary = dir.join(executable());
        let Some(place) = real(&binary) else { continue };
        if asked.contains(&place) {
            continue;
        }
        asked.push(place);
        // `0.4.0 (930a05c) x86_64-unknown-linux-gnu`
        let said = reported_version(&binary).unwrap_or_default();
        if said.split_whitespace().next() == Some(wanted.as_str()) {
            return Decision::Handover(Toolchain { version: wanted, binary });
        }
    }
    Decision::Missing { wanted, available }
}

/// What to tell somebody whose pinned version is not installed.
///
/// Names the version, what is there, and the command that fixes it. "Not
/// found" on its own leaves them guessing at both the directory layout and the
/// subcommand.
pub fn missing_message(wanted: &str, available: &[String]) -> String {
    let mut out = format!(
        "this project pins Khora {wanted}, which is not installed.\n\n\
         Khora will not fall back to another version: a build that quietly used \
         a different compiler than the one the project asked for is worse than \
         no pin at all, because it looks like it worked.\n"
    );
    if available.is_empty() {
        out.push_str("\nNo other toolchains are installed.\n");
    } else {
        out.push_str(&format!("\nInstalled: {}\n", available.join(", ")));
    }
    out.push_str(&format!(
        "\nGet it:\n\n    khora toolchain install {wanted}\n\n\
         Or register one you built yourself:\n\n    \
         khora toolchain link {wanted} <path-to-khora>\n"
    ));
    out
}

/// The version this directory should be built with, and why.
///
/// A project's pin first, then the machine's default. **A pin always wins**:
/// a default is a preference somebody expressed once, and a pin is a
/// requirement the project restates every time it is built.
///
/// `None` means neither, which is the ordinary case and the one where the
/// `khora` on `PATH` simply runs.
pub fn wanted_version(start: &Path) -> Option<String> {
    pinned_version(start).or_else(install::default_version)
}

/// What `binary` says its version is, or an error if it is not a Khora.
///
/// **What this prevents: a toolchain that is a text file.** [`link`] copies
/// what it is given, and a file that is not a compiler was found out when it
/// became the default and every command in every unpinned directory failed
/// with `Permission denied`.
///
/// It runs the file with `--version`, so it runs whatever the person named,
/// for no longer than [`ANSWER_WITHIN`]: a program that takes no notice of
/// `--version` may be a server, or wait for somebody to type.
///
/// The version reported is not held to the one it is being registered under:
/// a build of the next release says the last one's until it is cut.
pub fn reported_version(binary: &Path) -> Result<String> {
    reported_within(binary, ANSWER_WITHIN)
}

/// How long a file has to answer `--version`. A Khora takes milliseconds; the
/// rest is for a loaded machine, or a system that scans a new executable.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

fn reported_within(binary: &Path, limit: Duration) -> Result<String> {
    if !binary.is_file() {
        bail!("{} is not a file", binary.display());
    }
    let not_one = |why: &str| {
        anyhow::anyhow!(
            "{} is not a Khora executable: {why}. Name the `khora` itself, such as \
             `target/release/khora`",
            binary.display()
        )
    };
    // Absolute, or a bare name is looked for on `PATH`.
    let program = std::path::absolute(binary).with_context(|| format!("finding {}", binary.display()))?;
    let mut child = std::process::Command::new(program)
        .arg("--version")
        // It is being asked about itself: without these it would hand the
        // question to whatever this directory pins. Both, because the first
        // alone, with a version that is not its own, looks like one left over
        // from a task.
        .env(ACTIVE, RUNNING)
        .env(FINAL, RUNNING)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|why| not_one(&format!("running it with `--version` failed ({why})")))?;

    // Read on a thread of its own, which is left behind if the pipe never
    // closes: a program's own child can hold it open after the program ends.
    // The first line is all that is asked for, and a limit is what stops a
    // program that never stops writing.
    let (line, first_line) = std::sync::mpsc::channel();
    let out = child.stdout.take();
    std::thread::spawn(move || {
        let Some(out) = out else { return };
        let mut out = std::io::BufReader::new(out.take(64 * 1024));
        let mut said = Vec::new();
        let _ = out.read_until(b'\n', &mut said);
        let _ = line.send(String::from_utf8_lossy(&said).into_owned());
        let _ = std::io::copy(&mut out, &mut std::io::sink());
    });

    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().with_context(|| format!("waiting for {}", binary.display()))? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(not_one(&format!("it was still running {} seconds after `--version`", limit.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let said = first_line.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    match said.strip_prefix("khora ") {
        Some(version) if status.success() => Ok(version.trim().to_string()),
        _ => Err(not_one("`--version` did not answer as Khora does")),
    }
}

/// Registers an executable as the toolchain for `version`.
///
/// Copies rather than symlinks. A symlink into somebody's `target/debug` breaks
/// the next time they run `cargo clean`, and it breaks by pointing at nothing
/// rather than by saying so.
///
/// It takes the file on trust; [`reported_version`] is what asks whether it
/// is a Khora at all.
pub fn link(version: &str, binary: &Path) -> Result<PathBuf> {
    if !binary.is_file() {
        bail!("{} is not a file", binary.display());
    }
    khora_manifest::Version::parse(version)
        .map_err(|why| anyhow::anyhow!("`{version}` is not a version: {why}"))?;

    let dir = toolchains_dir()?.join(version).join("bin");
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;

    let destination = dir.join(executable());
    // **Renamed into place, never copied over.** Re-registering a version
    // copied onto the executable already there, and macOS kills a process
    // whose signed executable was rewritten in place -- so the next run of
    // that toolchain could die at start with `SIGKILL` and nothing written. A
    // temporary beside it, renamed over it, leaves a new file at the path.
    let temporary = dir.join(format!(".{}.khora-link-{}", executable(), std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    let placed = std::fs::copy(binary, &temporary)
        .with_context(|| format!("copying {} to {}", binary.display(), temporary.display()))
        .and_then(|_| {
            std::fs::rename(&temporary, &destination)
                .with_context(|| format!("moving {} to {}", temporary.display(), destination.display()))
        });
    if placed.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    placed?;
    Ok(destination)
}

/// Forgets a registered toolchain.
///
/// **One name in the toolchains' directory, and nothing that leads out of
/// it.** Joined as it came, an absolute path deleted that directory, `..`
/// deleted all of `KHORA_HOME`, and an empty name deleted every toolchain. A
/// name that is not a version is still allowed, since a directory put there by
/// hand is listed under its name.
pub fn unlink(version: &str) -> Result<()> {
    use std::path::Component;
    let mut parts = Path::new(version).components();
    let one = matches!((parts.next(), parts.next()), (Some(Component::Normal(name)), None) if name == version);
    if !one {
        bail!("`{version}` is not a version. `khora toolchain list` names the ones that are installed");
    }
    let dir = toolchains_dir()?.join(version);
    if !dir.is_dir() {
        bail!("no toolchain {version} is registered");
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn have(versions: &[&str]) -> Vec<Toolchain> {
        versions
            .iter()
            .map(|v| Toolchain { version: (*v).to_string(), binary: PathBuf::from(v) })
            .collect()
    }

    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let at = dir.join(name);
        std::fs::write(&at, format!("#!/bin/sh\n{body}\n")).expect("writing");
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).expect("executable");
        at
    }

    /// `khora toolchain link` runs the file it is given, which may be a server
    /// or wait for somebody to type. Each of these hung the command, except
    /// `floods`, whose output was all kept in memory.
    #[cfg(unix)]
    #[test]
    fn asking_a_file_for_its_version_ends_whatever_the_file_does() {
        let dir = tempfile::tempdir().expect("a directory");
        for (name, body, why) in [
            ("reads", "read line; echo \"$line\"", "did not answer"),
            ("serves", "exec sleep 60", "still running 1 seconds"),
            ("floods", "exec yes", "did not answer"),
            ("one_line_for_ever", "exec tr '\\0' x < /dev/zero", "did not answer"),
        ] {
            let started = Instant::now();
            let file = script(dir.path(), name, body);
            let said = reported_within(&file, Duration::from_secs(1)).expect_err(name).to_string();
            assert!(said.contains("is not a Khora executable") && said.contains(why), "{name}: {said}");
            assert!(started.elapsed() < Duration::from_secs(20), "{name} took {:?}", started.elapsed());
        }
    }

    /// The answer counts, and not whether everything the file started is done.
    #[cfg(unix)]
    #[test]
    fn a_khora_that_leaves_a_child_holding_its_output_still_answers() {
        let dir = tempfile::tempdir().expect("a directory");
        let file = script(dir.path(), "khora", "sleep 30 &\necho 'khora 0.5.0-dev'");
        let started = Instant::now();
        assert_eq!(reported_within(&file, Duration::from_secs(10)).expect("a version"), "0.5.0-dev");
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn no_pin_proceeds() {
        assert_eq!(decide(None, "0.1.0", &have(&["0.2.0"])), Decision::Proceed);
    }

    #[test]
    fn a_pin_naming_the_running_version_proceeds() {
        assert_eq!(decide(Some("0.1.0"), "0.1.0", &[]), Decision::Proceed);
    }

    #[test]
    fn a_pin_naming_another_installed_version_hands_over() {
        let installed = have(&["0.1.0", "0.2.0"]);
        match decide(Some("0.2.0"), "0.1.0", &installed) {
            Decision::Handover(t) => assert_eq!(t.version, "0.2.0"),
            other => panic!("expected a handover, got {other:?}"),
        }
    }

    /// The whole point of the feature: never silently use a different compiler.
    #[test]
    fn a_pin_naming_nothing_installed_is_refused() {
        let decision = decide(Some("9.9.9"), "0.1.0", &have(&["0.1.0"]));
        match decision {
            Decision::Missing { wanted, available } => {
                assert_eq!(wanted, "9.9.9");
                assert_eq!(available, ["0.1.0"]);
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn the_missing_message_names_the_fix() {
        let text = missing_message("0.3.0", &["0.1.0".to_string()]);
        assert!(text.contains("0.3.0"), "{text}");
        assert!(text.contains("0.1.0"), "it should say what is there: {text}");
        assert!(text.contains("khora toolchain link 0.3.0"), "{text}");
    }

    #[test]
    fn the_missing_message_copes_with_nothing_installed() {
        let text = missing_message("0.3.0", &[]);
        assert!(text.contains("No other toolchains are installed"), "{text}");
    }

    /// Both ways of getting one, because somebody who has neither installed it
    /// nor built it needs to be told which of the two they want.
    #[test]
    fn the_missing_message_offers_the_download_first() {
        let text = missing_message("0.3.0", &[]);
        let install = text.find("toolchain install 0.3.0").expect("the download: {text}");
        let link = text.find("toolchain link 0.3.0").expect("the local one: {text}");
        assert!(install < link, "the download should come first:\n{text}");
    }
}
