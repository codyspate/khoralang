//! Resolution, hashing, the lockfile and the store.
//!
//! The git tests build a real repository in a temporary directory and resolve
//! against it over a `file://` URL. That exercises everything except the
//! network transport — `git ls-remote`, a shallow fetch, the checkout, the
//! hash, the store, and the lockfile round trip — and it does so without
//! needing anything to exist on the internet, which is what makes it a test
//! rather than a liability.

use std::path::{Path, PathBuf};
use std::process::Command;

use khora_pkg::{resolve, Lockfile, Store};

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing a file");
}

/// Runs git in `cwd`, with an identity supplied on the command line.
///
/// The `-c` settings come *before* the subcommand, which is the only place git
/// accepts them. Supplying them at all is so the test does not depend on the
/// machine having a `user.email` configured, which a CI runner does not.
fn git(args: &[&str], cwd: &Path) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `git init`, add everything, commit. The three lines every fixture repeats.
fn commit_all(at: &Path) {
    git(&["init", "--quiet", "-b", "main"], at);
    git(&["add", "-A"], at);
    git(&["commit", "--quiet", "-m", "first"], at);
}

/// The full commit id of `HEAD`.
fn head(at: &Path) -> String {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(at)
        .output()
        .expect("git rev-parse");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A `file://` URL for a directory, with the forward slashes git wants on
/// every platform.
fn url_of(at: &Path) -> String {
    format!("file:///{}", at.display().to_string().replace('\\', "/"))
}

/// A package with one module, committed, and the URL to reach it by.
fn package_repo(at: &Path, name: &str, body: &str) -> (String, String) {
    std::fs::create_dir_all(at).expect("a directory");
    write(
        &at.join("khora.toml"),
        // `publish = true`, because a git dependency on a package that has not
        // offered itself is refused. Every fixture here stands in for a library
        // somebody meant other people to depend on.
        &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\npublish = true\n"),
    );
    write(&at.join("src").join(format!("{name}.kh")), body);
    commit_all(at);
    (url_of(at), head(at))
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    store: Store,
}

fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path().join("app");
    std::fs::create_dir_all(&root).expect("the app directory");
    let store = Store::at(tmp.path().join("store")).expect("a store");
    World { _tmp: tmp, root, store }
}

// --- hashing ---------------------------------------------------------------

#[test]
fn the_same_tree_hashes_the_same_twice() {
    let w = world();
    write(&w.root.join("khora.toml"), "[package]\nname = \"a\"\nversion = \"0.1.0\"\n");
    write(&w.root.join("src").join("a.kh"), "module a;\n");

    let first = khora_pkg::hash_tree(&w.root).expect("a hash");
    let second = khora_pkg::hash_tree(&w.root).expect("a hash");
    assert_eq!(first, second);
}

#[test]
fn changing_a_source_file_changes_the_hash() {
    let w = world();
    write(&w.root.join("khora.toml"), "[package]\nname = \"a\"\nversion = \"0.1.0\"\n");
    let source = w.root.join("src").join("a.kh");
    write(&source, "module a;\n");
    let before = khora_pkg::hash_tree(&w.root).expect("a hash");

    write(&source, "module a;\npub fn f() -> Int = { 1 }\n");
    assert_ne!(before, khora_pkg::hash_tree(&w.root).expect("a hash"));
}

/// The separator and length prefix in `hash::tree` exist for this: without
/// them, moving bytes between a path and its contents is invisible.
#[test]
fn renaming_a_file_changes_the_hash() {
    let w = world();
    write(&w.root.join("khora.toml"), "[package]\nname = \"a\"\nversion = \"0.1.0\"\n");
    write(&w.root.join("src").join("a.kh"), "module a;\n");
    let before = khora_pkg::hash_tree(&w.root).expect("a hash");

    std::fs::rename(w.root.join("src").join("a.kh"), w.root.join("src").join("b.kh"))
        .expect("renaming");
    assert_ne!(before, khora_pkg::hash_tree(&w.root).expect("a hash"));
}

/// A README is not part of the package as far as a build is concerned, and a
/// lockfile that churned when one changed would be a lockfile nobody reads.
#[test]
fn a_file_no_build_reads_does_not_change_the_hash() {
    let w = world();
    write(&w.root.join("khora.toml"), "[package]\nname = \"a\"\nversion = \"0.1.0\"\n");
    write(&w.root.join("src").join("a.kh"), "module a;\n");
    let before = khora_pkg::hash_tree(&w.root).expect("a hash");

    write(&w.root.join("README.md"), "# a\n");
    assert_eq!(before, khora_pkg::hash_tree(&w.root).expect("a hash"));
}

// --- resolution ------------------------------------------------------------

#[test]
fn a_git_dependency_is_fetched_hashed_and_locked() {
    let w = world();
    let (url, revision) = package_repo(&w.root.parent().unwrap().join("dep"), "dep", "module dep;\n");

    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\ndep = {{ git = \"{url}\", rev = \"main\" }}\n"
        ),
    );

    let resolution =
        resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");

    assert_eq!(resolution.packages.len(), 1);
    let dep = &resolution.packages[0];
    assert_eq!(dep.name, "dep");
    assert!(dep.directory.join("src").join("dep.kh").is_file(), "the module should be there");
    assert!(dep.directory.starts_with(w.store.root()), "it should live in the store");

    let locked = resolution.lockfile.get("dep").expect("an entry");
    assert_eq!(locked.source, "git");
    assert_eq!(
        locked.revision.as_deref(),
        Some(revision.as_str()),
        "a branch name must be resolved to a commit id before it is written down"
    );
    assert!(locked.checksum.is_some(), "a git package is pinned by content too");
    assert!(w.root.join("khora.lock").is_file(), "the lockfile should be written");
}

/// The second resolution must decide the same thing and touch nothing. A
/// package manager that rewrites its lockfile on every build has not locked
/// anything.
#[test]
fn resolving_twice_changes_nothing() {
    let w = world();
    let (url, _) = package_repo(&w.root.parent().unwrap().join("dep"), "dep", "module dep;\n");
    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\ndep = {{ git = \"{url}\", rev = \"main\" }}\n"
        ),
    );

    let first = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    assert!(first.changed, "the first resolution writes the lockfile");

    let text = std::fs::read_to_string(w.root.join("khora.lock")).expect("the lockfile");
    let second = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");

    assert!(!second.changed, "the second should decide the same thing");
    assert_eq!(text, std::fs::read_to_string(w.root.join("khora.lock")).expect("the lockfile"));
}

/// Makes `tmp/<checkout>/` hold an application at `app/` with a `path`
/// dependency on `packages/lib`, reached with `..`, as the TechEmpower app
/// reaches the postgres package.
fn checkout_with_a_path_dependency(at: &Path) -> PathBuf {
    write(&at.join("packages").join("lib").join("khora.toml"), "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n");
    write(&at.join("packages").join("lib").join("src").join("lib.kh"), "module lib;\n");
    let app = at.join("bench").join("app");
    write(
        &app.join("khora.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
         [dependencies]\nlib = { path = \"../../packages/lib\" }\n",
    );
    app
}

/// **A path dependency outside the lockfile's directory is written relative
/// to it**, so the same project resolved in two checkouts writes the same
/// lockfile. What this prevents: a committed lockfile that names the machine
/// and the checkout it was last resolved in, which every build in any other
/// checkout rewrote -- the TechEmpower app's lock held
/// `/general/khoralang/packages/postgres`, and a build in a worktree
/// replaced it with the worktree's own absolute path.
#[test]
fn a_path_dependency_outside_the_project_is_locked_relative_to_it() {
    let w = world();
    let one = checkout_with_a_path_dependency(&w.root.join("one"));
    let two = checkout_with_a_path_dependency(&w.root.join("two"));

    let first = resolve(&one.join("khora.toml"), &w.store, false).expect("resolution");
    let locked = first.lockfile.get("lib").expect("an entry");
    assert_eq!(locked.path.as_deref(), Some("../../packages/lib"), "{locked:?}");

    // Resolved in another checkout, the same text, and nothing to change.
    resolve(&two.join("khora.toml"), &w.store, false).expect("resolution");
    let text_one = std::fs::read_to_string(one.join("khora.lock")).expect("the lockfile");
    let text_two = std::fs::read_to_string(two.join("khora.lock")).expect("the lockfile");
    assert_eq!(text_one, text_two);
    std::fs::copy(one.join("khora.lock"), two.join("khora.lock")).expect("copying the lockfile");
    let again = resolve(&two.join("khora.toml"), &w.store, true).expect("a copied lockfile is current");
    assert!(!again.changed);
}

/// `--locked` is what CI wants: a build needing a new resolution is a build
/// whose lockfile was not committed.
#[test]
fn locked_refuses_to_add_a_dependency() {
    let w = world();
    let (url, _) = package_repo(&w.root.parent().unwrap().join("dep"), "dep", "module dep;\n");
    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\ndep = {{ git = \"{url}\", rev = \"main\" }}\n"
        ),
    );

    let error = resolve(&w.root.join("khora.toml"), &w.store, true).expect_err("should refuse");
    assert!(
        format!("{error:#}").contains("lockfile"),
        "the message should say what is wrong: {error:#}"
    );
}

/// A repository with `lib` tagged `v0.1.0` and `v0.2.0`, each version's
/// source saying which it is, and the commit id of each tag.
fn two_tagged_versions(at: &Path) -> (String, String, String) {
    std::fs::create_dir_all(at.join("src")).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], at);
    for version in ["0.1.0", "0.2.0"] {
        write(
            &at.join("khora.toml"),
            &format!("[package]\nname = \"lib\"\nversion = \"{version}\"\npublish = true\n"),
        );
        write(&at.join("src").join("lib.kh"), &format!("module lib;\n// {version}\n"));
        git(&["add", "-A"], at);
        git(&["commit", "--quiet", "-m", version], at);
        git(&["tag", &format!("v{version}")], at);
    }
    let id = |tag: &str| {
        let out = Command::new("git").args(["rev-parse", tag]).current_dir(at).output().expect("git");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    (url_of(at), id("v0.1.0"), id("v0.2.0"))
}

/// An application depending on `lib` at `rev`.
fn depend_on_lib_at(app: &Path, url: &str, rev: &str) {
    write(
        &app.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\nlib = {{ git = \"{url}\", rev = \"{rev}\" }}\n"
        ),
    );
}

/// Which version's source a resolution handed the compiler.
fn built_version(resolution: &khora_pkg::Resolution) -> String {
    let lib = resolution.packages.iter().find(|p| p.name == "lib").expect("lib");
    let text = std::fs::read_to_string(lib.directory.join("src").join("lib.kh")).expect("its source");
    text.lines().nth(1).unwrap_or_default().trim_start_matches("// ").to_string()
}

/// **Editing `rev` in the manifest is a request for a different commit**, and
/// the lockfile's pin answers only the `rev` it was made for. What this
/// prevents: `rev = "v0.1.0"` changed to `"v0.2.0"` resolving as unchanged and
/// building v0.1.0, because the pin was looked up by URL alone.
#[test]
fn editing_rev_in_the_manifest_resolves_the_new_revision() {
    let w = world();
    let (url, first, second) = two_tagged_versions(&w.root.parent().unwrap().join("lib"));

    depend_on_lib_at(&w.root, &url, "v0.1.0");
    let before = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    assert_eq!(built_version(&before), "0.1.0");
    let locked = Lockfile::read(&w.root.join("khora.lock")).expect("the lockfile");
    assert_eq!(locked.get("lib").and_then(|p| p.revision.as_deref()), Some(first.as_str()));

    depend_on_lib_at(&w.root, &url, "v0.2.0");
    let after = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    assert!(after.changed, "a different `rev` is a different resolution");
    assert_eq!(built_version(&after), "0.2.0", "the edited `rev` is what gets built");
    let locked = Lockfile::read(&w.root.join("khora.lock")).expect("the lockfile");
    let entry = locked.get("lib").expect("an entry");
    assert_eq!(entry.revision.as_deref(), Some(second.as_str()));
    assert_eq!(entry.rev.as_deref(), Some("v0.2.0"), "the lock says which `rev` it answers");

    // And `--locked` refuses the edit rather than building the old pin.
    depend_on_lib_at(&w.root, &url, "v0.1.0");
    let error = resolve(&w.root.join("khora.toml"), &w.store, true).expect_err("a changed rev");
    assert!(format!("{error:#}").contains("--locked"), "{error:#}");
}

/// `lib` 0.1.0 behind an annotated tag: its URL, the tag object's id and the
/// commit's.
fn annotated(w: &World) -> (String, String, String) {
    let at = w.root.parent().unwrap().join("lib");
    let (url, commit, _) = two_tagged_versions(&at);
    git(&["tag", "-a", "-f", "-m", "lib 0.1.0", "v0.1.0", &commit], &at);
    let out = Command::new("git").args(["rev-parse", "v0.1.0"]).current_dir(&at).output().expect("git");
    let object = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert_ne!(object, commit, "an annotated tag is an object of its own");
    (url, object, commit)
}

fn locked_revision(w: &World) -> Option<String> {
    Lockfile::read(&w.root.join("khora.lock")).expect("the lockfile").get("lib")?.revision.clone()
}

/// **An annotated tag is locked as the commit it names.** `khora publish`
/// makes annotated tags, and locking the tag object recorded an id that is
/// in no history: not what the lockfile says it holds, and not equal to the
/// commit a `version` of the same release locks.
#[test]
fn a_rev_naming_an_annotated_tag_locks_the_commit() {
    let w = world();
    let (url, _, commit) = annotated(&w);
    depend_on_lib_at(&w.root, &url, "v0.1.0");
    let resolution = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    assert_eq!(built_version(&resolution), "0.1.0");
    assert_eq!(locked_revision(&w), Some(commit));
}

/// **A lockfile that holds the tag object keeps working**, on a machine with
/// an empty store and under `--locked` too, with and without a recorded
/// `rev`; and `khora update` moves it to the commit rather than reporting a
/// tag somebody moved.
#[test]
fn a_lock_holding_a_tag_object_still_resolves() {
    for recorded in [true, false] {
        let w = world();
        let (url, object, commit) = annotated(&w);
        depend_on_lib_at(&w.root, &url, "v0.1.0");
        let manifest = w.root.join("khora.toml");
        resolve(&manifest, &w.store, false).expect("resolution");
        let lock = w.root.join("khora.lock");
        let mut old = std::fs::read_to_string(&lock).expect("reading").replace(&commit, &object);
        if !recorded {
            old = old.replace("rev = \"v0.1.0\"\n", "");
        }
        write(&lock, &old);

        let empty = Store::at(w.root.parent().unwrap().join("another-home/store")).expect("a store");
        for (store, locked) in [(&w.store, true), (&empty, true), (&w.store, false)] {
            let resolution = resolve(&manifest, store, locked)
                .unwrap_or_else(|why| panic!("recorded {recorded}, locked {locked}: {why:#}"));
            assert_eq!(built_version(&resolution), "0.1.0");
            assert_eq!(locked_revision(&w), Some(object.clone()), "a build does not move a pin");
        }

        khora_pkg::resolve_moving(&manifest, &w.store, khora_pkg::Moving::All)
            .unwrap_or_else(|why| panic!("recorded {recorded}: {why:#}"));
        assert_eq!(locked_revision(&w), Some(commit), "an update records the commit");
    }
}

/// The other half of what an update must still see: the same tag on another
/// commit is one somebody moved, whichever id the lockfile holds.
#[test]
fn an_annotated_tag_that_moved_is_still_reported() {
    let w = world();
    let (url, _, _) = annotated(&w);
    depend_on_lib_at(&w.root, &url, "v0.1.0");
    let manifest = w.root.join("khora.toml");
    resolve(&manifest, &w.store, false).expect("resolution");
    let at = w.root.parent().unwrap().join("lib");
    git(&["tag", "-a", "-f", "-m", "moved", "v0.1.0", "v0.2.0"], &at);
    let why = khora_pkg::resolve_moving(&manifest, &w.store, khora_pkg::Moving::All).expect_err("a moved tag");
    assert!(format!("{why:#}").contains("Somebody moved a published tag"), "{why:#}");
}

/// `lib` with the branches `names`, each holding a version of its own, 0.1.0
/// first: its URL and the commits.
fn branches(w: &World, names: &[&str]) -> (PathBuf, String, Vec<String>) {
    let at = w.root.parent().unwrap().join("lib");
    let (url, _) = package_repo(&at, "lib", "module lib;\n");
    let mut commits = Vec::new();
    for (number, name) in names.iter().enumerate() {
        git(&["checkout", "--quiet", "-B", name], &at);
        write(
            &at.join("khora.toml"),
            &format!("[package]\nname = \"lib\"\nversion = \"0.{}.0\"\npublish = true\n", number + 1),
        );
        git(&["commit", "--quiet", "--allow-empty", "-a", "-m", name], &at);
        commits.push(head(&at));
    }
    (at, url, commits)
}

/// **`rev = "main"` is `main`, not a name that ends in it.** `git ls-remote
/// <url> main` lists `refs/heads/a/main` too, and first, and its commit was
/// locked without a word. With no `main` at all that is a mistake to report,
/// naming what is there.
#[test]
fn a_rev_is_a_whole_name() {
    let w = world();
    let (at, url, commits) = branches(&w, &["a/main", "main"]);
    let manifest = w.root.join("khora.toml");
    for rev in ["main", "refs/heads/main", "HEAD"] {
        depend_on_lib_at(&w.root, &url, rev);
        let _ = std::fs::remove_file(w.root.join("khora.lock"));
        resolve(&manifest, &w.store, false).expect("resolution");
        assert_eq!(locked_revision(&w).as_ref(), Some(&commits[1]), "{rev}");
    }

    git(&["checkout", "--quiet", "a/main"], &at);
    git(&["branch", "--quiet", "-D", "main"], &at);
    std::fs::remove_file(w.root.join("khora.lock")).expect("the lockfile");
    depend_on_lib_at(&w.root, &url, "main");
    let why = format!("{:#}", resolve(&manifest, &w.store, false).expect_err("no such branch"));
    assert!(why.contains("no tag or branch called `main`") && why.contains("`a/main`"), "{why}");
}

/// **Of a tag and a branch with one name, the tag**: it is the one that does
/// not move. A lockfile from a toolchain that took the branch builds what it
/// did, recorded `rev` or not, and an update takes the tag without calling it
/// moved. The branch is reached by its full name.
#[test]
fn a_tag_is_taken_before_a_branch_of_its_name() {
    let w = world();
    let (at, url, commits) = branches(&w, &["stable", "main"]);
    git(&["tag", "-a", "-m", "stable", "stable", "main"], &at);
    let manifest = w.root.join("khora.toml");
    let lock = w.root.join("khora.lock");
    depend_on_lib_at(&w.root, &url, "refs/heads/stable");
    resolve(&manifest, &w.store, false).expect("resolution");
    assert_eq!(locked_revision(&w).as_ref(), Some(&commits[0]), "the branch");
    let of_the_branch = std::fs::read_to_string(&lock).expect("reading").replace("refs/heads/stable", "stable");
    std::fs::remove_file(&lock).expect("the lockfile");

    depend_on_lib_at(&w.root, &url, "stable");
    resolve(&manifest, &w.store, false).expect("resolution");
    assert_eq!(locked_revision(&w).as_ref(), Some(&commits[1]), "the tag");

    for old in [of_the_branch.clone(), of_the_branch.replace("rev = \"stable\"\n", "")] {
        write(&lock, &old);
        for locked in [true, false] {
            resolve(&manifest, &w.store, locked).unwrap_or_else(|why| panic!("locked {locked}: {why:#}\n{old}"));
            assert_eq!(locked_revision(&w).as_ref(), Some(&commits[0]), "a build keeps the pin");
        }
        khora_pkg::resolve_moving(&manifest, &w.store, khora_pkg::Moving::All).expect("an update");
        assert_eq!(locked_revision(&w).as_ref(), Some(&commits[1]), "an update takes the tag");
    }

    // The branch has moved on since, so the pin is at neither.
    write(&lock, &of_the_branch);
    git(&["checkout", "--quiet", "stable"], &at);
    git(&["commit", "--quiet", "--allow-empty", "-m", "on"], &at);
    let why = khora_pkg::resolve_moving(&manifest, &w.store, khora_pkg::Moving::All).expect_err("neither");
    let why = format!("{why:#}");
    assert!(why.contains("a tag and a branch called `stable`") && !why.contains("Somebody moved"), "{why}");
}

/// A lockfile written before entries recorded their `rev` keeps its pin when
/// the pin is what the manifest's `rev` names, and is re-resolved when it is
/// not: the pin alone cannot say which `rev` it answered.
#[test]
fn a_lock_without_a_recorded_rev_is_checked_against_the_manifest() {
    let w = world();
    let (url, first, second) = two_tagged_versions(&w.root.parent().unwrap().join("lib"));
    depend_on_lib_at(&w.root, &url, "v0.1.0");
    resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");

    let lock_path = w.root.join("khora.lock");
    let forget_rev = || {
        let mut lockfile = Lockfile::read(&lock_path).expect("the lockfile");
        lockfile.packages[0].rev = None;
        lockfile.write(&lock_path).expect("writing");
    };

    // Still what `v0.1.0` names: kept, and the `rev` recorded.
    forget_rev();
    // `--locked` first: the pin is still right, so a lockfile that merely
    // predates recording `rev` is not refused, and is left as it was.
    let untouched = std::fs::read_to_string(&lock_path).expect("the lockfile");
    let locked = resolve(&w.root.join("khora.toml"), &w.store, true).expect("a current pin");
    assert!(!locked.changed);
    assert_eq!(untouched, std::fs::read_to_string(&lock_path).expect("the lockfile"));
    let kept = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    assert_eq!(built_version(&kept), "0.1.0");
    let entry = Lockfile::read(&lock_path).expect("the lockfile").get("lib").cloned().expect("lib");
    assert_eq!(entry.revision.as_deref(), Some(first.as_str()));
    assert_eq!(entry.rev.as_deref(), Some("v0.1.0"));

    // The manifest moved on while the lock said nothing about why it pinned
    // v0.1.0: re-resolved.
    forget_rev();
    depend_on_lib_at(&w.root, &url, "v0.2.0");
    let moved = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    assert_eq!(built_version(&moved), "0.2.0");
    let entry = Lockfile::read(&lock_path).expect("the lockfile").get("lib").cloned().expect("lib");
    assert_eq!(entry.revision.as_deref(), Some(second.as_str()));
}

/// A lockfile without a recorded `rev`, whose remote cannot be asked (offline,
/// moved or deleted), builds the pin it has in the store, as 0.4 did, and
/// leaves `rev` unrecorded so that a build that can ask still checks it.
#[test]
fn a_lock_without_a_recorded_rev_builds_when_the_remote_cannot_be_asked() {
    let w = world();
    let repo = w.root.parent().unwrap().join("lib");
    let (url, first, _) = two_tagged_versions(&repo);
    depend_on_lib_at(&w.root, &url, "v0.1.0");
    resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");

    let lock_path = w.root.join("khora.lock");
    let mut lockfile = Lockfile::read(&lock_path).expect("the lockfile");
    lockfile.packages[0].rev = None;
    lockfile.write(&lock_path).expect("writing");
    std::fs::rename(&repo, repo.with_extension("gone")).expect("moving the remote away");

    for locked in [true, false] {
        let kept = resolve(&w.root.join("khora.toml"), &w.store, locked).expect("the stored pin builds");
        assert_eq!(built_version(&kept), "0.1.0");
        let entry = Lockfile::read(&lock_path).expect("the lockfile").get("lib").cloned().expect("lib");
        assert_eq!(entry.revision.as_deref(), Some(first.as_str()));
        assert_eq!(entry.rev, None, "not recorded: nobody could say what `v0.1.0` names");
        // **Said, in one line**: the build is taking the lockfile's word for
        // a `rev` it could not check, which is what 0.4 did silently.
        assert_eq!(kept.notes.len(), 1, "{:?}", kept.notes);
        assert!(kept.notes[0].contains("`lib`") && kept.notes[0].contains("could not be asked"), "{:?}", kept.notes);
    }
}

/// **A branch keeps its pin**, as it did in 0.4: `rev = "main"` means the
/// commit `main` was at when the lockfile was written, until somebody moves
/// it. A lockfile written before `rev` was recorded, whose `main` has since
/// moved on, builds the pinned commit and records that it answers `main`.
/// What this prevents: upgrading the toolchain moving every branch
/// dependency to whatever its branch says today.
#[test]
fn a_lock_without_a_recorded_rev_keeps_its_pin_for_a_branch() {
    let w = world();
    let repo = w.root.parent().unwrap().join("lib");
    std::fs::create_dir_all(repo.join("src")).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], &repo);
    let version = |v: &str| {
        write(&repo.join("khora.toml"), &format!("[package]\nname = \"lib\"\nversion = \"{v}\"\npublish = true\n"));
        write(&repo.join("src").join("lib.kh"), &format!("module lib;\n// {v}\n"));
        commit_all(&repo);
        head(&repo)
    };
    let first = version("0.1.0");
    depend_on_lib_at(&w.root, &url_of(&repo), "main");
    resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");

    let lock_path = w.root.join("khora.lock");
    let mut lockfile = Lockfile::read(&lock_path).expect("the lockfile");
    lockfile.packages[0].rev = None;
    lockfile.write(&lock_path).expect("writing");
    let moved = version("0.2.0");
    assert_ne!(first, moved);

    for locked in [true, false] {
        let kept = resolve(&w.root.join("khora.toml"), &w.store, locked).expect("the pin builds");
        assert_eq!(built_version(&kept), "0.1.0", "locked = {locked}: `main` moved, the pin did not");
        let entry = Lockfile::read(&lock_path).expect("the lockfile").get("lib").cloned().expect("lib");
        assert_eq!(entry.revision.as_deref(), Some(first.as_str()));
    }
    let entry = Lockfile::read(&lock_path).expect("the lockfile").get("lib").cloned().expect("lib");
    assert_eq!(entry.rev.as_deref(), Some("main"), "the pin is recorded as `main`'s");
}

/// The reason a content hash is kept as well as a commit id: they can disagree,
/// and if they ever do the build must stop rather than compile what arrived.
#[test]
fn a_checksum_that_does_not_match_stops_the_build() {
    let w = world();
    let (url, _) = package_repo(&w.root.parent().unwrap().join("dep"), "dep", "module dep;\n");
    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\ndep = {{ git = \"{url}\", rev = \"main\" }}\n"
        ),
    );
    resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");

    // Rewrite the lockfile with a checksum nothing hashes to, and empty the
    // store so the fetch actually happens again.
    let lock_path = w.root.join("khora.lock");
    let mut lockfile = Lockfile::read(&lock_path).expect("the lockfile");
    lockfile.packages[0].checksum = Some("0".repeat(64));
    lockfile.write(&lock_path).expect("writing");
    std::fs::remove_dir_all(w.store.root()).expect("emptying the store");
    std::fs::create_dir_all(w.store.root()).expect("recreating the store");

    let error = resolve(&lock_path.parent().unwrap().join("khora.toml"), &w.store, false)
        .expect_err("should refuse");
    let message = format!("{error:#}");
    assert!(
        message.contains("does not hash to what the lockfile records"),
        "the message should name the mismatch: {message}"
    );
}

/// A dependency's own manifest is what says what *it* needs, so nobody has to
/// restate a transitive dependency.
#[test]
fn a_dependencys_dependency_is_resolved_too() {
    let w = world();
    let outside = w.root.parent().unwrap().to_path_buf();
    let (inner_url, _) = package_repo(&outside.join("inner"), "inner", "module inner;\n");

    let middle = outside.join("middle");
    std::fs::create_dir_all(&middle).expect("a directory");
    write(
        &middle.join("khora.toml"),
        &format!(
            "[package]\nname = \"middle\"\nversion = \"0.1.0\"\npublish = true\n\n\
             [dependencies]\ninner = {{ git = \"{inner_url}\", rev = \"main\" }}\n"
        ),
    );
    write(&middle.join("src").join("middle.kh"), "module middle;\n");
    commit_all(&middle);
    let middle_url = url_of(&middle);

    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\nmiddle = {{ git = \"{middle_url}\", rev = \"main\" }}\n"
        ),
    );

    let resolution = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    let mut names: Vec<&str> = resolution.packages.iter().map(|p| p.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["inner", "middle"], "the transitive dependency should be found");
}

/// Without a version solver there is nothing to choose between two answers, so
/// the disagreement is the error -- and it names both askers, which is what a
/// person needs to fix it.
#[test]
fn two_packages_wanting_different_revisions_is_an_error() {
    let w = world();
    let outside = w.root.parent().unwrap().to_path_buf();
    let (a_url, _) = package_repo(&outside.join("shared_a"), "shared", "module shared;\n");
    let (b_url, _) = package_repo(&outside.join("shared_b"), "shared", "module shared;\n");

    let middle = outside.join("middle");
    std::fs::create_dir_all(&middle).expect("a directory");
    write(
        &middle.join("khora.toml"),
        &format!(
            "[package]\nname = \"middle\"\nversion = \"0.1.0\"\npublish = true\n\n\
             [dependencies]\nshared = {{ git = \"{b_url}\", rev = \"main\" }}\n"
        ),
    );
    write(&middle.join("src").join("middle.kh"), "module middle;\n");
    commit_all(&middle);
    let middle_url = url_of(&middle);

    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\n\
             middle = {{ git = \"{middle_url}\", rev = \"main\" }}\n\
             shared = {{ git = \"{a_url}\", rev = \"main\" }}\n"
        ),
    );

    let error = resolve(&w.root.join("khora.toml"), &w.store, false).expect_err("should refuse");
    let message = format!("{error:#}");
    assert!(message.contains("asked for twice"), "unexpected message: {message}");
    assert!(message.contains("middle"), "the message should name who asked: {message}");
}

/// A git dependency with no revision is not reproducible, and quietly taking
/// the default branch is how a build stops meaning anything.
#[test]
fn a_git_dependency_without_a_revision_is_refused() {
    let w = world();
    write(
        &w.root.join("khora.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
         [dependencies]\ndep = { git = \"file:///nowhere\" }\n",
    );

    let error = resolve(&w.root.join("khora.toml"), &w.store, false).expect_err("should refuse");
    assert!(format!("{error:#}").contains("no `rev`, `tag` or `version`"), "{error:#}");
}

/// A version is a tag in a repository, so a `version` with nowhere to read
/// tags from is refused, and says what is missing.
#[test]
fn a_version_dependency_needs_a_repository() {
    let w = world();
    write(
        &w.root.join("khora.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
         [dependencies]\ndep = { version = \"1.0.0\" }\n",
    );

    let error = resolve(&w.root.join("khora.toml"), &w.store, false).expect_err("should refuse");
    assert!(format!("{error:#}").contains("has a `version` and no `git`"), "{error:#}");
}

/// A package answering to a different name than it was asked for means every
/// import of it is wrong, and the failure would otherwise be a confusing
/// "no such module" much later.
#[test]
fn a_package_that_calls_itself_something_else_is_refused() {
    let w = world();
    let (url, _) =
        package_repo(&w.root.parent().unwrap().join("dep"), "actually", "module actually;\n");
    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\nexpected = {{ git = \"{url}\", rev = \"main\" }}\n"
        ),
    );

    let error = resolve(&w.root.join("khora.toml"), &w.store, false).expect_err("should refuse");
    assert!(format!("{error:#}").contains("calls itself"), "{error:#}");
}

// --- the store -------------------------------------------------------------

/// Two identical packages are one directory, whatever they are called.
#[test]
fn identical_contents_share_one_directory() {
    let w = world();
    let outside = w.root.parent().unwrap().to_path_buf();

    let one = outside.join("one");
    let two = outside.join("two");
    for dir in [&one, &two] {
        std::fs::create_dir_all(dir).expect("a directory");
        write(&dir.join("khora.toml"), "[package]\nname = \"same\"\nversion = \"0.1.0\"\n");
        write(&dir.join("src").join("same.kh"), "module same;\n");
    }

    assert_eq!(
        khora_pkg::hash_tree(&one).expect("a hash"),
        khora_pkg::hash_tree(&two).expect("a hash")
    );
}

// --- what a repository offers ----------------------------------------------

/// A git URL names a repository, and a repository is not a package.
///
/// The one this test is modeled on is Khora's own: `packages/postgres` sits
/// beside a compiler, three examples and four benchmarks. Without `subdir` the
/// resolver reads the `khora.toml` at the root -- the wrong package entirely --
/// and there is no way to say otherwise.
#[test]
fn a_package_in_a_subdirectory_is_reached_with_subdir() {
    let w = world();
    let outside = w.root.parent().unwrap().to_path_buf();

    // A repository that is mostly something else, with one library inside it.
    let repo = outside.join("monorepo");
    write(&repo.join("khora.toml"), "[package]\nname = \"monorepo\"\nversion = \"0.1.0\"\n");
    write(&repo.join("src").join("monorepo.kh"), "module monorepo;\n");
    write(
        &repo.join("packages").join("driver").join("khora.toml"),
        "[package]\nname = \"driver\"\nversion = \"0.1.0\"\npublish = true\n",
    );
    write(
        &repo.join("packages").join("driver").join("src").join("driver.kh"),
        "module driver;\n",
    );
    commit_all(&repo);
    let url = url_of(&repo);

    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\ndriver = {{ git = \"{url}\", rev = \"main\", \
             subdir = \"packages/driver\" }}\n"
        ),
    );

    let resolution = resolve(&w.root.join("khora.toml"), &w.store, false).expect("resolution");
    let driver = resolution.packages.iter().find(|p| p.name == "driver").expect("the driver");
    assert!(
        driver.directory.join("src").join("driver.kh").is_file(),
        "the package root should be the subdirectory, not the checkout root: {}",
        driver.directory.display()
    );

    // And the lockfile remembers it, because two packages from one repository at
    // one revision differ only by the subdirectory.
    let locked = Lockfile::read(&w.root.join("khora.lock")).expect("a lockfile");
    let entry = locked.packages.iter().find(|p| p.name == "driver").expect("a locked driver");
    assert_eq!(entry.path.as_deref(), Some("packages/driver"));
}

/// Depending on something that never offered itself is refused, and the message
/// says what to do about it.
///
/// This is an intent marker rather than a permission -- anybody can set the flag
/// -- so what it buys is a repository's own statement of which things in it are
/// libraries. Here the root of the monorepo is an application.
#[test]
fn a_package_that_does_not_offer_itself_is_refused() {
    let w = world();
    let outside = w.root.parent().unwrap().to_path_buf();

    let repo = outside.join("application");
    write(&repo.join("khora.toml"), "[package]\nname = \"application\"\nversion = \"0.1.0\"\n");
    write(&repo.join("src").join("application.kh"), "module application;\n");
    commit_all(&repo);
    let url = url_of(&repo);

    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\napplication = {{ git = \"{url}\", rev = \"main\" }}\n"
        ),
    );

    let error = resolve(&w.root.join("khora.toml"), &w.store, false)
        .expect_err("a package that did not offer itself should be refused");
    let text = format!("{error:#}");
    assert!(text.contains("publish = true"), "the message should name the flag: {text}");
    assert!(text.contains("path"), "and the way out for your own code: {text}");
}

/// `publish = false` is a no as clearly as leaving it out, and worth its own
/// test because `Option<bool>` has three states and only one of them is yes.
#[test]
fn publish_false_is_also_a_no() {
    let w = world();
    let outside = w.root.parent().unwrap().to_path_buf();

    let repo = outside.join("private");
    write(
        &repo.join("khora.toml"),
        "[package]\nname = \"private\"\nversion = \"0.1.0\"\npublish = false\n",
    );
    write(&repo.join("src").join("private.kh"), "module private;\n");
    commit_all(&repo);
    let url = url_of(&repo);

    write(
        &w.root.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
             [dependencies]\nprivate = {{ git = \"{url}\", rev = \"main\" }}\n"
        ),
    );

    resolve(&w.root.join("khora.toml"), &w.store, false)
        .expect_err("`publish = false` should be refused");
}

/// A `path` dependency never consults the flag. That is your own working copy,
/// and asking you to publish to yourself would be nonsense.
#[test]
fn a_path_dependency_ignores_publish() {
    let w = world();
    let sibling = w.root.parent().unwrap().join("sibling");
    write(&sibling.join("khora.toml"), "[package]\nname = \"sibling\"\nversion = \"0.1.0\"\n");
    write(&sibling.join("src").join("sibling.kh"), "module sibling;\n");

    write(
        &w.root.join("khora.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
         [dependencies]\nsibling = { path = \"../sibling\" }\n",
    );

    let resolution = resolve(&w.root.join("khora.toml"), &w.store, false)
        .expect("a path dependency should not need to publish");
    assert!(resolution.packages.iter().any(|p| p.name == "sibling"));
}
