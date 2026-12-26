//! Fetching a published toolchain, so that `curl | sh` is only a bootstrap.
//!
//! The installer's job ends once one `khora` exists. Everything after that — a
//! newer version, a candidate to test, a second version alongside the first,
//! going back when the new one breaks something — is this module, reached
//! through `khora toolchain install`, `khora toolchain default` and
//! `khora update`.
//!
//! That is deliberate. Rust splits it: `rustup` manages versions, `cargo`
//! drives builds, and a newcomer has to learn there are two programs before
//! they can use one. There is nothing here `khora` cannot do about itself.
//!
//! # Where a release comes from
//!
//! GitHub, by tag, following the same rules as `install.sh` so the two cannot
//! disagree about which version is "latest":
//!
//! - A stable release is the highest-numbered *toolchain* release that is not
//!   a pre-release -- highest by version, because GitHub lists releases in the
//!   order they were created and a backport is created after what it is
//!   behind.
//! - A candidate is published as a *pre-release*, so `--pre` — "include
//!   candidates", never "only candidates" — takes the highest of any kind.
//! - `--version` takes one verbatim, latest or not, which is how somebody goes
//!   back.
//!
//! **"Toolchain" is doing work in those sentences.** This repository releases
//! more than one thing: `vscode-v0.3.0` is the VS Code extension, on tags and a
//! schedule of its own. It is not a pre-release — there is nothing provisional
//! about it — so `/releases/latest`, which means "newest thing here that is not
//! a draft or a candidate", returns it. That endpoint is not asked any more.
//! Everything reads `/releases` and keeps the tags that name a toolchain.
//!
//! # What is shelled out to, and why
//!
//! `curl` or `wget` for the download, `tar` for the unpacking. The alternative
//! is four dependencies — an HTTP client, a TLS stack, gzip and zip — inside a
//! compiler that needs none of them otherwise, to do a job the operating system
//! already ships a program for. `khora-pkg` reached the same conclusion about
//! `git`. A machine missing all of them is told which one rather than getting a
//! link error.
//!
//! The checksum is *not* shelled out to. `sha2` is already here for the package
//! store, and "is this the file the release says it is" is the one question
//! worth answering in a way that cannot be told to skip itself.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

/// Where releases are published.
///
/// `KHORA_RELEASE_REPO` overrides it, which is what somebody running their own
/// builds inside an organization would set.
pub fn repository() -> String {
    std::env::var("KHORA_RELEASE_REPO").unwrap_or_else(|_| "codyspate/khoralang".to_string())
}

/// The target triple this build was compiled for.
///
/// From `build.rs`, because `std::env::consts` cannot tell
/// `x86_64-pc-windows-msvc` from `x86_64-pc-windows-gnu` and those are
/// different downloads.
pub const TARGET: &str = env!("KHORA_TARGET");

/// What the release archive for `target` is called.
///
/// Windows gets a `.zip` and everything else a `.tar.gz`, matching
/// `scripts/package.sh`. One `tar` unpacks both: the one Windows has shipped
/// since 1803 is bsdtar, which reads zip.
pub fn archive_name(version: &str, target: &str) -> String {
    let extension = if target.contains("windows") { "zip" } else { "tar.gz" };
    format!("khora-{version}-{target}.{extension}")
}

/// The oldest glibc the published glibc builds start on: `MIN_GLIBC` in
/// `install.sh`, which says where the number comes from. A test holds the two
/// together.
const MIN_GLIBC: (u32, u32) = (2, 39);

/// The first release with a musl build.
const FIRST_MUSL: &str = "0.5.0-rc.1";

/// Which of a release's builds this machine gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    /// Its target triple, which its archive is named for.
    pub target: String,
    /// One line for the reader, when it is not the kind of build that is
    /// asking.
    pub why: Option<String>,
}

/// The build of `version` to fetch on this machine.
///
/// **Not always [`TARGET`], which is only what this `khora` was compiled
/// for.** On a Linux with an old glibc the installer takes the static musl
/// build; a `khora` compiled there from source is a glibc one, and it fetched
/// a glibc toolchain that died on `GLIBC_2.39 not found` at the first command
/// in a project pinned to it.
///
/// `KHORA_INSTALL_TARGET` names a build outright, as it does for the installer.
/// A musl `khora` keeps fetching musl builds on a new glibc too: that is either
/// a build somebody named, or a system upgraded since, and it runs on both.
///
/// An error when the release has nothing that starts here, so that it is said
/// before a download and not by the dynamic loader after one.
pub fn build_for(version: &str) -> Result<Build> {
    if !TARGET.contains("-linux-") {
        return Ok(Build { target: TARGET.to_string(), why: None });
    }
    choose(TARGET, std::env::var("KHORA_INSTALL_TARGET").ok().as_deref(), version, host_glibc())
}

/// [`build_for`], with the machine taken out so that it can be tested for
/// machines this is not.
fn choose(running: &str, named: Option<&str>, version: &str, glibc: Option<(u32, u32)>) -> Result<Build> {
    const LINUX: &[&str] = &[
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "x86_64-unknown-linux-musl",
        "aarch64-unknown-linux-musl",
    ];
    let plain = |target: &str| Ok(Build { target: target.to_string(), why: None });
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        if !LINUX.contains(&named) {
            bail!("KHORA_INSTALL_TARGET={named} is not a Linux build a release has; those are {}", LINUX.join(", "));
        }
        // Named or not, it would not start, and the installer refuses it too.
        if let Some((a, b)) = glibc.filter(|have| named.ends_with("-gnu") && *have < MIN_GLIBC) {
            bail!(
                "KHORA_INSTALL_TARGET names the glibc build, which needs glibc {}.{} or newer, and this \
                 machine has {a}.{b}.",
                MIN_GLIBC.0,
                MIN_GLIBC.1
            );
        }
        return plain(named);
    }
    let arch = running.split('-').next().unwrap_or(running);
    let (gnu, musl) = (format!("{arch}-unknown-linux-gnu"), format!("{arch}-unknown-linux-musl"));
    let has_musl = is_newer(FIRST_MUSL, version) != Some(true);
    let (major, minor) = MIN_GLIBC;
    match glibc {
        Some((a, b)) if (a, b) < MIN_GLIBC => {
            if !has_musl {
                bail!(
                    "Khora {version} needs glibc {major}.{minor} or newer, and this machine has {a}.{b}. \
                     The static build, which needs no C library, is published from {FIRST_MUSL} on."
                );
            }
            let why = (running != musl).then(|| {
                format!(
                    "This machine's glibc is {a}.{b} and the glibc build needs {major}.{minor}, so this is \
                     the static musl build."
                )
            });
            Ok(Build { target: musl, why })
        }
        Some(_) if running == musl && !has_musl => Ok(Build {
            target: gnu,
            why: Some(format!("Khora {version} has no musl build, so this is the glibc one.")),
        }),
        _ => plain(running),
    }
}

/// This machine's glibc, from the last field of the first line of
/// `ldd --version`, which is where `install.sh` reads it. `None` where that is
/// not a version: musl, or no `ldd`.
fn host_glibc() -> Option<(u32, u32)> {
    let out = Command::new("ldd").arg("--version").output().ok()?;
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    let (major, minor) = said.lines().next()?.split_whitespace().last()?.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Which version to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// The newest stable release.
    Latest,
    /// The newest release of any kind, candidates included.
    Newest,
    /// This one, whatever it is.
    Exactly(String),
}

/// Turns [`Wanted`] into a version number, asking GitHub when it has to.
pub fn resolve(wanted: &Wanted) -> Result<String> {
    let repo = repository();
    let describe = match wanted {
        Wanted::Exactly(version) => return Ok(version.trim_start_matches('v').to_string()),
        Wanted::Latest => "stable",
        Wanted::Newest => "newest",
    };

    // One endpoint for both questions. `/releases/latest` would answer the
    // stable one in a single request, and would answer it with the editor
    // extension -- see the module header. Choosing here costs a longer body and
    // makes both answers come from the same rule. `per_page=100`, GitHub's
    // maximum: the default page is 30, and 30 releases created after the
    // highest one -- candidates, backports, editor extension releases -- would
    // push it off the only page read.
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=100");
    let body =
        fetch_body(&url).with_context(|| format!("asking GitHub for the {describe} release"))?;
    if let Some(tag) = newest_toolchain(&body, matches!(wanted, Wanted::Latest)) {
        return Ok(tag.trim_start_matches('v').to_string());
    }

    // **An empty answer is an answer, not a failure**, which is why this
    // request does not ask curl to treat a 404 as an error. A repository whose
    // releases are all candidates has no stable toolchain to return, and
    // telling somebody their download failed would send them looking at their
    // network for something working exactly as designed.
    match complaint(&body) {
        Some(said) if said.eq_ignore_ascii_case("Not Found") || said.is_empty() => {}
        Some(said) => bail!("GitHub said: {said}"),
        None => {}
    }
    match wanted {
        Wanted::Latest => bail!(
            "no stable release yet. There may be a candidate: try `--pre`,\n\
             or see https://github.com/{repo}/releases"
        ),
        _ => bail!("nothing has been released yet.\nSee https://github.com/{repo}/releases"),
    }
}

/// The `"message"` GitHub puts in a response that is not what was asked for.
///
/// "Not Found" is ordinary and handled above; a rate limit is not, and reads as
/// "nothing has been released" unless it is repeated.
fn complaint(body: &str) -> Option<String> {
    let at = body.find("\"message\"")?;
    let rest = &body[at + "\"message\"".len()..];
    let open = rest.find('"')?;
    let value = &rest[open + 1..];
    let close = value.find('"')?;
    Some(value[..close].to_string())
}

/// Whether a tag names a toolchain release rather than something else the
/// repository publishes.
///
/// A toolchain tag is `v` and then a digit. `vscode-v0.3.0` also begins with
/// `v`, which is exactly the trap: `trim_start_matches('v')` turns it into
/// `scode-v0.3.0` and the installer goes looking for
/// `khora-scode-v0.3.0-<triple>.tar.gz`. The digit is what tells them apart.
fn names_a_toolchain(tag: &str) -> bool {
    tag.strip_prefix('v').is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// The value of a string field, read from the start of `chunk`.
///
/// One field out of a document nothing else here reads, so no JSON parser: a
/// tag cannot contain a quote, and this is the same read `install.sh` does with
/// `sed`, for the same reason.
fn string_field(chunk: &str, key: &str) -> Option<String> {
    let at = chunk.find(key)?;
    let rest = chunk[at + key.len()..].trim_start().strip_prefix(':')?;
    let open = rest.find('"')?;
    let value = &rest[open + 1..];
    let close = value.find('"')?;
    Some(value[..close].to_string())
}

/// The value of a boolean field in `chunk`.
///
/// Written out rather than matched against `"prerelease":true`, because GitHub
/// sends `"prerelease": true` with a space and a literal would silently read
/// every candidate as stable.
fn bool_field(chunk: &str, key: &str) -> Option<bool> {
    let at = chunk.find(key)?;
    let rest = chunk[at + key.len()..].trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// The highest toolchain tag in a `/releases` body, skipping candidates when
/// `stable_only`.
///
/// **Highest by [`khora_manifest::Version`], not first listed.** `/releases`
/// is in the order releases were created, so a 0.4.1 backport published after
/// 0.5.0 comes first, and taking the first match gave it to every stable
/// install and to a 0.4.0 user's update. The cost is reading the whole page
/// rather than stopping at the first match. A tag that is not a version cannot
/// be ordered and is passed over; [`install`] would refuse it anyway. Two tags
/// of equal precedence (`+build` differs) keep the one listed first.
///
/// The body is cut into one chunk per release at each `"tag_name"`. A release's
/// `"prerelease"` follows its own `"tag_name"` and precedes the next one, so a
/// chunk holds exactly one release's flag — the fields GitHub puts before
/// `tag_name` (`url`, `id`, `author`, `node_id`) contain no `prerelease`.
///
/// A release with no `"prerelease"` at all is treated as stable, which is the
/// reading that fails towards offering somebody a real release rather than
/// hiding one.
fn newest_toolchain(body: &str, stable_only: bool) -> Option<String> {
    const KEY: &str = "\"tag_name\"";
    let mut cuts: Vec<usize> = body.match_indices(KEY).map(|(at, _)| at).collect();
    cuts.push(body.len());

    let mut best: Option<(khora_manifest::Version, String)> = None;
    for pair in cuts.windows(2) {
        let chunk = &body[pair[0]..pair[1]];
        let Some(tag) = string_field(chunk, KEY) else { continue };
        if !names_a_toolchain(&tag) {
            continue;
        }
        if stable_only && bool_field(chunk, "\"prerelease\"").unwrap_or(false) {
            continue;
        }
        let Ok(version) = khora_manifest::Version::parse(&tag[1..]) else { continue };
        if best.as_ref().is_none_or(|(highest, _)| version > *highest) {
            best = Some((version, tag));
        }
    }
    best.map(|(_, tag)| tag)
}

/// Whether release `a` comes after release `b`, by version number.
///
/// `MAJOR.MINOR.PATCH`, then a candidate before its release: `0.5.0-rc.2`
/// after `0.5.0-rc.1`, `0.5.0` after both. The ordering is semver's, from
/// [`khora_manifest::Version`] -- the same one `[toolchain] version = "latest"`
/// picks by -- so build metadata (`+local`) is read and ignored, and candidate
/// parts compare numerically where both are numbers. One leading `v` is
/// allowed, as a tag spells it. `None` when either is not a version this can
/// read, so the caller decides what an unreadable one means rather than this
/// guessing.
pub fn is_newer(a: &str, b: &str) -> Option<bool> {
    let parse = |v: &str| khora_manifest::Version::parse(v.strip_prefix('v').unwrap_or(v)).ok();
    Some(parse(a)? > parse(b)?)
}

/// Downloads, verifies and unpacks a release into `<home>/toolchains/<version>`.
///
/// `target` is the build to fetch, from [`build_for`].
///
/// Returns the executable. Reinstalling a version replaces it rather than
/// merging into it: a file left over from an older build is one the new
/// compiler was never tested against.
pub fn install(version: &str, target: &str) -> Result<PathBuf> {
    khora_manifest::Version::parse(version)
        .map_err(|why| anyhow::anyhow!("`{version}` is not a version: {why}"))?;

    let repo = repository();
    let archive = archive_name(version, target);
    let base = format!("https://github.com/{repo}/releases/download/v{version}");

    let work = tempdir()?;
    let bundle = work.join(&archive);

    // `map_err` rather than `with_context`: this replaces the downloader's
    // complaint instead of hanging a sentence off the end of it, because
    // "no build for this platform in that release" is the whole story and
    // "`curl` could not fetch it" adds nothing to it.
    fetch(&format!("{base}/{archive}"), &bundle).map_err(|_| {
        if never_released(&repo, version) {
            return anyhow::anyhow!(
                "there is no release v{version}. `khora toolchain install` gets the newest; \
                 https://github.com/{repo}/releases lists them all"
            );
        }
        anyhow::anyhow!(
            "no build for {target} in v{version} yet.\n\n\
             If that release was just created, its artifacts are still building — \
             try again in a few minutes.\n\
             Otherwise this platform was not published for it.\n\n\
             See https://github.com/{repo}/releases/tag/v{version} for what is there."
        )
    })?;

    let sums = work.join(format!("{archive}.sha256"));
    fetch(&format!("{base}/{archive}.sha256"), &sums)
        .map_err(|_| anyhow::anyhow!("v{version} publishes no checksum for {archive}"))?;
    verify(&bundle, &sums)?;

    unpack(&bundle, &work)?;
    place(&work, version, target)
}

/// Whether GitHub says outright that `version` is not a release.
///
/// Asked only after a download has failed, to tell a version that does not
/// exist from one whose builds are not up yet: "try again in a few minutes"
/// is advice that never comes true for a typo. Anything but a plain "Not
/// Found" -- no network, a rate limit, a release with nothing in it -- is
/// `false`, which leaves the message that covers both.
fn never_released(repo: &str, version: &str) -> bool {
    fetch_body(&format!("https://api.github.com/repos/{repo}/releases/tags/v{version}"))
        .ok()
        .and_then(|body| complaint(&body))
        .is_some_and(|said| said.eq_ignore_ascii_case("Not Found"))
}

/// Moves an unpacked release into `<home>/toolchains/<version>` and checks it.
///
/// Separate from [`install`] because it is the half that can be tested: the
/// download needs a release on GitHub, and this needs a directory.
fn place(work: &Path, version: &str, target: &str) -> Result<PathBuf> {
    // `package.sh` puts everything under one directory named for the release.
    // Flattened away here, because `installed` and `link` both expect
    // `toolchains/0.2.0/bin/khora` rather than
    // `toolchains/0.2.0/khora-0.2.0-<triple>/bin/khora`.
    let unpacked = work.join(format!("khora-{version}-{target}"));
    if !unpacked.is_dir() {
        bail!(
            "the archive does not contain khora-{version}-{target}/ as it should.\n\
             It may not be a Khora release."
        );
    }

    let destination = super::toolchains_dir()?.join(version);
    if destination.exists() {
        std::fs::remove_dir_all(&destination)
            .with_context(|| format!("replacing {}", destination.display()))?;
    }
    std::fs::create_dir_all(destination.parent().unwrap_or(Path::new(".")))
        .with_context(|| format!("creating {}", destination.display()))?;
    // A rename across filesystems fails with `EXDEV`, and on Linux `/tmp` is
    // often its own.
    if std::fs::rename(&unpacked, &destination).is_err() {
        copy_tree(&unpacked, &destination)?;
    }
    let _ = std::fs::remove_dir_all(work);

    let binary = destination.join("bin").join(super::executable());
    if !binary.is_file() {
        bail!("unpacked v{version}, but there is no {}", binary.display());
    }
    make_executable(&binary)?;
    Ok(binary)
}

/// The version an unpinned directory gets.
///
/// `<home>/default`, one line. A file rather than a symlink because Windows
/// wants a privilege for those, and rather than a copy of the binary because
/// this is eighty megabytes.
pub fn default_version() -> Option<String> {
    let text = std::fs::read_to_string(super::home().ok()?.join("default")).ok()?;
    let named = text.trim();
    if named.is_empty() {
        None
    } else {
        Some(named.to_string())
    }
}

/// The version that will actually run in an unpinned directory.
///
/// **Not [`crate::RUNNING`], and the difference is a bug that shipped.**
/// `khora update` is deliberately never handed over to another toolchain --
/// it is how a broken default gets replaced, so dispatching it *through* the
/// default would make an unusable default unfixable. The consequence is that
/// it always executes `<home>/bin/khora`, the bootstrap binary the installer
/// unpacked, whose compiled-in version is whatever was current the day it was
/// written and never changes again.
///
/// So `update` compared the newest release against its own build version. A
/// machine bootstrapped at `0.1.0-rc.3` reported `0.1.0-rc.3 -> 0.1.0` on
/// every run for ever: eighty megabytes downloaded, a default set that was
/// already set, and a report of success. Nothing was broken except the
/// question -- `khora --version` said `0.1.0` throughout, because that path
/// does hand over.
///
/// The default is what an unpinned directory gets, so the default is what
/// "what you have" means. `RUNNING` is the fallback for a binary somebody
/// built, where there is no home to consult.
pub fn in_use() -> String {
    chosen(default_version())
}

/// [`in_use`]'s decision, with the reading of the disk taken out.
///
/// Separate so it can be tested without a `KHORA_HOME`. The first version of
/// these tests set that variable, and `set_var` is process-wide while cargo
/// runs a binary's tests on several threads -- so three tests that each wanted
/// their own home raced over one, and the suite passed or failed depending on
/// which won. The part that was wrong is this line; it needs no environment to
/// state.
fn chosen(default: Option<String>) -> String {
    default.unwrap_or_else(|| crate::RUNNING.to_string())
}

/// Makes `version` what an unpinned directory gets.
pub fn set_default(version: &str) -> Result<()> {
    let have = super::installed()?;
    if version != super::RUNNING && !have.iter().any(|t| t.version == version) {
        let names: Vec<String> = have.into_iter().map(|t| t.version).collect();
        let installed = if names.is_empty() {
            String::new()
        } else {
            format!("\n\nInstalled: {}", names.join(", "))
        };
        bail!(
            "no toolchain {version} is installed.{installed}\n\n\
             Install it:\n\n    khora toolchain install {version}\n"
        );
    }
    let home = super::home()?;
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    khora_manifest::saving::save(&home.join("default"), format!("{version}\n"))
        .with_context(|| format!("writing {}", home.join("default").display()))
}

/// Forgets the default, so an unpinned directory gets whatever is on PATH.
pub fn clear_default() -> Result<()> {
    let path = super::home()?.join("default");
    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}

// --- the parts that are somebody else's program ------------------------------

/// Downloads `url` to `into`, refusing anything that is not the file.
///
/// `-f` matters: without it a 404 is saved as an HTML page named
/// `khora-0.2.0-<triple>.tar.gz`, and the failure surfaces two steps later as
/// a checksum mismatch that reads like a corrupted download.
fn fetch(url: &str, into: &Path) -> Result<()> {
    download(url, into, true)
}

/// Downloads `url` and returns it, keeping the body of an error response.
///
/// For the two API calls, where a 404 body says which of several things went
/// wrong and is worth more than the status alone.
fn fetch_body(url: &str) -> Result<String> {
    let work = tempdir()?;
    let file = work.join("response.json");
    let outcome = download(url, &file, false);
    let body = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&work);
    // Only when nothing came back at all: with `keep_errors` the downloader
    // reports success on a 404, so a failure here is the network or a missing
    // program rather than an answer.
    outcome?;
    Ok(body)
}

fn download(url: &str, into: &Path, strict: bool) -> Result<()> {
    if have("curl") {
        let flags = if strict { "-fsSL" } else { "-sSL" };
        return run(Command::new("curl").args([flags, url, "-o"]).arg(into), "curl");
    }
    if have("wget") {
        let mut command = Command::new("wget");
        if !strict {
            command.arg("--content-on-error");
        }
        return run(command.arg("-qO").arg(into).arg(url), "wget");
    }
    if cfg!(windows) {
        // `Invoke-WebRequest` throws on a 404 rather than returning it, so the
        // body has to be read off the exception to keep it.
        let script = if strict {
            format!(
                "$ProgressPreference='SilentlyContinue'; \
                 Invoke-WebRequest -Uri '{url}' -OutFile '{}'",
                into.display()
            )
        } else {
            format!(
                "$ProgressPreference='SilentlyContinue'; \
                 try {{ Invoke-WebRequest -Uri '{url}' -OutFile '{}' }} \
                 catch {{ $_.ErrorDetails.Message | Out-File -Encoding utf8 '{}' }}",
                into.display(),
                into.display()
            )
        };
        return run(Command::new("powershell").args(["-NoProfile", "-Command", &script]), "powershell");
    }
    bail!("this needs `curl` or `wget` to download a release, and cannot find either")
}

/// Checks a download against the `<name>.sha256` published beside it.
///
/// **Not optional, and not shelled out to.** `install.sh` skips verification on
/// a machine with no `sha256sum`, because a shell script's only alternative is
/// to refuse to install at all. Here there is no such excuse.
fn verify(bundle: &Path, sums: &Path) -> Result<()> {
    use sha2::{Digest, Sha256};

    let text = std::fs::read_to_string(sums).context("reading the checksum")?;
    let expected = text.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();

    let bytes = std::fs::read(bundle).with_context(|| format!("reading {}", bundle.display()))?;
    let actual = format!("{:x}", Sha256::digest(&bytes));

    if expected != actual {
        bail!(
            "checksum mismatch:\n  expected {expected}\n  got      {actual}\n\
             The download is not what the release says it is. Do not use it."
        );
    }
    Ok(())
}

/// Unpacks a `.tar.gz` or a `.zip` into `into`.
fn unpack(bundle: &Path, into: &Path) -> Result<()> {
    if have("tar") {
        // **`--no-same-owner`, for the reason `install.sh` carries at its own
        // `tar` call.** The archives are built by CI and store that machine's
        // uid, and GNU tar tries to restore it when it believes it is root --
        // failing on every entry, because that uid is nobody here. An ordinary
        // user never saw it; `khora update` under `sudo`, or in a container
        // build, did.
        return run(
            Command::new("tar")
                .arg("--no-same-owner")
                .arg("-xf")
                .arg(bundle)
                .arg("-C")
                .arg(into),
            "tar",
        );
    }
    if cfg!(windows) {
        return run(
            Command::new("powershell").args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                    bundle.display(),
                    into.display()
                ),
            ]),
            "powershell",
        );
    }
    bail!("this needs `tar` to unpack a release, and cannot find it")
}

/// Whether `program` is there. `--version` rather than a `which`, because what
/// matters is whether it runs.
fn have(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

/// Runs `command`, quietly, and turns a non-zero status into an error.
///
/// **Its output goes nowhere.** `curl: (22) The requested URL returned error:
/// 404` printed above a message that already explains what was not found is
/// noise that makes the real explanation look like a footnote.
fn run(command: &mut Command, name: &str) -> Result<()> {
    let status = command
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .with_context(|| format!("running `{name}`"))?;
    if !status.success() {
        bail!("`{name}` could not fetch it");
    }
    Ok(())
}

/// A directory of our own under the system temporary directory.
///
/// Not `tempfile`: that is a dev-dependency here, and this is the only place in
/// the crate that would pull it into the shipped binary.
fn tempdir() -> Result<PathBuf> {
    let base = std::env::temp_dir().join(format!(
        "khora-install-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&base).with_context(|| format!("creating {}", base.display()))?;
    Ok(base)
}

/// A recursive copy, for the rename that crossed a filesystem.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in std::fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .with_context(|| format!("copying to {}", target.display()))?;
        }
    }
    Ok(())
}

/// Restores the executable bit, which neither a zip nor a copy preserves.
#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o755);
    std::fs::set_permissions(path, permissions)
        .with_context(|| format!("making {} executable", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **An update never goes backwards**: the order `toolchain update` checks
    /// before replacing what you have. `0.5.0` over `0.4.0` was the case that
    /// went wrong -- a build newer than every published release.
    #[test]
    fn versions_order_by_number_then_candidate_before_release() {
        assert_eq!(is_newer("0.5.0", "0.4.0"), Some(true));
        assert_eq!(is_newer("0.4.0", "0.5.0"), Some(false));
        assert_eq!(is_newer("0.10.0", "0.9.0"), Some(true), "by number, not as text");
        assert_eq!(is_newer("0.5.0", "0.5.0-rc.1"), Some(true), "a release follows its candidates");
        assert_eq!(is_newer("0.5.0-rc.1", "0.5.0"), Some(false));
        assert_eq!(is_newer("0.5.0-rc.10", "0.5.0-rc.2"), Some(true), "candidates by number");
        assert_eq!(is_newer("0.5.0-rc.1", "0.4.0"), Some(true));
        assert_eq!(is_newer("v0.5.0", "0.5.0"), Some(false), "the same, spelled with a v");
        assert_eq!(is_newer("0.5.0-rc.1", "0.5.0-beta.2"), Some(true), "candidates by name");
        assert_eq!(is_newer("0.5.0-rc.1", "0.5.0-rc"), Some(true), "more parts follow fewer");
        assert_eq!(is_newer("0.5.0-rc.1", "0.5.0-1"), Some(true), "a name follows a number");
        assert_eq!(is_newer("0.5.0+local", "0.4.0"), Some(true), "build metadata is read");
        assert_eq!(is_newer("0.5.0-rc.1+local", "0.5.0-rc.1"), Some(false), "and ignored");
        assert_eq!(is_newer("0.5", "0.4.0"), None, "not a version this reads");
        assert_eq!(is_newer("dev", "0.4.0"), None);
    }

    /// **Which build each machine gets.** What this prevents: a pin fetching a
    /// glibc toolchain that cannot start, on the machine whose installer chose
    /// the musl one.
    #[test]
    fn an_old_glibc_gets_the_musl_build_of_every_release_that_has_one() {
        for arch in ["x86_64", "aarch64"] {
            let (gnu, musl) = (&format!("{arch}-unknown-linux-gnu"), &format!("{arch}-unknown-linux-musl"));
            let target = |running: &str, named, version, glibc| choose(running, named, version, glibc).map(|b| b.target);
            for version in ["0.5.0-rc.1", "0.5.0-rc.4", "0.5.0", "1.0.0"] {
                assert_eq!(&target(gnu, None, version, Some((2, 36))).unwrap(), musl);
                assert_eq!(&target(gnu, None, version, Some((2, 9))).unwrap(), musl, "by number, not as text");
                assert_eq!(&target(gnu, None, version, Some((2, 39))).unwrap(), gnu);
                assert_eq!(&target(gnu, None, version, None).unwrap(), gnu, "it is running, so it can");
                for glibc in [Some((2, 36)), Some((2, 41)), None] {
                    assert_eq!(&target(musl, None, version, glibc).unwrap(), musl);
                }
                assert_eq!(&target(musl, Some(gnu), version, Some((2, 41))).unwrap(), gnu, "a named build wins");
                assert!(target(musl, Some(gnu), version, Some((2, 36))).is_err(), "but not one that cannot start");
                assert_eq!(&target(gnu, Some(musl), version, Some((2, 41))).unwrap(), musl, "a named build wins");
            }
            // 0.4.0 has a glibc build only.
            for running in [gnu, musl] {
                let why = target(running, None, "0.4.0", Some((2, 36))).expect_err("nothing runs here").to_string();
                assert!(why.contains("2.36") && why.contains("2.39") && why.contains("0.5.0-rc.1"), "{why}");
                assert_eq!(&target(running, None, "0.4.0", Some((2, 41))).unwrap(), gnu);
            }
            assert!(target(gnu, Some("x86_64-unknown-linux-uclibc"), "0.5.0", None).is_err());
            let said = choose(gnu, None, "0.5.0", Some((2, 36))).unwrap().why.expect("a line saying so");
            assert!(said.contains("2.36") && !said.contains('\n'), "{said}");
            assert_eq!(choose(musl, None, "0.5.0", Some((2, 36))).unwrap().why, None, "no news to a musl khora");
        }
    }

    /// The number is written in two languages and moves when the runner that
    /// builds the release does. A release built for a newer glibc with only
    /// `install.sh` changed would have a pin fetch what the installer refuses.
    #[test]
    fn the_glibc_floor_is_the_installers() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh");
        let script = std::fs::read_to_string(script).expect("install.sh");
        let (major, minor) = MIN_GLIBC;
        assert!(script.contains(&format!("\nMIN_GLIBC=\"{major}.{minor}\"\n")), "install.sh has another MIN_GLIBC");
    }

    /// `KHORA_HOME` is process-wide, so the tests that set it take turns.
    ///
    /// Under `cargo nextest` each test has a process of its own and this is
    /// free; under `cargo test` they are threads and it is what keeps one from
    /// reading the directory another just replaced.
    static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_archive_is_named_the_way_package_sh_names_it() {
        let name = archive_name("0.2.0", TARGET);
        assert!(name.starts_with("khora-0.2.0-"), "{name}");
        assert!(name.contains(TARGET), "{name}");
        if TARGET.contains("windows") {
            assert!(name.ends_with(".zip"), "{name}");
        } else {
            assert!(name.ends_with(".tar.gz"), "{name}");
        }
    }

    /// The triple has to be a real one, or every download is a 404.
    #[test]
    fn the_target_triple_is_not_the_build_script_giving_up() {
        assert_ne!(TARGET, "unknown");
        assert!(TARGET.matches('-').count() >= 2, "{TARGET} is not a triple");
    }

    #[test]
    fn a_tag_is_read_out_of_what_github_sends() {
        let body = r#"[{"url":"https://x","id":1,"tag_name":"v0.2.0","name":"0.2.0"}]"#;
        assert_eq!(newest_toolchain(body, false).as_deref(), Some("v0.2.0"));
    }

    /// **`/releases` is in the order releases were created, not version
    /// order.** A 0.4.1 backport published after 0.5.0 is listed first, and
    /// taking the first tag handed it to every fresh install and to a 0.4.0
    /// user's `toolchain update` in place of 0.5.0. A candidate listed after
    /// its own release, and an older candidate listed before a newer one, are
    /// the same mistake in the `--pre` channel.
    #[test]
    fn the_highest_version_is_taken_whatever_order_github_lists_them_in() {
        let body = r#"[
            {"tag_name":"v0.4.1","prerelease":false},
            {"tag_name":"v0.5.0-rc.2","prerelease":true},
            {"tag_name":"vscode-v9.0.0","prerelease":false},
            {"tag_name":"v0.5.0","prerelease":false},
            {"tag_name":"v0.6.0-rc.10","prerelease":true},
            {"tag_name":"v0.6.0-rc.9","prerelease":true},
            {"tag_name":"v0.4.0","prerelease":false}
        ]"#;
        assert_eq!(newest_toolchain(body, true).as_deref(), Some("v0.5.0"), "stable");
        assert_eq!(newest_toolchain(body, false).as_deref(), Some("v0.6.0-rc.10"), "any");
    }

    /// A tag shaped like a toolchain that is not a version cannot be ordered
    /// against the others, so it is passed over rather than allowed to win by
    /// being listed first -- `install` would refuse it anyway.
    #[test]
    fn a_tag_that_is_not_a_version_is_passed_over() {
        let body = r#"[{"tag_name":"v1.0"},{"tag_name":"v0.2.0"}]"#;
        assert_eq!(newest_toolchain(body, false).as_deref(), Some("v0.2.0"));
    }

    #[test]
    fn a_response_with_no_tag_is_none() {
        assert_eq!(newest_toolchain("[]", false), None);
        assert_eq!(newest_toolchain(r#"{"message":"Not Found"}"#, false), None);
    }

    /// The regression that made this a filter rather than a `find`. The editor
    /// extension is released from this repository, on `vscode-v*` tags, and it
    /// is not a pre-release -- so it is the newest release of any kind, and the
    /// newest that GitHub itself calls "latest". An installer that took it
    /// would ask for `khora-scode-v0.3.0-<triple>.tar.gz`.
    #[test]
    fn the_editor_extension_is_not_a_toolchain() {
        let body = r#"[
            {"tag_name":"vscode-v0.3.0","prerelease":false},
            {"tag_name":"v0.1.0-rc.3","prerelease":true},
            {"tag_name":"v0.0.9","prerelease":false}
        ]"#;
        assert_eq!(newest_toolchain(body, false).as_deref(), Some("v0.1.0-rc.3"));
        assert_eq!(newest_toolchain(body, true).as_deref(), Some("v0.0.9"));
    }

    /// Every release so far being a candidate is the state this repository is
    /// actually in, and a plain install has to say so rather than offer one.
    #[test]
    fn candidates_only_means_there_is_no_stable_release() {
        let body = r#"[{"tag_name":"v0.1.0-rc.3","prerelease":true}]"#;
        assert_eq!(newest_toolchain(body, true), None);
        assert_eq!(newest_toolchain(body, false).as_deref(), Some("v0.1.0-rc.3"));
    }

    /// GitHub sends `"prerelease": true`, with a space. Matching the literal
    /// `"prerelease":true` would read every candidate as stable and hand one to
    /// somebody who asked for a stable release.
    #[test]
    fn the_flag_is_read_with_whitespace_where_github_puts_it() {
        let body = r#"[{"tag_name": "v0.1.0-rc.3", "prerelease": true}]"#;
        assert_eq!(newest_toolchain(body, true), None);
        assert_eq!(bool_field(r#""prerelease": false"#, "\"prerelease\""), Some(false));
    }

    /// A tag is matched by its shape, not by a list: `v` and then a digit.
    #[test]
    fn what_counts_as_a_toolchain_tag() {
        assert!(names_a_toolchain("v0.1.0"));
        assert!(names_a_toolchain("v10.2.3-rc.1"));
        assert!(!names_a_toolchain("vscode-v0.3.0"));
        assert!(!names_a_toolchain("nightly"));
        assert!(!names_a_toolchain("0.1.0"));
    }

    /// `--version 0.2.0` and `--version v0.2.0` are the same request: the
    /// leading `v` belongs to the tag, not to the version.
    #[test]
    fn an_exact_version_is_taken_without_asking_github() {
        assert_eq!(resolve(&Wanted::Exactly("v0.2.0".into())).unwrap(), "0.2.0");
        assert_eq!(resolve(&Wanted::Exactly("0.2.0".into())).unwrap(), "0.2.0");
    }

    #[test]
    fn a_rate_limit_is_read_off_the_body() {
        let body = r#"{"message":"API rate limit exceeded","documentation_url":"..."}"#;
        assert_eq!(complaint(body).as_deref(), Some("API rate limit exceeded"));
    }

    /// Lays out what `package.sh` produces and calls the half of `install` that
    /// does not need a release on GitHub.
    ///
    /// **What this guards is the flattening.** The archive holds
    /// `khora-<v>-<triple>/bin/khora`, and `installed` looks for
    /// `toolchains/<v>/bin/khora`. Leave the top directory in place and the
    /// download succeeds, says so, and registers nothing — which is the failure
    /// that would be hardest to explain.
    #[test]
    fn an_unpacked_release_lands_where_installed_looks_for_it() {
        let home = tempfile::tempdir().expect("a temporary directory");
        // Serialized against the other `KHORA_HOME` test, since the variable is
        // process-wide.
        let _guard = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("KHORA_HOME", home.path());

        let work = tempfile::tempdir().expect("a temporary directory");
        let inside = work.path().join(format!("khora-9.9.9-{TARGET}")).join("bin");
        std::fs::create_dir_all(&inside).expect("the archive layout");
        std::fs::write(inside.join(super::super::executable()), b"not really a compiler")
            .expect("the executable");

        let landed = place(work.path(), "9.9.9", TARGET).expect("placing it");
        assert!(landed.is_file(), "{}", landed.display());
        assert_eq!(
            crate::installed().expect("listing").iter().map(|t| t.version.as_str()).collect::<Vec<_>>(),
            ["9.9.9"]
        );

        std::env::remove_var("KHORA_HOME");
    }

    /// An archive that is not a Khora release says so, rather than reporting a
    /// successful install of nothing.
    #[test]
    fn an_archive_without_the_expected_directory_is_refused() {
        let work = tempfile::tempdir().expect("a temporary directory");
        std::fs::write(work.path().join("surprise.txt"), b"hello").expect("a file");
        let why = place(work.path(), "9.9.9", TARGET).expect_err("it should refuse");
        assert!(format!("{why}").contains("may not be a Khora release"), "{why}");
    }
}

#[cfg(test)]
mod in_use_tests {
    use super::*;

    /// **The bug, as an assertion.** `update` is never handed over, so it runs
    /// the bootstrap binary, whose version is frozen at whatever the installer
    /// unpacked. Comparing the newest release against *that* reported an
    /// upgrade on every run for ever. The default is what will actually run,
    /// and the default is the answer.
    #[test]
    fn the_default_wins_over_the_running_binary() {
        assert_eq!(chosen(Some("9.9.9".to_string())), "9.9.9");
        assert_ne!("9.9.9", crate::RUNNING, "the point is that these differ");
    }

    /// With no default -- a binary somebody built, or a home before the first
    /// install -- there is nothing to consult, and the running one is the
    /// honest answer.
    #[test]
    fn with_no_default_the_running_binary_is_the_answer() {
        assert_eq!(chosen(None), crate::RUNNING);
    }
}
