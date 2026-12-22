//! `version = ".."` on a git dependency: tags, Minimal Version Selection, the
//! lockfile, offline resolution, and the failures a person needs to
//! understand.
//!
//! The fixtures are real repositories reached over `file://`, as in
//! `resolve.rs`: a package at a repository root with two major lines and a
//! pre-release, one in a monorepo subdirectory whose version is inherited
//! from the workspace and whose tags carry the subdirectory prefix, and a
//! diamond of three.
//!
//! Its own test binary, because two tests switch the process to offline and
//! one counts git's fetches through `GIT_TRACE`; nextest runs each test in a
//! process of its own.

use std::path::{Path, PathBuf};
use std::process::Command;

use khora_pkg::{resolve, Lockfile, Store};

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing a file");
}

fn git(args: &[&str], cwd: &Path) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn url_of(at: &Path) -> String {
    format!("file:///{}", at.display().to_string().replace('\\', "/"))
}

/// Commits everything and tags it; an annotated tag when `annotated`.
fn release(at: &Path, tag: &str, annotated: bool) -> String {
    git(&["add", "-A"], at);
    git(&["commit", "--quiet", "--allow-empty", "-m", tag], at);
    if annotated {
        git(&["tag", "-a", tag, "-m", tag], at);
    } else {
        git(&["tag", tag], at);
    }
    git(&["rev-parse", "HEAD"], at)
}

/// A package `name` at a repository root, released at each of `versions`
/// with the dependency lines given for that version.
fn repo(at: &Path, name: &str, versions: &[(&str, &str)]) -> String {
    std::fs::create_dir_all(at).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], at);
    for (version, dependencies) in versions {
        package_at(at, name, version, dependencies);
        release(at, &format!("v{version}"), false);
    }
    url_of(at)
}

fn package_at(at: &Path, name: &str, version: &str, dependencies: &str) {
    let deps = if dependencies.is_empty() { String::new() } else { format!("\n[dependencies]\n{dependencies}") };
    write(
        &at.join("khora.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\npublish = true\n{deps}"),
    );
    write(
        &at.join("src/lib.kh"),
        &format!("module {name};\n\npub fn release() -> String {{ \"{version}\" }}\n"),
    );
}

/// `colors`: v1.0.0, v1.1.0, v1.2.0, v1.3.0-rc.1, v2.0.0 (annotated).
fn colors_repo(at: &Path) -> String {
    std::fs::create_dir_all(at).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], at);
    for (version, annotated) in
        [("1.0.0", false), ("1.1.0", false), ("1.2.0", false), ("1.3.0-rc.1", false), ("2.0.0", true)]
    {
        package_at(at, "colors", version, "");
        release(at, &format!("v{version}"), annotated);
    }
    url_of(at)
}

/// A monorepo with `packages/shapes`, its version inherited from the
/// workspace, tagged `packages/shapes/v0.1.0` (wants colors 1.0) and
/// `packages/shapes/v0.2.0` (wants colors 1.1). The repository also carries
/// a root `v9.9.9` tag, which is the toolchain's and not the package's.
fn mono_repo(at: &Path, colors: &str) -> String {
    std::fs::create_dir_all(at).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], at);
    for (version, wants) in [("0.1.0", "1.0"), ("0.2.0", "1.1")] {
        write(
            &at.join("khora.toml"),
            &format!("[workspace]\nmembers = [\"packages/*\"]\n\n[workspace.package]\nversion = \"{version}\"\n"),
        );
        write(
            &at.join("packages/shapes/khora.toml"),
            &format!(
                "[package]\nname = \"shapes\"\nversion.workspace = true\npublish = true\n\n\
                 [dependencies]\ncolors = {{ git = \"{colors}\", version = \"{wants}\" }}\n"
            ),
        );
        write(
            &at.join("packages/shapes/src/lib.kh"),
            "module shapes;\n\nimport colors::{release};\n\npub fn colors_release() -> String { release() }\n",
        );
        release(at, &format!("packages/shapes/v{version}"), false);
    }
    git(&["tag", "v9.9.9"], at);
    url_of(at)
}

/// `dots`: one release, v0.1.0.
fn dots_repo(at: &Path) -> String {
    repo(at, "dots", &[("0.1.0", "")])
}

struct World {
    tmp: tempfile::TempDir,
    app: PathBuf,
    store: Store,
    colors: String,
    mono: String,
}

fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let colors = colors_repo(&tmp.path().join("colors"));
    let mono = mono_repo(&tmp.path().join("mono"), &colors);
    let app = tmp.path().join("app");
    std::fs::create_dir_all(&app).expect("the app directory");
    let store = Store::at(tmp.path().join("khora-home/store")).expect("a store");
    World { tmp, app, store, colors, mono }
}

impl World {
    fn manifest(&self, dependencies: &str) {
        write(
            &self.app.join("khora.toml"),
            &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{dependencies}"),
        );
    }
    fn colors_dep(&self, version: &str) -> String {
        format!("colors = {{ git = \"{}\", version = \"{version}\" }}\n", self.colors)
    }
    fn shapes_dep(&self, version: &str) -> String {
        format!(
            "shapes = {{ git = \"{}\", subdir = \"packages/shapes\", version = \"{version}\" }}\n",
            self.mono
        )
    }
    fn resolve(&self) -> anyhow::Result<khora_pkg::Resolution> {
        resolve(&self.app.join("khora.toml"), &self.store, false)
    }
    fn lock(&self) -> Lockfile {
        Lockfile::read(&self.app.join("khora.lock")).expect("a lockfile")
    }
    fn lock_text(&self) -> String {
        std::fs::read_to_string(self.app.join("khora.lock")).expect("the lockfile")
    }
    fn locked_version(&self, name: &str) -> Option<String> {
        self.lock().get(name).and_then(|p| p.version.clone())
    }
    /// Moves a repository out of reach, so any `ls-remote` or fetch of it fails.
    fn hide(&self, name: &str) {
        std::fs::rename(self.tmp.path().join(name), self.tmp.path().join(format!("{name}-gone")))
            .expect("moving the repository away");
    }
}

fn error_of(result: anyhow::Result<khora_pkg::Resolution>) -> String {
    format!("{:#}", result.expect_err("refused"))
}

#[test]
fn the_highest_minimum_is_chosen_not_the_newest_tag() {
    let w = world();
    w.manifest(&(w.colors_dep("1") + &w.shapes_dep("0.2")));
    w.resolve().expect("resolves");

    // app wants colors 1.0.0+, shapes 0.2.0 wants 1.1.0+: MVS takes 1.1.0,
    // although 1.2.0 exists on the same line.
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.1.0"));
    assert_eq!(w.locked_version("shapes").as_deref(), Some("0.2.0"));
    let colors = w.lock().get("colors").cloned().expect("colors locked");
    assert_eq!(colors.revision.as_deref().map(str::len), Some(40), "a full commit id");
    assert!(colors.checksum.is_some(), "and the content hash");
    assert_eq!(colors.rev, None, "a version is not a `rev`");
}

/// The diamond: app -> a, b; a wants c ^1.1, b wants c ^1.3. c resolves to
/// 1.3.0, the higher minimum, although 1.4.0 and 2.0.0 exist.
#[test]
fn a_diamond_takes_the_higher_of_two_minimums() {
    let w = world();
    let root = w.tmp.path();
    let c = repo(&root.join("c"), "c", &[("1.1.0", ""), ("1.3.0", ""), ("1.4.0", ""), ("2.0.0", "")]);
    let a = repo(&root.join("a"), "a", &[("1.0.0", &format!("c = {{ git = \"{c}\", version = \"^1.1\" }}\n"))]);
    let b = repo(&root.join("b"), "b", &[("1.0.0", &format!("c = {{ git = \"{c}\", version = \"^1.3\" }}\n"))]);
    w.manifest(&format!(
        "a = {{ git = \"{a}\", version = \"1\" }}\nb = {{ git = \"{b}\", version = \"1\" }}\n"
    ));
    let resolution = w.resolve().expect("resolves");
    assert_eq!(w.locked_version("c").as_deref(), Some("1.3.0"));
    let mut askers = resolution.packages.iter().find(|p| p.name == "c").expect("c").requested_by.clone();
    askers.sort();
    assert_eq!(askers, ["a", "b"]);
    assert_eq!(
        resolution.packages.iter().find(|p| p.name == "c").and_then(|p| p.version.as_ref()).map(|v| v.to_string()),
        Some("1.3.0".to_string()),
        "the resolution says which version it is, for `khora tree` and `khora why`"
    );
}

#[test]
fn a_resolution_with_a_satisfied_lock_touches_no_repository() {
    let w = world();
    w.manifest(&(w.colors_dep("1") + &w.shapes_dep("0.2")));
    w.resolve().expect("resolves");
    let before = w.lock_text();

    w.hide("colors");
    w.hide("mono");

    let again = w.resolve().expect("resolves from the lock and the store alone");
    assert!(!again.changed);
    assert_eq!(w.lock_text(), before);
    let locked = resolve(&w.app.join("khora.toml"), &w.store, true).expect("--locked too");
    assert!(!locked.changed);
}

/// **No lock at all, and no network**: the tag listings cached by an earlier
/// resolution, and the store found through the commit index, are enough.
#[test]
fn a_resolution_with_no_lock_works_offline_from_what_is_cached() {
    let w = world();
    w.manifest(&(w.colors_dep("1") + &w.shapes_dep("0.2")));
    w.resolve().expect("resolves");
    let before = w.lock_text();
    std::fs::remove_file(w.app.join("khora.lock")).expect("the lock removed");

    w.hide("colors");
    w.hide("mono");
    khora_pkg::set_offline(true);
    w.resolve().expect("resolves offline with no lock");
    assert_eq!(w.lock_text(), before, "the same answer as online");

    // The listings are cached, the commits are not: offline fetches nothing,
    // and says so.
    std::fs::remove_dir_all(w.tmp.path().join("khora-home/store")).expect("the store emptied");
    std::fs::create_dir_all(w.tmp.path().join("khora-home/store")).expect("an empty store");
    let error = error_of(w.resolve());
    assert!(error.contains("not in the package store"), "{error}");
    assert!(error.contains("offline resolution fetches nothing"), "{error}");
}

/// Offline with nothing cached says what to do, rather than failing in git.
#[test]
fn offline_with_nothing_cached_says_so() {
    let w = world();
    w.manifest(&w.colors_dep("1"));
    khora_pkg::set_offline(true);
    let error = error_of(w.resolve());
    assert!(error.contains("offline: no listing is cached"), "{error}");
    assert!(error.contains("Resolve once with the network"), "{error}");
}

#[test]
fn two_lines_of_one_package_are_a_conflict_naming_both_askers() {
    let w = world();
    w.manifest(&(w.colors_dep("2") + &w.shapes_dep("0.2")));
    let error = error_of(w.resolve());
    assert!(error.contains("`colors` is asked for on 2 incompatible lines"), "{error}");
    assert!(error.contains("app wants 2.x (2.0.0 or later)"), "{error}");
    assert!(error.contains("shapes 0.2.0 wants 1.x (1.1.0 or later)"), "{error}");

    // With a lock on the 1.x line, the lock's own floor is not listed as an
    // asker: it is not somebody to go and upgrade.
    w.manifest(&(w.colors_dep("1") + &w.shapes_dep("0.2")));
    w.resolve().expect("resolves");
    w.manifest(&(w.colors_dep("2") + &w.shapes_dep("0.2")));
    let error = error_of(w.resolve());
    assert!(error.contains("app wants 2.x"), "{error}");
    assert!(!error.contains("khora.lock"), "{error}");
}

/// An exact requirement below what another asker needs is a conflict naming
/// both; a range that reaches the higher minimum is not.
#[test]
fn an_exact_requirement_and_a_range_are_held_to_the_chosen_version() {
    let w = world();
    w.manifest(&(w.colors_dep("=1.0.0") + &w.shapes_dep("0.2")));
    let error = error_of(w.resolve());
    assert!(error.contains("`colors`"), "{error}");
    assert!(error.contains("app wants exactly 1.0.0"), "{error}");
    assert!(error.contains("shapes 0.2.0 wants 1.x (1.1.0 or later)"), "{error}");

    w.manifest(&(w.colors_dep(">=1.0, <1.2") + &w.shapes_dep("0.2")));
    w.resolve().expect("a range reaching 1.1.0 resolves");
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.1.0"));

    w.manifest(&(w.colors_dep(">=1.0, <1.1") + &w.shapes_dep("0.2")));
    let error = error_of(w.resolve());
    assert!(error.contains("below 1.1.0"), "{error}");
}

#[test]
fn zero_minor_versions_are_separate_lines() {
    let w = world();
    // shapes 0.1 and 0.2 are different lines before 1.0.
    w.manifest(&w.shapes_dep("0.1.0"));
    w.resolve().expect("resolves");
    assert_eq!(w.locked_version("shapes").as_deref(), Some("0.1.0"));
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.0.0"));

    // Raising the requirement to 0.2 moves the line, and the lock follows.
    w.manifest(&w.shapes_dep("0.2"));
    w.resolve().expect("resolves");
    assert_eq!(w.locked_version("shapes").as_deref(), Some("0.2.0"));
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.1.0"));

    // And somebody still on 0.1 is on another line, not a lower minimum.
    let frame = repo(
        &w.tmp.path().join("frame"),
        "frame",
        &[("1.0.0", &format!("shapes = {{ git = \"{}\", subdir = \"packages/shapes\", version = \"0.1\" }}\n", w.mono))],
    );
    w.manifest(&(w.shapes_dep("0.2") + &format!("frame = {{ git = \"{frame}\", version = \"1\" }}\n")));
    let error = error_of(w.resolve());
    assert!(error.contains("`shapes` is asked for on 2 incompatible lines"), "{error}");
    assert!(error.contains("frame 1.0.0 wants 0.1.x (0.1.0 or later)"), "{error}");
}

#[test]
fn the_lock_is_a_floor_when_the_graph_changes() {
    let w = world();
    w.manifest(&(w.colors_dep("1") + &w.shapes_dep("0.2")));
    w.resolve().expect("resolves");
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.1.0"));

    // shapes dropped and a new package added, so the lock no longer answers
    // the manifest and MVS runs again. Nothing asks for colors 1.1 any more,
    // but the lock does not quietly downgrade it to 1.0.0.
    let dots = dots_repo(&w.tmp.path().join("dots"));
    w.manifest(&(w.colors_dep("1") + &format!("dots = {{ git = \"{dots}\", version = \"0.1\" }}\n")));
    w.resolve().expect("resolves");
    assert_eq!(w.locked_version("dots").as_deref(), Some("0.1.0"));
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.1.0"));
    assert!(w.lock().get("shapes").is_none(), "and shapes leaves the lock");

    // The same manifest without a lock is plain MVS: 1.0.0.
    std::fs::remove_file(w.app.join("khora.lock")).expect("the lock removed");
    w.resolve().expect("resolves");
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.0.0"));
}

#[test]
fn a_pre_release_is_chosen_only_when_named() {
    let w = world();
    w.manifest(&w.colors_dep("1.2"));
    w.resolve().expect("resolves");
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.2.0"));

    w.manifest(&w.colors_dep("1.3.0-rc.1"));
    w.resolve().expect("resolves");
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.3.0-rc.1"));
}

/// A tag with build metadata (`v1.2.1+hotfix`) names no version of its own:
/// two of them would be one version in two places.
#[test]
fn a_build_metadata_tag_is_ignored() {
    let w = world();
    let repo = w.tmp.path().join("colors");
    package_at(&repo, "colors", "1.2.1", "");
    release(&repo, "v1.2.1+hotfix", false);
    w.manifest(&w.colors_dep("1.2.1"));
    let error = error_of(w.resolve());
    assert!(error.contains("has no such tag"), "{error}");
    assert!(!error.contains("hotfix"), "not offered: {error}");
}

#[test]
fn an_annotated_tag_resolves_to_its_commit() {
    let w = world();
    w.manifest(&w.colors_dep("2"));
    w.resolve().expect("resolves");
    let repo = w.tmp.path().join("colors");
    let commit = git(&["rev-parse", "v2.0.0^{commit}"], &repo);
    assert_eq!(w.lock().get("colors").and_then(|p| p.revision.clone()), Some(commit));
}

#[test]
fn a_requirement_no_tag_meets_lists_what_there_is() {
    let w = world();
    w.manifest(&w.colors_dep("3"));
    let error = error_of(w.resolve());
    assert!(error.contains("has no such tag"), "{error}");
    assert!(error.contains("1.0.0, 1.1.0, 1.2.0, 1.3.0-rc.1, 2.0.0"), "{error}");
}

#[test]
fn a_moved_tag_stops_the_resolution() {
    let w = world();
    w.manifest(&w.colors_dep("1.1"));
    w.resolve().expect("resolves");
    let locked = w.lock().get("colors").and_then(|p| p.revision.clone()).unwrap();

    // Somebody re-points v1.1.0 at a new commit.
    let repo = w.tmp.path().join("colors");
    write(&repo.join("README"), "changed after release\n");
    git(&["add", "-A"], &repo);
    git(&["commit", "--quiet", "-m", "sneaky"], &repo);
    package_at(&repo, "colors", "1.1.0", "");
    git(&["add", "-A"], &repo);
    git(&["commit", "--quiet", "--allow-empty", "-m", "sneaky 2"], &repo);
    git(&["tag", "-f", "v1.1.0"], &repo);

    // While the lock satisfies the manifest, nothing is asked and nothing
    // changes: the build keeps the recorded commit.
    w.resolve().expect("still resolves from the lock");
    assert_eq!(w.lock().get("colors").and_then(|p| p.revision.clone()), Some(locked.clone()));

    // A change that re-resolves (a new dependency) reads the tag again.
    w.manifest(&(w.colors_dep("1.1") + &w.shapes_dep("0.2")));
    let error = error_of(w.resolve());
    assert!(error.contains("now points at"), "{error}");
    assert!(error.contains(&locked), "{error}");
    assert!(error.contains("moved a published tag"), "{error}");
}

#[test]
fn a_tag_whose_manifest_says_another_version_is_refused() {
    let w = world();
    let repo = w.tmp.path().join("colors");
    package_at(&repo, "colors", "1.3.9", "");
    release(&repo, "v1.4.0", false);
    w.manifest(&w.colors_dep("1.4"));
    let error = error_of(w.resolve());
    assert!(error.contains("says version `1.3.9`"), "{error}");
}

#[test]
fn a_dependency_named_std_is_refused() {
    let w = world();
    w.manifest(&format!("std = {{ git = \"{}\", version = \"1\" }}\n", w.colors));
    let error = error_of(w.resolve());
    assert!(error.contains("`dependencies.std`"), "{error}");
    assert!(error.contains("reserved"), "{error}");
}

#[test]
fn version_needs_a_repository_and_no_rev() {
    let w = world();
    w.manifest("colors = { version = \"1\" }\n");
    assert!(error_of(w.resolve()).contains("has a `version` and no `git`"));
    w.manifest(&format!("colors = {{ git = \"{}\", version = \"1\", rev = \"main\" }}\n", w.colors));
    assert!(error_of(w.resolve()).contains("together with `rev`"));
    w.manifest(&format!("colors = {{ git = \"{}\", version = \"~1.2\" }}\n", w.colors));
    assert!(error_of(w.resolve()).contains("\">=1.2, <1.3\""));
    // `^` is the default spelled out, and accepted.
    w.manifest(&w.colors_dep("^1.2"));
    w.resolve().expect("`^1.2` resolves");
    assert_eq!(w.locked_version("colors").as_deref(), Some("1.2.0"));
}

/// Two places for one name is an error naming both askers, for versions as
/// for `rev`.
#[test]
fn one_name_from_two_repositories_is_refused() {
    let w = world();
    let other = colors_repo(&w.tmp.path().join("other-colors"));
    let shapes_wants = w.colors.clone();
    w.manifest(&(format!("colors = {{ git = \"{other}\", version = \"1.1\" }}\n") + &w.shapes_dep("0.2")));
    let error = error_of(w.resolve());
    assert!(error.contains("asked for from two different places"), "{error}");
    assert!(error.contains(&other) && error.contains(&shapes_wants), "{error}");
}

/// **One fetch per commit.** A new `rev` dependency beside a versioned one
/// is fetched once, although the walk that first tries the lockfile reaches
/// it (`beads` sorts before `colors`) before finding that selection has to
/// run, and the selection walk and the walk that builds the graph pass it
/// again.
#[test]
fn each_commit_is_fetched_once() {
    let w = world();
    let beads = repo(&w.tmp.path().join("beads"), "beads", &[("0.1.0", "")]);
    w.manifest(&(w.colors_dep("1.1") + &format!("beads = {{ git = \"{beads}\", rev = \"main\" }}\n")));
    let trace = w.tmp.path().join("git-trace.txt");
    std::env::set_var("GIT_TRACE", &trace);
    w.resolve().expect("resolves");
    std::env::remove_var("GIT_TRACE");
    let log = std::fs::read_to_string(&trace).expect("git's trace");
    let fetches = log.lines().filter(|line| line.contains("built-in: git fetch")).count();
    assert_eq!(fetches, 2, "colors 1.1.0 and beads at main, once each:\n{log}");
}

/// **A committed lockfile builds on a machine whose store is empty**, under
/// `--locked`, by fetching the commits it records: the fresh CI runner. The
/// tags are not asked, so a tag moved since the lock was written changes
/// nothing either.
#[test]
fn a_locked_build_with_an_empty_store_fetches_the_recorded_commits() {
    let w = world();
    w.manifest(&(w.colors_dep("1") + &w.shapes_dep("0.2")));
    w.resolve().expect("resolves");
    let before = w.lock_text();
    let locked = w.lock().get("colors").and_then(|p| p.revision.clone()).expect("colors locked");

    // Somebody re-points the locked v1.1.0 at a new commit.
    let repo = w.tmp.path().join("colors");
    write(&repo.join("README"), "changed after release\n");
    package_at(&repo, "colors", "1.1.0", "");
    git(&["add", "-A"], &repo);
    git(&["commit", "--quiet", "-m", "sneaky"], &repo);
    git(&["tag", "-f", "v1.1.0"], &repo);

    let fresh = Store::at(w.tmp.path().join("fresh-home/store")).expect("an empty store");
    let resolution = resolve(&w.app.join("khora.toml"), &fresh, true).expect("a locked build on an empty store");
    assert!(!resolution.changed);
    assert_eq!(w.lock_text(), before);
    let colors = resolution.packages.iter().find(|p| p.name == "colors").expect("colors");
    assert!(colors.source.to_string().contains(&locked), "the recorded commit: {}", colors.source);
}

/// **A `version` lock entry is no pin for a `rev`.** Changing a dependency
/// from `version = ".."` to `rev = "main"` builds what `main` names, not
/// the version's commit kept as the branch's pin; offline, a `rev` that
/// needs asking is refused rather than answered with the version's commit.
#[test]
fn switching_from_version_to_rev_does_not_keep_the_versions_commit() {
    let w = world();
    w.manifest(&w.colors_dep("1.1"));
    w.resolve().expect("resolves");
    let versioned = w.lock_text();
    let v110 = w.lock().get("colors").and_then(|p| p.revision.clone()).expect("colors locked");
    let head = git(&["rev-parse", "main"], &w.tmp.path().join("colors"));
    assert_ne!(v110, head);

    w.manifest(&format!("colors = {{ git = \"{}\", rev = \"main\" }}\n", w.colors));
    w.resolve().expect("resolves");
    assert_eq!(w.lock().get("colors").and_then(|p| p.revision.clone()), Some(head), "main's head, not v1.1.0");

    write(&w.app.join("khora.lock"), &versioned);
    w.manifest(&format!("colors = {{ git = \"{}\", rev = \"v1.2.0\" }}\n", w.colors));
    khora_pkg::set_offline(true);
    let error = error_of(w.resolve());
    assert!(error.contains("offline resolution does not ask"), "{error}");
    assert_eq!(w.lock_text(), versioned, "nothing recorded for `v1.2.0`");
}

/// **Only versions in the build can conflict.** MVS reads the manifest of
/// every version somebody asked for, but app's `a = "1.0"` is raised to
/// a 1.2.0 by b, so a 1.0.0's wish for c 1.x is not part of the program
/// and does not stand against a 1.2.0's c 2.x; nor does an upper bound in it.
#[test]
fn a_requirement_from_a_version_not_selected_is_no_conflict() {
    let w = world();
    let root = w.tmp.path();
    let c = repo(&root.join("c"), "c", &[("1.0.0", ""), ("1.6.0", ""), ("2.0.0", "")]);
    for (wants_old, wants_new, expect) in [("1", "2", "2.0.0"), (">=1.0, <1.5", "1.6", "1.6.0")] {
        let tag = expect.replace('.', "-");
        let a = repo(
            &root.join(format!("a-{tag}")),
            "a",
            &[
                ("1.0.0", &format!("c = {{ git = \"{c}\", version = \"{wants_old}\" }}\n")),
                ("1.2.0", &format!("c = {{ git = \"{c}\", version = \"{wants_new}\" }}\n")),
            ],
        );
        let b = repo(&root.join(format!("b-{tag}")), "b", &[("1.0.0", &format!("a = {{ git = \"{a}\", version = \"1.2\" }}\n"))]);
        w.manifest(&format!("a = {{ git = \"{a}\", version = \"1.0\" }}\nb = {{ git = \"{b}\", version = \"1\" }}\n"));
        let _ = std::fs::remove_file(w.app.join("khora.lock"));
        w.resolve().unwrap_or_else(|e| panic!("a 1.0.0 is not in the build: {e:#}"));
        assert_eq!(w.locked_version("a").as_deref(), Some("1.2.0"));
        assert_eq!(w.locked_version("c").as_deref(), Some(expect));
    }

    // Selected versions still conflict, and are named.
    let a = repo(&root.join("a-both"), "a", &[("1.0.0", &format!("c = {{ git = \"{c}\", version = \"1\" }}\n"))]);
    w.manifest(&format!("a = {{ git = \"{a}\", version = \"1\" }}\nc = {{ git = \"{c}\", version = \"2\" }}\n"));
    let _ = std::fs::remove_file(w.app.join("khora.lock"));
    let error = error_of(w.resolve());
    assert!(error.contains("a 1.0.0 wants 1.x") && error.contains("app wants 2.x"), "{error}");
}

/// **`khora update` moves a branch, not a tag.** A `rev` naming a tag that
/// was force-moved since the lockfile recorded it stops the update, naming
/// both commits, as a moved version tag stops a resolution; it is not taken
/// as one more line of what changed.
#[test]
fn update_refuses_a_rev_tag_that_moved() {
    let w = world();
    let dots = dots_repo(&w.tmp.path().join("dots"));
    w.manifest(&format!("dots = {{ git = \"{dots}\", rev = \"v0.1.0\" }}\n"));
    w.resolve().expect("resolves");
    let before = w.lock_text();
    let locked = w.lock().get("dots").and_then(|p| p.revision.clone()).expect("dots locked");

    let repo = w.tmp.path().join("dots");
    write(&repo.join("README"), "changed after release\n");
    git(&["add", "-A"], &repo);
    git(&["commit", "--quiet", "-m", "sneaky"], &repo);
    git(&["tag", "-f", "v0.1.0"], &repo);

    let error = error_of(khora_pkg::resolve_moving(&w.app.join("khora.toml"), &w.store, khora_pkg::Moving::All));
    assert!(error.contains("moved a published tag") && error.contains(&locked), "{error}");
    assert_eq!(w.lock_text(), before, "the recorded commit stands");
}

// --- the lockfile format --------------------------------------------------

/// A lockfile from 0.4, and one from 0.5 before versions (with `rev` and
/// `reach`), both read. A resolution leaves either as it is and offers it as
/// format 2 with every field kept; once written, a second run changes nothing.
#[test]
fn older_lockfiles_read_and_upgrade_additively() {
    let w = world();
    let dots = dots_repo(&w.tmp.path().join("dots"));
    let commit = git(&["rev-parse", "HEAD"], &w.tmp.path().join("dots"));
    w.manifest(&format!("dots = {{ git = \"{dots}\", rev = \"v0.1.0\" }}\n"));
    w.resolve().expect("resolves");
    let checksum = w.lock().get("dots").and_then(|p| p.checksum.clone()).expect("a checksum");

    let entry = format!(
        "[[package]]\nname = \"dots\"\nsource = \"git\"\nurl = \"{dots}\"\n{{rev}}revision = \"{commit}\"\n\
         checksum = \"{checksum}\"\n{{reach}}"
    );
    let from_04 = format!("version = 1\n\n{}", entry.replace("{rev}", "").replace("{reach}", ""));
    let from_05 = format!(
        "version = 1\n\n{}",
        entry.replace("{rev}", "rev = \"v0.1.0\"\n").replace("{reach}", "reach = []\n")
    );
    for (label, old) in [("0.4", from_04), ("0.5 with reach", from_05)] {
        write(&w.app.join("khora.lock"), &old);
        let before = Lockfile::read(&w.app.join("khora.lock")).expect("an older lockfile reads");
        assert_eq!(before.version, 1, "{label}");

        let resolution = w.resolve().expect("resolves");
        assert_eq!(w.lock_text(), old, "{label}: a resolution alone does not change the format");
        assert!(resolution.upgrade && !resolution.changed, "{label}");
        resolution.lockfile.write(&resolution.lock_path).expect("written");
        let after = w.lock();
        assert_eq!(after.version, 2, "{label}: written as format 2");
        let (was, now) = (before.get("dots").unwrap(), after.get("dots").unwrap());
        assert_eq!(now.revision, was.revision, "{label}");
        assert_eq!(now.checksum, was.checksum, "{label}");
        assert_eq!(now.reach, was.reach, "{label}: reach is the reach pass's to write");
        assert_eq!(now.rev.as_deref(), Some("v0.1.0"), "{label}");

        let first = w.lock_text();
        let again = w.resolve().expect("resolves");
        assert!(!again.changed && !again.upgrade, "{label}");
        assert_eq!(w.lock_text(), first, "{label}: byte-identical across two runs");
    }
}

/// A lockfile from a newer toolchain is refused, as before.
#[test]
fn a_lockfile_newer_than_format_2_is_refused() {
    let w = world();
    write(&w.app.join("khora.lock"), "version = 3\n");
    let error = format!("{:#}", Lockfile::read(&w.app.join("khora.lock")).expect_err("refused"));
    assert!(error.contains("understands up to 2"), "{error}");
}
