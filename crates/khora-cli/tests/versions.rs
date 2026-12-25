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

/// A `/releases` body, one release per `(tag, prerelease)`, in the order given.
fn releases_body(releases: &[(&str, bool)]) -> String {
    let entries: Vec<String> = releases
        .iter()
        .map(|(tag, pre)| format!("{{\"tag_name\": \"{tag}\", \"prerelease\": {pre}}}"))
        .collect();
    format!("[\n{}\n]\n", entries.join(",\n"))
}

/// `/releases` in creation order, as GitHub sends it: a backport published
/// after the release it is behind, and candidates out of order. "Newest" has
/// to mean the highest version, or the backport is what a stable install and
/// an update get.
const OUT_OF_ORDER: &[(&str, bool)] = &[
    ("v0.4.9", false),
    ("v999.2.0-rc.1", true),
    ("vscode-v1000.0.0", false),
    ("v999.1.0", false),
    ("v999.3.0-rc.9", true),
    ("v999.3.0-rc.10", true),
    ("v999.0.0", false),
];

/// `/releases` with what the three readers could each get wrong on their own,
/// fed to all of them: the highest stable release has no `"prerelease"` field
/// at all (stable, as the CLI has always read it), a package tag and an editor
/// extension tag above everything, tags that are not versions (`v01.0.0`,
/// `v1.0`, `V9.0.0`), build metadata, `0.10.0` against `0.9.0`, and
/// candidates whose order depends on comparing numbers as numbers and text
/// byte by byte (`rc.10` over `rc.9`, `rc` over `RC`).
const ODD: &str = r#"[
  {"id": 1, "tag_name": "v0.4.9", "draft": false, "prerelease": false},
  {"id": 2, "tag_name": "packages/std-http/v50.0.0", "draft": false, "prerelease": false},
  {"id": 3, "tag_name": "vscode-v100.0.0", "draft": false, "prerelease": false},
  {"id": 4, "tag_name": "v2.0.0-rc.1", "draft": false, "prerelease": true},
  {"id": 5, "tag_name": "v1.0.0", "name": "no prerelease field", "draft": false},
  {"id": 6, "tag_name": "v01.0.0", "draft": false, "prerelease": false},
  {"id": 7, "tag_name": "v1.0", "draft": false, "prerelease": false},
  {"id": 8, "tag_name": "v0.9.0+build.7", "draft": false, "prerelease": false},
  {"id": 9, "tag_name": "v2.0.0-rc.10", "draft": false, "prerelease":true},
  {"id": 10, "tag_name": "v2.0.0-RC.20", "draft": false, "prerelease": true},
  {"id": 11, "tag_name": "v2.0.0-rc.9", "draft": false, "prerelease": true},
  {"id": 12, "tag_name": "V9.0.0", "draft": false, "prerelease": false},
  {"id": 13, "tag_name": "v0.10.0", "draft": false, "prerelease": false}
]
"#;

/// A stand-in GitHub for the tests below: a `curl` first on `PATH` that answers
/// any URL with the file of the same last component in `served`, query left
/// off, so `.../releases?per_page=100` is `served/releases` and an archive is
/// itself. Every URL is written to `asked`. Anything not there fails the way
/// `curl -f` fails on a 404. The rest of `PATH` is kept, because an install
/// that gets this far needs `tar`.
#[cfg(unix)]
struct Releases {
    tmp: tempfile::TempDir,
}

#[cfg(unix)]
impl Releases {
    fn new() -> Releases {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let served = tmp.path().join("served");
        std::fs::create_dir_all(&served).expect("a directory");
        let curl = tmp.path().join("tools").join("curl");
        write(
            &curl,
            &format!(
                "#!/bin/sh\nurl=\nout=\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    \
                 -o) out=$2; shift ;;\n    -*) ;;\n    *) url=$1 ;;\n  esac\n  shift\ndone\n\
                 [ -n \"$url\" ] || exit 0\necho \"$url\" >> '{}'\nurl=${{url%%[?]*}}\n\
                 file='{}'/\"${{url##*/}}\"\n[ -f \"$file\" ] || exit 22\n\
                 if [ -n \"$out\" ]; then cat \"$file\" > \"$out\"; else cat \"$file\"; fi\n",
                tmp.path().join("asked").display(),
                served.display()
            ),
        );
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).expect("executable");
        let releases = Releases { tmp };
        // No answer, so that which build is fetched is this `khora`'s own kind
        // and not a matter of the glibc of whoever runs the tests.
        releases.ldd("");
        releases
    }

    /// `/releases`, one release per `(tag, prerelease)`, in the order given.
    fn list(&self, releases: &[(&str, bool)]) {
        write(&self.tmp.path().join("served").join("releases"), &releases_body(releases));
    }

    /// A release archive laid out the way `package.sh` lays one out, and its
    /// checksum, so `toolchain install <version>` succeeds.
    fn publish(&self, version: &str) {
        self.publish_for(khora_toolchain::install::TARGET, version);
    }

    /// The same, for another of the builds a release has.
    fn publish_for(&self, target: &str, version: &str) {
        use sha2::Digest;
        let archive = khora_toolchain::install::archive_name(version, target);
        let top = format!("khora-{version}-{target}");
        let staging = self.tmp.path().join("staging");
        write(&staging.join(&top).join("bin").join("khora"), "#!/bin/sh\n");
        let served = self.tmp.path().join("served");
        // Uncompressed whatever the name says: `tar -xf` reads either, and
        // this keeps `gzip` out of what the test needs.
        let status = Command::new("tar")
            .arg("-cf")
            .arg(served.join(&archive))
            .arg("-C")
            .arg(&staging)
            .arg(&top)
            .status()
            .expect("tar on the path");
        assert!(status.success());
        let digest = sha2::Sha256::digest(std::fs::read(served.join(&archive)).expect("the archive"));
        write(&served.join(format!("{archive}.sha256")), &format!("{digest:x}  {archive}\n"));
    }

    fn path(&self) -> std::ffi::OsString {
        let mut paths = vec![self.tmp.path().join("tools")];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        std::env::join_paths(paths).expect("a PATH")
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    /// Every URL the stand-in `curl` was asked for, one per line.
    fn asked(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("asked")).unwrap_or_default()
    }

    /// Makes this machine's `ldd --version` answer `says`, which is how the
    /// toolchain learns the C library's version, as `install.sh` does.
    fn ldd(&self, says: &str) {
        use std::os::unix::fs::PermissionsExt;
        let ldd = self.tmp.path().join("tools").join("ldd");
        write(&ldd, &format!("#!/bin/sh\necho '{says}'\n"));
        std::fs::set_permissions(&ldd, std::fs::Permissions::from_mode(0o755)).expect("executable");
    }

    fn khora(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .args(args)
            .current_dir(self.tmp.path())
            .env("KHORA_HOME", self.home())
            .env("PATH", self.path())
            .env_remove("KHORA_INSTALL_TARGET")
            .output()
            .expect("running khora");
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    }

    /// The repository's `install.sh`, told to install somewhere in here.
    ///
    /// `--target` names the static Linux build, so that the archive asked for
    /// is the same on every machine that runs this.
    fn install_sh(&self, args: &[&str]) -> String {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh");
        let out = Command::new("sh")
            .arg(script)
            .args(["--target", "x86_64-unknown-linux-musl", "--no-modify-path", "--to"])
            .arg(self.tmp.path().join("installed"))
            .args(args)
            .current_dir(self.tmp.path())
            .env("HOME", self.tmp.path())
            .env("PATH", self.path())
            .output()
            .expect("running sh");
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    }
}

/// **The highest release, not the first listed**, through the commands that
/// choose one: `toolchain install` with and without `--pre`, and
/// `toolchain update`. Nothing is published, so each stops at the download,
/// after it has said which version it chose.
#[cfg(unix)]
#[test]
fn the_toolchain_takes_the_highest_release_not_the_first_listed() {
    let releases = Releases::new();
    releases.list(OUT_OF_ORDER);
    let running = env!("CARGO_PKG_VERSION");

    let stable = releases.khora(&["toolchain", "install"]);
    assert!(stable.contains("Khora 999.1.0 for"), "{stable}");
    let pre = releases.khora(&["toolchain", "install", "--pre"]);
    assert!(pre.contains("Khora 999.3.0-rc.10 for"), "{pre}");
    let update = releases.khora(&["toolchain", "update"]);
    assert!(update.contains(&format!("Khora {running} → 999.1.0")), "{update}");
    // GitHub's default page is 30 releases; the highest can be further down.
    let asked = releases.asked();
    assert!(asked.contains("/releases?per_page=100\n"), "{asked}");
}

/// **Every reader chooses the same release from the same odd list**: the CLI
/// here and `install.sh` below, and `install.ps1` in its own test. A release
/// with no `"prerelease"` field is stable to all three; `install.sh` dropped
/// it, because its `awk` printed a tag only when it met the flag.
#[cfg(unix)]
#[test]
fn every_reader_chooses_the_same_release_from_an_odd_list() {
    let releases = Releases::new();
    write(&releases.tmp.path().join("served").join("releases"), ODD);

    let stable = releases.khora(&["toolchain", "install"]);
    assert!(stable.contains("Khora 1.0.0 for"), "{stable}");
    let pre = releases.khora(&["toolchain", "install", "--pre"]);
    assert!(pre.contains("Khora 2.0.0-rc.10 for"), "{pre}");

    let stable = releases.install_sh(&[]);
    assert!(stable.contains("Khora 1.0.0 for x86_64-unknown-linux-musl\n"), "{stable}");
    let pre = releases.install_sh(&["--pre"]);
    assert!(pre.contains("Khora 2.0.0-rc.10 for x86_64-unknown-linux-musl"), "{pre}");
}

/// The same list through `install.sh`, which chooses with its own `awk`
/// rather than with the CLI's code, and so can be wrong on its own.
/// Candidates only is still "no stable release", not a failure to download.
#[cfg(unix)]
#[test]
fn the_installer_takes_the_highest_release_not_the_first_listed() {
    let releases = Releases::new();
    releases.list(OUT_OF_ORDER);

    let stable = releases.install_sh(&[]);
    assert!(stable.contains("Khora 999.1.0 for x86_64-unknown-linux-musl\n"), "{stable}");
    let pre = releases.install_sh(&["--pre"]);
    assert!(pre.contains("Khora 999.3.0-rc.10 for x86_64-unknown-linux-musl"), "{pre}");
    let asked = releases.asked();
    assert!(asked.contains("/releases?per_page=100\n"), "{asked}");

    releases.list(&[("v1.0.0-rc.1", true), ("vscode-v2.0.0", false), ("v1", false)]);
    let none = releases.install_sh(&[]);
    assert!(none.contains("could not find a stable release"), "{none}");
    assert!(!none.contains("downloading"), "{none}");
}

/// **`toolchain install` and `toolchain update` fetch the build that runs
/// here**, chosen by the rule `install.sh` uses. What this prevents: a machine
/// with an old glibc whose installer took the musl build, or whose compiler
/// was built from source, and whose project's pin then fetched a glibc build
/// that cannot start.
#[cfg(target_os = "linux")]
#[test]
fn a_fetched_toolchain_is_the_build_this_glibc_can_run() {
    let releases = Releases::new();
    let arch = std::env::consts::ARCH;
    let musl = format!("{arch}-unknown-linux-musl");
    releases.publish_for(&musl, "999.0.0");
    releases.publish_for(&musl, "999.1.0");
    releases.ldd("ldd (Debian GLIBC 2.36-9+deb12u10) 2.36");

    let installed = releases.khora(&["toolchain", "install", "999.0.0"]);
    assert!(installed.contains(&format!("Khora 999.0.0 for {musl}")), "{installed}");
    assert!(installed.contains("installed at"), "{installed}");
    assert!(releases.home().join("toolchains/999.0.0/bin/khora").is_file());

    releases.list(&[("v999.1.0", false)]);
    let updated = releases.khora(&["toolchain", "update"]);
    assert!(updated.contains("installed, and now the default"), "{updated}");
    let asked = releases.asked();
    assert!(!asked.contains("linux-gnu"), "{asked}");

    // Nothing in 0.4.0 runs here, and that is said before a download.
    let old = releases.khora(&["toolchain", "install", "0.4.0"]);
    assert!(old.contains("2.36") && old.contains("2.39"), "{old}");
    assert!(!releases.asked().contains("0.4.0"), "{}", releases.asked());
}

/// **Installing an older release does not make it the default unasked.**
/// With no default, an unpinned directory runs this build; `toolchain install`
/// with no version takes the newest *stable* release, which for somebody on a
/// candidate or a source build is older, and making it the default sent every
/// unpinned directory back a version. A newer release still becomes the
/// default, as the first install always has.
#[cfg(unix)]
#[test]
fn installing_an_older_release_leaves_the_default_alone() {
    let releases = Releases::new();
    let running = env!("CARGO_PKG_VERSION");
    releases.publish("0.0.1");
    releases.publish("999.0.0");
    let default = releases.home().join("default");

    releases.list(&[("v0.0.1", false)]);
    let older = releases.khora(&["toolchain", "install"]);
    assert!(older.contains("installed at"), "{older}");
    assert!(!default.exists(), "an older release was made the default:\n{older}");
    assert!(older.contains(&format!("older than Khora {running}")), "{older}");
    assert!(older.contains("khora toolchain default 0.0.1"), "{older}");

    let named = releases.khora(&["toolchain", "install", "0.0.1"]);
    assert!(named.contains("installed at"), "{named}");
    assert!(!default.exists(), "naming the version is not asking for a default:\n{named}");

    releases.list(&[("v999.0.0", false)]);
    let newer = releases.khora(&["toolchain", "install"]);
    assert!(newer.contains("and is now the default"), "{newer}");
    assert_eq!(read(&default).trim(), "999.0.0");
}

/// Runs the repository's `install.ps1` under `shell` against a stand-in
/// GitHub: a function named `Invoke-RestMethod`, which PowerShell finds before
/// the cmdlet of that name, answering with `body`, and an `Invoke-WebRequest`
/// that fails as a missing download does. The script itself carries no test
/// hook. `PROCESSOR_ARCHITECTURE` is set because PowerShell off Windows has
/// none and the script refuses a machine it cannot name.
fn install_ps1(shell: &str, body: &str, args: &str) -> String {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let fixture = tmp.path().join("releases.json");
    write(&fixture, body);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.ps1");
    let quote = |p: &Path| p.display().to_string().replace('\'', "''");
    let command = format!(
        "function Invoke-RestMethod {{ param($Uri, $Headers) \
         Write-Host ('asked ' + $Uri); \
         Get-Content -Raw -LiteralPath '{}' | ConvertFrom-Json }}\n\
         function Invoke-WebRequest {{ throw 'not published' }}\n\
         & '{}' -To '{}' -NoModifyPath {args}\n",
        quote(&fixture),
        quote(&script),
        quote(&tmp.path().join("installed")),
    );
    let out = Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &command])
        .current_dir(tmp.path())
        .env("PROCESSOR_ARCHITECTURE", "AMD64")
        // Its own, because two PowerShells started at once can corrupt the
        // one they share, and then neither starts (PowerShell issue 26528).
        .env("XDG_CACHE_HOME", tmp.path().join("cache"))
        .output()
        .expect("running PowerShell");
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// The same list through `install.ps1`, which chooses in PowerShell and so can
/// be wrong on its own. Run under each PowerShell present: Windows PowerShell
/// 5.1 is what `irm | iex` gets on a stock machine, and `pwsh` is the other.
/// Windows always has one, so there the test fails rather than skips without
/// it; elsewhere it runs when `pwsh` is on `PATH` and says so when it is not.
/// The odd list chooses what the CLI and `install.sh` choose from it, and the
/// list is asked for 100 to a page. Candidates only names the highest
/// candidate, and downloads nothing.
#[test]
fn the_windows_installer_takes_the_highest_release_not_the_first_listed() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let present = |shell: &str| {
        Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", "exit 0"])
            .env("XDG_CACHE_HOME", tmp.path().join(format!("cache-{shell}")))
            .output()
            .is_ok_and(|out| out.status.success())
    };
    let shells: Vec<&str> = ["powershell", "pwsh"].into_iter().filter(|shell| present(shell)).collect();
    if shells.is_empty() {
        if cfg!(windows) {
            panic!("Windows has PowerShell; neither `powershell` nor `pwsh` ran");
        }
        eprintln!("no PowerShell on PATH; install.ps1 is not exercised here");
        return;
    }
    let triple = "x86_64-pc-windows-msvc";
    for shell in shells {
        let stable = install_ps1(shell, &releases_body(OUT_OF_ORDER), "");
        assert!(stable.contains(&format!("Khora 999.1.0 for {triple}")), "{shell}:\n{stable}");
        assert!(!stable.contains("(a release candidate)"), "{shell}:\n{stable}");
        let pre = install_ps1(shell, &releases_body(OUT_OF_ORDER), "-Pre");
        assert!(pre.contains(&format!("Khora 999.3.0-rc.10 for {triple}")), "{shell}:\n{pre}");
        assert!(pre.contains("/releases?per_page=100"), "{shell}:\n{pre}");

        let odd = install_ps1(shell, ODD, "");
        assert!(odd.contains(&format!("Khora 1.0.0 for {triple}")), "{shell}:\n{odd}");
        let odd = install_ps1(shell, ODD, "-Pre");
        assert!(odd.contains(&format!("Khora 2.0.0-rc.10 for {triple}")), "{shell}:\n{odd}");

        let candidates =
            [("v1.0.0-rc.1", true), ("v1.0.0-rc.2", true), ("vscode-v2.0.0", false), ("v1", false)];
        let none = install_ps1(shell, &releases_body(&candidates), "");
        assert!(none.contains("The newest is v1.0.0-rc.2, which is a candidate"), "{shell}:\n{none}");
        assert!(!none.contains("downloading"), "{shell}:\n{none}");
        let empty = install_ps1(shell, "[]", "");
        assert!(empty.contains("nothing has been released yet"), "{shell}:\n{empty}");
    }
}
