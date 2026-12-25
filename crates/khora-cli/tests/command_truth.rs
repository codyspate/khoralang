//! Commands that said one thing and did another.
//!
//! Every test here is a command that exited 0 having done less than it said,
//! or failed and left a change behind. Run against the real binary, because
//! each was a fault between two parts that were right on their own: a
//! resolver that kept a floor as documented, and an `install` that reported
//! the version it had been asked for.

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
    format!("file:///{}", at.display().to_string().replace('\\', "/").trim_start_matches('/'))
}

/// The manifest's `[toolchain]` pin, naming the binary under test.
fn pinned(manifest: &str) -> String {
    format!("{manifest}\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING)
}

/// A directory of its own, with a `KHORA_HOME` in it.
struct World {
    tmp: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World { tmp: tempfile::tempdir().expect("a temporary directory") }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.tmp.path().join(path)
    }

    fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
        command
            .args(args)
            .current_dir(dir)
            .env("KHORA_HOME", self.at("home"))
            .env_remove("KHORA_LOCKED")
            .env_remove("KHORA_OFFLINE");
        command
    }

    /// Runs `khora <args>` in `dir`: whether it succeeded, and what it said.
    fn khora(&self, dir: &Path, args: &[&str]) -> (bool, String) {
        ran(&mut self.command(dir, args))
    }

    /// Package `name` at `version`, committed and tagged in the repository
    /// `<name>`; answers its address.
    fn release(&self, name: &str, version: &str, dependencies: &str) -> String {
        let at = self.at(name);
        if !at.join(".git").is_dir() {
            std::fs::create_dir_all(&at).expect("a directory");
            git(&["init", "--quiet", "-b", "main"], &at);
        }
        library(&at, name, version, dependencies);
        git(&["add", "-A"], &at);
        git(&["commit", "--quiet", "-m", version], &at);
        git(&["tag", &format!("v{version}")], &at);
        url_of(&at)
    }

    /// A pinned package `app` with `dependencies`.
    fn app(&self, dependencies: &str) -> PathBuf {
        let at = self.at("app");
        library(&at, "app", "0.1.0", dependencies);
        let manifest = read(&at.join("khora.toml"));
        write(&at.join("khora.toml"), &pinned(&manifest));
        at
    }
}

fn ran(command: &mut Command) -> (bool, String) {
    let out = command.output().expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn library(at: &Path, name: &str, version: &str, dependencies: &str) {
    let deps = if dependencies.is_empty() { String::new() } else { format!("\n[dependencies]\n{dependencies}") };
    write(
        &at.join("khora.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\npublish = true\n{deps}"),
    );
    write(&at.join("src/lib.kh"), &format!("module {name};\n\npub fn {name}_one() -> Int {{\n  1\n}}\n"));
}

/// A workspace root listing `members`, which are written by the caller.
fn workspace(at: &Path, members: &str) {
    write(&at.join("khora.toml"), &pinned(&format!("[workspace]\nmembers = [{members}]\n")));
}

fn locked_version(app: &Path, name: &str) -> Option<String> {
    khora_pkg::Lockfile::read(&app.join("khora.lock")).expect("a lockfile").get(name).cloned().and_then(|p| p.version)
}

// --- install and update ------------------------------------------------------

/// **A version on the command line is the one built.** Backing out a bad
/// release said "updated c 0.1.0" and went on building 0.1.1, because the
/// locked version was kept as a floor.
#[test]
fn installing_an_older_version_moves_the_lock_to_it() {
    let w = World::new();
    w.release("c", "0.1.0", "");
    let c = w.release("c", "0.1.1", "");
    let app = w.app("");
    let (ok, output) = w.khora(&app, &["install", &c]);
    assert!(ok, "{output}");
    assert_eq!(locked_version(&app, "c").as_deref(), Some("0.1.1"));

    let (ok, output) = w.khora(&app, &["install", &c, "--version", "0.1.0"]);
    assert!(ok, "{output}");
    assert!(output.contains("updated c 0.1.0"), "{output}");
    assert_eq!(locked_version(&app, "c").as_deref(), Some("0.1.0"), "what it said is what is locked:\n{output}");
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "{output}");
    assert_eq!(locked_version(&app, "c").as_deref(), Some("0.1.0"), "and what the next build keeps");
    assert!(!output.contains("khora.lock holds"), "nothing is being held:\n{output}");

    // With the lock closed it is refused, before either file is changed.
    let before = (read(&app.join("khora.toml")), read(&app.join("khora.lock")));
    let (ok, output) = ran(w.command(&app, &["install", &c, "--version", "0.1.1"]).env("KHORA_LOCKED", "1"));
    assert!(!ok && output.contains("KHORA_LOCKED"), "{output}");
    assert_eq!((read(&app.join("khora.toml")), read(&app.join("khora.lock"))), before, "{output}");
}

/// Where another package needs a later release, the version asked for cannot
/// be built: that is a refusal naming who needs what, and not a success
/// naming the version that was not taken.
#[test]
fn installing_a_version_another_package_rules_out_fails_and_changes_nothing() {
    let w = World::new();
    w.release("c", "0.1.0", "");
    let c = w.release("c", "0.1.1", "");
    let b = w.release("b", "1.0.0", &format!("c = {{ git = \"{c}\", version = \"0.1.1\" }}\n"));
    let app = w.app(&format!("b = {{ git = \"{b}\", version = \"1.0\" }}\n"));
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "{output}");
    let (manifest, lock) = (read(&app.join("khora.toml")), read(&app.join("khora.lock")));

    let (ok, output) = w.khora(&app, &["install", &c, "--version", "0.1.0"]);
    assert!(!ok, "{output}");
    assert!(output.contains("b 1.0.0 wants"), "who rules it out:\n{output}");
    assert!(output.contains("0.1.1"), "and what would be built instead:\n{output}");
    assert!(!output.contains("added c"), "{output}");
    assert_eq!(read(&app.join("khora.toml")), manifest, "nothing written");
    assert_eq!(read(&app.join("khora.lock")), lock, "nothing locked");
}

/// **An edit of `khora.toml` alone keeps the documented floor, and says so.**
/// Lowering a requirement by hand built the newer version without a word.
/// Said only where the lockfile is the reason: a version another package
/// needs is not one the edit could have moved.
#[test]
fn a_requirement_lowered_by_hand_says_the_lock_holds_a_later_version() {
    let w = World::new();
    w.release("c", "0.1.0", "");
    let c = w.release("c", "0.1.1", "");
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"0.1.1\" }}\n"));
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "{output}");
    assert!(!output.contains("khora.lock holds"), "{output}");

    let manifest = app.join("khora.toml");
    write(&manifest, &read(&manifest).replace("version = \"0.1.1\"", "version = \"0.1.0\""));
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "{output}");
    assert_eq!(locked_version(&app, "c").as_deref(), Some("0.1.1"), "the floor stands");
    assert!(output.contains("note: `c` is built at 0.1.1, which khora.lock holds"), "{output}");
    let command = format!("khora install {c} --version \"0.1.0\"");
    assert!(output.contains(&command), "how to move it:\n{output}");
    assert_eq!(output.matches("khora.lock holds").count(), 1, "once:\n{output}");

    // On a machine that has never listed the tags -- a clone whose commits
    // came by id -- the lockfile is still the only reason.
    std::fs::rename(w.at("home/tags"), w.at("home/tags-gone")).expect("the listings gone");
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "{output}");
    assert!(output.contains("khora.lock holds"), "{output}");

    // Held by a package that needs it, not by the lockfile.
    let b = w.release("b", "1.0.0", &format!("c = {{ git = \"{c}\", version = \"0.1.1\" }}\n"));
    let (ok, output) = w.khora(&app, &["install", &b]);
    assert!(ok, "{output}");
    assert!(!output.contains("khora.lock holds"), "{output}");
}

/// The command it gives works as pasted: in a workspace the one who asks may
/// be another member, and without a `--path` the command added `c` to the
/// package it was pasted into.
#[test]
fn the_command_that_moves_a_held_version_names_the_member_that_asks() {
    let w = World::new();
    w.release("c", "0.1.0", "");
    let c = w.release("c", "0.1.1", "");
    let root = w.at("ws");
    workspace(&root, "\"one\", \"two\"");
    let (one, two) = (root.join("one"), root.join("two"));
    library(&one, "one", "0.1.0", "");
    library(&two, "two", "0.1.0", &format!("c = {{ git = \"{c}\", version = \"0.1.1\" }}\n"));
    let (ok, output) = w.khora(&one, &["install"]);
    assert!(ok, "{output}");
    let manifest = two.join("khora.toml");
    write(&manifest, &read(&manifest).replace("version = \"0.1.1\"", "version = \"0.1.0\""));

    // Every member's resolution finds it, and it is one thing to be told.
    let (ok, output) = w.khora(&root, &["check"]);
    assert!(ok, "{output}");
    assert_eq!(output.matches("khora.lock holds").count(), 1, "{output}");

    let before = read(&one.join("khora.toml"));
    let (ok, output) = w.khora(&one, &["check"]);
    assert!(ok, "{output}");
    let command = output.lines().find_map(|line| line.trim().strip_prefix("khora install ")).expect("the command");
    let mut args = vec!["install".to_string()];
    args.extend(command.split(' ').map(|word| word.trim_matches('"').to_string()));
    let (ok, output) = w.khora(&one, &args.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(ok, "{output}");
    assert_eq!(read(&one.join("khora.toml")), before, "`one` does not ask for it:\n{output}");
    assert_eq!(locked_version(&root, "c").as_deref(), Some("0.1.0"), "{output}");
}

/// A requirement below the first release is rounded up, and the lockfile has
/// nothing to do with it.
#[test]
fn a_requirement_rounded_up_to_the_first_release_is_not_a_held_version() {
    let w = World::new();
    let c = w.release("c", "0.1.4", "");
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"0.1\" }}\n"));
    for _ in 0..2 {
        let (ok, output) = w.khora(&app, &["check"]);
        assert!(ok, "{output}");
        assert!(!output.contains("khora.lock holds"), "{output}");
    }
}

/// **A failed `khora update` leaves the project as it was.** It raised `a`,
/// found that the new `a` needs another line of `c`, exited 1, and left the
/// raise in `khora.toml`, so a project that had built no longer did.
#[test]
fn a_failed_update_puts_the_manifest_back() {
    let w = World::new();
    w.release("c", "1.0.0", "");
    let c = w.release("c", "2.0.0", "");
    w.release("a", "1.0.0", &format!("c = {{ git = \"{c}\", version = \"1.0\" }}\n"));
    let a = url_of(&w.at("a"));
    let app = w.app(&format!(
        "a = {{ git = \"{a}\", version = \"1.0\" }}\nc = {{ git = \"{c}\", version = \"1.0\" }}\n"
    ));
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "{output}");
    let (manifest, lock) = (read(&app.join("khora.toml")), read(&app.join("khora.lock")));

    w.release("a", "1.0.1", &format!("c = {{ git = \"{c}\", version = \"2.0\" }}\n"));
    let (ok, output) = w.khora(&app, &["update"]);
    assert!(!ok, "{output}");
    assert!(output.contains("incompatible lines"), "{output}");
    assert!(output.contains("a: version \"1.0\" -> \"1.0.1\""), "what it tried:\n{output}");
    assert!(output.contains("put back"), "and that it was undone:\n{output}");
    assert_eq!(read(&app.join("khora.toml")), manifest);
    assert_eq!(read(&app.join("khora.lock")), lock);
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "the project still builds:\n{output}");
}

/// Every manifest an update wrote, not only the last: `one` is raised and
/// written before `two`'s repository turns out to be unreachable.
#[test]
fn a_failed_update_puts_back_every_member() {
    let w = World::new();
    let c = w.release("c", "1.0.0", "");
    let d = w.release("d", "1.0.0", "");
    let root = w.at("ws");
    workspace(&root, "\"packages/*\"");
    let (one, two) = (root.join("packages/one"), root.join("packages/two"));
    library(&one, "one", "0.1.0", &format!("c = {{ git = \"{c}\", version = \"1.0\" }}\n"));
    library(&two, "two", "0.1.0", &format!("d = {{ git = \"{d}\", version = \"1.0\" }}\n"));
    let (ok, output) = w.khora(&root, &["check"]);
    assert!(ok, "{output}");
    let before = (read(&one.join("khora.toml")), read(&root.join("khora.lock")));

    w.release("c", "1.0.1", "");
    std::fs::rename(w.at("d"), w.at("d-gone")).expect("the repository goes away");
    std::fs::rename(w.at("home/tags"), w.at("home/tags-gone")).expect("the listings gone");
    let (ok, output) = w.khora(&root, &["update"]);
    assert!(!ok, "{output}");
    assert_eq!((read(&one.join("khora.toml")), read(&root.join("khora.lock"))), before, "{output}");
}

/// The same for `khora install`, whose new entry stayed behind.
#[test]
fn a_failed_install_puts_the_manifest_back() {
    let w = World::new();
    w.release("c", "1.0.0", "");
    let c = w.release("c", "2.0.0", "");
    let b = w.release("b", "1.0.0", &format!("c = {{ git = \"{c}\", version = \"2.0\" }}\n"));
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"1.0\" }}\n"));
    let before = read(&app.join("khora.toml"));

    let (ok, output) = w.khora(&app, &["install", &b]);
    assert!(!ok, "{output}");
    assert!(output.contains("incompatible lines"), "{output}");
    assert!(!output.contains("added b"), "it was not:\n{output}");
    assert_eq!(read(&app.join("khora.toml")), before);
    assert!(!app.join("khora.lock").exists(), "a lockfile that was not there is not left behind");
}

/// A disk that fills up while `khora.toml` is being written leaves half of
/// it. Here it is a limit on the size of a file, which the longer manifest
/// is over and the old one is not.
#[cfg(unix)]
#[test]
fn an_install_that_cannot_write_the_manifest_leaves_it_whole() {
    let w = World::new();
    let c = w.release("c", "0.1.0", "");
    let app = w.app("");
    let manifest = app.join("khora.toml");
    let text = read(&manifest);
    // The limit is 8192 bytes. `ulimit -f` counts in 512 bytes, as POSIX has
    // it, or in 1024, as macOS's `sh` does, so one unit is measured first.
    write(&manifest, &format!("{text}#{}\n", "-".repeat(8150 - text.len())));
    let before = read(&manifest);
    let mut limited = Command::new("sh");
    limited
        .args(["-c", "trap '' XFSZ; (ulimit -f 1; head -c 2048 /dev/zero > \"$2\") 2>/dev/null; \
             n=$((8192 / $(wc -c < \"$2\"))); ulimit -f $n; [ \"$(ulimit -f)\" = $n ] || exit 9; \
             exec \"$0\" install \"$1\""])
        .args([env!("CARGO_BIN_EXE_khora"), &c])
        .arg(w.at("unit"))
        .current_dir(&app)
        .env("KHORA_HOME", w.at("home"))
        // Git's sample hooks are over the limit, and it copies them.
        .env("GIT_TEMPLATE_DIR", "")
        .env_remove("KHORA_LOCKED")
        .env_remove("KHORA_OFFLINE");
    let (ok, output) = ran(&mut limited);
    assert!(!ok, "{output}");
    assert!(output.contains("writing"), "it is the manifest that fails:\n{output}");
    assert_eq!(read(&manifest).len(), before.len(), "{output}");
    assert_eq!(read(&manifest), before);
}

/// An update refused for what the new version reaches is not a failed one: the
/// new version stays for `khora approve`, and the refusal has to say so, or
/// the next build's refusal is the first anybody hears of it.
#[test]
fn an_update_refused_for_its_reach_says_the_new_version_stays() {
    let w = World::new();
    let c = w.release("c", "0.1.0", "");
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"0.1.0\" }}\n"));
    let (ok, output) = w.khora(&app, &["install"]);
    assert!(ok, "{output}");
    write(&w.at("c/src/native.kh"), "module c::native;\n\nextern fn getpid() -> Int;\n");
    w.release("c", "0.1.1", "");

    let (ok, output) = w.khora(&app, &["update"]);
    assert!(!ok, "{output}");
    assert!(output.contains("khora approve"), "{output}");
    assert!(output.contains("khora.toml and khora.lock keep the new version"), "{output}");
    assert!(read(&app.join("khora.toml")).contains("version = \"0.1.1\""));
    let (ok, output) = w.khora(&app, &["approve", "c"]);
    assert!(ok, "there is something to approve:\n{output}");
}

/// The same for a branch, where only the lockfile moves.
#[test]
fn a_branch_refused_for_its_reach_says_the_new_commit_stays() {
    let w = World::new();
    let c = w.release("c", "0.1.0", "");
    let app = w.app(&format!("c = {{ git = \"{c}\", rev = \"main\" }}\n"));
    let (ok, output) = w.khora(&app, &["install"]);
    assert!(ok, "{output}");
    let before = read(&app.join("khora.lock"));
    write(&w.at("c/src/native.kh"), "module c::native;\n\nextern fn getpid() -> Int;\n");
    w.release("c", "0.1.1", "");

    let (ok, output) = w.khora(&app, &["update"]);
    assert!(!ok, "{output}");
    assert_ne!(read(&app.join("khora.lock")), before);
    assert!(output.contains("khora.lock keeps the new commit"), "{output}");
}

/// A new version that brings a package of its own: nothing was approved for
/// that package before, so what it reaches is recorded, not refused. The
/// update resolves before it reports, and resolving twice would find the
/// package already in the lockfile with no record, which is refused.
#[test]
fn an_update_that_brings_a_package_records_what_it_reaches() {
    let w = World::new();
    std::fs::create_dir_all(w.at("b/src")).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], &w.at("b"));
    write(&w.at("b/src/native.kh"), "module b::native;\n\nextern fn getpid() -> Int;\n");
    let b = w.release("b", "0.1.0", "");
    w.release("c", "0.1.0", "");
    let app = w.app(&format!("c = {{ git = \"{}\", version = \"0.1.0\" }}\n", url_of(&w.at("c"))));
    let (ok, output) = w.khora(&app, &["install"]);
    assert!(ok, "{output}");
    w.release("c", "0.1.1", &format!("b = {{ git = \"{b}\", version = \"0.1.0\" }}\n"));

    let (ok, output) = w.khora(&app, &["update"]);
    assert!(ok, "{output}");
    assert!(output.contains("extern getpid"), "{output}");
    assert_eq!(locked_version(&app, "b").as_deref(), Some("0.1.0"));
}

/// On a pre-release toolchain, the newest release of a package may be the
/// stable toolchain's, and a name says nothing about which it took. Built
/// with `KHORA_RELEASE` naming a candidate this looks for the note, and
/// otherwise for its absence.
#[test]
fn a_name_installed_on_a_candidate_says_the_release_may_not_fit() {
    let w = World::new();
    let c = w.release("c", "0.1.0", "");
    let index = w.at("index");
    write(
        &index.join("packages/c.toml"),
        &format!(
            "name = \"c\"\ngit = \"{c}\"\ndescription = \"one\"\nlicense = \"MIT\"\nkeywords = []\n\
             owners = [\"someone\"]\n"
        ),
    );
    git(&["init", "--quiet", "-b", "main"], &index);
    git(&["add", "-A"], &index);
    git(&["commit", "--quiet", "-m", "entries"], &index);
    let app = w.app("");
    let (ok, output) = ran(w.command(&app, &["install", "c"]).env("KHORA_INDEX", &index));
    assert!(ok, "{output}");
    assert!(output.contains("added c 0.1.0"), "{output}");
    assert_eq!(
        output.contains("c 0.1.0 may have been released for the stable version before it"),
        khora_toolchain::RUNNING.contains('-'),
        "{output}"
    );
}

/// `khora update` in a member that inherits its version read the member as if
/// it might be a root, and failed on the inheritance.
#[test]
fn update_works_in_a_member_that_inherits() {
    let w = World::new();
    w.release("c", "0.1.0", "");
    let c = w.release("c", "0.1.1", "");
    let root = w.at("ws");
    write(
        &root.join("khora.toml"),
        &pinned("[workspace]\nmembers = [\"one\"]\n\n[workspace.package]\nversion = \"0.3.0\"\n"),
    );
    let one = root.join("one");
    library(&one, "one", "0.3.0", &format!("c = {{ git = \"{c}\", version = \"0.1.0\" }}\n"));
    let manifest = one.join("khora.toml");
    write(&manifest, &read(&manifest).replace("version = \"0.3.0\"", "version.workspace = true"));
    let (ok, output) = w.khora(&one, &["update"]);
    assert!(ok, "{output}");
    assert!(read(&manifest).contains("version = \"0.1.1\""), "{output}");
}

/// Somebody who wrote `=` meant to stay. Named on the command line or not,
/// the pin is left alone and the release it does not take is named.
#[test]
fn update_leaves_an_exact_pin_alone() {
    let w = World::new();
    w.release("c", "0.1.0", "");
    let c = w.release("c", "0.1.1", "");
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"=0.1.0\" }}\n"));
    for args in [&["update"][..], &["update", "c"][..]] {
        let (ok, output) = w.khora(&app, args);
        assert!(ok, "{output}");
        assert!(read(&app.join("khora.toml")).contains("version = \"=0.1.0\""), "{output}");
        assert!(output.contains("c: \"=0.1.0\" is an exact pin"), "{output}");
        assert!(output.contains("0.1.1"), "what it does not take:\n{output}");
        assert_eq!(locked_version(&app, "c").as_deref(), Some("0.1.0"));
    }
}

/// A mistyped `--path` went on to the nearest project above it, or outside
/// one to the toolchain's own updater.
#[test]
fn a_path_that_is_not_there_is_refused() {
    let w = World::new();
    w.release("c", "0.1.0", "");
    let c = w.release("c", "0.1.1", "");
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"0.1.0\" }}\n"));
    let before = read(&app.join("khora.toml"));
    for args in [&["update", "--path", "nosuch"][..], &["install", &c, "--path", "nosuch"][..]] {
        for dir in [app.as_path(), w.tmp.path()] {
            let (ok, output) = w.khora(dir, args);
            assert!(!ok, "{args:?}: {output}");
            assert!(output.contains("there is no `nosuch`"), "{args:?}: {output}");
        }
    }
    assert_eq!(read(&app.join("khora.toml")), before);
}

/// Offline with an empty store, the message told somebody whose lockfile was
/// complete to keep the lockfile.
#[test]
fn offline_with_a_lockfile_says_the_package_is_what_is_missing() {
    let w = World::new();
    let c = w.release("c", "0.1.0", "");
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"0.1.0\" }}\n"));
    let (ok, output) = w.khora(&app, &["check"]);
    assert!(ok, "{output}");
    std::fs::rename(w.at("home"), w.at("home-gone")).expect("a fresh machine");

    let (ok, output) = w.khora(&app, &["check", "--offline"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`c` 0.1.0"), "{output}");
    assert!(output.contains("not in the package store"), "{output}");
    assert!(!output.contains("keep the lockfile"), "it is right there:\n{output}");
    assert!(!output.contains("os error"), "{output}");
}

// --- asking about dependencies -----------------------------------------------

/// z needs y, y needs x: the last edge was left out, of the tree and of
/// `--dot`.
#[test]
fn graph_draws_the_dependencies_of_dependencies() {
    let w = World::new();
    library(&w.at("x"), "x", "0.1.0", "");
    library(&w.at("y"), "y", "0.1.0", "x = { path = \"../x\" }\n");
    let app = w.app("y = { path = \"../y\" }\nx = { path = \"../x\" }\n");

    let (ok, output) = w.khora(&app, &["graph"]);
    assert!(ok, "{output}");
    assert_eq!(output, "app\n├── x\n└── y\n    └── x  (above)\n");

    let (ok, output) = w.khora(w.tmp.path(), &["graph", "--path", "app", "--dot"]);
    assert!(ok, "{output}");
    for edge in ["\"app\" -> \"y\";", "\"app\" -> \"x\";", "\"y\" -> \"x\";"] {
        assert_eq!(output.matches(edge).count(), 1, "{edge}\n{output}");
    }

    let (ok, output) = w.khora(&app, &["graph", "--path", "nosuch"]);
    assert!(!ok, "{output}");
    assert!(output.contains("nosuch"), "{output}");
}

/// Members that need each other: each is drawn whole, and `--dot` has each
/// edge once however many members reach it.
#[test]
fn a_workspaces_graph_has_every_edge_once() {
    let w = World::new();
    let root = w.at("ws");
    workspace(&root, "\"packages/*\"");
    library(&root.join("packages/core"), "core", "0.1.0", "");
    library(&root.join("packages/report"), "report", "0.1.0", "core = { path = \"../core\" }\n");
    library(&root.join("packages/cli"), "cli", "0.1.0", "report = { path = \"../report\" }\n");

    let (ok, output) = w.khora(&root, &["graph"]);
    assert!(ok, "{output}");
    assert!(output.contains("cli\n└── report\n    └── core\n"), "{output}");
    let (ok, output) = w.khora(&root, &["graph", "--dot"]);
    assert!(ok, "{output}");
    assert_eq!(output.matches("\"report\" -> \"core\";").count(), 1, "{output}");
    assert_eq!(output.matches("\"cli\" -> \"report\";").count(), 1, "{output}");
}

/// At a root, `khora why` said nothing in the build depends on anything: a
/// root has no dependencies of its own, and its members were not asked.
#[test]
fn why_at_a_workspace_root_answers_for_the_members() {
    let w = World::new();
    let root = w.at("ws");
    workspace(&root, "\"packages/*\"");
    library(&root.join("packages/core"), "core", "0.1.0", "");
    library(&root.join("packages/report"), "report", "0.1.0", "core = { path = \"../core\" }\n");
    library(&root.join("packages/cli"), "cli", "0.1.0", "report = { path = \"../report\" }\n");
    library(&root.join("packages/web"), "web", "0.1.0", "core = { path = \"../core\" }\n");

    let (ok, output) = w.khora(&root, &["why", "core"]);
    assert!(ok, "{output}");
    let chains: Vec<&str> = output.lines().skip(1).map(str::trim).collect();
    assert_eq!(chains, ["report -> core", "web -> core", "cli -> report -> core"], "shortest first:\n{output}");

    let (ok, output) = w.khora(&root, &["why", "nonsense"]);
    assert!(!ok, "{output}");
    assert!(output.contains("core, report"), "what is there:\n{output}");

    // One member's answer is about that member.
    let (ok, output) = w.khora(&root, &["why", "core", "--path", "packages/cli"]);
    assert!(ok, "{output}");
    assert!(output.contains("cli -> report -> core"), "{output}");
    assert!(!output.contains("web"), "`web` is no reason for `cli`'s build:\n{output}");
}

/// The bill of materials names a release by its version, which is what a
/// scanner compares, and keeps the commit.
#[test]
fn sbom_gives_a_release_its_version() {
    let w = World::new();
    let c = w.release("c", "0.1.0", "");
    let commit = git(&["rev-parse", "HEAD"], &w.at("c"));
    let app = w.app(&format!("c = {{ git = \"{c}\", version = \"0.1.0\" }}\n"));
    let out = w.command(&app, &["sbom"]).output().expect("running khora");
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
    let component = &document["components"][0];
    assert_eq!(component["version"], "0.1.0");
    let purl = component["purl"].as_str().expect("a purl");
    assert!(purl.starts_with("pkg:generic/c@0.1.0?vcs_url=git%2Bfile%3A%2F%2F%2F"), "{purl}");
    assert!(purl.ends_with(&format!("%40{commit}")), "{purl}");
    assert_eq!(document["metadata"]["tools"][0]["version"], khora_toolchain::RUNNING);
}

/// Two packages of one repository differ by directory, and the package URL
/// has to say which one it is.
#[test]
fn sbom_names_the_directory_of_a_package_inside_a_repository() {
    let w = World::new();
    let mono = w.at("mono");
    std::fs::create_dir_all(&mono).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], &mono);
    library(&mono.join("packages/c"), "c", "0.1.0", "");
    git(&["add", "-A"], &mono);
    git(&["commit", "--quiet", "-m", "one"], &mono);
    git(&["tag", "packages/c/v0.1.0"], &mono);
    let commit = git(&["rev-parse", "HEAD"], &mono);
    let app = w.app(&format!(
        "c = {{ git = \"{}\", version = \"0.1.0\", subdir = \"packages/c\" }}\n",
        url_of(&mono)
    ));
    let out = w.command(&app, &["sbom"]).output().expect("running khora");
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
    let purl = document["components"][0]["purl"].as_str().expect("a purl");
    assert!(purl.ends_with(&format!("%40{commit}%23packages%2Fc")), "{purl}");
}

// --- checking ----------------------------------------------------------------

/// A misspelled member was skipped: `khora test` said "1 member(s) clean"
/// with a failing test in the one it had not found.
#[test]
fn a_member_that_is_not_there_is_an_error() {
    let w = World::new();
    let root = w.at("ws");
    workspace(&root, "\"packages/core\", \"packages/reprot\"");
    library(&root.join("packages/core"), "core", "0.1.0", "");
    library(&root.join("packages/report"), "report", "0.1.0", "");

    let commands: [&[&str]; 9] = [
        &["check"],
        &["fmt", "--check"],
        &["test"],
        &["graph"],
        &["why", "core"],
        &["install"],
        &["update"],
        &["task", "check"],
        // From inside a member too: the one lockfile is the workspace's.
        &["check", "packages/core"],
    ];
    for args in commands {
        let (ok, output) = w.khora(&root, args);
        assert!(!ok, "{args:?}: {output}");
        assert!(output.contains("`packages/reprot`"), "{args:?} names the entry: {output}");
    }

    // A pattern may match nothing, and a directory with no manifest under
    // one is still quietly not a member.
    workspace(&root, "\"packages/*\", \"examples/*\"");
    std::fs::create_dir_all(root.join("packages/notes")).expect("a directory");
    let (ok, output) = w.khora(&root, &["check"]);
    assert!(ok, "{output}");
    assert!(output.contains("2 member(s) clean"), "{output}");
}

/// `khora new` makes the members a root already lists, one at a time.
#[test]
fn new_creates_a_member_while_another_is_still_missing() {
    let w = World::new();
    let root = w.at("ws");
    write(
        &root.join("khora.toml"),
        &pinned("[workspace]\nmembers = [\"core\", \"report\"]\n\n[workspace.package]\nversion = \"0.3.0\"\n"),
    );
    for name in ["core", "report"] {
        let (ok, output) = w.khora(&root, &["new", name, "--lib"]);
        assert!(ok, "{output}");
        assert!(output.contains("Already covered by the workspace's `members`"), "{output}");
        assert!(read(&root.join(name).join("khora.toml")).contains("version.workspace = true"), "{name}");
    }
    let (ok, output) = w.khora(&root, &["check"]);
    assert!(ok, "{output}");
}

/// `checked 24 file(s): no errors`, all of them the standard library's: a CI
/// step in the wrong directory passed.
#[test]
fn checking_a_directory_with_no_code_is_an_error() {
    let w = World::new();
    std::fs::create_dir_all(w.at("empty")).expect("a directory");
    let (ok, output) = w.khora(w.tmp.path(), &["check", "empty"]);
    assert!(!ok, "{output}");
    assert!(output.contains("no `.kh` files found in empty"), "{output}");

    // Beside one that has some, too: it was named.
    let app = w.app("");
    let (ok, output) = w.khora(w.tmp.path(), &["check", "app", "empty"]);
    assert!(!ok, "{output}");
    assert!(output.contains("empty"), "{output}");

    // A walk stops at a manifest, so a directory of packages checks none.
    let (ok, output) = w.khora(w.tmp.path(), &["check", "."]);
    assert!(!ok, "{output}");
    assert!(output.contains("app"), "it says what to name:\n{output}");

    // Code for another platform is code.
    let other = if cfg!(windows) { "one_linux.kh" } else { "one_windows.kh" };
    std::fs::rename(app.join("src/lib.kh"), app.join("src").join(other)).expect("renaming");
    let (ok, output) = w.khora(w.tmp.path(), &["check", "app"]);
    assert!(ok, "{output}");
}

/// A CI job that keeps its toolchain in the working directory has a `std`
/// there, and that is not the project's code.
#[test]
fn a_toolchain_kept_in_the_directory_is_not_its_code() {
    let w = World::new();
    let std_dir = w.at("job/home/toolchains/dev/std");
    let real = khora_db::standard_library().expect("a standard library");
    write(&std_dir.join("core.kh"), &read(&real.join("core.kh")));
    let (ok, output) = ran(w.command(w.tmp.path(), &["check", "job"]).env("KHORA_STD", &std_dir));
    assert!(!ok, "{output}");
    assert!(output.contains("no `.kh` files found in job"), "{output}");

    // Named itself, it is what was asked about.
    let (_, output) = ran(w.command(w.tmp.path(), &["check"]).arg(&std_dir).env("KHORA_STD", &std_dir));
    assert!(!output.contains("no `.kh` files found"), "{output}");
}

// --- documentation -----------------------------------------------------------

/// `one::util` and `two::util` both went to `util.md`, and the first was
/// gone.
#[test]
fn doc_keeps_a_page_for_every_module_of_two_packages() {
    let w = World::new();
    for name in ["one", "two"] {
        library(&w.at("p").join(name), name, "0.1.0", "");
        write(
            &w.at("p").join(name).join("src/util.kh"),
            &format!("module {name}::util;\n\n/// From {name}.\npub fn from_{name}() -> Int {{\n  1\n}}\n"),
        );
    }
    let out = w.at("d");
    let (ok, output) = w.khora(w.tmp.path(), &["doc", "p", "--out", "d"]);
    assert!(ok, "{output}");
    assert!(output.contains("4 page(s)"), "{output}");
    assert!(read(&out.join("one/util.md")).contains("title: one::util"));
    assert!(read(&out.join("two/util.md")).contains("title: two::util"));
    assert!(read(&out.join("one.md")).contains("title: one\n"));

    // One package's pages stay where they were.
    write(&w.at("p/one/khora.toml"), &pinned(&read(&w.at("p/one/khora.toml"))));
    let (ok, output) = w.khora(w.tmp.path(), &["doc", "p/one", "--out", "alone"]);
    assert!(ok, "{output}");
    assert!(w.at("alone/util.md").is_file(), "{output}");
}

/// `p` and `p::p` are two modules of one package, and both were `p.md`.
#[test]
fn doc_keeps_a_module_named_after_its_package() {
    let w = World::new();
    let src = w.at("src");
    write(&src.join("lib.kh"), "module p;\n\npub fn a() -> Int {\n  1\n}\n");
    write(&src.join("p.kh"), "module p::p;\n\npub fn b() -> Int {\n  1\n}\n");
    let (ok, output) = w.khora(w.tmp.path(), &["doc", "src", "--out", "d"]);
    assert!(ok, "{output}");
    assert!(read(&w.at("d/p.md")).contains("title: p\n"), "{output}");
    assert!(read(&w.at("d/p/p.md")).contains("title: p::p\n"), "{output}");
}

/// `Util.md` and `util.md` are one file on Windows and macOS, so neither may
/// be written beside the other anywhere.
#[test]
fn doc_pages_differ_by_more_than_case() {
    let w = World::new();
    for (file, module) in [("a", "p::Util"), ("b", "p::util"), ("c", "p::net::x")] {
        write(&w.at(&format!("src/{file}.kh")), &format!("module {module};\n\npub fn f() -> Int {{\n  1\n}}\n"));
    }
    for _ in 0..2 {
        let (ok, output) = w.khora(w.tmp.path(), &["doc", "src", "--out", "d"]);
        assert!(ok, "{output}");
        assert!(output.contains("3 page(s)"), "{output}");
        assert!(read(&w.at("d/Util.md")).contains("title: p::Util\n"), "{output}");
        assert!(read(&w.at("d/util-2.md")).contains("title: p::util\n"), "{output}");
        assert!(w.at("d/net/x.md").is_file(), "{output}");
    }
}

/// The record of what `khora doc` wrote is a committed file. A line in it
/// that leads out of the directory is not a page of this command's.
#[test]
fn doc_deletes_nothing_outside_its_directory() {
    let w = World::new();
    write(&w.at("src/lib.kh"), "module p;\n\npub fn f() -> Int {\n  1\n}\n");
    for kept in ["notes.md", "absolute.md", "d/hand.txt"] {
        write(&w.at(kept), "mine\n");
    }
    write(&w.at("d/old.md"), "---\ntitle: p::old\n---\n\n<!-- Generated by `khora doc` from the comments. -->\n");
    write(
        &w.at("d/.khora-doc"),
        &format!("../notes.md\n{}\nhand.txt\nold.md\n", w.at("absolute.md").display()),
    );
    let (ok, output) = w.khora(w.tmp.path(), &["doc", "src", "--out", "d"]);
    assert!(ok, "{output}");
    for kept in ["notes.md", "absolute.md", "d/hand.txt"] {
        assert!(w.at(kept).is_file(), "{kept} is gone:\n{output}");
    }
    assert!(!w.at("d/old.md").exists(), "a page of its own still goes:\n{output}");
}

// --- the toolchain -----------------------------------------------------------

/// `khora toolchain link 0.5.0-dev note.txt` registered a text file, and made
/// the default it broke every command.
#[test]
fn linking_something_that_is_not_a_khora_is_refused() {
    let w = World::new();
    write(&w.at("note.txt"), "hello\n");
    let (ok, output) = w.khora(w.tmp.path(), &["toolchain", "link", "0.5.0-dev", "note.txt"]);
    assert!(!ok, "{output}");
    assert!(output.contains("note.txt is not a Khora executable"), "{output}");
    assert!(!w.at("home/toolchains/0.5.0-dev").exists(), "nothing registered");

    // A program that runs and is something else.
    let git = std::env::split_paths(&std::env::var_os("PATH").expect("a PATH"))
        .map(|dir| dir.join(format!("git{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
        .expect("git on the path");
    let (ok, output) = w.khora(w.tmp.path(), &["toolchain", "link", "0.5.0-dev", git.to_str().expect("a path")]);
    assert!(!ok, "{output}");
    assert!(output.contains("is not a Khora executable"), "{output}");
}

/// A version nobody released was reported as one still building. GitHub's
/// answer to "is there such a release" tells the two apart.
#[cfg(unix)]
#[test]
fn installing_a_version_that_was_never_released_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let curl = w.at("tools/curl");
    // Refuses every download, as `curl -f` does a 404, and answers the API
    // with whatever is in `answer`.
    write(
        &curl,
        "#!/bin/sh\nurl=\nout=\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -o) out=$2; shift ;;\n    -*) ;;\n    \
         *) url=$1 ;;\n  esac\n  shift\ndone\ncase \"$url\" in\n  '') exit 0 ;;\n  \
         https://api.github.com/repos/*/releases/tags/v0.9.9) cat \"$ANSWER\" > \"$out\" ;;\n  *) exit 22 ;;\nesac\n",
    );
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let mut paths = vec![w.at("tools")];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let path = std::env::join_paths(paths).expect("a PATH");
    let install = |answer: &str| {
        write(&w.at("answer"), answer);
        ran(w
            .command(w.tmp.path(), &["toolchain", "install", "0.9.9"])
            .env("PATH", &path)
            .env("ANSWER", w.at("answer")))
    };

    let (ok, output) = install("{\n  \"message\": \"Not Found\",\n  \"status\": \"404\"\n}\n");
    assert!(!ok, "{output}");
    assert!(output.contains("there is no release v0.9.9"), "{output}");
    assert!(!output.contains("still building"), "{output}");

    let (ok, output) = install("{\n  \"tag_name\": \"v0.9.9\",\n  \"assets\": []\n}\n");
    assert!(!ok, "{output}");
    assert!(output.contains("still building"), "a release with no build yet may get one:\n{output}");
}

// --- commands that compile ---------------------------------------------------

#[cfg(feature = "llvm")]
mod compiling {
    use super::*;

    fn program(at: &Path, name: &str, extra: &str) {
        library(at, name, "0.1.0", "");
        std::fs::remove_file(at.join("src/lib.kh")).expect("no library");
        write(&at.join("src/main.kh"), &format!("module {name}::main;\n\n{extra}pub fn main() -> Int {{\n  0\n}}\n"));
    }

    /// `khora test` in the wrong directory said `no tests` and exited 0, where
    /// `khora check` refuses. A package with code and no tests still passes.
    #[test]
    fn testing_a_directory_with_no_code_is_an_error() {
        let w = World::new();
        program(&w.at("holds/prog"), "prog", "");
        write(&w.at("holds/prog/khora.toml"), &pinned(&read(&w.at("holds/prog/khora.toml"))));
        for args in [&["test", "holds"][..], &["test", "holds", "--format", "junit"][..]] {
            let (ok, output) = w.khora(w.tmp.path(), args);
            assert!(!ok, "{args:?}: {output}");
            assert!(output.contains("no `.kh` files found in holds"), "{args:?}: {output}");
            assert!(output.contains("prog"), "{args:?} says what to name: {output}");
        }
        assert!(!w.at("holds/build").exists(), "nothing was built there");

        std::fs::create_dir_all(w.at("holds/prog/src/bin")).expect("a directory");
        std::fs::rename(w.at("holds/prog/src/main.kh"), w.at("holds/prog/src/bin/prog.kh")).expect("renaming");
        let (ok, output) = w.khora(w.tmp.path(), &["test", "holds/prog"]);
        assert!(ok, "{output}");
        assert!(output.contains("no tests"), "{output}");
    }

    /// The use its own help describes: the program's path was relative, and
    /// was looked for from the directory it had just changed to.
    #[test]
    fn run_with_cwd_takes_a_relative_package_path() {
        let w = World::new();
        program(&w.at("prog"), "prog", "");
        write(&w.at("prog/khora.toml"), &pinned(&read(&w.at("prog/khora.toml"))));
        let (ok, output) = w.khora(w.tmp.path(), &["run", "prog", "--cwd", "prog"]);
        assert!(ok, "{output}");
    }

    /// `khora task build` stopped at the first library, so no workspace that
    /// has one could build its programs.
    #[test]
    fn task_build_at_a_root_builds_the_programs() {
        let w = World::new();
        let root = w.at("ws");
        workspace(&root, "\"packages/*\"");
        library(&root.join("packages/core"), "core", "0.1.0", "");
        program(&root.join("packages/tool"), "tool", "");
        let (ok, output) = w.khora(&root, &["task", "build"]);
        assert!(ok, "{output}");
        assert!(root.join("packages/tool/build").join(format!("tool{}", std::env::consts::EXE_SUFFIX)).is_file());
        assert!(output.contains("core") && output.contains("library"), "what it passed over:\n{output}");
        assert!(output.contains("`build` ran in 1 member(s)"), "{output}");

        // A program that does not compile still fails the task.
        write(&root.join("packages/tool/src/main.kh"), "module tool::main;\n\npub fn main() -> Int {\n  \"no\"\n}\n");
        let (ok, output) = w.khora(&root, &["task", "build"]);
        assert!(!ok, "{output}");
    }

    /// `no benchmarks`, exit 0, for a package that has one.
    #[test]
    fn a_bench_filter_that_matches_nothing_fails() {
        let w = World::new();
        program(&w.at("b"), "b", "bench \"total\" {\n  1 + 1;\n}\n\n");
        write(&w.at("b/khora.toml"), &pinned(&read(&w.at("b/khora.toml"))));
        let (ok, output) = w.khora(w.tmp.path(), &["bench", "b", "-f", "zzz"]);
        assert!(!ok, "{output}");
        assert!(output.contains("no benchmarks matching `zzz` (1 declared)"), "{output}");

        // A package with none has not failed at anything.
        program(&w.at("n"), "n", "");
        write(&w.at("n/khora.toml"), &pinned(&read(&w.at("n/khora.toml"))));
        let (ok, output) = w.khora(w.tmp.path(), &["bench", "n", "-f", "zzz"]);
        assert!(ok, "{output}");
    }

    /// A raw `ld` error, and an object file left beside the directory.
    #[test]
    fn build_out_naming_a_directory_is_refused() {
        let w = World::new();
        program(&w.at("prog"), "prog", "");
        write(&w.at("prog/khora.toml"), &pinned(&read(&w.at("prog/khora.toml"))));
        // With the extension an executable gets here, so it is the name asked for.
        let dist = format!("dist{}", std::env::consts::EXE_SUFFIX);
        std::fs::create_dir_all(w.at(&dist)).expect("a directory");
        let (ok, output) = w.khora(w.tmp.path(), &["build", "prog", "--out", &dist]);
        assert!(!ok, "{output}");
        assert!(output.contains(&format!("{dist} is a directory")), "{output}");
        assert!(output.contains("prog"), "a name to use:\n{output}");
        assert!(!w.at("dist.o").exists(), "nothing left behind");
    }
}
