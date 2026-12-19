//! `version = ".."` dependencies from the command line: a diamond resolved
//! by Minimal Version Selection, rebuilt offline, raised by `khora update`
//! and held to what `khora.lock` approved; `khora install` choosing a
//! release; and the toolchain's update under its new name.
//!
//! The "registry" is local repositories with version tags, reached over
//! `file://`, so moving a directory away is the network going down.

use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("reading")
}

fn git(args: &[&str], cwd: &Path) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn url_of(at: &Path) -> String {
    format!("file:///{}", at.display().to_string().replace('\\', "/"))
}

/// The manifest's `[toolchain]` pin, naming the binary under test.
fn pinned(manifest: &str) -> String {
    format!("{manifest}\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING)
}

/// Runs `khora <args>` in `dir`, answering whether it succeeded and what it said.
fn khora_in(dir: &Path, home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(dir)
        .env("KHORA_HOME", home)
        .env_remove("KHORA_LOCKED")
        .env_remove("KHORA_OFFLINE")
        .output()
        .expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// A plain library at `version`.
fn plain(name: &str, version: &str) -> String {
    format!("module {name}::lib;\n\npub fn release() -> String {{ \"{version}\" }}\n")
}

/// The same, grown a function that asks its caller for `FsWrite`.
fn writes(name: &str, version: &str) -> String {
    format!(
        "module {name}::lib;\n\nimport std::fs::{{FsWrite, IoError}};\n\n\
         pub fn release() -> String {{ \"{version}\" }}\n\n\
         pub fn tidy(path: String) -> () with {{ writes: FsWrite }} raises IoError {{\n  \
         writes.remove(path)!\n}}\n"
    )
}

/// Writes package `name` at `version` into the repository at `at`, commits
/// it and tags it `v<version>`.
fn release(at: &Path, name: &str, version: &str, dependencies: &str, source: &str) {
    if !at.join(".git").is_dir() {
        std::fs::create_dir_all(at).expect("a directory");
        git(&["init", "--quiet", "-b", "main"], at);
    }
    let deps = if dependencies.is_empty() { String::new() } else { format!("\n[dependencies]\n{dependencies}") };
    write(
        &at.join("khora.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\npublish = true\n{deps}"),
    );
    write(&at.join("src/lib.kh"), source);
    git(&["add", "-A"], at);
    git(&["commit", "--quiet", "-m", version], at);
    git(&["tag", &format!("v{version}")], at);
}

/// An application `app` at `at` with `dependencies`, calling nothing.
fn app(at: &Path, dependencies: &str) -> PathBuf {
    write(
        &at.join("khora.toml"),
        &pinned(&format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{dependencies}")),
    );
    write(&at.join("src/lib.kh"), "module app::lib;\n\npub fn answer() -> Int { 42 }\n");
    at.to_path_buf()
}

fn locked(app: &Path, name: &str) -> Option<khora_pkg::LockedPackage> {
    khora_pkg::Lockfile::read(&app.join("khora.lock")).expect("a lockfile").get(name).cloned()
}

fn locked_version(app: &Path, name: &str) -> Option<String> {
    locked(app, name).and_then(|p| p.version)
}

/// **The whole of it on a diamond**: app -> a, b; a wants c ^1.1, b wants
/// c ^1.3. c resolves to 1.3.0 although 1.4.0 exists; the build works again
/// with every repository gone; `khora update c` raises app's requirement to
/// the newest 1.x and names the new major it did not take; `tree` and `why`
/// show the versions; the lockfile is the same bytes on every run.
#[test]
fn a_diamond_resolves_rebuilds_offline_and_updates_within_its_line() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let registry = tmp.path().join("registry");
    let (c, a, b) = (registry.join("c"), registry.join("a"), registry.join("b"));
    for version in ["1.1.0", "1.3.0", "1.4.0"] {
        release(&c, "c", version, "", &plain("c", version));
    }
    let c_url = url_of(&c);
    release(&a, "a", "1.0.0", &format!("c = {{ git = \"{c_url}\", version = \"^1.1\" }}\n"), &plain("a", "1.0.0"));
    release(&b, "b", "1.0.0", &format!("c = {{ git = \"{c_url}\", version = \"^1.3\" }}\n"), &plain("b", "1.0.0"));
    let app = app(
        &tmp.path().join("app"),
        &format!(
            "a = {{ git = \"{}\", version = \"1\" }}\nb = {{ git = \"{}\", version = \"1\" }}\n",
            url_of(&a),
            url_of(&b)
        ),
    );

    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
    assert_eq!(locked_version(&app, "c").as_deref(), Some("1.3.0"), "the higher minimum, not the newest");
    let lock = read(&app.join("khora.lock"));
    assert!(lock.contains("version = 2\n"), "{lock}");

    // Every repository gone, and nothing cached but the store and the lock.
    std::fs::rename(&registry, tmp.path().join("registry-gone")).expect("the network goes down");
    let (ok, output) = khora_in(&app, &home, &["check", "--offline"]);
    assert!(ok, "rebuilds offline:\n{output}");
    assert_eq!(read(&app.join("khora.lock")), lock, "and the lock is the same bytes");
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "a satisfied lock needs no network even when not asked to stay offline:\n{output}");
    // With no lockfile at all, `--offline` resolves from the listings and the
    // commits an earlier resolution kept, without trying the network first.
    std::fs::remove_file(app.join("khora.lock")).expect("the lock removed");
    let (ok, output) = khora_in(&app, &home, &["--offline", "check"]);
    assert!(ok, "resolves offline with no lockfile:\n{output}");
    assert!(!output.contains("could not list"), "offline does not ask, so nothing failed:\n{output}");
    assert_eq!(read(&app.join("khora.lock")), lock, "the same answer as online");
    std::fs::rename(tmp.path().join("registry-gone"), &registry).expect("the network is back");

    // c publishes 1.5.0 and a new major.
    release(&c, "c", "1.5.0", "", &plain("c", "1.5.0"));
    release(&c, "c", "2.0.0", "", &plain("c", "2.0.0"));
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
    assert_eq!(locked_version(&app, "c").as_deref(), Some("1.3.0"), "a release elsewhere changes nothing");

    let (ok, output) = khora_in(&app, &home, &["update", "c"]);
    assert!(ok, "{output}");
    assert!(output.contains("c: added version \"1.5.0\""), "{output}");
    assert!(output.contains("c: 2.0.0 is out, on another line; `khora update` stays on 1.x"), "{output}");
    assert!(output.contains("c 1.3.0 -> 1.5.0"), "{output}");
    assert!(read(&app.join("khora.toml")).contains(&format!("c = {{ git = \"{c_url}\", version = \"1.5.0\" }}")));
    assert_eq!(locked_version(&app, "c").as_deref(), Some("1.5.0"));

    let (ok, output) = khora_in(&app, &home, &["tree"]);
    assert!(ok, "{output}");
    assert!(output.contains("c  1.5.0  git "), "{output}");
    let (ok, output) = khora_in(&app, &home, &["why", "c"]);
    assert!(ok, "{output}");
    assert!(output.starts_with("c 1.5.0 ("), "{output}");

    let first = read(&app.join("khora.lock"));
    assert!(khora_in(&app, &home, &["check"]).0);
    assert_eq!(read(&app.join("khora.lock")), first, "byte-identical across runs");
}

/// **Updating is not approving.** A new release of a dependency already in
/// `khora.lock` that reaches more is refused, by `update` and by the build
/// after it, until `khora approve`; the refusal says what to run.
#[test]
fn update_refuses_a_release_that_reaches_more_until_approved() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let c = tmp.path().join("c");
    release(&c, "c", "1.1.0", "", &plain("c", "1.1.0"));
    let app = app(&tmp.path().join("app"), &format!("c = {{ git = \"{}\", version = \"1.1\" }}\n", url_of(&c)));
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");

    release(&c, "c", "1.2.0", "", &writes("c", "1.2.0"));
    let (ok, output) = khora_in(&app, &home, &["update"]);
    assert!(!ok, "{output}");
    assert!(output.contains("c: version \"1.1\" -> \"1.2.0\" in khora.toml"), "{output}");
    assert!(output.contains("`c` reaches more than khora.lock approved"), "{output}");
    assert!(output.contains("capability FsWrite"), "{output}");
    assert!(output.contains("khora approve c"), "says what to run:\n{output}");
    assert_eq!(locked(&app, "c").and_then(|p| p.reach), Some(Vec::new()), "nothing approved");

    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "the build refuses the same way:\n{output}");
    assert!(output.contains("khora approve c"), "{output}");

    let (ok, output) = khora_in(&app, &home, &["approve", "c"]);
    assert!(ok, "{output}");
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
    assert_eq!(locked_version(&app, "c").as_deref(), Some("1.2.0"));
}

/// A branch `rev` keeps its pin through every build; `khora update` is what
/// moves it to the branch's head.
#[test]
fn update_moves_a_branch_pin_and_a_build_does_not() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let d = tmp.path().join("d");
    release(&d, "d", "0.1.0", "", &plain("d", "0.1.0"));
    let first = git(&["rev-parse", "HEAD"], &d);
    let app = app(&tmp.path().join("app"), &format!("d = {{ git = \"{}\", rev = \"main\" }}\n", url_of(&d)));
    assert!(khora_in(&app, &home, &["check"]).0);
    assert_eq!(locked(&app, "d").and_then(|p| p.revision), Some(first.clone()));

    write(&d.join("src/more.kh"), "module d::more;\n\npub fn more() -> Int { 1 }\n");
    git(&["add", "-A"], &d);
    git(&["commit", "--quiet", "-m", "more"], &d);
    let second = git(&["rev-parse", "HEAD"], &d);

    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
    assert_eq!(locked(&app, "d").and_then(|p| p.revision), Some(first.clone()), "a build keeps the pin");

    let (ok, output) = khora_in(&app, &home, &["update", "d"]);
    assert!(ok, "{output}");
    assert_eq!(locked(&app, "d").and_then(|p| p.revision), Some(second.clone()), "update moves it");
    assert!(output.contains(&format!("d {} -> {}", &first[..12], &second[..12])), "{output}");
}

/// `khora install <url>` writes the newest release as the minimum, skipping
/// a pre-release; `--version` writes what it is given; a repository with no
/// release is refused with what to do instead, and the manifest untouched.
#[test]
fn install_asks_for_the_newest_release_or_what_it_is_told() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let c = tmp.path().join("c");
    for version in ["1.1.0", "1.3.0", "2.0.0-rc.1"] {
        release(&c, "c", version, "", &plain("c", version));
    }
    let c_url = url_of(&c);
    let app = app(&tmp.path().join("app"), "");

    let trace = tmp.path().join("git-trace.txt");
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(["install", &c_url])
        .current_dir(&app)
        .env("KHORA_HOME", &home)
        .env("GIT_TRACE", &trace)
        .env_remove("KHORA_LOCKED")
        .env_remove("KHORA_OFFLINE")
        .output()
        .expect("running khora");
    let output = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{output}");
    let fetches = read(&trace).lines().filter(|l| l.contains("built-in: git fetch")).count();
    assert_eq!(fetches, 1, "the commit install inspected is the one the resolution builds, fetched once");
    assert!(output.contains("c, version \"1.3.0\""), "{output}");
    assert!(read(&app.join("khora.toml")).contains(&format!("c = {{ git = \"{c_url}\", version = \"1.3.0\" }}")));
    assert_eq!(locked_version(&app, "c").as_deref(), Some("1.3.0"));

    let (ok, output) = khora_in(&app, &home, &["install", &c_url, "--version", ">=1.1, <2"]);
    assert!(ok, "{output}");
    assert!(read(&app.join("khora.toml")).contains("version = \">=1.1, <2\""), "{output}");

    let bare = tmp.path().join("bare");
    std::fs::create_dir_all(&bare).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], &bare);
    write(&bare.join("khora.toml"), "[package]\nname = \"bare\"\nversion = \"0.1.0\"\npublish = true\n");
    write(&bare.join("src/lib.kh"), &plain("bare", "0.1.0"));
    git(&["add", "-A"], &bare);
    git(&["commit", "--quiet", "-m", "first"], &bare);
    let before = read(&app.join("khora.toml"));
    let (ok, output) = khora_in(&app, &home, &["install", &url_of(&bare)]);
    assert!(!ok, "{output}");
    assert!(output.contains("has no release to depend on"), "{output}");
    assert!(output.contains("--rev"), "{output}");
    assert_eq!(read(&app.join("khora.toml")), before, "nothing written");
    let (ok, output) = khora_in(&app, &home, &["install", &url_of(&bare), "--rev", "main"]);
    assert!(ok, "{output}");
}

/// **`khora toolchain update` is the toolchain's update now**, and the old
/// spelling still reaches it, with a note naming the new one. `curl` is kept
/// off the path, so on Unix the update stops at asking GitHub; Windows finds
/// `curl.exe` in System32 whatever `PATH` says, and there the update gets an
/// answer -- that this build is the newest, or newer than anything published,
/// and never a download of an older one. Either is the toolchain's update
/// speaking: the test proves which
/// command ran, not that a download works.
#[test]
fn the_old_update_spelling_still_updates_the_toolchain_and_says_where_it_went() {
    let toolchain_spoke = |out: &str| {
        out.contains("GitHub") || out.contains("is the newest release") || out.contains("nothing to update")
    };
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let empty = tmp.path().join("no-tools");
    std::fs::create_dir_all(&empty).expect("a directory");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .args(args)
            .current_dir(tmp.path())
            .env("KHORA_HOME", tmp.path().join("home"))
            .env("PATH", &empty)
            .output()
            .expect("running khora");
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    };
    let old = run(&["update", "--pre"]);
    assert!(old.contains("the toolchain's own update is `khora toolchain update --pre`"), "{old}");
    assert!(toolchain_spoke(&old), "the toolchain's update ran:\n{old}");
    assert!(!old.contains("downloading"), "an update never installs an older release:\n{old}");

    let outside = run(&["update"]);
    assert!(outside.contains("`khora toolchain update`"), "outside a project, the old meaning:\n{outside}");

    let new = run(&["toolchain", "update"]);
    assert!(!new.contains("note:"), "{new}");
    assert!(toolchain_spoke(&new), "{new}");
}

/// **An update never goes backwards**, checked where Unix CI can see it. The
/// test above reaches GitHub only on Windows; here a stand-in `curl` answers
/// `/releases` with a canned list, so the update gets an answer on every
/// machine. This build is `0.5.0` (or whatever `Cargo.toml` says), newer than
/// the `0.4.0` on offer: nothing is downloaded and the default is untouched.
/// Offered a far newer one, the same command does go to download it -- the
/// guard stops a downgrade, not an update.
#[cfg(unix)]
#[test]
fn a_toolchain_update_never_installs_an_older_release() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let tools = tmp.path().join("tools");
    std::fs::create_dir_all(&tools).expect("a directory");
    let answer = tmp.path().join("releases.json");
    // Builtins only: `PATH` holds nothing but this directory. Writes the canned
    // answer to whatever follows `-o`, as `curl -sSL <url> -o <file>` would.
    let curl = tools.join("curl");
    write(
        &curl,
        &format!(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = -o ]; then\n    \
             while IFS= read -r line; do printf '%s\\n' \"$line\"; done < '{}' > \"$2\"\n  fi\n  \
             shift\ndone\nexit 0\n",
            answer.display()
        ),
    );
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let home = tmp.path().join("home");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .args(args)
            .current_dir(tmp.path())
            .env("KHORA_HOME", &home)
            .env("PATH", &tools)
            .output()
            .expect("running khora");
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    };
    let running = env!("CARGO_PKG_VERSION");

    write(
        &answer,
        "[\n{\"tag_name\": \"v0.4.1-rc.1\", \"prerelease\": true},\n\
         {\"tag_name\": \"v0.4.0\", \"prerelease\": false}\n]\n",
    );
    let stable = run(&["toolchain", "update"]);
    assert!(
        stable.contains(&format!("Khora {running} is newer than the newest stable release, 0.4.0; nothing to update.")),
        "{stable}"
    );
    assert!(!stable.contains("downloading"), "an update never installs an older release:\n{stable}");
    let pre = run(&["toolchain", "update", "--pre"]);
    assert!(pre.contains(&format!("Khora {running} is newer than the newest release, 0.4.1-rc.1;")), "{pre}");
    assert!(!pre.contains("downloading"), "{pre}");
    assert!(!home.join("default").exists(), "the default is left as it was");

    write(&answer, "[\n{\"tag_name\": \"v999.0.0\", \"prerelease\": false}\n]\n");
    let newer = run(&["toolchain", "update"]);
    assert!(newer.contains(&format!("Khora {running} → 999.0.0")), "{newer}");
    assert!(newer.contains("downloading"), "{newer}");
}
